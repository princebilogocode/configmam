//! Logiciels installés : liste, place occupée, désinstallation simple ou en profondeur.
//!
//! Règle d'or du nettoyage : au moindre doute, on n'y touche pas. Rien n'est supprimé sans avoir été
//! montré, le registre est sauvegardé avant, et les fichiers vont à la Corbeille.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use windows::Management::Deployment::PackageManager;
use windows::Win32::UI::Shell::{
    FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, SHFILEOPSTRUCTW,
    SHFileOperationW,
};
use windows::core::{HSTRING, PCWSTR};
use windows_registry::{CURRENT_USER, Key, LOCAL_MACHINE};

use crate::win;

const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";
const UNINSTALL32: &str = r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall";

#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    /// Clé de registre complète, « HKCU\Software\... ».
    Registry(String),
    /// Nom complet et famille du paquet Microsoft Store.
    Store(String, String),
}

#[derive(Clone, Debug)]
pub struct Soft {
    pub name: String,
    pub publisher: String,
    pub version: String,
    /// AAAAMMJJ, ou vide.
    pub date: String,
    pub source: Source,
    pub dir: Option<PathBuf>,
    pub icon: Option<Arc<PathBuf>>,
    pub command: String,
    pub quiet: Option<String>,
    pub msi: Option<String>,
    /// Taille annoncée par l'installateur, en octets.
    pub declared: u64,
    /// Noms sous lesquels ce logiciel range ses affaires.
    aliases: Vec<String>,
}

impl Soft {
    pub fn id(&self) -> &str {
        match &self.source {
            Source::Registry(k) => k,
            Source::Store(f, _) => f,
        }
    }
    pub fn is_store(&self) -> bool {
        matches!(self.source, Source::Store(..))
    }
    pub fn is_self(&self) -> bool {
        self.name.starts_with("configmam")
    }
}

// ---------------------------------------------------------------- noms

/// « Python 3.12.10 (64-bit) » devient « python ».
pub fn norm(s: &str) -> String {
    let mut depth = 0;
    let flat: String = s
        .chars()
        .filter(|c| {
            match c {
                '(' => depth += 1,
                ')' => {
                    depth = (depth - 1i32).max(0);
                    return false;
                }
                _ => {}
            }
            depth == 0
        })
        .collect();
    flat.split_whitespace()
        .filter(|t| {
            let t = t.to_lowercase();
            let v = t.strip_prefix('v').unwrap_or(&t);
            !(v.starts_with(|c: char| c.is_ascii_digit()) || matches!(t.as_str(), "version" | "x64" | "x86" | "64-bit" | "32-bit"))
        })
        .collect::<String>()
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}

/// Trop généraux pour désigner un seul logiciel.
const GENERIC: &[&str] = &[
    "microsoft", "windows", "windowsapps", "google", "adobe", "intel", "nvidia", "nvidiacorporation", "amd", "apple", "mozilla",
    "commonfiles", "programs", "packages", "temp", "programfiles", "users", "public", "desktop", "documents", "downloads",
    "app", "apps", "application", "applications", "launcher", "update", "updater", "setup", "install", "installer", "uninstall",
    "uninstaller", "unins", "bin", "main", "electron", "node", "nodejs", "npm", "python", "java", "javaw", "chrome", "msedge", "chromeproxy",
    "msiexec", "rundll", "cmd", "powershell", "winget", "cache", "caches", "data", "config", "system", "software", "classes", "policies",
    "clients", "packagecache", "startup", "startmenu", "crashdumps", "d3dscache", "comms", "connecteddevicesplatform", "history",
    "virtualstore", "local", "roaming", "locallow", "wow6432node", "registeredapplications", "oem", "odbc", "khronos", "openssh",
    "partner", "default", "driver", "drivers", "service", "services", "runtime", "sdk", "tools", "git", "ssh", "docker", "vscode",
    "steam", "games", "epicgames", "common", "shared", "internetexplorer", "regid1991062commicrosoft", "ssoproviders", "usoshared",
];

fn usable(n: &str) -> bool {
    n.chars().count() >= 3 && !GENERIC.contains(&n)
}

fn publisher_names(p: &str) -> Vec<String> {
    let cut: Vec<&str> = p
        .split([' ', ','])
        .filter(|w| {
            let w = w.trim_matches('.').to_lowercase();
            !matches!(w.as_str(), "" | "inc" | "llc" | "ltd" | "corp" | "corporation" | "gmbh" | "limited" | "sas" | "pbc" | "co" | "technologies" | "team")
        })
        .collect();
    let mut v = vec![norm(p), norm(&cut.join(" "))];
    v.dedup();
    v.retain(|x| x.chars().count() >= 3);
    v
}

// ---------------------------------------------------------------- commandes

fn expand(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('%') {
        out += &rest[..i];
        match rest[i + 1..].find('%').map(|j| &rest[i + 1..i + 1 + j]) {
            Some(n) if !n.is_empty() && std::env::var(n).is_ok() => {
                out += &std::env::var(n).unwrap_or_default();
                rest = &rest[i + n.len() + 2..];
            }
            _ => {
                out.push('%');
                rest = &rest[i + 1..];
            }
        }
    }
    out + rest
}

/// Sépare le programme de ses arguments, même quand les guillemets manquent.
pub fn split_command(c: &str) -> (String, String) {
    let c = expand(c.trim());
    if let Some(r) = c.strip_prefix('"') {
        let (a, b) = r.split_once('"').unwrap_or((r, ""));
        return (a.to_owned(), b.trim().to_owned());
    }
    let low = c.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = low[from..].find(".exe") {
        let end = from + i + 4;
        let sep = c[end..].chars().next().is_none_or(char::is_whitespace);
        if sep && (Path::new(&c[..end]).is_file() || !c[..end].contains('\\')) {
            return (c[..end].to_owned(), c[end..].trim().to_owned());
        }
        from = end;
    }
    let (a, b) = c.split_once(' ').unwrap_or((&c, ""));
    (a.to_owned(), b.trim().to_owned())
}

/// Une application web de Chrome ou Edge : son « désinstalleur » est le navigateur lui-même.
fn is_web_app(command: &str) -> bool {
    command.contains("--app-id") || command.contains("--uninstall-app-id")
}

// ---------------------------------------------------------------- liste

fn clean_path(s: &str) -> Option<PathBuf> {
    let s = expand(s.trim().trim_matches('"').trim());
    let s = s.trim_end_matches(['\\', '/']).replace('/', "\\");
    let p = PathBuf::from(&s);
    (p.is_absolute() && !p.components().any(|c| matches!(c, Component::ParentDir))).then_some(p)
}

fn from_registry(out: &mut Vec<Soft>) {
    for (root, hive, base) in
        [(CURRENT_USER, "HKCU", UNINSTALL), (LOCAL_MACHINE, "HKLM", UNINSTALL), (LOCAL_MACHINE, "HKLM", UNINSTALL32)]
    {
        let Ok(k) = root.open(base) else { continue };
        let Ok(keys) = k.keys() else { continue };
        for sub in keys {
            let Ok(e) = k.open(&sub) else { continue };
            let s = |n: &str| e.get_string(n).unwrap_or_default().trim_matches(['\0', ' ']).to_owned();
            let name = s("DisplayName");
            let msi = (e.get_u32("WindowsInstaller") == Ok(1) && sub.starts_with('{')).then(|| sub.clone());
            let command = s("UninstallString");
            if name.is_empty()
                || e.get_u32("SystemComponent") == Ok(1)
                || e.get_u32("NoRemove") == Ok(1)
                || !s("ParentKeyName").is_empty()
                || (command.is_empty() && msi.is_none())
            {
                continue;
            }
            let web = is_web_app(&command);
            let icon_raw = s("DisplayIcon");
            let icon = clean_path(icon_raw.rsplit_once(',').map_or(icon_raw.as_str(), |(a, b)| {
                if b.trim().parse::<i32>().is_ok() { a } else { &icon_raw }
            }));
            let location = clean_path(&s("InstallLocation")).filter(|_| !web);
            let near = |p: PathBuf| p.parent().map(Path::to_owned);
            // Sans dossier déclaré, on le déduit de l'icône ou du désinstalleur ; il sera vérifié plus bas.
            let guess = || {
                if web || msi.is_some() {
                    return None;
                }
                let from_icon = icon.clone().and_then(near);
                let from_cmd = || clean_path(&split_command(&command).0).and_then(near);
                from_icon.or_else(from_cmd).filter(|d| d.is_dir())
            };
            let dir = location.clone().filter(|d| d.is_dir()).or_else(guess);
            let mut aliases = vec![norm(&name)];
            if !web {
                if let Some(x) = icon.as_ref().filter(|i| i.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"))) {
                    aliases.push(norm(&x.file_stem().unwrap_or_default().to_string_lossy()));
                }
                if let Some(x) = dir.as_ref().and_then(|d| d.file_name()) {
                    aliases.push(norm(&x.to_string_lossy()));
                }
            }
            aliases.sort();
            aliases.dedup();
            aliases.retain(|a| usable(a));
            // Les paquets MSI donnent rarement leur icône : on prend celle du programme du même nom.
            let icon = icon.filter(|i| i.is_file()).or_else(|| {
                let d = dir.as_ref()?;
                aliases.iter().map(|a| d.join(format!("{a}.exe"))).find(|p| p.is_file())
            });
            let quiet = Some(s("QuietUninstallString")).filter(|q| !q.is_empty());
            out.push(Soft {
                publisher: s("Publisher"),
                version: s("DisplayVersion"),
                date: Some(s("InstallDate")).filter(|d| d.len() == 8 && d.bytes().all(|b| b.is_ascii_digit())).unwrap_or_default(),
                source: Source::Registry(format!("{hive}\\{base}\\{sub}")),
                icon: icon.map(Arc::new),
                declared: e.get_u32("EstimatedSize").unwrap_or(0) as u64 * 1024,
                name,
                dir,
                command,
                quiet,
                msi,
                aliases,
            });
        }
    }
}

fn from_store(out: &mut Vec<Soft>) -> windows::core::Result<()> {
    let m = PackageManager::new()?;
    for p in m.FindPackagesByUserSecurityId(&HSTRING::new())? {
        // 3 = Store ; les paquets système et les bibliothèques ne se désinstallent pas.
        if p.IsFramework().unwrap_or(true) || p.IsResourcePackage().unwrap_or(true) || p.SignatureKind()?.0 != 3 {
            continue;
        }
        let id = p.Id()?;
        let name = p.DisplayName().map(|s| s.to_string()).unwrap_or_default();
        if name.is_empty() || name.starts_with("ms-resource") {
            continue;
        }
        let v = id.Version()?;
        out.push(Soft {
            name,
            publisher: p.PublisherDisplayName().map(|s| s.to_string()).unwrap_or_default(),
            version: format!("{}.{}.{}", v.Major, v.Minor, v.Build),
            date: String::new(),
            source: Source::Store(id.FullName()?.to_string(), id.FamilyName()?.to_string()),
            dir: p.InstalledPath().ok().map(|s| PathBuf::from(s.to_string())),
            icon: None,
            command: String::new(),
            quiet: None,
            msi: None,
            declared: 0,
            aliases: Vec::new(),
        });
    }
    Ok(())
}

pub fn list() -> Vec<Soft> {
    forget_subdirs();
    let mut v = Vec::with_capacity(200);
    from_registry(&mut v);
    let _ = from_store(&mut v);
    #[cfg(debug_assertions)]
    v.retain(|s| crate::essai::visible(&s.name));
    v.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    // Certains installateurs s'inscrivent deux fois à l'identique (32 et 64 bits).
    v.dedup_by(|a, b| a.name == b.name && a.version == b.version && a.command == b.command && !a.command.is_empty());
    v
}

// ---------------------------------------------------------------- taille

fn is_link(m: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    m.file_attributes() & 0x400 != 0
}

/// Taille réelle d'un dossier. Les jonctions ne sont pas suivies : leur contenu est ailleurs.
pub fn dir_size(p: &Path) -> u64 {
    let mut total = 0;
    let mut stack = vec![p.to_owned()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let Ok(m) = e.metadata() else { continue };
            if m.is_dir() {
                if !is_link(&m) {
                    stack.push(e.path());
                }
            } else {
                total += m.len();
            }
        }
    }
    total
}

/// (programme, données personnelles) en octets.
pub fn measure(s: &Soft, all: &[Soft]) -> (u64, u64) {
    let own = s.dir.as_ref().filter(|d| dir_is_own(d, s, all));
    let program = own.map_or(0, |d| dir_size(d)).max(if own.is_some() { 0 } else { s.declared });
    let data = match &s.source {
        Source::Store(_, family) => dir_size(&env("LOCALAPPDATA").join("Packages").join(family)),
        Source::Registry(_) => candidates(s, all)
            .into_iter()
            .filter(|(p, sure)| *sure && own.is_none_or(|d| !under(p, d) && !same(p, d) && !under(d, p)))
            .map(|(p, _)| dir_size(&p))
            .sum(),
    };
    (program, data)
}

// ---------------------------------------------------------------- restes

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub enum Kind {
    Dir,
    File,
    Key,
    /// Une seule valeur d'une clé partagée : « clé|valeur ».
    Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Item {
    pub kind: Kind,
    pub path: String,
    pub size: u64,
    /// Faux : peut appartenir à un autre logiciel, donc décoché au départ.
    pub sure: bool,
}

impl Item {
    pub fn needs_admin(&self) -> bool {
        match self.kind {
            Kind::Key | Kind::Value => self.path.starts_with("HKLM"),
            _ => {
                let p = Path::new(&self.path);
                !(under(p, &env("USERPROFILE")) || under(p, &env("APPDATA")) || under(p, &env("LOCALAPPDATA")))
            }
        }
    }
}

fn env(n: &str) -> PathBuf {
    std::env::var_os(n).map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"Z:\absent"))
}
fn low(p: &Path) -> String {
    p.to_string_lossy().to_lowercase().replace('/', "\\").trim_end_matches('\\').to_owned()
}
fn under(p: &Path, dir: &Path) -> bool {
    low(p).strip_prefix(&low(dir)).is_some_and(|r| r.starts_with('\\'))
}
fn same(a: &Path, b: &Path) -> bool {
    low(a) == low(b)
}

/// Dossiers où les logiciels rangent leurs affaires.
fn roots() -> Vec<PathBuf> {
    let l = env("LOCALAPPDATA");
    vec![
        l.join("Programs"),
        env("USERPROFILE").join(r"AppData\LocalLow"),
        env("APPDATA"),
        env("ProgramFiles"),
        env("ProgramFiles(x86)"),
        env("ProgramData"),
        l,
    ]
}

/// Barrière absolue, revérifiée par l'instance administrateur : jamais une racine, jamais Windows,
/// jamais un dossier partagé.
pub fn path_ok(p: &Path) -> bool {
    if !p.is_absolute() || p.components().any(|c| matches!(c, Component::ParentDir | Component::CurDir)) {
        return false;
    }
    let s = low(p);
    if s.starts_with("\\\\") || s.contains(['*', '?', '|']) || p.components().count() < 4 {
        return false;
    }
    if under(p, &env("SystemRoot")) || same(p, &env("SystemRoot")) {
        return false;
    }
    let home = env("USERPROFILE");
    let r = roots();
    // une racine, ou un dossier qui en contient une
    if r.iter().chain([&home]).any(|x| same(p, x) || under(x, p)) {
        return false;
    }
    if r.iter().any(|x| under(p, x)) {
        let direct = r.iter().any(|x| p.parent().is_some_and(|d| same(d, x)));
        let n = norm(&p.file_name().unwrap_or_default().to_string_lossy());
        let start = s.contains(r"\microsoft\windows\start menu\");
        let ms = r.iter().any(|x| under(p, &x.join("Microsoft")) || under(p, &x.join("Packages")) || under(p, &x.join("Common Files")) || under(p, &x.join("WindowsApps")));
        let single = p.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk"));
        return if start { single } else { !ms && !(direct && !usable(&n)) };
    }
    if under(p, &home) {
        // Dans le profil : seulement « .nom » à la racine, ou un raccourci du Bureau.
        let direct = p.parent().is_some_and(|d| same(d, &home));
        let n = p.file_name().unwrap_or_default().to_string_lossy();
        return (direct && n.starts_with('.') && usable(&norm(&n))) || p.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk"));
    }
    // Ailleurs (D:\Jeux\MonJeu) : autorisé si le dossier n'est pas générique.
    usable(&norm(&p.file_name().unwrap_or_default().to_string_lossy()))
}

/// Aucun élément du chemin n'est une jonction ou un lien : `path_ok` juge le texte, il faut que le disque dise pareil.
fn no_link(p: &Path) -> bool {
    p.ancestors().filter(|a| a.parent().is_some()).all(|a| a.symlink_metadata().map_or(true, |m| !is_link(&m)))
}

/// Ouvre tous les dossiers parents sans permettre de les renommer ou de les supprimer, puis revérifie le chemin réel.
/// Tant que ces fichiers restent ouverts, personne ne peut glisser une jonction sous une suppression administrateur.
fn hold_parents(p: &Path) -> Option<Vec<std::fs::File>> {
    use std::os::windows::fs::OpenOptionsExt;
    let mut held = Vec::new();
    for a in p.ancestors().skip(1).filter(|a| a.parent().is_some()) {
        // FILE_LIST_DIRECTORY : sans droit de lecture, Windows ignore le mode de partage.
        // Partage lecture et écriture, pas suppression ; BACKUP_SEMANTICS | OPEN_REPARSE_POINT.
        let f = std::fs::OpenOptions::new().access_mode(0x1 | 0x80).share_mode(0x3).custom_flags(0x0200_0000 | 0x0020_0000).open(a).ok()?;
        if is_link(&f.metadata().ok()?) {
            return None;
        }
        held.push(f);
    }
    // Un dossier vide peut devenir une jonction sur place : ce fichier, effacé à la fermeture, garde le parent non vide.
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos();
    let guard = p.parent()?.join(format!(".configmam-{}-{t}", std::process::id()));
    // GENERIC_WRITE | DELETE, aucun partage, DELETE_ON_CLOSE
    held.push(std::fs::OpenOptions::new().write(true).create_new(true).access_mode(0x4000_0000 | 0x1_0000).share_mode(0).custom_flags(0x0400_0000).open(guard).ok()?);
    // Vérifié en dernier, une fois tout verrouillé.
    let real = std::fs::canonicalize(p).ok()?;
    let real = real.to_string_lossy();
    let real = Path::new(real.strip_prefix(r"\\?\").unwrap_or(&real));
    (no_link(p) && same(real, p) && path_ok(real)).then_some(held)
}

/// Le dossier est-il réservé à ce logiciel ? Non s'il en contient un autre ou s'il est partagé.
fn dir_is_own(d: &Path, s: &Soft, all: &[Soft]) -> bool {
    if s.is_store() {
        return true;
    }
    path_ok(d)
        && no_link(d)
        && !std::env::current_exe().is_ok_and(|e| under(&e, d) && !s.is_self())
        && !all.iter().any(|o| o.id() != s.id() && o.dir.as_ref().is_some_and(|x| same(x, d) || under(x, d) || under(d, x)))
        && {
            // Le nom doit correspondre : un dossier déduit du chemin d'un outil partagé ne passe pas.
            let n: Vec<String> = d.components().rev().take(2).map(|c| norm(&c.as_os_str().to_string_lossy())).collect();
            let full = norm(&s.name);
            n.iter().filter(|x| usable(x)).any(|x| full.contains(x.as_str()) || (full.chars().count() >= 3 && x.contains(&full)))
        }
}

/// Noms qu'aucun autre logiciel installé n'utilise.
fn unique_aliases(s: &Soft, all: &[Soft]) -> Vec<String> {
    s.aliases
        .iter()
        .filter(|a| !all.iter().any(|o| o.id() != s.id() && (o.aliases.contains(a) || norm(&o.name) == **a)))
        .cloned()
        .collect()
}

type Subdirs = Arc<Vec<(PathBuf, String)>>;
static SUBDIRS: Mutex<Option<HashMap<PathBuf, Subdirs>>> = Mutex::new(None);

/// Sous-dossiers réels et leur nom normalisé. Gardé en mémoire : la même racine sert à tous les logiciels.
fn subdirs(p: &Path) -> Subdirs {
    let mut g = SUBDIRS.lock().unwrap_or_else(|e| e.into_inner());
    let m = g.get_or_insert_default();
    if let Some(v) = m.get(p) {
        return v.clone();
    }
    let v: Subdirs = Arc::new(
        std::fs::read_dir(p)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.metadata().is_ok_and(|m| m.is_dir() && !is_link(&m)))
            .map(|e| (e.path(), norm(&e.file_name().to_string_lossy())))
            .collect(),
    );
    m.insert(p.to_owned(), v.clone());
    v
}
fn forget_subdirs() {
    *SUBDIRS.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Dossiers de données plausibles, avec leur degré de certitude.
fn candidates(s: &Soft, all: &[Soft]) -> Vec<(PathBuf, bool)> {
    let names = unique_aliases(s, all);
    let makers = publisher_names(&s.publisher);
    let first = s.name.split_whitespace().next().map(norm).unwrap_or_default();
    let full = norm(&s.name);
    let mut out: Vec<(PathBuf, bool)> = Vec::new();
    if names.is_empty() {
        return out;
    }
    // « .nom » dans le profil sert souvent à un outil voisin (Claude et Claude Code) : proposé, jamais coché
    // d'office. S'il existe, les autres dossiers du même nom deviennent douteux aussi.
    let dots: Vec<_> = subdirs(&env("USERPROFILE"))
        .iter()
        .filter(|(p, n)| names.contains(n) && p.file_name().is_some_and(|f| f.to_string_lossy().starts_with('.')))
        .cloned()
        .collect();
    let doubt = |n: &str| dots.iter().any(|d| d.1 == n);
    for root in roots() {
        for (path, n) in subdirs(&root).iter() {
            if names.contains(n) {
                out.push((path.clone(), !doubt(n)));
            } else if n.chars().count() >= 3 && n != "microsoft" && (makers.contains(n) || *n == first) {
                // Éditeur\Produit, par exemple Mozilla\Firefox
                let short = full.strip_prefix(n.as_str()).unwrap_or(&full);
                for (c, k) in subdirs(path).iter() {
                    if k.chars().count() >= 3
                        && (names.contains(k) || (k == short && !all.iter().any(|o| o.id() != s.id() && norm(&o.name) == full)))
                    {
                        out.push((c.clone(), true));
                    }
                }
            }
        }
    }
    out.extend(dots.into_iter().map(|d| (d.0, false)));
    out.retain(|(p, _)| {
        path_ok(p) && no_link(p)
            && !all.iter().any(|o| o.id() != s.id() && o.dir.as_ref().is_some_and(|d| same(d, p) || under(d, p) || under(p, d)))
            && !std::env::current_exe().is_ok_and(|e| under(&e, p))
    });
    out
}

fn hive(path: &str) -> Option<(&'static Key, &str)> {
    let (h, p) = path.split_once('\\')?;
    match h {
        "HKCU" => Some((CURRENT_USER, p)),
        "HKLM" => Some((LOCAL_MACHINE, p)),
        _ => None,
    }
}

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const APP_PATHS: &str = r"Software\Microsoft\Windows\CurrentVersion\App Paths";

/// Barrière du registre : Software\X, Software\Éditeur\X, une fiche de désinstallation ou un App Path. Rien d'autre.
pub fn key_ok(path: &str) -> bool {
    let Some((_, p)) = hive(path) else { return false };
    let l = p.to_lowercase();
    if l.contains(['/', '*', '?']) || l.contains("\\\\") || l.ends_with('\\') {
        return false;
    }
    for base in [UNINSTALL, UNINSTALL32, APP_PATHS] {
        if let Some(r) = l.strip_prefix(&base.to_lowercase()) {
            return r.strip_prefix('\\').is_some_and(|r| !r.is_empty() && !r.contains('\\'));
        }
    }
    let Some(r) = l.strip_prefix(r"software\wow6432node\").or_else(|| l.strip_prefix(r"software\")) else { return false };
    let parts: Vec<&str> = r.split('\\').collect();
    match parts.as_slice() {
        [a] => usable(&norm(a)),
        [a, b] => !matches!(norm(a).as_str(), "microsoft" | "classes" | "policies" | "clients" | "wow6432node") && norm(b).chars().count() >= 3,
        _ => false,
    }
}

fn value_ok(path: &str) -> bool {
    path.split_once('|').and_then(|(k, v)| Some((hive(k)?.1, v))).is_some_and(|(k, v)| k.eq_ignore_ascii_case(RUN) && !v.is_empty())
}

fn registry_leftovers(s: &Soft, all: &[Soft], own: Option<&Path>, out: &mut Vec<Item>) {
    let mut add = |kind, path: String| {
        let ok = if kind == Kind::Key { key_ok(&path) } else { value_ok(&path) };
        if ok && !out.iter().any(|i| i.path.eq_ignore_ascii_case(&path)) {
            out.push(Item { kind, path, size: 0, sure: true });
        }
    };
    if let Source::Registry(k) = &s.source
        && hive(k).is_some_and(|(r, p)| r.open(p).is_ok())
    {
        add(Kind::Key, k.clone());
    }
    let names = unique_aliases(s, all);
    let makers = publisher_names(&s.publisher);
    let full = norm(&s.name);
    for (root, h, base) in [
        (CURRENT_USER, "HKCU", "Software"),
        (LOCAL_MACHINE, "HKLM", "Software"),
        (LOCAL_MACHINE, "HKLM", r"Software\WOW6432Node"),
    ] {
        let Ok(k) = root.open(base) else { continue };
        for sub in k.keys().into_iter().flatten() {
            let n = norm(&sub);
            if names.contains(&n) {
                add(Kind::Key, format!("{h}\\{base}\\{sub}"));
            } else if makers.contains(&n) && n != "microsoft" && !names.is_empty() {
                let short = full.strip_prefix(&n).unwrap_or(&full);
                for c in k.open(&sub).and_then(|x| Ok(x.keys()?.collect::<Vec<_>>())).unwrap_or_default() {
                    let m = norm(&c);
                    if names.contains(&m) || (m == short && m.chars().count() >= 3) {
                        add(Kind::Key, format!("{h}\\{base}\\{sub}\\{c}"));
                    }
                }
            }
        }
    }
    // Démarrage automatique et App Paths qui pointent vers le dossier du logiciel
    let Some(dir) = own.map(low) else { return };
    let points = |v: &str| expand(v).to_lowercase().contains(&format!("{dir}\\"));
    for (root, h) in [(CURRENT_USER, "HKCU"), (LOCAL_MACHINE, "HKLM")] {
        if let Ok(k) = root.open(RUN) {
            for (n, _) in k.values().into_iter().flatten() {
                if k.get_string(&n).is_ok_and(|v| points(&v)) {
                    add(Kind::Value, format!("{h}\\{RUN}|{n}"));
                }
            }
        }
        if let Ok(k) = root.open(APP_PATHS) {
            for n in k.keys().into_iter().flatten() {
                if k.open(&n).and_then(|x| x.get_string("")).is_ok_and(|v| points(&v)) {
                    add(Kind::Key, format!("{h}\\{APP_PATHS}\\{n}"));
                }
            }
        }
    }
}

/// Raccourcis dont la cible est dans le dossier du logiciel.
fn shortcuts(dir: &Path, out: &mut Vec<Item>) {
    let needle = low(dir) + "\\";
    let menus = [env("APPDATA"), env("ProgramData")].map(|p| p.join(r"Microsoft\Windows\Start Menu\Programs"));
    let desks = [env("USERPROFILE").join("Desktop"), env("PUBLIC").join("Desktop")];
    let mut stack: Vec<(PathBuf, u8)> = menus.into_iter().map(|p| (p, 0)).chain(desks.into_iter().map(|p| (p, 9))).collect();
    while let Some((d, depth)) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                if depth < 3 {
                    stack.push((p, depth + 1));
                }
            } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk"))
                && let Ok(b) = std::fs::read(&p)
            {
                // Le chemin cible est écrit en clair, en ANSI et/ou en UTF-16.
                let ansi = String::from_utf8_lossy(&b).to_lowercase().contains(&needle);
                let wide = |o: usize| {
                    let u: Vec<u16> = b.get(o..).unwrap_or_default().chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                    String::from_utf16_lossy(&u).to_lowercase().contains(&needle)
                };
                if (ansi || wide(0) || wide(1)) && path_ok(&p) && no_link(&p) {
                    out.push(Item { kind: Kind::File, path: p.to_string_lossy().into_owned(), size: b.len() as u64, sure: true });
                }
            }
        }
    }
}

/// Tout ce qui reste d'un logiciel, à montrer avant de supprimer quoi que ce soit.
pub fn leftovers(s: &Soft, all: &[Soft]) -> Vec<Item> {
    forget_subdirs();
    let mut out = Vec::new();
    if s.is_store() {
        // Windows efface lui-même les données d'une application du Store.
        return out;
    }
    let own = s.dir.clone().filter(|d| dir_is_own(d, s, all));
    let mut dirs: Vec<(PathBuf, bool)> = own.iter().filter(|d| d.is_dir()).map(|d| (d.clone(), true)).collect();
    dirs.extend(candidates(s, all));
    let mut seen = HashSet::new();
    dirs.retain(|(p, _)| seen.insert(low(p)));
    let tops: Vec<PathBuf> = dirs.iter().map(|d| d.0.clone()).collect();
    dirs.retain(|(p, _)| !tops.iter().any(|t| under(p, t)));
    for (p, sure) in dirs {
        out.push(Item { kind: Kind::Dir, size: dir_size(&p), path: p.to_string_lossy().into_owned(), sure });
    }
    if let Some(d) = &own {
        shortcuts(d, &mut out);
    }
    registry_leftovers(s, all, own.as_deref(), &mut out);
    out
}

// ---------------------------------------------------------------- actions

pub fn still_there(s: &Soft) -> bool {
    match &s.source {
        Source::Registry(k) => hive(k).is_some_and(|(r, p)| r.open(p).is_ok()),
        Source::Store(full, _) => PackageManager::new()
            .and_then(|m| m.FindPackageByUserSecurityIdPackageFullName(&HSTRING::new(), &HSTRING::from(full)))
            .is_ok(),
    }
}

/// Lance le désinstalleur officiel et attend. Vrai si le logiciel a disparu.
pub fn uninstall(s: &Soft) -> Result<bool, String> {
    if let Source::Store(full, _) = &s.source {
        let r = PackageManager::new()
            .and_then(|m| m.RemovePackageAsync(&HSTRING::from(full)))
            .and_then(|o| o.join())
            .map_err(|e| e.message())?;
        let t = r.ErrorText().map(|t| t.to_string()).unwrap_or_default();
        return if t.is_empty() { Ok(true) } else { Err(t) };
    }
    let (file, args) = match &s.msi {
        Some(guid) => ("msiexec.exe".to_owned(), format!("/x{guid} /qb /norestart")),
        None => split_command(s.quiet.as_ref().unwrap_or(&s.command)),
    };
    if Path::new(&file).is_absolute() && !Path::new(&file).exists() {
        return Err("Le désinstalleur de ce logiciel n'existe plus.".into());
    }
    if let Some(c) = win::open(&file, &args, false)? {
        c.wait();
    }
    // Beaucoup de désinstalleurs se recopient ailleurs et rendent la main tout de suite.
    for _ in 0..20 {
        if !still_there(s) {
            return Ok(true);
        }
        std::thread::sleep(Duration::from_millis(400));
    }
    Ok(false)
}

/// Vers la Corbeille. Windows prévient si un élément est trop gros pour y tenir.
fn recycle(p: &Path) -> bool {
    let mut w: Vec<u16> = p.to_string_lossy().encode_utf16().collect();
    w.extend([0, 0]);
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(w.as_ptr()),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI | FOF_WANTNUKEWARNING).0 as u16,
        ..Default::default()
    };
    // SAFETY: liste de chemins terminée par deux zéros, vivante pendant l'appel.
    let r = unsafe { SHFileOperationW(&mut op) };
    r == 0 && !op.fAnyOperationsAborted.as_bool() && !p.exists()
}

fn remove(i: &Item, bin: bool) -> bool {
    match i.kind {
        Kind::Dir | Kind::File => {
            let p = Path::new(&i.path);
            if !path_ok(p) {
                return false;
            }
            let Ok(m) = p.symlink_metadata() else { return true };
            if is_link(&m) {
                return false;
            }
            let Some(_held) = hold_parents(p) else { return false };
            if bin {
                recycle(p)
            } else if m.is_dir() {
                std::fs::remove_dir_all(p).is_ok()
            } else {
                std::fs::remove_file(p).is_ok()
            }
        }
        Kind::Key => key_ok(&i.path) && hive(&i.path).is_some_and(|(r, p)| r.open(p).is_err() || r.remove_tree(p).is_ok()),
        Kind::Value => {
            value_ok(&i.path)
                && i.path.split_once('|').is_some_and(|(k, v)| {
                    hive(k).is_some_and(|(r, p)| r.options().read().write().open(p).and_then(|k| k.remove_value(v)).is_ok())
                })
        }
    }
}

pub fn backup_dir() -> PathBuf {
    env("LOCALAPPDATA").join("configmam").join("sauvegardes")
}

/// Exporte les clés en .reg ; un double-clic suffit pour les remettre.
fn backup(s: &Soft, items: &[Item]) -> Result<Option<PathBuf>, String> {
    let keys: HashSet<&str> = items
        .iter()
        .filter_map(|i| match i.kind {
            Kind::Key => Some(i.path.as_str()),
            Kind::Value => i.path.split_once('|').map(|x| x.0),
            _ => None,
        })
        .collect();
    if keys.is_empty() {
        return Ok(None);
    }
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let d = backup_dir().join(format!("{}-{t}", norm(&s.name)));
    std::fs::create_dir_all(&d).map_err(|e| e.to_string())?;
    for (n, k) in keys.iter().enumerate() {
        let f = d.join(format!("{}.reg", n + 1));
        let ok = win::hidden("reg.exe").args(["export", k]).arg(&f).arg("/y").output().is_ok_and(|o| o.status.success());
        if !ok || !f.is_file() {
            return Err(format!("La sauvegarde du registre a échoué ({k}). Rien n'a été supprimé."));
        }
    }
    Ok(Some(d))
}

pub struct Cleaned {
    pub freed: u64,
    pub failed: Vec<String>,
    pub backup: Option<PathBuf>,
}

/// Supprime exactement les éléments cochés.
pub fn clean(s: &Soft, items: &[Item], bin: bool) -> Result<Cleaned, String> {
    let backup = backup(s, items)?;
    if let Some(d) = &s.dir
        && items.iter().any(|i| i.kind == Kind::Dir && same(Path::new(&i.path), d))
    {
        crate::procs::kill(&crate::procs::inside(d));
    }
    let (admin, user): (Vec<Item>, Vec<Item>) = items.iter().cloned().partition(Item::needs_admin);
    for i in &user {
        remove(i, bin);
    }
    if !admin.is_empty() {
        let j = serde_json::to_vec(&(bin, &admin)).map_err(|e| e.to_string())?;
        let hex: String = j.iter().map(|b| format!("{b:02x}")).collect();
        if hex.len() > 30_000 {
            return Err("Trop d'éléments à la fois. Décoches-en une partie.".into());
        }
        // Refus de la demande Windows : les éléments restent, et le bilan le dira.
        let _ = win::elevated(&format!("--nettoyer {hex}"));
    }
    // Le bilan vient de ce qui existe vraiment après coup, pas de ce que chaque étape prétend.
    let gone = |i: &Item| match i.kind {
        Kind::Dir | Kind::File => !Path::new(&i.path).exists(),
        Kind::Key => hive(&i.path).is_some_and(|(r, p)| r.open(p).is_err()),
        Kind::Value => i.path.split_once('|').is_some_and(|(k, v)| {
            hive(k).is_some_and(|(r, p)| r.open(p).map_or(true, |k| k.get_type(v).is_err()))
        }),
    };
    Ok(Cleaned {
        freed: items.iter().filter(|i| gone(i)).map(|i| i.size).sum(),
        failed: items.iter().filter(|i| !gone(i)).map(|i| i.path.clone()).collect(),
        backup,
    })
}

/// Exécuté par l'instance administrateur ; chaque élément repasse par les mêmes barrières.
pub fn run_elevated(hex: &str) -> i32 {
    let b: Option<Vec<u8>> = (0..hex.len() / 2).map(|i| u8::from_str_radix(hex.get(2 * i..2 * i + 2)?, 16).ok()).collect();
    let Some((bin, items)) = b.and_then(|b| serde_json::from_slice::<(bool, Vec<Item>)>(&b).ok()) else { return -1 };
    items.iter().filter(|i| !remove(i, bin)).count() as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(norm("Python 3.12.10 (64-bit)"), "python");
        assert_eq!(norm("Inno Setup version 6.7.3"), "innosetup");
        assert_eq!(norm("Microsoft Visual Studio Code (User)"), "microsoftvisualstudiocode");
        assert!(publisher_names("Brave Software Inc").contains(&"bravesoftware".into()));
    }

    #[test]
    fn commands() {
        assert_eq!(split_command(r#""C:\A B\u.exe" /S _?=x"#), (r"C:\A B\u.exe".into(), "/S _?=x".into()));
        assert_eq!(split_command("MsiExec.exe /X{1}"), ("MsiExec.exe".into(), "/X{1}".into()));
        assert_eq!(split_command("winget uninstall --id x").0, "winget");
        assert_eq!(split_command("%SystemRoot%\\explorer.exe /a").1, "/a");
    }

    #[test]
    fn never_touches_shared_places() {
        let l = env("LOCALAPPDATA");
        let h = env("USERPROFILE");
        for bad in [
            PathBuf::from(r"C:\"), PathBuf::from(r"C:\Windows"), PathBuf::from(r"C:\Windows\System32"), PathBuf::from(r"C:\Users"),
            PathBuf::from(r"D:\"), PathBuf::from(r"D:\Games"), h.clone(), h.join("Documents"), h.join(r"Documents\Obsidian"), h.join("Desktop"),
            h.join("AppData"), l.clone(), l.join("Programs"), l.join("Microsoft"), l.join(r"Microsoft\Edge"), l.join("Packages"),
            l.join("Google"), l.join("Temp"), env("APPDATA"), env("ProgramFiles"), env("ProgramFiles").join("Common Files"),
            env("ProgramData"), env("ProgramData").join("Package Cache"), l.join(r"Foo\..\Microsoft"), PathBuf::from(r"\\serveur\partage\x"),
            PathBuf::from("relatif"),
        ] {
            assert!(!path_ok(&bad), "accepté à tort : {}", bad.display());
        }
        for good in [l.join("Obsidian"), l.join(r"Programs\Canva"), env("ProgramFiles").join("VideoLAN"), h.join(".ollama"), l.join(r"Google\Chrome")] {
            assert!(path_ok(&good), "refusé à tort : {}", good.display());
        }
    }

    #[test]
    fn refuses_a_junction_above_the_target() {
        let b = env("LOCALAPPDATA").join("ConfigmamJonctionTest");
        let _ = std::fs::remove_dir_all(&b);
        let target = b.join("vrai").join("Zorglub");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("precieux.txt"), "x").unwrap();
        let j = b.join("faux");
        assert!(win::hidden("cmd.exe").args(["/c", "mklink", "/J"]).arg(&j).arg(b.join("vrai")).output().unwrap().status.success());
        let by_link = j.join("Zorglub");
        assert!(path_ok(&by_link), "le texte seul ne voit pas la jonction");
        assert!(!no_link(&by_link) && hold_parents(&by_link).is_none());
        let item = |p: &Path| Item { kind: Kind::Dir, path: p.to_string_lossy().into_owned(), size: 0, sure: true };
        assert!(!remove(&item(&by_link), false));
        assert!(target.join("precieux.txt").is_file());
        // Pendant la suppression, le parent ne peut pas être remplacé.
        let held = hold_parents(&target).unwrap();
        assert!(std::fs::rename(b.join("vrai"), b.join("autre")).is_err());
        // Même vidé, il garde un fichier : Windows refuse d'en faire une jonction. Le garde part ensuite tout seul.
        let parent = target.parent().unwrap();
        assert_eq!(std::fs::read_dir(parent).unwrap().count(), 2);
        assert!(std::fs::remove_file(std::fs::read_dir(parent).unwrap().flatten().find(|e| e.path() != target).unwrap().path()).is_err());
        drop(held);
        assert_eq!(std::fs::read_dir(parent).unwrap().count(), 1);
        assert!(remove(&item(&target), false) && !target.exists());
        // La Corbeille passe par le Shell : elle doit marcher aussi avec les parents verrouillés.
        std::fs::create_dir_all(&target).unwrap();
        assert!(remove(&item(&target), true) && !target.exists());
        std::fs::remove_dir(&j).unwrap();
        std::fs::remove_dir_all(&b).unwrap();
    }

    #[test]
    fn registry_fences() {
        for bad in [
            "HKCU\\Software", "HKLM\\Software\\Microsoft", "HKLM\\Software\\Microsoft\\Windows", "HKLM\\SYSTEM\\Setup", "HKCU\\Software\\Classes",
            "HKLM\\Software\\WOW6432Node", "HKLM\\Software\\Policies\\Google", "HKCU\\Software\\Google", "HKCU\\Software\\A\\B\\C",
            "HKLM\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall", "HKLM\\Software\\Microsoft\\Windows\\CurrentVersion\\Run", "HKCR\\x", "HKCU\\Software\\",
        ] {
            assert!(!key_ok(bad), "accepté à tort : {bad}");
        }
        assert!(key_ok("HKCU\\Software\\Obsidian") && key_ok("HKCU\\Software\\Google\\Chrome"));
        assert!(key_ok("HKLM\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\{X}"));
        assert!(!value_ok("HKCU\\Software\\X|y") && value_ok(&format!("HKCU\\{RUN}|Discord")));
    }

    /// À blanc sur la vraie machine : lit tout, ne supprime rien, et vérifie qu'aucun logiciel n'en menace un autre.
    #[test]
    fn dry_run_on_this_machine() {
        let all = list();
        assert!(all.len() > 5);
        println!("{} logiciels, dont {} du Store", all.len(), all.iter().filter(|s| s.is_store()).count());
        let mut dirs = 0;
        for s in all.iter().filter(|s| !s.is_store()) {
            let own = s.dir.clone().filter(|d| dir_is_own(d, s, &all));
            let mut paths: Vec<PathBuf> = candidates(s, &all).into_iter().map(|x| x.0).collect();
            paths.extend(own.clone());
            let mut keys = Vec::new();
            registry_leftovers(s, &all, own.as_deref(), &mut keys);
            dirs += paths.len();
            for p in &paths {
                assert!(path_ok(p));
                for o in all.iter().filter(|o| o.id() != s.id()) {
                    assert!(!o.dir.as_ref().is_some_and(|d| same(d, p) || under(d, p)), "{} toucherait {}", s.name, o.name);
                }
            }
            println!("{} [{}]", s.name, s.dir.as_ref().map_or("-".into(), |d| d.display().to_string() + if own.is_some() { "" } else { " (ignoré)" }));
            for p in paths { println!("    {}", p.display()); }
            for k in keys { println!("    {}", k.path); }
        }
        assert!(dirs > 5);
    }

    /// Cycle réel sur un faux logiciel créé par le test : désinstalleur, restes, sauvegarde, nettoyage.
    #[test]
    fn full_cycle_on_a_fake_app() {
        let tag = format!("Zorglubtest{}", std::process::id());
        let dir = env("LOCALAPPDATA").join("Programs").join(&tag);
        let data = env("APPDATA").join(&tag);
        for d in [&dir, &data] {
            std::fs::create_dir_all(d.join("sous")).unwrap();
            std::fs::write(d.join("sous/x.bin"), vec![0u8; 50_000]).unwrap();
        }
        let sub = format!("{UNINSTALL}\\{tag}");
        let k = CURRENT_USER.create(&sub).unwrap();
        k.set_string("DisplayName", format!("{tag} 1.0")).unwrap();
        k.set_string("InstallLocation", dir.to_string_lossy()).unwrap();
        k.set_string("UninstallString", format!("reg.exe delete \"HKCU\\{sub}\" /f")).unwrap();
        CURRENT_USER.create(format!("Software\\{tag}")).unwrap().set_string("a", "b").unwrap();
        CURRENT_USER.create(RUN).unwrap().set_string(&tag, format!("\"{}\\a.exe\"", dir.display())).unwrap();

        let all = list();
        let s = all.iter().find(|s| s.name.starts_with(&tag)).expect("absent de la liste").clone();
        assert_eq!(measure(&s, &all), (50_000, 50_000));
        assert_eq!(uninstall(&s), Ok(true));
        let rest: Vec<Soft> = all.into_iter().filter(|o| o.id() != s.id()).collect();
        let items = leftovers(&s, &rest);
        let r = clean(&s, &items, false).unwrap();
        let run_left = CURRENT_USER.open(RUN).unwrap().get_string(&tag).is_ok();
        let b = r.backup.clone().expect("pas de sauvegarde");
        let saved = std::fs::read_dir(&b).unwrap().count();
        std::fs::remove_dir_all(&b).unwrap();
        println!("{items:#?}");
        assert_eq!(items.len(), 4, "dossier, données, clé, démarrage");
        assert!(items.iter().all(|i| i.path.contains(&tag)));
        assert!(r.failed.is_empty() && r.freed == 100_000 && saved == 2, "{:?}", r.failed);
        assert!(!dir.exists() && !data.exists() && !run_left && CURRENT_USER.open(format!("Software\\{tag}")).is_err());
    }
}
