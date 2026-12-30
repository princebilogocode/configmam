//! Le Markdown des réponses, mis en forme pour une police à chasse fixe.

use crate::style::{Line, PLAIN, Span, Style, Theme, width};

/// Met en forme `t` sur `cols` colonnes.
pub fn render(t: &str, th: &Theme, cols: usize) -> Vec<Line> {
    let lines: Vec<&str> = t.lines().collect();
    let mut out: Vec<Line> = vec![];
    let mut i = 0;
    while i < lines.len() {
        let raw = lines[i];
        let l = raw.trim_start();
        let lead = raw.len() - l.len();
        if let Some(f) = ["```", "~~~"].iter().find(|f| l.starts_with(**f)) {
            let ticks: String = l.chars().take_while(|c| f.starts_with(*c)).collect();
            let name = l[ticks.len()..].split_whitespace().next().unwrap_or("").trim_matches(['{', '}', '.']);
            let end = lines[i + 1..].iter().position(|x| x.trim_start().starts_with(&ticks) && x.trim().chars().all(|c| f.starts_with(c))).map_or(lines.len(), |n| i + 1 + n);
            let body: Vec<&str> = lines[i + 1..end].iter().map(|x| x.get(lead.min(x.len() - x.trim_start().len())..).unwrap_or(x)).collect();
            for l in crate::syntax::paint(&body.join("\n").replace('\t', "    "), name, th) {
                out.extend(l.wrap(cols));
            }
            i = end + 1;
            continue;
        }
        if l.is_empty() {
            // Une seule ligne vide entre deux blocs.
            if out.last().is_some_and(|l| !l.spans.is_empty()) {
                out.push(Line::new());
            }
            i += 1;
            continue;
        }
        let level = l.chars().take_while(|c| *c == '#').count();
        if (1..=6).contains(&level) && l[level..].starts_with(' ') {
            if out.last().is_some_and(|l| !l.spans.is_empty()) {
                out.push(Line::new());
            }
            let st = Style { bold: true, italic: level == 1, under: level == 1, ..PLAIN };
            for l in inline(l[level..].trim().trim_end_matches('#').trim_end(), st, th).wrap(cols) {
                out.push(l);
            }
            if lines.get(i + 1).is_some_and(|l| !l.trim().is_empty()) {
                out.push(Line::new());
            }
            i += 1;
            continue;
        }
        if l.len() >= 3 && ["-", "*", "_"].iter().any(|c| l.replace(' ', "").chars().all(|x| c.starts_with(x))) && l.replace(' ', "").len() >= 3 {
            out.push(Line::of("─".repeat(cols.min(40)), Style::fg(th.dim)));
            i += 1;
            continue;
        }
        if l.starts_with('|') && lines.get(i + 1).is_some_and(|n| is_rule(n)) {
            let end = lines[i..].iter().position(|x| !x.trim_start().starts_with('|')).map_or(lines.len(), |n| i + n);
            table(&lines[i..end], th, cols, &mut out);
            i = end;
            continue;
        }
        if let Some(q) = l.strip_prefix('>') {
            for l in inline(q.trim_start(), PLAIN.italic(), th).wrap(cols.saturating_sub(2)) {
                out.push(l.after("▎ ", Style::fg(th.dim)));
            }
            i += 1;
            continue;
        }
        let (mark, text) = bullet(l);
        let indent = if mark.is_empty() { 0 } else { (lead / 2 * 2).min(12) };
        let hang = indent + width(&mark);
        let body = inline(text, PLAIN, th);
        for (k, l) in body.wrap(cols.saturating_sub(hang).max(10)).into_iter().enumerate() {
            let head = if k == 0 { " ".repeat(indent) + &mark } else { " ".repeat(hang) };
            out.push(if hang == 0 { l } else { l.after(&head, PLAIN) });
        }
        i += 1;
    }
    while out.last().is_some_and(|l| l.spans.is_empty()) {
        out.pop();
    }
    out
}

/// Combien d'octets du début ne changeront plus, quand le texte arrive au fil de l'eau : jusqu'à la dernière ligne vide
/// hors d'un bloc de code.
pub fn settled(t: &str) -> usize {
    let (mut at, mut done, mut fence) = (0, 0, false);
    for l in t.split_inclusive('\n') {
        at += l.len();
        if l.trim_start().starts_with("```") || l.trim_start().starts_with("~~~") {
            fence = !fence;
            // Un bloc de code refermé est complet.
            if !fence && l.ends_with('\n') {
                done = at;
            }
        } else if !fence && l.ends_with('\n') && l.trim().is_empty() {
            done = at;
        }
    }
    done
}

fn bullet(l: &str) -> (String, &str) {
    for m in ["- ", "* ", "+ "] {
        if let Some(t) = l.strip_prefix(m) {
            return if let Some(t) = t.strip_prefix("[ ] ") {
                ("☐ ".into(), t)
            } else if let Some(t) = t.strip_prefix("[x] ").or(t.strip_prefix("[X] ")) {
                ("☒ ".into(), t)
            } else {
                ("- ".into(), t)
            };
        }
    }
    let n = l.bytes().take_while(u8::is_ascii_digit).count();
    if (1..=4).contains(&n)
        && let Some(t) = l[n..].strip_prefix(". ").or(l[n..].strip_prefix(") "))
    {
        return (format!("{}. ", &l[..n]), t);
    }
    (String::new(), l)
}

fn is_rule(l: &str) -> bool {
    let l = l.trim();
    l.starts_with('|') && l.contains('-') && l.chars().all(|c| "|-: ".contains(c))
}
fn cells(l: &str) -> Vec<String> {
    let l = l.trim().trim_start_matches('|');
    let l = l.strip_suffix('|').unwrap_or(l);
    let (mut v, mut cur, mut esc, mut code) = (vec![], String::new(), false, false);
    for c in l.chars() {
        match c {
            '|' if !esc && !code => v.push(std::mem::take(&mut cur).trim().to_owned()),
            '\\' if !esc => {
                esc = true;
                continue;
            }
            _ => {
                if c == '`' {
                    code = !code;
                }
                if esc && c != '|' {
                    cur.push('\\');
                }
                cur.push(c);
            }
        }
        esc = false;
    }
    v.push(cur.trim().to_owned());
    v
}
fn table(l: &[&str], th: &Theme, cols: usize, out: &mut Vec<Line>) {
    let head = cells(l[0]);
    let n = head.len();
    let rows: Vec<Vec<Line>> = std::iter::once((head, true))
        .chain(l[2..].iter().map(|l| (cells(l), false)))
        .map(|(mut c, h)| {
            c.resize(n, String::new());
            c.iter().map(|t| inline(t, if h { PLAIN.bold() } else { PLAIN }, th)).collect()
        })
        .collect();
    let mut w: Vec<usize> = (0..n).map(|k| rows.iter().map(|r| r[k].width()).max().unwrap_or(1).max(1)).collect();
    // Trop large : les plus grandes colonnes cèdent d'abord.
    let room = cols.saturating_sub(3 * n + 1).max(n * 4);
    while w.iter().sum::<usize>() > room {
        let k = (0..n).max_by_key(|k| w[*k]).unwrap();
        w[k] -= 1;
    }
    let edge = |a: &str, b: &str, c: &str| Line::of(format!("{a}{}{c}", w.iter().map(|w| "─".repeat(w + 2)).collect::<Vec<_>>().join(b)), PLAIN);
    out.push(edge("┌", "┬", "┐"));
    for (i, r) in rows.iter().enumerate() {
        if i > 0 {
            out.push(edge("├", "┼", "┤"));
        }
        let parts: Vec<Vec<Line>> = r.iter().zip(&w).map(|(c, w)| c.wrap(*w)).collect();
        for y in 0..parts.iter().map(Vec::len).max().unwrap_or(1) {
            let mut line = Line::of("│", PLAIN);
            for (p, w) in parts.iter().zip(&w) {
                let c = p.get(y).cloned().unwrap_or_default();
                let free = w.saturating_sub(c.width());
                let left = if i == 0 { free / 2 } else { 0 };
                line.push(" ".repeat(1 + left), PLAIN);
                for Span { text, style } in c.spans {
                    line.push(text, style);
                }
                line.push(" ".repeat(free - left + 1) + "│", PLAIN);
            }
            out.push(line);
        }
    }
    out.push(edge("└", "┴", "┘"));
}

/// Gras, italique, code, liens, barré.
pub fn inline(t: &str, base: Style, th: &Theme) -> Line {
    let mut out = Line::new();
    part(t, base, th, &mut out, 0);
    out
}
fn part(t: &str, st: Style, th: &Theme, out: &mut Line, depth: usize) {
    let mut i = 0;
    let mut from = 0;
    while i < t.len() {
        let rest = &t[i..];
        let c = rest.chars().next().unwrap();
        let prev = t[..i].chars().next_back();
        let mut take = |n: usize, f: &mut dyn FnMut(&mut Line)| {
            out.push(&t[from..i], st);
            f(out);
            i += n;
            from = i;
        };
        if c == '\\' && rest[1..].starts_with(|c: char| c.is_ascii_punctuation()) {
            take(2, &mut |o| o.push(&rest[1..2], st));
            continue;
        }
        if c == '`' {
            let k = rest.chars().take_while(|c| *c == '`').count();
            if let Some(e) = rest[k..].find(&"`".repeat(k)) {
                let code = rest[k..k + e].trim();
                take(2 * k + e, &mut |o| o.push(code, Style { fg: Some(th.pick), ..st }));
                continue;
            }
        }
        if depth < 4 {
            let mut hit = false;
            for (m, f) in [("**", Style { bold: true, ..st }), ("__", Style { bold: true, ..st }), ("~~", Style { strike: true, ..st }), ("*", Style { italic: true, ..st }), ("_", Style { italic: true, ..st })] {
                // « _ » au milieu d'un nom n'est pas une mise en forme.
                let word = m.starts_with('_') && prev.is_some_and(char::is_alphanumeric);
                if !word && rest.starts_with(m) && !rest[m.len()..].starts_with([' ', '\n']) {
                    let body = &rest[m.len()..];
                    let end = body.match_indices(m).find(|(n, _)| *n > 0 && !body[..*n].ends_with(' ') && !(m.len() == 1 && body[n + 1..].starts_with(m)) && !(m.starts_with('_') && body[n + m.len()..].starts_with(char::is_alphanumeric)));
                    if let Some((n, _)) = end {
                        take(2 * m.len() + n, &mut |o| part(&body[..n], f, th, o, depth + 1));
                        hit = true;
                        break;
                    }
                }
            }
            if hit {
                continue;
            }
            if c == '['
                && let Some(a) = rest.find("](")
                && let Some(b) = rest[a..].find(')')
                && !rest[..a].contains('\n')
            {
                let (name, url) = (&rest[1..a], &rest[a + 2..a + b]);
                take(a + b + 1, &mut |o| {
                    part(name, Style { fg: Some(th.pick), ..st }, th, o, depth + 1);
                    // L'adresse reste visible : un nom de lien peut mentir.
                    if name != url {
                        o.push(format!(" ({url})"), Style { fg: Some(th.dim), ..st });
                    }
                });
                continue;
            }
        }
        i += c.len_utf8();
    }
    out.push(&t[from..], st);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::THEMES;

    fn plain(t: &str, w: usize) -> Vec<String> {
        render(t, &THEMES[0], w).iter().map(|l| l.text().trim_end().to_owned()).collect()
    }

    #[test]
    fn answers_look_right() {
        assert_eq!(plain("## Titre\ntexte **gras** et `code`\n\n\n- un *deux*\n  - trois\n1. a\n> cit", 40), ["Titre", "", "texte gras et code", "", "- un deux", "  - trois", "1. a", "▎ cit"]);
        assert_eq!(plain("| Cas | R |\n|---|---|\n| vide | 0 |", 40), ["┌──────┬───┐", "│ Cas  │ R │", "├──────┼───┤", "│ vide │ 0 │", "└──────┴───┘"]);
        assert_eq!(plain("```py\ndef f():\n\n  x\n```\nfin", 40), ["def f():", "", "  x", "fin"]);
        assert_eq!(plain("- un deux trois quatre", 12), ["- un deux", "  trois", "  quatre"]);
        assert_eq!(plain("snake_case_name et 2 * 3 * 4 **pas fini", 60), ["snake_case_name et 2 * 3 * 4 **pas fini"]);
        assert_eq!(plain("[ici](https://a.b)", 60), ["ici (https://a.b)"]);
    }

    #[test]
    fn only_complete_blocks_settle() {
        assert_eq!(settled("a\nb"), 0);
        assert_eq!(settled("a\n\nb"), 3);
        assert_eq!(settled("a\n\n```\nx\n\ny"), 3);
        assert_eq!(settled("```\nx\n```\nb"), 10);
    }

    #[test]
    fn any_text_survives() {
        for t in ["*", "**", "`", "[", "[a](", "|", "|a|\n|-|", "\\", "#", "```", "é*è*à", "****", "__a__b", "> ", "- ", "1. ", "|a|b|\n|-|-|\n|c|"] {
            for w in [1, 5, 80] {
                render(t, &THEMES[0], w);
            }
        }
    }
}
