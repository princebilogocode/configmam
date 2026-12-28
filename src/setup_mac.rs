//! Installation et lancement des logiciels d'IA sur macOS avec Homebrew, ou depuis le site officiel.

use std::collections::HashMap;
use std::io::Read;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::ai::TOOLS;
use crate::{sys, win};

#[derive(Clone)]
pub enum Step {
    /// Octets déjà reçus, 0 tant que rien n'est visible.
    Download(u64),
    Installing,
    Done(String),
    Failed(String),
}

#[derive(Clone)]
pub struct Job {
    pub step: Step,
    pub since: Instant,
    cancel: Arc<AtomicBool>,
}

#[derive(Clone, Default)]
pub struct Setup(Arc<Mutex<HashMap<usize, Job>>>);

fn brew() -> Option<PathBuf> {
    for p in ["/opt/homebrew/bin/brew", "/usr/local/bin/brew"] {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join("brew")).find(|p| p.is_file())
}

/// « cask:ollama-app » ou « formula:llama.cpp ».
fn brew_spec(tool: usize) -> Option<(&'static str, &'static str)> {
    TOOLS.get(tool)?.winget.split_once(':')
}

impl Setup {
    pub fn get(&self, tool: usize) -> Option<Job> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).get(&tool).cloned()
    }
    pub fn clear(&self, tool: usize) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).remove(&tool);
    }
    fn set(&self, tool: usize, step: Step) {
        if let Some(j) = self.0.lock().unwrap_or_else(|e| e.into_inner()).get_mut(&tool) {
            j.step = step;
        }
    }
    pub fn cancel(&self, tool: usize) {
        if let Some(j) = self.get(tool) {
            j.cancel.store(true, Ordering::Relaxed);
        }
    }
    pub fn busy(&self) -> bool {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).values().any(|j| matches!(j.step, Step::Download(_) | Step::Installing))
    }

    /// Installe puis ouvre le logiciel, ou ouvre sa page officielle s'il n'y a pas de paquet Homebrew.
    pub fn start(&self, tool: usize, notify: impl Fn() + Send + 'static, done: impl FnOnce() + Send + 'static) {
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
            if g.get(&tool).is_some_and(|j| matches!(j.step, Step::Download(_) | Step::Installing)) {
                return;
            }
            g.insert(tool, Job { step: Step::Download(0), since: Instant::now(), cancel: cancel.clone() });
        }
        let me = self.clone();
        let _ = std::thread::Builder::new().name("installation".into()).spawn(move || {
            let step = match me.run(tool, &cancel, &notify) {
                Ok(Some(note)) => Step::Done(note),
                Ok(None) => Step::Done(match launch(tool) {
                    Ok(()) => "Installé et ouvert".into(),
                    Err(m) => m,
                }),
                Err(e) => Step::Failed(e),
            };
            me.set(tool, step);
            done();
            notify();
        });
    }

    /// Ok(None) : installer a réussi, il faut ouvrir le logiciel. Ok(Some) : message final sans lancement.
    fn run(&self, tool: usize, cancel: &AtomicBool, notify: &impl Fn()) -> Result<Option<String>, String> {
        let t = &TOOLS[tool];
        let Some((kind, name)) = brew_spec(tool) else {
            // Pas de paquet : on ouvre la page de l'éditeur, qui reste la voie officielle.
            win::open(t.url, "", false)?;
            return Ok(Some("Page du site ouverte. Installe le logiciel, puis reviens ici.".into()));
        };
        let Some(brew) = brew() else {
            win::open(t.url, "", false)?;
            return Ok(Some("Homebrew est absent : la page du site est ouverte. Installe-le depuis brew.sh, ou le logiciel depuis son site.".into()));
        };
        let mut c = win::hidden(&brew);
        c.args(["install", &format!("--{kind}"), name, "--quiet"]);
        c.env("HOMEBREW_NO_AUTO_UPDATE", "1").env("HOMEBREW_NO_ENV_HINTS", "1").env("HOMEBREW_COLOR", "0");
        // Les applications lancées depuis le Finder n'ont pas toujours Homebrew dans leur PATH.
        let mut path = std::ffi::OsString::from("/opt/homebrew/bin:/usr/local/bin:");
        path.push(std::env::var_os("PATH").unwrap_or_default());
        c.env("PATH", path);
        c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
        let mut child = c.spawn().map_err(|e| format!("Homebrew ne démarre pas : {e}"))?;
        let mut err = child.stderr.take().ok_or("Homebrew ne répond pas")?;
        let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            let mut b = [0u8; 4096];
            while let Ok(n @ 1..) = err.read(&mut b) {
                if tx.send(b[..n].to_vec()).is_err() {
                    return;
                }
            }
        });
        let mut line = Vec::new();
        let mut last = String::new();
        let mut installing = false;
        let mut tick = Instant::now();
        let code = loop {
            match rx.recv_timeout(std::time::Duration::from_millis(250)) {
                Ok(b) => {
                    for x in b {
                        if x != b'\r' && x != b'\n' {
                            line.push(x);
                            continue;
                        }
                        let s = String::from_utf8_lossy(&line).trim().to_owned();
                        line.clear();
                        let low = s.to_lowercase();
                        if low.contains("installing") || low.contains("pouring") {
                            installing = true;
                            self.set(tool, Step::Installing);
                            notify();
                        }
                        if s.chars().filter(|c| c.is_alphabetic()).count() > 5 {
                            last = s;
                        }
                    }
                }
                Err(_) => {
                    if let Ok(Some(s)) = child.try_wait() {
                        break s.code().unwrap_or(-1);
                    }
                }
            }
            if !installing && tick.elapsed().as_millis() > 700 {
                tick = Instant::now();
                self.set(tool, Step::Download(0));
                notify();
            }
            if cancel.load(Ordering::Relaxed) && !installing {
                let _ = child.kill();
                let _ = child.wait();
                return Err("Installation annulée.".into());
            }
        };
        if code == 0 {
            Ok(None)
        } else {
            Err(format!("Homebrew n'a pas pu installer {}. {}", t.name, last))
        }
    }
}

/// Ouvre le logiciel installé. Les outils en ligne de commande n'ont pas de fenêtre à ouvrir.
pub fn launch(tool: usize) -> Result<(), String> {
    let t = &TOOLS[tool];
    if t.console {
        return Ok(());
    }
    if sys::processes().iter().any(|p| t.is_running(&p.name.to_lowercase())) {
        return Ok(());
    }
    for p in t.paths {
        let p = PathBuf::from(p);
        if p.exists() {
            return win::open(&p.to_string_lossy(), "", false).map(|_| ());
        }
    }
    Err(format!("Installé. Ouvre-le depuis le dossier Applications, ou depuis son site : {}", t.url))
}

/// Ouvre un terminal avec « ollama run … ». L'identifiant est filtré : aucun caractère spécial ne passe.
pub fn run_model(id: &str) -> Result<(), String> {
    if !crate::hf::id_ok(id) {
        return Err("Nom de modèle invalide.".into());
    }
    let script = format!("tell application \"Terminal\"\nactivate\ndo script \"ollama run {id}\"\nend tell");
    let s = std::process::Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(script)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| e.to_string())?;
    if s.success() { Ok(()) } else { Err("Le Terminal n'a pas pu s'ouvrir.".into()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_injected_commands() {
        assert!(run_model("x & calc").is_err() && run_model("x\" | y").is_err());
    }

    #[test]
    fn every_tool_has_a_page() {
        assert!(TOOLS.iter().all(|t| t.url.starts_with("https://")));
    }
}
