//! La zone de saisie : plusieurs lignes, historique, annulation, collages repliés.

use crate::conf;
use crate::style::width;
use serde_json::{Value, json};
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Key {
    Char(char),
    Enter,
    Tab,
    BackTab,
    Esc,
    Back,
    Del,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Press {
    pub key: Key,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}
impl Press {
    pub fn of(key: Key) -> Press {
        Press { key, ctrl: false, alt: false, shift: false }
    }
}

#[derive(Default)]
pub struct Editor {
    pub text: String,
    pub at: usize,
    undo: Vec<(String, usize)>,
    killed: String,
    pub history: Vec<String>,
    /// Place dans l'historique, et ce qui était tapé avant d'y entrer.
    back: Option<(usize, String)>,
    pasted: Vec<String>,
    pub images: Vec<String>,
}
fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl Editor {
    pub fn set(&mut self, t: &str) {
        self.keep();
        self.text = t.into();
        self.at = t.len();
    }
    pub fn clear(&mut self) {
        self.set("");
        self.back = None;
        self.images.clear();
        self.pasted.clear();
    }
    fn keep(&mut self) {
        if self.undo.last().is_none_or(|u| u.0 != self.text) {
            self.undo.push((self.text.clone(), self.at));
            if self.undo.len() > 200 {
                self.undo.remove(0);
            }
        }
    }
    pub fn insert(&mut self, t: &str) {
        self.keep();
        self.text.insert_str(self.at, t);
        self.at += t.len();
    }
    /// Un long collage reste lisible : il est remplacé par une étiquette, et rendu entier à l'envoi.
    pub fn paste(&mut self, t: &str) {
        let t = t.replace("\r\n", "\n").replace('\r', "\n").replace('\t', "    ");
        let t: String = t.chars().filter(|c| *c == '\n' || !c.is_control()).collect();
        let n = t.lines().count();
        if n > 6 || t.len() > 1200 {
            self.pasted.push(t);
            self.insert(&format!("[Texte collé #{} +{n} lignes]", self.pasted.len()));
        } else {
            self.insert(&t);
        }
    }
    pub fn picture(&mut self, url: String) {
        self.images.push(url);
        self.insert(&format!("[Image #{}]", self.images.len()));
    }
    /// Le texte complet, collages compris.
    pub fn full(&self) -> String {
        let mut t = self.text.clone();
        for (i, p) in self.pasted.iter().enumerate() {
            t = t.replace(&format!("[Texte collé #{} +{} lignes]", i + 1, p.lines().count()), p);
        }
        t
    }
    fn prev(&self) -> usize {
        self.text[..self.at].char_indices().next_back().map_or(0, |c| c.0)
    }
    fn next(&self) -> usize {
        self.text[self.at..].chars().next().map_or(self.at, |c| self.at + c.len_utf8())
    }
    fn word_left(&self) -> usize {
        let t = self.text[..self.at].trim_end_matches(|c| !is_word(c));
        t.trim_end_matches(is_word).len()
    }
    fn word_right(&self) -> usize {
        let t = self.text[self.at..].trim_start_matches(|c| !is_word(c));
        self.text.len() - t.trim_start_matches(is_word).len()
    }
    fn line(&self) -> (usize, usize) {
        (self.text[..self.at].rfind('\n').map_or(0, |i| i + 1), self.text[self.at..].find('\n').map_or(self.text.len(), |i| self.at + i))
    }
    fn cut(&mut self, a: usize, b: usize) {
        if a < b {
            self.keep();
            self.killed = self.text[a..b].to_owned();
            self.text.replace_range(a..b, "");
            self.at = a;
        }
    }
    /// Monte ou descend d'une ligne ; faux s'il n'y en a pas.
    fn vertical(&mut self, up: bool) -> bool {
        let (a, b) = self.line();
        let col = self.text[a..self.at].chars().count();
        let (from, to) = if up {
            if a == 0 {
                return false;
            }
            (self.text[..a - 1].rfind('\n').map_or(0, |i| i + 1), a - 1)
        } else {
            if b == self.text.len() {
                return false;
            }
            (b + 1, self.text[b + 1..].find('\n').map_or(self.text.len(), |i| b + 1 + i))
        };
        self.at = self.text[from..to].char_indices().nth(col).map_or(to, |c| from + c.0);
        true
    }
    /// Y a-t-il une ligne au-dessus, ou en dessous ?
    pub fn has_line(&self, up: bool) -> bool {
        let (a, b) = self.line();
        if up { a > 0 } else { b < self.text.len() }
    }
    fn recall(&mut self, up: bool) {
        let n = self.history.len();
        let i = match (&self.back, up) {
            (None, true) if n > 0 => {
                self.back = Some((n, self.text.clone()));
                n - 1
            }
            (Some((i, _)), true) if *i > 0 => i - 1,
            (Some((i, _)), false) => i + 1,
            _ => return,
        };
        let (_, draft) = self.back.clone().unwrap();
        if i >= n {
            self.text = draft;
            self.back = None;
        } else {
            self.text = self.history[i].clone();
            self.back = Some((i, draft));
        }
        self.at = self.text.len();
    }
    /// Traite une touche d'édition. Faux si elle ne le concerne pas.
    pub fn press(&mut self, p: Press) -> bool {
        let edit = matches!(p.key, Key::Char(_) | Key::Back | Key::Del);
        match (p.key, p.ctrl, p.alt) {
            // AltGr arrive comme ctrl+alt : c'est un caractère comme un autre.
            (Key::Char(c), a, b) if a == b => self.insert(c.encode_utf8(&mut [0; 4])),
            (Key::Char('a'), true, _) | (Key::Home, ..) => self.at = self.line().0,
            (Key::Char('e'), true, _) | (Key::End, ..) => self.at = self.line().1,
            (Key::Char('b'), false, true) | (Key::Left, true, _) | (Key::Left, _, true) => self.at = self.word_left(),
            (Key::Char('f'), false, true) | (Key::Right, true, _) | (Key::Right, _, true) => self.at = self.word_right(),
            (Key::Char('b'), true, _) | (Key::Left, ..) => self.at = self.prev(),
            (Key::Char('f'), true, _) | (Key::Right, ..) => self.at = self.next(),
            (Key::Char('w'), true, _) | (Key::Back, true, _) | (Key::Back, _, true) => self.cut(self.word_left(), self.at),
            (Key::Char('d'), false, true) => {
                let e = self.word_right();
                self.cut(self.at, e);
            }
            (Key::Char('u'), true, _) => self.cut(self.line().0, self.at),
            (Key::Char('k'), true, _) => {
                let e = self.line().1;
                self.cut(self.at, if e == self.at { self.next() } else { e });
            }
            (Key::Char('y'), true, _) => {
                let k = self.killed.clone();
                self.insert(&k);
            }
            (Key::Char('z' | '_'), true, _) => {
                while let Some((t, at)) = self.undo.pop() {
                    if t != self.text {
                        (self.text, self.at) = (t, at);
                        break;
                    }
                }
                return true;
            }
            (Key::Char('j'), true, _) => self.insert("\n"),
            (Key::Back, ..) => {
                // Une étiquette de collage part d'un bloc.
                let head = &self.text[..self.at];
                let tag = head.ends_with(']').then(|| head.rfind('[')).flatten().filter(|i| ["[Texte collé #", "[Image #"].iter().any(|t| head[*i..].starts_with(t)));
                let killed = self.killed.clone();
                self.cut(tag.unwrap_or(self.prev()), self.at);
                self.killed = killed;
            }
            (Key::Del, ..) => {
                let (killed, n) = (self.killed.clone(), self.next());
                self.cut(self.at, n);
                self.killed = killed;
            }
            (Key::Up, ..) => {
                if self.back.is_some() && self.at == self.text.len() || !self.vertical(true) {
                    self.recall(true);
                }
            }
            (Key::Down, ..) => {
                if self.back.is_some() && self.at == self.text.len() || !self.vertical(false) {
                    self.recall(false);
                }
            }
            _ => return false,
        }
        if edit {
            self.back = None;
        }
        true
    }
    /// Le texte découpé à `max` colonnes, et la place du curseur (ligne, colonne).
    pub fn rows(&self, max: usize) -> (Vec<String>, (usize, usize)) {
        let max = max.max(4);
        let (mut v, mut cur, mut w, mut pos) = (vec![], String::new(), 0, None);
        for (i, c) in self.text.char_indices() {
            let n = width(c.encode_utf8(&mut [0; 4]));
            if c != '\n' && w + n > max {
                v.push(std::mem::take(&mut cur));
                w = 0;
            }
            if i == self.at {
                pos = Some((v.len(), w));
            }
            if c == '\n' {
                v.push(std::mem::take(&mut cur));
                w = 0;
            } else {
                cur.push(c);
                w += n;
            }
        }
        if w >= max {
            v.push(std::mem::take(&mut cur));
            w = 0;
        }
        v.push(cur);
        let end = (v.len() - 1, w);
        (v, pos.unwrap_or(end))
    }

    pub fn load_history(&mut self, cwd: &Path) {
        let t = std::fs::read_to_string(conf::dir().join("history.jsonl")).unwrap_or_default();
        let here = cwd.display().to_string();
        self.history = t.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).filter(|v| v["d"] == here).filter_map(|v| v["t"].as_str().map(str::to_owned)).collect();
        let n = self.history.len().saturating_sub(500);
        self.history.drain(..n);
    }
    pub fn remember(&mut self, t: &str, cwd: &Path) {
        self.back = None;
        if t.trim().is_empty() || self.history.last().is_some_and(|l| l == t) {
            return;
        }
        self.history.push(t.into());
        use std::io::Write;
        let p = conf::dir().join("history.jsonl");
        let _ = std::fs::create_dir_all(conf::dir());
        // Rien ne grossit sans fin.
        if p.metadata().is_ok_and(|m| m.len() > 4 << 20)
            && let Ok(old) = std::fs::read_to_string(&p)
        {
            let l: Vec<&str> = old.lines().collect();
            let _ = conf::write(&p, (l[l.len() / 2..].join("\n") + "\n").as_bytes());
        }
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
            let _ = writeln!(f, "{}", json!({"d": cwd.display().to_string(), "t": t}));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctrl(c: char) -> Press {
        Press { ctrl: true, ..Press::of(Key::Char(c)) }
    }

    #[test]
    fn editing_feels_right() {
        let mut e = Editor::default();
        for c in "un déjà vu".chars() {
            e.press(Press::of(Key::Char(c)));
        }
        e.press(ctrl('w'));
        assert_eq!(e.text, "un déjà ");
        e.press(Press { ctrl: true, ..Press::of(Key::Left) });
        assert_eq!(e.at, 3);
        e.press(ctrl('k'));
        e.press(ctrl('y'));
        assert_eq!(e.text, "un déjà ");
        e.press(ctrl('z'));
        assert_eq!(e.text, "un ");
        e.press(Press { alt: true, ctrl: true, ..Press::of(Key::Char('@')) });
        assert_eq!(e.text, "un @");
    }

    #[test]
    fn history_and_lines_share_the_arrows() {
        let mut e = Editor { history: vec!["a".into(), "b\nc".into()], ..Default::default() };
        e.insert("x\nyz");
        e.press(Press::of(Key::Up));
        assert_eq!((e.at, e.text.as_str()), (1, "x\nyz"));
        e.press(Press::of(Key::Up));
        assert_eq!(e.text, "b\nc");
        e.press(Press::of(Key::Up));
        assert_eq!(e.text, "a");
        e.press(Press::of(Key::Down));
        e.press(Press::of(Key::Down));
        assert_eq!(e.text, "x\nyz");
        assert_eq!(e.rows(10), (vec!["x".into(), "yz".into()], (1, 2)));
    }

    #[test]
    fn long_pastes_fold() {
        let mut e = Editor::default();
        let t = "l\n".repeat(20);
        e.paste(&t);
        assert_eq!(e.text, "[Texte collé #1 +20 lignes]");
        assert_eq!(e.full(), t);
        e.press(Press::of(Key::Back));
        assert!(e.text.is_empty());
    }
}
