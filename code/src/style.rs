//! Texte coloré, sans rien savoir de l'endroit où il s'affichera : terminal ou fenêtre.

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rgb(pub u8, pub u8, pub u8);

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Style {
    /// `None` : la couleur normale du texte.
    pub fg: Option<Rgb>,
    pub bg: Option<Rgb>,
    pub bold: bool,
    pub italic: bool,
    pub under: bool,
    pub strike: bool,
    pub invert: bool,
}
impl Style {
    pub fn fg(c: Rgb) -> Style {
        Style { fg: Some(c), ..Default::default() }
    }
    pub fn bold(mut self) -> Style {
        self.bold = true;
        self
    }
    pub fn italic(mut self) -> Style {
        self.italic = true;
        self
    }
    pub fn on(mut self, c: Rgb) -> Style {
        self.bg = Some(c);
        self
    }
}
pub const PLAIN: Style = Style { fg: None, bg: None, bold: false, italic: false, under: false, strike: false, invert: false };

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Span {
    pub text: String,
    pub style: Style,
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Line {
    pub spans: Vec<Span>,
    /// Couleur de fond jusqu'au bord droit.
    pub fill: Option<Rgb>,
}
impl Line {
    pub fn new() -> Line {
        Line::default()
    }
    pub fn of(text: impl Into<String>, style: Style) -> Line {
        Line::new().add(text, style)
    }
    pub fn add(mut self, text: impl Into<String>, style: Style) -> Line {
        self.push(text, style);
        self
    }
    pub fn push(&mut self, text: impl Into<String>, style: Style) {
        let text = text.into();
        if text.is_empty() {
            return;
        }
        match self.spans.last_mut() {
            Some(s) if s.style == style => s.text += &text,
            _ => self.spans.push(Span { text, style }),
        }
    }
    pub fn width(&self) -> usize {
        self.spans.iter().map(|s| s.text.width()).sum()
    }
    pub fn text(&self) -> String {
        self.spans.iter().map(|s| s.text.as_str()).collect()
    }
    /// Ajoute un début de ligne.
    pub fn after(mut self, text: &str, style: Style) -> Line {
        self.spans.insert(0, Span { text: text.into(), style });
        self
    }
    /// Coupe à `max` colonnes, avec « … » s'il manque quelque chose.
    pub fn cut(mut self, max: usize) -> Line {
        if self.width() <= max {
            return self;
        }
        let mut left = max.saturating_sub(1);
        let mut out = vec![];
        for mut s in self.spans {
            let w = s.text.width();
            if w <= left {
                left -= w;
                out.push(s);
                continue;
            }
            s.text = clip(&s.text, left).to_owned() + "…";
            out.push(s);
            break;
        }
        self.spans = out;
        self
    }
    /// Répartit sur plusieurs lignes d'au plus `max` colonnes, aux espaces quand c'est possible.
    pub fn wrap(&self, max: usize) -> Vec<Line> {
        let max = max.max(4);
        if self.width() <= max {
            return vec![self.clone()];
        }
        let chars: Vec<(char, Style)> = self.spans.iter().flat_map(|s| s.text.chars().map(|c| (c, s.style))).collect();
        let (mut out, mut from) = (vec![], 0);
        while from < chars.len() {
            let (mut w, mut to, mut space) = (0, from, None);
            while to < chars.len() {
                let n = chars[to].0.width().unwrap_or(0);
                if w + n > max {
                    break;
                }
                w += n;
                if chars[to].0 == ' ' {
                    space = Some(to);
                }
                to += 1;
            }
            // Un mot entier passe à la ligne, sauf s'il est à lui seul plus long que la ligne.
            let (end, next) = if to == chars.len() || chars[to].0 == ' ' {
                (to, to)
            } else {
                space.filter(|s| *s > from).map_or((to.max(from + 1), to.max(from + 1)), |s| (s, s + 1))
            };
            let mut l = Line { fill: self.fill, ..Default::default() };
            let mut run = String::new();
            for (i, (c, s)) in chars[from..end].iter().enumerate() {
                run.push(*c);
                if chars[from..end].get(i + 1).is_none_or(|n| n.1 != *s) {
                    l.push(std::mem::take(&mut run), *s);
                }
            }
            out.push(l);
            from = next;
            while from < chars.len() && next == end && chars[from].0 == ' ' && !out.is_empty() {
                from += 1;
            }
        }
        out
    }
}

/// Le plus long début de `t` qui tient sur `max` colonnes.
pub fn clip(t: &str, max: usize) -> &str {
    let mut w = 0;
    for (i, c) in t.char_indices() {
        w += c.width().unwrap_or(0);
        if w > max {
            return &t[..i];
        }
    }
    t
}
pub fn width(t: &str) -> usize {
    t.width()
}

/// Retire d'un texte venu d'ailleurs tout ce qui commanderait le terminal : couleurs, déplacements, titres.
pub fn clean(t: &str) -> String {
    let mut out = String::with_capacity(t.len());
    let mut it = t.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\u{1b}' => match it.next() {
                Some('[') => while it.next().is_some_and(|c| !('@'..='~').contains(&c)) {},
                Some(']' | 'P' | '_' | '^') => {
                    while let Some(c) = it.next() {
                        if c == '\u{7}' || c == '\u{1b}' && it.next_if_eq(&'\\').is_some() {
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\r' if it.peek() == Some(&'\n') => {}
            // Une barre de progression réécrit sa ligne : seul son dernier état compte.
            '\r' => out.truncate(out.rfind('\n').map_or(0, |i| i + 1)),
            '\t' => out.push_str("    "),
            '\n' => out.push('\n'),
            // Les marques d'ordre d'écriture peuvent faire lire une commande à l'envers.
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => {}
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// Ce qui commande un terminal, ou ne se voit pas : à ne jamais afficher tel quel.
pub fn sly(c: char) -> bool {
    c.is_control() || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}')
}
/// Un texte à approuver, exactement : ce qui serait invisible est écrit en toutes lettres.
pub fn exact(t: &str) -> String {
    let mut out = String::with_capacity(t.len());
    for c in t.chars() {
        match c {
            '\n' => out.push('\n'),
            '\t' => out.push_str("    "),
            c if sly(c) => out += &format!("\\u{{{:x}}}", c as u32),
            c => out.push(c),
        }
    }
    out
}

/// Les couleurs d'un thème.
#[derive(Clone, Copy, PartialEq)]
pub struct Theme {
    pub name: &'static str,
    pub light: bool,
    pub text: Rgb,
    pub dim: Rgb,
    pub faint: Rgb,
    /// La couleur de l'outil et son reflet animé.
    pub accent: Rgb,
    pub glow: Rgb,
    pub ok: Rgb,
    pub bad: Rgb,
    pub warn: Rgb,
    /// Choix, liens et demandes d'accord.
    pub pick: Rgb,
    pub plan: Rgb,
    pub accept: Rgb,
    pub shell: Rgb,
    pub said: Rgb,
    pub plus: Rgb,
    pub plus_word: Rgb,
    pub minus: Rgb,
    pub minus_word: Rgb,
    pub code: Code,
}
/// Couleurs du code.
#[derive(Clone, Copy, PartialEq)]
pub struct Code {
    pub key: Rgb,
    pub name: Rgb,
    pub kind: Rgb,
    pub text: Rgb,
    pub number: Rgb,
    pub note: Rgb,
}

const NIGHT: Code = Code { key: Rgb(250, 70, 135), name: Rgb(166, 226, 46), kind: Rgb(102, 217, 239), text: Rgb(230, 219, 116), number: Rgb(190, 132, 255), note: Rgb(140, 136, 116) };
const DAY: Code = Code { key: Rgb(167, 29, 93), name: Rgb(99, 63, 173), kind: Rgb(0, 92, 145), text: Rgb(24, 100, 50), number: Rgb(0, 92, 145), note: Rgb(115, 118, 125) };

pub const THEMES: [Theme; 4] = [
    Theme {
        name: "sombre", light: false, text: Rgb(255, 255, 255), dim: Rgb(168, 168, 168), faint: Rgb(110, 110, 110), accent: Rgb(215, 119, 87), glow: Rgb(235, 159, 127),
        ok: Rgb(78, 186, 101), bad: Rgb(255, 107, 128), warn: Rgb(255, 193, 7), pick: Rgb(177, 185, 249), plan: Rgb(72, 150, 140), accept: Rgb(175, 135, 255), shell: Rgb(253, 93, 177),
        said: Rgb(50, 50, 50), plus: Rgb(2, 40, 0), plus_word: Rgb(4, 71, 0), minus: Rgb(61, 1, 0), minus_word: Rgb(92, 2, 0), code: NIGHT,
    },
    Theme {
        name: "clair", light: true, text: Rgb(20, 20, 20), dim: Rgb(100, 100, 100), faint: Rgb(165, 165, 165), accent: Rgb(196, 94, 60), glow: Rgb(228, 143, 113),
        ok: Rgb(44, 122, 57), bad: Rgb(171, 43, 63), warn: Rgb(150, 108, 30), pick: Rgb(87, 105, 247), plan: Rgb(0, 102, 102), accept: Rgb(135, 0, 255), shell: Rgb(200, 0, 110),
        said: Rgb(236, 236, 236), plus: Rgb(214, 245, 218), plus_word: Rgb(165, 226, 176), minus: Rgb(255, 224, 226), minus_word: Rgb(250, 182, 188), code: DAY,
    },
    Theme {
        name: "cstudio", light: false, text: Rgb(233, 240, 239), dim: Rgb(154, 171, 170), faint: Rgb(98, 115, 114), accent: Rgb(53, 208, 184), glow: Rgb(150, 240, 224),
        ok: Rgb(79, 209, 139), bad: Rgb(242, 125, 114), warn: Rgb(235, 192, 79), pick: Rgb(143, 162, 255), plan: Rgb(242, 164, 92), accept: Rgb(143, 162, 255), shell: Rgb(229, 139, 192),
        said: Rgb(38, 50, 51), plus: Rgb(3, 44, 32), plus_word: Rgb(6, 78, 56), minus: Rgb(62, 16, 14), minus_word: Rgb(98, 26, 22), code: NIGHT,
    },
    // Bleu et orange : le vert et le rouge se confondent pour beaucoup de personnes.
    Theme {
        name: "daltonien", light: false, text: Rgb(255, 255, 255), dim: Rgb(168, 168, 168), faint: Rgb(110, 110, 110), accent: Rgb(255, 153, 51), glow: Rgb(255, 193, 128),
        ok: Rgb(51, 153, 255), bad: Rgb(255, 140, 90), warn: Rgb(255, 204, 0), pick: Rgb(153, 204, 255), plan: Rgb(102, 153, 153), accept: Rgb(175, 135, 255), shell: Rgb(51, 153, 255),
        said: Rgb(50, 50, 50), plus: Rgb(0, 35, 72), plus_word: Rgb(0, 62, 122), minus: Rgb(72, 34, 0), minus_word: Rgb(118, 58, 0), code: NIGHT,
    },
];
pub fn theme(name: &str) -> Theme {
    THEMES.into_iter().find(|t| t.name == name).unwrap_or(THEMES[0])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_wrap_at_words() {
        let l = Line::of("un deux ", PLAIN).add("trois quatre", PLAIN.bold());
        let v: Vec<String> = l.wrap(9).iter().map(Line::text).collect();
        assert_eq!(v, ["un deux", "trois", "quatre"]);
        assert!(l.wrap(9)[1].spans[0].style.bold);
        assert_eq!(Line::of("abcdefghij", PLAIN).wrap(4).iter().map(Line::text).collect::<Vec<_>>(), ["abcd", "efgh", "ij"]);
        assert_eq!(Line::of("漢字かな", PLAIN).wrap(5).iter().map(Line::text).collect::<Vec<_>>(), ["漢字", "かな"]);
        assert_eq!(Line::of("un deux trois", PLAIN).cut(8).text(), "un deux…");
    }

    #[test]
    fn foreign_text_cannot_drive_the_terminal() {
        assert_eq!(clean("\u{1b}[31mrouge\u{1b}[0m\u{1b}]0;titre\u{7} ok\r\n10%\r20%\n\u{202e}x\u{8}"), "rouge ok\n20%\nx");
        assert_eq!(clean("a\u{1b}]8;;http://x\u{1b}\\b"), "ab");
        assert_eq!(exact("rm x\rls\u{1b}]0;\u{202e}\n\tfin"), "rm x\\u{d}ls\\u{1b}]0;\\u{202e}\n    fin");
    }
}
