//! Arrêt complet d'un logiciel sur macOS : ses processus, ceux de son application et ceux qu'il a lancés.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::sys::{self, Proc};

#[derive(Clone, PartialEq, Debug)]
pub struct Target {
    pub pid: u32,
    pub created: i64,
    pub name: String,
}

/// Les arrêter ferait tomber la session ou le système.
const VITAL: &[&str] = &[
    "launchd", "kernel_task", "windowserver", "loginwindow", "dock", "finder", "systemuiserver", "controlcenter",
    "notificationcenter", "spotlight", "configd", "opendirectoryd", "securityd", "diskarbitrationd", "mds",
    "mds_stores", "coreaudiod", "bluetoothd", "airportd", "powerd", "softwareupdated", "runningboardd", "watchdogd",
    "logd", "syslogd", "amfid", "trustd", "tccd", "launchservicesd", "pboard", "sshd", "loginwindow",
];

pub fn is_vital(key: &str) -> bool {
    VITAL.contains(&key)
}

/// Dossiers où des logiciels sans rapport se côtoient.
const SHARED: &[&str] = &[
    "bin", "sbin", "lib", "libexec", "downloads", "desktop", "documents", "applications", "utilities", "frameworks",
    "library", "temp", "tmp", "private", "var", "opt", "usr", "system", "tools", "resources", "macos",
];

/// Paquet .app qui contient cet exécutable, s'il existe.
fn bundle_root(exe: &Path) -> Option<PathBuf> {
    let s = exe.to_string_lossy();
    let i = s.find(".app/Contents/")?;
    Some(PathBuf::from(&s[..i + 4]))
}

/// Dossier propre au logiciel, ou rien si l'exécutable vit dans un dossier partagé.
pub fn own_dir(exe: &Path) -> Option<PathBuf> {
    if let Some(root) = bundle_root(exe) {
        return Some(root);
    }
    let d = exe.parent()?;
    let s = d.to_string_lossy();
    let name = d.file_name()?.to_string_lossy().to_lowercase();
    let system = s.starts_with("/System") || s.starts_with("/bin") || s.starts_with("/sbin") || s.starts_with("/usr") || s.starts_with("/Library/Apple") || s.starts_with("/Library/Frameworks");
    (!system && !SHARED.contains(&name.as_str()) && d.components().count() >= 3).then(|| d.to_owned())
}

pub fn within(p: &Path, dir: &Path) -> bool {
    p.starts_with(dir) && p != dir
}

fn select(all: &[Proc], me: u32, key: &str, path: impl Fn(u32) -> Option<PathBuf>) -> Vec<Target> {
    let mut set: HashSet<u32> = all.iter().filter(|p| p.name.to_lowercase() == key).map(|p| p.pid).collect();
    let dirs: HashSet<PathBuf> = set.iter().filter_map(|p| own_dir(&path(*p)?)).collect();
    if !dirs.is_empty() {
        for p in all {
            if !set.contains(&p.pid) && path(p.pid).is_some_and(|e| dirs.iter().any(|d| within(&e, d))) {
                set.insert(p.pid);
            }
        }
    }
    // Le Finder est le parent de tout ce que l'utilisateur a ouvert : on ne suit pas ses enfants.
    if key != "finder" {
        loop {
            let n = set.len();
            for p in all {
                if !set.contains(&p.pid)
                    && all.iter().any(|q| q.pid == p.parent && set.contains(&q.pid) && q.created <= p.created)
                {
                    set.insert(p.pid);
                }
            }
            if set.len() == n {
                break;
            }
        }
    }
    all.iter()
        .filter(|p| set.contains(&p.pid) && p.pid != me && !is_vital(&p.name.to_lowercase()))
        .map(|p| Target { pid: p.pid, created: p.created, name: p.name.clone() })
        .collect()
}

pub fn plan(key: &str) -> Vec<Target> {
    if is_vital(key) {
        return Vec::new();
    }
    select(&sys::processes(), std::process::id(), key, sys::process_path)
}

/// Processus dont l'exécutable se trouve dans ce dossier.
pub fn inside(dir: &Path) -> Vec<Target> {
    let me = std::process::id();
    sys::processes()
        .into_iter()
        .filter(|p| p.pid != me && !is_vital(&p.name.to_lowercase()))
        .filter(|p| sys::process_path(p.pid).is_some_and(|e| within(&e, dir)))
        .map(|p| Target { pid: p.pid, created: p.created, name: p.name })
        .collect()
}

/// « Google Chrome × 21, node »
pub fn describe(t: &[Target]) -> Vec<(String, usize)> {
    let mut v: Vec<(String, usize)> = Vec::new();
    for x in t {
        match v.iter_mut().find(|(n, _)| *n == x.name) {
            Some(e) => e.1 += 1,
            None => v.push((x.name.clone(), 1)),
        }
    }
    v
}

fn alive(t: &Target) -> bool {
    sys::processes().iter().any(|p| p.pid == t.pid && p.created == t.created)
}

/// Même numéro et même date de naissance : c'est bien le processus visé.
fn same(t: &Target) -> bool {
    sys::processes().iter().any(|p| p.pid == t.pid && p.created == t.created)
}

fn terminate(t: &Target) -> bool {
    if !same(t) {
        return true; // déjà terminé : c'est ce qu'on voulait
    }
    // SAFETY: le processus a été vérifié par son numéro et sa date de naissance.
    unsafe {
        libc::kill(t.pid as i32, libc::SIGTERM);
    }
    for _ in 0..15 {
        if !alive(t) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if !same(t) {
        return true;
    }
    // SAFETY: idem ; SIGKILL seulement après l'échec de la demande polie.
    unsafe {
        libc::kill(t.pid as i32, libc::SIGKILL);
    }
    std::thread::sleep(Duration::from_millis(100));
    !alive(t)
}

/// Arrête tout et rend ceux qui ont résisté.
pub fn kill(t: &[Target]) -> Vec<Target> {
    t.iter().filter(|x| !terminate(x)).cloned().collect()
}

/// Demande poliment aux applications de se fermer, comme un clic sur la croix.
pub fn close_windows(t: &[Target]) -> usize {
    let names: HashSet<&str> = t.iter().map(|x| x.name.as_str()).collect();
    let mut n = 0;
    for name in names {
        if name.is_empty() || is_vital(&name.to_lowercase()) {
            continue;
        }
        let escaped = name.replace('\\', "\\\\").replace('"', "\\\"");
        let out = std::process::Command::new("/usr/bin/osascript")
            .arg("-e")
            .arg(format!("tell application \"{escaped}\" to quit"))
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        if out.is_ok_and(|s| s.success()) {
            n += 1;
        }
    }
    n
}

/// Certains logiciels se relancent tout seuls : on repasse jusqu'à ce que tout soit calme.
pub fn stop_all(key: &str) -> (usize, Vec<Target>) {
    let mut done = 0;
    let mut left = Vec::new();
    for _ in 0..3 {
        let t = plan(key);
        if t.is_empty() {
            return (done, Vec::new());
        }
        left = kill(&t);
        done += t.len() - left.len();
        if left.len() == t.len() {
            break;
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    (done, left)
}

pub fn to_args(t: &[Target]) -> String {
    let v: Vec<String> = t.iter().map(|t| format!("{}:{}", t.pid, t.created)).collect();
    format!("--arreter {}", v.join(","))
}

/// Exécuté par l'instance administrateur. Rend le nombre d'échecs.
pub fn run_elevated(arg: &str) -> i32 {
    let all = sys::processes();
    let t: Vec<Target> = arg
        .split(',')
        .filter_map(|x| {
            let (p, c) = x.split_once(':')?;
            let (pid, created) = (p.parse().ok()?, c.parse().ok()?);
            let q = all.iter().find(|q| q.pid == pid && q.created == created)?;
            (!is_vital(&q.name.to_lowercase())).then(|| Target { pid, created, name: q.name.clone() })
        })
        .collect();
    kill(&t).len() as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(pid: u32, parent: u32, created: i64, name: &str) -> Proc {
        Proc { pid, parent, created, name: name.into(), threads: 1, ram: 0, cpu_time: 0, io: 0 }
    }
    fn pids(v: Vec<Target>) -> Vec<u32> {
        v.into_iter().map(|t| t.pid).collect()
    }

    #[test]
    fn takes_children_and_bundle_but_not_strangers() {
        let all = [
            p(10, 1, 100, "App"),
            p(11, 10, 110, "App Helper"),
            p(12, 11, 120, "App Helper"),
            p(13, 10, 50, "old"),
            p(14, 1, 130, "App"),
            p(15, 1, 140, "Other"),
            p(16, 10, 150, "WindowServer"),
            p(17, 10, 160, "configmam"),
        ];
        let path = |pid| {
            Some(PathBuf::from(match pid {
                10 => "/Applications/App.app/Contents/MacOS/App",
                11 => "/Applications/App.app/Contents/Frameworks/x",
                12 => "/Applications/App.app/Contents/Frameworks/y",
                13 => "/System/Library/CoreServices/old",
                14 => "/Applications/App.app/Contents/Resources/helper",
                15 => "/Applications/Other.app/Contents/MacOS/Other",
                _ => "/System/Library/CoreServices/WindowServer",
            }))
        };
        assert_eq!(pids(select(&all, 17, "app", path)), [10, 11, 12, 14]);
    }

    #[test]
    fn finder_does_not_drag_everything() {
        let all = [p(1, 0, 1, "Finder"), p(2, 1, 2, "Terminal")];
        let w = |pid| {
            Some(PathBuf::from(match pid {
                1 => "/System/Library/CoreServices/Finder.app/Contents/MacOS/Finder",
                _ => "/System/Applications/Utilities/Terminal.app/Contents/MacOS/Terminal",
            }))
        };
        // Finder est protégé et ses enfants ne sont pas entraînés.
        assert_eq!(pids(select(&all, 9, "finder", w)), Vec::<u32>::new());
        assert!(plan("windowserver").is_empty() && plan("launchd").is_empty());
    }

    #[test]
    fn neighbours_in_shared_folders_are_spared() {
        let all = [p(1, 0, 1, "a"), p(2, 0, 2, "b")];
        let w = |i| Some(PathBuf::from(if i == 1 { "/Users/X/Downloads/a" } else { "/Users/X/Downloads/b" }));
        assert_eq!(pids(select(&all, 9, "a", w)), [1]);
    }

    /// Lance un vrai processus, puis vérifie qu'il s'arrête sans toucher au mauvais.
    #[test]
    fn really_stops_a_process() {
        let mut child = std::process::Command::new("/bin/sleep").arg("60").spawn().unwrap();
        std::thread::sleep(Duration::from_millis(400));
        // Identifié par son numéro et sa date de naissance, indépendamment du nom commun « sleep ».
        let all = sys::processes();
        let p = all.iter().find(|p| p.pid == child.id()).expect("processus enfant absent");
        let t = vec![Target { pid: p.pid, created: p.created, name: p.name.clone() }];
        // Une date de naissance fausse ne doit toucher à rien.
        let wrong = Target { created: 1, ..t[0].clone() };
        assert!(kill(&[wrong]).is_empty() && child.try_wait().unwrap().is_none());
        assert!(kill(&t).is_empty());
        assert!(!alive(&t[0]));
        let _ = child.wait();
    }
}
