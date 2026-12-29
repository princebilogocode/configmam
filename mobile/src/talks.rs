//! Les discussions, une par fichier, dans le dossier privé de l'application.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Msg {
    pub user: bool,
    pub text: String,
    /// La réflexion, montrée à part.
    pub think: String,
    pub speed: f32,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Talk {
    /// Sa date de création, en millisecondes.
    pub id: u64,
    pub title: String,
    pub model: String,
    pub at: u64,
    pub msgs: Vec<Msg>,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}
fn file(dir: &Path, id: u64) -> PathBuf {
    dir.join("discussions").join(format!("{id}.json"))
}

pub fn new(dir: &Path, first: &str) -> Talk {
    let mut id = now();
    while file(dir, id).exists() {
        id += 1;
    }
    let line = first.lines().next().unwrap_or("").trim();
    let mut title: String = line.chars().take(60).collect();
    if line.chars().count() > 60 {
        title.push('…');
    }
    Talk { id, title, ..Default::default() }
}
pub fn load(dir: &Path, id: u64) -> Option<Talk> {
    crate::read(&file(dir, id))
}
pub fn save(dir: &Path, t: &Talk) -> Result<(), String> {
    crate::write(&file(dir, t.id), &Talk { at: now(), ..t.clone() })
}
pub fn remove(dir: &Path, id: u64) -> Result<(), String> {
    std::fs::remove_file(file(dir, id)).map_err(|e| format!("Suppression impossible : {e}"))
}
/// Les plus récentes d'abord.
pub fn list(dir: &Path) -> Value {
    let all = std::fs::read_dir(dir.join("discussions")).into_iter().flatten().flatten().map(|e| e.path());
    let mut v: Vec<Talk> = all.filter(|p| p.extension().is_some_and(|x| x == "json")).filter_map(|p| crate::read(&p)).collect();
    v.sort_by_key(|t| std::cmp::Reverse(t.at));
    v.iter().map(|t| json!({"id": t.id, "title": t.title, "at": t.at, "model": t.model})).collect()
}
