//! Musique et bruitages : composer, prolonger un morceau déjà créé, et garder dans son fichier de quoi le prolonger.
//!
//! Un morceau de CStudio porte sa partition (la forme sous laquelle le modèle le voit) dans une section du fichier WAV
//! que les lecteurs ignorent. Le prolonger ne repasse donc jamais par un codeur : le début reste identique.

use super::media::{asset, play, stamp};
use super::*;
use cstudio::tune::{self, Score};
use std::io::{Seek, SeekFrom};

const RATE: u32 = tune::RATE as u32;
/// Durée que l'autre moteur sait faire d'un seul tenant.
const ONE_PASS: u32 = 120;
const TAG: &[u8; 4] = b"cstu";

/// La durée la plus longue possible sur ce processeur.
pub fn longest() -> u32 {
    if cstudio::ear::cpu_ok() { tune::LONGEST } else { ONE_PASS }
}

/// Un morceau qu'on peut prolonger.
#[derive(Clone, Debug, PartialEq)]
pub struct Song {
    pub path: PathBuf,
    /// Modèle et texte qui l'ont créé.
    pub model: String,
    pub prompt: String,
    pub secs: u32,
    score: Score,
    /// Où commencent les échantillons dans le fichier.
    data: u64,
}

fn short(b: &[u8]) -> Option<(&[u8], &[u8])> {
    let (n, rest) = b.split_at_checked(4)?;
    rest.split_at_checked(u32::from_le_bytes(n.try_into().ok()?) as usize)
}
fn pack(model: &str, prompt: &str, score: &Score) -> Vec<u8> {
    let mut b = 1u32.to_le_bytes().to_vec();
    b.extend(score.gain.to_le_bytes());
    for t in [model, prompt] {
        b.extend((t.len() as u32).to_le_bytes());
        b.extend(t.as_bytes());
    }
    score.frames.iter().for_each(|v| b.extend(v.to_le_bytes()));
    b
}
fn unpack(b: &[u8]) -> Option<(String, String, Score)> {
    let rest = b.strip_prefix(&1u32.to_le_bytes())?;
    let (gain, rest) = rest.split_at_checked(4)?;
    let gain = f32::from_le_bytes(gain.try_into().ok()?);
    let (model, rest) = short(rest)?;
    let (prompt, rest) = short(rest)?;
    let frames: Vec<f32> = rest.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    let text = |b: &[u8]| String::from_utf8(b.to_vec()).ok();
    (gain.is_finite() && gain > 0.0 && !frames.is_empty()).then_some((text(model)?, text(prompt)?, Score { frames, gain }))
}

/// Écrit le son et sa partition.
fn save(to: &Path, sound: &[i16], model: &str, prompt: &str, score: &Score) -> std::io::Result<()> {
    let mut b = voice::wav_of(sound, RATE, 2, None);
    attach(&mut b, TAG, &pack(model, prompt, score));
    write(to, &b)
}
/// Ajoute à un fichier WAV une section que les lecteurs ignorent.
pub fn attach(b: &mut Vec<u8>, tag: &[u8; 4], part: &[u8]) {
    b.extend(tag);
    b.extend((part.len() as u32).to_le_bytes());
    b.extend(part);
    b.resize(b.len().next_multiple_of(2), 0);
    let size = (b.len() - 8) as u32;
    b[4..8].copy_from_slice(&size.to_le_bytes());
}

/// Relit un morceau de CStudio. `None` si ce fichier ne peut pas être prolongé.
pub fn open(path: &Path) -> Option<Song> {
    let mut f = std::fs::File::open(path).ok()?;
    let size = f.metadata().ok()?.len();
    let mut h = [0; 12];
    f.read_exact(&mut h).ok()?;
    if &h[..4] != b"RIFF" || &h[8..] != b"WAVE" {
        return None;
    }
    let (mut at, mut data, mut stereo) = (12, None, false);
    loop {
        let mut c = [0; 8];
        f.seek(SeekFrom::Start(at)).ok()?;
        f.read_exact(&mut c).ok()?;
        let n = u64::from(u32::from_le_bytes(c[4..].try_into().ok()?));
        if at + 8 + n > size {
            return None;
        }
        if &c[..4] == b"fmt " && n >= 16 {
            let mut h = [0; 16];
            f.read_exact(&mut h).ok()?;
            stereo = h[..8] == [&[1, 0, 2, 0][..], &RATE.to_le_bytes()].concat()[..] && h[14] == 16;
        } else if &c[..4] == b"data" {
            data = Some((at + 8, n / 4));
        } else if &c[..4] == TAG {
            let mut b = vec![0; n as usize];
            f.read_exact(&mut b).ok()?;
            let (model, prompt, score) = unpack(&b)?;
            let (data, samples) = data.filter(|_| stereo)?;
            let secs = (samples / u64::from(RATE)) as u32;
            // Le son et la partition doivent parler du même morceau.
            return (tune::length(&score) >= f64::from(secs)).then(|| Song { path: path.into(), model, prompt, secs, score, data });
        }
        at += 8 + n + n % 2;
    }
}
impl Song {
    fn sound(&self, from: usize, samples: usize) -> Result<Vec<i16>, String> {
        let mut b = vec![0; samples * 4];
        let mut f = std::fs::File::open(&self.path).map_err(|e| format!("Le morceau ne se lit plus : {e}"))?;
        f.seek(SeekFrom::Start(self.data + from as u64 * 4)).and_then(|_| f.read_exact(&mut b)).map_err(|e| format!("Le morceau ne se lit plus : {e}"))?;
        Ok(b.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect())
    }
    /// Fait entendre les cinq secondes avant `secs` : c'est là que la suite commencera.
    pub fn preview(&self, secs: u32) {
        let from = secs.saturating_sub(5);
        let to = base().join("apercu.wav");
        if let Ok(s) = self.sound(from as usize * tune::RATE, (secs - from) as usize * tune::RATE)
            && write(&to, &voice::wav_of(&s, RATE, 2, None)).is_ok()
        {
            play(&to);
        }
    }
}

pub struct Order {
    pub model: String,
    pub prompt: String,
    /// Durée du morceau entier.
    pub secs: u32,
    pub seed: u64,
    /// Morceau à prolonger, et secondes qu'on en garde.
    pub after: Option<(Song, u32)>,
}

/// Crée un morceau ou un bruitage, ou la suite d'un morceau. `own` : avec notre moteur, seul à savoir dépasser deux minutes.
pub fn compose(s: &Studio, o: Order, own: bool) {
    s.start("musique", "Musique", move |t| {
        let own = cstudio::ear::cpu_ok() && (own || o.secs > ONE_PASS || o.after.is_some());
        let at = t.studio.has(&o.model).ok_or("Le modèle qui a créé ce morceau n'est plus là.")?;
        let a = asset(&o.model).ok_or("Modèle inconnu.")?;
        let dir = t.studio.out(media::Kind::Music);
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let out = dir.join(format!("{}-{}.wav", if o.model.ends_with("bruitages") { "bruitage" } else { "musique" }, stamp()));
        let since = Instant::now();
        if !own {
            if o.secs > ONE_PASS || o.after.is_some() {
                return Err("Ce processeur est trop ancien pour dépasser deux minutes : AVX2 est nécessaire.".into());
            }
            media::compose_apart(t, a, &at, o.prompt.trim(), o.secs, o.seed, &out)?;
        } else {
            t.note("Chargement du modèle");
            t.studio.free_memory();
            let f = |i: usize| at.join(a.files[i].0);
            let files = tune::Files { dit: f(0), decoder: f(1), cond: f(2), text: f(3), words: f(4) };
            let opt = tune::Options { prompt: o.prompt.trim(), secs: o.secs, seed: o.seed, steps: a.steps as usize, threads: cstudio::os::physical_cores() };
            let before = o.after.as_ref().map(|(song, keep)| tune::cut(&song.score, *keep));
            let mut first = None;
            let piece = tune::compose(&files, &opt, before, &mut |e| {
                let (note, done, total) = match e {
                    tune::Event::Text => ("Composition".to_owned(), 0, 0),
                    tune::Event::Step(i, n) => {
                        let (k, t0) = *first.get_or_insert((i, Instant::now()));
                        // Une étape suffit à mesurer la vitesse ; le son demande ensuite un cinquième du temps en plus.
                        let left = (i > k).then(|| t0.elapsed().as_secs_f32() / (i - k) as f32 * (n - i) as f32 * 1.2).filter(|l| *l > 20.0);
                        let left = left.map_or(String::new(), |l| if l > 90.0 { format!(", encore {:.0} min", l / 60.0) } else { format!(", encore {l:.0} s") });
                        (format!("Composition{left}"), i, n)
                    }
                    tune::Event::Sound(i, n) => ("Finition du son".to_owned(), i, n),
                    _ => return !t.stopped(),
                };
                t.note(&note);
                t.edit(|j| (j.done, j.total) = (done as u64, total as u64));
                t.studio.0.ctx.request_repaint();
                !t.stopped()
            })?;
            let mut sound = match &o.after {
                Some((song, _)) => song.sound(0, piece.kept)?,
                None => vec![],
            };
            sound.extend(piece.sound);
            save(&out, &sound, &o.model, o.prompt.trim(), &piece.score).map_err(|e| e.to_string())?;
        }
        play(&out);
        Ok(format!("{}\n{:.0} s", out.display(), since.elapsed().as_secs_f32()))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_song_carries_its_score() {
        let p = std::env::temp_dir().join(format!("configmam-partition-{}.wav", std::process::id()));
        let score = Score { frames: (0..256 * 22).map(|i| i as f32 * 0.5).collect(), gain: 1.5 };
        let sound: Vec<i16> = (0..2 * RATE as i32 * 2).map(|i| (i % 1000) as i16).collect();
        save(&p, &sound, "stable-audio-musique", "guitare, été", &score).unwrap();
        let s = open(&p).unwrap();
        assert_eq!((s.model.as_str(), s.prompt.as_str(), s.secs, &s.score), ("stable-audio-musique", "guitare, été", 2, &score));
        assert_eq!(s.sound(0, sound.len() / 2).unwrap(), sound);
        let b = std::fs::read(&p).unwrap();
        assert_eq!(u32::from_le_bytes(b[4..8].try_into().unwrap()) as usize, b.len() - 8);
        // Coupé, abîmé ou sans partition : refusé, jamais une panne.
        for bad in [&b[..b.len() - 9], &b[..60], &b[..3], &voice::wav_of(&sound, RATE, 2, None)[..], &voice::wav(&sound, RATE, None)[..]] {
            std::fs::write(&p, bad).unwrap();
            assert_eq!(open(&p), None);
        }
        let _ = std::fs::remove_file(&p);
    }
}
