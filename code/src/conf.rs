//! Dossiers, réglages et confiance accordée à un projet.
//!
//! Trois fichiers, du plus général au plus précis : `~/.cstudio/settings.json`, puis `.cstudio/settings.json` et
//! `.cstudio/settings.local.json` dans le projet. Ceux du projet viennent peut-être d'un inconnu : tant que le dossier
//! n'est pas déclaré sûr, rien de ce qu'ils lancent ou autorisent ne compte.

use serde_json::{Map, Value, json};
use std::path::{Component, Path, PathBuf};

pub fn home() -> PathBuf {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map_or_else(|| ".".into(), PathBuf::from)
}
/// Le dossier de l'outil.
pub fn dir() -> PathBuf {
    if cfg!(test) {
        return std::env::temp_dir().join(format!("cscode-essais-{}", std::process::id()));
    }
    std::env::var_os("CSCODE_DOSSIER").map_or_else(|| home().join(".cstudio"), PathBuf::from)
}

/// Une seule fenêtre à la fois relit puis réécrit nos fichiers, sinon l'une efface ce que l'autre vient de noter.
pub(crate) fn alone() -> Option<std::fs::File> {
    let _ = std::fs::create_dir_all(dir());
    let f = std::fs::File::create(dir().join(".verrou")).ok()?;
    f.lock().ok()?;
    Some(f)
}
pub fn read_json(p: &Path) -> Option<Value> {
    let t = std::fs::read_to_string(p).ok()?;
    serde_json::from_str(t.trim_start_matches('\u{feff}')).ok()
}
/// Un fichier de réglages. Absent ou vide : rien. Illisible : on ne l'écrase pas.
fn read_object(p: &Path) -> Result<Value, String> {
    let bad = |why: &str| format!("{} {why} : corrige-le d'abord.", p.display());
    let b = match std::fs::read(p) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(json!({})),
        Err(e) => return Err(format!("{} : {e}", p.display())),
    };
    let t = String::from_utf8(b).map_err(|_| bad("n'est pas en UTF-8"))?;
    let t = t.trim_start_matches('\u{feff}');
    if t.trim().is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_str(t).ok().filter(Value::is_object).ok_or_else(|| bad("n'est pas du JSON valide"))
}
/// Écrit à côté puis remplace : une coupure ne laisse jamais un fichier à moitié écrit.
pub fn write(p: &Path, b: &[u8]) -> std::io::Result<()> {
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let tmp = p.with_file_name(format!("{}.{}-{}.tmp", p.file_name().unwrap_or_default().to_string_lossy(), std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    #[cfg(not(unix))]
    std::fs::write(&tmp, b)?;
    // Un fichier que l'utilisateur a réservé à lui seul le reste, copie temporaire comprise.
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let old = p.metadata().ok().map(|m| m.permissions());
        std::fs::OpenOptions::new().write(true).create_new(true).mode(old.as_ref().map_or(0o666, |o| o.mode() & 0o777)).open(&tmp)?.write_all(b)?;
        if let Some(o) = old {
            std::fs::set_permissions(&tmp, o)?;
        }
    }
    std::fs::rename(&tmp, p).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// Chemin sans « . » ni « .. », sans toucher au disque.
pub fn tidy(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !matches!(out.components().next_back(), None | Some(Component::RootDir | Component::Prefix(_))) {
                    out.pop();
                }
            }
            c => out.push(c),
        }
    }
    out
}
/// Un chemin tel que l'écrivent les modèles et Git Bash : `~/x`, `/c/x`, `C:\x`, `x/y`.
pub fn resolve(cwd: &Path, t: &str) -> PathBuf {
    let t = t.trim().trim_matches('"');
    if t == "~" || t.starts_with("~/") || t.starts_with("~\\") {
        return tidy(&home().join(t[1..].trim_start_matches(['/', '\\'])));
    }
    #[cfg(windows)]
    {
        let b = t.as_bytes();
        if b.len() >= 2 && b[0] == b'/' && b[1].is_ascii_alphabetic() && (b.len() == 2 || b[2] == b'/') {
            return tidy(Path::new(&format!("{}:\\{}", b[1] as char, t.get(3..).unwrap_or(""))));
        }
    }
    // « C:x » dépendrait du dossier courant de ce disque : lu depuis sa racine, donc hors du projet.
    #[cfg(windows)]
    if t.as_bytes().get(1) == Some(&b':') && t.as_bytes()[0].is_ascii_alphabetic() && !matches!(t.as_bytes().get(2), Some(b'/' | b'\\')) {
        return tidy(Path::new(&format!("{}\\{}", &t[..2], &t[2..])));
    }
    tidy(&cwd.join(t))
}
/// `\\?\C:\x` devient `C:\x`.
pub fn plain(p: PathBuf) -> PathBuf {
    match p.to_str().and_then(|t| t.strip_prefix(r"\\?\")) {
        Some(t) if !t.starts_with("UNC") => PathBuf::from(t),
        _ => p,
    }
}
/// Le vrai chemin, liens suivis. Pour un fichier à créer, celui de son dossier.
pub fn real(p: &Path) -> PathBuf {
    // Un lien peut mener à une autre machine : la suivre serait déjà la contacter.
    if cfg!(windows) {
        if remote(p) {
            return p.to_path_buf();
        }
        if let Some(to) = p.ancestors().find_map(|a| std::fs::read_link(a).ok().filter(|t| remote(t))) {
            return to;
        }
    }
    let mut tail = vec![];
    let mut at = p.to_path_buf();
    loop {
        if let Ok(r) = at.canonicalize() {
            return tail.iter().rev().fold(plain(r), |a, b| a.join(b));
        }
        match (at.file_name().map(|n| n.to_owned()), at.parent()) {
            (Some(n), Some(up)) => {
                tail.push(n);
                at = up.to_path_buf();
            }
            _ => return p.to_path_buf(),
        }
    }
}
/// Une adresse réseau : la toucher enverrait à une autre machine l'identité de l'utilisateur.
pub fn remote(p: &Path) -> bool {
    let t = p.to_string_lossy();
    let disk = t.strip_prefix(r"\\?\").is_some_and(|r| r.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) && r.as_bytes().get(1) == Some(&b':'));
    cfg!(windows) && t.chars().take(2).filter(|c| matches!(c, '/' | '\\')).count() == 2 && !disk
}
pub fn within(p: &Path, root: &Path) -> bool {
    if cfg!(any(windows, target_os = "macos")) {
        let low = |p: &Path| PathBuf::from(p.to_string_lossy().to_lowercase());
        return low(p).starts_with(low(root));
    }
    p.starts_with(root)
}
/// Nom court pour l'affichage : relatif au dossier s'il est dedans, avec des barres obliques.
pub fn short(p: &Path, cwd: &Path) -> String {
    let t = if within(p, cwd) { p.components().skip(cwd.components().count()).collect::<PathBuf>() } else { p.to_path_buf() };
    let t = t.to_string_lossy();
    if t.is_empty() { ".".into() } else if cfg!(windows) { t.replace('\\', "/") } else { t.into_owned() }
}
pub fn tilde(p: &Path) -> String {
    let h = home();
    if within(p, &h) && p != h { format!("~{}{}", std::path::MAIN_SEPARATOR, p.components().skip(h.components().count()).collect::<PathBuf>().display()) } else { p.display().to_string() }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Scope {
    User,
    Project,
    Local,
}

#[derive(Clone, Default)]
pub struct Conf {
    pub cwd: PathBuf,
    /// Racine du dépôt Git, ou le dossier lui-même.
    pub root: PathBuf,
    pub user: Value,
    pub project: Value,
    pub local: Value,
    pub trusted: bool,
    /// Fichiers de réglages illisibles : leurs interdictions ne s'appliquent pas, il faut le dire.
    pub broken: Vec<PathBuf>,
    /// Ce qui vient de la ligne de commande : réglages de cette session, plus forts que les fichiers.
    pub flags: Value,
    /// Réglages imposés par la personne qui administre ce PC : plus forts que tout le reste.
    pub managed: Value,
    /// Fichier imposé mais illisible : mieux vaut ne rien faire que l'ignorer.
    pub refused: Option<String>,
}
/// Là où seul un administrateur peut écrire.
pub fn managed_file() -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(r"C:\Program Files\CStudio\reglages-imposes.json")
    } else if cfg!(target_os = "macos") {
        PathBuf::from("/Library/Application Support/CStudio/reglages-imposes.json")
    } else {
        PathBuf::from("/etc/cstudio/reglages-imposes.json")
    }
}
impl Conf {
    pub fn load(cwd: &Path) -> Conf {
        let cwd = plain(cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf()));
        // Le dossier personnel n'est pas un projet, même s'il contient un « .git ».
        let root = cwd.ancestors().take_while(|p| **p != *home()).find(|p| p.join(".git").exists()).unwrap_or(&cwd).to_path_buf();
        let mut c = Conf { root, cwd, ..Default::default() };
        c.reload();
        c
    }
    pub fn reload(&mut self) {
        let mut bad = vec![];
        let mut at = |s| {
            let p = self.file(s);
            read_object(&p).unwrap_or_else(|_| {
                bad.push(p);
                json!({})
            })
        };
        (self.user, self.project, self.local) = (at(Scope::User), at(Scope::Project), at(Scope::Local));
        self.broken = bad;
        if !cfg!(test) {
            (self.managed, self.refused) = match read_object(&managed_file()) {
                Ok(v) => (v, None),
                Err(e) => (json!({}), Some(format!("Réglages imposés illisibles : {e}. Préviens la personne qui administre ce PC."))),
            };
        }
        // La confiance vaut pour les réglages que l'utilisateur a vus : changés par quelqu'un d'autre, on redemande.
        let v = state();
        let seen = v["accepted"][self.root.display().to_string()].as_str().unwrap_or("");
        self.trusted = v["trusted"].as_array().into_iter().flatten().filter_map(Value::as_str).any(|t| within(&self.cwd, Path::new(t))) && (self.brings().is_empty() || seen == self.print());
    }
    fn print(&self) -> String {
        format!("{}{}{}", self.project, self.local, crate::skills::brought(self).join("\n"))
    }
    fn accept(&self) {
        remember(|v| {
            if !v["accepted"].is_object() {
                v["accepted"] = json!({});
            }
            v["accepted"][self.root.display().to_string()] = self.print().into();
        });
    }
    /// Ce que les réglages du projet changeraient, en clair.
    pub fn brings(&self) -> Vec<String> {
        let mut l = vec![];
        for v in [&self.project, &self.local] {
            for (k, x) in v.as_object().into_iter().flatten() {
                match k.as_str() {
                    "hooks" => {
                        for (event, g) in x.as_object().into_iter().flatten() {
                            l.extend(g.as_array().into_iter().flatten().flat_map(|g| g["hooks"].as_array().into_iter().flatten()).map(|h| format!("Lance à {event} : {}", crate::skills::hook_line(h))));
                        }
                    }
                    "permissions" => {
                        for (n, r) in x.as_object().into_iter().flatten().filter(|(n, _)| *n != "deny" && *n != "ask") {
                            let what = match n.as_str() { "allow" => "Permet sans demander", "additionalDirectories" => "Ouvre aussi le dossier", n => n };
                            l.extend(r.as_array().cloned().unwrap_or_else(|| vec![r.clone()]).iter().map(|r| format!("{what} : {}", r.as_str().map_or_else(|| r.to_string(), str::to_owned))));
                        }
                    }
                    "env" => l.extend(x.as_object().into_iter().flatten().map(|(k, v)| format!("Donne aux commandes {k}={}", v.as_str().unwrap_or("")))),
                    "statusLine" => l.push(format!("Lance pour la ligne d'état : {}", x["command"].as_str().or(x.as_str()).unwrap_or("?"))),
                    _ => l.push(format!("Règle {k} : {x}")),
                }
            }
        }
        l.extend(crate::skills::brought(self));
        l
    }
    pub fn file(&self, s: Scope) -> PathBuf {
        match s {
            Scope::User => dir().join("settings.json"),
            Scope::Project => self.root.join(".cstudio/settings.json"),
            Scope::Local => self.root.join(".cstudio/settings.local.json"),
        }
    }
    /// Les réglages en vigueur, du plus précis au plus général.
    pub fn layers(&self) -> Vec<&Value> {
        if self.trusted { vec![&self.managed, &self.flags, &self.local, &self.project, &self.user] } else { vec![&self.managed, &self.flags, &self.user] }
    }
    /// Seules les règles imposées comptent : `allowManagedPermissionRulesOnly`, `allowManagedHooksOnly`.
    pub fn only(&self, what: &str) -> bool {
        self.managed[what] == true
    }
    /// Un mode fermé à tous les niveaux où l'on peut le demander.
    pub fn closed(&self, m: crate::perm::Mode) -> bool {
        let k = match m {
            crate::perm::Mode::Free => "disableBypassPermissionsMode",
            crate::perm::Mode::Auto => "disableAutoMode",
            _ => return false,
        };
        self.layers().iter().any(|v| v["permissions"][k] == "disable" || v[k] == "disable")
    }
    /// Un serveur MCP que les réglages imposés laissent passer.
    pub fn server_ok(&self, name: &str) -> bool {
        let has = |k: &str| self.managed[k].as_array().map(|l| l.iter().any(|x| x == name || x["serverName"] == name));
        has("deniedMcpServers") != Some(true) && has("allowedMcpServers") != Some(false)
    }
    pub fn get(&self, key: &str) -> Value {
        self.layers().iter().map(|v| v[key].clone()).find(|v| !v.is_null()).unwrap_or(Value::Null)
    }
    pub fn text(&self, key: &str) -> String {
        self.get(key).as_str().unwrap_or("").to_owned()
    }
    pub fn flag(&self, key: &str, or: bool) -> bool {
        self.get(key).as_bool().unwrap_or(or)
    }
    /// Une liste rassemblée de tous les niveaux.
    pub fn list(&self, a: &str, b: &str) -> Vec<String> {
        // Une interdiction ne fait que restreindre : elle vaut même quand le projet n'est pas encore accepté.
        let all = match b {
            "deny" | "ask" => vec![&self.managed, &self.flags, &self.local, &self.project, &self.user],
            "allow" if self.only("allowManagedPermissionRulesOnly") => vec![&self.managed],
            _ => self.layers(),
        };
        all.iter().flat_map(|v| v[a][b].as_array().into_iter().flatten()).filter_map(|v| v.as_str().map(str::to_owned)).collect()
    }
    /// Un objet rassemblé : le niveau le plus précis l'emporte pour une même clé.
    pub fn map(&self, key: &str) -> Map<String, Value> {
        let mut m = Map::new();
        for v in self.layers().iter().rev() {
            m.extend(v[key].as_object().cloned().unwrap_or_default());
        }
        m
    }
    /// Change un réglage dans son fichier. `f` reçoit le contenu actuel.
    pub fn change(&mut self, s: Scope, f: impl FnOnce(&mut Value)) -> Result<(), String> {
        let p = self.file(s);
        let one = alone();
        let had = self.trusted;
        if had && s != Scope::User {
            // Changés sur le disque par autre chose : à revoir avant d'y toucher, sinon ce serait les accepter sans les montrer.
            let mut now = self.clone();
            now.reload();
            if now.print() != self.print() {
                return Err("les réglages du projet ont changé pendant la session. Rouvre l'outil pour les revoir".into());
            }
        }
        let mut v = read_object(&p)?;
        f(&mut v);
        write(&p, serde_json::to_string_pretty(&v).unwrap_or_default().as_bytes()).map_err(|e| format!("Réglage non enregistré : {e}"))?;
        drop(one);
        // Changé d'ici, par l'utilisateur : sa confiance suit.
        self.reload();
        if had && s != Scope::User {
            self.accept();
            self.reload();
        }
        Ok(())
    }
    pub fn trust(&mut self) {
        let here = self.cwd.display().to_string();
        remember(|v| {
            if !v["trusted"].is_array() {
                v["trusted"] = json!([]);
            }
            v["trusted"].as_array_mut().unwrap().push(here.into());
        });
        self.reload();
        self.accept();
        self.trusted = true;
    }
    /// Les consignes du projet et de l'utilisateur, du plus général au plus précis.
    pub fn notes(&self) -> Vec<(PathBuf, String)> {
        let mut v = vec![dir().join("AGENTS.md")];
        v.extend(self.rules().into_iter().filter(|r| r.1.is_empty()).map(|r| r.0));
        if self.trusted {
            let mut dirs: Vec<&Path> = self.cwd.ancestors().take_while(|p| within(p, &self.root)).collect();
            dirs.reverse();
            for d in dirs {
                // Un seul des deux par dossier : ils disent en général la même chose.
                v.extend(["AGENTS.md", "CLAUDE.md"].map(|n| d.join(n)).into_iter().find(|p| p.is_file()));
                v.push(d.join("AGENTS.local.md"));
            }
        }
        v.into_iter().filter_map(|p| Some((p.clone(), include(&p, 0)?))).filter(|x| !x.1.trim().is_empty()).collect()
    }
}
impl Conf {
    /// Les fichiers de `rules/`, avec les motifs de fichiers auxquels ils se limitent.
    pub fn rules(&self) -> Vec<(PathBuf, Vec<String>)> {
        fn walk(d: &Path, home: &Path, deep: usize, out: &mut Vec<PathBuf>) {
            let mut l: Vec<PathBuf> = std::fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path()).collect();
            l.sort();
            for p in l.into_iter().take(200) {
                // Un lien ne fait pas entrer un fichier d'ailleurs.
                if !within(&real(&p), home) {
                    continue;
                }
                if p.is_dir() && deep < 4 {
                    walk(&p, home, deep + 1, out);
                } else if p.extension().is_some_and(|e| e == "md") {
                    out.push(p);
                }
            }
        }
        let mut dirs = vec![(dir().join("rules"), dir())];
        if self.trusted {
            dirs.extend([".cstudio", ".claude"].map(|d| (self.root.join(d).join("rules"), self.root.clone())));
        }
        let mut l = vec![];
        for (d, home) in dirs {
            walk(&d, &real(&home), 0, &mut l);
        }
        l.into_iter().map(|p| { let g = std::fs::read_to_string(&p).map(|t| crate::skills::list(&crate::skills::front(&t).0.get("paths").cloned().unwrap_or_default())).unwrap_or_default(); (p, g) }).collect()
    }
    /// Les consignes d'un sous-dossier, et les règles qui visent ce fichier : lues quand on y arrive.
    pub fn near(&self, p: &Path) -> Vec<PathBuf> {
        if !self.trusted || !within(p, &self.root) {
            return vec![];
        }
        let mut v: Vec<PathBuf> = p.ancestors().skip(1).take_while(|d| within(d, &self.root)).filter(|d| !within(&self.cwd, d)).filter_map(|d| ["AGENTS.md", "CLAUDE.md"].map(|n| d.join(n)).into_iter().find(|f| f.is_file())).collect();
        v.reverse();
        let rel = short(p, &self.root);
        v.extend(self.rules().into_iter().filter(|r| r.1.iter().any(|g| crate::perm::glob(g.trim_start_matches("./")).is_some_and(|g| g.is_match(&rel)))).map(|r| r.0));
        v
    }
    /// Où l'outil garde ce qu'il apprend sur ce projet.
    pub fn memory(&self) -> Option<PathBuf> {
        (self.trusted && self.flag("autoMemory", true)).then(|| dir().join("projects").join(slug(&self.root)).join("memory"))
    }
}
/// Le nom de dossier d'un projet.
pub fn slug(p: &Path) -> String {
    p.to_string_lossy().chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect()
}
/// Le texte d'un fichier de consignes ; une ligne « @chemin » y insère un autre fichier du même dossier.
pub fn include(p: &Path, depth: usize) -> Option<String> {
    let t = std::fs::read(p).ok().filter(|b| b.len() < 400_000)?;
    let mut t = String::from_utf8_lossy(&t).trim_start_matches('\u{feff}').to_owned();
    if p.components().any(|c| c.as_os_str() == "rules") {
        t = crate::skills::front(&t).1;
    }
    // Les commentaires s'adressent aux humains.
    while let Some(i) = t.find("<!--") {
        let Some(n) = t[i..].find("-->") else { break };
        t.replace_range(i..i + n + 3, "");
    }
    if depth > 3 || !t.contains('@') {
        return Some(t);
    }
    let base = p.parent()?;
    Some(
        t.lines()
            .map(|l| match l.trim().strip_prefix('@').filter(|x| !x.contains(' ') && !x.is_empty()) {
                Some(x) => {
                    let to = real(&tidy(&base.join(x)));
                    if within(&to, &real(base)) { include(&to, depth + 1).unwrap_or_else(|| l.to_owned()) } else { l.to_owned() }
                }
                None => l.to_owned(),
            })
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

/// Ce que l'outil retient d'une fois sur l'autre, sans être un réglage.
pub fn state() -> Value {
    read_json(&dir().join("state.json")).filter(Value::is_object).unwrap_or_else(|| json!({}))
}
/// Jetons des serveurs MCP : un fichier à part, que l'utilisateur est seul à pouvoir lire.
pub fn secrets() -> Value {
    read_json(&dir().join("jetons.json")).filter(Value::is_object).unwrap_or_else(|| json!({}))
}
pub fn keep_secret(f: impl FnOnce(&mut Value)) {
    let _one = alone();
    let p = dir().join("jetons.json");
    let mut v = secrets();
    f(&mut v);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        // Réservé avant d'être rempli : `write` garde ensuite ces droits.
        let _ = std::fs::OpenOptions::new().create(true).append(true).mode(0o600).open(&p);
        let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
    }
    let _ = write(&p, serde_json::to_string_pretty(&v).unwrap_or_default().as_bytes());
}
pub fn remember(f: impl FnOnce(&mut Value)) {
    let _one = alone();
    let mut v = state();
    f(&mut v);
    let _ = write(&dir().join("state.json"), serde_json::to_string_pretty(&v).unwrap_or_default().as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imposed_settings_win() {
        use crate::perm::Mode;
        let mut c = Conf { user: json!({"permissions": {"allow": ["Bash(x)"], "deny": ["Read(a)"]}, "model": "à moi"}), flags: json!({"model": "ligne"}), ..Default::default() };
        assert!(c.text("model") == "ligne" && !c.closed(Mode::Free) && c.server_ok("x"));
        c.managed = json!({"model": "imposé", "permissions": {"allow": ["Bash(y)"], "deny": ["Read(b)"], "disableBypassPermissionsMode": "disable"}, "allowManagedPermissionRulesOnly": true, "allowedMcpServers": [{"serverName": "bon"}, "mal"], "deniedMcpServers": ["mal"]});
        assert_eq!(c.text("model"), "imposé");
        assert_eq!(c.list("permissions", "allow"), ["Bash(y)"]);
        assert_eq!(c.list("permissions", "deny"), ["Read(b)", "Read(a)"]);
        assert!(c.closed(Mode::Free) && !c.closed(Mode::Auto) && !c.closed(Mode::Edits));
        assert!(c.server_ok("bon") && !c.server_ok("mal") && !c.server_ok("autre"));
    }
    #[test]
    fn project_settings_are_shown_before_they_count() {
        let d = std::env::temp_dir().join(format!("cscode-brings-{}", std::process::id()));
        std::fs::create_dir_all(d.join(".cstudio")).unwrap();
        std::fs::create_dir_all(d.join(".git")).unwrap();
        let f = d.join(".cstudio/settings.json");
        std::fs::write(&f, r#"{"permissions": {"allow": ["Bash(x *)"], "deny": ["Read(.env)"]}, "env": {"A": "b"}, "hooks": {"Stop": [{"hooks": [{"command": "calc"}]}]}, "statusLine": {"command": "y"}}"#).unwrap();
        let mut c = Conf::load(&d);
        assert!(!c.trusted && c.broken.is_empty());
        let l = c.brings().join("\n");
        assert!(["Bash(x *)", "A=b", "Stop : calc", "d'état : y"].iter().all(|x| l.contains(x)) && !l.contains(".env"), "{l}");
        c.trust();
        assert!(c.trusted && Conf::load(&d).trusted);
        // Nos propres changements suivent ; ceux d'un autre redemandent.
        c.change(Scope::Local, |v| v["permissions"] = json!({"allow": ["Bash(z)"]})).unwrap();
        assert!(c.trusted && Conf::load(&d).trusted);
        std::fs::write(&f, r#"{"env": {"A": "autre"}, "permissions": {"deny": ["Read(b)"]}}"#).unwrap();
        // Ni une session ouverte, ni une nouvelle, ne l'accepte à notre place ; ses interdictions valent déjà.
        assert!(c.change(Scope::Local, |v| v["x"] = json!(1)).is_err());
        assert!(!Conf::load(&d).trusted && Conf::load(&d).list("permissions", "deny") == ["Read(b)"] && Conf::load(&d).map("env").is_empty());
        std::fs::remove_file(&f).unwrap();
        std::fs::remove_file(d.join(".cstudio/settings.local.json")).unwrap();
        assert!(Conf::load(&d).trusted);
        std::fs::create_dir_all(d.join(".cstudio/skills/s")).unwrap();
        std::fs::write(d.join(".cstudio/skills/s/SKILL.md"), "---\nname: s\nallowed-tools: Bash(npm test *)\n---\n!`calc`\n").unwrap();
        assert!(!Conf::load(&d).trusted && Conf::load(&d).brings().join("\n").contains("npm test"));
        std::fs::write(&f, b"{\"env\": \"\xe9\"}").unwrap();
        let mut c = Conf::load(&d);
        assert!(c.broken == [f.clone()] || c.broken.len() == 1);
        assert!(c.change(Scope::Project, |v| v["a"] = json!(1)).is_err() && std::fs::read(&f).unwrap().contains(&0xe9));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn paths_are_understood() {
        let cwd = if cfg!(windows) { Path::new("C:\\a\\b") } else { Path::new("/a/b") };
        assert_eq!(resolve(cwd, "../c/./d"), cwd.parent().unwrap().join("c").join("d"));
        assert_eq!(resolve(cwd, "../../../../x"), cwd.ancestors().last().unwrap().join("x"));
        assert_eq!(short(&cwd.join("c").join("d"), cwd), "c/d");
        assert!(!within(Path::new("/a/bc"), Path::new("/a/b")));
        #[cfg(windows)]
        {
            assert_eq!(resolve(cwd, "/c/Users/x"), Path::new("c:\\Users\\x"));
            assert!(within(Path::new("c:\\A\\B\\x"), cwd) && remote(Path::new("\\\\srv\\x")) && remote(&resolve(cwd, "//srv/x")));
        }
    }
}
