//! Le cœur commun des applications Android et iPhone : le moteur CStudio, les discussions et les réglages.
//!
//! Une seule porte, [`call`] : une demande JSON entre, une réponse JSON sort. Kotlin et Swift dessinent, téléchargent et
//! lisent l'état du téléphone. Une réponse du modèle se calcule en tâche de fond et se suit avec l'action « lire ».

pub mod catalogue;
mod ffi;
pub mod hub;
mod making;
mod talks;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use catalogue::{Card, Fit, IMAGE, TEXT, VOICE};
use cstudio::chat::{self, Event, Parser};
use cstudio::experts::Limits;
use cstudio::gguf::Gguf;
use cstudio::model::{ARCHS, Config};
use cstudio::paint;
use cstudio::reader::{self, How, STOCKS, Sheet};
use cstudio::script::{self, MOODS};
use cstudio::session::{Engine, Options, Setup};
use cstudio::speak::{RATE, Speaker};
use making::{Made, Work};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use talks::{Msg, Talk};

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Au-delà, la mémoire de la discussion pèse trop sur un téléphone.
const CONTEXT: usize = 8192;

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    modele: String,
    modele_voix: String,
    modele_image: String,
    /// La voix choisie pour lire, par son nom.
    voix: String,
    consignes: String,
    temperature: f32,
    reflechir: bool,
    longueur: usize,
}
impl Default for Settings {
    fn default() -> Self {
        Settings { modele: String::new(), modele_voix: String::new(), modele_image: String::new(), voix: String::new(), consignes: String::new(), temperature: 0.7, reflechir: false, longueur: 1024 }
    }
}

/// La réponse en cours, relue par l'écran plusieurs fois par seconde.
#[derive(Clone, Default, Serialize)]
struct Live {
    /// La discussion à laquelle elle appartient.
    id: u64,
    /// chargement, lecture, reponse, fini
    phase: &'static str,
    /// Part de la question déjà lue, de 0 à 1.
    lu: f32,
    texte: String,
    reflexion: String,
    /// Tokens par seconde, mesurés.
    vitesse: f32,
    erreur: String,
}

struct Core {
    dir: PathBuf,
    settings: Mutex<Settings>,
    live: Mutex<Live>,
    busy: AtomicBool,
    stop: Arc<AtomicBool>,
    /// Le modèle en mémoire. Gardé entre deux questions : le recharger prend plusieurs secondes.
    engine: Mutex<Option<(String, Engine)>>,
    /// La voix en mémoire, pour la même raison.
    speaker: Mutex<Option<(String, Speaker)>>,
    work: Mutex<Work>,
}

static CORE: OnceLock<Core> = OnceLock::new();

fn core() -> Result<&'static Core, String> {
    CORE.get().ok_or_else(|| "Le cœur n'est pas démarré.".into())
}

/// Un nom de fichier, jamais un chemin : il vient de l'interface et désigne un modèle ou une discussion.
fn plain(id: &str) -> Result<&str, String> {
    let ok = !id.is_empty() && id.len() <= 120 && !id.starts_with('.') && id.chars().all(|c| c.is_alphanumeric() || "-_. ()".contains(c));
    if ok { Ok(id) } else { Err("Nom invalide.".into()) }
}

/// Écrit à côté puis renomme : une coupure ne laisse jamais un fichier à moitié écrit.
pub(crate) fn write(p: &Path, v: &impl Serialize) -> Result<(), String> {
    let tmp = p.with_extension("tmp");
    let b = serde_json::to_vec(v).map_err(|e| e.to_string())?;
    std::fs::write(&tmp, b).and_then(|()| std::fs::rename(&tmp, p)).map_err(|e| format!("Écriture impossible : {e}"))
}
pub(crate) fn read<T: for<'a> Deserialize<'a>>(p: &Path) -> Option<T> {
    serde_json::from_slice(&std::fs::read(p).ok()?).ok()
}

/// Le moteur sait-il lire ce fichier ? Rend son genre.
fn examine(p: &Path) -> Result<&'static str, String> {
    let g = Gguf::open(p).map_err(|_| "Ce fichier n'est pas un modèle lisible.".to_owned())?;
    if paint::knows(p) {
        return Ok(IMAGE);
    }
    if !ARCHS.contains(&g.arch()) {
        return Err(if g.arch().is_empty() { "CStudio ne reconnaît pas ce modèle.".into() } else { format!("CStudio ne sait pas encore lire les modèles « {} ».", g.arch()) });
    }
    let c = Config::new(&g)?;
    if c.experts > 0 {
        return Err("Les modèles à experts sont trop gros pour un téléphone.".into());
    }
    // 42 et 142 : les poids à trois valeurs, que le moteur range à sa façon.
    if g.tensors.iter().any(|(n, t)| n.starts_with("blk.") && t.ty().is_none() && ![42, 142].contains(&t.raw)) {
        return Err("Cette version est compressée d'une façon que CStudio ne sait pas encore lire. Choisis-en une autre.".into());
    }
    Ok(TEXT)
}

fn size_of(p: &Path) -> Option<u64> {
    std::fs::metadata(p).ok().filter(|m| m.is_file()).map(|m| m.len())
}

impl Core {
    fn models(&self) -> PathBuf {
        self.dir.join("modeles")
    }
    fn file(&self, id: &str) -> Result<PathBuf, String> {
        Ok(self.models().join(format!("{}.gguf", plain(id)?)))
    }

    /// Le catalogue, puis les modèles ajoutés : ceux de Hugging Face ont leur fiche, les fichiers copiés seuls n'en ont pas.
    fn cards(&self) -> Vec<(Card, &'static str)> {
        let mut v: Vec<(Card, &'static str)> = catalogue::cards().into_iter().map(|c| (c, "catalogue")).collect();
        let mut more: Vec<PathBuf> = std::fs::read_dir(self.models()).into_iter().flatten().flatten().map(|e| e.path()).collect();
        more.sort();
        let ends = |p: &Path, x: &str| p.extension().is_some_and(|e| e == x);
        for p in more.iter().filter(|p| ends(p, "json")) {
            if let Some(c) = read::<Card>(p).filter(|c| p.file_stem().is_some_and(|s| *s == *c.id) && (hub::sound(c) || c.depot.is_empty() && c.fichiers.len() == 1 && plain(&c.fichiers[0].nom).is_ok())) {
                let from = if c.depot.is_empty() { "fichier" } else { "hf" };
                v.push((c, from));
            }
        }
        for p in more.iter().filter(|p| ends(p, "gguf")) {
            let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
            if !v.iter().any(|(c, _)| c.fichiers.iter().any(|f| f.nom == name)) && let Some(n) = size_of(p) {
                v.push((self.own(name.trim_end_matches(".gguf"), &name, TEXT, n), "fichier"));
            }
        }
        v
    }
    /// La fiche d'un fichier que l'utilisateur a copié lui-même.
    fn own(&self, id: &str, name: &str, kind: &str, size: u64) -> Card {
        let fast = id.to_lowercase().contains("lcm");
        Card {
            id: id.into(), nom: id.into(), description: "Ajouté depuis un fichier.".into(), genre: kind.into(),
            fichiers: vec![catalogue::Part { nom: name.into(), taille: size, ..Default::default() }],
            etapes: if fast { 4 } else { 20 }, guide: if fast { 1.5 } else { 7.0 }, lcm: fast, ..Default::default()
        }
    }
    fn installed(&self, c: &Card) -> bool {
        c.fichiers.iter().all(|f| size_of(&self.models().join(&f.nom)) == Some(f.taille))
    }
    /// Le modèle réglé pour ce genre, sinon le premier installé.
    fn chosen(&self, kind: &str) -> Option<Card> {
        let set = lock(&self.settings);
        let id = match kind {
            VOICE => &set.modele_voix,
            IMAGE => &set.modele_image,
            _ => &set.modele,
        };
        let mut v: Vec<Card> = self.cards().into_iter().map(|c| c.0).filter(|c| c.genre == kind && self.installed(c)).collect();
        let at = v.iter().position(|c| c.id == *id).unwrap_or(0);
        (at < v.len()).then(|| v.swap_remove(at))
    }
    fn speeds(&self) -> serde_json::Map<String, Value> {
        read(&self.dir.join("vitesses.json")).unwrap_or_default()
    }

    /// Le catalogue et les modèles présents, dans l'ordre où l'écran les montre.
    fn list(&self) -> Value {
        let (total, speeds, cards) = (cstudio::os::memory().1, self.speeds(), self.cards());
        let known: Vec<Card> = cards.iter().filter(|c| c.1 == "catalogue").map(|c| c.0.clone()).collect();
        cards
            .iter()
            .map(|(c, from)| {
                let here = |f: &catalogue::Part| self.models().join(&f.nom);
                let got: u64 = c.fichiers.iter().map(|f| size_of(&here(f)).filter(|n| *n == f.taille).or_else(|| size_of(&here(f).with_extension("part"))).unwrap_or(0)).sum();
                let mut v = json!({
                    "id": c.id, "nom": c.nom, "description": c.description, "genre": c.genre, "libre": c.libre || (c.genre == TEXT && ["abliterated", "uncensored", "heretic"].iter().any(|w| c.nom.to_lowercase().contains(w))), "depot": c.depot, "origine": from, "taille": c.size(),
                    "verdict": catalogue::fit(&c.genre, c.size(), total).id(), "conseille": *from == "catalogue" && catalogue::advised(&known, &c.genre, c.libre, total) == Some(&c.id),
                    "installe": self.installed(c), "recu": got,
                    "fichiers": c.fichiers.iter().map(|f| json!({"chemin": here(f), "partiel": here(f).with_extension("part"), "adresse": f.adresse, "taille": f.taille, "sha256": f.sha256})).collect::<Vec<_>>(),
                });
                if let Some(s) = speeds.get(&c.id) {
                    v["vitesse"] = s.clone();
                }
                v
            })
            .collect()
    }

    /// Une fiche choisie dans Hugging Face rejoint les modèles ; l'application la télécharge ensuite comme les autres.
    fn adopt(&self, v: &Value) -> Result<Value, String> {
        let c: Card = serde_json::from_value(v.clone()).map_err(|_| "Fiche illisible.")?;
        if !hub::sound(&c) || catalogue::fit(&c.genre, c.size(), cstudio::os::memory().1) == Fit::TooBig {
            return Err("Ce modèle ne peut pas être installé sur ce téléphone.".into());
        }
        write(&self.models().join(format!("{}.json", c.id)), &c)?;
        Ok(json!({"id": c.id}))
    }

    /// Tous les fichiers sont là : le moteur les ouvre vraiment avant que le modèle soit proposé.
    fn verify(&self, id: &str) -> Result<Value, String> {
        let known = self.cards().into_iter().map(|c| c.0).find(|c| c.id == id);
        let alone = !self.models().join(format!("{id}.json")).is_file() && known.as_ref().is_none_or(|c| c.depot.is_empty());
        let c = known.ok_or("Ce modèle n'est pas là.")?;
        let at = |i: usize| self.models().join(&c.fichiers[i].nom);
        let r = if c.genre == VOICE { Speaker::open(&at(0), &at(1), Some(&at(2)), 1).map(|_| VOICE) } else { examine(&at(0)) };
        let kind = match r {
            Ok(k) if alone => {
                write(&self.models().join(format!("{id}.json")), &self.own(id, &c.fichiers[0].nom, k, c.size()))?;
                k
            }
            Ok(k) if k == c.genre => k,
            r => {
                self.remove(&c)?;
                return Err(r.err().unwrap_or("Ce n'est pas le genre de modèle attendu. Il a été retiré.".into()));
            }
        };
        Ok(json!({"genre": kind}))
    }

    fn remove(&self, c: &Card) -> Result<(), String> {
        for f in &c.fichiers {
            let p = self.models().join(&f.nom);
            for p in [p.with_extension("part"), p] {
                if p.exists() {
                    std::fs::remove_file(&p).map_err(|e| format!("Suppression impossible : {e}"))?;
                }
            }
        }
        let card = self.models().join(format!("{}.json", c.id));
        if card.is_file() { std::fs::remove_file(card).map_err(|e| format!("Suppression impossible : {e}")) } else { Ok(()) }
    }

    /// Un téléphone n'a de la place que pour un modèle à la fois.
    fn drop_all(&self) {
        *lock(&self.engine) = None;
        *lock(&self.speaker) = None;
    }

    /// Lance une création en tâche de fond, si rien d'autre ne calcule.
    fn start(&'static self, kind: &'static str, job: impl FnOnce(&'static Core) -> Result<String, String> + Send + 'static) -> Result<Value, String> {
        if self.busy.swap(true, Relaxed) {
            return Err("Un calcul est déjà en cours.".into());
        }
        self.stop.store(false, Relaxed);
        *lock(&self.work) = Work { genre: kind, phase: "chargement", ..Default::default() };
        let run = move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(self))).unwrap_or_else(|_| {
                self.drop_all();
                Err("Le moteur s'est arrêté. Réessaie, ou libère de la mémoire.".into())
            });
            let mut w = lock(&self.work);
            w.phase = "fini";
            match r {
                Ok(f) => (w.fait, w.fichier) = (1.0, f),
                // S'arrêter à la demande n'est pas une erreur.
                Err(e) => w.erreur = if self.stop.load(Relaxed) { String::new() } else { e },
            }
            self.busy.store(false, Relaxed);
        };
        std::thread::Builder::new().name("creation".into()).stack_size(8 << 20).spawn(run).map(|_| Value::Null).map_err(|e| {
            self.busy.store(false, Relaxed);
            e.to_string()
        })
    }

    /// Lit un texte à voix haute, dans un fichier.
    fn speak(&self, text: &str, voice: &str, how: &How) -> Result<String, String> {
        let since = Instant::now();
        let stock = STOCKS.iter().find(|s| s.name == voice).unwrap_or(&STOCKS[0]);
        let list = script::pieces(text);
        if list.is_empty() {
            return Err("Rien à lire dans ce texte.".into());
        }
        let c = self.chosen(VOICE).ok_or("Installe d'abord une voix.")?;
        let at = |i: usize| self.models().join(&c.fichiers[i].nom);
        *lock(&self.engine) = None;
        let mut g = lock(&self.speaker);
        if g.as_ref().is_none_or(|s| s.0 != c.id) {
            *g = None;
            *g = Some((c.id.clone(), Speaker::open(&at(0), &at(1), Some(&at(2)), cstudio::os::physical_cores())?));
        }
        let speaker = &g.as_ref().ok_or("La voix n'est pas chargée.")?.1;
        let print = std::fs::read(at(3 + stock.print)).ok().and_then(|b| reader::floats(&b)).ok_or("Cette voix est illisible. Retire-la puis réinstalle-la.")?;
        let tints: Vec<(String, f32)> = stock.tints.iter().map(|t| (t.0.into(), t.1)).collect();
        let m = Made { fichier: format!("voix-{}.wav", making::now()), genre: VOICE.into(), texte: text.into(), detail: stock.name.into(), quand: making::now(), ..Default::default() };
        let path = making::folder(&self.dir).join(&m.fichier);
        let part = path.with_extension("part");
        let said = (|| {
            let io = |e: std::io::Error| format!("Le son n'a pas pu être enregistré : {e}");
            let mut file = Sheet::new(&part).map_err(io)?;
            let all: usize = list.iter().map(|p| p.text.chars().count()).sum();
            let mut told = 0;
            lock(&self.work).phase = "calcul";
            for (k, p) in list.iter().enumerate() {
                let long = p.text.chars().count();
                let (from, mut bad) = (file.many, None);
                reader::say(speaker, &print, &tints, p, how, &mut |x| {
                    if let Err(e) = file.add(&reader::pcm(x)) {
                        bad = Some(io(e));
                        return false;
                    }
                    // Quatorze lettres par seconde de parole : de quoi estimer où en est le morceau.
                    let here = ((file.many - from) as f32 / RATE as f32 * 14.0 * how.speed).min(long as f32 * 0.97);
                    lock(&self.work).fait = (told as f32 + here) / all as f32;
                    !self.stop.load(Relaxed)
                })?;
                if let Some(e) = bad {
                    return Err(e);
                }
                if self.stop.load(Relaxed) {
                    return Err("Arrêté.".into());
                }
                told += long;
                if k + 1 < list.len() {
                    file.add(&vec![0; (p.pause / how.speed.max(0.5) * RATE as f32) as usize]).map_err(io)?;
                }
            }
            let secs = file.many as f32 / RATE as f32;
            file.close().map_err(io)?;
            std::fs::rename(&part, &path).map_err(io)?;
            Ok(secs)
        })();
        let secs = said.inspect_err(|_| {
            let _ = std::fs::remove_file(&part);
        })?;
        making::save(&self.dir, &Made { duree: secs, calcul: since.elapsed().as_secs_f32(), ..m.clone() })?;
        Ok(m.fichier)
    }

    /// Dessine une image. Une description en français passe d'abord par le modèle de texte, s'il y en a un.
    fn paint(&self, text: &str, avoid: &str, size: (usize, usize), seed: u64) -> Result<String, String> {
        let since = Instant::now();
        let c = self.chosen(IMAGE).ok_or("Installe d'abord un modèle d'images.")?;
        *lock(&self.speaker) = None;
        let mut english = String::new();
        if making::french(text) && self.chosen(TEXT).is_some() {
            lock(&self.work).phase = "traduction";
            english = self.translate(text).unwrap_or_default();
            if self.stop.load(Relaxed) {
                return Err("Arrêté.".into());
            }
        }
        self.drop_all();
        lock(&self.work).phase = "chargement";
        let ask = paint::Ask {
            prompt: if english.is_empty() { text } else { &english }, avoid, size, steps: c.etapes.clamp(1, 50), guide: c.guide.clamp(1.0, 15.0), seed,
            way: if c.lcm { paint::Way::Lcm } else { paint::Way::Euler }, from: None,
        };
        let img = paint::paint(&self.models().join(&c.fichiers[0].nom), &ask, cstudio::os::physical_cores(), &mut |e| {
            let mut w = lock(&self.work);
            match e {
                paint::Event::Load => {}
                paint::Event::Draw(p) => (w.phase, w.fait) = ("calcul", p),
                paint::Event::View(p) => {
                    if std::fs::write(self.dir.join("apercu.png"), making::png(p)).is_ok() {
                        w.vue += 1;
                    }
                }
                paint::Event::Finish(p) => (w.phase, w.fait) = ("finition", p),
            }
            !self.stop.load(Relaxed)
        })?;
        let m = Made {
            fichier: format!("image-{}.png", making::now()), genre: IMAGE.into(), texte: text.into(), traduit: english.clone(), detail: format!("{} × {}, {}", img.w, img.h, c.nom),
            quand: making::now(), duree: 0.0, calcul: since.elapsed().as_secs_f32(),
        };
        std::fs::write(making::folder(&self.dir).join(&m.fichier), making::png(&img)).map_err(|e| format!("L'image n'a pas pu être enregistrée : {e}"))?;
        making::save(&self.dir, &m)?;
        Ok(m.fichier)
    }

    fn translate(&self, text: &str) -> Result<String, String> {
        let c = self.chosen(TEXT).ok_or("Aucun modèle.")?;
        let mut g = lock(&self.engine);
        let e = self.load(&c, &mut g)?;
        let set = Settings { consignes: "Translate the user's image description from French to English. Reply with the translation only.".into(), ..Default::default() };
        let t = Talk { msgs: vec![Msg { user: true, text: text.into(), ..Default::default() }], ..Default::default() };
        let (_, ids) = prompt(e, &t, &set, 160)?;
        let mut said = String::new();
        let mut p = Parser::new(&[], vec![], false);
        let mut l = Live::default();
        e.generate(&ids, &Options { max: 160, temperature: 0.0, seed: 1, ..Default::default() }, &mut |s, _| {
            sort(p.push(s, false), &mut l);
            !self.stop.load(Relaxed)
        })?;
        sort(p.push("", true), &mut l);
        said += l.texte.trim().lines().next().unwrap_or("").trim_matches(['"', '«', '»', ' ']);
        Ok(said)
    }

    /// Met un modèle de texte en mémoire, ou garde celui qui y est déjà.
    fn load<'a>(&self, c: &Card, g: &'a mut Option<(String, Engine)>) -> Result<&'a mut Engine, String> {
        if g.as_ref().is_none_or(|e| e.0 != c.id) {
            *g = None; // l'ancien rend sa mémoire avant que le nouveau n'en prenne
            *lock(&self.speaker) = None;
            let need = catalogue::need(TEXT, c.size());
            let (free, total) = cstudio::os::memory();
            if need > total / 10 * 7 {
                return Err("Ce modèle demande plus de mémoire que ce téléphone n'en a.".into());
            }
            // iOS ferme sans prévenir l'application qui dépasse sa part ; Android récupère celle des autres.
            if cfg!(target_os = "ios") && need > free {
                return Err("Il n'y a pas assez de mémoire libre pour ce modèle. Ferme d'autres applications ou choisis-en un plus petit.".into());
            }
            let s = Setup { threads: cstudio::os::physical_cores(), limits: Limits { keep_free: 0, max: 0, vram: false }, mirror: None };
            let mut e = Engine::open(&self.models().join(&c.fichiers[0].nom), s)?;
            e.model.cfg.ctx = e.model.cfg.ctx.min(CONTEXT);
            *g = Some((c.id.clone(), e));
        }
        Ok(&mut g.as_mut().ok_or("Le modèle n'est pas chargé.")?.1)
    }

    /// Lance une réponse, si aucune n'est en cours.
    fn ask(&'static self, id: Option<u64>, text: &str) -> Result<Value, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("Le message est vide.".into());
        }
        let set = lock(&self.settings).clone();
        let card = self.chosen(TEXT).ok_or("Installe d'abord un modèle.")?;
        if self.busy.swap(true, Relaxed) {
            return Err("Une réponse est déjà en cours.".into());
        }
        let start = || {
            let mut t = match id {
                Some(id) => talks::load(&self.dir, id).ok_or("Cette discussion n'existe plus.")?,
                None => talks::new(&self.dir, text),
            };
            t.msgs.push(Msg { user: true, text: text.into(), ..Default::default() });
            t.model.clone_from(&card.nom);
            talks::save(&self.dir, &t)?;
            Ok::<Talk, String>(t)
        };
        let t = start().inspect_err(|_| self.busy.store(false, Relaxed))?;
        self.stop.store(false, Relaxed);
        *lock(&self.live) = Live { id: t.id, phase: "chargement", ..Default::default() };
        let id = t.id;
        std::thread::Builder::new()
            .name("reponse".into())
            .stack_size(8 << 20)
            .spawn(move || {
                // Une panique du moteur ne doit pas laisser l'écran attendre pour toujours.
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.answer(t, &set, &card)));
                let error = match r {
                    Ok(Ok(())) => String::new(),
                    Ok(Err(e)) => e,
                    Err(_) => {
                        *lock(&self.engine) = None;
                        "Le moteur s'est arrêté. Réessaie, ou choisis un modèle plus petit.".into()
                    }
                };
                let mut l = lock(&self.live);
                (l.phase, l.erreur) = ("fini", error);
                self.busy.store(false, Relaxed);
            })
            .map_err(|e| {
                self.busy.store(false, Relaxed);
                e.to_string()
            })?;
        Ok(json!({"id": id}))
    }

    fn answer(&self, mut t: Talk, set: &Settings, card: &Card) -> Result<(), String> {
        let mut g = lock(&self.engine);
        let e = self.load(card, &mut g)?;
        if self.stop.load(Relaxed) {
            return Ok(());
        }
        lock(&self.live).phase = "lecture";
        let max = set.longueur.clamp(64, CONTEXT / 2);
        let (text, ids) = prompt(e, &t, set, max)?;
        let mut p = Parser::new(&[], vec![], text.trim_end().ends_with("<think>"));
        if e.tok.harmony {
            p = p.harmony(&text);
        }
        let o = Options { max, temperature: set.temperature, seed: seed(), ..Default::default() };
        let mut first: Option<Instant> = None;
        let mut n = 0u32;
        let r = e.generate(&ids, &o, &mut |s, rep| {
            if self.stop.load(Relaxed) {
                return false;
            }
            let mut l = lock(&self.live);
            if s.is_empty() && first.is_none() {
                l.lu = rep.read as f32 / rep.prompt.max(1) as f32;
                return true;
            }
            n += 1;
            let f = *first.get_or_insert_with(Instant::now);
            l.phase = "reponse";
            if n > 1 {
                l.vitesse = (n - 1) as f32 / f.elapsed().as_secs_f32().max(1e-3);
            }
            sort(p.push(s, false), &mut l);
            true
        });
        let mut l = lock(&self.live);
        sort(p.push("", true), &mut l);
        // Une réponse interrompue ou trop longue garde ce qui a été écrit.
        if !l.texte.trim().is_empty() || !l.reflexion.trim().is_empty() {
            t.msgs.push(Msg { user: false, text: l.texte.trim().into(), think: l.reflexion.trim().into(), speed: l.vitesse });
            talks::save(&self.dir, &t)?;
        }
        let r = r?;
        // Une mesure sur quelques mots ne veut rien dire.
        if r.tokens >= 30 && r.time > Duration::from_secs(1) {
            l.vitesse = r.tokens as f32 / r.time.as_secs_f32();
            let mut v = self.speeds();
            v.insert(card.id.clone(), json!((l.vitesse * 10.0).round() / 10.0));
            let _ = write(&self.dir.join("vitesses.json"), &v);
        }
        Ok(())
    }
}

fn seed() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64)
}

fn sort(v: Vec<Event>, l: &mut Live) {
    for e in v {
        match e {
            Event::Text(t) => l.texte += &t,
            Event::Think(t) => l.reflexion += &t,
            Event::Call(..) => {}
        }
    }
}

/// Le texte que lit le modèle. Une longue discussion perd ses plus anciens échanges, jamais la dernière question.
fn prompt(e: &Engine, t: &Talk, set: &Settings, max: usize) -> Result<(String, Vec<u32>), String> {
    let mut from = 0;
    loop {
        let mut m: Vec<Value> = vec![];
        if !set.consignes.trim().is_empty() {
            m.push(json!({"role": "system", "content": set.consignes.trim()}));
        }
        m.extend(t.msgs[from..].iter().map(|m| json!({"role": if m.user { "user" } else { "assistant" }, "content": m.text})));
        let text = chat::render(e.template.as_deref(), &m, &[], set.reflechir)?;
        let ids = e.tok.encode(&text, true);
        if ids.len() + max < e.model.cfg.ctx {
            return Ok((text, ids));
        }
        // On repart toujours d'une question.
        from = match (from + 1..t.msgs.len()).find(|i| t.msgs[*i].user) {
            Some(i) => i,
            None => return Err("Ce message est trop long pour ce modèle. Raccourcis-le.".into()),
        };
    }
}

/// La porte unique. Rend toujours un objet JSON ; `erreur` y figure si la demande n'a pas abouti.
pub fn call(ask: &str) -> String {
    let r = serde_json::from_str::<Value>(ask).map_err(|e| e.to_string()).and_then(|v| act(&v));
    match r {
        Ok(v) => json!({"ok": v}).to_string(),
        Err(e) => json!({"erreur": e}).to_string(),
    }
}

/// La mémoire du téléphone.
fn total() -> u64 {
    cstudio::os::memory().1
}

/// Le texte le plus long à lire d'une traite, en caractères.
const LONGEST: usize = 20_000;

fn act(v: &Value) -> Result<Value, String> {
    let s = |k: &str| v[k].as_str().unwrap_or("");
    let done = Ok(Value::Null);
    if s("action") == "demarrer" {
        let dir = PathBuf::from(s("dossier"));
        if !dir.is_absolute() {
            return Err("Dossier invalide.".into());
        }
        for d in ["modeles", "discussions", "creations"] {
            std::fs::create_dir_all(dir.join(d)).map_err(|e| e.to_string())?;
        }
        let set = read(&dir.join("reglages.json")).unwrap_or_default();
        // Rouvrir l'application peut rappeler « demarrer » : le premier appel l'emporte.
        CORE.get_or_init(|| Core { dir, settings: Mutex::new(set), live: Mutex::default(), busy: AtomicBool::new(false), stop: Arc::default(), engine: Mutex::new(None), speaker: Mutex::new(None), work: Mutex::default() });
        return done;
    }
    let c = core()?;
    match s("action") {
        "etat" => {
            let (free, total) = cstudio::os::memory();
            Ok(json!({"memoire_libre": free, "memoire_totale": total, "coeurs": std::thread::available_parallelism().map_or(1, |n| n.get())}))
        }
        "modeles" => Ok(c.list()),
        "chemin" => Ok(c.file(s("id"))?.to_string_lossy().into_owned().into()),
        // Hugging Face : l'adresse à lire, puis ce qu'il faut retenir de la page reçue.
        "chercher" => hub::address_of(s("genre"), v["libre"] == true, s("texte"), s("tri"), total()).map(Value::from),
        "trier" => {
            let mut r = hub::sorted(s("page"), s("genre"), total())?;
            r["suite"] = hub::next(s("lien")).into();
            Ok(r)
        }
        "depot" => hub::address_of_repo(s("depot")).map(Value::from),
        "offres" => hub::offers(s("page"), s("genre"), total()),
        // Le début d'un modèle d'images, reçu avant le reste : inutile de prendre 2 Go pour rien.
        "entete" => Ok(c.dir.join(if s("nom").ends_with(".safetensors") { "entete.safetensors" } else { "entete.gguf" }).to_string_lossy().into_owned().into()),
        "reconnaitre" => {
            let p = PathBuf::from(act(&json!({"action": "entete", "nom": s("nom")}))?.as_str().unwrap_or(""));
            // Le fichier prend sa taille finale sans occuper de place : le moteur vérifie qu'il est complet.
            let whole = std::fs::OpenOptions::new().write(true).open(&p).and_then(|f| f.set_len(v["taille"].as_u64().unwrap_or(0)));
            let ok = whole.is_ok() && paint::knows(&p);
            let _ = std::fs::remove_file(&p);
            if ok { done } else { Err("Ce modèle n'est pas de la famille que CStudio sait dessiner (Stable Diffusion 1.5, d'un seul tenant).".into()) }
        }
        "ajouter" => c.adopt(&v["fiche"]),
        // Un modèle dont tous les fichiers viennent d'arriver, ou un fichier copié par l'utilisateur.
        "examiner" => c.verify(plain(s("id"))?),
        "retirer" => {
            let m = c.cards().into_iter().map(|m| m.0).find(|m| m.id == s("id")).ok_or("Ce modèle n'est pas là.")?;
            if c.busy.load(Relaxed) && c.chosen(&m.genre).is_some_and(|x| x.id == m.id) {
                return Err("Ce modèle est en train de travailler.".into());
            }
            if let Ok(mut g) = c.engine.try_lock() && g.as_ref().is_some_and(|e| e.0 == m.id) {
                *g = None;
            }
            if let Ok(mut g) = c.speaker.try_lock() && g.as_ref().is_some_and(|e| e.0 == m.id) {
                *g = None;
            }
            c.remove(&m).map(|()| Value::Null)
        }
        "voix" => Ok(json!({
            "voix": STOCKS.iter().map(|s| json!({"nom": s.name, "description": s.what})).collect::<Vec<_>>(),
            "humeurs": MOODS.iter().map(|m| m.name).collect::<Vec<_>>(),
        })),
        "dire" => {
            let (text, voice) = (s("texte").trim().to_owned(), s("voix").to_owned());
            if text.is_empty() || text.chars().count() > LONGEST {
                return Err(if text.is_empty() { "Le texte est vide.".into() } else { format!("Ce texte dépasse {LONGEST} caractères.") });
            }
            if c.chosen(VOICE).is_none() {
                return Err("Installe d'abord une voix.".into());
            }
            let num = |k: &str, d: f64| v[k].as_f64().unwrap_or(d) as f32;
            let how = How { speed: num("vitesse", 1.0).clamp(0.5, 2.0), tone: num("ton", 0.0).clamp(-1.0, 1.0), mood: MOODS.iter().position(|m| m.name == s("humeur")), force: 1.0 };
            c.start(VOICE, move |c| c.speak(&text, &voice, &how))
        }
        "peindre" => {
            let (text, avoid) = (s("texte").trim().to_owned(), s("eviter").trim().to_owned());
            let side = |k: &str| v[k].as_u64().filter(|n| (256..=768).contains(n) && n % 64 == 0).ok_or("Taille d'image invalide.");
            let size = (side("largeur")? as usize, side("hauteur")? as usize);
            if text.is_empty() {
                return Err("Décris d'abord l'image.".into());
            }
            if c.chosen(IMAGE).is_none() {
                return Err("Installe d'abord un modèle d'images.".into());
            }
            let seed = v["graine"].as_u64().unwrap_or_else(seed);
            c.start(IMAGE, move |c| c.paint(&text, &avoid, size, seed))
        }
        "suivre" => {
            let mut w = serde_json::to_value(&*lock(&c.work)).map_err(|e| e.to_string())?;
            w["apercu"] = c.dir.join("apercu.png").to_string_lossy().into_owned().into();
            Ok(w)
        }
        "creations" => making::list(&c.dir)
            .into_iter()
            .filter(|m| s("genre").is_empty() || m.genre == s("genre"))
            .map(|m| {
                let at = making::folder(&c.dir).join(&m.fichier);
                serde_json::to_value(m).map(|mut v| {
                    v["chemin"] = at.to_string_lossy().into_owned().into();
                    v
                })
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Value::from)
            .map_err(|e| e.to_string()),
        "jeter" => making::remove(&c.dir, s("fichier")).map(|()| Value::Null),
        "reglages" => serde_json::to_value(&*lock(&c.settings)).map_err(|e| e.to_string()),
        "regler" => {
            let mut g = lock(&c.settings);
            let mut now = serde_json::to_value(&*g).map_err(|e| e.to_string())?;
            for (k, x) in v["valeurs"].as_object().ok_or("Il manque les valeurs.")? {
                *now.get_mut(k).ok_or_else(|| format!("Réglage inconnu : {k}"))? = x.clone();
            }
            let mut new: Settings = serde_json::from_value(now).map_err(|e| e.to_string())?;
            new.temperature = new.temperature.clamp(0.0, 1.5);
            new.longueur = new.longueur.clamp(64, CONTEXT / 2);
            write(&c.dir.join("reglages.json"), &new)?;
            *g = new;
            done
        }
        "demander" => c.ask(v["id"].as_u64(), s("texte")),
        "lire" => serde_json::to_value(&*lock(&c.live)).map_err(|e| e.to_string()),
        "arreter" => {
            c.stop.store(true, Relaxed);
            done
        }
        // Le système manque de mémoire : on rend celle du modèle, sauf en pleine réponse.
        "liberer" => {
            if !c.busy.load(Relaxed) {
                c.drop_all();
            }
            done
        }
        "discussions" => Ok(talks::list(&c.dir)),
        "discussion" => talks::load(&c.dir, v["id"].as_u64().unwrap_or(0)).ok_or("Cette discussion n'existe plus.".into()).and_then(|t| serde_json::to_value(t).map_err(|e| e.to_string())),
        "effacer" => {
            let id = v["id"].as_u64().ok_or("Quelle discussion ?")?;
            if c.busy.load(Relaxed) && lock(&c.live).id == id {
                return Err("Arrête d'abord la réponse en cours.".into());
            }
            talks::remove(&c.dir, id).map(|()| Value::Null)
        }
        a => Err(format!("Action inconnue : {a}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(v: Value) -> Value {
        let r: Value = serde_json::from_str(&call(&v.to_string())).unwrap();
        assert!(r.get("erreur").is_none(), "{v} : {r}");
        r["ok"].clone()
    }
    fn error(v: Value) -> String {
        serde_json::from_str::<Value>(&call(&v.to_string())).unwrap()["erreur"].as_str().unwrap_or_default().into()
    }

    /// Tout le parcours. `CONFIGMAM_MODELE` désigne un petit modèle pour essayer une vraie réponse.
    #[test]
    fn a_whole_visit() {
        assert!(!error(json!({"action": "modeles"})).is_empty());
        let dir = std::env::temp_dir().join(format!("configmam-coeur-{}", std::process::id()));
        ok(json!({"action": "demarrer", "dossier": dir}));
        assert!(ok(json!({"action": "etat"}))["memoire_totale"].as_u64().unwrap() > 1 << 30);
        assert_eq!(ok(json!({"action": "modeles"})).as_array().unwrap().len(), catalogue::cards().len());
        for bad in ["../x", "", "a/b", ".cache", "a\\b"] {
            assert!(!error(json!({"action": "chemin", "id": bad})).is_empty(), "{bad}");
        }
        assert!(error(json!({"action": "demander", "texte": "Bonjour"})).contains("modèle"));
        assert!(error(json!({"action": "regler", "valeurs": {"inconnu": 1}})).contains("inconnu"));
        ok(json!({"action": "regler", "valeurs": {"temperature": 9.0, "longueur": 64}}));
        assert_eq!(ok(json!({"action": "reglages"}))["temperature"], 1.5);
        std::fs::write(dir.join("modeles/faux.gguf"), b"pas un modele").unwrap();
        assert!(!error(json!({"action": "examiner", "id": "faux"})).is_empty() && !dir.join("modeles/faux.gguf").exists());

        if let Ok(m) = std::env::var("CONFIGMAM_MODELE") {
            std::fs::copy(m, dir.join("modeles/petit.gguf")).unwrap();
            ok(json!({"action": "examiner", "id": "petit"}));
            ok(json!({"action": "regler", "valeurs": {"modele": "petit", "temperature": 0.0}}));
            let talk = |id: Option<u64>, t: &str| {
                let id = ok(json!({"action": "demander", "id": id, "texte": t}))["id"].as_u64().unwrap();
                assert!(!error(json!({"action": "demander", "texte": "autre"})).is_empty());
                loop {
                    let l = ok(json!({"action": "lire"}));
                    if l["phase"] == "fini" {
                        assert_eq!(l["erreur"], "", "{l}");
                        eprintln!("{l}");
                        return id;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            };
            let id = talk(None, "Quelle est la capitale du Japon ? Un seul mot.");
            assert_eq!(talk(Some(id), "Et celle de l'Italie ? Un seul mot."), id);
            let t = ok(json!({"action": "discussion", "id": id}));
            assert_eq!(t["msgs"].as_array().unwrap().len(), 4);
            assert!(t["msgs"][1]["text"].as_str().unwrap().contains("Tokyo") && t["msgs"][3]["text"].as_str().unwrap().contains("Rome"), "{t}");
            assert_eq!(ok(json!({"action": "discussions"})).as_array().unwrap().len(), 1);
            ok(json!({"action": "effacer", "id": id}));
        }
        assert!(ok(json!({"action": "discussions"})).as_array().unwrap().is_empty());
        assert!(error(json!({"action": "dire", "texte": "Bonjour"})).contains("voix") && error(json!({"action": "peindre", "texte": "a cat", "largeur": 256, "hauteur": 256})).contains("images"));
        assert!(error(json!({"action": "peindre", "texte": "a cat", "largeur": 100, "hauteur": 256})).contains("Taille"));
        let follow = || loop {
            let w = ok(json!({"action": "suivre"}));
            if w["phase"] == "fini" {
                assert_eq!(w["erreur"], "", "{w}");
                return w;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        // `CONFIGMAM_VOIX` : le dossier des fichiers « parole-* » ; `CONFIGMAM_IMAGE` : un modèle d'images.
        if let Ok(d) = std::env::var("CONFIGMAM_VOIX") {
            let c = catalogue::cards().into_iter().find(|c| c.genre == VOICE).unwrap();
            for (f, from) in c.fichiers.iter().zip(["parole-modele.gguf", "parole-decodeur.gguf", "parole-nuances.gguf"].into_iter().chain(std::iter::repeat("parole-gaspard.npy"))) {
                std::fs::copy(Path::new(&d).join(from), dir.join("modeles").join(&f.nom)).unwrap();
            }
            assert_eq!(ok(json!({"action": "examiner", "id": c.id}))["genre"], VOICE);
            ok(json!({"action": "dire", "texte": "Bonjour. [joyeux] Je lis ce texte.", "voix": "Gaspard"}));
            assert!(!error(json!({"action": "dire", "texte": "autre"})).is_empty() && follow()["fichier"].as_str().unwrap().ends_with(".wav"));
            let m = ok(json!({"action": "creations", "genre": VOICE}));
            assert!(m[0]["duree"].as_f64().unwrap() > 1.0, "{m}");
            ok(json!({"action": "jeter", "fichier": m[0]["fichier"]}));
        }
        if let Ok(m) = std::env::var("CONFIGMAM_IMAGE") {
            std::fs::copy(m, dir.join("modeles/dessin-lcm.gguf")).unwrap();
            assert_eq!(ok(json!({"action": "examiner", "id": "dessin-lcm"}))["genre"], IMAGE);
            ok(json!({"action": "peindre", "texte": "un renard roux dans la neige", "largeur": 256, "hauteur": 256, "graine": 1}));
            eprintln!("{}", follow());
            let m = ok(json!({"action": "creations", "genre": IMAGE}));
            eprintln!("{m}");
            if let Ok(to) = std::env::var("CONFIGMAM_PNG") {
                std::fs::copy(m[0]["chemin"].as_str().unwrap(), format!("{to}.image.png")).unwrap();
            }
        }
        // Une fiche venue de Hugging Face s'ajoute, se voit, puis se retire avec ce qui a déjà été reçu.
        let sha = "ab".repeat(32);
        let mut f = json!({"id": "essai-1", "nom": "Essai", "genre": "texte", "depot": "a/b", "fichiers": [{"nom": "essai-1.gguf", "adresse": "https://huggingface.co/a/b/resolve/x/e.gguf", "taille": 100_000_000, "sha256": sha}]});
        ok(json!({"action": "ajouter", "fiche": f}));
        std::fs::write(dir.join("modeles/essai-1.part"), [0; 10]).unwrap();
        let seen = |id: &str| ok(json!({"action": "modeles"})).as_array().unwrap().iter().find(|m| m["id"] == id).cloned();
        let m = seen("essai-1").unwrap();
        assert!(m["origine"] == "hf" && m["recu"] == 10 && m["installe"] == false, "{m}");
        ok(json!({"action": "retirer", "id": "essai-1"}));
        assert!(seen("essai-1").is_none() && !dir.join("modeles/essai-1.part").exists());
        f["fichiers"][0]["adresse"] = "https://ailleurs.example/e.gguf".into();
        assert!(!error(json!({"action": "ajouter", "fiche": f})).is_empty());
        assert!(!error(json!({"action": "jeter", "fichier": "../reglages.json"})).is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
