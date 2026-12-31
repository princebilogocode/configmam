//! Réglages des modèles en ligne, dans `api.json`. Fermé par défaut.

use crate::catalog::{self, Provider};
use crate::mask::Rules;
use crate::{own, secret};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
#[serde(default)]
pub struct Account {
    /// Clé chiffrée par le système.
    pub key: String,
    /// Adresse, pour un fournisseur ajouté à la main.
    pub url: String,
    /// Modèles cochés, textes et créations.
    pub models: Vec<String>,
    /// OpenRouter : seulement les hébergeurs qui ne gardent rien.
    pub no_keep: bool,
}
impl Default for Account {
    fn default() -> Self {
        Account { key: String::new(), url: String::new(), models: vec![], no_keep: true }
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
#[serde(default)]
pub struct Config {
    /// La porte : fermée, rien ne part et les modèles en ligne disparaissent.
    pub open: bool,
    /// Cacher aussi les noms des autres personnes.
    pub strict: bool,
    pub hide: Vec<String>,
    pub show: Vec<String>,
    /// Laisser partir les images jointes, sans leurs informations cachées.
    pub pictures: bool,
    /// Garder sur ce PC une copie de ce qui est parti.
    pub journal: bool,
    /// Longueur de discussion envoyée au plus, en tokens : plus elle est longue, plus elle coûte.
    pub context: usize,
    /// Tokens par jour ; 0 : sans limite.
    pub daily: u64,
    pub accounts: BTreeMap<String, Account>,
}
impl Default for Config {
    fn default() -> Self {
        Config { open: false, strict: true, hide: vec![], show: vec![], pictures: false, journal: true, context: 131_072, daily: 0, accounts: BTreeMap::new() }
    }
}
impl Config {
    fn bounded(mut self) -> Self {
        self.context = self.context.clamp(8192, 1 << 20);
        for l in [&mut self.hide, &mut self.show] {
            l.iter_mut().for_each(|s| *s = s.trim().chars().take(200).collect());
            l.retain(|s| s.chars().count() > 1);
            l.dedup();
            l.truncate(500);
        }
        self
    }
    pub fn account(&self, id: &str) -> Option<&Account> {
        self.accounts.get(id).filter(|a| !a.key.is_empty())
    }
}

/// Le dossier de CStudio, où vivent les réglages, le journal et les listes de modèles.
#[derive(Clone)]
pub struct Store {
    pub dir: PathBuf,
    seen: Arc<Mutex<(Option<SystemTime>, u64, Arc<Config>)>>,
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// Écrit à côté puis remplace : une coupure ne laisse jamais un fichier à moitié écrit.
pub fn write(to: &Path, b: &[u8]) -> Result<(), String> {
    let fail = |e: std::io::Error| format!("Écriture impossible dans {} : {e}", to.display());
    if let Some(d) = to.parent() {
        std::fs::create_dir_all(d).map_err(fail)?;
    }
    let tmp = to.with_extension(format!("{}.tmp", std::process::id()));
    std::fs::write(&tmp, b).map_err(fail)?;
    std::fs::rename(&tmp, to).map_err(fail)
}
/// L'application et ses serveurs écrivent parfois le même fichier : un seul à la fois.
pub fn alone<T>(file: &Path, f: impl FnOnce() -> T) -> T {
    static HERE: Mutex<()> = Mutex::new(());
    let _here = HERE.lock().unwrap_or_else(|e| e.into_inner());
    let lock = file.with_extension("verrou");
    let _ = file.parent().map(std::fs::create_dir_all);
    let mut held = false;
    for _ in 0..100 {
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&lock) {
            Ok(_) => {
                held = true;
                break;
            }
            // Un programme arrêté net a pu laisser le sien.
            Err(_) if std::fs::metadata(&lock).and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e > Duration::from_secs(10))) => {
                let _ = std::fs::remove_file(&lock);
            }
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    let r = f();
    if held {
        let _ = std::fs::remove_file(&lock);
    }
    r
}

impl Store {
    pub fn new(dir: impl Into<PathBuf>) -> Store {
        Store { dir: dir.into(), seen: Arc::new(Mutex::new((None, u64::MAX, Arc::default()))) }
    }
    fn file(&self) -> PathBuf {
        self.dir.join("api.json")
    }
    /// Relus dès que le fichier change, même depuis un autre programme. Illisible ou absent : fermé.
    pub fn config(&self) -> Arc<Config> {
        let m = std::fs::metadata(self.file()).ok();
        let (date, len) = (m.as_ref().and_then(|m| m.modified().ok()), m.map_or(0, |m| m.len()));
        let mut s = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        if (s.0, s.1) != (date, len) {
            let c = std::fs::read(self.file()).ok().and_then(|b| serde_json::from_slice::<Config>(&b).ok()).unwrap_or_default();
            *s = (date, len, Arc::new(c.bounded()));
        }
        s.2.clone()
    }
    pub fn change(&self, f: impl FnOnce(&mut Config)) -> Result<(), String> {
        alone(&self.file(), || {
            let mut c = (*self.config()).clone();
            let old = c.clone();
            f(&mut c);
            let c = c.bounded();
            if c == old {
                return Ok(());
            }
            write(&self.file(), &serde_json::to_vec_pretty(&c).map_err(|e| e.to_string())?)?;
            self.seen.lock().unwrap_or_else(|e| e.into_inner()).1 = u64::MAX;
            Ok(())
        })
    }

    pub fn set_key(&self, p: &Provider, key: &str) -> Result<(), String> {
        let key = key.trim();
        if key.is_empty() || key.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err("Cette clé contient un espace ou est vide.".into());
        }
        let sealed = secret::seal(p.id, key)?;
        self.change(|c| c.accounts.entry(p.id.into()).or_default().key = sealed)
    }
    pub fn drop_key(&self, id: &str) -> Result<(), String> {
        secret::forget(id);
        let _ = std::fs::remove_file(self.list_file(id));
        self.change(|c| drop(c.accounts.remove(id)))
    }
    /// Ferme la porte et efface toutes les clés.
    pub fn wipe(&self) -> Result<(), String> {
        for id in self.config().accounts.keys() {
            secret::forget(id);
            let _ = std::fs::remove_file(self.list_file(id));
        }
        self.change(|c| {
            c.open = false;
            c.accounts.clear();
        })
    }
    /// La clé en clair, au moment de s'en servir. Porte fermée, elle ne se lit pas.
    pub fn key(&self, id: &str) -> Result<String, String> {
        let c = self.config();
        if !c.open {
            return Err(CLOSED.into());
        }
        let name = catalog::provider(id).map_or(id, |p| p.name);
        let a = c.account(id).ok_or_else(|| format!("Aucune clé enregistrée pour {name}."))?;
        secret::open(id, &a.key)
    }

    /// Ce qu'il faut cacher : la liste de l'utilisateur, ce PC, et toutes les clés enregistrées.
    pub fn rules(&self) -> Rules {
        let c = self.config();
        let mut o = own::own().clone();
        o.keys = c.accounts.iter().filter_map(|(id, a)| secret::open(id, &a.key).ok()).collect();
        Rules { strict: c.strict, hide: c.hide.clone(), show: c.show.clone(), own: o }
    }

    pub(crate) fn list_file(&self, id: &str) -> PathBuf {
        self.dir.join("api").join(format!("modeles-{id}.json"))
    }

    // ------------------------------------------------------------ consommation

    fn usage_file(&self) -> PathBuf {
        self.dir.join("api").join("consommation.json")
    }
    /// Par jour et par fournisseur : demandes, tokens lus, repris du cache, écrits, et prix en dollars quand il est connu.
    pub fn usage(&self) -> Value {
        std::fs::read(self.usage_file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).filter(Value::is_object).unwrap_or_else(|| json!({}))
    }
    pub fn spent_today(&self) -> u64 {
        self.usage()[day(now())].as_object().into_iter().flat_map(|o| o.values()).map(|v| v["in"].as_u64().unwrap_or(0) + v["out"].as_u64().unwrap_or(0)).sum()
    }
    pub fn count(&self, id: &str, read: u64, cached: u64, written: u64, cost: Option<f64>) {
        alone(&self.usage_file(), || {
            let mut u = self.usage();
            let v = &mut u[day(now())][id];
            for (k, n) in [("calls", 1), ("in", read), ("cached", cached), ("out", written)] {
                v[k] = (v[k].as_u64().unwrap_or(0) + n).into();
            }
            match cost {
                Some(c) => v["cost"] = (v["cost"].as_f64().unwrap_or(0.0) + c).into(),
                None => v["unpriced"] = true.into(),
            }
            if let Some(o) = u.as_object_mut() {
                let mut days: Vec<String> = o.keys().cloned().collect();
                days.sort();
                for d in days.iter().rev().skip(62) {
                    o.remove(d);
                }
            }
            let _ = write(&self.usage_file(), u.to_string().as_bytes());
        });
    }
}
pub const CLOSED: &str = "Les modèles en ligne sont fermés. Ouvre-les dans CStudio, Réglages, Modèles en ligne.";

/// « 2026-12-31 » en temps universel.
pub fn day(ms: u64) -> String {
    let z = (ms / 86_400_000) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    format!("{:04}-{m:02}-{d:02}", yoe + era * 400 + i64::from(m <= 2))
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn temp(name: &str) -> Store {
        let d = std::env::temp_dir().join(format!("csnuage-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        Store::new(d)
    }

    #[test]
    fn closed_until_opened() {
        let s = temp("ferme");
        assert!(!s.config().open && s.key("deepseek").unwrap_err() == CLOSED);
        s.set_key(catalog::provider("deepseek").unwrap(), " sk-abc123 ").unwrap();
        assert!(s.key("deepseek").is_err(), "la clé ne se lit pas porte fermée");
        s.change(|c| c.open = true).unwrap();
        assert_eq!(s.key("deepseek").unwrap(), "sk-abc123");
        assert!(!std::fs::read_to_string(s.file()).unwrap().contains("sk-abc123"));
        assert!(s.rules().own.keys == ["sk-abc123"]);
        // Un autre programme écrit le fichier : la valeur suit. Abîmé, c'est fermé.
        let other = Store::new(&s.dir);
        other.change(|c| c.open = false).unwrap();
        assert!(!s.config().open);
        std::fs::write(s.file(), "{\"open\": true, \"accounts\": 3").unwrap();
        assert!(!s.config().open);
        s.set_key(catalog::provider("deepseek").unwrap(), "k1k1k1").unwrap();
        s.wipe().unwrap();
        assert!(s.config().accounts.is_empty() && !s.config().open);
        assert!(s.set_key(catalog::provider("openai").unwrap(), "a b").is_err());
        let _ = std::fs::remove_dir_all(&s.dir);
    }

    #[test]
    fn counts_usage() {
        let s = temp("compte");
        s.count("openai", 100, 40, 10, None);
        s.count("openai", 100, 0, 10, Some(0.5));
        let d = day(now());
        assert!(s.spent_today() == 220 && s.usage()[&d]["openai"]["calls"] == 2 && s.usage()[&d]["openai"]["cost"] == 0.5);
        assert_eq!((day(0), day(1_798_675_200_000)), ("1970-01-01".into(), "2026-12-31".into()));
        let _ = std::fs::remove_dir_all(&s.dir);
    }
}
