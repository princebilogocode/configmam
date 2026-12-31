//! CStudio côté application : réglages, tâches, moteurs, modèles installés et serveur local.

pub mod chat;
pub mod connect;
pub mod docs;
pub mod engines;
pub mod flux;
pub mod history;
pub mod hub;
pub mod install;
pub mod media;
pub mod music;
pub mod online;
pub mod reader;
pub mod song;
pub mod speech;
pub mod video;
pub mod voice;

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

pub use cstudio::server::Found;
use eframe::egui::Context;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::hw::Hw;
use crate::win;

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
pub struct Disk {
    pub letter: String,
    pub path: PathBuf,
    /// Mo/s dans les conditions du moteur ; 0 : pas mesuré.
    pub speed: f32,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Dossier des modèles, vide tant que les disques n'ont pas été mesurés.
    pub models: PathBuf,
    pub disks: Vec<Disk>,
    /// Part d'erreur admise sur les très gros modèles pour lire moins sur le disque ; 0 : exact.
    /// Le nom a changé avec les valeurs : 0,2 voulait dire Équilibré, et c'est maintenant Rapide.
    #[serde(rename = "precision")]
    pub tolerance: f32,
    /// Go de RAM laissés aux autres logiciels.
    pub keep: f32,
    pub context: usize,
    pub model: String,
    pub image: String,
    pub voice: String,
    /// Vitesse de lecture, 1 : naturelle, et intonation, de -1 à 1.
    pub pace: f32,
    pub tone: f32,
    /// Laisser le modèle réfléchir avant de répondre.
    pub think: bool,
    /// Où calculer : « auto », « cpu », « gpu » ou « hybride ».
    pub compute: String,
    /// Travaux confiés à un autre moteur que le nôtre : « llama », « musique », « ecoute ».
    pub others: Vec<String>,
    /// Cœurs employés ; 0 : tous les cœurs physiques.
    pub threads: usize,
    /// Placer une partie des très gros modèles sur la carte graphique.
    pub vram: bool,
    /// Minutes sans question avant de rendre la mémoire ; 0 : jamais.
    pub idle_minutes: u64,
    /// Modèles de texte gardés en mémoire à la fois.
    pub at_once: usize,
    /// Port du serveur local ; 0 : le premier libre à partir de 11500.
    pub port: u16,
    pub temperature: f32,
    pub top_p: f32,
    pub top_k: usize,
    pub repeat: f32,
    pub max_tokens: usize,
    /// Tirage des mots ; 0 : différent à chaque réponse.
    pub seed: u64,
    /// Consigne personnelle ajoutée à toutes les discussions.
    pub system: String,
    /// Dossier sur un second disque pour les très gros modèles, afin de lire les deux à la fois ; vide : choisi selon les débits.
    pub second: PathBuf,
    /// Garder le fichier téléchargé une fois le modèle préparé.
    pub keep_original: bool,
    /// Dossiers des créations, vides pour ceux de Windows.
    pub out_images: PathBuf,
    pub out_videos: PathBuf,
    pub out_sounds: PathBuf,
    /// Enregistrer les discussions.
    pub history: bool,
}
pub const COMPUTE: [&str; 4] = ["auto", "cpu", "gpu", "hybride"];
impl Settings {
    /// Une valeur illisible n'emporte pas tous les autres réglages.
    fn read(b: &[u8]) -> Self {
        let old: Value = serde_json::from_slice(b).unwrap_or_default();
        let mut s = Self::parse(b);
        // « Fidèle » se choisissait sous l'ancien nom : il reste fidèle.
        if old["precision"].is_null() && old["tolerance"].as_f64() == Some(0.0) {
            s.tolerance = 0.0;
        }
        s
    }
    fn parse(b: &[u8]) -> Self {
        if let Ok(s) = serde_json::from_slice::<Settings>(b) {
            return s.bounded();
        }
        let mut all = json!(Settings::default());
        if let Ok(Value::Object(o)) = serde_json::from_slice(b) {
            for (k, v) in o {
                let old = std::mem::replace(&mut all[&k], v);
                if serde_json::from_value::<Settings>(all.clone()).is_err() {
                    all[&k] = old;
                }
            }
        }
        serde_json::from_value::<Settings>(all).unwrap_or_default().bounded()
    }
    /// Ramène dans leurs bornes des valeurs écrites à la main ou par une autre version.
    pub fn bounded(mut self) -> Self {
        if !COMPUTE.contains(&self.compute.as_str()) {
            self.compute = "auto".into();
        }
        self.others.retain(|k| engines::OURS.iter().any(|o| o.0 == k));
        self.others.sort();
        self.others.dedup();
        self.tolerance = self.tolerance.clamp(0.0, 0.2);
        self.keep = self.keep.clamp(0.5, 64.0);
        self.pace = self.pace.clamp(0.6, 1.6);
        self.tone = self.tone.clamp(-1.0, 1.0);
        self.context = self.context.clamp(2048, 1 << 18);
        self.threads = self.threads.min(cstudio::os::physical_cores().max(std::thread::available_parallelism().map_or(1, |n| n.get())));
        self.idle_minutes = self.idle_minutes.min(240);
        self.at_once = self.at_once.clamp(1, 4);
        if self.port < 1024 {
            self.port = 0;
        }
        self.temperature = self.temperature.clamp(0.0, 2.0);
        self.top_p = self.top_p.clamp(0.05, 1.0);
        self.top_k = self.top_k.min(200);
        self.repeat = self.repeat.clamp(1.0, 1.5);
        self.max_tokens = self.max_tokens.clamp(64, 32_768);
        self.seed = self.seed.min(u32::MAX as u64);
        if self.system.chars().count() > 4000 {
            self.system = self.system.chars().take(4000).collect();
        }
        self
    }
}
/// Go de RAM laissés aux autres logiciels sur un PC qui en a `total` octets.
fn margin(total: u64) -> f32 {
    match total >> 30 {
        0..6 => 0.5,
        6..12 => 1.0,
        _ => 2.0,
    }
}
impl Default for Settings {
    fn default() -> Self {
        Settings {
            models: PathBuf::new(),
            disks: vec![],
            tolerance: 0.1,
            keep: margin(cstudio::os::memory().1),
            context: 16384,
            model: String::new(),
            image: String::new(),
            voice: String::new(),
            pace: 1.0,
            tone: 0.0,
            think: false,
            compute: "auto".into(),
            others: vec![],
            threads: 0,
            vram: true,
            idle_minutes: 10, at_once: 1,
            port: 0,
            temperature: 0.7,
            top_p: 0.8,
            top_k: 20,
            repeat: 1.05,
            max_tokens: 4096,
            seed: 0,
            system: String::new(),
            second: PathBuf::new(),
            keep_original: false,
            out_images: PathBuf::new(),
            out_videos: PathBuf::new(),
            out_sounds: PathBuf::new(),
            history: true,
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum State {
    Run,
    Done,
    Failed(String),
}

thread_local! {
    /// La clé d'accès pour qui ce fil lance une tâche ; vide quand c'est l'utilisateur.
    static AUTHOR: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}
/// Les tâches lancées par `f` appartiennent à cette clé.
pub fn on_behalf<T>(key: &str, f: impl FnOnce() -> T) -> T {
    AUTHOR.set(key.into());
    let r = f();
    AUTHOR.set(String::new());
    r
}
pub fn author() -> String {
    AUTHOR.with_borrow(String::clone)
}

#[derive(Clone)]
pub struct Job {
    id: u64,
    /// La clé d'accès qui l'a lancée, vide si c'est l'utilisateur.
    pub by: String,
    pub key: String,
    pub title: String,
    pub note: String,
    pub done: u64,
    pub total: u64,
    pub rate: f64,
    pub state: State,
    stop: Arc<AtomicBool>,
}

struct Server {
    child: Child,
    port: u16,
    /// Réglages avec lesquels il a démarré.
    config: String,
}

pub struct Inner {
    pub settings: Mutex<Settings>,
    jobs: Mutex<Vec<Job>>,
    pub models: Mutex<Vec<Found>>,
    /// Moteurs, images et voix présents : identifiant et dossier.
    pub assets: Mutex<BTreeMap<String, PathBuf>>,
    server: Mutex<Option<Server>>,
    port: AtomicU64,
    /// Dernier état donné par le serveur.
    pub live: Mutex<Value>,
    seen: Mutex<Instant>,
    next: AtomicU64,
    pub ctx: Context,
}

#[derive(Clone)]
pub struct Studio(pub Arc<Inner>);

/// Ce qu'une tâche utilise pour montrer où elle en est.
pub struct Ticket {
    pub studio: Studio,
    id: u64,
    stop: Arc<AtomicBool>,
    since: Mutex<(Instant, u64)>,
}

impl Ticket {
    fn edit(&self, f: impl FnOnce(&mut Job)) {
        if let Some(j) = lock(&self.studio.0.jobs).iter_mut().find(|j| j.id == self.id) {
            f(j);
        }
    }
    pub fn note(&self, t: impl Into<String>) {
        let t = t.into();
        *lock(&self.since) = (Instant::now(), 0);
        self.edit(|j| {
            j.note = t;
            (j.done, j.total, j.rate) = (0, 0, 0.0);
        });
        self.studio.0.ctx.request_repaint();
    }
    /// Rend faux quand l'utilisateur a demandé d'arrêter.
    pub fn progress(&self, done: u64, total: u64) -> bool {
        let mut s = lock(&self.since);
        let dt = s.0.elapsed().as_secs_f64();
        if dt > 0.5 {
            let rate = done.saturating_sub(s.1) as f64 / dt;
            let first = s.1 == 0;
            *s = (Instant::now(), done);
            self.edit(|j| {
                (j.done, j.total) = (done, total);
                j.rate = if first { 0.0 } else if j.rate == 0.0 { rate } else { j.rate * 0.7 + rate * 0.3 };
            });
            self.studio.0.ctx.request_repaint();
        }
        !self.stop.load(Relaxed)
    }
    pub fn stopped(&self) -> bool {
        self.stop.load(Relaxed)
    }
    pub fn flag(&self) -> &AtomicBool {
        &self.stop
    }
    pub fn halt(&self) -> &Arc<AtomicBool> {
        &self.stop
    }
    /// Télécharge et vérifie un fichier, s'il n'est pas déjà là.
    pub fn fetch(&self, what: &str, url: &str, to: &Path, size: u64, sha: Option<&str>) -> Result<(), String> {
        if to.is_file() {
            return Ok(());
        }
        let dir = to.parent().ok_or("Dossier invalide.")?;
        std::fs::create_dir_all(dir).map_err(|e| format!("Dossier impossible à créer : {e}"))?;
        let mut part = to.as_os_str().to_owned();
        part.push(".partiel");
        let have = std::fs::metadata(part).map_or(0, |m| m.len());
        room(dir, size.saturating_sub(have))?;
        self.note(what);
        win::download(url, to, sha, &mut |d, t| self.progress(d, if t > 0 { t } else { size }))
    }
}

/// Refuse avant de commencer si le disque n'a pas la place, avec 2 Go de marge pour Windows.
pub fn room(dir: &Path, need: u64) -> Result<(), String> {
    let free = free_space(dir);
    if need > 0 && free < need + (2 << 30) {
        return Err(format!("Pas assez de place : il faut {} et il reste {}.", crate::theme::mem(need), crate::theme::mem(free)));
    }
    Ok(())
}

pub fn free_space(dir: &Path) -> u64 {
    #[cfg(windows)]
    {
        use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        let mut free = 0;
        let up = dir.ancestors().find(|p| p.is_dir()).unwrap_or(dir);
        // SAFETY: chaîne terminée, nombre de 8 octets.
        let _ = unsafe { GetDiskFreeSpaceExW(&windows::core::HSTRING::from(up), Some(&mut free), None, None) };
        free
    }
    #[cfg(target_os = "macos")]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let up = dir.ancestors().find(|p| p.is_dir()).unwrap_or(dir);
        let Ok(c) = CString::new(up.as_os_str().as_bytes()) else { return 0 };
        let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
        // SAFETY: structure de sortie valide.
        if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
            return 0;
        }
        (st.f_bavail as u64).saturating_mul(st.f_frsize as u64)
    }
}

/// Dossier de l'application : moteurs, réglages, discussions.
pub fn base() -> PathBuf {
    match std::env::var_os("CSTUDIO_DOSSIER") {
        Some(d) => d.into(),
        None => win::app_data().join("cstudio"),
    }
}

/// Écrit à côté puis remplace : une coupure ne laisse jamais un fichier à moitié écrit.
pub fn write(to: &Path, b: &[u8]) -> std::io::Result<()> {
    if let Some(d) = to.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = to.with_extension("tmp");
    std::fs::write(&tmp, b)?;
    std::fs::rename(&tmp, to)
}

impl Studio {
    pub fn new(ctx: Context) -> Studio {
        let settings = std::fs::read(base().join("reglages.json")).map(|b| Settings::read(&b)).unwrap_or_default();
        let s = Studio(Arc::new(Inner {
            settings: Mutex::new(settings),
            jobs: Mutex::default(),
            models: Mutex::default(),
            assets: Mutex::default(),
            server: Mutex::new(None),
            port: AtomicU64::new(0),
            live: Mutex::new(Value::Null),
            seen: Mutex::new(Instant::now()),
            next: AtomicU64::new(1),
            ctx,
        }));
        let me = s.clone();
        // Rien ne tourne tant que l'onglet n'a pas été regardé récemment.
        let _ = std::thread::Builder::new().name("cstudio".into()).spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(400));
                let port = me.0.port.load(Relaxed) as u16;
                if port == 0 || lock(&me.0.seen).elapsed() > Duration::from_secs(2) {
                    continue;
                }
                let v = call(port, "GET", "/cstudio/etat", None, Duration::from_secs(3)).unwrap_or(Value::Null);
                let mut l = lock(&me.0.live);
                if *l != v {
                    *l = v;
                    drop(l);
                    me.0.ctx.request_repaint();
                }
            }
        });
        s
    }

    /// Appelé à chaque image dessinée de l'onglet.
    pub fn seen(&self) {
        *lock(&self.0.seen) = Instant::now();
    }
    pub fn settings(&self) -> Settings {
        lock(&self.0.settings).clone()
    }
    pub fn change(&self, f: impl FnOnce(&mut Settings)) {
        let mut s = lock(&self.0.settings);
        f(&mut s);
        *s = std::mem::take(&mut *s).bounded();
        if let Ok(b) = serde_json::to_vec_pretty(&*s) {
            let _ = write(&base().join("reglages.json"), &b);
        }
    }
    pub fn dirs(&self) -> Vec<PathBuf> {
        let s = lock(&self.0.settings);
        let mut v = vec![base().join("modeles")];
        v.extend(s.disks.iter().map(|d| d.path.clone()));
        if !s.models.as_os_str().is_empty() {
            v.retain(|d| *d != s.models);
            v.insert(0, s.models.clone());
        }
        // Le moteur cherche dans ces dossiers la copie d'un très gros modèle.
        if !s.second.as_os_str().is_empty() && !v.contains(&s.second) {
            v.push(s.second.clone());
        }
        v
    }

    // ------------------------------------------------------------ tâches

    pub fn jobs(&self) -> Vec<Job> {
        lock(&self.0.jobs).clone()
    }
    pub fn job(&self, key: &str) -> Option<Job> {
        lock(&self.0.jobs).iter().find(|j| j.key == key).cloned()
    }
    pub fn running(&self, key: &str) -> bool {
        self.job(key).is_some_and(|j| j.state == State::Run)
    }
    pub fn stop_job(&self, key: &str) {
        if let Some(j) = self.job(key) {
            j.stop.store(true, Relaxed);
        }
    }
    pub fn forget(&self, key: &str) {
        lock(&self.0.jobs).retain(|j| j.key != key || j.state == State::Run);
    }
    /// Lance une tâche de fond ; une seule à la fois par clé.
    pub fn start(&self, key: &str, title: &str, f: impl FnOnce(&Ticket) -> Result<String, String> + Send + 'static) {
        let stop = Arc::new(AtomicBool::new(false));
        let id = self.0.next.fetch_add(1, Relaxed);
        {
            let mut g = lock(&self.0.jobs);
            if g.iter().any(|j| j.key == key && j.state == State::Run) {
                return;
            }
            g.retain(|j| j.key != key);
            g.push(Job { id, by: author(), key: key.into(), title: title.into(), note: String::new(), done: 0, total: 0, rate: 0.0, state: State::Run, stop: stop.clone() });
        }
        let me = self.clone();
        let _ = std::thread::Builder::new().name("tache".into()).spawn(move || {
            let t = Ticket { studio: me.clone(), id, stop, since: Mutex::new((Instant::now(), 0)) };
            let r = f(&t);
            me.refresh();
            t.edit(|j| match r {
                Ok(m) => (j.note, j.state) = (m, State::Done),
                Err(e) => j.state = State::Failed(e),
            });
            me.0.ctx.request_repaint();
        });
    }

    /// Relit ce qui est installé.
    pub fn refresh(&self) {
        let m = cstudio::server::models(&self.dirs());
        *lock(&self.0.models) = m;
        let a = media::installed(&self.dirs());
        *lock(&self.0.assets) = a;
    }
    pub fn has(&self, id: &str) -> Option<PathBuf> {
        lock(&self.0.assets).get(id).cloned()
    }
    pub fn delete(&self, m: &Found) -> Result<(), String> {
        self.stop_server(); // un modèle ouvert ne se supprime pas
        self.drop_copy(m)?;
        let r = if m.prepared {
            // On ne retire que nos fichiers, la carte en dernier : elle dit où est la moitié d'un autre disque.
            let mut list = cstudio::prepare::files(&m.path);
            list.sort_by_key(|p| p.ends_with("carte.json"));
            for p in &list {
                std::fs::remove_file(p).map_err(|e| format!("{} : {e}", p.display()))?;
            }
            // Un dossier qui contient autre chose reste.
            list.iter().filter_map(|p| p.parent()).filter(|p| *p != m.path).for_each(|p| {
                let _ = std::fs::remove_dir(p);
            });
            std::fs::remove_dir(&m.path)
        } else {
            for p in parts(&m.path).iter().chain(&m.mmproj) {
                std::fs::remove_file(p).map_err(|e| format!("{} : {e}", p.display()))?;
            }
            Ok(())
        };
        self.refresh();
        r.map_err(|e| e.to_string())
    }

    /// Où ranger une création : le dossier choisi dans les réglages, sinon celui de Windows.
    pub fn out(&self, kind: media::Kind) -> PathBuf {
        use media::Kind::*;
        let s = self.settings();
        let own = match kind {
            Image => s.out_images,
            Video => s.out_videos,
            _ => s.out_sounds,
        };
        if own.as_os_str().is_empty() { media::out_dir(kind) } else { own }
    }

    /// La copie d'un très gros modèle sur un second disque.
    pub fn copy_of(&self, m: &Found) -> Option<PathBuf> {
        let name = m.path.file_name().filter(|_| m.prepared)?;
        self.dirs().into_iter().map(|d| d.join(name)).find(|d| *d != m.path && d.join("experts.bin").is_file() && !d.join("carte.json").is_file())
    }
    pub fn drop_copy(&self, m: &Found) -> Result<(), String> {
        let Some(d) = self.copy_of(m) else { return Ok(()) };
        std::fs::remove_file(d.join("experts.bin")).map_err(|e| format!("Copie impossible à retirer : {e}"))?;
        let _ = std::fs::remove_dir(d);
        Ok(())
    }
    /// Recopie un très gros modèle sur le second disque.
    pub fn copy_model(&self, m: &Found) {
        let (from, id) = (m.path.join("experts.bin"), m.id.clone());
        let to = self.settings().second.join(m.path.file_name().unwrap_or_default()).join("experts.bin");
        self.start(&format!("copie {id}"), &format!("Copie de {id}"), move |t| {
            let fail = |e: std::io::Error| format!("Copie impossible : {e}");
            let total = std::fs::metadata(&from).map_err(fail)?.len();
            let dir = to.parent().ok_or("Dossier invalide.")?;
            room(dir, total)?;
            std::fs::create_dir_all(dir).map_err(fail)?;
            t.note("Copie sur le second disque");
            let part = to.with_extension("partiel");
            let copy = || -> std::io::Result<bool> {
                let (mut a, mut b) = (std::fs::File::open(&from)?, std::fs::File::create(&part)?);
                let (mut buf, mut done) = (vec![0; 4 << 20], 0);
                loop {
                    let n = a.read(&mut buf)?;
                    if n == 0 {
                        b.sync_all()?;
                        return Ok(true);
                    }
                    b.write_all(&buf[..n])?;
                    done += n as u64;
                    if !t.progress(done, total) {
                        return Ok(false);
                    }
                }
            };
            match copy() {
                Ok(true) => std::fs::rename(&part, &to).map_err(fail).map(|()| "Copie prête".into()),
                r => {
                    let _ = std::fs::remove_file(&part);
                    let _ = std::fs::remove_dir(dir);
                    Err(r.map_or_else(fail, |_| win::STOPPED.into()))
                }
            }
        });
    }

    // ------------------------------------------------------------ serveur

    pub fn port(&self) -> Option<u16> {
        match self.0.port.load(Relaxed) {
            0 => None,
            p => Some(p as u16),
        }
    }

    fn config(&self) -> Value {
        let s = self.settings();
        json!({
            "dirs": self.dirs(), "llama": engines::exe("llama", "llama-server.exe"), "keep": s.keep, "tolerance": s.tolerance,
            "context": s.context, "models": s.at_once, "parent": std::process::id(), "threads": s.threads, "idle": s.idle_minutes, "port": s.port,
            "compute": s.compute, "vram": s.vram, "llama_first": s.others.iter().any(|k| k == "llama"),
        })
    }

    /// Démarre le serveur local, ou le redémarre si un réglage a changé. Bloquant : à appeler hors de l'interface.
    pub fn ensure(&self) -> Result<u16, String> {
        let set = self.config();
        let config = set.to_string();
        let mut g = lock(&self.0.server);
        if let Some(s) = g.as_mut()
            && s.config == config
            && matches!(s.child.try_wait(), Ok(None))
        {
            return Ok(s.port);
        }
        if let Some(mut s) = g.take() {
            let _ = s.child.kill();
            let _ = s.child.wait();
        }
        self.0.port.store(0, Relaxed);
        let file = base().join("serveur.json");
        std::fs::create_dir_all(base()).map_err(|e| e.to_string())?;
        std::fs::write(&file, &config).map_err(|e| e.to_string())?;
        let me = std::env::current_exe().map_err(|e| e.to_string())?;
        // Port fixe, pour que les outils de code gardent la même adresse. Le suivant s'il est pris.
        let ports = match set["port"].as_u64() {
            Some(p @ 1..) => p as u16..=p as u16,
            _ => 11500..=11509,
        };
        for port in ports {
            if TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(200)).is_ok() {
                if set["port"] != 0 && call(port, "GET", "/health", None, Duration::from_secs(1)).is_ok_and(|v| v["app"] == "cstudio") {
                    return Err(format!("Un outil de code ouvert dans un terminal se sert déjà du moteur sur le port {port}. Ferme-le, puis réessaie."));
                }
                if set["port"] != 0 {
                    return Err(format!("Le port {port} est déjà pris par un autre logiciel. Choisis-en un autre dans les réglages."));
                }
                continue;
            }
            let mut child = win::hidden(&me)
                .arg("--cstudio")
                .arg(&file)
                .arg(port.to_string())
                .env("CSTUDIO_CALCUL", set["compute"].as_str().unwrap_or("auto"))
                .env("CSTUDIO_MOTEUR", if set["llama_first"] == true { "llama.cpp" } else { "" })
                .env("CSTUDIO_CARTE", if set["vram"] == false { "0" } else { "1" })
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .map_err(|e| format!("Le moteur ne démarre pas : {e}"))?;
            let t = Instant::now();
            while t.elapsed() < Duration::from_secs(15) {
                if call(port, "GET", "/health", None, Duration::from_secs(1)).is_ok_and(|v| v["app"] == "cstudio") {
                    self.0.port.store(port as u64, Relaxed);
                    *g = Some(Server { child, port, config });
                    return Ok(port);
                }
                if !matches!(child.try_wait(), Ok(None)) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            let _ = child.kill();
        }
        Err("Le moteur local ne répond pas.".into())
    }

    pub fn stop_server(&self) {
        if let Some(mut s) = lock(&self.0.server).take() {
            let _ = s.child.kill();
            let _ = s.child.wait();
        }
        self.0.port.store(0, Relaxed);
        *lock(&self.0.live) = Value::Null;
    }
    /// Rend toute la mémoire du modèle de texte.
    pub fn free_memory(&self) {
        reader::release();
        if let Some(p) = self.port() {
            let _ = call(p, "POST", "/cstudio/liberer", Some(&json!({})), Duration::from_secs(20));
        }
    }
}

/// Les fichiers d'un modèle livré en plusieurs parties.
pub fn parts(p: &Path) -> Vec<PathBuf> {
    let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let Some((head, n)) = name.strip_suffix(".gguf").and_then(|s| s.rsplit_once("-of-")).and_then(|(h, n)| Some((h.strip_suffix("00001")?.to_owned(), n.parse::<u32>().ok()?))) else {
        return vec![p.to_owned()];
    };
    (1..=n).map(|i| p.with_file_name(format!("{head}{i:05}-of-{n:05}.gguf"))).filter(|p| p.is_file()).collect()
}

/// Le moteur vit tant qu'un programme s'en sert : configmam, ou un outil de code dans un terminal. Le dernier fermé, il rend tout.
fn follow(pid: u32) {
    static USERS: Mutex<Vec<u32>> = Mutex::new(vec![]);
    {
        let mut l = lock(&USERS);
        if l.contains(&pid) {
            return;
        }
        l.push(pid);
        cstudio::server::DESERTED.store(false, Relaxed);
    }
    std::thread::spawn(move || {
        win::wait_exit(pid);
        {
            let mut l = lock(&USERS);
            l.retain(|p| *p != pid);
            cstudio::server::DESERTED.store(l.is_empty(), Relaxed);
        }
        // Une réponse demandée par un autre programme va à son terme.
        while lock(&USERS).is_empty() {
            if cstudio::server::ACTIVE.load(Relaxed) == 0 {
                std::process::exit(0);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    });
}
/// Point d'entrée du processus serveur : `configmam --cstudio reglages.json port`.
pub fn serve(file: &str, port: &str) -> i32 {
    let Some(v) = std::fs::read(file).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) else { return 2 };
    if let Some(parent) = v["parent"].as_u64() {
        let _ = cstudio::server::JOIN.set(follow);
        follow(parent as u32);
    }
    let cfg = cstudio::server::Config {
        port: port.parse().unwrap_or(11500),
        dirs: v["dirs"].as_array().into_iter().flatten().filter_map(|d| d.as_str().map(PathBuf::from)).collect(),
        llama: v["llama"].as_str().map(PathBuf::from),
        threads: match v["threads"].as_u64() {
            Some(n @ 1..) => n as usize,
            _ => cstudio::os::physical_cores(),
        },
        keep_free: (v["keep"].as_f64().unwrap_or(1.0) * 1e9) as u64,
        tolerance: v["tolerance"].as_f64().unwrap_or(0.1) as f32,
        idle_minutes: v["idle"].as_u64().unwrap_or(10),
        context: v["context"].as_u64().unwrap_or(16384) as usize,
        models: v["models"].as_u64().unwrap_or(1) as usize,
    };
    let _ = cstudio::server::AFAR.set(Box::new(csnuage::gate::Gate::new(csnuage::Store::new(base()))));
    cstudio::server::run(cfg).map_or(3, |()| 0)
}

// ---------------------------------------------------------------- HTTP local

/// Corps d'une réponse locale, morcelé ou non.
struct Body {
    r: BufReader<TcpStream>,
    chunked: bool,
    left: usize,
}
impl Read for Body {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        if !self.chunked {
            return self.r.read(b);
        }
        if self.left == 0 {
            let mut l = String::new();
            self.r.read_line(&mut l)?;
            if l.trim().is_empty() {
                l.clear();
                self.r.read_line(&mut l)?;
            }
            self.left = usize::from_str_radix(l.trim().split(';').next().unwrap_or("0"), 16).unwrap_or(0);
            if self.left == 0 {
                return Ok(0);
            }
        }
        let n = b.len().min(self.left);
        let n = self.r.read(&mut b[..n])?;
        self.left -= n;
        Ok(n)
    }
}

/// Envoie une demande à un serveur de cette machine ; rend le code et le corps à lire.
pub fn send(port: u16, method: &str, path: &str, body: Option<&Value>, wait: Duration) -> Result<(u16, impl BufRead + use<>), String> {
    send_with(port, "", method, path, body, wait, None)
}
/// Question au modèle de texte. Elle peut attendre longtemps qu'un autre outil ait fini, mais « Arrêter » agit aussitôt :
/// fermer la connexion retire la demande de la file.
pub fn question(port: u16, body: &Value, stop: &AtomicBool) -> Result<(u16, impl BufRead + use<>), String> {
    send_with(port, "", "POST", "/v1/chat/completions", Some(body), PATIENCE, Some(stop))
}
/// Charge un modèle de texte, quand son tour vient.
pub fn load(port: u16, model: &str, stop: &AtomicBool) -> Result<(), String> {
    let (code, r) = send_with(port, "", "POST", "/cstudio/charger", Some(&json!({"model": model})), PATIENCE, Some(stop))?;
    answer(code, r).map(|_| ())
}
/// Un gros modèle qui déborde sur le SSD met parfois plus d'une heure à finir la réponse d'avant.
const PATIENCE: Duration = Duration::from_secs(6 * 3600);

/// `key` : le mot de passe d'un moteur lancé par nous, vide s'il n'en a pas.
fn send_with(port: u16, key: &str, method: &str, path: &str, body: Option<&Value>, wait: Duration, stop: Option<&AtomicBool>) -> Result<(u16, impl BufRead + use<>), String> {
    let fail = |e: std::io::Error| format!("Le moteur local ne répond pas : {e}");
    let mut c = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_secs(2)).map_err(fail)?;
    c.set_read_timeout(Some(wait)).map_err(fail)?;
    let b = body.map(|b| b.to_string()).unwrap_or_default();
    write!(c, "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nX-Api-Key: {key}\r\nConnection: close\r\n\r\n{b}", b.len()).map_err(fail)?;
    if let Some(stop) = stop {
        c.set_read_timeout(Some(Duration::from_millis(200))).map_err(fail)?;
        let t = Instant::now();
        while let Err(e) = c.peek(&mut [0]) {
            if stop.load(Relaxed) {
                return Err("Arrêté.".into());
            }
            if !matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) || t.elapsed() > wait {
                return Err(fail(e));
            }
        }
        c.set_read_timeout(Some(wait)).map_err(fail)?;
    }
    let mut r = BufReader::new(c);
    let mut l = String::new();
    r.read_line(&mut l).map_err(fail)?;
    let code = l.split(' ').nth(1).and_then(|c| c.parse().ok()).ok_or("Réponse illisible du moteur local.")?;
    let mut chunked = false;
    loop {
        l.clear();
        if r.read_line(&mut l).map_err(fail)? == 0 || l.trim().is_empty() {
            break;
        }
        let h = l.to_ascii_lowercase();
        chunked |= h.starts_with("transfer-encoding:") && h.contains("chunked");
    }
    Ok((code, BufReader::new(Body { r, chunked, left: 0 })))
}

pub fn call(port: u16, method: &str, path: &str, body: Option<&Value>, wait: Duration) -> Result<Value, String> {
    let (code, r) = send(port, method, path, body, wait)?;
    answer(code, r)
}
fn answer(code: u16, r: impl BufRead) -> Result<Value, String> {
    let mut b = Vec::new();
    // Sans « Content-Length », la fin de connexion marque la fin ; un délai dépassé ne doit pas cacher le début.
    let _ = r.take(8 << 20).read_to_end(&mut b);
    let v: Value = serde_json::from_slice(&b).unwrap_or(Value::Null);
    if code >= 400 {
        return Err(message(&v).unwrap_or_else(|| format!("Le moteur local a répondu par une erreur ({code}).")));
    }
    Ok(v)
}

pub fn message(v: &Value) -> Option<String> {
    let e = &v["error"];
    e["message"].as_str().or(e.as_str()).map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stopping_leaves_the_queue_at_once() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let server = std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            flag.store(true, Relaxed); // la personne arrête alors que rien n'est encore arrivé
            let _ = c.read_to_end(&mut Vec::new()); // se termine quand le client ferme
        });
        let t = Instant::now();
        assert!(load(port, "x", &stop).is_err());
        server.join().unwrap();
        assert!(t.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn reads_chunked_answers() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            // Fermer sans avoir lu toute la demande couperait la connexion avant la réponse.
            let (mut q, mut b) = (Vec::<u8>::new(), [0; 2048]);
            while !q.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = c.read(&mut b).unwrap();
                assert!(n > 0);
                q.extend(&b[..n]);
            }
            c.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n6\r\n{\"a\":[\r\n5\r\n1,2]}\r\n0\r\n\r\n").unwrap();
        });
        assert_eq!(call(port, "GET", "/", None, Duration::from_secs(2)).unwrap()["a"][1], 2);
    }

    #[test]
    fn bounds_settings() {
        let read = |s: &str| Settings::read(s.as_bytes());
        // Un fichier d'avant ces réglages prend les valeurs conseillées et garde les siennes.
        let s = read(r#"{"keep":2.0,"model":"qwen3-4b"}"#);
        assert!(s.keep == 2.0 && s.model == "qwen3-4b" && s.compute == "auto" && s.vram && s.history && s.idle_minutes == 10 && s.max_tokens == 4096);
        let s = read(r#"{"compute":"turbo","threads":100000,"idle_minutes":99999,"port":80,"temperature":-3,"top_p":9,"top_k":100000,"repeat":0,"max_tokens":0,"seed":99999999999,"context":1,"keep":-1,"precision":7}"#);
        assert!(s.compute == "auto" && s.threads < 1000 && s.idle_minutes == 240 && s.port == 0 && s.temperature == 0.0 && s.top_p == 1.0 && s.top_k == 200);
        assert!(s.repeat == 1.0 && s.max_tokens == 64 && s.seed == u32::MAX as u64 && s.context == 2048 && s.keep == 0.5 && s.tolerance == 0.2);
        // Les anciennes valeurs : Équilibré valait 0,2, Fidèle 0.
        assert!(read(r#"{"tolerance":0.2}"#).tolerance == 0.1 && read(r#"{"tolerance":0.0}"#).tolerance == 0.0 && read(r#"{"precision":0.2}"#).tolerance == 0.2);
        assert!(margin(4 << 30) == 0.5 && margin(8 << 30) == 1.0 && margin(17_000_000_000) == 2.0);
        assert_eq!(read(&format!(r#"{{"system":"{}"}}"#, "é".repeat(5000))).system.chars().count(), 4000);
        let s = read(r#"{"threads":-2,"keep":4.0,"model":"x"}"#);
        assert!(s.threads == 0 && s.keep == 4.0 && s.model == "x");
        let d = serde_json::to_string(&Settings::default()).unwrap();
        assert_eq!(serde_json::to_string(&read(&d)).unwrap(), d);
    }

    #[test]
    fn refuses_a_download_that_cannot_fit() {
        let d = std::env::temp_dir();
        assert!(room(&d, 0).is_ok() && room(&d, 1 << 60).unwrap_err().contains("place"));
    }
}
