//! Ce qui occupe la mémoire sur macOS, et ce qui s'ouvre à l'ouverture de session (agents launchd).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use plist::Value;

use crate::sys::{self, App};
use crate::{procs, win};

// ---------------------------------------------------------------- répartition

#[derive(Clone, Default, Debug)]
pub struct Share {
    pub total: u64,
    pub used: u64,
    /// Machines virtuelles Hyper-V : sans objet sur macOS.
    pub vms: Vec<(String, u64)>,
    /// Mémoire de WSL : sans objet sur macOS.
    pub wsl: Option<u64>,
    pub apps: u64,
    pub compressed: u64,
    pub kernel: u64,
}

impl Share {
    pub fn virtual_(&self) -> u64 {
        self.vms.iter().map(|v| v.1).sum::<u64>() + self.wsl.unwrap_or(0)
    }
    /// Ce que macOS ne rattache à aucun logiciel : bibliothèques partagées, pilotes, cartes graphiques.
    pub fn rest(&self) -> u64 {
        self.used.saturating_sub(self.virtual_() + self.apps + self.compressed + self.kernel)
    }
}

pub struct Probe;
impl Probe {
    pub fn new() -> Self {
        Probe
    }
    pub fn read(&mut self) -> Share {
        let m = sys::memory();
        let used = m.total.saturating_sub(m.available);
        // « Câblée » est la mémoire que le noyau ne peut pas rendre (dont le cœur et les pilotes).
        let kernel = m.wired.min(used);
        let compressed = m.compressed.min(used.saturating_sub(kernel));
        Share {
            total: m.total,
            used,
            vms: Vec::new(),
            wsl: None,
            apps: used.saturating_sub(kernel + compressed),
            compressed,
            kernel,
        }
    }
}

pub fn used() -> u64 {
    let m = sys::memory();
    m.total.saturating_sub(m.available)
}

// ---------------------------------------------------------------- machines virtuelles et WSL

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize, Debug, PartialEq)]
pub enum VmAct {
    Stop(bool),
    Start,
    Auto,
}

/// Tâche confiée à l'instance administrateur.
#[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq)]
enum Order {
    Startup { path: String, on: bool },
}

fn decode(hex: &str) -> Option<Order> {
    let b: Option<Vec<u8>> = (0..hex.len() / 2).map(|i| u8::from_str_radix(hex.get(2 * i..2 * i + 2)?, 16).ok()).collect();
    serde_json::from_slice(&b?).ok()
}

/// Exécuté par l'instance administrateur.
pub fn run_elevated(hex: &str) -> i32 {
    match decode(hex) {
        Some(Order::Startup { path, on }) if startup_path_ok(Path::new(&path)) => set_file_state(Path::new(&path), on).is_ok().into(),
        _ => 1,
    }
}

/// Les machines virtuelles (Hyper-V) n'existent pas sur macOS.
pub fn vm(_name: &str, _act: VmAct) -> Result<(), String> {
    Err("macOS ne gère pas les machines virtuelles Windows.".into())
}

/// WSL n'existe que sur Windows.
pub fn stop_wsl() -> Result<(), String> {
    Err("WSL n'existe que sur Windows.".into())
}

#[derive(Clone, Debug, PartialEq)]
pub struct Off {
    pub name: String,
    pub never: bool,
}

pub fn turned_off() -> Vec<Off> {
    Vec::new()
}

// ---------------------------------------------------------------- ouverture de session

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub on: bool,
    /// Vrai pour les agents système : macOS demande une autorisation.
    pub admin: bool,
    /// Entrée protégée, imposée par le système.
    pub locked: bool,
    pub exe: Option<Arc<PathBuf>>,
    src: Src,
}

#[derive(Clone, Debug, PartialEq)]
enum Src {
    Launch { path: PathBuf, system: bool },
}

impl Entry {
    pub fn key(&self) -> String {
        format!("{:?}", self.src)
    }
    /// Mémoire occupée en ce moment par ce logiciel et les programmes de son dossier.
    pub fn ram(&self, apps: &[App]) -> u64 {
        let dir = self.exe.as_deref().and_then(|e| procs::own_dir(e));
        apps.iter()
            .filter(|a| {
                let Some(p) = a.path.as_deref() else { return false };
                match (&dir, &self.exe) {
                    (Some(d), _) => procs::within(p, d),
                    (None, Some(e)) => p.as_os_str() == e.as_os_str(),
                    _ => false,
                }
            })
            .map(|a| a.ram)
            .sum()
    }
}

/// Les programmes qui ne sont que des interpréteurs : leur nom n'apprend rien.
fn is_host(exe: &Path) -> bool {
    let n = exe.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    ["sh", "bash", "zsh", "fish", "python", "python3", "node", "ruby", "perl", "osascript", "open", "launchctl"].contains(&n.as_str())
}

fn user_home() -> PathBuf {
    win::home()
}

/// Dossiers launchd où nos interrupteurs ont le droit d'écrire.
fn startup_roots() -> Vec<PathBuf> {
    vec![
        user_home().join("Library/LaunchAgents"),
        PathBuf::from("/Library/LaunchAgents"),
        PathBuf::from("/Library/LaunchDaemons"),
    ]
}

fn startup_path_ok(p: &Path) -> bool {
    p.is_absolute()
        && p.extension().is_some_and(|e| e == "plist")
        && !p.components().any(|c| matches!(c, std::path::Component::ParentDir | std::path::Component::CurDir))
        && startup_roots().iter().any(|r| p.parent().is_some_and(|d| d == r))
}

fn string(d: &plist::Dictionary, k: &str) -> String {
    d.get(k).and_then(|v| v.as_string()).unwrap_or_default().trim().to_owned()
}

fn program(d: &plist::Dictionary) -> Option<PathBuf> {
    if let Some(p) = d.get("Program").and_then(|v| v.as_string()) {
        return (!p.trim().is_empty()).then(|| PathBuf::from(p.trim()));
    }
    d.get("ProgramArguments").and_then(|v| v.as_array()).and_then(|a| a.first()).and_then(|v| v.as_string()).map(|s| PathBuf::from(s.trim()))
}

fn from_plist(path: &Path, system: bool, out: &mut Vec<Entry>) {
    let Ok(v) = Value::from_file(path) else { return };
    let Some(d) = v.as_dictionary() else { return };
    let label = string(d, "Label");
    let exe = program(d).filter(|e| e.is_file() && !is_host(e));
    let disabled = d.get("Disabled").and_then(|v| v.as_boolean()).unwrap_or(false);
    let run = d.get("RunAtLoad").and_then(|v| v.as_boolean()).unwrap_or(false);
    let keep = d.get("KeepAlive").is_some_and(|v| match v {
        Value::Boolean(b) => *b,
        _ => true,
    });
    let name = if label.is_empty() { path.file_stem().unwrap_or_default().to_string_lossy().into_owned() } else { label };
    let name = exe.as_deref().and_then(sys::description).unwrap_or(name);
    out.push(Entry {
        name,
        on: !disabled && (run || keep),
        admin: system,
        locked: false,
        exe: exe.map(Arc::new),
        src: Src::Launch { path: path.to_owned(), system },
    });
}

fn entries_in(dir: &Path, system: bool, out: &mut Vec<Entry>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.extension().is_some_and(|x| x == "plist") && startup_path_ok(&p) {
            from_plist(&p, system, out);
        }
    }
}

/// Tout ce qui s'ouvre à l'ouverture de session, activé d'abord.
pub fn startup() -> Vec<Entry> {
    let mut v = Vec::new();
    entries_in(&user_home().join("Library/LaunchAgents"), false, &mut v);
    entries_in(Path::new("/Library/LaunchAgents"), true, &mut v);
    entries_in(Path::new("/Library/LaunchDaemons"), true, &mut v);
    #[cfg(debug_assertions)]
    v.retain(|e| crate::essai::visible(&e.name));
    v.sort_by(|a, b| b.on.cmp(&a.on).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    v
}

fn set_file_state(path: &Path, on: bool) -> Result<(), String> {
    let mut v = Value::from_file(path).map_err(|e| e.to_string())?;
    let d = v.as_dictionary_mut().ok_or("agent illisible")?;
    d.insert("Disabled".into(), Value::Boolean(!on));
    if on {
        d.insert("RunAtLoad".into(), Value::Boolean(true));
    }
    v.to_file_xml(path).map_err(|e| format!("écriture impossible : {e}"))?;
    let again = Value::from_file(path).map_err(|e| e.to_string())?;
    let now_on = again
        .as_dictionary()
        .map(|d| {
            let disabled = d.get("Disabled").and_then(|v| v.as_boolean()).unwrap_or(false);
            !disabled && d.get("RunAtLoad").and_then(|v| v.as_boolean()).unwrap_or(false)
        })
        .unwrap_or(false);
    if now_on == on { Ok(()) } else { Err("Le système n'a pas gardé ce réglage.".into()) }
}

fn elevated(order: &Order) -> Result<u32, String> {
    let j = serde_json::to_vec(order).map_err(|e| e.to_string())?;
    win::elevated(&format!("--memoire {}", j.iter().map(|b| format!("{b:02x}")).collect::<String>()))
}

/// Active ou désactive, puis relit le réglage.
pub fn set_startup(e: &Entry, on: bool) -> Result<(), String> {
    if e.locked {
        return Err("Ce réglage est protégé.".into());
    }
    let Src::Launch { path, system } = &e.src;
    if !startup_path_ok(path) {
        return Err("Chemin inattendu.".into());
    }
    let r = if *system {
        elevated(&Order::Startup { path: path.to_string_lossy().into_owned(), on }).map(|_| ())
    } else {
        set_file_state(path, on)
    };
    r.map_err(|m| format!("Rien n'a changé. {m}"))?;
    // Relire ce que le système a réellement enregistré.
    let now = Value::from_file(path)
        .ok()
        .and_then(|v| v.into_dictionary())
        .map(|d| {
            let disabled = d.get("Disabled").and_then(|v| v.as_boolean()).unwrap_or(false);
            let run = d.get("RunAtLoad").and_then(|v| v.as_boolean()).unwrap_or(false);
            !disabled && run
        })
        .unwrap_or(false);
    if now == on { Ok(()) } else { Err("macOS n'a pas gardé ce réglage.".into()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_never_exceed_the_total() {
        let mut p = Probe::new();
        let s = p.read();
        println!("{s:?}\nreste {} Mo", s.rest() >> 20);
        assert!(s.apps > 0 && s.kernel > 50 << 20 && s.used < s.total);
        assert!(s.virtual_() + s.apps + s.compressed + s.kernel <= s.used + (512 << 20));
    }

    #[test]
    fn reads_startup_agents() {
        for e in startup() {
            assert!(e.key().contains("Launch"));
            println!("{} {} admin={} {:?}", if e.on { "oui" } else { "non" }, e.name, e.admin, e.exe);
        }
        assert!(startup_path_ok(Path::new("/nonexistent/LaunchAgents/x.plist")) == false);
    }

    /// Active et désactive un faux agent, seulement dans un dossier d'essai.
    #[test]
    fn toggles_fake_agent() {
        let Some(h) = std::env::var_os("CONFIGMAM_TEST_HOME") else { return };
        let root = PathBuf::from(h);
        let dir = root.join("Library/LaunchAgents");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("com.example.essai.plist");
        std::fs::write(&p, b"<?xml version=\"1.0\"?><plist version=\"1.0\"><dict><key>Label</key><string>com.example.essai</string><key>RunAtLoad</key><true/></dict></plist>").unwrap();
        let find = || startup().into_iter().find(|e| e.name == "com.example.essai").expect("agent absent");
        let e = find();
        assert!(e.on && !e.admin);
        assert_eq!(set_startup(&e, false), Ok(()));
        assert!(!find().on);
        assert_eq!(set_startup(&e, true), Ok(()));
        assert!(find().on);
        let _ = std::fs::remove_file(&p);
    }
}
