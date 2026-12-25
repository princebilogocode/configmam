//! Installation et lancement des logiciels d'IA avec winget, l'installateur de Microsoft.
//! winget télécharge depuis l'éditeur et vérifie l'empreinte du fichier.

use std::collections::HashMap;
use std::io::Read;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::ai::{self, TOOLS};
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

fn winget() -> Option<PathBuf> {
    let p = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(r"Microsoft\WindowsApps\winget.exe");
    p.symlink_metadata().is_ok().then_some(p)
}

/// winget écrit l'adresse du fichier au début du téléchargement. La ligne suivante (empreinte vérifiée, quelle
/// que soit la langue) annonce que l'installateur démarre.
#[derive(Default)]
struct Phase {
    downloading: bool,
    installing: bool,
}
impl Phase {
    fn line(&mut self, t: &str) {
        if t.contains("https://") || t.contains("http://") {
            self.downloading = true;
        } else if self.downloading && t.chars().filter(|c| c.is_alphabetic()).count() > 8 {
            self.installing = true;
        }
    }
}

/// Ce que winget a déjà reçu, dans son dossier temporaire.
fn received(id: &str) -> u64 {
    let id = id.to_lowercase();
    std::fs::read_dir(std::env::temp_dir().join("WinGet"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().to_lowercase().starts_with(&id))
        .map(|e| crate::installed::dir_size(&e.path()))
        .sum()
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

    /// Installe puis ouvre le logiciel. `notify` redessine la fenêtre, `done` relit la liste des logiciels.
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
            let r = me.run(tool, &cancel, &notify);
            me.set(tool, match r {
                Ok(()) => Step::Done(match launch(tool) {
                    Ok(()) => "Installé et ouvert".into(),
                    Err(m) => m,
                }),
                Err(e) => Step::Failed(e),
            });
            done();
            notify();
        });
    }

    fn run(&self, tool: usize, cancel: &AtomicBool, notify: &impl Fn()) -> Result<(), String> {
        let exe = winget().ok_or("Le programme d'installation de Windows (winget) est absent. Utilise le site officiel.")?;
        let mut c = win::hidden(exe)
            .args(["install", "--id", TOOLS[tool].winget, "--exact", "--source", "winget", "--silent"])
            .args(["--accept-package-agreements", "--accept-source-agreements", "--disable-interactivity"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        let mut out = c.stdout.take().ok_or("winget ne répond pas")?;
        let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            let mut b = [0u8; 4096];
            while let Ok(n @ 1..) = out.read(&mut b) {
                if tx.send(b[..n].to_vec()).is_err() {
                    return;
                }
            }
        });
        let mut line = Vec::new();
        let mut last = String::new();
        let mut phase = Phase::default();
        let mut tick = Instant::now();
        let code = loop {
            match rx.recv_timeout(std::time::Duration::from_millis(250)) {
                Ok(b) => {
                    for x in b {
                        if x != b'\r' && x != b'\n' {
                            line.push(x);
                            continue;
                        }
                        let t = String::from_utf8_lossy(&line).trim().to_owned();
                        line.clear();
                        phase.line(&t);
                        if phase.installing {
                            self.set(tool, Step::Installing);
                            notify();
                        }
                        if t.chars().filter(|c| c.is_alphabetic()).count() > 8 {
                            last = t;
                        }
                    }
                }
                Err(_) => {
                    if let Ok(Some(s)) = c.try_wait() {
                        break s.code().unwrap_or(-1);
                    }
                }
            }
            if !phase.installing && tick.elapsed().as_millis() > 700 {
                tick = Instant::now();
                self.set(tool, Step::Download(received(TOOLS[tool].winget)));
                notify();
            }
            // Une fois l'installateur lancé, l'interrompre laisserait le logiciel à moitié posé.
            if cancel.load(Ordering::Relaxed) && !phase.installing {
                let _ = c.kill();
                let _ = c.wait();
                return Err("Téléchargement annulé.".into());
            }
        };
        match code as u32 {
            // 0x8A15002B : déjà installé et à jour ; 0x8A15010D : déjà présent
            0 | 0x8A15_002B | 0x8A15_010D => Ok(()),
            0x8A15_0011 => Err("L'empreinte du fichier ne correspond pas : installation refusée par sécurité.".into()),
            0x8A15_0008 => Err("Le téléchargement a échoué. Vérifie ta connexion et la place libre.".into()),
            x => Err(format!("Installation interrompue (code {x:X}). {last}")),
        }
    }
}

/// Raccourci du menu Démarrer portant le nom du logiciel : c'est ce que l'éditeur prévoit pour l'ouvrir.
fn shortcut(name: &str) -> Option<PathBuf> {
    let roots = ["APPDATA", "ProgramData"].map(|v| {
        PathBuf::from(std::env::var_os(v).unwrap_or_default()).join(r"Microsoft\Windows\Start Menu\Programs")
    });
    let mut stack: Vec<(PathBuf, u8)> = roots.into_iter().map(|r| (r, 0)).collect();
    while let Some((d, depth)) = stack.pop() {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                if depth < 2 {
                    stack.push((p, depth + 1));
                }
            } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk"))
                && p.file_stem().is_some_and(|s| ai::same_product(&s.to_string_lossy(), name))
            {
                return Some(p);
            }
        }
    }
    None
}

pub fn launch(tool: usize) -> Result<(), String> {
    let t = &TOOLS[tool];
    if t.console {
        return Ok(());
    }
    // Certains installateurs ouvrent déjà le logiciel.
    if sys::processes().iter().any(|p| t.is_running(&p.name.to_lowercase())) {
        return Ok(());
    }
    let p = shortcut(t.name).ok_or("Installé. Ouvre-le depuis le menu Démarrer.")?;
    win::open(&p.to_string_lossy(), "", false).map(|_| ())
}

/// Ouvre une console avec « ollama run … ». L'identifiant est filtré : aucun caractère spécial ne passe.
pub fn run_model(id: &str) -> Result<(), String> {
    if !crate::hf::id_ok(id) {
        return Err("Nom de modèle invalide.".into());
    }
    let home = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join(r"Programs\Ollama\ollama.exe");
    let exe = if home.is_file() { home.to_string_lossy().into_owned() } else { "ollama".into() };
    // Pas `Command` : la fenêtre hériterait de notre sortie et resterait noire si configmam vient d'un terminal.
    crate::win::open("cmd.exe", &format!("/k \"title {id} & \"{exe}\" run {id}\""), false).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sortie réelle de winget 1.30, relevée sans console.
    #[test]
    fn follows_winget_phases() {
        let mut p = Phase::default();
        for l in ["Found RipGrep MSVC [BurntSushi.ripgrep.MSVC] Version 16.0.0", "", "This application is licensed to you by its owner.", "Downloading https://github.com/x.zip", ""] {
            p.line(l);
        }
        assert!(p.downloading && !p.installing);
        p.line("Le code de hachage de l'installation a été vérifié avec succès");
        assert!(p.installing);
    }

    #[test]
    fn refuses_injected_commands() {
        assert!(run_model("x & calc").is_err() && run_model("x\" | y").is_err());
    }

    #[test]
    fn every_tool_has_a_package() {
        assert!(TOOLS.iter().all(|t| t.winget.contains('.')) && winget().is_some());
    }
}
