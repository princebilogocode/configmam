//! Vidéos : chaque étape de calcul est un programme à part et son état est écrit sur le disque.
//!
//! Les poids viennent du SSD à chaque étape de toute façon : relancer le programme ne coûte presque rien, et permet
//! de s'arrêter puis reprendre plus tard, de recalculer la mémoire à prendre avant chaque étape, d'essayer la carte
//! puis le processeur pour garder le plus rapide, et de continuer sur l'autre si l'un des deux lâche.
//! Notre moteur, quand il connaît le modèle, prend la place de ces programmes : même découpage, mêmes fichiers, et le
//! modèle reste en mémoire d'une étape à l'autre s'il y a la place.
//! Une longue vidéo se fait en plusieurs passages, chacun partant de la dernière image du précédent.

use super::media::{self, Kind};
use super::*;
use eframe::egui::ColorImage;
use std::cell::{Cell, RefCell};
use std::fs::File;
use std::io::{Seek, SeekFrom};

/// Ce qu'il faut savoir d'un modèle pour l'utiliser.
pub struct Recipe {
    pub asset: &'static str,
    family: &'static str,
    /// Niveaux de bruit d'une étape à l'autre.
    levels: &'static [f32],
    /// Transition d'origine du modèle, qui garde une part du bruit précédent.
    keeps_noise: bool,
    pub fps: u32,
    pub sizes: &'static [((u32, u32), &'static str)],
    /// Pixels calculés d'un bloc par image : 32 pour un modèle qui compresse beaucoup, 16 sinon.
    patch: u32,
    /// Blocs qu'une petite carte calcule sans qu'une opération dépasse les deux secondes tolérées par Windows.
    watch: u64,
    /// Sait partir d'une image, donc aussi enchaîner les passages.
    pub starts_from_image: bool,
    /// Attend une description structurée.
    structured: bool,
}

pub static RECIPES: &[Recipe] = &[
    Recipe {
        asset: "wan-5b", family: "wan2_2_ti2v", levels: &[1.0, 0.9375, 0.8333, 0.625, 0.0], keeps_noise: false, fps: 24, patch: 32, watch: 2_800,
        sizes: &[((832, 480), "Paysage"), ((480, 832), "Portrait"), ((640, 640), "Carré"), ((1280, 704), "HD")], starts_from_image: true, structured: false,
    },
    Recipe {
        asset: "lingbot-30b", family: "lingbot_video", levels: &[0.999_999, 0.954_595, 0.900_12, 0.833_555_5, 0.750_374_8, 0.643_469, 0.500_999, 0.301_677_6, 0.0], keeps_noise: true, fps: 24, patch: 16, watch: 4_500,
        sizes: &[((480, 272), "Petit"), ((832, 480), "Paysage"), ((480, 832), "Portrait")], starts_from_image: false, structured: true,
    },
];

/// La recette d'un modèle ; une variante prise sur Hugging Face suit celle du catalogue qui a les mêmes compagnons.
pub fn recipe(id: &str) -> Option<&'static Recipe> {
    let mates = |id: &str| media::asset(id).filter(|a| a.kind == Kind::Video).map(|a| a.files[1..].iter().map(|f| f.3).collect::<Vec<_>>());
    RECIPES.iter().find(|r| r.asset == id).or_else(|| {
        let mine = mates(id)?;
        RECIPES.iter().find(|r| mates(r.asset).as_ref() == Some(&mine))
    })
}

impl Recipe {
    pub fn steps(&self) -> usize {
        self.levels.len() - 1
    }
    /// Pour l'étape `k` : bruit au départ, part de l'image prédite, part de l'état précédent, bruit neuf.
    fn mix(&self, k: usize) -> [f32; 4] {
        let (s, t) = (self.levels[k] as f64, self.levels[k + 1] as f64);
        let fresh = if !self.keeps_noise {
            t
        } else if s >= 0.5 {
            // DDIM avec eta = 1, écrit dans les coordonnées de ces modèles
            let (a, b) = (1.0 / (1.0 - s).hypot(s), 1.0 / (1.0 - t).hypot(t));
            let r = ((1.0 - s) * a / ((1.0 - t) * b + 1e-8)).powi(2);
            ((t * b) / (s * a + 1e-8) * (1.0 - r).max(0.0).sqrt() / (b + 1e-8)).min(t)
        } else {
            0.0
        };
        let old = (t * t - fresh * fresh).max(0.0).sqrt();
        [s, (1.0 - t) - old * (1.0 - s) / s, old / s, fresh].map(|x| x as f32)
    }
    /// Images calculées en un passage selon la mémoire de la puce, toujours 4 n + 1.
    fn pass(&self, size: (u32, u32), room: u64, card: bool) -> u32 {
        let blocks = (size.0 / self.patch * (size.1 / self.patch)) as u64;
        // Mesuré : 150 Ko par bloc, 81 Mo pour 540 et 298 Mo pour 1 950 ; le reste est pour les poids et Windows.
        let memory = room.saturating_sub(700 << 20) / 160_000;
        // Windows coupe une carte occupée plus de deux secondes par une seule opération : une petite carte en fait moins.
        let watch = match room {
            _ if !card => u64::MAX,
            r if r < 3 << 30 => self.watch,
            r if r < 6 << 30 => self.watch * 3,
            _ => u64::MAX,
        };
        ((memory.min(watch) / blocks).clamp(3, 31) as u32 - 1) * 4 + 1
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Film {
    pub model: String,
    pub prompt: String,
    pub size: (u32, u32),
    /// Images voulues au total, et déjà terminées.
    pub frames: u32,
    pub made: u32,
    pub seed: u64,
    pub from: Option<PathBuf>,
    /// Images du passage en cours, 0 avant de l'avoir choisi.
    pass: u32,
    pub step: usize,
    text: bool,
    /// Secondes par étape mesurées sur chaque puce.
    times: BTreeMap<String, f32>,
    /// La carte a lâché : tout se fait sur le processeur.
    no_card: bool,
    pub done: Option<PathBuf>,
}

impl Film {
    pub fn new(model: &str, prompt: &str, size: (u32, u32), frames: u32, seed: u64, from: Option<PathBuf>) -> Film {
        Film { model: model.into(), prompt: prompt.into(), size, frames, made: 0, seed, from, pass: 0, step: 0, text: false, times: BTreeMap::new(), no_card: false, done: None }
    }
    /// Demande une suite ; une nouvelle description remplace l'ancienne.
    pub fn extend(&mut self, frames: u32, prompt: &str) {
        self.frames = self.made + frames;
        self.done = None;
        if !prompt.is_empty() && prompt != self.prompt {
            (self.prompt, self.text) = (prompt.into(), false);
        }
    }
    pub fn keep(&self) -> bool {
        self.save().is_ok()
    }
    fn save(&self) -> Result<(), String> {
        let tmp = dir().join("film.tmp");
        std::fs::write(&tmp, serde_json::to_vec(self).map_err(|e| e.to_string())?).and_then(|()| std::fs::rename(&tmp, dir().join("film.json"))).map_err(|e| format!("Avancement impossible à noter : {e}"))
    }
    /// Passages restants, celui en cours compris ; tous sauf le premier répètent une image.
    fn passes(&self) -> usize {
        let each = self.pass.max(2) - 1;
        (self.missing() - (self.made == 0) as u32).div_ceil(each).max(1) as usize
    }
    /// Images qui restent à calculer dans ce passage et les suivants.
    fn missing(&self) -> u32 {
        self.frames.saturating_sub(self.made)
    }
}

fn dir() -> PathBuf {
    base().join("film")
}

/// Le film en cours, en pause ou terminé.
pub fn current() -> Option<Film> {
    serde_json::from_slice(&std::fs::read(dir().join("film.json")).ok()?).ok()
}

pub fn forget() {
    let _ = std::fs::remove_dir_all(dir());
}

// ---------------------------------------------------------------- vitesse

/// Travail d'une étape : blocs calculés, plus leur attention qui croît au carré.
fn work(r: &Recipe, size: (u32, u32), frames: u32) -> f64 {
    let n = ((frames.max(1) - 1) / 4 + 1) as f64 * (size.0 / r.patch * (size.1 / r.patch)) as f64;
    n * (1.0 + n / 40_000.0)
}

fn speeds() -> BTreeMap<String, f64> {
    std::fs::read(base().join("vitesse-video.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Retient la vitesse de cette machine, pour annoncer la durée des prochaines vidéos.
fn learn(model: &str, chip: &str, secs: f32, work: f64) {
    let mut m = speeds();
    let v = secs as f64 / work;
    m.entry(format!("{model} {chip}")).and_modify(|x| *x = (*x + v) / 2.0).or_insert(v);
    let _ = std::fs::write(base().join("vitesse-video.json"), serde_json::to_vec(&m).unwrap_or_default());
}

/// Durée attendue en secondes, si ce modèle a déjà tourné ici.
pub fn expect(r: &Recipe, size: (u32, u32), frames: u32) -> Option<f64> {
    let m = speeds();
    let best = [CARD, CPU, OURS].iter().filter_map(|c| m.get(&format!("{} {c}", r.asset))).copied().reduce(f64::min)?;
    Some(best * work(r, size, 49) / 49.0 * frames as f64 * r.steps() as f64 + 60.0)
}

const CARD: &str = "carte";
const CPU: &str = "processeur";
/// Notre moteur, sur le processeur.
const OURS: &str = "cstudio";

/// La puce de la prochaine étape. Une petite carte est comparée une fois au processeur, qui gagne parfois.
fn chip(f: &Film, has_card: bool, small: bool, left: usize, known: &BTreeMap<String, f64>) -> &'static str {
    if !has_card || f.no_card {
        return CPU;
    }
    let of = |c: &str| f.times.get(c).map(|x| *x as f64).or_else(|| known.get(&format!("{} {c}", f.model)).copied());
    let same = |a: &str, b: &str| f.times.contains_key(a) == f.times.contains_key(b);
    match (of(CARD), of(CPU)) {
        (None, _) => CARD,
        (Some(_), None) if small && left >= 2 => CPU,
        (Some(a), Some(b)) if small && same(CARD, CPU) && b < a => CPU,
        _ => CARD,
    }
}

// ---------------------------------------------------------------- calcul

const SCRIPTS: [(&str, &str); 5] = [
    ("texte", include_str!("film/texte.dgl")),
    ("depart", include_str!("film/depart.dgl")),
    ("pas", include_str!("film/pas.dgl")),
    ("apercu", include_str!("film/apercu.dgl")),
    ("fin", include_str!("film/fin.dgl")),
];

struct Desk<'a> {
    t: &'a Ticket,
    /// L'autre moteur, quand le nôtre ne fait pas ce travail.
    exe: Option<PathBuf>,
    r: &'static Recipe,
    files: Vec<String>,
    /// Le modèle chargé par notre moteur, et la part faite de l'étape en cours.
    model: RefCell<Option<cstudio::film::Film>>,
    part: Cell<f32>,
}

/// Pourquoi une étape a échoué.
enum Trouble {
    Stopped,
    Card(String),
    Other(String),
}
impl From<Trouble> for String {
    fn from(t: Trouble) -> String {
        match t {
            Trouble::Stopped => "Arrêté.".into(),
            Trouble::Card(e) | Trouble::Other(e) => e,
        }
    }
}

impl Desk<'_> {
    /// Exécute un script ; la mémoire accordée dépend de ce qui est libre à cet instant.
    fn run(&self, name: &str, chip: &str, args: &[(&str, String)], tick: &mut dyn FnMut()) -> Result<(), Trouble> {
        let Some(exe) = &self.exe else {
            self.part.set(0.0);
            return self.compute(name, args, tick).map_err(|e| if self.t.stopped() { Trouble::Stopped } else { Trouble::Other(e) });
        };
        let script = SCRIPTS.iter().find(|s| s.0 == name).map_or("", |s| s.1);
        let file = format!("{name}.dgl");
        std::fs::write(dir().join(&file), script).map_err(|e| Trouble::Other(e.to_string()))?;
        let mut c = win::hidden(exe);
        c.current_dir(dir()).args(["-M", "dgl", "--script", &file]);
        c.args(["--dgl-arg", &format!("family={}", self.r.family)]);
        for (k, v) in args {
            c.args(["--dgl-arg", &format!("{k}={v}")]);
        }
        let keep = (self.t.studio.settings().keep as f64 * 1e9) as u64;
        let ram = cstudio::os::memory().0.saturating_sub(keep).max(1 << 30) as f64 / (1u64 << 30) as f64;
        c.args(["--max-ram", &format!("{ram:.2}"), "-t", &cstudio::os::physical_cores().to_string()]);
        if chip == CPU {
            c.args(["--backend", "cpu"]);
        } else {
            // Un calcul d'un seul tenant fige l'écran, et Windows coupe la carte au bout de deux secondes.
            c.args(["--segmented-compute", "on"]);
        }
        let mut lost = false;
        media::follow(c, &mut |l| {
            let l = l.to_lowercase();
            lost |= ["device lost", "devicelost", "outofdevice", "out of device", "vk::", "cuda error"].iter().any(|x| l.contains(x));
            tick();
            !self.t.stopped()
        })
        .map_err(|e| if self.t.stopped() { Trouble::Stopped } else if lost { Trouble::Card(e) } else { Trouble::Other(e) })
    }
    /// La même tâche avec notre moteur.
    fn compute(&self, name: &str, args: &[(&str, String)], tick: &mut dyn FnMut()) -> Result<(), String> {
        use cstudio::film::{self, DEEP, PAGE, WORD};
        let arg = |k: &str| args.iter().find(|a| a.0 == k).map_or("", |a| a.1.as_str());
        let num = |k: &str| arg(k).parse::<f32>().unwrap_or(0.0);
        let threads = cstudio::os::physical_cores();
        let floats = |n: &str| read_floats(&dir().join(n)).ok_or_else(|| format!("{n} est illisible."));
        let keep = |n: &str, x: &[f32], shape: &[u32]| write_npy(&dir().join(n), "<f4", &x.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>(), shape);
        let mut go = |p: f32| {
            self.part.set(p);
            tick();
            !self.t.stopped()
        };
        let decoder = Path::new(&self.files[2]);
        // La taille d'une image latente vient de la description de l'ébauche.
        let show = |x: &[f32], shape: &[usize], out: &str| -> Result<(), String> {
            let &[_, _, n, h, w] = shape else { return Err("Ébauche illisible.".into()) };
            let mut all = vec![];
            film::show(decoder, x, (n, h, w), threads, &mut |i| {
                all.extend_from_slice(i);
                !self.t.stopped()
            })?;
            let (h, w) = (h as u32 * 16, w as u32 * 16);
            write_npy(&dir().join(out), "|u1", &all, &[all.len() as u32 / (h * w * 3), h, w, 3])
        };
        match name {
            "texte" => {
                *self.model.borrow_mut() = None;
                let mut x = film::read(Path::new(&self.files[1]), arg("prompt"), threads, &mut go)?;
                x.resize(PAGE * WORD, 0.0);
                keep("texte.npy", &x, &[1, PAGE as u32, WORD as u32])
            }
            "depart" => {
                let mut f = File::open(dir().join("photo.npy")).map_err(|e| e.to_string())?;
                let (_, shape) = head(&mut f).ok_or("Image de départ illisible.")?;
                let &[h, w, 3] = &shape[..] else { return Err("Image de départ illisible.".into()) };
                let mut b = vec![0; h * w * 3];
                f.read_exact(&mut b).map_err(|e| e.to_string())?;
                keep("depart.npy", &film::start(decoder, &b, (w, h), threads)?, &[1, DEEP as u32, 1, h as u32 / 16, w as u32 / 16])
            }
            "pas" => {
                let (h, w, n) = (num("height") as usize / 16, num("width") as usize / 16, (num("frames") as usize - 1) / 4 + 1);
                let (one, all) = (h * w, DEEP * n * h * w);
                let seed = arg("seed").parse::<u64>().unwrap_or(1);
                let still = arg("from_image") == "true";
                let first = if still { floats("depart.npy")?.0 } else { vec![] };
                let hold = |x: &mut [f32]| first.chunks_exact(one).enumerate().for_each(|(c, f)| x[c * n * one..][..one].copy_from_slice(f));
                let mut x = if arg("first") == "true" { film::noise(seed ^ 0x5EED, all) } else { floats("etat.npy")?.0 };
                if x.len() != all || still && first.len() != DEEP * one {
                    return Err("L'ébauche ne correspond plus à la vidéo demandée.".into());
                }
                hold(&mut x);
                let mut m = self.model.borrow_mut();
                if m.is_none() {
                    let spare = (self.t.studio.settings().keep as f64 * 1e9) as u64 + 150_000 * (n * one / 4) as u64 + (1 << 30);
                    *m = Some(film::Film::open(Path::new(&self.files[0]), &floats("texte.npy")?.0, cstudio::os::memory().0.saturating_sub(spare), threads)?);
                }
                let image = m.as_mut().ok_or("Modèle absent.")?.step(&x, (n, h, w), num("level"), still, &mut go)?;
                let (a, b, c) = (num("keep_image"), num("keep_state"), num("noise"));
                let fresh = film::noise(seed, all);
                for ((x, i), e) in x.iter_mut().zip(&image).zip(&fresh) {
                    *x = i * a + *x * b + e * c;
                }
                hold(&mut x);
                let shape = [1, DEEP as u32, n as u32, h as u32, w as u32];
                keep("image.npy", &image, &shape)?;
                keep("suite.npy", &x, &shape)
            }
            "apercu" => {
                let (x, s) = floats("image.npy")?;
                let &[_, _, n, h, w] = &s[..] else { return Err("Ébauche illisible.".into()) };
                let first: Vec<f32> = (0..DEEP).flat_map(|c| x[c * n * h * w..][..h * w].to_vec()).collect();
                show(&first, &[1, DEEP, 1, h, w], "apercu.npy")
            }
            _ => {
                let (x, s) = floats("image.npy")?;
                show(&x, &s, "images.npy")
            }
        }
    }
    fn vae(&self) -> (&'static str, String) {
        ("vae_path", self.files[2].clone())
    }
}

/// Commence une vidéo, ou reprend celle qui est en pause.
pub fn film(s: &Studio, new: Option<Film>, h: Hw) {
    s.start("video", "Vidéo", move |t| {
        if let Some(f) = new {
            forget();
            std::fs::create_dir_all(dir()).map_err(|e| format!("Dossier impossible à créer : {e}"))?;
            f.save()?;
        }
        let mut f = current().ok_or("Aucune vidéo à reprendre.")?;
        let r = recipe(&f.model).ok_or("Modèle inconnu.")?;
        let at = t.studio.has(&f.model).ok_or("Ce modèle n'est plus là.")?;
        let files = media::asset(&f.model).ok_or("Modèle inconnu.")?.args(&at);
        let ours = engines::own(&t.studio, "sd", &h) && cstudio::film::knows(Path::new(&files[0]));
        let exe = if ours {
            None
        } else {
            if engines::find("sd").is_none() {
                engines::install(t, "sd", &h)?;
            }
            Some(engines::ready(t, "sd", "sd-cli.exe")?.ok_or("Installe d'abord un modèle de vidéo.")?)
        };
        t.note("Préparation");
        t.studio.free_memory();
        let has_card = !ours && engines::find("sd").is_some_and(|e| e.1 != "cpu");
        let vram = h.best_gpu().or(h.gpus.first()).map_or(0, |g| g.vram);
        let d = Desk { t, exe, r, files, model: RefCell::new(None), part: Cell::new(0.0) };
        let n = r.steps();
        while f.missing() > 0 {
            if f.pass == 0 {
                let card = has_card && !f.no_card;
                let room = if card { vram } else { cstudio::os::memory().0 };
                let want = f.missing() + (f.made > 0) as u32;
                let whole = (want.max(5) + 2) / 4 * 4 + 1;
                let most = r.pass(f.size, room, card);
                f.pass = if r.starts_from_image { whole.min(most) } else { whole };
                // Ce modèle ne sait pas enchaîner : trop grand pour la carte, le passage se fait entier sur le processeur.
                f.no_card |= card && f.pass > most;
                if f.no_card && f.pass > r.pass(f.size, cstudio::os::memory().1.saturating_sub(4 << 30), false) {
                    return Err("Cette vidéo demande plus de mémoire que ta machine n'en a. Choisis une durée ou un format plus petit.".into());
                }
                f.step = 0;
                f.save()?;
            }
            let from_image = f.made > 0 || f.from.is_some();
            let size = [("width", f.size.0.to_string()), ("height", f.size.1.to_string())];
            if !f.text {
                t.note(if r.structured { "Écriture du scénario, quelques minutes" } else { "Lecture de la demande" });
                let ask = if r.structured { structured(&d, &f.prompt, f.pass as f32 / r.fps as f32)? } else { f.prompt.clone() };
                let mut a = vec![("text_path", d.files[1].clone()), ("prompt", ask)];
                a.extend(size.clone());
                careful(&d, &mut f, has_card, "texte", &a)?;
                f.text = true;
                f.save()?;
            }
            if from_image && f.step == 0 {
                t.note("Lecture de l'image de départ");
                let rgb = if f.made > 0 { frame(&f, f.made - 1) } else { f.from.as_ref().and_then(|p| media::picture(p, 2048)) }.ok_or("L'image de départ ne s'ouvre pas.")?;
                write_npy(&dir().join("photo.npy"), "|u1", &cover(&rgb, f.size), &[f.size.1, f.size.0, 3])?;
                let seed = f.seed.to_string();
                careful(&d, &mut f, has_card, "depart", &[d.vae(), ("seed", seed)])?;
            }
            while f.step < n {
                let k = f.step;
                let passes = f.passes();
                let c = if ours { OURS } else { chip(&f, has_card, vram < 6 << 30, n - k + n * (passes - 1), &speeds()) };
                let todo = work(r, f.size, f.pass);
                let guess = f.times.get(c).map(|x| *x as f64).or_else(|| speeds().get(&format!("{} {c}", f.model)).map(|v| v * todo));
                let all = (n * (passes - 1) + n - k) as f64;
                let total = (passes + f.made.saturating_sub(1).div_ceil(f.pass.max(2) - 1) as usize) * n;
                let since = Instant::now();
                let mut shown = u64::MAX;
                let [level, image, state, noise] = r.mix(k);
                let mut a = vec![("model_path", d.files[0].clone()), d.vae(), ("seed", (f.seed + (f.made as u64 + 1) * 1000 + k as u64).to_string()), ("frames", f.pass.to_string())];
                a.extend(size.clone());
                a.extend([("first", (k == 0).to_string()), ("from_image", from_image.to_string())]);
                a.extend([("level", level), ("keep_image", image), ("keep_state", state), ("noise", noise)].map(|(k, v)| (k, format!("{v:.7}"))));
                let res = d.run("pas", c, &a, &mut || {
                    let s = since.elapsed().as_secs();
                    if s == shown {
                        return;
                    }
                    shown = s;
                    // Notre moteur sait où il en est ; pour l'autre, on compare au temps habituel.
                    let part = d.part.get() as f64;
                    let guess = if part > 0.05 { Some(s as f64 / part) } else { guess };
                    let done = (total as f64 - all) + guess.map_or(0.0, |g| (s as f64 / g).min(0.98));
                    let left = guess.map_or(String::new(), |g| format!(", {}", remaining(g * all - s as f64)));
                    let whole = if passes > 1 || f.made > 0 { format!("Passage {}, étape {} sur {n}", total / n - passes + 1, k + 1) } else { format!("Étape {} sur {n}", k + 1) };
                    t.edit(|j| (j.note, j.done, j.total) = (format!("{whole} sur {}{left}", if c == CARD { "la carte graphique" } else { "le processeur" }), (done / total as f64 * 100.0) as u64, 100));
                    t.studio.0.ctx.request_repaint();
                });
                match res {
                    Err(Trouble::Card(_)) if c == CARD => {
                        // Le pilote a lâché : l'étape recommence sur le processeur, l'état d'avant est intact.
                        f.no_card = true;
                        f.save()?;
                        continue;
                    }
                    r => r?,
                }
                std::fs::rename(dir().join("suite.npy"), dir().join("etat.npy")).map_err(|e| format!("État impossible à enregistrer : {e}"))?;
                let secs = since.elapsed().as_secs_f32();
                f.times.insert(c.into(), secs);
                learn(&f.model, c, secs, todo);
                f.step += 1;
                f.save()?;
                if f.step < n {
                    let _ = d.run("apercu", CPU, &[d.vae()], &mut || {});
                }
            }
            t.note("Assemblage des images");
            careful(&d, &mut f, has_card, "fin", &[d.vae()])?;
            let skip = (f.made > 0) as u32; // la première image répète la dernière du passage d'avant
            f.made += append(&f, skip)?;
            (f.pass, f.step) = (0, 0);
            f.times.clear();
            f.save()?;
        }
        t.note("Création du fichier vidéo");
        let to = t.studio.out(Kind::Video);
        std::fs::create_dir_all(&to).map_err(|e| e.to_string())?;
        let out = to.join(format!("video-{}.mp4", media::stamp()));
        if let Err(e) = mp4(&f, r.fps, &out) {
            let _ = std::fs::remove_file(&out);
            return Err(e);
        }
        f.done = Some(out.clone());
        f.save()?;
        Ok(out.display().to_string())
    });
}

/// Une petite tâche annexe, refaite sur le processeur si la carte n'y arrive pas.
fn careful(d: &Desk, f: &mut Film, has_card: bool, name: &str, a: &[(&str, String)]) -> Result<(), String> {
    if has_card && !f.no_card {
        match d.run(name, CARD, a, &mut || {}) {
            Err(Trouble::Card(_)) => f.no_card = true,
            r => return r.map_err(Into::into),
        }
    }
    d.run(name, CPU, a, &mut || {}).map_err(Into::into)
}

fn remaining(s: f64) -> String {
    match s {
        s if s > 5400.0 => format!("encore {:.1} h environ", s / 3600.0).replace('.', ","),
        s if s > 90.0 => format!("encore {:.0} min environ", s / 60.0),
        _ => "bientôt fini".into(),
    }
}

/// Annonce d'une durée avant de commencer.
pub fn duration(s: f64) -> String {
    if s > 5400.0 { format!("{:.1} h", s / 3600.0).replace('.', ",") } else { format!("{:.0} min", (s / 60.0).max(1.0)) }
}

/// La demande dans la forme sur laquelle le modèle a été entraîné : le petit modèle de texte livré avec lui joue le réalisateur.
fn structured(d: &Desk, prompt: &str, secs: f32) -> Result<String, String> {
    let secs = secs.round().max(1.0);
    match direct(d, prompt, secs) {
        Ok(v) => Ok(v),
        Err(_) if d.t.stopped() => Err("Arrêté.".into()),
        // Sans réalisateur, la demande brute dans la bonne forme donne encore une vidéo.
        Err(_) => Ok(caption(prompt, "The camera moves smoothly and keeps the main subject in frame.", json!({"color": "Mixed", "frame_size": "Medium", "shot_type_angle": "Eye level", "lens_size": "Medium", "composition": "Center", "lighting": "Soft light", "lighting_type": "Daylight"}),
            json!([{"name": "main subject", "description": prompt, "actions": [{"timestamp": format!("[0.0s - {secs:.1}s]"), "action": prompt}], "location": "center of the frame", "relative_size": "dominant"}]), secs)),
    }
}

fn caption(scene: &str, camera: &str, info: Value, elements: Value, secs: f32) -> String {
    json!({"caption": {"comprehensive_description": {"scene_content_description": scene, "camera_movement_description": camera}, "camera_info": info, "world_knowledge": [], "prominent_elements": elements}, "duration": secs as u32}).to_string()
}

fn direct(d: &Desk, prompt: &str, secs: f32) -> Result<String, String> {
    let exe = engines::exe("llama", "llama-completion.exe").ok_or("pas de moteur de texte")?;
    let clean = prompt.replace("<|", "< |");
    let ask = format!("<|im_start|>system\n{}<|im_end|>\n<|im_start|>user\nIdea: {clean}\nDuration of the clip: {secs:.1} seconds.<|im_end|>\n<|im_start|>assistant\n", include_str!("film/realisateur.txt").trim());
    let put = |n: &str, t: &str| std::fs::write(dir().join(n), t).map_err(|e| e.to_string());
    put("idee.txt", &ask)?;
    put("plan.json", include_str!("film/plan.json"))?;
    let mut c = win::hidden(exe);
    c.current_dir(dir()).arg("-m").arg(&d.files[1]).args(["-f", "idee.txt", "-jf", "plan.json", "-no-cnv", "--no-display-prompt", "-n", "1400", "-c", "3072", "--temp", "0.3", "-s", "1", "--device", "none", "-t"]).arg(cstudio::os::physical_cores().to_string());
    let mut out = String::new();
    media::follow(c, &mut |l| {
        out.push_str(l);
        !d.t.stopped()
    })?;
    read_plan(&out, secs).ok_or_else(|| "réponse inattendue".into())
}

fn read_plan(out: &str, secs: f32) -> Option<String> {
    let v: Value = serde_json::from_str(out.get(out.find('{')?..=out.rfind('}')?)?).ok()?;
    // Ce petit modèle remplit parfois la fin d'une phrase de tirets ou de repères de temps.
    let clean = |k: &str| v[k].as_str().map(|t| t.split(['—', '–', '[']).next().unwrap_or_default().trim().to_owned()).filter(|t| t.len() > 5);
    Some(caption(&clean("scene")?, &clean("camera")?, v["camera_info"].clone(), v["elements"].clone(), secs))
}

// ---------------------------------------------------------------- images brutes

/// Début des données d'un fichier npy.
fn body(f: &mut File) -> Option<u64> {
    let mut h = [0u8; 10];
    f.read_exact(&mut h).ok()?;
    h.starts_with(b"\x93NUMPY").then(|| 10 + u16::from_le_bytes([h[8], h[9]]) as u64)
}

/// Début des données et dimensions.
fn head(f: &mut File) -> Option<(u64, Vec<usize>)> {
    let at = body(f)?;
    let mut h = vec![0; at as usize - 10];
    f.read_exact(&mut h).ok()?;
    let h = String::from_utf8_lossy(&h).into_owned();
    let shape = h.split_once("'shape': (")?.1.split_once(')')?.0.split(',').filter_map(|v| v.trim().parse().ok()).collect();
    Some((at, shape))
}

/// Un tableau de flottants et ses dimensions.
fn read_floats(p: &Path) -> Option<(Vec<f32>, Vec<usize>)> {
    let mut f = File::open(p).ok()?;
    let (_, shape) = head(&mut f)?;
    let mut b = vec![];
    f.read_to_end(&mut b).ok()?;
    let x: Vec<f32> = b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    (x.len() == shape.iter().product::<usize>()).then_some((x, shape))
}

fn write_npy(p: &Path, kind: &str, data: &[u8], shape: &[u32]) -> Result<(), String> {
    let mut h = format!("{{'descr': '{kind}', 'fortran_order': False, 'shape': ({}), }}", shape.iter().map(|x| format!("{x}, ")).collect::<String>());
    while (10 + h.len() + 1) % 64 != 0 {
        h.push(' ');
    }
    h.push('\n');
    let mut b = b"\x93NUMPY\x01\x00".to_vec();
    b.extend((h.len() as u16).to_le_bytes());
    b.extend(h.as_bytes());
    b.extend(data);
    std::fs::write(p, b).map_err(|e| e.to_string())
}

/// Remplit tout le format : agrandit ou réduit puis coupe ce qui dépasse, au centre.
fn cover(i: &ColorImage, (w, h): (u32, u32)) -> Vec<u8> {
    let [iw, ih] = i.resolution();
    let k = (iw as f32 / w as f32).min(ih as f32 / h as f32);
    let (x0, y0) = ((iw as f32 - w as f32 * k) / 2.0, (ih as f32 - h as f32 * k) / 2.0);
    let (px, mut o) = (i.pixels(), Vec::with_capacity((w * h * 3) as usize));
    // plusieurs lectures par point quand l'image est réduite
    let m = (k.ceil() as usize).clamp(1, 8);
    let at = |x: f32, y: f32| {
        let (x, y) = ((x - 0.5).clamp(0.0, (iw - 1) as f32), (y - 0.5).clamp(0.0, (ih - 1) as f32));
        let (a, b) = (x as usize, y as usize);
        let (c, d) = ((a + 1).min(iw - 1), (b + 1).min(ih - 1));
        let (fx, fy) = (x.fract(), y.fract());
        let p = |x: usize, y: usize| px[y * iw + x].to_array();
        let (p, q, r, s) = (p(a, b), p(c, b), p(a, d), p(c, d));
        [0, 1, 2].map(|j| (p[j] as f32 * (1.0 - fx) + q[j] as f32 * fx) * (1.0 - fy) + (r[j] as f32 * (1.0 - fx) + s[j] as f32 * fx) * fy)
    };
    for y in 0..h {
        for x in 0..w {
            let mut c = [0f32; 3];
            for v in 0..m {
                for u in 0..m {
                    let q = at(x0 + (x as f32 + (u as f32 + 0.5) / m as f32) * k, y0 + (y as f32 + (v as f32 + 0.5) / m as f32) * k);
                    (0..3).for_each(|j| c[j] += q[j]);
                }
            }
            o.extend(c.map(|v| (v / (m * m) as f32).round() as u8));
        }
    }
    o
}

/// Ajoute les images du passage au film ; rend leur nombre.
fn append(f: &Film, skip: u32) -> Result<u32, String> {
    let err = |e: std::io::Error| format!("Images illisibles : {e}");
    let one = (f.size.0 * f.size.1 * 3) as u64;
    let src = dir().join("images.npy");
    let mut i = File::open(&src).map_err(err)?;
    let at = body(&mut i).ok_or("Images illisibles.")?;
    let n = (i.metadata().map_err(err)?.len() - at) / one;
    // On garde une image de plus que prévu plutôt que de couper un groupe de quatre.
    let take = n.saturating_sub(skip as u64).min(f.missing() as u64);
    i.seek(SeekFrom::Start(at + skip as u64 * one)).map_err(err)?;
    let mut o = File::options().create(true).write(true).truncate(false).open(dir().join("film.rgb")).map_err(err)?;
    o.set_len(f.made as u64 * one).map_err(err)?; // un ajout coupé en route est refait
    o.seek(SeekFrom::End(0)).map_err(err)?;
    // Chaque passage assombrit et durcit un peu l'image : une suite garde l'exposition de l'image dont elle part.
    let keep = if skip > 0 { frame(f, f.made - 1).map(|i| tone(i.pixels().iter().map(|p| [p.r(), p.g(), p.b()]))) } else { None };
    let mut b = vec![0u8; one as usize];
    for _ in 0..take {
        i.read_exact(&mut b).map_err(err)?;
        if let Some(k) = &keep {
            steady(&mut b, k);
        }
        o.write_all(&b).map_err(err)?;
    }
    o.sync_data().map_err(err)?;
    drop(o);
    let _ = std::fs::remove_file(src);
    if take == 0 { Err("Le moteur n'a rendu aucune image.".into()) } else { Ok(take as u32) }
}

/// Moyenne et écart de chaque couleur.
fn tone(px: impl Iterator<Item = [u8; 3]>) -> [(f32, f32); 3] {
    let (mut n, mut a, mut q) = (0f64, [0f64; 3], [0f64; 3]);
    for p in px {
        n += 1.0;
        for c in 0..3 {
            a[c] += p[c] as f64;
            q[c] += (p[c] as f64).powi(2);
        }
    }
    [0, 1, 2].map(|c| ((a[c] / n) as f32, (q[c] / n - (a[c] / n).powi(2)).max(0.0).sqrt() as f32))
}

/// Ramène une image vers l'exposition voulue, à 80 % pour laisser vivre les vrais changements de lumière.
fn steady(b: &mut [u8], to: &[(f32, f32); 3]) {
    let is = tone(b.as_chunks::<3>().0.iter().copied());
    let table: [[u8; 256]; 3] = [0, 1, 2].map(|c| {
        let gain = (to[c].1.max(1.0) / is[c].1.max(1.0)).clamp(0.6, 1.6).powf(0.8);
        let mean = is[c].0 + (to[c].0 - is[c].0) * 0.8;
        std::array::from_fn(|v| ((v as f32 - is[c].0) * gain + mean).round().clamp(0.0, 255.0) as u8)
    });
    b.chunks_exact_mut(3).for_each(|p| (0..3).for_each(|c| p[c] = table[c][p[c] as usize]));
}

fn colors(b: &[u8], size: (u32, u32)) -> ColorImage {
    ColorImage::from_rgb([size.0 as usize, size.1 as usize], b)
}

/// Une image du film.
pub fn frame(f: &Film, k: u32) -> Option<ColorImage> {
    let one = (f.size.0 * f.size.1 * 3) as usize;
    let mut i = File::open(dir().join("film.rgb")).ok()?;
    i.seek(SeekFrom::Start(k as u64 * one as u64)).ok()?;
    let mut b = vec![0; one];
    i.read_exact(&mut b).ok()?;
    Some(colors(&b, f.size))
}

/// L'ébauche après la dernière étape, avec sa date pour savoir quand la relire.
pub fn sketch(f: &Film, seen: Option<std::time::SystemTime>) -> Option<(std::time::SystemTime, ColorImage)> {
    let p = dir().join("apercu.npy");
    let at = p.metadata().and_then(|m| m.modified()).ok()?;
    if Some(at) == seen {
        return None;
    }
    let mut i = File::open(p).ok()?;
    let from = body(&mut i)?;
    i.seek(SeekFrom::Start(from)).ok()?;
    let mut b = vec![0; (f.size.0 * f.size.1 * 3) as usize];
    i.read_exact(&mut b).ok()?;
    Some((at, colors(&b, f.size)))
}

/// Écrit la vidéo en MP4 avec l'encodeur H.264 de Windows.
#[cfg(windows)]
fn mp4(f: &Film, fps: u32, out: &Path) -> Result<(), String> {
    use windows::Win32::Media::MediaFoundation::*;
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
    use windows::core::HSTRING;
    let (w, h) = (f.size.0 as usize, f.size.1 as usize);
    let mut src = File::open(dir().join("film.rgb")).map_err(|e| format!("Images illisibles : {e}"))?;
    let mut rgb = vec![0u8; w * h * 3];
    let pair = |a: u32, b: u32| (a as u64) << 32 | b as u64;
    let mut write = || -> windows::core::Result<()> {
        // SAFETY: interfaces COM comptées par la bibliothèque ; chaque tampon est verrouillé à la taille demandée.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
            let s: IMFSinkWriter = MFCreateSinkWriterFromURL(&HSTRING::from(out), None, None)?;
            let kind = |sub| -> windows::core::Result<IMFMediaType> {
                let m = MFCreateMediaType()?;
                m.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                m.SetGUID(&MF_MT_SUBTYPE, sub)?;
                m.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                m.SetUINT64(&MF_MT_FRAME_SIZE, pair(w as u32, h as u32))?;
                m.SetUINT64(&MF_MT_FRAME_RATE, pair(fps, 1))?;
                m.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
                Ok(m)
            };
            let o = kind(&MFVideoFormat_H264)?;
            o.SetUINT32(&MF_MT_AVG_BITRATE, (w * h * fps as usize / 3).max(2_000_000) as u32)?;
            let k = s.AddStream(&o)?;
            let i = kind(&MFVideoFormat_RGB32)?;
            i.SetUINT32(&MF_MT_DEFAULT_STRIDE, (w * 4) as u32)?; // lignes de haut en bas
            s.SetInputMediaType(k, &i, None)?;
            s.BeginWriting()?;
            let each = 10_000_000 / fps as i64;
            for n in 0..f.made as i64 {
                src.read_exact(&mut rgb)?;
                let b = MFCreateMemoryBuffer((w * h * 4) as u32)?;
                let mut p = std::ptr::null_mut();
                b.Lock(&mut p, None, None)?;
                let d = std::slice::from_raw_parts_mut(p, w * h * 4);
                for (d, c) in d.chunks_exact_mut(4).zip(rgb.chunks_exact(3)) {
                    d.copy_from_slice(&[c[2], c[1], c[0], 255]);
                }
                b.Unlock()?;
                b.SetCurrentLength((w * h * 4) as u32)?;
                let x = MFCreateSample()?;
                x.AddBuffer(&b)?;
                x.SetSampleTime(n * each)?;
                x.SetSampleDuration(each)?;
                s.WriteSample(k, &x)?;
            }
            s.Finalize()?;
            MFShutdown()
        }
    };
    write().map_err(|e| format!("Windows n'a pas pu créer le fichier MP4 : {}. Les images sont gardées : reprends pour réessayer.", e.message()))
}

/// Écrit la vidéo en MP4 (H.264) : avec l'aide AVFoundation livrée, sinon avec ffmpeg.
#[cfg(target_os = "macos")]
fn mp4(f: &Film, fps: u32, out: &Path) -> Result<(), String> {
    let raw = dir().join("film.rgb");
    let mut helper_error = None;
    // L'aide est compilée avec l'application et déposée dans un dossier temporaire le temps d'écrire la vidéo.
    const AIDE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/configmam-video"));
    if !AIDE.is_empty() {
        use std::os::unix::fs::PermissionsExt;
        let helper = std::env::temp_dir().join(format!("configmam-video-{}", std::process::id()));
        if std::fs::write(&helper, AIDE).is_ok() && std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).is_ok() {
            let run = std::process::Command::new(&helper)
                .arg(f.size.0.to_string())
                .arg(f.size.1.to_string())
                .arg(fps.to_string())
                .arg(&raw)
                .arg(out)
                .stdin(std::process::Stdio::null())
                .output();
            let _ = std::fs::remove_file(&helper);
            match run {
                Ok(r) if r.status.success() && out.is_file() => return Ok(()),
                Ok(r) => helper_error = Some(String::from_utf8_lossy(&r.stderr).trim().to_owned()),
                Err(e) => helper_error = Some(e.to_string()),
            }
        }
    }
    // Repli : ffmpeg, s'il est installé.
    let ffmpeg = ["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg"].into_iter().map(PathBuf::from).find(|p| p.is_file())
        .or_else(|| std::env::var_os("PATH").and_then(|p| std::env::split_paths(&p).map(|d| d.join("ffmpeg")).find(|p| p.is_file())));
    let Some(ffmpeg) = ffmpeg else {
        return Err(match helper_error {
            Some(e) if !e.is_empty() => format!("La vidéo n'a pas pu être écrite : {e}. Les images sont gardées : reprends pour réessayer."),
            _ => "La vidéo n'a pas pu être écrite : l'aide AVFoundation manque et ffmpeg n'est pas installé. Installe ffmpeg avec « brew install ffmpeg », puis reprends la vidéo : les images calculées sont gardées.".into(),
        });
    };
    let run = std::process::Command::new(ffmpeg)
        .args(["-y", "-hide_banner", "-loglevel", "error", "-f", "rawvideo", "-pix_fmt", "rgb24", "-s"])
        .arg(format!("{}x{}", f.size.0, f.size.1))
        .args(["-r", &fps.to_string(), "-i"])
        .arg(&raw)
        .args(["-an", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-movflags", "+faststart"])
        .arg(out)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("ffmpeg ne démarre pas : {e}"))?;
    if run.status.success() && out.exists() {
        Ok(())
    } else {
        Err(format!("ffmpeg n'a pas pu créer le fichier MP4 : {}. Les images sont gardées : reprends pour réessayer.", String::from_utf8_lossy(&run.stderr).trim()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_follow_the_published_recipe() {
        let r = recipe("lingbot-30b").unwrap();
        for k in 0..r.steps() {
            let [s, image, state, noise] = r.mix(k);
            // un point entre image et bruit doit arriver au niveau suivant : même part d'image, même quantité de bruit
            let t = r.levels[k + 1];
            assert!((image + state * (1.0 - s) - (1.0 - t)).abs() < 1e-4, "étape {k}");
            assert!(((state * s).powi(2) + noise * noise - t * t).abs() < 1e-3, "étape {k}");
        }
        // valeurs calculées avec le programme de l'éditeur
        let close = |a: [f32; 4], b: [f32; 4]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-4);
        assert!(close(r.mix(1), [0.954_595, 0.0815277, 0.4041915, 0.8132307]), "{:?}", r.mix(1));
        assert_eq!(r.mix(7), [0.301_677_6, 1.0, 0.0, 0.0]);
        assert_eq!(recipe("wan-5b").unwrap().mix(3), [0.625, 1.0, 0.0, 0.0]);
    }

    #[test]
    fn reads_the_directors_plan() {
        let out = r#"> {"scene":"A fox runs. [0.0s] — — —","camera":"Still shot.","camera_info":{"color":"Cool"},"elements":[{"name":"fox"}]} [end of text]"#;
        let v: Value = serde_json::from_str(&read_plan(out, 2.0).unwrap()).unwrap();
        assert_eq!((v["duration"].as_u64(), v["caption"]["prominent_elements"][0]["name"].as_str()), (Some(2), Some("fox")));
        assert_eq!(v["caption"]["comprehensive_description"]["scene_content_description"], "A fox runs.");
        assert!(read_plan("rien", 2.0).is_none());
        assert!(serde_json::from_str::<Value>(include_str!("film/plan.json")).is_ok());
    }

    #[test]
    fn passes_fit_the_card() {
        let r = recipe("wan-5b").unwrap();
        assert_eq!(r.pass((832, 480), 2 << 30, true), 25);
        assert_eq!(r.pass((832, 480), 12 << 30, true), 121);
        assert!(r.pass((832, 480), 2 << 30, false) > 25, "le processeur n'a pas cette limite de temps");
        assert_eq!(r.pass((1280, 704), 2 << 30, true), 9);
        assert_eq!(recipe("lingbot-30b").unwrap().pass((480, 272), 2 << 30, true), 29);
    }

    #[test]
    fn keeps_the_fastest_chip() {
        let mut f = Film::new("wan-5b", "x", (832, 480), 49, 1, None);
        let none = BTreeMap::new();
        assert_eq!(chip(&f, false, true, 4, &none), CPU);
        assert_eq!(chip(&f, true, true, 4, &none), CARD);
        f.times.insert(CARD.into(), 100.0);
        assert_eq!(chip(&f, true, false, 3, &none), CARD);
        assert_eq!(chip(&f, true, true, 3, &none), CPU);
        f.times.insert(CPU.into(), 80.0);
        assert_eq!(chip(&f, true, true, 2, &none), CPU);
        f.times.insert(CPU.into(), 120.0);
        assert_eq!(chip(&f, true, true, 2, &none), CARD);
    }

    #[test]
    fn holds_the_exposure_of_the_previous_pass() {
        let was: Vec<u8> = (0..3000).map(|k| 90 + (k % 40) as u8).collect();
        let to = tone(was.as_chunks::<3>().0.iter().copied());
        let mut dark: Vec<u8> = was.iter().map(|v| v - 40).collect();
        steady(&mut dark, &to);
        let now = tone(dark.as_chunks::<3>().0.iter().copied());
        assert!((0..3).all(|c| (to[c].0 - now[c].0 - 8.0).abs() < 1.0 && (to[c].1 - now[c].1).abs() < 1.0), "{now:?} {to:?}");
    }

    #[test]
    fn crops_without_stretching() {
        let mut i = ColorImage::filled([40, 20], eframe::egui::Color32::RED);
        (0..20).for_each(|y| i.pixels_mut()[y * 40 + 20] = eframe::egui::Color32::BLUE);
        let c = cover(&i, (10, 10));
        assert_eq!(c.len(), 300);
        assert!(c[4 * 3 + 2] > 0 || c[5 * 3 + 2] > 0, "le centre reste au centre");
        assert_eq!(&c[..3], &[255, 0, 0]);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn writes_mp4_with_the_helper() {
        if std::env::var_os("CONFIGMAM_TEST_VIDEO").is_none() {
            return;
        }
        let (w, h, fps) = (160u32, 120u32, 10u32);
        let f = Film::new("essai", "", (w, h), 20, 1, None);
        let d = dir();
        std::fs::create_dir_all(&d).unwrap();
        let mut raw = Vec::with_capacity((w * h * 3 * 20) as usize);
        for n in 0..20u32 {
            for y in 0..h {
                for x in 0..w {
                    raw.extend([(x * 255 / w) as u8, (y * 255 / h) as u8, ((n * 9 + x + y) % 255) as u8]);
                }
            }
        }
        std::fs::write(d.join("film.rgb"), &raw).unwrap();
        let out = d.join("essai.mp4");
        mp4(&f, fps, &out).unwrap();
        assert!(out.metadata().map(|m| m.len() > 1000).unwrap_or(false));
        let _ = std::fs::remove_file(&out);
        let _ = std::fs::remove_file(d.join("film.rgb"));
    }
}
