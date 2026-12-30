//! Les discussions gardées sur le disque, une ligne par évènement : une coupure n'en perd que la dernière.

use crate::conf;
use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub struct Session {
    pub id: String,
    file: PathBuf,
    pub title: String,
    pub messages: Vec<Value>,
    /// Fichiers avant modification : nombre de messages au moment du changement, chemin, copie (`None` : il n'existait pas).
    pub before: Vec<(usize, PathBuf, Option<PathBuf>)>,
    /// Empreinte de chaque fichier juste après notre dernier changement.
    after: std::collections::HashMap<PathBuf, u64>,
    /// Rien n'est écrit tant que rien n'a été dit.
    begun: bool,
    pub keep: bool,
}
#[derive(Clone, Debug)]
pub struct Entry {
    pub id: String,
    pub title: String,
    pub when: SystemTime,
    pub size: u64,
}

fn folder(cwd: &Path) -> PathBuf {
    conf::dir().join("sessions").join(conf::slug(cwd))
}
/// Crée un dossier de discussions. Sous Unix, tout ce qui est dans « sessions » n'est lisible que par l'utilisateur ;
/// sous Windows, son dossier personnel l'est déjà.
fn private(d: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(d)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(conf::dir().join("sessions"), std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}
fn stamp() -> u64 {
    UNIX_EPOCH.elapsed().map_or(0, |d| d.as_millis() as u64)
}

/// Empreinte d'un fichier ; 0 s'il n'existe pas.
fn print(p: &Path) -> u64 {
    use std::hash::Hasher;
    let Ok(b) = std::fs::read(p) else { return 0 };
    let mut h = std::hash::DefaultHasher::new();
    h.write(&b);
    h.finish().max(1)
}

impl Session {
    pub fn new(cwd: &Path) -> Session {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let id = format!("{:x}-{:x}-{:x}", stamp(), std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        Session { file: folder(cwd).join(format!("{id}.jsonl")), id, title: String::new(), messages: vec![], before: vec![], after: Default::default(), begun: false, keep: true }
    }
    fn write(&mut self, v: Value) {
        if !self.keep {
            return;
        }
        let go = || -> std::io::Result<()> {
            private(self.file.parent().unwrap())?;
            let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&self.file)?;
            f.write_all((v.to_string() + "\n").as_bytes())
        };
        self.begun |= go().is_ok();
    }
    pub fn push(&mut self, m: Value) {
        if self.title.is_empty() && m["role"] == "user" {
            let t = text(&m);
            self.title = t.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('<')).unwrap_or("").chars().take(90).collect();
        }
        self.write(json!({"type": "msg", "at": stamp(), "v": m}));
        self.messages.push(m);
    }
    /// Un résumé remplace le début de la discussion.
    pub fn compact(&mut self, new: Vec<Value>) {
        self.write(json!({"type": "all", "at": stamp(), "v": new}));
        self.messages = new;
        self.before.iter_mut().for_each(|b| b.0 = 0);
    }
    /// Copie un fichier avant que l'outil le change. À donner à `changed` si le changement a eu lieu.
    pub fn copy_before(&self, p: &Path) -> Option<(PathBuf, Option<PathBuf>)> {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if !self.keep {
            return None;
        }
        // Le nom ne ressert jamais, même après un retour en arrière.
        let copy = p.is_file().then(|| self.file.with_extension("avant").join(format!("{:x}-{}", stamp(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed))));
        if let Some(c) = &copy {
            private(c.parent().unwrap()).and_then(|()| std::fs::copy(p, c)).ok()?;
        }
        Some((p.into(), copy))
    }
    pub fn changed(&mut self, (p, copy): (PathBuf, Option<PathBuf>)) {
        let h = print(&p);
        self.write(json!({"type": "avant", "n": self.messages.len(), "p": p, "c": copy, "h": h}));
        self.after.insert(p.clone(), h);
        self.before.push((self.messages.len(), p, copy));
    }
    /// Revient à `n` messages. Rend les fichiers remis en état, et ceux laissés tels quels car changés depuis par autre chose.
    pub fn rewind(&mut self, n: usize, chat: bool, files: bool) -> (Vec<PathBuf>, Vec<PathBuf>) {
        let (mut done, mut kept) = (vec![], vec![]);
        if files {
            for (_, p, copy) in self.before.iter().rev().filter(|b| b.0 >= n) {
                if kept.contains(p) {
                    continue;
                }
                if !done.contains(p) && self.after.get(p).copied() != Some(print(p)) {
                    kept.push(p.clone());
                    continue;
                }
                let ok = match copy {
                    Some(c) => std::fs::copy(c, p).is_ok(),
                    None => std::fs::remove_file(p).is_ok(),
                };
                if !ok {
                    kept.push(p.clone());
                    done.retain(|d| d != p);
                } else if !done.contains(p) {
                    done.push(p.clone());
                }
            }
            for p in &done {
                let h = print(p);
                self.write(json!({"type": "apres", "p": p, "h": h}));
                self.after.insert(p.clone(), h);
            }
            self.write(json!({"type": "remis", "n": n}));
            self.before.retain(|b| b.0 < n);
        }
        if chat {
            self.write(json!({"type": "retour", "n": n}));
            self.messages.truncate(n);
            // Les fichiers gardés tels quels restent connus, au point où la discussion reprend.
            self.before.iter_mut().for_each(|b| b.0 = b.0.min(n));
        }
        (done, kept)
    }
    pub fn load(cwd: &Path, id: &str) -> Result<Session, String> {
        if id.contains(['/', '\\', '.', ':']) {
            return Err("identifiant invalide".into());
        }
        let file = folder(cwd).join(format!("{id}.jsonl"));
        let t = std::fs::read_to_string(&file).map_err(|_| format!("discussion {id} introuvable pour ce dossier"))?;
        let mut s = Session { id: id.into(), file, title: String::new(), messages: vec![], before: vec![], after: Default::default(), begun: true, keep: false };
        for v in t.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()) {
            match v["type"].as_str() {
                Some("msg") => s.push(v["v"].clone()),
                Some("all") => {
                    s.messages = v["v"].as_array().cloned().unwrap_or_default();
                    s.before.iter_mut().for_each(|b| b.0 = 0);
                }
                Some("retour") => {
                    let n = v["n"].as_u64().unwrap_or(0) as usize;
                    s.messages.truncate(n);
                    s.before.iter_mut().for_each(|b| b.0 = b.0.min(n));
                }
                Some("remis") => s.before.retain(|b| (b.0 as u64) < v["n"].as_u64().unwrap_or(0)),
                Some("apres") => drop(s.after.insert(v["p"].as_str().unwrap_or("").into(), v["h"].as_u64().unwrap_or(0))),
                Some("avant") => {
                    let p = PathBuf::from(v["p"].as_str().unwrap_or(""));
                    s.after.insert(p.clone(), v["h"].as_u64().unwrap_or(0));
                    s.before.push((v["n"].as_u64().unwrap_or(0) as usize, p, v["c"].as_str().map(PathBuf::from)));
                }
                Some("titre") => s.title = v["v"].as_str().unwrap_or("").into(),
                _ => {}
            }
        }
        s.keep = true;
        Ok(s)
    }
    pub fn rename(&mut self, t: &str) {
        self.title = t.into();
        self.write(json!({"type": "titre", "v": t}));
    }
    /// Une copie qui continue de son côté. Les fichiers d'avant restent avec l'originale.
    pub fn fork(&self, cwd: &Path) -> Session {
        let mut s = Session::new(cwd);
        s.keep = self.keep;
        s.compact(self.messages.clone());
        if !self.title.is_empty() {
            s.rename(&format!("{} (copie)", self.title.trim_end_matches(" (copie)")));
        }
        s
    }
    /// Impose l'identifiant d'une nouvelle discussion.
    pub fn named(mut self, id: &str, cwd: &Path) -> Result<Session, String> {
        let ok = id.len() >= 8 && id.len() < 80 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
        self.file = folder(cwd).join(format!("{id}.jsonl"));
        if !ok || self.file.exists() {
            return Err(if ok { "cet identifiant sert déjà".into() } else { "identifiant invalide : 8 caractères au moins, lettres, chiffres et tirets".into() });
        }
        self.id = id.into();
        Ok(self)
    }
    pub fn path(&self) -> &Path {
        &self.file
    }
    pub fn begun(&self) -> bool {
        self.begun
    }
}
/// Les discussions de ce dossier, la plus récente d'abord.
pub fn list(cwd: &Path) -> Vec<Entry> {
    let mut v: Vec<Entry> = std::fs::read_dir(folder(cwd)).into_iter().flatten().flatten().filter(|e| e.path().extension().is_some_and(|x| x == "jsonl")).filter_map(|e| {
        let m = e.metadata().ok()?;
        Some(Entry { id: e.path().file_stem()?.to_string_lossy().into_owned(), title: String::new(), when: m.modified().ok()?, size: m.len() })
    }).collect();
    v.sort_by(|a, b| b.when.cmp(&a.when));
    v.truncate(60);
    for e in &mut v {
        e.title = Session::load(cwd, &e.id).map(|s| s.title).unwrap_or_default();
    }
    v.retain(|e| !e.title.is_empty());
    v
}
/// Le texte d'un message, qu'il soit simple ou en morceaux.
pub fn text(m: &Value) -> String {
    match &m["content"] {
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_survives_and_goes_back() {
        let d = std::env::temp_dir().join(format!("cscode-session-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let mut s = Session::new(&d);
        s.push(json!({"role": "user", "content": "bonjour"}));
        s.push(json!({"role": "assistant", "content": "salut"}));
        s.push(json!({"role": "user", "content": "change"}));
        let put = |s: &mut Session, n: &str, t: &str| {
            let b = s.copy_before(&d.join(n)).unwrap();
            std::fs::write(d.join(n), t).unwrap();
            s.changed(b);
        };
        std::fs::write(d.join("a"), "1").unwrap();
        put(&mut s, "a", "2");
        put(&mut s, "b", "x");
        let mut t = Session::load(&d, &s.id).unwrap();
        assert_eq!((t.title.as_str(), t.messages.len(), t.before.len()), ("bonjour", 3, 2));
        let (done, kept) = t.rewind(2, true, true);
        assert!(done.len() == 2 && kept.is_empty());
        assert!(std::fs::read_to_string(d.join("a")).unwrap() == "1" && !d.join("b").exists());
        assert_eq!(Session::load(&d, &s.id).unwrap().messages.len(), 2);
        // Un fichier retouché depuis par quelqu'un n'est pas écrasé ; la copie d'avant n'est pas remplacée par une autre.
        t.push(json!({"role": "user", "content": "encore"}));
        put(&mut t, "a", "3");
        put(&mut t, "c", "y");
        t.compact(vec![json!({"role": "user", "content": "résumé"})]);
        std::fs::write(d.join("a"), "à la main").unwrap();
        let mut t = Session::load(&d, &t.id).unwrap();
        assert_eq!(t.rewind(0, false, true), (vec![d.join("c")], vec![d.join("a")]));
        assert_eq!(std::fs::read_to_string(d.join("a")).unwrap(), "à la main");
        assert_eq!(list(&d)[0].title, "bonjour");
        assert!(Session::load(&d, "../x").is_err());
        let _ = std::fs::remove_dir_all(folder(&d));
        let _ = std::fs::remove_dir_all(d);
    }
}
