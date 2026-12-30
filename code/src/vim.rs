//! Le mode vim de la saisie : NORMAL, INSERT, VISUAL et VISUAL LINE, avec opérateurs, objets et répétition.

use crate::editor::{Editor, Key, Press};

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum State {
    #[default]
    Insert,
    Normal,
    Visual,
    Lines,
}
#[derive(Default)]
pub struct Vim {
    pub state: State,
    /// Touches d'une commande pas encore complète.
    keys: String,
    /// Autre bout de la sélection.
    from: usize,
    find: Option<(char, char)>,
    yank: (String, bool),
    /// Dernier changement, pour « . » : ses touches, puis le texte tapé.
    last: String,
    typed: Option<(String, usize)>,
    undo: Vec<(String, usize)>,
}

fn class(c: char, big: bool) -> u8 {
    if c.is_whitespace() { 0 } else if big || c.is_alphanumeric() || c == '_' { 1 } else { 2 }
}
/// Position de chaque caractère, et la fin.
struct Text<'a>(&'a str);
impl Text<'_> {
    fn at(&self, i: usize) -> Option<char> {
        self.0[i..].chars().next()
    }
    fn next(&self, i: usize) -> usize {
        self.at(i).map_or(i, |c| i + c.len_utf8())
    }
    fn prev(&self, i: usize) -> usize {
        self.0[..i].char_indices().next_back().map_or(0, |c| c.0)
    }
    fn start(&self, i: usize) -> usize {
        self.0[..i].rfind('\n').map_or(0, |x| x + 1)
    }
    fn end(&self, i: usize) -> usize {
        self.0[i..].find('\n').map_or(self.0.len(), |x| i + x)
    }
    fn indent(&self, i: usize) -> usize {
        let (a, b) = (self.start(i), self.end(i));
        a + self.0[a..b].len() - self.0[a..b].trim_start().len()
    }
    fn word(&self, mut i: usize, big: bool) -> usize {
        let Some(c) = self.at(i) else { return i };
        let k = class(c, big);
        while k != 0 && self.at(i).is_some_and(|c| class(c, big) == k) {
            i = self.next(i);
        }
        while self.at(i).is_some_and(|c| class(c, big) == 0) {
            i = self.next(i);
        }
        i
    }
    fn back(&self, mut i: usize, big: bool) -> usize {
        while i > 0 && self.at(self.prev(i)).is_some_and(|c| class(c, big) == 0) {
            i = self.prev(i);
        }
        let k = self.at(self.prev(i)).map_or(0, |c| class(c, big));
        while i > 0 && self.at(self.prev(i)).is_some_and(|c| class(c, big) == k) {
            i = self.prev(i);
        }
        i
    }
    /// Dernier caractère du mot suivant.
    fn last(&self, i: usize, big: bool) -> usize {
        let mut i = self.next(i);
        while self.at(i).is_some_and(|c| class(c, big) == 0) {
            i = self.next(i);
        }
        let k = self.at(i).map_or(0, |c| class(c, big));
        while self.at(self.next(i)).is_some_and(|c| class(c, big) == k) {
            i = self.next(i);
        }
        i.min(self.0.len())
    }
    fn vertical(&self, i: usize, down: bool) -> Option<usize> {
        let col = self.0[self.start(i)..i].chars().count();
        let to = if down { Some(self.end(i) + 1).filter(|x| *x <= self.0.len())? } else { self.start(self.start(i).checked_sub(1)?) };
        let line = &self.0[to..self.end(to)];
        Some(line.char_indices().nth(col).map_or(to + line.len(), |c| to + c.0))
    }
    /// La parenthèse qui répond à celle de `i`, ou à la première qui suit sur la ligne.
    fn pair(&self, i: usize) -> Option<usize> {
        let i = i + self.0[i..self.end(i)].find(['(', ')', '[', ']', '{', '}'])?;
        let c = self.at(i)?;
        let k = "()[]{}".find(c)?;
        let other = "()[]{}".as_bytes()[k ^ 1] as char;
        let mut deep = 0;
        let mut step = |x: char| {
            deep += (x == c) as i32 - (x == other) as i32;
            deep == 0
        };
        if k % 2 == 0 { self.0[i..].char_indices().find(|(_, x)| step(*x)).map(|x| i + x.0) } else { self.0[..=i].char_indices().rev().find(|(_, x)| step(*x)).map(|x| x.0) }
    }
    /// Ce que couvre un objet : `iw`, `a"`, `i(`…
    fn object(&self, i: usize, around: bool, what: char) -> Option<(usize, usize)> {
        match what {
            'w' | 'W' => {
                let big = what == 'W';
                let k = class(self.at(i)?, big);
                let same = |c: char, k: u8| c != '\n' && class(c, big) == k;
                let (mut a, mut b) = (i, i);
                while a > 0 && same(self.at(self.prev(a))?, k) {
                    a = self.prev(a);
                }
                while self.at(b).is_some_and(|c| same(c, k)) {
                    b = self.next(b);
                }
                if around {
                    let was = b;
                    while self.at(b).is_some_and(|c| same(c, 0)) {
                        b = self.next(b);
                    }
                    while b == was && a > 0 && self.at(self.prev(a)).is_some_and(|c| same(c, 0)) {
                        a = self.prev(a);
                    }
                }
                Some((a, b))
            }
            '"' | '\'' | '`' => {
                let (s, e) = (self.start(i), self.end(i));
                let at: Vec<usize> = self.0[s..e].match_indices(what).map(|x| s + x.0).collect();
                let p = at.chunks_exact(2).find(|p| i <= p[1])?;
                Some(if around { (p[0], p[1] + 1) } else { (p[0] + 1, p[1]) })
            }
            _ => {
                let (o, c) = match what { '(' | ')' | 'b' => ('(', ')'), '[' | ']' => ('[', ']'), '{' | '}' | 'B' => ('{', '}'), '<' | '>' => ('<', '>'), _ => return None };
                let mut deep = 0;
                let a = if self.at(i) == Some(o) { i } else {
                    self.0[..i].char_indices().rev().find(|(_, x)| {
                        deep += (*x == c) as i32 - (*x == o) as i32;
                        deep < 0
                    })?.0
                };
                deep = 0;
                let b = a + self.0[a..].char_indices().find(|(_, x)| {
                    deep += (*x == o) as i32 - (*x == c) as i32;
                    deep == 0
                })?.0;
                Some(if around { (a, b + 1) } else { (a + 1, b) })
            }
        }
    }
}

enum Go {
    /// Position, et si le caractère d'arrivée est compris dans l'opération.
    To(usize, bool),
    /// Lignes entières jusqu'à cette position.
    Rows(usize),
    Span(usize, usize),
    More,
    Bad,
}

impl Vim {
    /// Ce qui s'affiche sous la saisie.
    pub fn name(&self) -> &'static str {
        match self.state {
            State::Insert => "-- INSERT --",
            State::Normal => "",
            State::Visual => "-- VISUAL --",
            State::Lines => "-- VISUAL LINE --",
        }
    }
    /// La sélection, pour l'afficher.
    pub fn span(&self, e: &Editor) -> Option<(usize, usize)> {
        let t = Text(&e.text);
        let (a, b) = (self.from.min(e.at).min(e.text.len()), self.from.max(e.at).min(e.text.len()));
        match self.state {
            State::Visual => Some((a, t.next(b))),
            State::Lines => Some((t.start(a), t.end(b))),
            _ => None,
        }
    }
    /// Aucune commande n'est commencée.
    pub fn idle(&self) -> bool {
        self.keys.is_empty()
    }
    pub fn reset(&mut self) {
        *self = Vim { yank: std::mem::take(&mut self.yank), last: std::mem::take(&mut self.last), ..Default::default() };
    }
    /// Traite une touche. Faux : elle garde son sens habituel.
    pub fn press(&mut self, e: &mut Editor, p: Press) -> bool {
        let esc = p.key == Key::Esc || p.ctrl && !p.alt && p.key == Key::Char('[');
        if self.state == State::Insert {
            if !esc {
                return false;
            }
            if let Some((was, at)) = self.typed.take() {
                // Le texte tapé d'un seul tenant fait partie du changement à répéter.
                let new = e.text.len().checked_sub(was.len()).and_then(|n| e.text.get(at..at + n)).filter(|n| was.get(..at) == e.text.get(..at) && !n.contains('\u{1b}'));
                self.last += new.unwrap_or("");
                self.last.push('\u{1b}');
            }
            self.state = State::Normal;
            let t = Text(&e.text);
            if e.at > t.start(e.at) {
                e.at = t.prev(e.at);
            }
            return true;
        }
        if esc {
            // Au repos, Échap garde son rôle : interrompre, revenir en arrière.
            let idle = self.state == State::Normal && self.keys.is_empty();
            self.keys.clear();
            self.state = State::Normal;
            return !idle;
        }
        let c = match p.key {
            Key::Char('r') if p.ctrl => return false,
            Key::Char(c) if p.ctrl == p.alt => c,
            Key::Left | Key::Back => 'h',
            Key::Right => 'l',
            Key::Up if self.state != State::Normal => 'k',
            Key::Down if self.state != State::Normal => 'j',
            Key::Home => '0',
            Key::End => '$',
            Key::Del => 'x',
            _ => return false,
        };
        self.keys.push(c);
        let keys = std::mem::take(&mut self.keys);
        if !self.run(e, &keys) {
            self.keys = keys;
        }
        if self.state != State::Insert {
            let t = Text(&e.text);
            // Le curseur reste sur un caractère.
            if self.state == State::Normal && e.at > t.start(e.at) && e.at == t.end(e.at) {
                e.at = t.prev(e.at);
            }
        }
        true
    }
    fn save(&mut self, e: &Editor) {
        self.undo.push((e.text.clone(), e.at));
        if self.undo.len() > 200 {
            self.undo.remove(0);
        }
    }
    fn insert(&mut self, e: &Editor) {
        self.state = State::Insert;
        self.typed = Some((e.text.clone(), e.at));
    }
    /// Où mène un déplacement.
    fn go(&mut self, e: &Editor, m: &str, n: usize, op: bool) -> Go {
        let t = Text(&e.text);
        let mut c = m.chars();
        let (k, x) = (c.next().unwrap_or(' '), c.next());
        let mut i = e.at;
        let times = |mut i: usize, f: &dyn Fn(usize) -> usize| {
            for _ in 0..n.min(10_000) {
                i = f(i);
            }
            i
        };
        match k {
            'h' => Go::To(times(i, &|i| if i > t.start(i) { t.prev(i) } else { i }), false),
            'l' | ' ' => Go::To(times(i, &|i| if i < t.end(i) { t.next(i) } else { i }), false),
            'j' | 'k' => {
                for _ in 0..n {
                    let Some(to) = t.vertical(i, k == 'j') else { break };
                    i = to;
                }
                if op { Go::Rows(i) } else { Go::To(i, false) }
            }
            'w' | 'W' => {
                let to = times(i, &|i| t.word(i, k == 'W'));
                // « dw » sur le dernier mot d'une ligne ne prend pas la ligne suivante.
                Go::To(if op && t.0[i..to].contains('\n') { t.end(t.prev(t.0[..to].trim_end().len()).max(i)) } else { to }, false)
            }
            'b' | 'B' => Go::To(times(i, &|i| t.back(i, k == 'B')), false),
            'e' | 'E' => Go::To(times(i, &|i| t.last(i, k == 'E')), true),
            '0' => Go::To(t.start(i), false),
            '^' => Go::To(t.indent(i), false),
            '$' => Go::To(t.end(i), false),
            'G' => if op { Go::Rows(t.0.len()) } else { Go::To(t.start(t.0.len()), false) },
            '%' => t.pair(i).map_or(Go::Bad, |to| if to < i { Go::Span(to, t.next(i)) } else { Go::To(to, true) }),
            'g' => match x {
                None => Go::More,
                Some('g') => if op { Go::Rows(0) } else { Go::To(0, false) },
                _ => Go::Bad,
            },
            'f' | 'F' | 't' | 'T' | ';' | ',' => {
                let (k, x) = match (k, x) {
                    (';' | ',', _) => {
                        let Some((f, x)) = self.find else { return Go::Bad };
                        (if k == ',' { if f.is_lowercase() { f.to_ascii_uppercase() } else { f.to_ascii_lowercase() } } else { f }, x)
                    }
                    (_, None) => return Go::More,
                    (_, Some(x)) => {
                        self.find = Some((k, x));
                        (k, x)
                    }
                };
                let (a, b) = (t.start(i), t.end(i));
                let to = if k.is_lowercase() { t.0[t.next(i).min(b)..b].match_indices(x).nth(n - 1).map(|h| t.next(i) + h.0) } else { t.0[a..i].rmatch_indices(x).nth(n - 1).map(|h| a + h.0) };
                to.map_or(Go::Bad, |to| match k { 't' => Go::To(t.prev(to), true), 'T' => Go::To(t.next(to), false), 'f' => Go::To(to, true), _ => Go::To(to, false) })
            }
            'i' | 'a' if op || self.state != State::Normal => match x {
                None => Go::More,
                Some(x) => t.object(i, k == 'a', x).map_or(Go::Bad, |(a, b)| Go::Span(a, b)),
            },
            _ => Go::Bad,
        }
    }
    /// Applique d, c, y, > ou < entre `a` et `b`.
    fn apply(&mut self, e: &mut Editor, op: char, a: usize, b: usize, rows: bool) {
        let (mut a, mut b) = (a.min(b), a.max(b));
        if rows {
            let t = Text(&e.text);
            (a, b) = (t.start(a), t.end(b));
        }
        if op == '>' || op == '<' {
            self.save(e);
            let t = Text(&e.text);
            let (a, b) = (t.start(a), t.end(b));
            let new = e.text[a..b].split('\n').map(|l| if op == '<' { l.strip_prefix("  ").unwrap_or(l.trim_start_matches(' ')).to_owned() } else if l.is_empty() { String::new() } else { format!("  {l}") }).collect::<Vec<_>>().join("\n");
            e.text.replace_range(a..b, &new);
            e.at = Text(&e.text).indent(a);
            return;
        }
        self.yank = (e.text[a..b].to_owned(), rows);
        if op == 'y' {
            e.at = a;
            return;
        }
        self.save(e);
        if rows && op == 'd' {
            // La ligne part avec un de ses retours.
            if b < e.text.len() { b += 1 } else if a > 0 { a -= 1 }
        }
        e.text.replace_range(a..b, "");
        e.at = if rows && op == 'd' { let t = Text(&e.text); t.indent(a.min(e.text.len())) } else { a };
        if op == 'c' {
            self.insert(e);
        }
    }
    fn paste(&mut self, e: &mut Editor, after: bool, n: usize) {
        let (y, rows) = self.yank.clone();
        if y.is_empty() && !rows {
            return;
        }
        self.save(e);
        let t = Text(&e.text);
        if rows {
            let block = vec![y; n].join("\n");
            if after {
                let i = t.end(e.at);
                e.text.insert_str(i, &format!("\n{block}"));
                e.at = i + 1;
            } else {
                let i = t.start(e.at);
                e.text.insert_str(i, &format!("{block}\n"));
                e.at = i;
            }
        } else {
            let i = if after && e.at < t.end(e.at) { t.next(e.at) } else { e.at };
            let block = y.repeat(n);
            e.text.insert_str(i, &block);
            e.at = Text(&e.text).prev(i + block.len());
        }
    }
    /// Exécute une commande. Faux s'il manque des touches.
    fn run(&mut self, e: &mut Editor, all: &str) -> bool {
        let digits = |s: &str| if s.starts_with('0') { 0 } else { s.chars().take_while(char::is_ascii_digit).count() };
        let d = digits(all);
        let (n1, rest) = (all[..d].parse::<usize>().unwrap_or(1).min(9999), &all[d..]);
        let Some(k) = rest.chars().next() else { return false };
        let tail = &rest[k.len_utf8()..];
        let changes = !matches!(k, 'y' | 'v' | 'V' | 'u' | '.' | 'h' | 'l' | 'j' | 'k' | 'w' | 'W' | 'b' | 'B' | 'e' | 'E' | '0' | '^' | '$' | 'g' | 'G' | '%' | 'f' | 'F' | 't' | 'T' | ';' | ',' | ' ' | '/');
        let visual = self.state != State::Normal;
        if visual {
            return self.visual(e, k, tail, n1);
        }
        let at = e.at;
        let note = |me: &mut Vim| if changes { me.last = all.to_owned() };
        match k {
            'i' | 'a' | 'I' | 'A' | 'o' | 'O' => {
                note(self);
                self.save(e);
                let t = Text(&e.text);
                match k {
                    'a' if at < t.end(at) => e.at = t.next(at),
                    'I' => e.at = t.indent(at),
                    'A' => e.at = t.end(at),
                    'o' => {
                        e.at = t.end(at) + 1;
                        e.text.insert(e.at - 1, '\n');
                    }
                    'O' => {
                        e.at = t.start(at);
                        e.text.insert(e.at, '\n');
                    }
                    _ => {}
                }
                self.insert(e);
            }
            'v' | 'V' => {
                self.from = at;
                self.state = if k == 'v' { State::Visual } else { State::Lines };
            }
            'x' | 'X' | 's' => {
                note(self);
                let t = Text(&e.text);
                let mut to = at;
                for _ in 0..n1 {
                    to = if k == 'X' { if to > t.start(at) { t.prev(to) } else { to } } else if to < t.end(at) { t.next(to) } else { to };
                }
                if to != at || k == 's' {
                    self.apply(e, if k == 's' { 'c' } else { 'd' }, at, to, false);
                }
            }
            'D' | 'C' | 'S' | 'Y' => {
                note(self);
                let end = Text(&e.text).end(at);
                match k {
                    'S' => self.apply(e, 'c', at, at, true),
                    'Y' => {
                        self.apply(e, 'y', at, at, true);
                        e.at = at;
                    }
                    _ => self.apply(e, if k == 'D' { 'd' } else { 'c' }, at, end, false),
                }
            }
            'r' => {
                let Some(c) = tail.chars().next() else { return false };
                note(self);
                let t = Text(&e.text);
                if at < t.end(at) {
                    let to = t.next(at);
                    self.save(e);
                    e.text.replace_range(at..to, c.encode_utf8(&mut [0; 4]));
                }
            }
            '~' => {
                note(self);
                self.save(e);
                for _ in 0..n1 {
                    let t = Text(&e.text);
                    let Some(c) = t.at(e.at).filter(|c| *c != '\n') else { break };
                    let to = t.next(e.at);
                    let new: String = if c.is_uppercase() { c.to_lowercase().collect() } else { c.to_uppercase().collect() };
                    e.text.replace_range(e.at..to, &new);
                    e.at += new.len();
                }
            }
            'J' => {
                note(self);
                self.save(e);
                for _ in 0..n1.max(2) - 1 {
                    let i = Text(&e.text).end(e.at);
                    if i < e.text.len() {
                        let skip = e.text[i + 1..].len() - e.text[i + 1..].trim_start_matches([' ', '\t']).len();
                        e.text.replace_range(i..i + 1 + skip, " ");
                        e.at = i;
                    }
                }
            }
            'p' | 'P' => {
                note(self);
                self.paste(e, k == 'p', n1.min(100));
            }
            'u' => {
                for _ in 0..n1 {
                    let Some((t, at)) = self.undo.pop() else { break };
                    (e.text, e.at) = (t, at);
                }
            }
            '.' => {
                let last = self.last.clone();
                let head = last.split('\u{1b}').next().unwrap_or("").to_owned();
                for _ in 0..n1.min(100) {
                    self.again(e, &head);
                }
                self.last = last;
            }
            'd' | 'c' | 'y' | '>' | '<' => {
                let d = digits(tail);
                let n = n1 * tail[..d].parse::<usize>().unwrap_or(1).clamp(1, 9999);
                let m = &tail[d..];
                let Some(x) = m.chars().next() else { return false };
                if x == k {
                    let t = Text(&e.text);
                    let mut to = at;
                    for _ in 1..n {
                        to = t.vertical(to, true).unwrap_or(to);
                    }
                    note(self);
                    self.apply(e, k, at, to, true);
                    if k == 'y' {
                        e.at = at;
                    }
                    return true;
                }
                // « cw » s'arrête à la fin du mot.
                let m = if k == 'c' && Text(&e.text).at(at).is_some_and(|c| !c.is_whitespace()) { m.replacen('w', "e", (x == 'w') as usize).replacen('W', "E", (x == 'W') as usize) } else { m.to_owned() };
                // Sur la dernière lettre d'un mot, « e » irait au mot suivant.
                let t = Text(&e.text);
                let alone = k == 'c' && matches!(x, 'w' | 'W') && n == 1 && t.at(t.next(at)).is_none_or(|c| class(c, x == 'W') != class(t.at(at).unwrap_or(' '), x == 'W')) && t.at(at).is_some_and(|c| !c.is_whitespace());
                let to = if alone { Go::To(at, true) } else { self.go(e, &m, n, true) };
                let t = Text(&e.text);
                match to {
                    Go::More => return false,
                    Go::Bad => {}
                    Go::To(to, whole) => {
                        note(self);
                        let to = if whole && to < e.text.len() { t.next(to) } else { to };
                        self.apply(e, k, at, to, false);
                    }
                    Go::Rows(to) => {
                        note(self);
                        self.apply(e, k, at, to, true);
                    }
                    Go::Span(a, b) => {
                        note(self);
                        self.apply(e, k, a, b, false);
                    }
                }
            }
            _ => match self.go(e, rest, n1, false) {
                Go::More => return false,
                Go::To(i, _) | Go::Rows(i) => e.at = i,
                Go::Span(a, _) => e.at = a,
                Go::Bad => {}
            },
        }
        true
    }
    /// Rejoue le dernier changement : sa commande, puis ce qui avait été tapé.
    fn again(&mut self, e: &mut Editor, head: &str) {
        for (i, c) in head.char_indices() {
            if self.state == State::Insert {
                let t = &head[i..];
                e.text.insert_str(e.at, t);
                e.at += t.len();
                break;
            }
            self.keys.push(c);
            let keys = std::mem::take(&mut self.keys);
            if !self.run(e, &keys) {
                self.keys = keys;
            }
        }
        if self.state == State::Insert {
            self.state = State::Normal;
            self.typed = None;
            let t = Text(&e.text);
            if e.at > t.start(e.at) {
                e.at = t.prev(e.at);
            }
        }
    }
    fn visual(&mut self, e: &mut Editor, k: char, tail: &str, n: usize) -> bool {
        let rows = self.state == State::Lines;
        let (a, b) = self.span(e).unwrap_or((e.at, e.at));
        let mut done = true;
        match k {
            'v' if !rows => {}
            'V' if rows => {}
            'v' | 'V' => {
                self.state = if k == 'v' { State::Visual } else { State::Lines };
                done = false;
            }
            'o' => {
                std::mem::swap(&mut self.from, &mut e.at);
                done = false;
            }
            'd' | 'x' | 'c' | 's' | 'y' | '>' | '<' => {
                self.state = State::Normal;
                self.last.clear();
                self.apply(e, match k { 'x' => 'd', 's' => 'c', k => k }, a, if rows { b.min(e.text.len()) } else { b }, rows);
                return true;
            }
            'p' | 'P' => {
                let y = std::mem::take(&mut self.yank);
                self.apply(e, 'c', a, b, false);
                self.state = State::Normal;
                self.typed = None;
                self.undo.last_mut().iter_mut().for_each(|u| u.1 = a);
                e.text.insert_str(e.at, &y.0);
                self.yank = y;
            }
            'r' | '~' | 'u' | 'U' => {
                let c = tail.chars().next();
                if k == 'r' && c.is_none() {
                    return false;
                }
                self.save(e);
                let new: String = e.text[a..b].chars().flat_map(|x| -> Vec<char> { match k { _ if x == '\n' => vec![x], 'r' => vec![c.unwrap()], 'u' => x.to_lowercase().collect(), 'U' => x.to_uppercase().collect(), _ if x.is_uppercase() => x.to_lowercase().collect(), _ => x.to_uppercase().collect() } }).collect();
                e.text.replace_range(a..b, &new);
                e.at = a;
            }
            'J' => {
                self.save(e);
                let new = e.text[a..b].split('\n').map(str::trim).collect::<Vec<_>>().join(" ");
                e.text.replace_range(a..b, &new);
                e.at = a;
            }
            _ => {
                done = false;
                match self.go(e, &format!("{k}{tail}"), n, false) {
                    Go::More => return false,
                    Go::To(i, _) | Go::Rows(i) => e.at = i,
                    Go::Span(a, b) => {
                        self.from = a;
                        e.at = Text(&e.text).prev(b).max(a);
                    }
                    Go::Bad => {}
                }
            }
        }
        if done {
            self.state = State::Normal;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tape `keys` en mode NORMAL au début de `t`. « ␛ » est Échap.
    fn go(t: &str, keys: &str) -> (String, usize) {
        let mut e = Editor::default();
        e.text = t.into();
        let mut v = Vim { state: State::Normal, ..Default::default() };
        for c in keys.chars() {
            let p = Press::of(if c == '␛' { Key::Esc } else { Key::Char(c) });
            if !v.press(&mut e, p) && c != '␛' {
                e.press(p);
            }
            assert!(e.text.is_char_boundary(e.at) && e.at <= e.text.len(), "{keys}");
        }
        (e.text, e.at)
    }
    #[test]
    fn motions_and_operators() {
        let t = "un deux, trois\n  quatre (cinq six) \"sept\"\nhuit";
        for (keys, out, at) in [
            ("w", t, 3), ("ww", t, 7), ("W", t, 3), ("WW", t, 9), ("e", t, 1), ("$", t, 13), ("$b", t, 9), ("j^", t, 17), ("G", t, 42), ("Ggg", t, 0), ("fd", t, 3), ("td", t, 2), ("2;", t, 0), ("jf(%", t, 33), ("3l", t, 3),
            ("dw", "deux, trois\n  quatre (cinq six) \"sept\"\nhuit", 0), ("wd$", "un \n  quatre (cinq six) \"sept\"\nhuit", 2), ("dd", "  quatre (cinq six) \"sept\"\nhuit", 2), ("2dd", "huit", 0), ("Gdd", "un deux, trois\n  quatre (cinq six) \"sept\"", 17),
            ("jfidi(", "un deux, trois\n  quatre () \"sept\"\nhuit", 25), ("jf\"ci\"8␛", "un deux, trois\n  quatre (cinq six) \"8\"\nhuit", 36), ("cwdes␛", "des deux, trois\n  quatre (cinq six) \"sept\"\nhuit", 2),
            ("daw", "deux, trois\n  quatre (cinq six) \"sept\"\nhuit", 0), ("xp", "nu deux, trois\n  quatre (cinq six) \"sept\"\nhuit", 1), ("yyP", "un deux, trois\nun deux, trois\n  quatre (cinq six) \"sept\"\nhuit", 0), ("rU~", "un deux, trois\n  quatre (cinq six) \"sept\"\nhuit", 1),
            ("dwu", t, 0), ("cwx␛w.", "x x, trois\n  quatre (cinq six) \"sept\"\nhuit", 2), ("x..", "deux, trois\n  quatre (cinq six) \"sept\"\nhuit", 0), ("vly$p", "un deux, troisun\n  quatre (cinq six) \"sept\"\nhuit", 15), ("Vjd", "huit", 0), ("viwU", "UN deux, trois\n  quatre (cinq six) \"sept\"\nhuit", 0),
            (">>", "  un deux, trois\n  quatre (cinq six) \"sept\"\nhuit", 2), ("j<<", "un deux, trois\nquatre (cinq six) \"sept\"\nhuit", 15), ("J", "un deux, trois quatre (cinq six) \"sept\"\nhuit", 14), ("ofin␛", "un deux, trois\nfin\n  quatre (cinq six) \"sept\"\nhuit", 17),
        ] {
            let r = go(t, keys);
            assert_eq!((r.0.as_str(), r.1), (out, at), "{keys}");
        }
    }
    #[test]
    fn nothing_breaks_on_odd_text() {
        let keys: Vec<String> = "hjklwWbBeE0^$G%xXDCSYpPJu.~".chars().map(String::from).chain(["gg", "dd", "dw", "cw␛", "diw", "daw", "di(", "ci\"é␛", "d%", "dG", "dgg", "yyp", "vjd", "Vp", "fé", "dté", "3x", ">j", "vaw~", "ré", "o␛", "O␛"].map(String::from)).collect();
        for t in ["", "é", "\n", "\n\n", "é\n\nà (ç", "  ", "a)", "\"é\"", "日本 語\n"] {
            for a in &keys {
                for b in &keys {
                    go(t, &format!("{a}{b}"));
                    go(t, &format!("G${a}{b}.u"));
                }
            }
        }
    }
}
