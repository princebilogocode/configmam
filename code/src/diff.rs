//! Différences entre deux versions d'un texte, ligne par ligne puis mot par mot.

use crate::style::{Line, Style, Theme, width};
use crate::syntax::Painter;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Op {
    Same,
    Add,
    Del,
}
#[derive(Clone, PartialEq, Debug)]
pub struct Row {
    pub op: Op,
    /// Numéro dans l'ancienne version pour une ligne retirée, dans la nouvelle sinon.
    pub at: usize,
    pub text: String,
}
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Diff {
    /// Passages modifiés avec trois lignes autour.
    pub hunks: Vec<Vec<Row>>,
    pub added: usize,
    pub removed: usize,
}

/// Suite d'opérations la plus courte (Myers), avec un repli pour les textes trop différents.
fn script<T: PartialEq>(a: &[T], b: &[T]) -> Vec<Op> {
    let head = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let tail = a[head..].iter().rev().zip(b[head..].iter().rev()).take_while(|(x, y)| x == y).count();
    let (x, y) = (&a[head..a.len() - tail], &b[head..b.len() - tail]);
    let (n, m) = (x.len() as isize, y.len() as isize);
    let max = (n + m).min(2000);
    let mut mid = vec![];
    let mut v = vec![0isize; 2 * max as usize + 3];
    let at = |k: isize| (k + max + 1) as usize;
    let mut trace = vec![];
    let mut found = n == 0 && m == 0;
    if !found {
        'all: for d in 0..=max {
            trace.push(v.clone());
            for k in (-d..=d).step_by(2) {
                let mut i = if k == -d || k != d && v[at(k - 1)] < v[at(k + 1)] { v[at(k + 1)] } else { v[at(k - 1)] + 1 };
                while i < n && i - k < m && i - k >= 0 && x[i as usize] == y[(i - k) as usize] {
                    i += 1;
                }
                v[at(k)] = i;
                if i >= n && i - k >= m {
                    found = true;
                    break 'all;
                }
            }
        }
    }
    if found {
        let (mut i, mut j) = (n, m);
        for (d, v) in trace.iter().enumerate().rev() {
            let d = d as isize;
            let k = i - j;
            let down = k == -d || k != d && v[at(k - 1)] < v[at(k + 1)];
            let pk = if down { k + 1 } else { k - 1 };
            let pi = v[at(pk)];
            while i > pi + !down as isize && j > pi - pk + down as isize && i > 0 && j > 0 {
                mid.push(Op::Same);
                (i, j) = (i - 1, j - 1);
            }
            if d > 0 {
                mid.push(if down { Op::Add } else { Op::Del });
                (i, j) = (pi, pi - pk);
            }
        }
        mid.reverse();
    } else {
        mid.extend(std::iter::repeat_n(Op::Del, n as usize).chain(std::iter::repeat_n(Op::Add, m as usize)));
    }
    std::iter::repeat_n(Op::Same, head).chain(mid).chain(std::iter::repeat_n(Op::Same, tail)).collect()
}

pub fn diff(old: &str, new: &str) -> Diff {
    let (a, b): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
    let (mut i, mut j) = (0, 0);
    let mut rows = vec![];
    let mut d = Diff::default();
    for op in script(&a, &b) {
        match op {
            Op::Same => {
                rows.push(Row { op, at: j + 1, text: b[j].into() });
                (i, j) = (i + 1, j + 1);
            }
            Op::Add => {
                rows.push(Row { op, at: j + 1, text: b[j].into() });
                j += 1;
                d.added += 1;
            }
            Op::Del => {
                rows.push(Row { op, at: i + 1, text: a[i].into() });
                i += 1;
                d.removed += 1;
            }
        }
    }
    const AROUND: usize = 3;
    let mut keep = vec![false; rows.len()];
    for (n, _) in rows.iter().enumerate().filter(|(_, r)| r.op != Op::Same) {
        keep[n.saturating_sub(AROUND)..(n + AROUND + 1).min(rows.len())].fill(true);
    }
    let mut open = false;
    for (r, k) in rows.into_iter().zip(keep) {
        if k {
            if !open {
                d.hunks.push(vec![]);
            }
            d.hunks.last_mut().unwrap().push(r);
        }
        open = k;
    }
    d
}

/// Découpe en mots, espaces et signes.
fn words(t: &str) -> Vec<&str> {
    let mut v = vec![];
    let mut from = 0;
    let class = |c: char| if c.is_alphanumeric() || c == '_' { 0 } else if c.is_whitespace() { 1 } else { 2 };
    let mut last = None;
    for (i, c) in t.char_indices() {
        let k = class(c);
        if last.is_some_and(|l| l != k || k == 2) {
            v.push(&t[from..i]);
            from = i;
        }
        last = Some(k);
    }
    if from < t.len() {
        v.push(&t[from..]);
    }
    v
}
/// Les morceaux changés entre une ligne retirée et celle qui la remplace, en octets. Rien si presque tout change.
fn changed(old: &str, new: &str) -> Option<[Vec<(usize, usize)>; 2]> {
    let (a, b) = (words(old), words(new));
    let mut out = [vec![], vec![]];
    let (mut i, mut j, mut pa, mut pb, mut same) = (0, 0, 0, 0, 0);
    for op in script(&a, &b) {
        if op != Op::Add {
            let n = a[i].len();
            if op == Op::Del { out[0].push((pa, pa + n)) } else { same += a[i].trim().len() }
            (i, pa) = (i + 1, pa + n);
        }
        if op != Op::Del {
            let n = b[j].len();
            if op == Op::Add {
                out[1].push((pb, pb + n));
            }
            (j, pb) = (j + 1, pb + n);
        }
    }
    (same * 5 >= old.trim().len().max(new.trim().len()) * 2).then_some(out)
}

/// L'affichage : numéros, signes, fond coloré et langage reconnu. `indent` colonnes à gauche, `max` lignes au plus.
pub fn show(d: &Diff, file: &str, th: &Theme, cols: usize, indent: usize, max: usize) -> Vec<Line> {
    let mut out = vec![];
    let digits = d.hunks.iter().flatten().map(|r| r.at).max().unwrap_or(1).to_string().len().max(1);
    let pad = " ".repeat(indent);
    let ext = crate::syntax::of_file(file);
    let room = cols.saturating_sub(indent + digits + 3).max(10);
    for (n, h) in d.hunks.iter().enumerate() {
        if n > 0 {
            out.push(Line::of(format!("{pad}{:>digits$}", "…"), Style::fg(th.dim)));
        }
        // Une ligne retirée puis remplacée : on souligne les mots changés.
        let mut marks: Vec<Vec<(usize, usize)>> = vec![vec![]; h.len()];
        let mut i = 0;
        while i < h.len() {
            let dels = h[i..].iter().take_while(|r| r.op == Op::Del).count();
            let adds = h[i + dels..].iter().take_while(|r| r.op == Op::Add).count();
            for k in 0..dels.min(adds) {
                if let Some([a, b]) = changed(&h[i + k].text, &h[i + dels + k].text) {
                    marks[i + k] = a;
                    marks[i + dels + k] = b;
                }
            }
            i += (dels + adds).max(1);
        }
        let (mut before, mut after) = (Painter::new(ext), Painter::new(ext));
        for (r, m) in h.iter().zip(marks) {
            let (bg, strong, sign, tint) = match r.op {
                Op::Same => (None, None, ' ', th.dim),
                Op::Add => (Some(th.plus), Some(th.plus_word), '+', th.ok),
                Op::Del => (Some(th.minus), Some(th.minus_word), '-', th.bad),
            };
            let base = Style { bg, ..Default::default() };
            let text = r.text.replace('\t', "    ");
            let mut l = if r.op == Op::Del { before.line(&text, th, base) } else { after.line(&text, th, base) };
            if r.op == Op::Same {
                before.line(&text, th, base);
            }
            if !m.is_empty() && text == r.text {
                l = tint_words(l, &m, strong);
            }
            for (k, mut part) in l.wrap(room).into_iter().enumerate() {
                let used = part.width();
                if bg.is_some() {
                    part.push(" ".repeat(room.saturating_sub(used)), base);
                }
                let no = if k == 0 { format!("{:>digits$} {sign}", r.at) } else { " ".repeat(digits + 2) };
                let head = Style { fg: Some(tint), bg, ..Default::default() };
                out.push(part.after(&no, head).after(&pad, Style::default()));
            }
        }
    }
    let total = out.len();
    if total > max {
        out.truncate(max);
        out.push(Line::of(format!("{pad}… {} lignes de plus (ctrl+o pour tout voir)", total - max), Style::fg(th.dim)));
    }
    debug_assert!(out.iter().all(|l| width(&l.text()) <= cols + 40));
    out
}
fn tint_words(l: Line, marks: &[(usize, usize)], bg: Option<crate::style::Rgb>) -> Line {
    let mut out = Line { fill: l.fill, ..Default::default() };
    let mut at = 0;
    for s in l.spans {
        for c in s.text.chars() {
            let hit = marks.iter().any(|m| (m.0..m.1).contains(&at));
            out.push(c, if hit { Style { bg, ..s.style } } else { s.style });
            at += c.len_utf8();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(old: &str, new: &str) -> bool {
        let (a, b): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
        let (mut i, mut j) = (0, 0);
        for op in script(&a, &b) {
            match op {
                Op::Same if a[i] != b[j] => return false,
                Op::Same => (i, j) = (i + 1, j + 1),
                Op::Add => j += 1,
                Op::Del => i += 1,
            }
        }
        i == a.len() && j == b.len()
    }

    #[test]
    fn scripts_rebuild_the_new_text() {
        let texts = ["", "a", "a\nb\nc", "b\nc\nd", "a\nx\nc", "c\nb\na", "a\na\na\nb", "b\na\na", "x\ny\nz\na\nb\nc\nq"];
        for a in texts {
            for b in texts {
                assert!(apply(a, b), "{a:?} -> {b:?}");
            }
        }
        let long: String = (0..3000).map(|i| format!("l{i}\n")).collect();
        assert!(apply(&long, &long.replace("l1500\n", "")) && apply(&long, &long.replace('l', "m")));
    }

    #[test]
    fn a_small_change_stays_small() {
        let old = "def moyenne(l):\n    return sum(l) / len(l)\n\n\nprint(1)\n";
        let d = diff(old, &old.replace("    return", "    if not l:\n        return 0\n    return"));
        assert_eq!((d.added, d.removed, d.hunks.len()), (2, 0, 1));
        assert_eq!(d.hunks[0].iter().map(|r| r.at).collect::<Vec<_>>(), [1, 2, 3, 4, 5, 6]);
        let v = show(&d, "calcul.py", &crate::style::THEMES[0], 60, 6, 99);
        assert_eq!(v[1].text().trim_end(), "      2 +    if not l:");
        assert_eq!(changed("let a = 1;", "let a = 2;").unwrap(), [vec![(8, 9)], vec![(8, 9)]]);
    }
}
