//! Lecture à voix haute par notre moteur : le son part dès les premiers mots et le reste se calcule pendant l'écoute.
//! Un texte de n'importe quelle longueur se lit morceau par morceau, et le fichier s'écrit au fur et à mesure.

use super::media::{self, Kind};
use super::voice::{self, Own, Player};
use super::*;
use cstudio::pool::Pool;
use cstudio::reader::{self, Sheet, floats};
pub use cstudio::reader::{How, STOCKS, Stock};
use cstudio::script::{self, Piece};
use cstudio::speak::{RATE, Speaker};
use cstudio::timbre::{self, Timbre};
use std::sync::atomic::AtomicU32;

pub const MODEL: &str = "parole";
/// Caractères au plus en une fois : environ quatre heures de lecture.
pub const MOST: usize = 200_000;
/// Début de l'identifiant d'une voix livrée avec le modèle.
const STOCK: &str = "parole:";
/// Fichiers du modèle, dans l'ordre du catalogue ; les empreintes des voix livrées viennent ensuite.
const FILES: usize = 4;

/// Les voix livrées : identifiant et description.
pub fn stocks() -> impl Iterator<Item = (String, &'static Stock)> {
    STOCKS.iter().map(|v| (format!("{STOCK}{}", v.name), v))
}

// ---------------------------------------------------------------- le modèle, gardé prêt

struct Held {
    speaker: Arc<Speaker>,
    used: Instant,
}
static READY: Mutex<Option<Held>> = Mutex::new(None);

/// Rend la mémoire du modèle.
pub fn release() {
    *lock(&READY) = None;
}

/// Une voix prête à parler.
#[derive(Clone)]
pub struct Reader {
    speaker: Arc<Speaker>,
    print: Vec<f32>,
    tints: Vec<(String, f32)>,
}

/// L'empreinte d'une voix personnelle, calculée une fois et rangée à côté de son enregistrement.
pub fn print(s: &Studio, o: &Own) -> Result<Vec<f32>, String> {
    let kept = o.dir.join(voice::PRINT);
    if let Some(v) = std::fs::read(&kept).ok().as_deref().and_then(floats) {
        return Ok(v);
    }
    let at = s.has(MODEL).ok_or("Installe d'abord la voix naturelle.")?;
    let a = media::asset(MODEL).ok_or("Modèle inconnu.")?;
    let sound = voice::decode(&o.sample(), timbre::RATE as u32, voice::LONGEST).map_err(|_| "Cette voix n'est plus là.")?;
    let v = Timbre::open(&at.join(a.files[3].0))?.read(&Pool::new(cstudio::os::physical_cores()), &sound)?;
    std::fs::write(&kept, v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>()).map_err(|e| e.to_string())?;
    Ok(v)
}

impl Reader {
    /// `id` : une voix livrée, ou une voix personnelle.
    pub fn open(s: &Studio, id: &str) -> Result<Reader, String> {
        let at = s.has(MODEL).ok_or("Installe d'abord la voix naturelle.")?;
        let a = media::asset(MODEL).ok_or("Modèle inconnu.")?;
        let file = |i: usize| at.join(a.files[i].0);
        let (print, tints) = if id.starts_with(voice::OWN) {
            let o = voice::list().into_iter().find(|o| o.id == id).ok_or("Cette voix n'est plus là.")?;
            (print(s, &o)?, vec![])
        } else {
            let v = STOCKS.iter().find(|v| id.strip_prefix(STOCK) == Some(v.name)).unwrap_or(&STOCKS[0]);
            let b = std::fs::read(file(FILES + v.print)).map_err(|e| e.to_string())?;
            (floats(&b).ok_or("Cette voix est illisible.")?, v.tints.iter().map(|t| (t.0.to_owned(), t.1)).collect())
        };
        let mut g = lock(&READY);
        if g.is_none() {
            let speaker = Speaker::open(&file(0), &file(1), Some(&file(2)), cstudio::os::physical_cores())?;
            *g = Some(Held { speaker: Arc::new(speaker), used: Instant::now() });
            // Sans lecture pendant trois minutes, la mémoire est rendue.
            std::thread::spawn(|| {
                loop {
                    std::thread::sleep(Duration::from_secs(10));
                    let mut g = lock(&READY);
                    match &*g {
                        None => return,
                        Some(h) if Arc::strong_count(&h.speaker) > 1 || h.used.elapsed() < Duration::from_secs(180) => {}
                        _ => return *g = None,
                    }
                }
            });
        }
        let h = g.as_mut().ok_or("Le modèle de voix n'a pas pu être chargé.")?;
        h.used = Instant::now();
        Ok(Reader { speaker: h.speaker.clone(), print, tints })
    }

    /// Dit un morceau. `out` reçoit le son sans les silences du début et de la fin.
    pub fn say(&self, p: &Piece, how: &How, out: &mut dyn FnMut(&[f32]) -> bool) -> Result<(), String> {
        reader::say(&self.speaker, &self.print, &self.tints, p, how, out)
    }
}

// ---------------------------------------------------------------- lire un texte

/// Mémoire que prend le modèle, en octets.
const NEED: u64 = 1700 << 20;

/// Charge la voix pendant que la personne écrit : la lecture part alors sans attendre.
pub fn warm(s: &Studio, id: String) {
    if cstudio::os::memory().0 > NEED * 2 {
        let s = s.clone();
        // Un échec se dira à la lecture.
        std::thread::spawn(move || Reader::open(&s, &id).map(|_| ()));
    }
}

/// Secondes de son créées par seconde à la dernière lecture, en bits ; 0 : pas encore mesuré.
static SPEED: AtomicU32 = AtomicU32::new(0);

/// Lit un texte ; avec `live`, le son sort pendant que la suite se crée.
pub fn read(s: &Studio, id: String, text: String, how: How, live: bool) {
    s.start("voix", "Voix", move |t| {
        let since = Instant::now();
        let list = script::pieces(&text);
        if list.is_empty() {
            return Err("Rien à lire dans ce texte.".into());
        }
        t.note("Chargement de la voix");
        if lock(&READY).is_none() && cstudio::os::memory().0 < NEED {
            t.studio.free_memory();
        }
        let r = Reader::open(&t.studio, &id)?;
        let dir = t.studio.out(Kind::Voice);
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let path = dir.join(format!("voix-{}.wav", media::stamp()));
        let mut file = Sheet::new(&path).map_err(|e| e.to_string())?;
        let all: usize = list.iter().map(|p| p.text.chars().count()).sum();
        let (mut out, mut first, mut told) = (None::<Player>, None, 0);
        // Ce qui attend que la lecture commence.
        let mut held: Vec<i16> = vec![];
        let begun = Instant::now();
        // Le premier morceau de son paie la mise en route : la vitesse se mesure sur la suite.
        let mut mark = None::<(f32, Instant)>;
        let known = f32::from_bits(SPEED.load(Relaxed));
        let mut failed = None;
        for (k, p) in list.iter().enumerate() {
            let part = told as f32 / all as f32;
            let left = begun.elapsed().as_secs_f32() * (1.0 - part) / part.max(1e-3);
            let what = if live { "Lecture" } else { "Création du son" };
            let note = if k == 0 || left < 5.0 { what.to_owned() } else if left > 90.0 { format!("{what}, encore {:.0} min de calcul", left / 60.0) } else { format!("{what}, encore {left:.0} s de calcul") };
            t.edit(|j| (j.note, j.done, j.total) = (note, (part * 100.0) as u64, if list.len() > 1 { 100 } else { 0 }));
            t.studio.0.ctx.request_repaint();
            let total = all as f32 / 14.0;
            let mut take = |x: &[f32], end: bool| -> bool {
                let x = voice::pcm(x);
                if let Err(e) = file.add(&x) {
                    failed = Some(format!("Le son n'a pas pu être enregistré : {e}"));
                    return false;
                }
                if live {
                    held.extend(x);
                    let made = file.many as f32 / RATE as f32;
                    let speed = mark.map_or(known, |(m, at)| (made - m) / at.elapsed().as_secs_f32().max(0.01));
                    if made > 0.0 {
                        mark.get_or_insert((made, Instant::now()));
                    }
                    if out.is_none() && (end || made > 0.3 && made >= voice::lead(total, speed)) {
                        first = Some(since.elapsed());
                        out = Player::open(RATE as u32);
                    }
                    if let Some(o) = &mut out {
                        // Par quarts de seconde : l'arrêt prend effet tout de suite.
                        held.chunks(RATE / 4).for_each(|c| o.push(c.to_vec()));
                        held.clear();
                    }
                }
                !t.stopped()
            };
            let said = r.say(p, &how, &mut |x| take(x, false));
            let done = said.is_ok() && take(&vec![0.0; (p.pause / how.speed.max(0.5) * RATE as f32) as usize], k + 1 == list.len());
            if !done {
                let secs = file.many / RATE;
                let kept = t.stopped() && secs >= 60 && file.close().is_ok();
                if !kept {
                    let _ = std::fs::remove_file(&path);
                }
                return Err(match (failed, said) {
                    (Some(e), _) => e,
                    (_, Err(e)) if !t.stopped() => e,
                    _ if kept => "Arrêté. Ce qui a été lu est gardé dans le dossier des sons.".into(),
                    _ => "Arrêté.".into(),
                });
            }
            told += p.text.chars().count();
        }
        let secs = file.many as f32 / RATE as f32;
        file.close().map_err(|e| e.to_string())?;
        let made = since.elapsed().as_secs_f32();
        SPEED.store((secs / begun.elapsed().as_secs_f32().max(0.01)).to_bits(), Relaxed);
        t.edit(|j| (j.note, j.done, j.total) = ("Lecture".into(), 100, 100));
        while out.as_mut().is_some_and(|o| !o.clear()) && !t.stopped() {
            std::thread::sleep(Duration::from_millis(40));
        }
        let long = |s: f32| if s >= 60.0 { format!("{:.0} min {:02.0} s", (s / 60.0).floor(), s % 60.0) } else { format!("{s:.0} s") };
        let first = first.map_or(String::new(), |f| format!(", première parole après {:.1} s", f.as_secs_f32()).replace('.', ","));
        Ok(format!("{}\n{} pour {} de son{first}", path.display(), long(made), long(secs)))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_stock_voice_has_its_print() {
        let a = media::asset(MODEL).unwrap();
        assert!(STOCKS.iter().all(|v| v.print + FILES < a.files.len()));
        assert_eq!(STOCKS.iter().map(|v| v.print).max().unwrap() + FILES + 1, a.files.len());
    }
}
