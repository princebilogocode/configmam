//! CStudio côté application : réglages, tâches, moteurs, modèles installés et serveur local.

pub mod chat;
pub mod connect;
pub mod docs;
pub mod engines;
pub mod flux;
pub mod install;
pub mod media;
pub mod video;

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
    pub tolerance: f32,
    /// Go de RAM laissés aux autres logiciels.
    pub keep: f32,
    pub context: usize,
    pub model: String,
    pub image: String,
    pub voice: String,
    /// Laisser le modèle réfléchir avant de répondre.
    pub think: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Settings { models: PathBuf::new(), disks: vec![], tolerance: 0.2, keep: 1.0, context: 16384, model: String::new(), image: String::new(), voice: String::new(), think: false }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum State {
    Run,
    Done,
    Failed(String),
}

#[derive(Clone)]
pub struct Job {
    id: u64,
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
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let mut free = 0;
    let up = dir.ancestors().find(|p| p.is_dir()).unwrap_or(dir);
    // SAFETY: chaîne terminée, nombre de 8 octets.
    let _ = unsafe { GetDiskFreeSpaceExW(&windows::core::HSTRING::from(up), Some(&mut free), None, None) };
    free
}

/// Dossier de l'application : moteurs, réglages, discussions.
pub fn base() -> PathBuf {
    match std::env::var_os("CSTUDIO_DOSSIER") {
        Some(d) => d.into(),
        None => PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join(r"configmam\cstudio"),
    }
}

impl Studio {
    pub fn new(ctx: Context) -> Studio {
        let settings = std::fs::read(base().join("reglages.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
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
        let _ = std::fs::create_dir_all(base());
        if let Ok(b) = serde_json::to_vec_pretty(&*s) {
            let _ = std::fs::write(base().join("reglages.json"), b);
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
            g.push(Job { id, key: key.into(), title: title.into(), note: String::new(), done: 0, total: 0, rate: 0.0, state: State::Run, stop: stop.clone() });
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
        let r = if m.prepared {
            // On ne retire que nos trois fichiers et leur carnet.
            for f in ["experts.bin", "base.gguf", "carte.json", "experts.chaleur"] {
                let p = m.path.join(f);
                if p.exists() {
                    std::fs::remove_file(&p).map_err(|e| format!("{} : {e}", p.display()))?;
                }
            }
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
            "context": s.context, "parent": std::process::id(),
        })
    }

    /// Démarre le serveur local, ou le redémarre si un réglage a changé. Bloquant : à appeler hors de l'interface.
    pub fn ensure(&self) -> Result<u16, String> {
        let config = self.config().to_string();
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
        for port in 11500..11510u16 {
            if TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(200)).is_ok() {
                continue;
            }
            let mut child = win::hidden(&me)
                .arg("--cstudio")
                .arg(&file)
                .arg(port.to_string())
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

/// Point d'entrée du processus serveur : `configmam --cstudio reglages.json port`.
pub fn serve(file: &str, port: &str) -> i32 {
    let Some(v) = std::fs::read(file).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) else { return 2 };
    if let Some(parent) = v["parent"].as_u64() {
        std::thread::spawn(move || {
            win::wait_exit(parent as u32);
            std::process::exit(0); // configmam fermé : le moteur rend tout
        });
    }
    let cfg = cstudio::server::Config {
        port: port.parse().unwrap_or(11500),
        dirs: v["dirs"].as_array().into_iter().flatten().filter_map(|d| d.as_str().map(PathBuf::from)).collect(),
        llama: v["llama"].as_str().map(PathBuf::from),
        threads: cstudio::os::physical_cores(),
        keep_free: (v["keep"].as_f64().unwrap_or(1.0) * 1e9) as u64,
        tolerance: v["tolerance"].as_f64().unwrap_or(0.2) as f32,
        idle_minutes: 10,
        context: v["context"].as_u64().unwrap_or(16384) as usize,
    };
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
    let fail = |e: std::io::Error| format!("Le moteur local ne répond pas : {e}");
    let mut c = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_secs(2)).map_err(fail)?;
    c.set_read_timeout(Some(wait)).map_err(fail)?;
    let b = body.map(|b| b.to_string()).unwrap_or_default();
    write!(c, "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len()).map_err(fail)?;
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
    fn refuses_a_download_that_cannot_fit() {
        let d = std::env::temp_dir();
        assert!(room(&d, 0).is_ok() && room(&d, 1 << 60).unwrap_err().contains("place"));
    }
}
