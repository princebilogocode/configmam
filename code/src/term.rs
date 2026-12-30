//! L'interface dans un terminal. Ce qui est fini part dans l'historique du terminal, seul le bas est redessiné.

use crate::editor::{Key, Press};
use crate::style::{Line, Rgb, Style};
use crate::ui::{App, View};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal;
use std::io::Write;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq)]
pub enum Depth {
    None,
    /// 256 couleurs, pour le Terminal de macOS.
    Some,
    Full,
}
fn depth() -> Depth {
    let v = |k: &str| std::env::var(k).unwrap_or_default();
    if !v("NO_COLOR").is_empty() || v("TERM") == "dumb" {
        Depth::None
    } else if v("TERM_PROGRAM") == "Apple_Terminal" {
        Depth::Some
    } else {
        Depth::Full
    }
}
fn color(out: &mut String, c: Rgb, back: bool, d: Depth) {
    let k = if back { 48 } else { 38 };
    match d {
        Depth::None => {}
        Depth::Full => *out += &format!(";{k};2;{};{};{}", c.0, c.1, c.2),
        Depth::Some => {
            let (lo, hi) = (c.0.min(c.1).min(c.2), c.0.max(c.1).max(c.2));
            let n = if hi - lo < 12 {
                232 + (hi as u32 * 23 / 255).min(23)
            } else {
                let f = |v: u8| if v < 48 { 0 } else if v < 115 { 1 } else { (v as u32 - 35) / 40 };
                16 + 36 * f(c.0) + 6 * f(c.1) + f(c.2)
            };
            *out += &format!(";{k};5;{n}");
        }
    }
}
/// Une ligne avec ses couleurs.
pub fn ansi(l: &Line, d: Depth) -> String {
    let mut out = String::new();
    for s in &l.spans {
        // Dernière porte avant le terminal : aucun texte venu d'ailleurs ne le commande.
        let text: String = s.text.chars().filter(|c| !c.is_control() && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')).collect();
        let Style { fg, bg, bold, italic, under, strike, invert } = s.style;
        let mut c = String::new();
        for (on, n) in [(bold, ";1"), (italic, ";3"), (under, ";4"), (invert, ";7"), (strike, ";9")] {
            if on && d != Depth::None {
                c += n;
            }
        }
        if let Some(f) = fg {
            color(&mut c, f, false, d);
        }
        if let Some(b) = bg {
            color(&mut c, b, true, d);
        }
        if c.is_empty() {
            out += &text;
        } else {
            out += &format!("\x1b[0{c}m{text}\x1b[0m");
        }
    }
    out
}

/// Redessine le moins possible.
pub struct Screen {
    epoch: Option<u64>,
    prev: Vec<String>,
    /// Ligne du curseur, comptée depuis le haut de la partie mobile.
    row: usize,
    depth: Depth,
}
impl Screen {
    pub fn new(depth: Depth) -> Screen {
        Screen { epoch: None, prev: vec![], row: 0, depth }
    }
    pub fn frame(&mut self, v: &View) -> String {
        let mut b = String::new();
        if self.epoch.is_some_and(|e| e != v.epoch) {
            b += "\x1b[2J\x1b[3J\x1b[H";
            self.prev.clear();
            self.row = 0;
        }
        self.epoch = Some(v.epoch);
        b += "\r";
        if self.row > 0 {
            b += &format!("\x1b[{}A", self.row);
        }
        if !v.fixed.is_empty() {
            b += "\x1b[J";
            self.prev.clear();
            for l in &v.fixed {
                b += &ansi(l, self.depth);
                b += "\r\n";
            }
        }
        let new: Vec<String> = v.live.iter().map(|l| ansi(l, self.depth)).collect();
        for (i, l) in new.iter().enumerate() {
            if i > 0 {
                b += "\r\n";
            }
            if self.prev.get(i) != Some(l) {
                // Effacer d'abord : après une ligne pleine, on effacerait son dernier caractère.
                b += "\x1b[2K";
                b += l;
            }
        }
        if self.prev.len() > new.len() {
            b += if new.is_empty() { "\x1b[J" } else { "\r\n\x1b[J\x1b[A" };
        }
        let last = new.len().saturating_sub(1);
        self.row = v.cursor.map_or(last, |c| c.0.min(last));
        b += "\r";
        if last > self.row {
            b += &format!("\x1b[{}A", last - self.row);
        }
        if let Some((_, x)) = v.cursor {
            if x > 0 {
                b += &format!("\x1b[{x}C");
            }
            b += "\x1b[?25h";
        }
        self.prev = new;
        format!("\x1b[?2026h\x1b[?25l{b}\x1b[?2026l")
    }
    /// Retire de l'écran ce qui va être redessiné plus tard.
    fn wipe(&self) -> String {
        format!("\r{}\x1b[J\x1b[?25h", if self.row > 0 { format!("\x1b[{}A", self.row) } else { String::new() })
    }
    /// Place le curseur sous tout ce qui est affiché.
    fn leave(&self) -> String {
        let down = self.prev.len().saturating_sub(1).saturating_sub(self.row);
        format!("{}\r\n\x1b[?25h", if down > 0 { format!("\x1b[{down}B") } else { String::new() })
    }
}

pub fn press(k: event::KeyEvent) -> Option<Press> {
    let key = match k.code {
        KeyCode::Char(c) => Key::Char(c),
        KeyCode::Enter => Key::Enter,
        KeyCode::Tab => Key::Tab,
        KeyCode::BackTab => Key::BackTab,
        KeyCode::Esc => Key::Esc,
        KeyCode::Backspace => Key::Back,
        KeyCode::Delete => Key::Del,
        KeyCode::Left => Key::Left,
        KeyCode::Right => Key::Right,
        KeyCode::Up => Key::Up,
        KeyCode::Down => Key::Down,
        KeyCode::Home => Key::Home,
        KeyCode::End => Key::End,
        KeyCode::PageUp => Key::PageUp,
        KeyCode::PageDown => Key::PageDown,
        _ => return None,
    };
    let m = |x| k.modifiers.contains(x);
    let key = if let Key::Char(c) = key { if m(KeyModifiers::CONTROL) && !m(KeyModifiers::ALT) { Key::Char(c.to_ascii_lowercase()) } else { key } } else { key };
    Some(Press { key, ctrl: m(KeyModifiers::CONTROL), alt: m(KeyModifiers::ALT), shift: m(KeyModifiers::SHIFT) })
}
/// La console de Windows livre un collage touche par touche : une rafale qui contient un retour à la ligne en est un.
/// Une seule ligne suivie d'Entrée est une demande envoyée d'un bloc, par un programme qui pilote le terminal.
pub fn burst(l: &[Press]) -> Option<String> {
    let mut t = String::new();
    for p in l {
        match p.key {
            Key::Char(c) if p.ctrl == p.alt => t.push(c),
            Key::Enter => t.push('\n'),
            Key::Tab => t.push('\t'),
            _ => return None,
        }
    }
    let inner = t.trim_end_matches('\n');
    (t.chars().count() > 5 && inner.contains('\n') || t.chars().count() > 40 && inner == t).then(|| inner.to_owned())
}

struct Raw;
impl Raw {
    fn on() -> std::io::Result<Raw> {
        #[cfg(windows)]
        crossterm::ansi_support::supports_ansi();
        terminal::enable_raw_mode()?;
        crossterm::execute!(std::io::stdout(), event::EnableBracketedPaste)?;
        Ok(Raw)
    }
}
impl Drop for Raw {
    fn drop(&mut self) {
        let _ = crossterm::execute!(std::io::stdout(), event::DisableBracketedPaste);
        let _ = terminal::disable_raw_mode();
    }
}

fn copy(t: &str) {
    use std::process::{Command, Stdio};
    let (cmd, data) = if cfg!(windows) { ("clip.exe", std::iter::once(0xFEFFu16).chain(t.encode_utf16()).flat_map(u16::to_le_bytes).collect()) } else { ("pbcopy", t.as_bytes().to_vec()) };
    if let Ok(mut c) = Command::new(cmd).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
        let _ = c.stdin.take().map(|mut i| i.write_all(&data));
        let _ = c.wait();
    } else {
        print!("\x1b]52;c;{}\x07", crate::tools::base64(t.as_bytes()));
    }
}

/// Ouvre `t` dans l'éditeur choisi par l'utilisateur, et rend ce qu'il en a fait.
fn edit(cmd: &str, t: &str) -> Result<String, String> {
    let d = crate::skills::Temp::new().map_err(|e| e.to_string())?;
    let f = d.0.join("demande.md");
    std::fs::write(&f, t).map_err(|e| e.to_string())?;
    let w = crate::skills::words(cmd);
    let (p, a) = w.split_first().ok_or("éditeur vide")?;
    let s = std::process::Command::new(p).args(a).arg(&f).status().map_err(|e| format!("{p} : {e}"))?;
    if !s.success() {
        return Err(format!("{p} s'est arrêté sur une erreur"));
    }
    Ok(String::from_utf8_lossy(&std::fs::read(&f).map_err(|e| e.to_string())?).replace("\r\n", "\n").trim_end().to_owned())
}
/// Fait vivre l'interface jusqu'à ce que l'utilisateur quitte.
pub fn run(app: &mut App) -> std::io::Result<()> {
    let mut raw = Raw::on()?;
    app.terminal = true;
    let mut out = std::io::stdout();
    let mut screen = Screen::new(depth());
    write!(out, "\x1b]0;{}\x07\r\n", crate::ui::NAME)?;
    let (mut dirty, mut drawn) = (true, Instant::now());
    while !app.quit {
        dirty |= app.tick();
        if let Some(t) = app.clip.take() {
            copy(&t);
        }
        if let Some(t) = app.outside.take() {
            let own = ["VISUAL", "EDITOR"].iter().find_map(|k| std::env::var(k).ok()).filter(|v| !v.trim().is_empty());
            match own.or_else(|| (!cfg!(any(windows, target_os = "macos"))).then(|| "vi".into())) {
                None => app.open_editor(t),
                Some(cmd) => {
                    // Cet éditeur prend le terminal : on le lui laisse, puis on redessine tout.
                    out.write_all(screen.wipe().as_bytes())?;
                    out.flush()?;
                    drop(raw);
                    let r = edit(&cmd, &t);
                    raw = Raw::on()?;
                    match r {
                        Ok(t) => app.input.set(&t),
                        Err(e) => app.paste_error(&e),
                    }
                    screen = Screen::new(depth());
                }
            }
            dirty = true;
        }
        if dirty {
            let (c, r) = terminal::size()?;
            let v = app.view(c.max(20) as usize, r.max(6) as usize);
            out.write_all(screen.frame(&v).as_bytes())?;
            out.flush()?;
            drawn = Instant::now();
        }
        if !event::poll(app.pace().saturating_sub(drawn.elapsed()).max(Duration::from_millis(1)))? {
            // Les animations avancent même sans évènement.
            dirty = app.busy();
            continue;
        }
        let mut keys = vec![];
        loop {
            match event::read()? {
                Event::Key(k) if k.kind != KeyEventKind::Release => keys.extend(press(k)),
                Event::Paste(t) => {
                    keys.drain(..).for_each(|p| app.key(p));
                    app.paste(&t);
                }
                _ => {}
            }
            // Un collage arrive en plusieurs paquets rapprochés.
            if !event::poll(Duration::from_millis(if keys.len() > 3 { 12 } else { 0 }))? {
                break;
            }
        }
        match burst(&keys) {
            Some(t) => app.paste(&t),
            None => keys.into_iter().for_each(|p| app.key(p)),
        }
        dirty = true;
    }
    out.write_all(screen.leave().as_bytes())?;
    out.flush()?;
    drop(raw);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::PLAIN;

    /// Un terminal minimal : assez pour vérifier ce que l'écran montre vraiment.
    struct Tty {
        cells: Vec<Vec<char>>,
        y: usize,
        x: usize,
        w: usize,
    }
    impl Tty {
        fn feed(&mut self, t: &str) {
            let mut it = t.chars().peekable();
            while let Some(c) = it.next() {
                while self.cells.len() <= self.y {
                    self.cells.push(vec![' '; self.w]);
                }
                match c {
                    '\r' => self.x = 0,
                    '\n' => self.y += 1,
                    '\x1b' => {
                        it.next();
                        let mut a = String::new();
                        let e = loop {
                            let c = it.next().unwrap();
                            if c.is_ascii_alphabetic() { break c } else { a.push(c) }
                        };
                        let n = a.parse().unwrap_or(1);
                        match e {
                            'A' => self.y -= n,
                            'B' => self.y += n,
                            'C' => self.x += n,
                            'J' => {
                                self.cells.truncate(self.y + 1);
                                self.cells[self.y][self.x.min(self.w)..].fill(' ');
                            }
                            'K' => self.cells[self.y].fill(' '),
                            _ => {}
                        }
                    }
                    c => {
                        assert!(self.x < self.w, "ligne trop longue");
                        self.cells[self.y][self.x] = c;
                        self.x += 1;
                    }
                }
            }
        }
        fn text(&self) -> String {
            self.cells.iter().map(|l| l.iter().collect::<String>().trim_end().to_owned()).collect::<Vec<_>>().join("\n").trim_end().to_owned()
        }
    }

    #[test]
    fn the_screen_shows_exactly_the_view() {
        let (mut s, mut t) = (Screen::new(Depth::None), Tty { cells: vec![], y: 0, x: 0, w: 6 });
        let mut all: Vec<String> = vec![];
        let steps: [(&[&str], &[&str], Option<(usize, usize)>); 7] = [(&["a"], &["b", "cccccc"], Some((0, 1))), (&[], &["b", "d", "eeeeee"], Some((2, 6))), (&["f", "g"], &["eeeeee"], None), (&[], &["x", "y", "z"], Some((1, 0))), (&[], &["x"], Some((0, 0))), (&[], &["x", "zzzzzz"], Some((1, 2))), (&["fin"], &[], None)];
        for (fixed, live, cursor) in steps {
            let l = |v: &[&str]| v.iter().map(|x| Line::of(*x, PLAIN)).collect::<Vec<_>>();
            t.feed(&s.frame(&View { epoch: 1, fixed: l(fixed), live: l(live), cursor }));
            all.extend(fixed.iter().map(|x| x.to_string()));
            assert_eq!(t.text(), all.iter().cloned().chain(live.iter().map(|x| x.to_string())).collect::<Vec<_>>().join("\n"));
            if let Some((y, x)) = cursor {
                assert_eq!((t.y, t.x), (all.len() + y, x));
            }
        }
    }

    #[test]
    fn a_burst_is_a_paste() {
        let k = |t: &str| t.chars().map(|c| Press::of(if c == '\n' { Key::Enter } else { Key::Char(c) })).collect::<Vec<_>>();
        assert_eq!(burst(&k("un\ndeux\n")).as_deref(), Some("un\ndeux"));
        assert!(burst(&k(&format!("{}\n", "mot ".repeat(20)))).is_none() && burst(&k(&"mot ".repeat(20))).is_some());
        assert!(burst(&k("bonjour\n")).is_none() && burst(&k("a\n")).is_none());
    }
}
