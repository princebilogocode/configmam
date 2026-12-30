//! Les raccourcis, que l'utilisateur peut changer dans `keybindings.json` :
//! `{"bindings": [{"context": "Chat", "bindings": {"ctrl+g": "chat:externalEditor", "ctrl+x ctrl+k": null}}]}`

use crate::conf;
use crate::editor::{Key, Press};
use serde_json::Value;

const DEFAULTS: [(&str, &str); 24] = [
    ("ctrl+o", "app:toggleTranscript"),
    ("ctrl+t", "app:toggleTodos"),
    ("ctrl+l", "app:redraw"),
    ("ctrl+r", "history:search"),
    ("ctrl+g", "chat:externalEditor"),
    ("ctrl+x ctrl+e", "chat:externalEditor"),
    ("ctrl+s", "chat:stash"),
    ("ctrl+b", "task:background"),
    ("ctrl+x ctrl+k", "chat:killAgents"),
    ("ctrl+p", "history:previous"),
    ("ctrl+n", "history:next"),
    ("ctrl+j", "chat:newline"),
    ("shift+enter", "chat:newline"),
    ("alt+enter", "chat:newline"),
    ("ctrl+enter", "chat:newline"),
    ("enter", "chat:submit"),
    ("shift+tab", "chat:cycleMode"),
    ("alt+p", "chat:modelPicker"),
    ("alt+t", "chat:thinkingToggle"),
    ("alt+m", "voice:toggle"),
    ("ctrl+v", "chat:imagePaste"),
    ("alt+v", "chat:imagePaste"),
    ("shift+up", "chat:thinkingUp"),
    ("shift+down", "chat:thinkingDown"),
];

/// Le nom d'une touche, comme « ctrl+shift+k ».
fn one(t: &str) -> Option<Press> {
    let mut p = Press::of(Key::Esc);
    let l: Vec<&str> = t.split('+').collect();
    let (last, mods) = l.split_last()?;
    for m in mods {
        match m.to_lowercase().as_str() {
            "ctrl" | "control" => p.ctrl = true,
            "alt" | "opt" | "option" | "meta" => p.alt = true,
            "shift" => p.shift = true,
            _ => return None,
        }
    }
    p.key = match last.to_lowercase().as_str() {
        "enter" | "return" => Key::Enter,
        "tab" => Key::Tab,
        "esc" | "escape" => Key::Esc,
        "space" => Key::Char(' '),
        "backspace" => Key::Back,
        "delete" => Key::Del,
        "up" => Key::Up,
        "down" => Key::Down,
        "left" => Key::Left,
        "right" => Key::Right,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        c if c.chars().count() == 1 => Key::Char(c.chars().next()?),
        _ => return None,
    };
    Some(p)
}
/// Deux façons de dire la même touche se valent : maj+tab arrive comme « BackTab », une majuscule comme maj+lettre.
fn same(mut p: Press) -> Press {
    if p.key == Key::BackTab {
        (p.key, p.shift) = (Key::Tab, true);
    }
    if let Key::Char(c) = p.key {
        p.shift |= c.is_uppercase();
        p.key = Key::Char(c.to_lowercase().next().unwrap_or(c));
        // « ? » demande maj sur certains claviers, pas sur d'autres.
        p.shift &= c.is_alphabetic();
    }
    p
}

pub struct Keys {
    list: Vec<(Vec<Press>, String)>,
    /// Première touche d'un raccourci qui en a deux.
    held: Option<Press>,
    /// Ce qui ne va pas dans le fichier de l'utilisateur.
    pub wrong: Vec<String>,
}
pub enum Hit {
    Do(String),
    /// Il manque la seconde touche.
    Wait,
    None,
}
impl Keys {
    pub fn load() -> Keys {
        let p = conf::dir().join("keybindings.json");
        let mut k = Keys::of(&conf::read_json(&p).unwrap_or_default());
        if p.is_file() && conf::read_json(&p).is_none() {
            k.wrong.push(format!("{} n'est pas du JSON valide", conf::tilde(&p)));
        }
        k
    }
    pub fn of(v: &Value) -> Keys {
        let chord = |t: &str| t.split_whitespace().map(|x| one(x).map(same)).collect::<Option<Vec<_>>>().filter(|l| (1..=2).contains(&l.len()));
        let mut k = Keys { list: DEFAULTS.iter().map(|(a, b)| (chord(a).unwrap(), b.to_string())).collect(), held: None, wrong: vec![] };
        for b in v["bindings"].as_array().into_iter().flatten() {
            for (t, a) in b["bindings"].as_object().into_iter().flatten() {
                let Some(c) = chord(t) else {
                    k.wrong.push(format!("touche inconnue : {t}"));
                    continue;
                };
                if c.len() == 1 && c[0].ctrl && !c[0].alt && matches!(c[0].key, Key::Char('c' | 'd')) {
                    k.wrong.push(format!("{t} est réservée"));
                    continue;
                }
                let known = a.is_null() || a.as_str().is_some_and(|a| a.starts_with("command:") || DEFAULTS.iter().any(|d| d.1 == a));
                if !known {
                    k.wrong.push(format!("action inconnue pour {t} : {a}"));
                    continue;
                }
                k.list.retain(|x| x.0 != c);
                k.list.push((c, a.as_str().unwrap_or("").into()));
            }
        }
        k
    }
    pub fn hit(&mut self, p: Press) -> Hit {
        let p = same(p);
        if let Some(h) = self.held.take() {
            return self.list.iter().find(|x| x.0 == [h, p]).map_or(Hit::None, |x| Hit::Do(x.1.clone()));
        }
        if self.list.iter().any(|x| x.0.len() == 2 && x.0[0] == p && !x.1.is_empty()) {
            self.held = Some(p);
            return Hit::Wait;
        }
        self.list.iter().find(|x| x.0 == [p]).map_or(Hit::None, |x| Hit::Do(x.1.clone()))
    }
    pub fn actions() -> Vec<&'static str> {
        let mut l: Vec<&str> = DEFAULTS.iter().map(|d| d.1).collect();
        l.sort();
        l.dedup();
        l
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keys_can_be_changed() {
        let ctrl = |c| Press { ctrl: true, ..Press::of(Key::Char(c)) };
        let is = |h: Hit, a: &str| matches!(h, Hit::Do(x) if x == a);
        let mut k = Keys::of(&Value::Null);
        assert!(is(k.hit(ctrl('g')), "chat:externalEditor") && matches!(k.hit(ctrl('x')), Hit::Wait) && is(k.hit(ctrl('e')), "chat:externalEditor"));
        assert!(is(k.hit(Press::of(Key::BackTab)), "chat:cycleMode") && matches!(k.hit(Press::of(Key::Char('a'))), Hit::None));
        let mut k = Keys::of(&json!({"bindings": [{"context": "Chat", "bindings": {"ctrl+g": null, "alt+d": "command:diff", "ctrl+c": "chat:stash", "ctrl+h": "rien", "f99": "chat:stash"}}]}));
        assert!(is(k.hit(ctrl('g')), "") && is(k.hit(Press { alt: true, ..Press::of(Key::Char('d')) }), "command:diff"));
        assert_eq!(k.wrong.len(), 3);
    }
}
