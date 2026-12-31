//! Serveur local de CStudio : les langages d'OpenAI (Chat et Responses) et d'Anthropic (Messages).
//!
//! Un modèle tourne soit sur notre moteur, soit sur un `llama-server` officiel, auquel la demande est transmise telle quelle.

use crate::chat::{self, Event, Parser};
use crate::experts::{Limits, Stats};
use crate::http::{self, Request, Sse};
use crate::places::{Baton, Places};
use crate::session::{Engine, Mode, Options, Report, Setup};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Clone)]
pub struct Config {
    pub port: u16,
    /// Dossiers où chercher les modèles.
    pub dirs: Vec<PathBuf>,
    /// `llama-server.exe` installé, s'il existe.
    pub llama: Option<PathBuf>,
    pub threads: usize,
    /// Mémoire à laisser au reste du PC.
    pub keep_free: u64,
    /// Part d'erreur admise pour lire moins sur le disque ; 0 : modèle exact.
    pub tolerance: f32,
    /// Minutes sans demande avant de rendre toute la mémoire.
    pub idle_minutes: u64,
    /// Taille de conversation demandée à llama.cpp.
    pub context: usize,
    /// Modèles gardés en mémoire à la fois.
    pub models: usize,
}

#[derive(Clone, Debug)]
pub struct Found {
    pub id: String,
    pub path: PathBuf,
    pub prepared: bool,
    pub mmproj: Option<PathBuf>,
    /// Tourne sur notre moteur, sinon sur llama.cpp.
    pub ours: bool,
    /// llama.cpp sait aussi le faire tourner, avec ses images ou sur une grosse carte.
    pub both: bool,
    pub size: u64,
}

/// Les modèles de texte installés dans `dirs`.
/// Le format d'un modèle à trois valeurs, `None` pour tous les autres. Lire un en-tête prend une fraction de seconde :
/// la réponse est gardée tant que le fichier ne change pas.
fn ternary(p: &Path) -> Option<u32> {
    type Seen = std::collections::HashMap<PathBuf, (Option<SystemTime>, Option<u32>)>;
    static SEEN: Mutex<Option<Seen>> = Mutex::new(None);
    let date = std::fs::metadata(p).and_then(|m| m.modified()).ok();
    if let Some(x) = SEEN.lock().unwrap().get_or_insert_default().get(p)
        && x.0 == date
    {
        return x.1;
    }
    let raw = crate::gguf::Gguf::open(p).ok().and_then(|g| crate::model::ternary(&g));
    SEEN.lock().unwrap().get_or_insert_default().insert(p.to_owned(), (date, raw));
    raw
}

pub fn models(dirs: &[PathBuf]) -> Vec<Found> {
    let mut v: Vec<Found> = vec![];
    for d in dirs {
        let Ok(list) = std::fs::read_dir(d) else { continue };
        let paths: Vec<PathBuf> = list.flatten().map(|e| e.path()).collect();
        for p in &paths {
            let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let len = |p: &Path| std::fs::metadata(p).map_or(0, |m| m.len());
            if p.join("carte.json").is_file() {
                v.push(Found { id: name, path: p.clone(), prepared: true, ours: true, both: false, mmproj: None, size: crate::prepare::files(p).iter().map(|f| len(f)).sum() });
                continue;
            }
            let Some(stem) = name.strip_suffix(".gguf") else { continue };
            // les parties 2 et suivantes, et les modules de vision, accompagnent un autre fichier
            let part = stem.rsplit_once("-of-").and_then(|x| x.0.rsplit_once('-')).map(|x| x.1);
            if stem.starts_with("mmproj") || stem.ends_with(".mmproj") || stem.ends_with(".mtp") || part.is_some_and(|n| n != "00001") {
                continue;
            }
            let mm = p.with_file_name(format!("{stem}.mmproj.gguf"));
            let mmproj = mm.is_file().then_some(mm);
            let (size, raw) = (len(p), ternary(p));
            // Seul llama.cpp voit les images, et il ne lit que le format 42.
            let (ours, both) = (raw.is_some(), raw == Some(42));
            v.push(Found { id: stem.to_owned(), path: p.clone(), prepared: false, ours, both, size, mmproj: mmproj.filter(|_| !ours || both) });
        }
    }
    v.sort_by(|a, b| a.id.cmp(&b.id).then(b.prepared.cmp(&a.prepared)));
    v.dedup_by(|a, b| a.id == b.id); // la version préparée passe devant
    v
}

enum Runner {
    None,
    Ours(Box<Engine>),
    /// `key` : sans elle, llama-server refuse de répondre aux autres programmes et aux pages web.
    Llama { child: Child, port: u16, key: String },
}

struct Loaded {
    id: String,
    run: Runner,
}

/// Ce que montre l'interface, sans attendre la fin d'une réponse.
#[derive(Default, Clone)]
struct Status {
    model: String,
    engine: &'static str,
    phase: &'static str,
    done: usize,
    prompt: usize,
    speed: f32,
    prompt_speed: f32,
    accepted: usize,
    drafted: usize,
    resident: u64,
    stats: Option<Stats>,
    error: String,
}

/// Une place pour un modèle.
struct Slot {
    loaded: Mutex<Loaded>,
    status: Mutex<Status>,
    last: Mutex<Instant>,
    cancel: AtomicBool,
    /// Numéro donné par configmam à la demande en cours, 0 si elle vient d'un autre outil.
    serving: AtomicU64,
}
impl Slot {
    fn new() -> Slot {
        Slot { loaded: Mutex::new(Loaded { id: String::new(), run: Runner::None }), status: Mutex::default(), last: Mutex::new(Instant::now()), cancel: AtomicBool::new(false), serving: AtomicU64::new(0) }
    }
    fn hold(&self) -> MutexGuard<'_, Loaded> {
        self.loaded.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn unload(&self, l: &mut Loaded) {
        if let Runner::Llama { child, .. } = &mut l.run {
            let _ = child.kill();
            let _ = child.wait();
        }
        l.run = Runner::None;
        l.id.clear();
        *self.status.lock().unwrap() = Status::default();
    }
}

pub struct Server {
    cfg: Config,
    slots: Vec<Slot>,
    /// Qui occupe quelle place, et qui attend.
    places: Places,
    /// Deux modèles qui répondent ensemble calculent chacun leur tour, un mot à la fois.
    baton: Baton,
    active: AtomicU64,
    /// Demandes parties en ligne : numéro donné par configmam, et de quoi les arrêter.
    away: Mutex<Vec<(u64, Arc<AtomicBool>)>>,
}

/// Une place obtenue, rendue à la fin de la demande.
struct Seat<'a> {
    server: &'a Server,
    n: usize,
}
impl Drop for Seat<'_> {
    fn drop(&mut self) {
        *self.server.slots[self.n].last.lock().unwrap() = Instant::now();
        self.server.places.leave(self.n);
    }
}

/// Le client a-t-il fermé sa connexion ?
fn gone(c: &TcpStream) -> bool {
    if c.set_nonblocking(true).is_err() {
        return true;
    }
    let r = c.peek(&mut [0]);
    let _ = c.set_nonblocking(false);
    match r {
        Ok(n) => n == 0,
        Err(e) => e.kind() != std::io::ErrorKind::WouldBlock,
    }
}

/// Cartes vues par llama.cpp : « Vulkan0: Quadro M1000M (2213 MiB, 1910 MiB free) ».
fn devices(exe: &Path) -> String {
    let mut c = Command::new(exe);
    c.arg("--list-devices").stdin(std::process::Stdio::null());
    crate::os::quiet(&mut c);
    c.output().map(|o| [o.stdout, o.stderr].concat()).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default()
}

/// Une carte d'au moins 5 Go : elle bat largement le processeur.
fn strong(list: &str) -> bool {
    cards(list).1.iter().any(|d| d.2 >= 5000)
}

/// La question elle-même montre-t-elle une image ? Celles d'avant, ou rendues par un outil, ne comptent pas.
fn asks_picture(b: &Value) -> bool {
    let last = b["messages"].as_array().or(b["input"].as_array()).and_then(|a| a.last());
    last.is_some_and(|m| m["role"] == "user" && m["content"].as_array().into_iter().flatten().any(|p| p["content"].is_null() && pictures(p)))
}
/// Une demande contient-elle une image, dans l'un des trois langages ?
fn pictures(b: &Value) -> bool {
    match b {
        Value::Object(o) => o.get("type").and_then(Value::as_str).is_some_and(|t| ["image", "image_url", "input_image"].contains(&t)) || o.iter().any(|(k, v)| ["messages", "input", "content"].contains(&k.as_str()) && pictures(v)),
        Value::Array(a) => a.iter().any(pictures),
        _ => false,
    }
}

type Card<'a> = (&'a str, &'a str, u64);
/// Les puces intégrées, puis les vraies cartes : identifiant, nom, mémoire en Mio.
fn cards(list: &str) -> (Vec<Card<'_>>, Vec<Card<'_>>) {
    let all: Vec<Card> = list
        .lines()
        .filter_map(|l| {
            let (id, rest) = l.trim().split_once(": ")?;
            let (name, mem) = rest.rsplit_once(" (")?;
            let ok = id.ends_with(|c: char| c.is_ascii_digit()) && id.chars().all(|c| c.is_ascii_alphanumeric());
            Some((id, name, mem.split_once(" MiB")?.0.parse().ok()?)).filter(|_| ok)
        })
        .collect();
    let chip = |n: &str| {
        let n = n.to_lowercase();
        let has = |l: &[&str]| l.iter().any(|x| n.contains(x));
        if has(&["intel"]) {
            // Les cartes Arc portent une lettre et un numéro (A770, B580) ; les puces, non (Arc Graphics, 140V).
            !has(&["arc(tm) a", "arc(tm) b", "arc a", "arc b", "arc(tm) pro", "arc pro"])
        } else {
            // Une puce AMD s'appelle « Radeon … Graphics », sans RX ni PRO.
            has(&["adreno"]) || has(&["radeon"]) && has(&["graphics"]) && !has(&["rx ", "pro "])
        }
    };
    all.into_iter().partition(|d| chip(d.1))
}

/// Répartit le travail entre une vraie carte et la puce graphique du processeur.
///
/// Laissé seul, llama.cpp partage le modèle avec la puce, plus lente, et réserve 1 Go de marge, la moitié d'une
/// petite carte. Mesuré sur une Quadro de 2 Go et une Intel HD 530 : 10,7 tokens/s au lieu de 4,3.
///
/// `all_in` : tout sur la carte, sans partage avec le processeur. Le chargement échoue si elle est trop petite.
fn placement(list: &str, vision: bool, all_in: bool) -> Vec<String> {
    let (chips, cards) = cards(list);
    // Un lot de 512 occupe une petite carte si longtemps que Windows la croit figée et la réinitialise
    // (« device lost »). Par 128, la vitesse mesurée est la même.
    let gentle = || ["--ubatch-size".to_owned(), "128".to_owned()];
    let Some(small) = cards.iter().map(|d| d.2).min() else {
        return if chips.is_empty() { vec![] } else { gentle().into() };
    };
    let list: Vec<&str> = cards.iter().map(|d| d.0).collect();
    let mut a = vec!["--device".into(), list.join(","), "--fit-target".into(), (small / 16).clamp(128, 1024).to_string()];
    if let Some(c) = chips.first().filter(|_| vision && small < 6000) {
        a.extend(["--mmproj-device".into(), c.0.to_owned()]);
    }
    if small < 6000 {
        a.extend(gentle());
    }
    if all_in {
        a.extend(["-ngl".into(), "all".into()]);
    }
    a
}

/// Réglages de l'utilisateur : « auto », « cpu », « gpu » ou « hybride », et l'usage de la mémoire de la carte.
fn compute() -> (String, bool) {
    let v = |k| std::env::var(k).unwrap_or_default();
    (v("CSTUDIO_CALCUL"), v("CSTUDIO_CARTE") != "0")
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Une demande, quel que soit le langage du client.
struct Ask {
    model: String,
    messages: Vec<Value>,
    tools: Vec<Value>,
    options: Options,
    stops: Vec<String>,
    think: bool,
    stream: bool,
}

/// Traduit les événements du moteur dans le langage du client.
trait Writer {
    fn begin(&mut self) -> bool;
    fn event(&mut self, e: Event) -> bool;
    fn ping(&mut self) -> bool;
    /// Est-ce le moment de donner l'avancement ? Seulement aux clients qui l'ont demandé.
    fn quick(&mut self) -> bool {
        false
    }
    fn progress(&mut self, _read: usize, _total: usize, _written: usize) -> bool {
        true
    }
    /// Un mot pour configmam, à joindre à la fin.
    fn note(&mut self, _v: Value) {}
    fn end(&mut self, r: &Report, full: bool);
    fn fail(&mut self, m: &str);
}

/// Début des noms des modèles en ligne. Aucun fichier installé ne peut s'appeler ainsi : pas de confusion possible.
pub const ONLINE: &str = "api/";

/// Une demande pour un modèle en ligne, réduite à ce dont il a besoin : ni en-têtes, ni identifiants du client.
pub struct Errand {
    pub model: String,
    /// Au format d'OpenAI, images comprises.
    pub messages: Vec<Value>,
    pub tools: Vec<Value>,
    pub max: Option<usize>,
    pub temperature: Option<f32>,
    pub stops: Vec<String>,
    /// Réflexion demandée ou refusée ; `None` : au choix du modèle.
    pub think: Option<bool>,
    pub effort: Option<String>,
    /// La demande vient des discussions de configmam.
    pub ours: bool,
}
pub struct Return {
    pub report: Report,
    /// Coupée par la limite de longueur.
    pub full: bool,
    /// Ce que montre configmam : données cachées, prix.
    pub note: Value,
}
/// Les modèles en ligne, quand l'utilisateur les a ouverts.
pub trait Online: Send + Sync {
    fn models(&self) -> Vec<Value>;
    /// Pourquoi ce modèle ne peut pas servir maintenant.
    fn refuse(&self, model: &str) -> Option<String>;
    /// `out` reçoit la réponse au fil de l'eau, `None` pour signaler l'attente, et rend faux si le client est parti.
    fn answer(&self, e: Errand, stop: &Arc<AtomicBool>, out: &mut dyn FnMut(Option<Event>) -> bool) -> Result<Return, String>;
}
pub static AFAR: std::sync::OnceLock<Box<dyn Online>> = std::sync::OnceLock::new();

/// Demandes en cours, et façon d'ajouter un programme qui se sert du moteur : il ne s'arrête qu'avec le dernier.
pub static ACTIVE: AtomicU64 = AtomicU64::new(0);
/// Plus aucun programme ne se sert du moteur : la lecture d'avance ne servirait à personne.
pub static DESERTED: AtomicBool = AtomicBool::new(false);
pub static JOIN: std::sync::OnceLock<fn(u32)> = std::sync::OnceLock::new();

pub fn run(cfg: Config) -> Result<(), String> {
    let l = TcpListener::bind(("127.0.0.1", cfg.port)).map_err(|e| format!("port {} occupé : {e}", cfg.port))?;
    let _job = crate::os::kill_children_on_exit();
    let n = cfg.models.clamp(1, 4);
    let s = Arc::new(Server { cfg, slots: (0..n).map(|_| Slot::new()).collect(), places: Places::new(n), baton: Baton::default(), active: AtomicU64::new(0), away: Mutex::default() });
    let w = s.clone();
    std::thread::spawn(move || w.background());
    for c in l.incoming().flatten() {
        let s = s.clone();
        std::thread::spawn(move || {
            if let Some(q) = http::read(&c) {
                s.active.fetch_add(1, Relaxed);
                ACTIVE.fetch_add(1, Relaxed);
                s.route(&c, &q);
                s.active.fetch_sub(1, Relaxed);
                ACTIVE.fetch_sub(1, Relaxed);
            }
        });
    }
    Ok(())
}

impl Server {
    /// Entre deux demandes : précharge les experts demandés, suit la mémoire du PC, puis libère tout.
    fn background(&self) {
        let mut busy = true;
        loop {
            std::thread::sleep(Duration::from_millis(if busy { 5 } else { 500 }));
            busy = false;
            for s in &self.slots {
                let Ok(mut l) = s.loaded.try_lock() else { continue };
                let idle = s.last.lock().unwrap().elapsed();
                if self.active.load(Relaxed) == 0 && self.cfg.idle_minutes > 0 && idle > Duration::from_secs(self.cfg.idle_minutes * 60) && !matches!(l.run, Runner::None) {
                    s.unload(&mut l);
                    continue;
                }
                if let Runner::Ours(e) = &mut l.run
                    && let Some(x) = &mut e.model.experts
                {
                    busy |= x.idle().unwrap_or(false);
                    s.status.lock().unwrap().stats = Some(x.stats);
                }
            }
        }
    }

    /// Le modèle demandé. Les outils de code envoient parfois leur propre nom de modèle : on garde alors le dernier utilisé.
    fn wanted(&self, id: &str) -> Result<Found, String> {
        // Un modèle en ligne n'est jamais remplacé en silence, ni l'inverse.
        if id.starts_with(ONLINE) {
            return Err("ce modèle est en ligne : il ne se charge pas sur ce PC".into());
        }
        let mut list = models(&self.cfg.dirs);
        let last = self.places.latest();
        let i = list.iter().position(|m| m.id == id).or_else(|| list.iter().position(|m| last.as_ref() == Some(&m.id))).unwrap_or(0);
        if list.is_empty() { Err("aucun modèle installé dans CStudio".into()) } else { Ok(list.swap_remove(i)) }
    }

    /// Attend son tour, premier arrivé premier servi : un outil qui enchaîne ses demandes ne doit pas passer devant.
    /// Rend `None` si le client est parti entre-temps ; charger un gros modèle pour lui ne servirait à rien.
    fn turn(&self, c: &TcpStream, m: &Found) -> Option<Seat<'_>> {
        self.places.enter(&m.id, &|| gone(c)).map(|n| Seat { server: self, n })
    }

    /// Fait de la place en mémoire : les autres modèles inoccupés sortent, le plus ancien d'abord. S'ils travaillent
    /// tous et que la mémoire manque, on attend qu'ils aient fini plutôt que de faire ramer le PC.
    fn make_room(&self, me: usize, m: &Found, c: &TcpStream) -> Result<(), String> {
        // Un modèle réparti sur le SSD s'adapte à la place qu'il trouve.
        let need = if m.prepared { 3 << 30 } else { m.size + m.size / 8 } + self.cfg.keep_free;
        loop {
            if crate::os::memory().0 >= need {
                return Ok(());
            }
            let mut others: Vec<usize> = (0..self.slots.len()).filter(|n| *n != me && !self.slots[*n].status.lock().unwrap().engine.is_empty()).collect();
            if others.is_empty() {
                return Ok(());
            }
            others.sort_by_key(|n| *self.slots[*n].last.lock().unwrap());
            let freed = others.iter().any(|n| {
                self.places.evict(*n, || {
                    let s = &self.slots[*n];
                    s.unload(&mut s.hold());
                })
            });
            if !freed {
                if gone(c) {
                    return Err("client parti".into());
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }

    /// `sees` : la discussion contient une image.
    fn load(&self, n: usize, l: &mut Loaded, m: &Found, sees: bool, c: &TcpStream) -> Result<(), String> {
        let slot = &self.slots[n];
        if l.id == m.id {
            let alive = if let Runner::Llama { child, .. } = &mut l.run { matches!(child.try_wait(), Ok(None)) } else { true };
            // Un modèle chargé pour ses images les garde : la question suivante en parlera sans doute encore.
            if alive && !(sees && m.mmproj.is_some() && matches!(l.run, Runner::Ours(_))) {
                return Ok(());
            }
        }
        slot.unload(l);
        *slot.status.lock().unwrap() = Status { model: m.id.clone(), phase: "chargement", ..Default::default() };
        let r = self.make_room(n, m, c).and_then(|()| self.start(m, sees));
        let mut st = slot.status.lock().unwrap();
        st.phase = "";
        match r {
            Ok(run) => {
                st.engine = if matches!(run, Runner::Ours(_)) { "CStudio" } else { "llama.cpp" };
                if let Runner::Ours(e) = &run {
                    st.resident = e.model.resident();
                }
                l.run = run;
                l.id = m.id.clone();
                Ok(())
            }
            Err(e) => {
                st.error = e.clone();
                self.places.forget(n);
                Err(e)
            }
        }
    }

    fn start(&self, m: &Found, sees: bool) -> Result<Runner, String> {
        let (how, card) = compute();
        // Notre moteur calcule ces modèles sur le processeur, plus vite que llama.cpp sur une petite carte.
        let first = std::env::var("CSTUDIO_MOTEUR").is_ok_and(|v| v == "llama.cpp");
        let theirs = |exe: &Path| !m.ours || m.both && (first || sees && m.mmproj.is_some() || card && (how == "gpu" || how != "cpu" && strong(&devices(exe))));
        if let Some(exe) = self.cfg.llama.as_ref().filter(|e| theirs(e)) {
            let place = if how == "cpu" || !card { vec!["--device".into(), "none".into()] } else { placement(&devices(exe), m.mmproj.is_some(), how == "gpu") };
            let r = self.start_llama(exe, m, &place);
            // Un pilote peut refuser cette répartition : llama.cpp choisit alors seul.
            return if r.is_err() && !place.is_empty() { self.start_llama(exe, m, &[]) } else { r };
        }
        let limits = Limits { keep_free: self.cfg.keep_free, max: 0, vram: card && how != "cpu" };
        // Une copie des experts sur un second disque double le débit.
        let name = m.path.file_name().unwrap_or_default();
        let mirror = self.cfg.dirs.iter().map(|d| d.join(name).join("experts.bin")).find(|p| m.prepared && p.is_file() && !p.starts_with(&m.path));
        Engine::open(&m.path, Setup { threads: self.cfg.threads, limits, mirror }).map(|mut e| {
            e.memo = self.cfg.dirs.first().map(|d| d.join("lectures"));
            Runner::Ours(Box::new(e))
        })
    }

    fn start_llama(&self, exe: &Path, m: &Found, place: &[String]) -> Result<Runner, String> {
        let port = TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map_err(|e| e.to_string())?.port();
        let key = crate::os::secret()?;
        let mut c = Command::new(exe);
        // Par l'environnement : une ligne de commande se lit depuis les autres programmes.
        c.env("LLAMA_API_KEY", &key);
        c.arg("-m").arg(&m.path).args(["--host", "127.0.0.1", "--jinja", "--no-webui", "-np", "1", "-b", "512"]); // petits lots : avancement visible, arrêt rapide
        c.args(["--port", &port.to_string(), "-t", &self.cfg.threads.to_string(), "-c", &self.cfg.context.to_string(), "--alias", &m.id]);
        if let Some(p) = &m.mmproj {
            c.arg("--mmproj").arg(p);
        }
        // Comme notre moteur : pas de réflexion, sauf si la demande la réclame. Sur un petit PC elle prend des minutes.
        c.args(["--chat-template-kwargs", r#"{"enable_thinking":false}"#]);
        c.args(place);
        let log = std::env::temp_dir().join("cstudio-llama.log");
        let out = std::fs::File::create(&log).map_err(|e| e.to_string())?;
        c.stdin(std::process::Stdio::null()).stdout(out.try_clone().map_err(|e| e.to_string())?).stderr(out);
        crate::os::quiet(&mut c);
        let mut child = c.spawn().map_err(|e| format!("llama.cpp ne démarre pas : {e}"))?;
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(600) {
            if let Ok(Some(_)) = child.try_wait() {
                let log = std::fs::read(&log).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
                let why = log.lines().rev().find(|l| l.contains("error") || l.contains("failed")).unwrap_or("arrêt inattendu");
                return Err(format!("llama.cpp n'a pas pu charger ce modèle : {why}"));
            }
            if healthy(port) {
                return Ok(Runner::Llama { child, port, key });
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        let _ = child.kill();
        Err("llama.cpp met trop de temps à charger ce modèle".into())
    }

    fn route(&self, c: &TcpStream, q: &Request) {
        let err = |code, m: &str| http::json(c, code, &json!({"type": "error", "error": {"type": "invalid_request_error", "message": m}}));
        if !q.is_local() {
            return err(403, "réservé à cette machine");
        }
        if q.method == "POST" && !q.body.is_empty() && serde_json::from_slice::<serde::de::IgnoredAny>(&q.body).is_err() {
            return err(400, "demande illisible : JSON en UTF-8 attendu");
        }
        let body = || serde_json::from_slice::<Value>(&q.body).unwrap_or(Value::Null);
        match (q.method.as_str(), q.path.as_str()) {
            ("GET", "/health" | "/") => http::json(c, 200, &json!({"status": "ok", "app": "cstudio"})),
            ("GET", "/v1/models" | "/models") => {
                let mut data: Vec<Value> = models(&self.cfg.dirs)
                    .iter()
                    .map(|m| json!({"id": m.id, "object": "model", "type": "model", "display_name": m.id, "created": 0, "owned_by": "cstudio", "size": m.size, "context": self.cfg.context, "vision": m.mmproj.is_some()}))
                    .collect();
                data.extend(AFAR.get().map(|a| a.models()).unwrap_or_default());
                http::json(c, 200, &json!({"object": "list", "data": data, "has_more": false}));
            }
            ("POST", "/cstudio/compagnon") => {
                let ok = body()["pid"].as_u64().and_then(|p| u32::try_from(p).ok()).zip(JOIN.get()).map(|(p, f)| f(p)).is_some();
                http::json(c, if ok { 200 } else { 400 }, &json!({"ok": ok}));
            }
            ("GET", "/cstudio/etat") => http::json(c, 200, &self.state()),
            ("POST", "/cstudio/arreter") => {
                // Avec un numéro, on n'arrête que cette demande-là, pas celle d'un autre outil.
                let id = body()["id"].as_u64().unwrap_or(0);
                self.slots.iter().filter(|s| id == 0 || id == s.serving.load(Relaxed)).for_each(|s| s.cancel.store(true, Relaxed));
                self.away.lock().unwrap().iter().filter(|a| id == 0 || id == a.0).for_each(|a| a.1.store(true, Relaxed));
                http::json(c, 200, &json!({"ok": true}));
            }
            ("POST", "/cstudio/liberer") => {
                let only = body()["model"].as_str().map(str::to_owned);
                for (n, s) in self.slots.iter().enumerate() {
                    if only.as_ref().is_none_or(|m| *m == s.status.lock().unwrap().model) {
                        s.cancel.store(true, Relaxed);
                        s.unload(&mut s.hold());
                        self.places.forget(n);
                    }
                }
                http::json(c, 200, &json!({"ok": true}));
            }
            ("POST", "/cstudio/charger") => {
                let b = body();
                if let Some(m) = b["model"].as_str().filter(|m| m.starts_with(ONLINE)) {
                    // Rien à charger : dire tout de suite si la porte est fermée.
                    return match shut(m) {
                        Some(why) => err(403, &why),
                        None => http::json(c, 200, &json!({"ok": true})),
                    };
                }
                let r = self.wanted(b["model"].as_str().unwrap_or("")).and_then(|m| {
                    let Some(seat) = self.turn(c, &m) else { return Err("client parti".into()) };
                    self.slots[seat.n].serving.store(0, Relaxed);
                    self.load(seat.n, &mut self.slots[seat.n].hold(), &m, b["images"] == true, c)
                });
                match r {
                    Ok(()) => http::json(c, 200, &json!({"ok": true})),
                    Err(e) => err(500, &e),
                }
            }
            ("POST", "/v1/messages/count_tokens") => self.count(c, &body()),
            ("POST", "/v1/chat/completions" | "/chat/completions") => self.ask(c, q, &body(), Api::Chat),
            ("POST", "/v1/messages") => self.ask(c, q, &body(), Api::Messages),
            ("POST", "/v1/responses" | "/responses") => self.ask(c, q, &body(), Api::Responses),
            _ => err(404, "adresse inconnue"),
        }
    }

    fn state(&self) -> Value {
        let all: Vec<Value> = self
            .slots
            .iter()
            .map(|slot| {
                let s = slot.status.lock().unwrap().clone();
                let x = s.stats.unwrap_or_default();
                json!({
                    "model": s.model, "engine": s.engine, "phase": s.phase, "error": s.error,
                    "tokens": s.done, "prompt": s.prompt, "speed": s.speed, "prompt_speed": s.prompt_speed,
                    "drafted": s.drafted, "accepted": s.accepted, "resident": s.resident,
                    "cache": {"used": x.used, "budget": x.budget, "total": x.total, "read": x.read, "hits": x.hits, "misses": x.misses, "sketched": x.sketched, "vram_used": x.vram_used, "vram_budget": x.vram_budget, "fetched": x.fetched},
                    "serving": slot.serving.load(Relaxed),
                })
            })
            .collect();
        // En tête, le dernier modèle sollicité : c'est lui que montre l'interface.
        let mut v = all[self.places.current()].clone();
        v["waiting"] = self.places.waiting().into();
        v["context"] = self.cfg.context.into();
        v["models"] = all.into();
        v
    }

    fn count(&self, c: &TcpStream, b: &Value) {
        let a = anthropic(b, false);
        let text = chat::render(None, &a.messages, &a.tools, false).unwrap_or_default().len() + a.tools.iter().map(|t| t.to_string().len()).sum::<usize>();
        let n = match self.slots[if a.model.starts_with(ONLINE) { return http::json(c, 200, &json!({"input_tokens": text / 4})) } else { self.places.current() }].loaded.try_lock().as_deref() {
            Ok(Loaded { run: Runner::Ours(e), .. }) => chat::render(e.template.as_deref(), &a.messages, &a.tools, a.think).map_or(text / 4, |t| e.tok.encode(&t, true).len()),
            _ => text / 4,
        };
        http::json(c, 200, &json!({"input_tokens": n}));
    }

    /// Une demande pour un modèle en ligne. Elle n'occupe aucune place : le modèle de ce PC continue à répondre.
    fn send_away(&self, c: &TcpStream, b: &Value, api: Api) {
        let a = match api {
            Api::Chat => openai(b),
            Api::Messages => anthropic(b, true),
            Api::Responses => responses(b, true),
        };
        let refuse = |code, m: &str| http::json(c, code, &json!({"type": "error", "error": {"type": "invalid_request_error", "message": m}}));
        if let Some(why) = shut(&a.model) {
            return refuse(403, &why);
        }
        let Some(far) = AFAR.get() else { return };
        if a.messages.is_empty() {
            return refuse(400, "aucun message");
        }
        let id = b["cstudio_id"].as_u64().unwrap_or(0);
        let stop = Arc::new(AtomicBool::new(false));
        self.away.lock().unwrap().push((id, stop.clone()));
        let mut w = writer(c, &a, b, api);
        let effort = [&b["reasoning_effort"], &b["output_config"]["effort"], &b["reasoning"]["effort"]].into_iter().find_map(Value::as_str).map(str::to_owned);
        let think = b["chat_template_kwargs"]["enable_thinking"].as_bool().or(match b["thinking"]["type"].as_str() {
            Some("disabled") => Some(false),
            Some("enabled") => Some(true),
            _ => None,
        });
        let e = Errand {
            max: ["max_completion_tokens", "max_tokens", "max_output_tokens"].iter().find_map(|k| b[*k].as_u64()).map(|n| n as usize),
            temperature: b["temperature"].as_f64().map(|t| t as f32).filter(|_| id == 0),
            ours: id != 0,
            model: a.model,
            messages: a.messages,
            tools: a.tools,
            stops: a.stops,
            think,
            effort,
        };
        // Tant que rien n'est écrit, une erreur garde son propre code ; ensuite elle passe dans la réponse.
        let mut open = false;
        let r = far.answer(e, &stop, &mut |x| {
            if !std::mem::replace(&mut open, true) && !w.begin() {
                return false;
            }
            !gone(c)
                && match x {
                    Some(e) => w.event(e),
                    None => w.ping(),
                }
        });
        self.away.lock().unwrap().retain(|x| !Arc::ptr_eq(&x.1, &stop));
        match r {
            Ok(r) => {
                if open || w.begin() {
                    w.note(r.note);
                    w.end(&r.report, r.full);
                }
            }
            Err(m) => w.fail(&m),
        }
    }

    fn ask(&self, c: &TcpStream, q: &Request, b: &Value, api: Api) {
        if b["model"].as_str().is_some_and(|m| m.starts_with(ONLINE)) {
            return self.send_away(c, b, api);
        }
        let fail = |m: &str| http::json(c, 500, &json!({"type": "error", "error": {"type": "api_error", "message": m}}));
        let mut a = match api {
            Api::Chat => openai(b),
            Api::Messages => anthropic(b, false),
            Api::Responses => responses(b, false),
        };
        if a.messages.is_empty() {
            return http::json(c, 400, &json!({"type": "error", "error": {"type": "invalid_request_error", "message": "aucun message"}}));
        }
        let m = match self.wanted(&a.model) {
            Ok(m) => m,
            Err(e) => return fail(&e),
        };
        let Some(seat) = self.turn(c, &m) else { return };
        let slot = &self.slots[seat.n];
        slot.serving.store(b["cstudio_id"].as_u64().unwrap_or(0), Relaxed);
        slot.cancel.store(false, Relaxed);
        let mut l = slot.hold();
        if let Err(e) = self.load(seat.n, &mut l, &m, pictures(b), c) {
            return fail(&e);
        }
        a.model = l.id.clone();
        *slot.last.lock().unwrap() = Instant::now();
        match &mut l.run {
            Runner::None => fail("aucun modèle chargé"),
            Runner::Llama { port, key, .. } => {
                slot.status.lock().unwrap().phase = "réponse";
                match forward(c, q, *port, key, &slot.cancel) {
                    // La carte perdue ne revient pas dans ce processus : la prochaine demande en ouvrira un neuf.
                    Ok(true) => slot.unload(&mut l),
                    Ok(false) => {}
                    Err(e) => fail(&format!("llama.cpp ne répond plus : {e}")),
                }
            }
            Runner::Ours(_) if asks_picture(b) => {
                let why = if m.mmproj.is_some() { "La lecture d'images demande llama.cpp, qui n'est pas installé. CStudio l'installe à l'ouverture de l'application." } else { "Ce modèle ne lit pas les images. Choisis un modèle qui les lit." };
                http::json(c, 400, &json!({"type": "error", "error": {"type": "invalid_request_error", "message": why}}));
            }
            Runner::Ours(e) => {
                a.options.mode = if self.cfg.tolerance > 0.0 { Mode::Fluid } else { Mode::Faithful };
                a.options.tolerance = self.cfg.tolerance;
                let mut w = writer(c, &a, b, api);
                let turn = self.baton.take();
                let said = self.answer(c, slot, &turn, e, &a, &mut *w);
                drop(w);
                let _ = c.shutdown(std::net::Shutdown::Write); // la réponse est complète, le client n'attend pas la suite
                slot.status.lock().unwrap().phase = "";
                if let Some(said) = said {
                    self.look_ahead(seat.n, e, a, said);
                }
            }
        }
        slot.status.lock().unwrap().phase = "";
    }

    /// Au tour suivant, le gabarit réécrit souvent la réponse sans sa réflexion : un modèle à état doit alors la relire.
    /// Autant le faire pendant que la personne lit, et s'arrêter dès qu'une demande arrive.
    fn look_ahead(&self, n: usize, e: &mut Engine, a: Ask, said: String) {
        if !e.model.recurrent() {
            return;
        }
        const MARK: &str = "\u{1}suite\u{1}";
        let mut m = a.messages;
        m.push(json!({"role": "assistant", "content": said}));
        m.push(json!({"role": "user", "content": MARK}));
        let Ok(text) = chat::render(e.template.as_deref(), &m, &a.tools, a.think) else { return };
        let Some(i) = text.find(MARK) else { return };
        let mut ids = e.tok.encode(&text[..i], true);
        ids.pop(); // le dernier token peut fusionner avec le début de la question
        if let Err(e) = e.read_ahead(&ids, &|| !DESERTED.load(Relaxed) && self.places.waiting() == 0 && self.places.alone(n) && !self.slots[n].cancel.load(Relaxed)) {
            eprintln!("lecture d'avance : {e}");
        }
    }

    /// Combien de tokens du début ne dépendent pas de la discussion : les consignes et les outils.
    fn constant(&self, e: &Engine, a: &Ask, ids: &[u32]) -> usize {
        const MARK: &str = "\u{1}question\u{1}";
        let Some(i) = a.messages.iter().position(|m| m["role"] == "user") else { return 0 };
        let mut m = a.messages[..i].to_vec();
        m.push(json!({"role": "user", "content": MARK}));
        let Ok(t) = chat::render(e.template.as_deref(), &m, &a.tools, a.think) else { return 0 };
        let Some(i) = t.find(MARK) else { return 0 };
        e.tok.encode(&t[..i], true).iter().zip(ids).take_while(|(a, b)| a == b).count().saturating_sub(1)
    }

    /// Rend le texte de la réponse si elle est allée au bout sans appeler d'outil.
    fn answer(&self, c: &TcpStream, slot: &Slot, turn: &crate::places::Turn<'_>, e: &mut Engine, a: &Ask, w: &mut dyn Writer) -> Option<String> {
        let mut said = Some(String::new());
        let text = match chat::render(e.template.as_deref(), &a.messages, &a.tools, a.think) {
            Ok(t) => t,
            Err(m) => {
                w.fail(&m);
                return None;
            }
        };
        let ids = e.tok.encode(&text, true);
        let mut o = a.options.clone();
        o.keep = self.constant(e, a, &ids);
        {
            let mut s = slot.status.lock().unwrap();
            (s.phase, s.prompt, s.done, s.error) = ("lecture", ids.len(), 0, String::new());
        }
        if !w.begin() {
            return None;
        }
        let mut send = |w: &mut dyn Writer, e: Event| {
            match (&e, &mut said) {
                (Event::Text(t), Some(s)) => s.push_str(t),
                (Event::Call(..), _) => said = None,
                _ => {}
            }
            w.event(e)
        };
        let mut p = Parser::new(&a.tools, a.stops.clone(), text.trim_end().ends_with("<think>"));
        if e.tok.harmony {
            p = p.harmony(&text);
        }
        let start = Instant::now();
        let mut first: Option<Instant> = None;
        let mut n = 0;
        let mut pinged = Instant::now();
        let r = e.generate(&ids, &o, &mut |t, rep| {
            if slot.cancel.load(Relaxed) {
                return false;
            }
            turn.pass(); // un autre modèle attend peut-être de calculer
            if !t.is_empty() {
                n += 1;
            }
            if w.quick() && !w.progress(rep.read, ids.len(), n) {
                return false;
            }
            if t.is_empty() && first.is_none() || pinged.elapsed() > Duration::from_secs(5) {
                pinged = Instant::now();
                // Sans réponse au fil de l'eau, rien n'est écrit avant la fin : seule la connexion dit si le client est parti.
                if !w.ping() || gone(c) {
                    return false;
                }
            }
            if t.is_empty() {
                let mut s = slot.status.lock().unwrap();
                s.stats = rep.experts;
                if first.is_none() {
                    s.done = rep.read; // avancement de la lecture
                }
                return true;
            }
            let f = *first.get_or_insert_with(Instant::now);
            {
                let mut s = slot.status.lock().unwrap();
                s.phase = "réponse";
                s.done = n;
                s.stats = rep.experts;
                s.prompt_speed = s.prompt as f32 / f.duration_since(start).as_secs_f32().max(1e-3);
                if n > 1 {
                    s.speed = (n - 1) as f32 / f.elapsed().as_secs_f32().max(1e-3);
                }
            }
            p.push(t, false).into_iter().all(|e| send(w, e)) && !p.stopped
        });
        match r {
            Ok(r) => {
                p.push("", true).into_iter().all(|e| send(w, e));
                let mut s = slot.status.lock().unwrap();
                s.stats = r.experts;
                (s.accepted, s.drafted) = (r.accepted, r.drafted);
                s.resident = e.model.resident();
                s.speed = r.tokens as f32 / r.time.as_secs_f32().max(1e-3);
                drop(s);
                w.end(&r, r.tokens >= a.options.max);
                said.filter(|_| !slot.cancel.load(Relaxed))
            }
            Err(m) => {
                slot.status.lock().unwrap().error = m.clone();
                w.fail(&m);
                None
            }
        }
    }
}

/// Pourquoi ce modèle en ligne ne peut pas répondre.
fn shut(model: &str) -> Option<String> {
    match AFAR.get() {
        Some(a) => a.refuse(model),
        None => Some("Les modèles en ligne ne sont pas disponibles dans ce programme.".into()),
    }
}

fn writer<'a>(c: &'a TcpStream, a: &Ask, b: &Value, api: Api) -> Box<dyn Writer + 'a> {
    match api {
        Api::Chat => Box::new(ChatOut { progress: b["return_progress"] == true, ..ChatOut::new(c, a) }),
        Api::Messages => Box::new(MessagesOut::new(c, a)),
        Api::Responses => Box::new(ResponsesOut::new(c, a)),
    }
}

fn healthy(port: u16) -> bool {
    let Ok(mut s) = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(300)) else { return false };
    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
    let mut b = [0; 12];
    s.write_all(b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").is_ok() && s.read_exact(&mut b).is_ok() && &b[9..] == b"200"
}

/// Transmet la demande à llama-server et recopie sa réponse au fil de l'eau.
/// Beaucoup de modèles n'acceptent qu'une consigne système, en tête, alors que les outils de code en envoient
/// plusieurs. On les réunit, et on retire les outils que seul le service d'origine sait exécuter.
fn tidy(path: &str, body: &[u8]) -> Option<Vec<u8>> {
    let mut b: Value = serde_json::from_slice(body).ok()?;
    let responses = path.ends_with("/responses");
    if let Some(a) = b.get_mut("system").and_then(Value::as_array_mut) {
        a.retain(|p| !p["text"].as_str().is_some_and(|t| t.starts_with(BILLING)));
    }
    let mut told = vec![];
    if let Some(s) = b["instructions"].as_str().filter(|_| responses) {
        told.push(s.to_owned());
    }
    let list = b.get_mut(if responses { "input" } else { "messages" })?.as_array_mut()?;
    list.retain(|m| {
        let system = matches!(m["role"].as_str(), Some("system" | "developer"));
        if system {
            told.push(chat::content_text(&m["content"]));
        }
        !system
    });
    told.retain(|t| !t.is_empty());
    if !told.is_empty() {
        let all = told.join("\n\n");
        if responses {
            b["instructions"] = all.into();
        } else if path.ends_with("/chat/completions") {
            list.insert(0, json!({"role": "system", "content": all}));
        } else {
            let mut blocks = match b["system"].take() {
                Value::String(s) => vec![json!({"type": "text", "text": s})],
                Value::Array(a) => a,
                _ => vec![],
            };
            blocks.push(json!({"type": "text", "text": all}));
            b["system"] = blocks.into();
        }
    }
    if responses && let Some(t) = b["tools"].as_array_mut() {
        t.retain(|t| t["type"] == "function");
    }
    serde_json::to_vec(&b).ok()
}

fn forward(mut c: &TcpStream, q: &Request, port: u16, key: &str, cancel: &AtomicBool) -> std::io::Result<bool> {
    let mut s = TcpStream::connect(("127.0.0.1", port))?;
    let path = if q.path.starts_with("/v1") { q.path.clone() } else { format!("/v1{}", q.path) };
    let body = tidy(&path, &q.body);
    let body = body.as_deref().unwrap_or(&q.body);
    write!(s, "POST {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {key}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len())?;
    s.write_all(body)?;
    s.set_read_timeout(Some(Duration::from_millis(500)))?;
    let mut b = vec![0; 64 << 10];
    let mut lost = false;
    loop {
        if cancel.load(Relaxed) {
            return Ok(false); // fermer la connexion arrête le calcul
        }
        match s.read(&mut b) {
            Ok(0) => return Ok(lost),
            Ok(n) => {
                // l'erreur du moteur est un court message JSON à elle seule
                lost |= b[..n].windows(26).any(|w| w == b"\"message\":\"Compute error.\"");
                if c.write_all(&b[..n]).is_err() {
                    return Ok(lost); // le client est parti
                }
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                if gone(c) {
                    return Ok(lost);
                }
            }
            Err(e) => return Err(e),
        }
    }
}

#[derive(Clone, Copy)]
enum Api {
    Chat,
    Messages,
    Responses,
}

/// Ligne de facturation que Claude Code place en tête de ses consignes : elle ne dit rien au modèle.
const BILLING: &str = "x-anthropic-billing-header";

/// Un outil au format des gabarits.
fn tool(name: &Value, description: &Value, schema: &Value) -> Value {
    let mut p = schema.clone();
    if let Some(o) = p.as_object_mut() {
        o.shift_remove("$schema"); // une adresse web, inutile au modèle
    }
    json!({"type": "function", "function": {"name": name, "description": description, "parameters": p}})
}

fn options(b: &Value, max: Option<u64>) -> Options {
    let d = Options::default();
    let f = |k: &str, d: f32| b[k].as_f64().map_or(d, |v| v as f32);
    Options {
        max: max.unwrap_or(4096).clamp(1, 1 << 20) as usize,
        temperature: f("temperature", d.temperature).clamp(0.0, 2.0),
        top_p: f("top_p", d.top_p).clamp(0.01, 1.0),
        top_k: b["top_k"].as_u64().map_or(d.top_k, |v| v as usize),
        // Un appel d'outil recopie des chemins et du code à la lettre : pénaliser les répétitions les abîme.
        repeat: f("repeat_penalty", if b["tools"].as_array().is_some_and(|t| !t.is_empty()) { 1.0 } else { d.repeat }).clamp(0.5, 2.0),
        seed: b["seed"].as_u64().unwrap_or_else(|| SystemTime::now().duration_since(UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64)),
        ..d
    }
}

fn strings(v: &Value) -> Vec<String> {
    match v {
        Value::String(s) => vec![s.clone()],
        Value::Array(a) => a.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect(),
        _ => vec![],
    }
}

fn openai(b: &Value) -> Ask {
    Ask {
        model: b["model"].as_str().unwrap_or("").to_owned(),
        messages: b["messages"].as_array().cloned().unwrap_or_default(),
        tools: b["tools"].as_array().cloned().unwrap_or_default(),
        options: options(b, b["max_completion_tokens"].as_u64().or(b["max_tokens"].as_u64())),
        stops: strings(&b["stop"]),
        think: b["chat_template_kwargs"]["enable_thinking"].as_bool().unwrap_or(false),
        stream: b["stream"] == true,
    }
}

/// Une image dans la forme d'OpenAI, d'où qu'elle vienne.
fn image(p: &Value) -> Option<Value> {
    let url = match p["type"].as_str()? {
        "image" => match p["source"]["type"].as_str()? {
            "base64" => format!("data:{};base64,{}", p["source"]["media_type"].as_str()?, p["source"]["data"].as_str()?),
            _ => p["source"]["url"].as_str()?.to_owned(),
        },
        "input_image" => p["image_url"].as_str()?.to_owned(),
        "image_url" => p["image_url"]["url"].as_str()?.to_owned(),
        _ => return None,
    };
    Some(json!({"type": "image_url", "image_url": {"url": url}}))
}
/// Un contenu en texte simple, ou en morceaux si `see` et qu'il montre une image.
fn content(c: &Value, see: bool) -> Value {
    match c.as_array() {
        Some(a) if see && a.iter().any(|p| image(p).is_some()) => a.iter().filter_map(|p| image(p).or_else(|| Some(json!({"type": "text", "text": p["text"].as_str()?})))).collect(),
        _ => chat::content_text(c).into(),
    }
}

/// `see` : garder les images, pour un modèle en ligne qui les lit.
fn anthropic(b: &Value, see: bool) -> Ask {
    let mut out = vec![];
    let sys = match &b["system"] {
        Value::Array(a) => a.iter().filter_map(|p| p["text"].as_str()).filter(|t| !t.starts_with(BILLING)).collect::<Vec<_>>().join("\n"),
        s => chat::content_text(s),
    };
    if !sys.is_empty() {
        out.push(json!({"role": "system", "content": sys}));
    }
    for m in b["messages"].as_array().into_iter().flatten() {
        let Some(parts) = m["content"].as_array() else {
            out.push(m.clone());
            continue;
        };
        let (mut text, mut calls, mut thought, mut shown) = (vec![], vec![], String::new(), vec![]);
        for p in parts {
            match p["type"].as_str() {
                Some("text") => text.push(p["text"].as_str().unwrap_or("").to_owned()),
                Some("thinking") => thought += p["thinking"].as_str().unwrap_or(""),
                Some("tool_use") => calls.push(json!({"id": p["id"], "type": "function", "function": {"name": p["name"], "arguments": p["input"].to_string()}})),
                Some("tool_result") => out.push(json!({"role": "tool", "tool_call_id": p["tool_use_id"], "content": content(&p["content"], see)})),
                Some("image") if see => shown.extend(image(p)),
                Some("image") => text.push("[image : ce modèle ne lit pas les images]".into()),
                _ => {}
            }
        }
        if !text.is_empty() || !calls.is_empty() || !shown.is_empty() {
            let mut v = json!({"role": m["role"], "content": text.join("\n")});
            if !shown.is_empty() {
                shown.push(json!({"type": "text", "text": text.join("\n")}));
                v["content"] = shown.into();
            }
            if !calls.is_empty() {
                v["tool_calls"] = calls.into();
            }
            // Entre deux appels d'outil, le modèle doit retrouver ce qu'il pensait.
            if !thought.is_empty() {
                v["reasoning_content"] = thought.into();
            }
            out.push(v);
        }
    }
    let tools = b["tools"].as_array().into_iter().flatten().filter(|t| t["input_schema"].is_object());
    Ask {
        model: b["model"].as_str().unwrap_or("").to_owned(),
        messages: out,
        tools: tools.map(|t| tool(&t["name"], &t["description"], &t["input_schema"])).collect(),
        options: options(b, b["max_tokens"].as_u64()),
        stops: strings(&b["stop_sequences"]),
        // « adaptive », que Claude Code envoie toujours, laisse le choix : sur un PC, répondre tout de suite vaut mieux.
        think: b["thinking"]["type"] == "enabled",
        stream: b["stream"] == true,
    }
}

fn responses(b: &Value, see: bool) -> Ask {
    let mut out = vec![];
    if let Some(s) = b["instructions"].as_str() {
        out.push(json!({"role": "system", "content": s}));
    }
    match &b["input"] {
        Value::String(s) => out.push(json!({"role": "user", "content": s})),
        Value::Array(a) => {
            for i in a {
                match i["type"].as_str() {
                    Some("function_call") => {
                        let call = json!({"id": i["call_id"], "type": "function", "function": {"name": i["name"], "arguments": i["arguments"]}});
                        // plusieurs appels de suite appartiennent au même message
                        match out.last_mut().and_then(|m: &mut Value| m.get_mut("tool_calls")).and_then(Value::as_array_mut) {
                            Some(v) => v.push(call),
                            None => out.push(json!({"role": "assistant", "content": "", "tool_calls": [call]})),
                        }
                    }
                    Some("function_call_output") => out.push(json!({"role": "tool", "tool_call_id": i["call_id"], "content": content(&i["output"], see)})),
                    Some("reasoning") => {}
                    _ if i["role"].is_string() => out.push(json!({"role": i["role"], "content": content(&i["content"], see)})),
                    _ => {}
                }
            }
        }
        _ => {}
    }
    let tools = b["tools"].as_array().into_iter().flatten().filter(|t| t["type"] == "function");
    Ask {
        model: b["model"].as_str().unwrap_or("").to_owned(),
        messages: out,
        tools: tools.map(|t| tool(&t["name"], &t["description"], &t["parameters"])).collect(),
        options: options(b, b["max_output_tokens"].as_u64()),
        stops: vec![],
        think: false,
        stream: b["stream"] == true,
    }
}

fn unique(prefix: &str) -> String {
    static N: AtomicU64 = AtomicU64::new(0);
    format!("{prefix}{:x}{:x}", now(), N.fetch_add(1, Relaxed))
}

struct ChatOut<'a> {
    c: &'a TcpStream,
    sse: Option<Sse<'a>>,
    stream: bool,
    id: String,
    model: String,
    text: String,
    think: String,
    calls: Vec<Value>,
    progress: bool,
    told: Instant,
    note: Value,
}
impl<'a> ChatOut<'a> {
    fn new(c: &'a TcpStream, a: &Ask) -> Self {
        ChatOut { c, sse: None, stream: a.stream, id: unique("chatcmpl-"), model: a.model.clone(), text: String::new(), think: String::new(), calls: vec![], progress: false, told: Instant::now(), note: Value::Null }
    }
    fn delta(&mut self, d: Value, finish: Value) -> bool {
        let v = json!({"id": self.id, "object": "chat.completion.chunk", "created": now(), "model": self.model, "choices": [{"index": 0, "delta": d, "finish_reason": finish}]});
        self.sse.as_mut().is_none_or(|s| s.send(None, &v.to_string()))
    }
}
impl Writer for ChatOut<'_> {
    fn begin(&mut self) -> bool {
        if self.stream {
            self.sse = Sse::start(self.c);
            return self.sse.is_some() && self.delta(json!({"role": "assistant", "content": ""}), Value::Null);
        }
        true
    }
    fn quick(&mut self) -> bool {
        self.progress && self.stream && self.told.elapsed() > Duration::from_millis(200)
    }
    /// Mêmes noms que llama.cpp. Pendant qu'un long appel d'outil s'écrit, rien d'autre n'indique que ça avance.
    fn progress(&mut self, read: usize, total: usize, written: usize) -> bool {
        self.told = Instant::now();
        let mut v = json!({"id": self.id, "object": "chat.completion.chunk", "created": now(), "model": self.model, "choices": [{"index": 0, "delta": {"content": ""}, "finish_reason": null}]});
        if written == 0 {
            v["prompt_progress"] = json!({"processed": read, "total": total});
        } else {
            v["timings"] = json!({"predicted_n": written});
        }
        self.sse.as_mut().is_none_or(|s| s.send(None, &v.to_string()))
    }
    fn ping(&mut self) -> bool {
        // Un vrai morceau, vide : beaucoup de clients ne comptent pas les commentaires et abandonnent une longue lecture.
        self.delta(json!({"content": ""}), Value::Null)
    }
    fn event(&mut self, e: Event) -> bool {
        match e {
            Event::Text(t) => {
                self.text += &t;
                self.delta(json!({"content": t}), Value::Null)
            }
            Event::Think(t) => {
                self.think += &t;
                self.delta(json!({"reasoning_content": t}), Value::Null)
            }
            Event::Call(n, a) => {
                let mut v = json!({"id": unique("call_"), "type": "function", "function": {"name": n, "arguments": a.to_string()}});
                self.calls.push(v.clone());
                v["index"] = (self.calls.len() - 1).into();
                self.delta(json!({"tool_calls": [v]}), Value::Null)
            }
        }
    }
    fn note(&mut self, v: Value) {
        self.note = v;
    }
    fn end(&mut self, r: &Report, full: bool) {
        let why = if !self.calls.is_empty() { "tool_calls" } else if full { "length" } else { "stop" };
        let mut usage = json!({"prompt_tokens": r.prompt, "completion_tokens": r.tokens, "total_tokens": r.prompt + r.tokens});
        if !self.note.is_null() {
            usage["prompt_tokens_details"] = json!({"cached_tokens": r.reused});
        }
        if self.stream {
            self.delta(json!({}), why.into());
            let v = json!({"id": self.id, "object": "chat.completion.chunk", "created": now(), "model": self.model, "choices": [], "usage": usage});
            let v = if self.note.is_null() { v } else { let mut v = v; v["cstudio"] = self.note.take(); v };
            if let Some(s) = &mut self.sse {
                s.send(None, &v.to_string());
                s.send(None, "[DONE]");
            }
            return;
        }
        let mut m = json!({"role": "assistant", "content": self.text});
        if !self.think.is_empty() {
            m["reasoning_content"] = self.think.as_str().into();
        }
        if !self.calls.is_empty() {
            m["tool_calls"] = self.calls.clone().into();
        }
        http::json(self.c, 200, &json!({"id": self.id, "object": "chat.completion", "created": now(), "model": self.model, "choices": [{"index": 0, "message": m, "finish_reason": why}], "usage": usage}));
    }
    fn fail(&mut self, m: &str) {
        let v = json!({"error": {"type": "api_error", "message": m}});
        match &mut self.sse {
            Some(s) => drop(s.send(None, &v.to_string())),
            None => http::json(self.c, 500, &v),
        }
    }
}

struct MessagesOut<'a> {
    c: &'a TcpStream,
    sse: Option<Sse<'a>>,
    stream: bool,
    id: String,
    model: String,
    blocks: Vec<Value>,
    open: bool,
}
impl<'a> MessagesOut<'a> {
    fn new(c: &'a TcpStream, a: &Ask) -> Self {
        MessagesOut { c, sse: None, stream: a.stream, id: unique("msg_"), model: a.model.clone(), blocks: vec![], open: false }
    }
    fn send(&mut self, v: Value) -> bool {
        self.sse.as_mut().is_none_or(|s| s.send(v["type"].as_str(), &v.to_string()))
    }
    fn close(&mut self) -> bool {
        let was = std::mem::replace(&mut self.open, false);
        !was || self.send(json!({"type": "content_block_stop", "index": self.blocks.len() - 1}))
    }
    fn piece(&mut self, kind: &str, field: &str, delta: &str, t: String) -> bool {
        if !(self.open && self.blocks.last().is_some_and(|b| b["type"] == kind)) {
            let mut b = json!({"type": kind, field: ""});
            if kind == "thinking" {
                b["signature"] = "".into();
            }
            if !self.close() {
                return false;
            }
            self.blocks.push(b.clone());
            self.open = true;
            if !self.send(json!({"type": "content_block_start", "index": self.blocks.len() - 1, "content_block": b})) {
                return false;
            }
        }
        let i = self.blocks.len() - 1;
        if let Value::String(s) = &mut self.blocks[i][field] {
            *s += &t;
        }
        self.send(json!({"type": "content_block_delta", "index": i, "delta": {"type": delta, field: t}}))
    }
    fn message(&self, r: &Report, why: Value) -> Value {
        json!({"id": self.id, "type": "message", "role": "assistant", "model": self.model, "content": self.blocks, "stop_reason": why, "stop_sequence": null,
            "usage": {"input_tokens": r.prompt, "output_tokens": r.tokens}})
    }
}
impl Writer for MessagesOut<'_> {
    fn begin(&mut self) -> bool {
        if !self.stream {
            return true;
        }
        self.sse = Sse::start(self.c);
        let m = self.message(&Report::default(), Value::Null);
        self.sse.is_some() && self.send(json!({"type": "message_start", "message": m}))
    }
    fn ping(&mut self) -> bool {
        self.sse.is_none() || self.send(json!({"type": "ping"}))
    }
    fn event(&mut self, e: Event) -> bool {
        match e {
            Event::Text(t) => {
                // pas de bloc pour les seuls retours à la ligne autour d'un appel d'outil
                if !self.open && t.trim().is_empty() {
                    return true;
                }
                self.piece("text", "text", "text_delta", t)
            }
            Event::Think(t) => self.piece("thinking", "thinking", "thinking_delta", t),
            Event::Call(n, a) => {
                self.close();
                let id = unique("toolu_");
                self.blocks.push(json!({"type": "tool_use", "id": id, "name": n, "input": a}));
                self.open = true;
                let i = self.blocks.len() - 1;
                self.send(json!({"type": "content_block_start", "index": i, "content_block": {"type": "tool_use", "id": id, "name": n, "input": {}}}))
                    && self.send(json!({"type": "content_block_delta", "index": i, "delta": {"type": "input_json_delta", "partial_json": a.to_string()}}))
                    && self.close()
            }
        }
    }
    fn end(&mut self, r: &Report, full: bool) {
        let tool = self.blocks.iter().any(|b| b["type"] == "tool_use");
        let why = if tool { "tool_use" } else if full { "max_tokens" } else { "end_turn" };
        if self.stream {
            self.close();
            self.send(json!({"type": "message_delta", "delta": {"stop_reason": why, "stop_sequence": null}, "usage": {"input_tokens": r.prompt, "output_tokens": r.tokens}}));
            self.send(json!({"type": "message_stop"}));
        } else {
            http::json(self.c, 200, &self.message(r, why.into()));
        }
    }
    fn fail(&mut self, m: &str) {
        let v = json!({"type": "error", "error": {"type": "api_error", "message": m}});
        if self.sse.is_some() {
            self.send(v);
        } else {
            http::json(self.c, 500, &v);
        }
    }
}

struct ResponsesOut<'a> {
    c: &'a TcpStream,
    sse: Option<Sse<'a>>,
    stream: bool,
    id: String,
    model: String,
    items: Vec<Value>,
    open: bool,
    seq: u64,
}
impl<'a> ResponsesOut<'a> {
    fn new(c: &'a TcpStream, a: &Ask) -> Self {
        ResponsesOut { c, sse: None, stream: a.stream, id: unique("resp_"), model: a.model.clone(), items: vec![], open: false, seq: 0 }
    }
    fn send(&mut self, mut v: Value) -> bool {
        v["sequence_number"] = self.seq.into();
        self.seq += 1;
        self.sse.as_mut().is_none_or(|s| s.send(v["type"].as_str(), &v.to_string()))
    }
    fn body(&self, status: &str, r: Option<&Report>) -> Value {
        let usage = r.map(|r| json!({"input_tokens": r.prompt, "output_tokens": r.tokens, "total_tokens": r.prompt + r.tokens, "input_tokens_details": {"cached_tokens": r.reused}, "output_tokens_details": {"reasoning_tokens": 0}}));
        json!({"id": self.id, "object": "response", "created_at": now(), "status": status, "model": self.model, "output": self.items, "usage": usage, "error": null, "tools": [], "parallel_tool_calls": true})
    }
    fn close(&mut self) -> bool {
        if !std::mem::replace(&mut self.open, false) {
            return true;
        }
        let i = self.items.len() - 1;
        self.items[i]["status"] = "completed".into();
        let it = self.items[i].clone();
        let part = &it["content"][0];
        self.send(json!({"type": "response.output_text.done", "item_id": it["id"], "output_index": i, "content_index": 0, "text": part["text"]}))
            && self.send(json!({"type": "response.content_part.done", "item_id": it["id"], "output_index": i, "content_index": 0, "part": part}))
            && self.send(json!({"type": "response.output_item.done", "output_index": i, "item": it}))
    }
}
impl Writer for ResponsesOut<'_> {
    fn begin(&mut self) -> bool {
        if !self.stream {
            return true;
        }
        self.sse = Sse::start(self.c);
        let b = self.body("in_progress", None);
        self.sse.is_some() && self.send(json!({"type": "response.created", "response": b}))
    }
    fn ping(&mut self) -> bool {
        self.sse.as_mut().is_none_or(Sse::ping)
    }
    fn event(&mut self, e: Event) -> bool {
        match e {
            Event::Think(_) => self.ping(),
            Event::Text(t) => {
                if !self.open {
                    if t.trim().is_empty() {
                        return true;
                    }
                    let id = unique("item_");
                    let i = self.items.len();
                    let part = json!({"type": "output_text", "text": "", "annotations": []});
                    let it = |c: Value| json!({"id": id, "type": "message", "role": "assistant", "status": "in_progress", "content": c});
                    self.items.push(it(json!([part])));
                    self.open = true;
                    if !(self.send(json!({"type": "response.output_item.added", "output_index": i, "item": it(json!([]))}))
                        && self.send(json!({"type": "response.content_part.added", "item_id": id, "output_index": i, "content_index": 0, "part": part})))
                    {
                        return false;
                    }
                }
                let i = self.items.len() - 1;
                if let Value::String(s) = &mut self.items[i]["content"][0]["text"] {
                    *s += &t;
                }
                let id = self.items[i]["id"].clone();
                self.send(json!({"type": "response.output_text.delta", "item_id": id, "output_index": i, "content_index": 0, "delta": t}))
            }
            Event::Call(n, a) => {
                self.close();
                let i = self.items.len();
                let args = a.to_string();
                let mut it = json!({"id": unique("fc_"), "type": "function_call", "status": "in_progress", "call_id": unique("call_"), "name": n, "arguments": ""});
                let ok = self.send(json!({"type": "response.output_item.added", "output_index": i, "item": it}))
                    && self.send(json!({"type": "response.function_call_arguments.delta", "item_id": it["id"], "output_index": i, "delta": args}))
                    && self.send(json!({"type": "response.function_call_arguments.done", "item_id": it["id"], "output_index": i, "arguments": args}));
                (it["status"], it["arguments"]) = ("completed".into(), args.into());
                self.items.push(it.clone());
                ok && self.send(json!({"type": "response.output_item.done", "output_index": i, "item": it}))
            }
        }
    }
    fn end(&mut self, r: &Report, full: bool) {
        self.close();
        let mut b = self.body(if full { "incomplete" } else { "completed" }, Some(r));
        if full {
            b["incomplete_details"] = json!({"reason": "max_output_tokens"});
        }
        if self.stream {
            self.send(json!({"type": if full { "response.incomplete" } else { "response.completed" }, "response": b}));
        } else {
            http::json(self.c, 200, &b);
        }
    }
    fn fail(&mut self, m: &str) {
        let mut b = self.body("failed", None);
        b["error"] = json!({"code": "server_error", "message": m});
        if self.sse.is_some() {
            self.send(json!({"type": "response.failed", "response": b}));
        } else {
            http::json(self.c, 500, &b);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_seen_in_the_three_languages() {
        let has = |v: Value| pictures(&v);
        assert!(has(json!({"messages": [{"role": "user", "content": [{"type": "text", "text": "?"}, {"type": "image_url", "image_url": {"url": "data:"}}]}]})));
        assert!(has(json!({"messages": [{"role": "user", "content": [{"type": "image", "source": {}}]}]})));
        assert!(has(json!({"input": [{"role": "user", "content": [{"type": "input_image", "image_url": "data:"}]}]})));
        // En parler ne suffit pas, et un outil nommé « image » non plus.
        assert!(!has(json!({"messages": [{"role": "user", "content": "image_url"}], "tools": [{"type": "image"}]})));
        let shot = json!({"role": "user", "content": [{"type": "image_url", "image_url": {"url": "data:"}}, {"type": "text", "text": "?"}]});
        let told = json!({"role": "user", "content": [{"type": "tool_result", "content": [{"type": "image", "source": {}}]}]});
        assert!(asks_picture(&json!({"messages": [shot]})) && asks_picture(&json!({"input": [shot]})));
        assert!(!asks_picture(&json!({"messages": [shot, {"role": "user", "content": "et après ?"}]})) && !asks_picture(&json!({"messages": [told]})));
    }

    /// Une vraie demande de Claude Code 2.1, raccourcie.
    #[test]
    fn claude_code_is_understood() {
        let a = anthropic(&json!({
            "system": [{"type": "text", "text": "x-anthropic-billing-header: cc_version=2.1;"}, {"type": "text", "text": "Consigne"}],
            "messages": [
                {"role": "user", "content": [{"type": "text", "text": "Que fait a.py ?"}]},
                {"role": "assistant", "content": [{"type": "thinking", "thinking": "Je dois le lire."}, {"type": "tool_use", "id": "t1", "name": "Read", "input": {"file_path": "a.py"}}]},
                {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1", "content": "print(1)"}]},
            ],
            "tools": [{"name": "Read", "description": "lit", "input_schema": {"$schema": "https://json-schema.org/", "type": "object", "properties": {}}}],
        }), false);
        assert_eq!(a.messages[0], json!({"role": "system", "content": "Consigne"}));
        assert_eq!(a.messages[2]["reasoning_content"], "Je dois le lire.");
        assert_eq!(a.messages[3]["role"], "tool");
        assert_eq!(a.tools[0]["function"]["parameters"], json!({"type": "object", "properties": {}}));
        assert_eq!(a.options.repeat, 1.0);
        assert_eq!(anthropic(&json!({"messages": [{"role": "user", "content": "x"}]}), false).options.repeat, Options::default().repeat);
    }

    #[test]
    fn a_big_card_is_not_a_small_one() {
        assert!(!strong("  Vulkan0: Quadro M1000M (2213 MiB, 1910 MiB free)\n  Vulkan1: Intel(R) HD Graphics 530 (8100 MiB, 8000 MiB free)"));
        assert!(strong("  Vulkan0: NVIDIA GeForce RTX 3060 (12288 MiB, 11800 MiB free)"));
    }

    #[test]
    fn gathers_system_messages() {
        let go = |p: &str, v: Value| serde_json::from_slice::<Value>(&tidy(p, v.to_string().as_bytes()).unwrap()).unwrap();
        let r = go("/v1/responses", json!({"input": [{"role": "developer", "content": [{"type": "input_text", "text": "A"}]}, {"role": "user", "content": "q"}, {"role": "developer", "content": "B"}], "tools": [{"type": "namespace"}, {"type": "function", "name": "f"}]}));
        assert!(r["instructions"] == "A\n\nB" && r["input"].as_array().unwrap().len() == 1 && r["tools"].as_array().unwrap().len() == 1, "{r}");
        let r = go("/v1/chat/completions", json!({"messages": [{"role": "system", "content": "A"}, {"role": "user", "content": "q"}, {"role": "system", "content": "B"}]}));
        assert!(r["messages"][0]["content"] == "A\n\nB" && r["messages"].as_array().unwrap().len() == 2, "{r}");
        let v = json!({"system": "A", "messages": [{"role": "user", "content": "q"}]});
        assert_eq!(go("/v1/messages", v.clone()), v);
        let r = go("/v1/messages", json!({"system": [{"type": "text", "text": "x-anthropic-billing-header: a"}, {"type": "text", "text": "B"}], "messages": []}));
        assert!(r["system"].as_array().unwrap().len() == 1 && r["system"][0]["text"] == "B", "{r}");
    }

    #[test]
    fn spreads_work_between_card_and_chip() {
        let l = "load_backend: loaded Vulkan backend from C:\\x\\ggml-vulkan.dll\nAvailable devices:\n  Vulkan0: Quadro M1000M (2213 MiB, 1910 MiB free)\n  Vulkan1: Intel(R) HD Graphics 530 (8131 MiB, 7469 MiB free)\n";
        assert_eq!(placement(l, true, false).join(" "), "--device Vulkan0 --fit-target 138 --mmproj-device Vulkan1 --ubatch-size 128");
        assert_eq!(placement(l, false, false).join(" "), "--device Vulkan0 --fit-target 138 --ubatch-size 128");
        assert_eq!(placement("  CUDA0: NVIDIA GeForce RTX 3060 (12288 MiB, 11200 MiB free)", true, false).join(" "), "--device CUDA0 --fit-target 768");
        assert_eq!(placement("  Vulkan0: Intel(R) UHD Graphics (8000 MiB, 7000 MiB free)", true, false).join(" "), "--ubatch-size 128");
        assert!(placement("", true, false).is_empty());
        let one = |n: &str| placement(&format!("  Vulkan0: {n} (16368 MiB, 15000 MiB free)"), false, false).join(" ");
        for card in ["AMD Radeon RX 7800 XT", "Radeon RX Vega", "AMD Radeon RX 580 Series", "AMD Radeon PRO W7700", "Intel(R) Arc(TM) A770 Graphics", "Intel(R) Arc(TM) B580 Graphics", "NVIDIA GeForce RTX 4080"] {
            assert_eq!(one(card), "--device Vulkan0 --fit-target 1023", "{card}");
        }
        for chip in ["AMD Radeon(TM) Graphics", "AMD Radeon 780M Graphics", "AMD Radeon(TM) Vega 8 Graphics", "Intel(R) Iris(R) Xe Graphics", "Intel(R) UHD Graphics 770", "Intel(R) Arc(TM) Graphics", "Intel(R) Arc(TM) 140V GPU (16GB)"] {
            assert_eq!(one(chip), "--ubatch-size 128", "{chip}");
        }
        let both = "  Vulkan0: AMD Radeon RX 6500 XT (4096 MiB, 3900 MiB free)\n  Vulkan1: AMD Radeon(TM) Graphics (8000 MiB, 7000 MiB free)";
        assert_eq!(placement(both, true, false).join(" "), "--device Vulkan0 --fit-target 256 --mmproj-device Vulkan1 --ubatch-size 128");
        assert!(placement(both, false, true).join(" ").ends_with("-ngl all"));
    }
}
