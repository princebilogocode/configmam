//! Arrêt complet d'un logiciel : ses processus, ceux de son dossier et ceux qu'il a lancés.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use windows::Win32::Foundation::{CloseHandle, FILETIME, HWND, LPARAM, WPARAM};
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_CLOSE,
};
use windows::core::BOOL;

use crate::sys::{self, Proc};

#[derive(Clone, PartialEq, Debug)]
pub struct Target {
    pub pid: u32,
    pub created: i64,
    pub name: String,
}

/// Les arrêter ferait planter Windows ou fermerait la session.
const VITAL: &[&str] = &[
    "system", "registry", "memory compression", "secure system", "smss.exe", "csrss.exe", "wininit.exe",
    "winlogon.exe", "services.exe", "lsass.exe", "lsaiso.exe", "svchost.exe", "fontdrvhost.exe", "dwm.exe",
    "logonui.exe", "sihost.exe", "vmmem", "vmmemwsl", "ntoskrnl.exe",
];

pub fn is_vital(key: &str) -> bool {
    VITAL.contains(&key)
}

/// Dossiers où des logiciels sans rapport se côtoient.
const SHARED: &[&str] = &["downloads", "desktop", "documents", "bin", "windowsapps", "programs", "temp", "tools", "links"];

/// Dossier propre au logiciel, ou rien si l'exécutable vit dans un dossier partagé.
pub fn own_dir(exe: &Path) -> Option<PathBuf> {
    let d = exe.parent()?;
    let s = d.to_string_lossy().to_lowercase();
    let win = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into()).to_lowercase();
    let name = d.file_name()?.to_string_lossy().to_lowercase();
    (!s.starts_with(&win) && !SHARED.contains(&name.as_str()) && d.components().count() >= 4).then(|| d.to_owned())
}

pub fn within(p: &Path, dir: &Path) -> bool {
    let (p, d) = (p.to_string_lossy().to_lowercase(), dir.to_string_lossy().to_lowercase());
    p.strip_prefix(&d).is_some_and(|r| r.starts_with('\\'))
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
    // L'Explorateur est le parent de tout ce que l'utilisateur a ouvert : on ne suit pas ses enfants.
    if key != "explorer.exe" {
        loop {
            let n = set.len();
            for p in all {
                // Windows réutilise les numéros : un vrai enfant est né après son parent.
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

/// « brave.exe × 21, node.exe »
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

fn terminate(t: &Target) -> bool {
    // SAFETY: descripteur fermé avant de sortir ; la date de création garantit qu'il s'agit du bon processus.
    unsafe {
        let rights = PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
        let Ok(h) = OpenProcess(rights, false, t.pid) else {
            // déjà terminé : c'est ce qu'on voulait
            return !alive(t);
        };
        let mut f = [FILETIME::default(); 4];
        let [a, b, c, d] = &mut f;
        let same = GetProcessTimes(h, a, b, c, d).is_ok()
            && (((f[0].dwHighDateTime as i64) << 32) | f[0].dwLowDateTime as i64) == t.created;
        let mut crit = BOOL(0);
        let _ = IsProcessCritical(h, &mut crit);
        let ok = if !same {
            true
        } else if crit.as_bool() {
            false
        } else {
            let r = TerminateProcess(h, 1).is_ok();
            WaitForSingleObject(h, 1500);
            r
        };
        let _ = CloseHandle(h);
        ok || !alive(t)
    }
}

fn alive(t: &Target) -> bool {
    sys::processes().iter().any(|p| p.pid == t.pid && p.created == t.created)
}

/// Arrête tout et rend ceux qui ont résisté.
pub fn kill(t: &[Target]) -> Vec<Target> {
    t.iter().filter(|x| !terminate(x)).cloned().collect()
}

/// Demande poliment aux fenêtres de se fermer, comme un clic sur la croix.
pub fn close_windows(t: &[Target]) -> usize {
    struct Ctx<'a>(&'a [Target], usize);
    unsafe extern "system" fn each(w: HWND, l: LPARAM) -> BOOL {
        // SAFETY: `l` pointe vers le Ctx local de close_windows, vivant pendant EnumWindows.
        unsafe {
            let c = &mut *(l.0 as *mut Ctx);
            let mut pid = 0;
            GetWindowThreadProcessId(w, Some(&mut pid));
            if IsWindowVisible(w).as_bool()
                && c.0.iter().any(|t| t.pid == pid)
                && PostMessageW(Some(w), WM_CLOSE, WPARAM(0), LPARAM(0)).is_ok()
            {
                c.1 += 1;
            }
        }
        BOOL(1)
    }
    let mut c = Ctx(t, 0);
    // SAFETY: voir each.
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&raw mut c as isize)) };
    c.1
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
    fn takes_children_and_folder_but_not_strangers() {
        let all = [
            p(10, 1, 100, "App.exe"),
            p(11, 10, 110, "node.exe"),      // enfant
            p(12, 11, 120, "cmd.exe"),       // petit-enfant
            p(13, 10, 50, "old.exe"),        // né avant : numéro réutilisé
            p(14, 1, 130, "app-helper.exe"), // même dossier
            p(15, 1, 140, "other.exe"),
            p(16, 10, 150, "svchost.exe"),   // vital
            p(17, 10, 160, "configmam.exe"), // nous
        ];
        let path = |pid| {
            Some(PathBuf::from(match pid {
                10 => r"C:\Program Files\App\App.exe",
                14 => r"C:\Program Files\App\bin\app-helper.exe",
                15 => r"C:\Program Files\Application\other.exe",
                _ => r"C:\Windows\System32\x.exe",
            }))
        };
        assert_eq!(pids(select(&all, 17, "app.exe", path)), [10, 11, 12, 14]);
    }

    #[test]
    fn explorer_does_not_drag_everything() {
        let all = [p(1, 0, 1, "explorer.exe"), p(2, 1, 2, "word.exe")];
        let w = |_| Some(PathBuf::from(r"C:\Windows\explorer.exe"));
        assert_eq!(pids(select(&all, 9, "explorer.exe", w)), [1]);
        assert!(plan("csrss.exe").is_empty() && plan("svchost.exe").is_empty());
    }

    #[test]
    fn neighbours_in_downloads_are_spared() {
        let all = [p(1, 0, 1, "a.exe"), p(2, 0, 2, "b.exe")];
        let w = |i| Some(PathBuf::from(if i == 1 { r"C:\Users\X\Downloads\a.exe" } else { r"C:\Users\X\Downloads\b.exe" }));
        assert_eq!(pids(select(&all, 9, "a.exe", w)), [1]);
    }

    /// Lance un vrai processus et son enfant, puis vérifie que les deux disparaissent.
    #[test]
    fn really_stops_a_tree() {
        let mut c = crate::win::hidden("cmd.exe").args(["/c", "ping -n 60 127.0.0.1 >nul"]).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(700));
        let all = sys::processes();
        let tree: Vec<Target> = all
            .iter()
            .filter(|p| p.pid == c.id() || p.parent == c.id())
            .map(|p| Target { pid: p.pid, created: p.created, name: p.name.clone() })
            .collect();
        assert!(tree.len() >= 2, "{tree:?}");
        let wrong = Target { created: 1, ..tree[0].clone() };
        assert!(kill(&[wrong]).is_empty() && c.try_wait().unwrap().is_none(), "mauvais processus arrêté");
        assert!(kill(&tree).is_empty());
        assert!(tree.iter().all(|t| !alive(t)));
        let _ = c.wait();
    }
}
