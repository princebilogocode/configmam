//! Logiciels installés sur macOS : liste, place occupée, désinstallation simple ou en profondeur.
//!
//! Règle d'or du nettoyage : au moindre doute, on n'y touche pas. Rien n'est supprimé sans avoir été
//! montré, les préférences sont sauvegardées avant, et les fichiers vont à la Corbeille.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::win;

#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    /// Paquet .app complet.
    Bundle(PathBuf),
}

#[derive(Clone, Debug)]
#[allow(dead_code)] // champs communs avec la version Windows, relus par les pages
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
    /// Taille annoncée par l'installateur, en octets (macOS ne la donne pas).
    pub declared: u64,
    /// Noms sous lesquels ce logiciel range ses affaires.
    aliases: Vec<String>,
}

impl Soft {
    pub fn id(&self) -> &str {
        match &self.source {
            Source::Bundle(p) => p.to_str().unwrap_or_default(),
        }
    }
    pub fn is_store(&self) -> bool {
        false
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
            !(v.starts_with(|c: char| c.is_ascii_digit()) || matches!(t.as_str(), "version" | "x64" | "x86" | "64-bit" | "32-bit" | "arm64"))
        })
        .collect::<String>()
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}

/// Trop généraux pour désigner un seul logiciel.
const GENERIC: &[&str] = &[
    "microsoft", "windows", "macos", "apple", "google", "adobe", "intel", "nvidia", "amd", "mozilla", "application",
    "applications", "contents", "macos", "resources", "library", "system", "private", "var", "volumes", "users", "public",
    "commonfiles", "programs", "packages", "temp", "desktop", "documents", "downloads", "app", "apps", "launcher", "update",
    "updater", "setup", "install", "installer", "uninstall", "uninstaller", "bin", "main", "electron", "node", "nodejs", "npm",
    "python", "java", "chrome", "cache", "caches", "data", "config", "software", "service", "services", "runtime", "sdk",
    "tools", "git", "ssh", "docker", "vscode", "steam", "games", "common", "shared", "framework", "frameworks", "helpers",
    "support", "preferences", "containers", "webkit", "httpstorages", "saved", "state", "logs", "launchagents", "local",
    "roaming", "com", "org", "net", "group", "groups", "default", "defaults", "driver", "drivers",
];

fn usable(n: &str) -> bool {
    n.chars().count() >= 3 && !GENERIC.contains(&n)
}

fn publisher_names(p: &str) -> Vec<String> {
    let cut: Vec<&str> = p
        .split([' ', ',', '.'])
        .filter(|w| {
            let w = w.trim_matches('.').to_lowercase();
            !matches!(w.as_str(), "" | "inc" | "llc" | "ltd" | "corp" | "corporation" | "gmbh" | "limited" | "sas" | "pbc" | "co" | "technologies" | "team" | "com" | "org" | "net")
        })
        .collect();
    let mut v = vec![norm(p), norm(&cut.join(" "))];
    v.dedup();
    v.retain(|x| x.chars().count() >= 3);
    v
}

// ---------------------------------------------------------------- commandes

/// Sépare le programme de ses arguments (utilisé par le portage Windows).
#[allow(dead_code)]
pub fn split_command(c: &str) -> (String, String) {
    let c = c.trim();
    if let Some(r) = c.strip_prefix('"') {
        let (a, b) = r.split_once('"').unwrap_or((r, ""));
        return (a.to_owned(), b.trim().to_owned());
    }
    let (a, b) = c.split_once(' ').unwrap_or((c, ""));
    (a.to_owned(), b.trim().to_owned())
}

// ---------------------------------------------------------------- liste

fn plist_dict(path: &Path) -> Option<plist::Dictionary> {
    plist::Value::from_file(path).ok()?.into_dictionary()
}

fn sval(d: &plist::Dictionary, k: &str) -> String {
    d.get(k).and_then(|v| v.as_string()).map(str::trim).unwrap_or_default().to_owned()
}

fn date8(t: SystemTime) -> String {
    let secs = t.duration_since(UNIX_EPOCH).map(|d| d.as_secs() as libc::time_t).unwrap_or(0);
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: structure initialisée, pointeur valide.
    unsafe { libc::localtime_r(&secs, &mut tm) };
    format!("{:04}{:02}{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday)
}

fn icon_path(bundle: &Path, d: &plist::Dictionary) -> Option<PathBuf> {
    let res = bundle.join("Contents/Resources");
    if let Some(name) = d.get("CFBundleIconFile").and_then(|v| v.as_string()) {
        let name = name.trim();
        let mut p = res.join(name);
        if p.extension().is_none() {
            p.set_extension("icns");
        }
        if p.is_file() {
            return Some(p);
        }
    }
    std::fs::read_dir(&res)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("icns")))
}

fn app_from_bundle(bundle: &Path, out: &mut Vec<Soft>) {
    let Some(d) = plist_dict(&bundle.join("Contents/Info.plist")) else { return };
    let id = sval(&d, "CFBundleIdentifier");
    if id.starts_with("com.apple.") {
        return;
    }
    let stem = bundle.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let name = {
        let a = sval(&d, "CFBundleDisplayName");
        let b = sval(&d, "CFBundleName");
        let c = sval(&d, "CFBundleExecutable");
        [a, b, c].into_iter().find(|x| !x.is_empty()).unwrap_or(stem.clone())
    };
    let version = {
        let a = sval(&d, "CFBundleShortVersionString");
        let b = sval(&d, "CFBundleVersion");
        [a, b].into_iter().find(|x| !x.is_empty()).unwrap_or_default()
    };
    let mut aliases = vec![norm(&name), norm(&stem), norm(&id)];
    if let Some(last) = id.rsplit('.').next() {
        aliases.push(norm(last));
    }
    if let Some(second) = id.split('.').nth(1) {
        aliases.push(norm(second));
    }
    aliases.sort();
    aliases.dedup();
    aliases.retain(|a| usable(a));
    // Certaines applications gardent une date de 1980 (celle de l'image d'origine) : on n'affiche rien.
    let date = bundle
        .metadata()
        .and_then(|m| m.modified())
        .ok()
        .filter(|t| t.duration_since(UNIX_EPOCH).is_ok_and(|d| d.as_secs() >= 946_684_800))
        .map(date8)
        .unwrap_or_default();
    out.push(Soft {
        name,
        publisher: id,
        version,
        date,
        source: Source::Bundle(bundle.to_owned()),
        dir: Some(bundle.to_owned()),
        icon: icon_path(bundle, &d).map(Arc::new),
        command: String::new(),
        quiet: None,
        msi: None,
        declared: 0,
        aliases,
    });
}

fn scan_dir(dir: &Path, depth: u8, out: &mut Vec<Soft>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        let Ok(m) = e.metadata() else { continue };
        if !m.is_dir() {
            continue;
        }
        if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("app")) {
            app_from_bundle(&p, out);
        } else if depth < 2 && !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')) {
            scan_dir(&p, depth + 1, out);
        }
    }
}

/// Applications des dossiers /Applications et ~/Applications.
pub fn list() -> Vec<Soft> {
    let mut v = Vec::with_capacity(120);
    scan_dir(Path::new("/Applications"), 0, &mut v);
    scan_dir(&win::home().join("Applications"), 0, &mut v);
    #[cfg(debug_assertions)]
    v.retain(|s| crate::essai::visible(&s.name));
    v.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    v.dedup_by(|a, b| a.id() == b.id() || (a.name == b.name && a.version == b.version));
    v
}

// ---------------------------------------------------------------- taille

/// Taille réelle d'un dossier, sans suivre les liens.
pub fn dir_size(p: &Path) -> u64 {
    let mut total = 0;
    let mut stack = vec![p.to_owned()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let Ok(m) = e.path().symlink_metadata() else { continue };
            if m.file_type().is_symlink() {
                continue;
            }
            if m.is_dir() {
                stack.push(e.path());
            } else {
                total += m.len();
            }
        }
    }
    total
}

fn home() -> PathBuf {
    win::home()
}

fn allowed_roots() -> Vec<PathBuf> {
    let h = home();
    vec![
        h.join("Library/Application Support"),
        h.join("Library/Caches"),
        h.join("Library/Preferences"),
        h.join("Library/Containers"),
        h.join("Library/Group Containers"),
        h.join("Library/Saved Application State"),
        h.join("Library/Logs"),
        h.join("Library/WebKit"),
        h.join("Library/HTTPStorages"),
        h.join("Library/LaunchAgents"),
        h.join(".config"),
        h.join(".local/share"),
        h.join(".cache"),
    ]
}

fn under(p: &Path, dir: &Path) -> bool {
    p.starts_with(dir) && p != dir
}

fn low(p: &Path) -> String {
    p.to_string_lossy().to_lowercase()
}

fn same(a: &Path, b: &Path) -> bool {
    low(a) == low(b)
}

/// Noms universels qu'on ne supprime jamais en bloc.
const NEVER: &[&str] = &[
    "microsoft", "google", "apple", "adobe", "mozilla", "common files", "packages", "application support", "caches",
    "preferences", "containers", "group containers", "saved application state", "launchagents", "logs", "webkit", "httpstorages",
];

/// Barrière absolue, revérifiée par l'instance administrateur : jamais une racine, jamais un dossier système,
/// jamais un dossier partagé.
pub fn path_ok(p: &Path) -> bool {
    if !p.is_absolute() || p.components().any(|c| matches!(c, Component::ParentDir | Component::CurDir)) {
        return false;
    }
    let h = home();
    if p == Path::new("/") || p == h || p == Path::new("/System") || p == Path::new("/usr") || p == Path::new("/bin") || p == Path::new("/Library") {
        return false;
    }
    let name = p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    if NEVER.contains(&name.as_str()) {
        return false;
    }
    // Applications : un paquet .app directement dans /Applications ou ~/Applications.
    for root in [PathBuf::from("/Applications"), h.join("Applications")] {
        if p != root && under(p, &root) {
            return p.extension().is_some_and(|e| e.eq_ignore_ascii_case("app")) && p.parent() == Some(root.as_path());
        }
    }
    // Données personnelles : seulement dans les dossiers connus de ~/Library ou les dossiers cachés standard.
    if under(p, &h.join("Library")) {
        let roots = allowed_roots();
        let inside = roots.iter().any(|r| under(p, r) || same(p, r));
        if !inside {
            return false;
        }
        // Jamais le dossier connu lui-même, ni un dossier sous la racine d'une autre application.
        if roots.iter().any(|r| same(p, r)) {
            return false;
        }
        // Un sous-dossier direct doit porter un nom reconnaissable ; les fichiers de préférences sont admis.
        let direct = roots.iter().any(|r| p.parent() == Some(r.as_path()));
        if direct {
            let ok = matches!(name.rsplit_once('.').map(|x| x.1), Some("plist") | Some("savedstate")) || usable(&norm(&name));
            return ok;
        }
        return true;
    }
    for root in allowed_roots().into_iter().filter(|r| !r.starts_with(h.join("Library"))) {
        if p != root && under(p, &root) {
            let direct = p.parent() == Some(root.as_path());
            return if direct { usable(&norm(&name)) } else { true };
        }
    }
    false
}

/// Aucun élément du chemin n'est un lien symbolique.
fn no_link(p: &Path) -> bool {
    p.ancestors().filter(|a| a.parent().is_some()).all(|a| a.symlink_metadata().map_or(true, |m| !m.file_type().is_symlink()))
}

fn file_name_norm(p: &Path) -> String {
    let n = p.file_name().unwrap_or_default().to_string_lossy();
    let n = n.strip_suffix(".plist").or_else(|| n.strip_suffix(".savedState")).unwrap_or(&n);
    norm(n)
}

/// Le dossier est-il réservé à ce logiciel ?
fn dir_is_own(d: &Path, s: &Soft, all: &[Soft]) -> bool {
    path_ok(d)
        && no_link(d)
        && !std::env::current_exe().is_ok_and(|e| under(&e, d) && !s.is_self())
        && !all.iter().any(|o| o.id() != s.id() && o.dir.as_ref().is_some_and(|x| same(x, d) || under(x, d) || under(d, x)))
}

type Subdirs = Arc<Vec<(PathBuf, String)>>;
static SUBDIRS: std::sync::Mutex<Option<HashMap<PathBuf, Subdirs>>> = std::sync::Mutex::new(None);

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
            .filter_map(|e| {
                let m = e.path().symlink_metadata().ok()?;
                if m.file_type().is_symlink() {
                    return None;
                }
                Some((e.path(), file_name_norm(&e.path())))
            })
            .collect(),
    );
    m.insert(p.to_owned(), v.clone());
    v
}

fn forget_subdirs() {
    *SUBDIRS.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Noms qu'aucun autre logiciel installé n'utilise.
fn unique_aliases(s: &Soft, all: &[Soft]) -> Vec<String> {
    s.aliases
        .iter()
        .filter(|a| !all.iter().any(|o| o.id() != s.id() && (o.aliases.contains(a) || norm(&o.name) == **a)))
        .cloned()
        .collect()
}

/// Fabricants déduits de l'identifiant « com.editeur.produit » : sert seulement à descendre dans
/// Application Support/Editeur/Produit, jamais à proposer le dossier de l'éditeur lui-même.
fn vendor_names(s: &Soft) -> Vec<String> {
    let Source::Bundle(_) = &s.source;
    let mut v: Vec<String> = s.publisher.split('.').filter_map(|p| {
        let n = norm(p);
        (n.chars().count() >= 3).then_some(n)
    }).collect();
    v.sort();
    v.dedup();
    v
}

/// Dossiers de données plausibles, avec leur degré de certitude.
fn candidates(s: &Soft, all: &[Soft]) -> Vec<(PathBuf, bool)> {
    let names = unique_aliases(s, all);
    let full = norm(&s.name);
    let mut out: Vec<(PathBuf, bool)> = Vec::new();
    if names.is_empty() {
        return out;
    }
    let makers = publisher_names(&s.publisher);
    let vendors = vendor_names(s);
    for root in allowed_roots() {
        for (path, n) in subdirs(&root).iter() {
            if names.contains(n) {
                out.push((path.clone(), true));
                continue;
            }
            // Éditeur\Produit, par exemple Google/Chrome ou Microsoft/Word.
            if (vendors.contains(n) || makers.contains(n)) && n.chars().count() >= 3 {
                for (c, k) in subdirs(path).iter() {
                    if names.contains(k) && usable(k) {
                        out.push((c.clone(), true));
                    }
                }
            } else if n.chars().count() >= 3 {
                let short = full.strip_prefix(n.as_str()).unwrap_or(&full);
                if short != full && names.iter().any(|x| x == short) {
                    for (c, k) in subdirs(path).iter() {
                        if k == short && usable(k) {
                            out.push((c.clone(), true));
                        }
                    }
                }
            }
        }
    }
    out.retain(|(p, _)| {
        path_ok(p) && no_link(p)
            && !all.iter().any(|o| o.id() != s.id() && o.dir.as_ref().is_some_and(|d| same(d, p) || under(d, p) || under(p, d)))
            && !std::env::current_exe().is_ok_and(|e| under(&e, p))
    });
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out.dedup_by(|a, b| a.0 == b.0);
    out
}

/// (programme, données personnelles) en octets.
pub fn measure(s: &Soft, all: &[Soft]) -> (u64, u64) {
    let own = s.dir.as_ref().filter(|d| dir_is_own(d, s, all));
    let program = own.map_or(0, |d| dir_size(d));
    let data = candidates(s, all)
        .into_iter()
        .filter(|(p, sure)| *sure && own.is_none_or(|d| !under(p, d) && !same(p, d) && !under(d, p)))
        .map(|(p, _)| dir_size(&p))
        .sum();
    (program, data)
}

// ---------------------------------------------------------------- restes

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub enum Kind {
    Dir,
    File,
    Key,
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
    /// Vrai si l'élément est hors du dossier personnel et demandera une autorisation.
    pub fn needs_admin(&self) -> bool {
        let p = Path::new(&self.path);
        !p.starts_with(home())
    }
}

/// Tout ce qui reste d'un logiciel, à montrer avant de supprimer quoi que ce soit.
pub fn leftovers(s: &Soft, all: &[Soft]) -> Vec<Item> {
    forget_subdirs();
    let own = s.dir.clone().filter(|d| dir_is_own(d, s, all));
    let mut dirs: Vec<(PathBuf, bool)> = own.iter().filter(|d| d.is_dir()).map(|d| (d.clone(), true)).collect();
    dirs.extend(candidates(s, all));
    let mut seen = HashSet::new();
    dirs.retain(|(p, _)| seen.insert(low(p)));
    let tops: Vec<PathBuf> = dirs.iter().map(|d| d.0.clone()).collect();
    dirs.retain(|(p, _)| !tops.iter().any(|t| under(p, t)));
    let out: Vec<Item> = dirs
        .into_iter()
        .map(|(p, sure)| {
            let dir = p.is_dir();
            let size = if dir { dir_size(&p) } else { p.metadata().map_or(0, |m| m.len()) };
            Item { kind: if dir { Kind::Dir } else { Kind::File }, size, path: p.to_string_lossy().into_owned(), sure }
        })
        .collect();
    out
}

// ---------------------------------------------------------------- actions

pub fn still_there(s: &Soft) -> bool {
    match &s.source {
        Source::Bundle(p) => p.exists(),
    }
}

/// Met un élément à la Corbeille du compte, sans écraser un homonyme.
fn recycle(p: &Path) -> bool {
    let home = home();
    let trash = home.join(".Trash");
    if std::fs::create_dir_all(&trash).is_err() {
        return false;
    }
    let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let (stem, ext) = match p.extension() {
        Some(e) => (p.file_stem().unwrap_or_default().to_string_lossy().into_owned(), format!(".{}", e.to_string_lossy())),
        None => (name.clone(), String::new()),
    };
    let mut to = trash.join(&name);
    let mut n = 2;
    while to.exists() {
        to = trash.join(format!("{stem} {n}{ext}"));
        n += 1;
    }
    if std::fs::rename(p, &to).is_err() {
        return false;
    }
    // Lancé en administrateur, l'élément appartient à root : on le rend au compte pour qu'il puisse vider la Corbeille.
    if unsafe { libc::geteuid() } == 0 {
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::MetadataExt;
        // SAFETY: chemin et propriétaire valides ; un échec est sans conséquence.
        unsafe {
            if let Ok(m) = std::fs::metadata(&home)
                && let Ok(c) = std::ffi::CString::new(to.as_os_str().as_bytes())
            {
                let _ = libc::chown(c.as_ptr(), m.uid(), m.gid());
            }
        }
    }
    true
}

fn still(p: &Path) -> bool {
    p.symlink_metadata().is_ok()
}

fn remove(i: &Item, bin: bool) -> bool {
    match i.kind {
        Kind::Dir | Kind::File => {
            let p = Path::new(&i.path);
            if !path_ok(p) || !no_link(p) {
                return false;
            }
            let Ok(m) = p.symlink_metadata() else { return true };
            if m.file_type().is_symlink() {
                return false;
            }
            if bin {
                recycle(p)
            } else if m.is_dir() {
                std::fs::remove_dir_all(p).is_ok()
            } else {
                std::fs::remove_file(p).is_ok()
            }
        }
        Kind::Key | Kind::Value => true,
    }
}

/// Lance le désinstalleur : sur macOS, le paquet va à la Corbeille.
pub fn uninstall(s: &Soft) -> Result<bool, String> {
    let Source::Bundle(p) = &s.source;
    if !p.exists() {
        return Ok(true);
    }
    if !path_ok(p) {
        return Err("Ce paquet est dans un dossier protégé.".into());
    }
    if recycle(p) && !p.exists() {
        return Ok(true);
    }
    // Le dossier Applications n'est pas toujours modifiable par le compte : on demande l'autorisation.
    let item = Item { kind: Kind::Dir, path: p.to_string_lossy().into_owned(), size: 0, sure: true };
    let j = serde_json::to_vec(&(true, vec![item])).map_err(|e| e.to_string())?;
    let hex: String = j.iter().map(|b| format!("{b:02x}")).collect();
    let _ = win::elevated(&format!("--nettoyer {hex}"));
    for _ in 0..20 {
        if !p.exists() {
            return Ok(true);
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    Ok(false)
}

pub fn backup_dir() -> PathBuf {
    win::app_data().join("sauvegardes")
}

/// Copie les préférences et agents de démarrage avant de les retirer.
fn backup(s: &Soft, items: &[Item]) -> Result<Option<PathBuf>, String> {
    let mut files: Vec<&Path> = items
        .iter()
        .filter(|i| i.kind == Kind::File && i.path.ends_with(".plist"))
        .map(|i| Path::new(&i.path))
        .collect();
    if files.is_empty() {
        return Ok(None);
    }
    let t = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let dir = backup_dir().join(format!("{}-{t}", norm(&s.name)));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    files.sort();
    for (n, f) in files.iter().enumerate() {
        let to = dir.join(format!("{n}-{}", f.file_name().unwrap_or_default().to_string_lossy()));
        std::fs::copy(f, &to).map_err(|e| format!("La sauvegarde de {} a échoué ({e}). Rien n'a été supprimé.", f.display()))?;
    }
    Ok(Some(dir))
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
    for i in items {
        remove(i, bin);
    }
    // Ce qui n'a pas pu être retiré hors du dossier personnel passe par l'instance administrateur.
    let failed_system: Vec<Item> = items.iter().filter(|i| i.needs_admin() && still(Path::new(&i.path))).cloned().collect();
    if !failed_system.is_empty() {
        let j = serde_json::to_vec(&(bin, &failed_system)).map_err(|e| e.to_string())?;
        let hex: String = j.iter().map(|b| format!("{b:02x}")).collect();
        if hex.len() > 30_000 {
            return Err("Trop d'éléments à la fois. Décoches-en une partie.".into());
        }
        let _ = win::elevated(&format!("--nettoyer {hex}"));
    }
    let gone = |i: &Item| match i.kind {
        Kind::Dir | Kind::File => !Path::new(&i.path).exists(),
        Kind::Key | Kind::Value => true,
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
        assert_eq!(norm("Google Chrome"), "googlechrome");
        assert!(publisher_names("Brave Software Inc").contains(&"bravesoftware".into()));
    }

    #[test]
    fn refuses_shared_places() {
        let h = home();
        for bad in [
            PathBuf::from("/"), PathBuf::from("/Applications"), PathBuf::from("/Applications/Google"), PathBuf::from("/System"),
            PathBuf::from("/System/Applications/Calculator.app"), h.clone(), h.join("Documents"), h.join("Desktop"),
            h.join("Library"), h.join("Library/Application Support"), h.join("Library/Caches"), h.join("Library/Preferences"),
            h.join("Library/Application Support/Google"), h.join("Library/Application Support/Microsoft"), h.join("Downloads/x"),
            PathBuf::from("relatif"), PathBuf::from("/tmp/x"),
        ] {
            assert!(!path_ok(&bad), "accepté à tort : {}", bad.display());
        }
        for good in [
            PathBuf::from("/Applications/Foo.app"),
            h.join("Applications/Bar.app"),
            h.join("Library/Application Support/Obsidian"),
            h.join("Library/Caches/com.example.app"),
            h.join("Library/Preferences/com.example.app.plist"),
            h.join("Library/LaunchAgents/com.example.agent.plist"),
            h.join(".config/obsidian"),
        ] {
            assert!(path_ok(&good), "refusé à tort : {}", good.display());
        }
    }

    #[test]
    fn reads_this_mac() {
        let all = list();
        println!("{} applications", all.len());
        for s in all.iter().take(5) {
            let (a, b) = measure(s, &all);
            println!("{} | {} | {} | {} | {} | {}", s.name, s.publisher, s.version, s.dir.as_ref().map_or("-".into(), |d| d.display().to_string()), a, b);
            for (p, _) in candidates(s, &all) {
                assert!(path_ok(&p), "candidat refusé : {}", p.display());
            }
        }
    }

    /// Cycle réel sur un faux logiciel, seulement quand HOME pointe vers un dossier d'essai.
    /// Usage : CONFIGMAM_TEST_HOME=/chemin HOME=/chemin cargo test mac_clean_cycle -- --nocapture
    #[test]
    fn mac_clean_cycle() {
        let Some(h) = std::env::var_os("CONFIGMAM_TEST_HOME") else { return };
        let root = PathBuf::from(&h);
        assert_eq!(root, home(), "HOME doit être le dossier d'essai");
        let tag = "Zorglubtest";
        let app = root.join("Applications").join(format!("{tag}.app"));
        let _ = std::fs::remove_dir_all(&app);
        let contents = app.join("Contents");
        std::fs::create_dir_all(contents.join("MacOS")).unwrap();
        std::fs::write(
            contents.join("Info.plist"),
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?><!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\"><plist version=\"1.0\"><dict><key>CFBundleName</key><string>{tag} 1.0</string><key>CFBundleIdentifier</key><string>com.example.zorglub</string><key>CFBundleExecutable</key><string>{tag}</string><key>CFBundleShortVersionString</key><string>1.0</string></dict></plist>"
            ),
        )
        .unwrap();
        std::fs::write(contents.join("MacOS").join(tag), b"#!/bin/sh\n").unwrap();
        let data = root.join("Library/Application Support").join(tag);
        let cache = root.join("Library/Caches").join("com.example.zorglub");
        let pref = root.join("Library/Preferences").join("com.example.zorglub.plist");
        let agent = root.join("Library/LaunchAgents").join("com.example.zorglub.plist");
        for d in [&data, &cache] {
            std::fs::create_dir_all(d.join("sous")).unwrap();
            std::fs::write(d.join("sous/x.bin"), vec![0u8; 50_000]).unwrap();
        }
        std::fs::create_dir_all(pref.parent().unwrap()).unwrap();
        std::fs::write(&pref, b"<plist><dict></dict></plist>").unwrap();
        std::fs::create_dir_all(agent.parent().unwrap()).unwrap();
        std::fs::write(&agent, b"<plist><dict><key>Label</key><string>com.example.zorglub</string><key>RunAtLoad</key><true/></dict></plist>").unwrap();

        let mut v = Vec::new();
        app_from_bundle(&app, &mut v);
        let s = v.into_iter().next().unwrap();
        let all = vec![s.clone()];
        let (program, personal) = measure(&s, &all);
        assert!(program > 0 && personal > 0, "{program} {personal}");
        assert_eq!(uninstall(&s), Ok(true));
        assert!(!app.exists());
        let items = leftovers(&s, &[]);
        for i in &items {
            assert!(path_ok(Path::new(&i.path)), "{:?}", i);
        }
        let r = clean(&s, &items, true).unwrap();
        assert!(r.failed.is_empty(), "{:?}", r.failed);
        assert!(r.backup.is_some() && r.freed > 0);
        assert!(!data.exists() && !cache.exists() && !pref.exists() && !agent.exists());
        // Les éléments sont dans la Corbeille du dossier d'essai.
        let trash = root.join(".Trash");
        assert!(trash.read_dir().unwrap().count() >= 3);
    }
}
