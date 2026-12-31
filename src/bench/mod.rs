//! Benchmark : cent épreuves passées l'une après l'autre par les modèles installés, avec leurs mesures.
//! Chaque modèle a sa fiche, gardée sur le disque ; la file d'attente survit à la fermeture du logiciel.

pub mod browser;
pub mod check;
pub mod epreuves;
pub mod report;

use crate::hw::Hw;
use crate::studio::media::{self, Kind};
use crate::studio::{self, State, Studio, Ticket, call, engines, history, lock, reader, video};
use check::Check;
use epreuves::{Ask, Domain, Test};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{BufRead, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum What {
    Text,
    Image,
    Video,
    Voice,
}
/// Un modèle qui peut passer des épreuves.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Subject {
    pub what: What,
    pub id: String,
    pub name: String,
    /// Sait lire une image.
    pub sees: bool,
}
impl Subject {
    pub fn takes(&self, t: &Test) -> bool {
        match t.domain {
            Domain::Image => self.what == What::Image,
            Domain::Video => self.what == What::Video,
            Domain::Voice => self.what == What::Voice,
            Domain::Vision => self.what == What::Text && self.sees,
            _ => self.what == What::Text,
        }
    }
}

/// Une question et sa réponse. Les mesures valent 0 quand elles n'ont pas pu être faites.
#[derive(Clone, Default, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Part {
    pub ask: String,
    pub answer: String,
    pub thought: String,
    pub ok: Option<bool>,
    pub why: String,
    /// Secondes avant le premier mot de la réponse : une réflexion fait attendre, elle compte.
    pub first: f32,
    /// Secondes avant le premier signe, même pensé tout bas : la question est lue.
    pub begun: f32,
    pub read_speed: f32,
    pub speed: f32,
    pub prompt: usize,
    pub tokens: usize,
    pub secs: f32,
    /// Coupée à la longueur demandée.
    pub cut: bool,
}

#[derive(Clone, Default, PartialEq, Debug, Serialize, Deserialize)]
pub enum End {
    #[default]
    Done,
    /// Le temps accordé est dépassé.
    Late,
    /// Rien n'a pu être mesuré : ce n'est pas un échec du modèle.
    Error(String),
}

#[derive(Clone, Default, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Outcome {
    pub at: u64,
    pub end: End,
    pub parts: Vec<Part>,
    /// Ce que le programme a pu vérifier.
    pub facts: Vec<(String, bool)>,
    /// Fichier créé et photo de la page, dans le dossier de la fiche.
    pub file: String,
    pub shot: String,
    /// De 1 à 5, 0 : pas noté.
    pub stars: u8,
    pub note: String,
    pub secs: f32,
}
impl Outcome {
    /// De 0 à 1. `None` : à noter, sans note possible, ou pas mesuré.
    pub fn score(&self, t: &Test) -> Option<f32> {
        if matches!(self.end, End::Error(_)) || t.domain == Domain::Speed {
            return None;
        }
        let facts = || self.facts.iter().filter(|f| f.1).count() as f32 / self.facts.len().max(1) as f32;
        match t.asks.first().map(|a| &a.check) {
            // Pas de page du tout : c'est zéro, sans demander d'avis.
            Some(Check::Page(_)) if self.file.is_empty() => Some(0.0),
            Some(Check::Page(_)) => (self.stars > 0).then(|| if self.facts.is_empty() { self.stars as f32 / 5.0 } else { (facts() + self.stars as f32 / 5.0) / 2.0 }),
            Some(Check::Stars(_)) => (self.stars > 0).then_some(self.stars as f32 / 5.0),
            _ => {
                // Une question sans verdict n'a pas pu être vérifiée, une question absente n'a pas eu le temps.
                let judged = self.parts.iter().filter(|p| p.ok.is_some()).count();
                let missing = if self.end == End::Late { t.asks.len().saturating_sub(self.parts.len()) } else { 0 };
                (judged + missing > 0).then(|| self.parts.iter().filter(|p| p.ok == Some(true)).count() as f32 / (judged + missing) as f32)
            }
        }
    }
    pub fn to_rate(&self, t: &Test) -> bool {
        t.rated() && self.stars == 0 && !matches!(self.end, End::Error(_)) && self.score(t).is_none()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Sheet {
    pub id: u64,
    pub subject: Subject,
    pub think: bool,
    pub context: usize,
    pub version: String,
    pub pc: String,
    /// Où le calcul se fait, d'après les réglages.
    pub compute: String,
    #[serde(default)]
    pub engine: String,
    pub size: u64,
    /// Secondes de chargement et octets en mémoire ; 0 : pas mesuré.
    #[serde(default)]
    pub load: f32,
    #[serde(default)]
    pub ram: u64,
    /// Couleur gardée partout pour cette fiche.
    pub color: usize,
    #[serde(default)]
    pub results: BTreeMap<String, Outcome>,
}
impl Sheet {
    pub fn dir(&self) -> PathBuf {
        root().join(self.id.to_string())
    }
    /// Le nom à montrer ; un numéro départage deux fiches du même modèle.
    pub fn label(&self, all: &[Arc<Sheet>]) -> String {
        let mut n = self.subject.name.clone();
        if self.think {
            n += " (réflexion)";
        }
        let same = |s: &&Arc<Sheet>| s.subject.name == self.subject.name && s.think == self.think;
        if all.iter().filter(same).count() > 1 {
            n += &format!(", fiche {}", all.iter().filter(same).take_while(|s| s.id != self.id).count() + 1);
        }
        n
    }
}
pub fn root() -> PathBuf {
    studio::base().join("benchmark")
}

/// Le résumé d'une fiche.
#[derive(Default, Clone, Debug)]
pub struct Sum {
    pub score: Option<f32>,
    pub done: usize,
    pub scored: usize,
    pub to_rate: usize,
    pub errors: usize,
    pub first: Option<f32>,
    pub read: Option<f32>,
    pub write: Option<f32>,
    pub secs: f32,
    pub domains: BTreeMap<Domain, f32>,
    pub levels: [Option<f32>; 5],
}
/// `only` : les seules épreuves à compter, pour comparer à égalité.
pub fn sum(s: &Sheet, only: Option<&BTreeSet<&str>>) -> Sum {
    let mut r = Sum::default();
    let (mut all, mut dom, mut lev) = ((0.0, 0.0), BTreeMap::<Domain, (f32, f32)>::new(), [(0.0f32, 0.0f32); 5]);
    // Jetons et secondes, additionnés : une longue mesure compte plus qu'une courte.
    let (mut read, mut write, mut first) = ((0.0, 0.0), (0.0, 0.0), vec![]);
    for t in epreuves::all() {
        let Some(o) = s.results.get(t.id) else { continue };
        r.done += 1;
        r.secs += o.secs;
        r.errors += matches!(o.end, End::Error(_)) as usize;
        r.to_rate += o.to_rate(t) as usize;
        if t.domain == Domain::Speed {
            for p in &o.parts {
                if t.id == "v-mot" && p.first > 0.0 {
                    first.push(p.first);
                }
                if t.id.starts_with("v-lit") && p.read_speed > 0.0 {
                    read = (read.0 + p.prompt as f32, read.1 + p.prompt as f32 / p.read_speed);
                }
                if matches!(t.id, "v-court" | "v-long") && p.speed > 0.0 {
                    write = (write.0 + p.tokens as f32, write.1 + p.tokens as f32 / p.speed);
                }
            }
        }
        if let Some(x) = o.score(t).filter(|_| only.is_none_or(|l| l.contains(t.id))) {
            r.scored += 1;
            let w = t.points();
            for c in [&mut all, dom.entry(t.domain).or_default(), &mut lev[t.level as usize - 1]] {
                *c = (c.0 + x * w, c.1 + w);
            }
        }
    }
    let rate = |c: (f32, f32)| (c.1 > 0.0).then(|| c.0 / c.1);
    r.score = rate(all);
    r.domains = dom.into_iter().filter_map(|(d, c)| Some((d, rate(c)?))).collect();
    r.levels = lev.map(rate);
    (r.read, r.write) = (rate(read), rate(write));
    r.first = (!first.is_empty()).then(|| first.iter().sum::<f32>() / first.len() as f32);
    r
}
/// Les épreuves notées sur toutes les fiches de ce genre : les seules qui se comparent honnêtement.
/// Une fiche encore sans note n'empêche pas de comparer les autres.
pub fn common(l: &[Arc<Sheet>], what: What) -> BTreeSet<&'static str> {
    let has = |s: &Sheet, t: &Test| s.results.get(t.id).is_some_and(|o| o.score(t).is_some());
    let l: Vec<_> = l.iter().filter(|s| s.subject.what == what && epreuves::all().iter().any(|t| has(s, t))).collect();
    epreuves::all().iter().filter(|t| !l.is_empty() && l.iter().all(|s| has(s, t))).map(|t| t.id).collect()
}
/// Les résumés à égalité, et ce que le chiffre compare.
pub fn fair(l: &[Arc<Sheet>]) -> (Vec<Sum>, String) {
    let sums = l.iter().map(|s| sum(s, Some(&common(l, s.subject.what)))).collect();
    let one = l.windows(2).all(|w| w[0].subject.what == w[1].subject.what);
    (sums, match l.first() {
        Some(s) if one => match common(l, s.subject.what).len() {
            0 => "Note, aucune épreuve commune".into(),
            1 => "Note sur la seule épreuve commune".into(),
            n => format!("Note sur les {n} épreuves communes"),
        },
        _ => "Note sur les épreuves communes au même genre".into(),
    })
}

// ---------------------------------------------------------------- file d'attente

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Queue {
    pub todo: VecDeque<(u64, String)>,
    pub total: usize,
    /// Minutes accordées à une question ; trois fois plus pour un projet, dix fois plus pour une vidéo.
    pub minutes: u32,
}
/// Ce qui se passe en ce moment.
#[derive(Clone, Default)]
pub struct Now {
    pub sheet: u64,
    pub test: String,
    pub ask: usize,
    pub note: String,
    pub text: String,
    pub since: Option<Instant>,
}
pub struct Plan {
    pub subjects: Vec<Subject>,
    pub tests: BTreeSet<&'static str>,
    pub think: bool,
    /// Commencer une nouvelle fiche au lieu de compléter la dernière du même modèle.
    pub fresh: bool,
    /// Refaire aussi ce qui a déjà un résultat.
    pub again: bool,
    pub minutes: u32,
}

pub const JOB: &str = "benchmark";
pub const COLORS: usize = 8;

pub struct Inner {
    studio: Studio,
    hw: Arc<OnceLock<Hw>>,
    sheets: Mutex<Vec<Arc<Sheet>>>,
    queue: Mutex<Queue>,
    now: Mutex<Now>,
    wipe: AtomicBool,
    trouble: Mutex<Option<String>>,
}
#[derive(Clone)]
pub struct Bench(Arc<Inner>);

impl Bench {
    pub fn open(studio: Studio, hw: Arc<OnceLock<Hw>>) -> Bench {
        let mut l: Vec<Arc<Sheet>> = std::fs::read_dir(root()).into_iter().flatten().flatten().filter_map(|d| Some(Arc::new(serde_json::from_slice::<Sheet>(&std::fs::read(d.path().join("fiche.json")).ok()?).ok()?))).collect();
        l.sort_by_key(|s| s.id);
        let mut queue: Queue = std::fs::read(root().join("file.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        queue.todo.retain(|(s, t)| l.iter().any(|x| x.id == *s) && epreuves::find(t).is_some());
        put_film_back();
        std::thread::spawn(browser::sweep);
        Bench(Arc::new(Inner { studio, hw, sheets: Mutex::new(l), queue: Mutex::new(queue), now: Mutex::default(), wipe: AtomicBool::new(false), trouble: Mutex::default() }))
    }
    pub fn sheets(&self) -> Vec<Arc<Sheet>> {
        lock(&self.0.sheets).clone()
    }
    pub fn queue(&self) -> Queue {
        lock(&self.0.queue).clone()
    }
    pub fn now(&self) -> Now {
        lock(&self.0.now).clone()
    }
    pub fn running(&self) -> bool {
        self.0.studio.running(JOB)
    }
    pub fn trouble(&self) -> Option<String> {
        lock(&self.0.trouble).clone()
    }

    /// Les modèles installés qui peuvent passer des épreuves.
    pub fn subjects(&self) -> Vec<Subject> {
        let s = &self.0.studio;
        let mut l: Vec<Subject> = s.choices().into_iter().map(|m| Subject { what: What::Text, id: m.id, name: m.name, sees: m.sees }).collect();
        let have = lock(&s.0.assets).clone();
        for id in have.keys() {
            let Some(a) = media::asset(id) else { continue };
            let what = match a.kind {
                Kind::Image => What::Image,
                Kind::Video if video::recipe(id).is_some() => What::Video,
                Kind::Voice => What::Voice,
                _ => continue,
            };
            l.push(Subject { what, id: id.clone(), name: a.name.into(), sees: false });
        }
        if have.contains_key(reader::MODEL) {
            l.extend(reader::stocks().map(|(id, v)| Subject { what: What::Voice, id, name: format!("Voix {}", v.name), sees: false }));
        }
        l
    }

    fn edit(&self, id: u64, f: impl FnOnce(&mut Sheet)) {
        let mut g = lock(&self.0.sheets);
        let Some(s) = g.iter_mut().find(|s| s.id == id) else { return };
        f(Arc::make_mut(s));
        let s = s.clone();
        // Écrit sous le verrou : deux changements ne se croisent pas.
        let r = serde_json::to_vec(&*s).map_err(|e| e.to_string()).and_then(|b| studio::write(&s.dir().join("fiche.json"), &b).map_err(|e| e.to_string()));
        *lock(&self.0.trouble) = r.err().map(|e| format!("Les résultats ne s'enregistrent pas : {e}"));
    }
    pub fn rate(&self, id: u64, test: &str, stars: Option<u8>, note: Option<String>) {
        self.edit(id, |s| {
            if let Some(o) = s.results.get_mut(test) {
                o.stars = stars.unwrap_or(o.stars).min(5);
                o.note = note.unwrap_or(std::mem::take(&mut o.note));
            }
        });
    }
    pub fn delete(&self, id: u64) -> Result<(), String> {
        if self.running() && lock(&self.0.queue).todo.iter().any(|q| q.0 == id) {
            return Err("Ce modèle est en train d'être testé : arrête d'abord le benchmark.".into());
        }
        std::fs::remove_dir_all(root().join(id.to_string())).map_err(|e| format!("Fiche impossible à supprimer : {e}"))?;
        lock(&self.0.sheets).retain(|s| s.id != id);
        lock(&self.0.queue).todo.retain(|q| q.0 != id);
        self.keep_queue();
        Ok(())
    }
    fn keep_queue(&self) {
        let q = lock(&self.0.queue);
        let f = root().join("file.json");
        if q.todo.is_empty() {
            let _ = std::fs::remove_file(f);
        } else if let Ok(b) = serde_json::to_vec(&*q) {
            let _ = studio::write(&f, &b);
        }
    }

    /// Ajoute à la file tout ce qui est coché, modèle après modèle, puis démarre. Rend le nombre d'épreuves ajoutées.
    pub fn launch(&self, p: &Plan) -> usize {
        let mut add = vec![];
        for s in &p.subjects {
            let tests: Vec<&Test> = epreuves::all().iter().filter(|t| p.tests.contains(t.id) && s.takes(t)).collect();
            if tests.is_empty() {
                continue;
            }
            let last = lock(&self.0.sheets).iter().rev().find(|x| x.subject.id == s.id && x.think == p.think).cloned();
            let sheet = match last.filter(|_| !p.fresh) {
                Some(x) => x,
                None => self.sheet(s, p.think),
            };
            add.extend(tests.iter().filter(|t| p.again || sheet.results.get(t.id).is_none_or(|o| matches!(o.end, End::Error(_)))).map(|t| (sheet.id, t.id.to_owned())));
        }
        let n = {
            let mut q = lock(&self.0.queue);
            add.retain(|a| !q.todo.contains(a));
            if q.todo.is_empty() {
                q.total = 0;
            }
            q.total += add.len();
            q.minutes = p.minutes.clamp(1, 600);
            q.todo.extend(add.iter().cloned());
            add.len()
        };
        self.keep_queue();
        self.resume();
        n
    }
    fn sheet(&self, s: &Subject, think: bool) -> Arc<Sheet> {
        let set = self.0.studio.settings();
        let mut g = lock(&self.0.sheets);
        let color = (0..COLORS).find(|c| g.iter().all(|x| x.color != *c)).unwrap_or(g.len() % COLORS);
        let id = history::now().max(g.last().map_or(0, |x| x.id + 1));
        let size = match s.what {
            What::Text => lock(&self.0.studio.0.models).iter().find(|m| m.id == s.id).map_or(0, |m| m.size),
            _ => media::asset(if s.id.starts_with(reader::MODEL) { reader::MODEL } else { &s.id }).map_or(0, |a| a.size()),
        };
        let x = Arc::new(Sheet {
            id, subject: s.clone(), think, context: set.context, version: env!("CARGO_PKG_VERSION").into(), pc: self.0.hw.get().map(pc).unwrap_or_default(), compute: set.compute, engine: String::new(), size, load: 0.0, ram: 0, color, results: BTreeMap::new(),
        });
        g.push(x.clone());
        drop(g);
        self.edit(id, |_| {});
        x
    }
    /// Démarre ou reprend la file.
    pub fn resume(&self) {
        if lock(&self.0.queue).todo.is_empty() {
            return;
        }
        self.0.wipe.store(false, Relaxed);
        let me = self.clone();
        self.0.studio.start(JOB, "Benchmark", move |t| me.run(t));
    }
    /// Met en pause : l'épreuve en cours sera reprise de zéro.
    pub fn pause(&self) {
        self.0.studio.stop_job(JOB);
    }
    /// Arrête et oublie ce qui restait ; les résultats obtenus sont gardés.
    pub fn stop(&self) {
        self.0.wipe.store(true, Relaxed);
        self.0.studio.stop_job(JOB);
        if !self.running() {
            lock(&self.0.queue).todo.clear();
            self.keep_queue();
        }
    }

    fn tell(&self, f: impl FnOnce(&mut Now)) {
        f(&mut lock(&self.0.now));
        self.0.studio.0.ctx.request_repaint();
    }

    fn run(&self, t: &Ticket) -> Result<String, String> {
        let (mut ready, mut made) = (0, 0);
        // La fiche dont le modèle n'a pas pu être préparé : inutile de réessayer à chaque épreuve.
        let mut broken: Option<(u64, String)> = None;
        // Après une image, le modèle reste sur le moteur qui sait les voir : on le recharge pour mesurer la suite sur le sien.
        let mut saw = false;
        loop {
            let (next, minutes, total, left) = {
                let q = lock(&self.0.queue);
                (q.todo.front().cloned(), q.minutes, q.total, q.todo.len())
            };
            let Some((id, test)) = next else { break };
            let sheet = lock(&self.0.sheets).iter().find(|s| s.id == id).cloned();
            if let (Some(sheet), Some(test)) = (sheet, epreuves::find(&test)) {
                t.note(format!("{} : {}", sheet.subject.name, test.name));
                t.progress((total - left.min(total)) as u64, total as u64);
                self.tell(|n| *n = Now { sheet: id, test: test.id.into(), since: Some(Instant::now()), ..Default::default() });
                let since = Instant::now();
                if saw && test.domain != Domain::Vision {
                    ready = 0;
                }
                saw = test.domain == Domain::Vision;
                // Un modèle qui ne se charge pas ne bloque pas les suivants.
                let mut o = match match &broken {
                    _ if ready == id => Ok(()),
                    Some((b, e)) if *b == id => Err(e.clone()),
                    _ => self.prepare(t, &sheet),
                } {
                    Ok(()) => {
                        ready = id;
                        self.pass(t, &sheet, test, minutes)
                    }
                    Err(e) => {
                        broken = Some((id, e.clone()));
                        Outcome { end: End::Error(e), ..Default::default() }
                    }
                };
                if t.stopped() {
                    break;
                }
                (o.at, o.secs) = (history::now(), since.elapsed().as_secs_f32());
                made += 1;
                self.edit(id, |s| {
                    // Ce que la personne a noté vaut pour l'ancienne réponse, pas pour la nouvelle.
                    s.results.insert(test.id.into(), o);
                });
            }
            lock(&self.0.queue).todo.pop_front();
            self.keep_queue();
        }
        if self.0.wipe.swap(false, Relaxed) {
            lock(&self.0.queue).todo.clear();
            self.keep_queue();
        }
        self.tell(|n| *n = Now::default());
        let left = lock(&self.0.queue).todo.len();
        Ok(if left > 0 { format!("En pause, {left} épreuves restent.") } else { format!("Terminé : {made} épreuves passées.") })
    }

    /// Attend que rien d'autre ne tourne, puis charge le modèle en chronométrant.
    fn prepare(&self, t: &Ticket, s: &Sheet) -> Result<(), String> {
        let st = &self.0.studio;
        self.tell(|n| n.note = "Attente de la fin des autres travaux".into());
        while ["image", "video", "voix", "musique", "chanson"].iter().any(|k| st.running(k)) && !t.stopped() {
            std::thread::sleep(Duration::from_millis(300));
        }
        if s.subject.what != What::Text {
            return Ok(());
        }
        let port = st.ensure()?;
        if studio::online::is(&s.subject.id) {
            // Rien à charger ni à mesurer ici : on vérifie seulement que le modèle est joignable.
            studio::load(port, &s.subject.id, t.flag())?;
            self.edit(s.id, |x| (x.engine, x.version) = (format!("en ligne, {}", studio::online::host(&x.subject.id)), env!("CARGO_PKG_VERSION").into()));
            return Ok(());
        }
        let busy = || call(port, "GET", "/cstudio/etat", None, Duration::from_secs(5)).is_ok_and(|v| v["waiting"].as_u64().unwrap_or(0) > 0 || v["models"].as_array().into_iter().flatten().any(|m| m["phase"].as_str().is_some_and(|p| !p.is_empty())));
        while busy() && !t.stopped() {
            std::thread::sleep(Duration::from_millis(300));
        }
        if t.stopped() {
            return Err("Arrêté.".into());
        }
        self.tell(|n| n.note = "Chargement du modèle".into());
        st.free_memory();
        std::thread::sleep(Duration::from_millis(500));
        let since = Instant::now();
        studio::load(port, &s.subject.id, t.flag())?;
        let load = since.elapsed().as_secs_f32();
        let state = call(port, "GET", "/cstudio/etat", None, Duration::from_secs(5)).unwrap_or_default();
        let ram = state["resident"].as_u64().filter(|r| *r > 0).unwrap_or_else(|| llama_ram(std::process::id()));
        let version = env!("CARGO_PKG_VERSION");
        self.edit(s.id, |x| (x.load, x.ram, x.engine, x.version) = (load, ram, state["engine"].as_str().unwrap_or("").into(), version.into()));
        Ok(())
    }

    fn pass(&self, t: &Ticket, s: &Sheet, test: &Test, minutes: u32) -> Outcome {
        let mut o = Outcome::default();
        let r = match test.domain {
            Domain::Image | Domain::Video | Domain::Voice => self.create(t, s, test, minutes, &mut o),
            _ => self.answer(t, s, test, minutes, &mut o),
        };
        if let Err(e) = r {
            o.end = e;
        }
        o
    }

    fn answer(&self, t: &Ticket, s: &Sheet, test: &Test, minutes: u32, o: &mut Outcome) -> Result<(), End> {
        // Notre moteur répondrait sans voir l'image : ce serait compter des fautes que le modèle n'a pas faites.
        if test.domain == Domain::Vision && !studio::online::is(&s.subject.id) && engines::find("llama").is_none() {
            return Err(End::Error("Lire une image demande le moteur llama.cpp, que CStudio installe à son premier démarrage.".into()));
        }
        let nonce = history::now();
        for (k, a) in test.asks.iter().enumerate() {
            self.tell(|n| (n.ask, n.text, n.note) = (k, String::new(), "Lecture de la question".into()));
            let port = self.0.studio.ensure().map_err(End::Error)?;
            let project = matches!(a.check, Check::Page(_));
            let limit = Duration::from_secs(minutes as u64 * 60 * if project { 3 } else { 1 });
            let body = request(s, test, a, nonce);
            let mut p = Part { ask: a.q.clone(), ..Default::default() };
            let mut calls = vec![];
            let end = self.ask(t, port, &body, limit, &mut p, &mut calls);
            if t.stopped() {
                return Ok(());
            }
            if let Err(End::Error(e)) = end {
                return Err(End::Error(e));
            }
            let late = end.is_err();
            if test.domain == Domain::Speed {
                // La lecture ne se mesure que sur un texte entièrement nouveau.
                p.read_speed = if test.id.starts_with("v-lit") && p.begun > 0.0 { p.prompt as f32 / p.begun } else { 0.0 };
            }
            let verdict = match &a.check {
                Check::Speed => None,
                _ if late && !matches!(a.check, Check::Stars(_) | Check::Page(_)) => Some(Err("temps dépassé".into())),
                Check::Stars(f) => {
                    o.facts = f(&p.answer);
                    None
                }
                Check::Js(name, cases) => {
                    self.tell(|n| n.note = "Exécution du code, à l'écart du PC".into());
                    match browser::run_js(&p.answer, name, cases) {
                        Ok(l) => {
                            let good = l.iter().filter(|r| r.0).count();
                            o.facts = cases.iter().zip(&l).map(|((a, w), r)| (if r.0 { format!("{name}({}) donne {w}", &a[1..a.len() - 1]) } else { format!("{name}({}) : {} au lieu de {w}", &a[1..a.len() - 1], r.1) }, r.0)).collect();
                            Some(if good == l.len() { Ok(()) } else { Err(format!("{good} essais réussis sur {}", l.len())) })
                        }
                        Err(e) => {
                            p.why = format!("Pas mesuré : {e}");
                            None
                        }
                    }
                }
                Check::Tool(want, f) => Some(tool_verdict(*want, *f, &calls, &p.answer)),
                Check::Page(probe) => {
                    self.tell(|n| n.note = "Essai de la page, à l'écart du PC".into());
                    let dir = s.dir();
                    match check::html(&p.answer) {
                        Some(h) => {
                            let (file, shot) = (format!("{}.html", test.id), format!("{}.png", test.id));
                            studio::write(&dir.join(&file), h.as_bytes()).map_err(|e| End::Error(e.to_string()))?;
                            o.file = file;
                            let _ = std::fs::remove_file(dir.join(&shot));
                            match browser::try_page(h, probe, &dir.join(&shot)) {
                                Ok(f) => o.facts = f,
                                Err(e) => p.why = format!("Pas essayée : {e}"),
                            }
                            if dir.join(&shot).is_file() {
                                o.shot = shot;
                            }
                        }
                        None => p.why = "aucune page dans la réponse".into(),
                    }
                    None
                }
                _ if p.cut && p.answer.is_empty() && !p.thought.is_empty() => Some(Err("il a réfléchi jusqu'à la limite sans répondre".into())),
                c => c.text(&p.answer),
            };
            if !calls.is_empty() {
                p.answer = format!("{}{}", p.answer, calls.iter().map(|(n, a)| format!("\n[appelle {n} avec {a}]")).collect::<String>()).trim().into();
            }
            if let Some(v) = verdict {
                p.ok = Some(v.is_ok());
                p.why = v.err().unwrap_or_default();
            }
            o.parts.push(p);
            if late {
                return Err(End::Late);
            }
        }
        Ok(())
    }

    /// Pose une question et la chronomètre.
    fn ask(&self, t: &Ticket, port: u16, body: &Value, limit: Duration, p: &mut Part, calls: &mut Vec<(String, String)>) -> Result<(), End> {
        let halt = AtomicBool::new(false);
        let over = AtomicBool::new(false);
        let since = Instant::now();
        let r = std::thread::scope(|sc| {
            // Un moteur qui n'écrit rien ne rendrait pas la main : ce fil surveille l'heure à sa place.
            sc.spawn(|| {
                while !over.load(Relaxed) {
                    if t.stopped() || since.elapsed() > limit {
                        halt.store(true, Relaxed);
                        let _ = call(port, "POST", "/cstudio/arreter", Some(&json!({"id": body["cstudio_id"]})), Duration::from_secs(5));
                        std::thread::sleep(Duration::from_millis(900));
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            });
            let r = studio::question(port, body, &halt).and_then(|(code, r)| {
                if code >= 400 {
                    let mut b = String::new();
                    let _ = r.take(1 << 20).read_to_string(&mut b);
                    let v: Value = serde_json::from_str(&b).unwrap_or_default();
                    return Err(studio::message(&v).unwrap_or(format!("Erreur {code} du moteur local.")));
                }
                read(r, since, p, calls, &mut |x, reading| {
                    self.tell(|n| {
                        n.note = if reading.is_empty() { "Réponse".into() } else { reading.into() };
                        n.text = if x.answer.is_empty() { x.thought.clone() } else { x.answer.clone() };
                    });
                    !halt.load(Relaxed)
                })
            });
            over.store(true, Relaxed);
            r
        });
        p.secs = since.elapsed().as_secs_f32();
        match r {
            _ if halt.load(Relaxed) => Err(End::Late),
            r => r.map_err(End::Error),
        }
    }

    /// Une image, une vidéo ou une voix, par le même chemin que la page CStudio.
    fn create(&self, t: &Ticket, s: &Sheet, test: &Test, minutes: u32, o: &mut Outcome) -> Result<(), End> {
        let st = &self.0.studio;
        let err = |e: &str| End::Error(e.into());
        let hw = self.0.hw.get().cloned().ok_or_else(|| err("La fiche de la machine n'est pas encore lue."))?;
        let prompt = test.asks[0].q.clone();
        let (key, times) = match test.domain {
            Domain::Image => ("image", 3),
            Domain::Video => ("video", 10),
            _ => ("voix", 1),
        };
        while st.running(key) && !t.stopped() {
            std::thread::sleep(Duration::from_millis(200));
        }
        let since = Instant::now();
        match test.domain {
            Domain::Image => {
                let a = media::asset(&s.subject.id).ok_or_else(|| err("Modèle inconnu."))?;
                media::paint(st, media::Paint { model: s.subject.id.clone(), prompt: prompt.clone(), size: (512, 512), steps: a.steps, seed: 42, from: None, strength: 0.6 }, hw);
            }
            Domain::Video => {
                let r = video::recipe(&s.subject.id).ok_or_else(|| err("Modèle inconnu."))?;
                let size = r.sizes.iter().map(|x| x.0).min_by_key(|x| x.0 * x.1).unwrap_or((480, 272));
                set_film_aside().map_err(End::Error)?;
                video::film(st, Some(video::Film::new(&s.subject.id, &prompt, size, r.fps + 1, 42, None)), hw);
            }
            _ if s.subject.id.starts_with(&format!("{}:", reader::MODEL)) => reader::read(st, s.subject.id.clone(), prompt.clone(), reader::How::default(), false),
            _ => media::speak(st, s.subject.id.clone(), prompt.clone(), 1.0),
        }
        let mut late = false;
        let job = loop {
            let j = st.job(key);
            if j.as_ref().is_none_or(|j| j.state != State::Run) {
                break j;
            }
            late |= since.elapsed() > Duration::from_secs(minutes as u64 * 60 * times);
            if late || t.stopped() {
                st.stop_job(key);
            }
            if let Some(j) = j {
                self.tell(|n| n.note = if j.total > 0 { format!("{}, {} sur {}", j.note, j.done, j.total) } else { j.note });
            }
            std::thread::sleep(Duration::from_millis(150));
        };
        let video = test.domain == Domain::Video;
        let made = match job.map(|j| (j.state, j.note)) {
            Some((State::Done, _)) if video => video::current().and_then(|f| f.done).ok_or_else(|| "La vidéo n'a pas été terminée.".to_owned()),
            Some((State::Done, note)) => Ok(PathBuf::from(note.lines().next().unwrap_or(""))),
            Some((State::Failed(e), _)) => Err(e),
            _ => Err("Le travail a disparu.".into()),
        };
        if test.domain == Domain::Voice {
            media::silence();
        }
        if video {
            put_film_back();
        }
        let secs = since.elapsed().as_secs_f32();
        st.forget(key);
        let made = match made {
            Ok(f) => f,
            Err(_) if late => return Err(End::Late),
            Err(e) => return Err(End::Error(e)),
        };
        // Le fichier vient d'être créé pour l'épreuve : il rejoint sa fiche au lieu d'encombrer le dossier des créations.
        let name = format!("{}.{}", test.id, made.extension().and_then(|e| e.to_str()).unwrap_or("bin"));
        let to = s.dir().join(&name);
        std::fs::create_dir_all(s.dir()).and_then(|()| std::fs::rename(&made, &to).or_else(|_| std::fs::copy(&made, &to).and_then(|_| std::fs::remove_file(&made)))).map_err(|e| End::Error(format!("Création impossible à ranger : {e}")))?;
        if test.domain == Domain::Voice
            && let Some(d) = wav_secs(&to)
        {
            o.facts.push((format!("{:.1} s de son créées en {secs:.1} s", d).replace('.', ","), true));
        }
        if test.domain == Domain::Image {
            o.shot = name.clone();
            o.facts.push(("L'image n'est pas vide".into(), media::picture(&to, 64).is_some_and(|i| i.pixels().iter().any(|c| *c != i.pixels()[0]))));
        }
        o.file = name;
        o.parts.push(Part { ask: prompt, secs, ..Default::default() });
        Ok(())
    }
}

fn pc(h: &Hw) -> String {
    let gpu = h.best_gpu().or(h.gpus.first()).map(|g| format!(", {} {:.0} Go", g.name, g.vram as f64 / (1u64 << 30) as f64)).unwrap_or_default();
    format!("{}, {:.0} Go de mémoire vive{gpu}", h.cpu, h.ram_total as f64 / (1u64 << 30) as f64)
}

fn request(s: &Sheet, test: &Test, a: &Ask, nonce: u64) -> Value {
    let mut msgs = a.before.clone();
    if !a.q.is_empty() {
        msgs.push(match a.image {
            Some(b) => json!({"role": "user", "content": [{"type": "image_url", "image_url": {"url": format!("data:image/png;base64,{}", studio::chat::base64(b))}}, {"type": "text", "text": a.q}]}),
            None => json!({"role": "user", "content": a.q}),
        });
    }
    if test.domain == Domain::Speed
        && let Some(q) = msgs.first_mut().and_then(|m| m["content"].as_str().map(|q| format!("[{nonce}] {q}")).map(|q| (m, q)))
    {
        // Un début unique : rien de déjà lu ne peut servir une seconde fois.
        q.0["content"] = q.1.into();
    }
    let long = a.room >= 250 && matches!(a.check, Check::Stars(_) | Check::Page(_));
    let mut v = json!({
        "model": s.subject.id, "messages": msgs, "stream": true, "stream_options": {"include_usage": true}, "return_progress": true, "cstudio_id": history::now(),
        "chat_template_kwargs": {"enable_thinking": s.think}, "max_tokens": a.room + if s.think { 3000 } else { 0 }, "seed": 42,
        "temperature": if long { 0.3 } else { 0.0 }, "top_p": 0.95, "top_k": 40, "repeat_penalty": if long { 1.05 } else { 1.0 },
    });
    if !a.tools.is_empty() {
        v["tools"] = a.tools.clone().into();
    }
    v
}

/// Lit la réponse au fil de l'eau. `step` montre l'avancement et rend faux pour arrêter.
fn read(r: impl BufRead, since: Instant, p: &mut Part, calls: &mut Vec<(String, String)>, step: &mut dyn FnMut(&Part, &str) -> bool) -> Result<(), String> {
    let (mut start, mut last, mut told, mut pieces) = (None::<Instant>, since, since, 0usize);
    for l in r.lines() {
        let l = l.map_err(|e| format!("La réponse s'est interrompue : {e}"))?;
        let Some(d) = l.strip_prefix("data:") else { continue };
        let Ok(v) = serde_json::from_str::<Value>(d.trim()) else { continue };
        if let Some(m) = studio::message(&v) {
            return Err(m);
        }
        if let (Some(a), Some(b @ 1..)) = (v["prompt_progress"]["processed"].as_u64(), v["prompt_progress"]["total"].as_u64())
            && !step(p, &format!("Lecture de la question, {} %", a * 100 / b))
        {
            return Ok(());
        }
        if let Some(n) = v["usage"]["completion_tokens"].as_u64() {
            (p.tokens, p.prompt) = (n as usize, v["usage"]["prompt_tokens"].as_u64().unwrap_or(0) as usize);
        }
        p.cut |= v["choices"][0]["finish_reason"] == "length";
        let d = &v["choices"][0]["delta"];
        let (a, b) = (d["content"].as_str().unwrap_or(""), d["reasoning_content"].as_str().unwrap_or(""));
        for c in d["tool_calls"].as_array().into_iter().flatten() {
            let i = c["index"].as_u64().unwrap_or(0).min(20) as usize;
            calls.resize(calls.len().max(i + 1), Default::default());
            calls[i].0 += c["function"]["name"].as_str().unwrap_or("");
            calls[i].1 += c["function"]["arguments"].as_str().unwrap_or("");
        }
        if a.is_empty() && b.is_empty() && !d["tool_calls"].is_array() {
            continue;
        }
        last = Instant::now();
        pieces += 1;
        if start.is_none() {
            start = Some(last);
            p.begun = since.elapsed().as_secs_f32();
        }
        if p.first == 0.0 && (!a.is_empty() || d["tool_calls"].is_array()) {
            p.first = since.elapsed().as_secs_f32();
        }
        p.answer += a;
        p.thought += b;
        if told.elapsed() > Duration::from_millis(100) || pieces == 1 {
            told = Instant::now();
            if !step(p, "") {
                break;
            }
        }
    }
    if p.tokens == 0 {
        p.tokens = pieces; // arrêtée avant le décompte du moteur
    }
    // Trop peu de mots ne donnent pas une vitesse fiable.
    if let Some(s) = start.filter(|_| p.tokens >= 16 && pieces > 1) {
        p.speed = (p.tokens - 1) as f32 / (last - s).as_secs_f32().max(0.001);
    }
    p.answer = p.answer.trim().into();
    Ok(())
}

/// La mémoire du llama-server lancé par ce programme ; 0 s'il n'y en a pas. La mémoire libre du PC bouge trop pour servir de mesure.
fn llama_ram(own: u32) -> u64 {
    let l = crate::sys::processes();
    let up = |pid: u32| l.iter().find(|p| p.pid == pid).map_or(0, |p| p.parent);
    let ours = |pid: u32| std::iter::successors(Some(pid), |p| Some(up(*p)).filter(|p| *p != 0)).take(6).any(|p| p == own);
    l.iter().filter(|p| p.name.to_lowercase().starts_with("llama-server") && ours(p.pid)).map(|p| mapped(p.pid).unwrap_or(p.ram)).max().unwrap_or(0)
}
/// Mémoire vive occupée, fichier du modèle compris : la part privée l'oublierait.
#[cfg(windows)]
fn mapped(pid: u32) -> Option<u64> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    #[repr(C)]
    #[derive(Default)]
    struct Counters {
        size: u32,
        faults: u32,
        peak: usize,
        now: usize,
        rest: [usize; 6],
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn K32GetProcessMemoryInfo(h: *mut std::ffi::c_void, c: *mut Counters, size: u32) -> i32;
    }
    let size = size_of::<Counters>() as u32;
    let mut c = Counters { size, ..Default::default() };
    // SAFETY: descripteur fermé avant de sortir, structure à sa taille annoncée.
    let ok = unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let ok = K32GetProcessMemoryInfo(h.0, &mut c, size);
        let _ = CloseHandle(h);
        ok
    };
    (ok != 0).then_some(c.now as u64)
}
#[cfg(not(windows))]
fn mapped(_: u32) -> Option<u64> {
    None
}

fn tool_verdict(want: Option<&str>, f: fn(&Value) -> Result<(), String>, calls: &[(String, String)], answer: &str) -> Result<(), String> {
    match (want, calls) {
        (None, []) => f(&answer.into()),
        (None, [c, ..]) => Err(format!("il a appelé « {} » sans raison", c.0)),
        (Some(_), []) if answer.contains("\"arguments\"") => Err("il a écrit l'appel dans sa réponse au lieu de le faire : l'outil n'aurait pas été lancé".into()),
        (Some(w), []) => Err(format!("il n'a pas appelé « {w} »")),
        (Some(w), [c, ..]) if c.0 != w => Err(format!("il a appelé « {} » au lieu de « {w} »", c.0)),
        (Some(_), [c, ..]) => f(&serde_json::from_str(&c.1).map_err(|_| "les valeurs sont illisibles")?),
    }
}

fn wav_secs(f: &Path) -> Option<f32> {
    let b = std::fs::read(f).ok()?;
    let rate = u32::from_le_bytes(b.get(28..32)?.try_into().ok()?);
    (b.starts_with(b"RIFF") && rate > 0).then(|| (b.len() - 44.min(b.len())) as f32 / rate as f32)
}

/// La vidéo en cours de la personne est mise à l'abri pendant l'épreuve.
fn set_film_aside() -> Result<(), String> {
    let (film, safe) = (studio::base().join("film"), studio::base().join("film-avant-benchmark"));
    if film.is_dir() && !safe.exists() {
        std::fs::rename(film, safe).map_err(|e| format!("La vidéo en cours n'a pas pu être mise à l'abri : {e}"))?;
    }
    Ok(())
}
fn put_film_back() {
    let (film, safe) = (studio::base().join("film"), studio::base().join("film-avant-benchmark"));
    if safe.is_dir() {
        let _ = std::fs::remove_dir_all(&film);
        let _ = std::fs::rename(safe, film);
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn sheet(name: &str, results: Vec<(&str, Outcome)>) -> Arc<Sheet> {
        let subject = Subject { what: What::Text, id: name.into(), name: name.into(), sees: false };
        Arc::new(Sheet { id: name.len() as u64, subject, think: false, context: 8192, version: "1".into(), pc: "un PC".into(), compute: "auto".into(), engine: "cstudio".into(), size: 1 << 30, load: 1.5, ram: 1 << 30, color: name.len() % COLORS, results: results.into_iter().map(|(k, v)| (k.into(), v)).collect() })
    }
    pub fn judged(l: &[bool]) -> Outcome {
        Outcome { parts: l.iter().map(|ok| Part { ok: Some(*ok), answer: "réponse".into(), ..Default::default() }).collect(), ..Default::default() }
    }
    fn t(id: &str) -> &'static Test {
        epreuves::find(id).unwrap()
    }

    #[test]
    fn scores_are_never_invented() {
        assert_eq!(judged(&[true, true, false, true]).score(t("m-base")), Some(0.75));
        assert_eq!(Outcome { end: End::Error("panne".into()), ..judged(&[true]) }.score(t("m-base")), None);
        // Deux réponses justes sur quatre, puis plus de temps : la moitié.
        assert_eq!(Outcome { end: End::Late, ..judged(&[true, true]) }.score(t("m-base")), Some(0.5));
        assert_eq!(judged(&[true]).score(t("v-mot")), None);
        let mut o = Outcome { facts: vec![("a".into(), true), ("b".into(), false)], ..Default::default() };
        assert!(o.score(t("r-mail")).is_none() && o.to_rate(t("r-mail")));
        o.stars = 4;
        assert_eq!(o.score(t("r-mail")), Some(0.8));
        assert_eq!(o.score(t("p-tetris")), Some(0.0), "sans page, pas de note");
        o.file = "x.html".into();
        assert_eq!(o.score(t("p-tetris")), Some(0.65));
        o.stars = 0;
        assert!(o.to_rate(t("p-tetris")));
        // Un code qui n'a pas pu être exécuté ne compte pas comme faux.
        let o = Outcome { parts: vec![Part::default()], ..Default::default() };
        assert!(o.score(t("x-pair")).is_none() && !o.to_rate(t("x-pair")));
    }

    #[test]
    fn sums_and_common_ground() {
        let speed = |p: Part| Outcome { parts: vec![p], ..Default::default() };
        let a = sheet("a", vec![
            ("m-base", judged(&[true])), ("l-piege", judged(&[false])), ("r-mail", Outcome::default()),
            ("v-court", speed(Part { speed: 10.0, tokens: 100, ..Default::default() })), ("v-long", speed(Part { speed: 20.0, tokens: 300, ..Default::default() })),
            ("v-lit1", speed(Part { read_speed: 50.0, prompt: 500, ..Default::default() })), ("v-mot", speed(Part { first: 0.4, ..Default::default() })),
        ]);
        let s = sum(&a, None);
        assert!((s.score.unwrap() - 10.0 / 60.0).abs() < 1e-6, "{s:?}");
        assert_eq!((s.done, s.scored, s.to_rate, s.errors), (7, 2, 1, 0));
        assert!((s.write.unwrap() - 16.0).abs() < 0.01 && (s.read.unwrap() - 50.0).abs() < 0.01 && s.first == Some(0.4));
        assert_eq!((s.levels[0], s.levels[1], s.levels[4]), (Some(1.0), None, Some(0.0)));
        let bb = sheet("bb", vec![("m-base", judged(&[true]))]);
        let both = common(&[a.clone(), bb, sheet("ccc", vec![])], What::Text);
        assert_eq!(both.iter().copied().collect::<Vec<_>>(), ["m-base"]);
        assert_eq!(sum(&a, Some(&both)).score, Some(1.0));
        assert!(common(&[], What::Text).is_empty() && common(&[a], What::Image).is_empty());
    }

    #[test]
    fn reads_an_answer_and_its_calls() {
        let feed = "data: {\"prompt_progress\":{\"processed\":1,\"total\":2}}\n\ndata: {\"choices\":[{\"delta\":{\"reasoning_content\":\"hum\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\" Bon\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"jour \"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"name\":\"meteo\",\"arguments\":\"{\\\"ville\\\":\"}}]}}]}\n\ndata: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"Ouagadougou\\\"}\"}}]},\"finish_reason\":\"length\"}],\"usage\":{\"prompt_tokens\":9,\"completion_tokens\":4}}\n\ndata: [DONE]\n";
        let (mut p, mut calls) = (Part::default(), vec![]);
        read(feed.as_bytes(), Instant::now(), &mut p, &mut calls, &mut |_, _| true).unwrap();
        assert_eq!((p.answer.as_str(), p.thought.as_str(), p.prompt, p.tokens, p.cut), ("Bonjour", "hum", 9, 4, true));
        assert!(p.begun > 0.0 && p.first >= p.begun);
        let mut q = Part::default();
        read("data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"hum\"}}]}\n\ndata: [DONE]\n".as_bytes(), Instant::now(), &mut q, &mut vec![], &mut |_, _| true).unwrap();
        assert!(q.begun > 0.0 && q.first == 0.0, "penser n'est pas encore répondre");
        assert_eq!(p.speed, 0.0, "quatre morceaux ne font pas une vitesse");
        let Check::Tool(w, f) = &t("o-un").asks[0].check else { panic!() };
        assert_eq!(tool_verdict(*w, *f, &calls, ""), Ok(()));
        assert!(tool_verdict(*w, *f, &[], "Il fait beau").is_err() && tool_verdict(*w, *f, &[("autre".into(), "{}".into())], "").is_err());
        assert!(tool_verdict(*w, *f, &[], "{\"name\":\"meteo\",\"arguments\":{}}").unwrap_err().contains("dans sa réponse"));
        let Check::Tool(w, f) = &t("o-rien").asks[0].check else { panic!() };
        assert!(tool_verdict(*w, *f, &calls, "4").is_err() && tool_verdict(*w, *f, &[], "4").is_ok());
        assert!(read("data: {\"error\":{\"message\":\"plus de place\"}}\n".as_bytes(), Instant::now(), &mut Part::default(), &mut vec![], &mut |_, _| true).is_err());
    }

    #[test]
    fn requests_fit_the_test() {
        let s = sheet("a", vec![]);
        let v = request(&s, t("v-suite"), &t("v-suite").asks[1], 77);
        assert!(v["messages"][0]["content"].as_str().unwrap().starts_with("[77] ") && v["messages"].as_array().unwrap().len() == 3);
        let v = request(&s, t("i-couleur"), &t("i-couleur").asks[0], 1);
        assert!(v["messages"][0]["content"][0]["image_url"]["url"].as_str().unwrap().starts_with("data:image/png;base64,iVBO"));
        let v = request(&s, t("o-suite"), &t("o-suite").asks[1], 1);
        assert!(v["messages"].as_array().unwrap().len() == 3 && v["tools"].as_array().unwrap().len() == 2);
        assert!(!s.subject.takes(t("i-couleur")) && s.subject.takes(t("m-base")) && !s.subject.takes(t("a-objet")));
    }

    #[test]
    fn the_memory_of_a_program_is_read() {
        let own = std::process::id();
        #[cfg(windows)]
        assert!(mapped(own).unwrap() > 1 << 20 && mapped(u32::MAX - 3).is_none());
        assert_eq!(llama_ram(own), 0, "ces essais ne lancent pas llama.cpp");
    }

    #[test]
    fn sheets_survive_a_rereading() {
        let s = sheet("a", vec![("m-base", Outcome { stars: 3, note: "bien".into(), end: End::Late, ..judged(&[true]) })]);
        let back: Sheet = serde_json::from_slice(&serde_json::to_vec(&*s).unwrap()).unwrap();
        let o = &back.results["m-base"];
        assert!(o.stars == 3 && o.note == "bien" && o.end == End::Late && o.parts[0].ok == Some(true));
    }
}
