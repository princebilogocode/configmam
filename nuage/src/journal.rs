//! Ce qui est vraiment parti, gardé sur ce PC pour pouvoir vérifier.

use crate::config::{Store, alone, now};
use crate::mask::{Mask, picture};
use serde_json::{Value, json};
use std::io::Write;
use std::path::PathBuf;

const MOST: usize = 200;
const LONG: usize = 20_000;

fn file(s: &Store) -> PathBuf {
    s.dir.join("api").join("journal.jsonl")
}

/// `body` : la demande telle qu'elle part, données déjà cachées. Les images n'y sont pas recopiées.
pub fn note(s: &Store, provider: &str, model: &str, what: &str, body: &Value, mask: &Mask) {
    if !s.config().journal {
        return;
    }
    let mut b = body.clone();
    trim(&mut b);
    let mut text = b.to_string();
    let size = text.len();
    if size > LONG {
        // La fin d'une discussion est la partie nouvelle.
        let cut = (size - LONG..size).find(|i| text.is_char_boundary(*i)).unwrap_or(size);
        text = format!("… {}", &text[cut..]);
    }
    let mut kinds: Vec<(&str, usize)> = vec![];
    for (_, _, k) in mask.list() {
        match kinds.iter_mut().find(|x| x.0 == k.label()) {
            Some(x) => x.1 += 1,
            None => kinds.push((k.label(), 1)),
        }
    }
    let line = json!({"when": now(), "to": provider, "model": model, "what": what, "size": size, "hidden": kinds, "sent": text}).to_string();
    alone(&file(s), || {
        let old = std::fs::read_to_string(file(s)).unwrap_or_default();
        let lines: Vec<&str> = old.lines().collect();
        if lines.len() >= MOST {
            let mut keep = lines[lines.len() - MOST / 2..].join("\n");
            keep += &format!("\n{line}\n");
            let _ = crate::config::write(&file(s), keep.as_bytes());
        } else if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(file(s)) {
            let _ = writeln!(f, "{line}");
        }
    });
}
fn trim(v: &mut Value) {
    match v {
        Value::String(s) if picture(s) => *s = format!("[image, {} Ko]", s.len() * 3 / 4 / 1024),
        Value::Array(a) => a.iter_mut().for_each(trim),
        Value::Object(o) => o.values_mut().for_each(trim),
        _ => {}
    }
}

/// Le plus récent d'abord.
pub fn read(s: &Store) -> Vec<Value> {
    let mut v: Vec<Value> = std::fs::read_to_string(file(s)).unwrap_or_default().lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
    v.reverse();
    v
}
pub fn erase(s: &Store) {
    let _ = std::fs::remove_file(file(s));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_a_copy() {
        let s = crate::config::tests::temp("journal");
        let img = format!("data:image/png;base64,{}", "A".repeat(50_000));
        for i in 0..MOST + 5 {
            note(&s, "DeepSeek", "x", "texte", &json!({"n": i, "image": img}), &Mask::default());
        }
        let l = read(&s);
        assert!(l.len() < MOST && l[0]["sent"].as_str().unwrap().contains(&(MOST + 4).to_string()) && l[0]["sent"].as_str().unwrap().contains("[image, "));
        s.change(|c| c.journal = false).unwrap();
        erase(&s);
        note(&s, "DeepSeek", "x", "texte", &json!({}), &Mask::default());
        assert!(read(&s).is_empty());
        let _ = std::fs::remove_dir_all(&s.dir);
    }
}
