//! Du texte écrit au texte dit : balises entre crochets, nombres et abréviations en toutes lettres, puis découpe en
//! morceaux qui finissent avec une phrase. Un texte de n'importe quelle longueur se lit ainsi morceau par morceau.

use std::ops::Range;

/// Une façon de dire : nom affiché, autres noms reconnus dans une balise, nuances et leur dose.
pub struct Mood {
    pub name: &'static str,
    pub also: &'static [&'static str],
    pub tints: &'static [(&'static str, f32)],
}
const fn mood(name: &'static str, also: &'static [&'static str], tints: &'static [(&'static str, f32)]) -> Mood {
    Mood { name, also, tints }
}
pub const MOODS: &[Mood] = &[
    mood("joyeux", &["joyeuse", "content", "contente", "heureux", "heureuse", "happy", "cheerful"], &[("emotions.happy", 3.0)]),
    mood("enthousiaste", &["excité", "excitée", "ravi", "ravie", "excited"], &[("emotions.ecstatic", 3.0)]),
    mood("tendre", &["doux", "douce", "affectueux", "affectueuse", "tender", "loving"], &[("emotions.adoring", 4.0)]),
    mood("calme", &["serein", "sereine", "calm"], &[("emotions.serene", 4.0)]),
    mood("fier", &["fière", "proud"], &[("emotions.proud", 4.0)]),
    mood("surpris", &["surprise", "étonné", "étonnée", "surprised"], &[("emotions.surprised", 4.0)]),
    mood("hésitant", &["hésitante", "confus", "confuse", "confused"], &[("emotions.confused", 3.0)]),
    mood("triste", &["sad"], &[("emotions.sad", 5.0)]),
    mood("déçu", &["déçue", "disappointed"], &[("emotions.disappointed", 4.0)]),
    mood("en colère", &["colère", "fâché", "fâchée", "angry"], &[("emotions.angry", 2.5)]),
    mood("effrayé", &["effrayée", "peur", "apeuré", "apeurée", "scared", "fearful"], &[("emotions.scared", 5.0)]),
    mood("chuchoté", &["chuchote", "murmure", "whisper", "whispers"], &[("delivery.whisper", 1.5)]),
    mood("fort", &["crie", "loud", "shouting"], &[("delivery.loud", 1.5)]),
];

/// La nuance d'une balise, quelle que soit la casse.
pub fn mood_of(tag: &str) -> Option<usize> {
    MOODS.iter().position(|m| m.name == tag || m.also.contains(&tag))
}

/// Un morceau à dire d'une traite.
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    pub text: String,
    /// La façon de dire tout le morceau, ou celle de quelques caractères quand elle change en pleine phrase.
    pub mood: Option<usize>,
    pub spans: Vec<(Range<usize>, usize)>,
    pub speed: f32,
    /// Silence qui suit, en secondes.
    pub pause: f32,
}

/// Silences entre deux phrases et entre deux paragraphes.
const BREATH: f32 = 0.28;
const REST: f32 = 0.6;
/// Longueur visée d'un morceau, en caractères : assez pour une intonation naturelle, peu pour ne pas s'égarer.
pub const LONG: usize = 260;

enum Item {
    Letter(char, Option<usize>, f32),
    Pause(f32),
}

/// Découpe un texte avec ses balises : `[joyeux]`, `[normal]`, `[pause 2s]`, `[lent]`, `[rapide]`. Une façon de dire
/// tient jusqu'à la balise suivante. Des crochets qui ne sont pas une balise restent du texte.
pub fn pieces(text: &str) -> Vec<Piece> {
    let french = is_french(text);
    let mut items = vec![];
    let (mut mood, mut speed) = (None, 1.0);
    let push = |t: &str, mood, speed, items: &mut Vec<Item>| {
        let t = if french { say(t) } else { t.to_owned() };
        items.extend(t.chars().map(|c| Item::Letter(c, mood, speed)));
    };
    let mut left = text;
    while let Some(a) = left.find('[') {
        let end = left[a..].find(']').map(|b| a + b);
        let tag = end.map(|b| left[a + 1..b].trim().to_lowercase()).unwrap_or_default();
        let next = match tag.as_str() {
            "normal" | "normale" | "neutre" | "neutral" => Some((None, 1.0)),
            "lent" | "lentement" | "slow" => Some((mood, 0.8)),
            "rapide" | "vite" | "fast" => Some((mood, 1.25)),
            t => mood_of(t).map(|m| (Some(m), speed)),
        };
        let pause = tag.strip_prefix("pause").map(|n| n.trim().trim_end_matches(['s', ' ']).replace(',', ".").parse().unwrap_or(1.0f32).clamp(0.1, 10.0));
        let Some(b) = end.filter(|_| next.is_some() || pause.is_some()) else {
            push(&left[..=a], mood, speed, &mut items);
            left = &left[a + 1..];
            continue;
        };
        push(&left[..a], mood, speed, &mut items);
        (mood, speed) = next.unwrap_or((mood, speed));
        items.extend(pause.map(Item::Pause));
        left = &left[b + 1..];
    }
    push(left, mood, speed, &mut items);
    cut(&items)
}

/// Le texte d'une phrase et la façon de dire chaque caractère.
type Phrase = (Vec<(char, Option<usize>)>, f32, f32);

fn cut(items: &[Item]) -> Vec<Piece> {
    let mut all: Vec<Phrase> = vec![];
    let mut cur: Vec<(char, Option<usize>)> = vec![];
    let mut pace = 1.0;
    let mut close = |cur: &mut Vec<(char, Option<usize>)>, pace: f32, pause: f32| {
        while cur.last().is_some_and(|c| c.0 == ' ') {
            cur.pop();
        }
        if cur.iter().any(|c| c.0.is_alphanumeric()) {
            all.push((std::mem::take(cur), pace, pause));
        } else if let Some(p) = all.last_mut() {
            // Un silence seul allonge celui qui précède.
            p.2 = if pause > REST { p.2.max(0.0) + pause } else { p.2.max(pause) };
        }
        cur.clear();
    };
    for (i, item) in items.iter().enumerate() {
        let next = items[i + 1..].iter().find_map(|x| if let Item::Letter(c, ..) = x { Some(*c) } else { None });
        match item {
            Item::Pause(s) => close(&mut cur, pace, *s),
            Item::Letter('\n', ..) => close(&mut cur, pace, REST),
            Item::Letter(c, mood, speed) => {
                let c = if c.is_whitespace() || c.is_control() { ' ' } else { *c };
                if cur.is_empty() {
                    pace = *speed;
                }
                if c == ' ' && cur.last().is_none_or(|l| l.0 == ' ') {
                    continue;
                }
                cur.push((c, *mood));
                let gap = next.is_none_or(char::is_whitespace);
                // Un signe seul après une espace, « ! », appartient encore à la phrase.
                let soon = items[i + 1..].iter().filter_map(|x| if let Item::Letter(c, ..) = x { Some(*c) } else { None }).find(|c| !c.is_whitespace());
                let end = gap && matches!(c, '.' | '!' | '?' | '…') && !soon.is_some_and(|c| matches!(c, '.' | '!' | '?' | '…' | '»' | ')' | '"'));
                let end = end || gap && matches!(c, '»' | '"' | ')') && cur.iter().rev().skip(1).find(|c| c.0 != ' ').is_some_and(|c| matches!(c.0, '.' | '!' | '?' | '…'));
                let n = cur.len();
                if end {
                    close(&mut cur, pace, BREATH);
                } else if n >= LONG && gap && matches!(c, ',' | ';' | ':') || n >= LONG * 3 / 2 && gap {
                    close(&mut cur, pace, 0.05);
                }
            }
        }
    }
    close(&mut cur, pace, BREATH);
    // Les phrases courtes et dites pareil se suivent dans un même morceau.
    let mut out: Vec<Piece> = vec![];
    for (letters, speed, pause) in all {
        let mut spans: Vec<(Range<usize>, Option<usize>)> = vec![];
        for (i, (_, m)) in letters.iter().enumerate() {
            match spans.last_mut() {
                Some(s) if s.1 == *m => s.0.end = i + 1,
                _ => spans.push((i..i + 1, *m)),
            }
        }
        let text: String = letters.iter().map(|c| c.0).collect();
        let whole = spans.len() == 1;
        let (mood, spans) = if whole { (spans[0].1, vec![]) } else { (None, spans.into_iter().filter_map(|(r, m)| Some((r, m?))).collect()) };
        if let Some(p) = out.last_mut()
            && whole
            && p.spans.is_empty()
            && p.mood == mood
            && p.speed == speed
            && p.pause == BREATH
            && p.text.chars().count() + letters.len() < LONG
        {
            p.text.push(' ');
            p.text += &text;
            p.pause = pause;
        } else {
            out.push(Piece { text, mood, spans, speed, pause });
        }
    }
    out
}

/// Le texte est-il en français ? Les petits mots les plus courants en décident.
pub fn is_french(text: &str) -> bool {
    const WORDS: [&[&str]; 6] = [
        &["le", "les", "des", "est", "une", "et", "dans", "pour", "pas", "vous", "nous", "je", "il", "elle", "du", "au", "avec", "sur", "qui", "ce", "cette", "mais", "j", "l", "d", "c", "qu"],
        &["the", "and", "of", "to", "is", "in", "that", "it", "you", "for", "with", "this", "are", "was", "i", "my"],
        &["el", "los", "las", "es", "una", "y", "en", "para", "con", "por", "del", "que", "un"],
        &["o", "os", "as", "é", "uma", "e", "em", "para", "com", "não", "do", "da"],
        &["il", "gli", "è", "una", "e", "di", "per", "non", "con", "della", "che"],
        &["der", "die", "das", "und", "ist", "ein", "eine", "nicht", "mit", "zu", "ich"],
    ];
    let mut score = [0; 6];
    for w in text.split(|c: char| !c.is_alphabetic()).filter(|w| !w.is_empty()).take(4000) {
        let w = w.to_lowercase();
        score.iter_mut().zip(WORDS).for_each(|(s, l)| *s += usize::from(l.contains(&w.as_str())));
    }
    // Un texte sans aucun de ces mots, « 12 € », est lu à la française.
    score[0] >= *score[1..].iter().max().unwrap_or(&0)
}

// ---------------------------------------------------------------- nombres et abréviations

const UNITS: [&str; 20] = [
    "zéro", "un", "deux", "trois", "quatre", "cinq", "six", "sept", "huit", "neuf", "dix", "onze", "douze", "treize", "quatorze", "quinze", "seize", "dix-sept", "dix-huit", "dix-neuf",
];
const TENS: [&str; 7] = ["", "", "vingt", "trente", "quarante", "cinquante", "soixante"];

/// Un nombre en toutes lettres.
pub fn number(n: u64) -> String {
    let small = |n: usize, last: bool| -> String {
        let (c, d) = (n / 100, n % 100);
        let mut s = match c {
            0 => String::new(),
            1 => "cent".into(),
            _ => format!("{} cent{}", UNITS[c], if d == 0 && last { "s" } else { "" }),
        };
        if d == 0 && c > 0 {
            return s;
        }
        if c > 0 {
            s.push(' ');
        }
        s + &match (d / 10, d % 10) {
            (0 | 1, _) => UNITS[d].to_owned(),
            (t @ 2..=6, 0) => TENS[t].into(),
            (t @ 2..=6, 1) => format!("{} et un", TENS[t]),
            (t @ 2..=6, u) => format!("{}-{}", TENS[t], UNITS[u]),
            (7, 1) => "soixante et onze".into(),
            (7, u) => format!("soixante-{}", UNITS[10 + u]),
            (8, 0) => if last { "quatre-vingts" } else { "quatre-vingt" }.into(),
            (8, u) => format!("quatre-vingt-{}", UNITS[u]),
            (_, u) => format!("quatre-vingt-{}", UNITS[10 + u]),
        }
    };
    if n == 0 {
        return UNITS[0].into();
    }
    let mut out: Vec<String> = vec![];
    for (size, name) in [(1_000_000_000_000, "billion"), (1_000_000_000, "milliard"), (1_000_000, "million"), (1000, "mille"), (1, "")] {
        let part = (n / size % 1000) as usize;
        match (part, name) {
            (0, _) => {}
            (1, "mille") => out.push(name.into()),
            (_, "mille") => out.push(format!("{} mille", small(part, false))),
            (_, "") => out.push(small(part, true)),
            _ => out.push(format!("{} {name}{}", small(part, true), if part > 1 { "s" } else { "" })),
        }
    }
    out.join(" ")
}

fn ordinal(n: u64) -> String {
    let s = number(n);
    let s = s.strip_suffix('s').filter(|_| s.ends_with("vingts") || s.ends_with("cents")).unwrap_or(&s);
    if let Some(s) = s.strip_suffix("cinq") {
        return format!("{s}cinquième");
    }
    if let Some(s) = s.strip_suffix("neuf") {
        return format!("{s}neuvième");
    }
    format!("{}ième", s.trim_end_matches('e'))
}

const MONTHS: [&str; 12] = ["janvier", "février", "mars", "avril", "mai", "juin", "juillet", "août", "septembre", "octobre", "novembre", "décembre"];

/// Unité écrite après un nombre, puis ses formes au singulier et au pluriel. Les plus longues d'abord.
const MEASURES: [(&str, &str, &str); 29] = [
    ("km/h", "kilomètre heure", "kilomètres heure"), ("kWh", "kilowattheure", "kilowattheures"), ("km²", "kilomètre carré", "kilomètres carrés"), ("cm²", "centimètre carré", "centimètres carrés"),
    ("m²", "mètre carré", "mètres carrés"), ("m³", "mètre cube", "mètres cubes"), ("km", "kilomètre", "kilomètres"), ("cm", "centimètre", "centimètres"), ("mm", "millimètre", "millimètres"),
    ("kg", "kilo", "kilos"), ("mg", "milligramme", "milligrammes"), ("ml", "millilitre", "millilitres"), ("cl", "centilitre", "centilitres"), ("min", "minute", "minutes"),
    ("ms", "milliseconde", "millisecondes"), ("Go", "gigaoctet", "gigaoctets"), ("Mo", "mégaoctet", "mégaoctets"), ("To", "téraoctet", "téraoctets"), ("Ko", "kilooctet", "kilooctets"),
    ("GHz", "gigahertz", "gigahertz"), ("Hz", "hertz", "hertz"), ("ha", "hectare", "hectares"), ("°C", "degré", "degrés"), ("°", "degré", "degrés"), ("m", "mètre", "mètres"),
    ("g", "gramme", "grammes"), ("l", "litre", "litres"), ("L", "litre", "litres"), ("s", "seconde", "secondes"),
];
const SHORT: [(&str, &str); 9] = [("M.", "Monsieur"), ("MM.", "Messieurs"), ("Mme", "Madame"), ("Mmes", "Mesdames"), ("Mlle", "Mademoiselle"), ("Dr", "Docteur"), ("Pr", "Professeur"), ("Me", "Maître"), ("St", "Saint")];
/// Mots féminins qui suivent souvent un nombre.
const SHE: [&str; 14] = ["heure", "minute", "seconde", "fois", "personne", "page", "année", "semaine", "journée", "femme", "fille", "voiture", "maison", "livre"];

/// Écrit un texte français comme il se prononce.
pub fn say(text: &str) -> String {
    let c: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len() * 2);
    let mut i = 0;
    let digit = |i: usize| c.get(i).is_some_and(char::is_ascii_digit);
    let letter = |i: usize| c.get(i).is_some_and(|c| c.is_alphabetic());
    let thin = |i: usize| c.get(i).is_some_and(|c| matches!(c, ' ' | '\u{a0}' | '\u{202f}'));
    let starts = |i: usize, w: &str| w.chars().enumerate().all(|(k, x)| c.get(i + k) == Some(&x));
    while i < c.len() {
        let before = i.checked_sub(1).map(|k| c[k]);
        let fresh = before.is_none_or(|b| !b.is_alphanumeric());
        if digit(i) && fresh {
            let (s, n) = figure(&c, i);
            // « -5 » après une espace est négatif ; « 10-20 » est un intervalle.
            if out.ends_with(['-', '−']) && out.chars().rev().nth(1).is_none_or(char::is_whitespace) {
                out.pop();
                out += "moins ";
            }
            out += &s;
            i += n;
            if letter(i) {
                out.push(' ');
            } else if c.get(i) == Some(&'-') && digit(i + 1) {
                out += " à ";
                i += 1;
            }
            continue;
        }
        if fresh && c[i].is_uppercase() {
            // « M. Dupont », « Dr Diallo » : un nom suit.
            let known = SHORT.iter().filter(|(k, _)| starts(i, k)).max_by_key(|k| k.0.len()).filter(|(k, _)| {
                let e = i + k.chars().count();
                thin(e) && c.get(e + 1).is_some_and(|c| c.is_uppercase())
            });
            if let Some((k, full)) = known {
                out += full;
                i += k.chars().count();
                continue;
            }
        }
        if fresh && (starts(i, "n°") || starts(i, "N°")) {
            out += "numéro ";
            i += 2 + usize::from(thin(i + 2));
            continue;
        }
        if c[i] == '&' {
            out += if before.is_some_and(char::is_whitespace) { "et" } else { " et " };
        } else if fresh && starts(i, "c.-à-d.") {
            out += "c'est-à-dire";
            i += 6;
        } else if fresh && starts(i, "p. ex.") {
            out += "par exemple";
            i += 5;
        } else {
            out.push(if c[i] == '’' { '\'' } else { c[i] });
        }
        i += 1;
    }
    out
}

/// Le nombre qui commence en `at`, avec ce qui le précise, et combien de caractères il prend.
fn figure(c: &[char], at: usize) -> (String, usize) {
    let digit = |i: usize| c.get(i).is_some_and(char::is_ascii_digit);
    let thin = |i: usize| c.get(i).is_some_and(|c| matches!(c, ' ' | '\u{a0}' | '\u{202f}'));
    let run = |from: usize| (from..).take_while(|i| digit(*i)).count();
    let value = |from: usize, n: usize| c[from..from + n].iter().filter_map(|c| c.to_digit(10)).fold(0u64, |a, d| a.saturating_mul(10).saturating_add(u64::from(d)));
    let ends = |i: usize| c.get(i).is_none_or(|c| !c.is_alphanumeric());
    let starts = |i: usize, w: &str| w.chars().enumerate().all(|(k, x)| c.get(i + k) == Some(&x));
    let one = |n: u64, she: bool| if she && n % 10 == 1 && n % 100 != 11 && n % 100 != 71 && n % 100 != 91 { number(n) + "e" } else { number(n) };
    let first = run(at);
    let mut e = at + first;
    let plain = |from: usize, n: usize| if n > 15 { c[from..from + n].iter().map(|c| UNITS[c.to_digit(10).unwrap_or(0) as usize]).collect::<Vec<_>>().join(" ") } else { number(value(from, n)) };
    // « 06 12 34 » : les zéros du début se disent.
    if c[at] == '0' && first > 1 {
        let zeros = (at..e).take_while(|i| c[*i] == '0').count();
        let mut v = vec![UNITS[0].to_owned(); zeros];
        if zeros < first {
            v.push(plain(at + zeros, first - zeros));
        }
        // Une heure ou une date écrite « 08h30 », « 03/05/2024 » continue plus bas.
        if !matches!(c.get(e), Some('h' | '/' | ':')) {
            return (v.join(" "), first);
        }
    }
    let mut n = value(at, first);
    // 03/05/2024
    if first <= 2 && c.get(e) == Some(&'/') {
        let (m, d) = (run(e + 1), e + 1);
        let month = value(d, m) as usize;
        if (1..=2).contains(&m) && (1..=12).contains(&month) && (1..=31).contains(&n) && c.get(d + m) == Some(&'/') && run(d + m + 1) == 4 {
            let day = if n == 1 { "premier".into() } else { number(n) };
            return (format!("{day} {} {}", MONTHS[month - 1], number(value(d + m + 1, 4))), d + m + 5 - at);
        }
    }
    // 10h30, 10 h 30, 10:30
    let h = e + usize::from(thin(e));
    if first <= 2 && n < 25 && (c.get(h) == Some(&'h') && (digit(h + 1) || ends(h + 1)) || c.get(e) == Some(&':') && run(e + 1) == 2) {
        let h = if c.get(e) == Some(&':') { e } else { h };
        let m = h + 1 + usize::from(thin(h + 1) && run(h + 2) == 2);
        let k = if run(m) == 2 { 2 } else { 0 };
        let mut s = format!("{} heure{}", one(n, true), if n > 1 { "s" } else { "" });
        if k > 0 && value(m, k) > 0 {
            s = format!("{s} {}", one(value(m, k), true));
        }
        return (s, if k > 0 { m + k - at } else { h + 1 - at });
    }
    // 1 250 000
    while first <= 3 && thin(e) && run(e + 1) == 3 && n < 1_000_000_000_000 {
        n = n * 1000 + value(e + 1, 3);
        e += 4;
    }
    // 1er, 2e, 21ème
    for (k, she) in [("er", false), ("re", true), ("ère", true), ("ème", false), ("e", false), ("nd", false), ("nde", true)] {
        if starts(e, k) && ends(e + k.chars().count()) {
            let s = match (n, k) {
                (1, _) => if she { "première" } else { "premier" }.into(),
                (2, "nd") => "second".into(),
                (2, "nde") => "seconde".into(),
                _ => ordinal(n),
            };
            return (s, e + k.chars().count() - at);
        }
    }
    let mut s = if e == at + first { plain(at, first) } else { number(n) };
    // La partie décimale, chiffre à chiffre quand elle est longue.
    let mut cents = None;
    if let Some(p) = c.get(e).filter(|p| matches!(p, ',' | '.')) {
        let k = run(e + 1);
        // « 1.2.3 » est une version, pas un nombre.
        if k > 0 {
            let zeros = (e + 1..e + 1 + k).take_while(|i| c[*i] == '0').count();
            let mut v = vec![UNITS[0].to_owned(); if zeros == k { 1 } else { zeros }];
            if zeros < k {
                v.push(if k - zeros > 3 { c[e + 1 + zeros..e + 1 + k].iter().map(|c| UNITS[c.to_digit(10).unwrap_or(0) as usize]).collect::<Vec<_>>().join(" ") } else { number(value(e + 1 + zeros, k - zeros)) });
            }
            cents = (k == 2).then(|| (s.clone(), value(e + 1, 2)));
            s = format!("{s} {} {}", if *p == ',' { "virgule" } else { "point" }, v.join(" "));
            e += 1 + k;
        }
    }
    let u = e + usize::from(thin(e));
    for (sign, name) in [('€', "euro"), ('$', "dollar"), ('£', "livre")] {
        if c.get(u) == Some(&sign) {
            let many = if n > 1 { "s" } else { "" };
            // « un million d'euros »
            let of = if n >= 1_000_000 && n % 1_000_000 == 0 && cents.is_none() { if name == "euro" { " d'" } else { " de " } } else { " " };
            let s = match cents {
                Some((whole, 0)) => format!("{whole} {name}{many}"),
                Some((whole, c)) => format!("{whole} {name}{many} {}", number(c)),
                None => format!("{s}{of}{name}{many}"),
            };
            return (s, u + 1 - at);
        }
    }
    if c.get(u) == Some(&'%') {
        return (s + " pour cent", u + 1 - at);
    }
    for (k, single, many) in MEASURES {
        let l = u + k.chars().count();
        if starts(u, k) && ends(l) {
            return (format!("{s} {}", if n < 2 { single } else { many }), l - at);
        }
    }
    if e == at + first && n < 1000 && n % 10 == 1 && thin(e) {
        let word: String = c[e + 1..].iter().take_while(|c| c.is_alphabetic()).collect::<String>().to_lowercase();
        if SHE.contains(&word.trim_end_matches('s')) || SHE.contains(&word.as_str()) {
            return (one(n, true), e - at);
        }
    }
    (s, e - at)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_written_as_they_are_said() {
        for (n, s) in [
            (0, "zéro"), (21, "vingt et un"), (71, "soixante et onze"), (80, "quatre-vingts"), (81, "quatre-vingt-un"), (99, "quatre-vingt-dix-neuf"), (200, "deux cents"), (201, "deux cent un"),
            (1000, "mille"), (1978, "mille neuf cent soixante-dix-huit"), (80_000, "quatre-vingt mille"), (2_000_000, "deux millions"), (1_000_300_000, "un milliard trois cent mille"),
        ] {
            assert_eq!(number(n), s);
        }
    }

    #[test]
    fn french_text_is_spelled_out() {
        for (a, b) in [
            ("Le 1er train, à 10h30.", "Le premier train, à dix heures trente."),
            ("Il a fait 1 250 km en 3,5 heures.", "Il a fait mille deux cent cinquante kilomètres en trois virgule cinq heures."),
            ("Ça coûte 49,90 € ou 12 %.", "Ça coûte quarante-neuf euros quatre-vingt-dix ou douze pour cent."),
            ("M. Dupont, né le 03/05/1978", "Monsieur Dupont, né le trois mai mille neuf cent soixante-dix-huit"),
            ("Il dit M. puis part.", "Il dit M. puis part."),
            ("le 21e siècle, la 9e fois, la 1re", "le vingt et unième siècle, la neuvième fois, la première"),
            ("Il fait -5 °C, de 10-20 pages", "Il fait moins cinq degrés, de dix à vingt pages"),
            ("à 1h ou 21 h", "à une heure ou vingt et une heures"),
            ("06 12 34 56 78", "zéro six douze trente-quatre cinquante-six soixante-dix-huit"),
            ("la version 1.4 de Windows11, en 4K", "la version un point quatre de Windows11, en quatre K"),
            ("1 fois, 3 000 000 €", "une fois, trois millions d'euros"),
            ("n° 5, Pierre & Marie, l’eau", "numéro cinq, Pierre et Marie, l'eau"),
            ("15.", "quinze."),
        ] {
            assert_eq!(say(a), b);
        }
    }

    #[test]
    fn tags_change_the_tone_and_long_texts_are_cut() {
        let joy = mood_of("joyeux");
        let v = pieces("Bonjour à tous. [joyeux] Quelle belle journée ! [pause 2s] On y va. [normal] Le chat [Triste] pleure [normal] dans la rue. Voir [1].");
        let text: Vec<&str> = v.iter().map(|p| p.text.as_str()).collect();
        assert_eq!(text, ["Bonjour à tous.", "Quelle belle journée !", "On y va.", "Le chat pleure dans la rue.", "Voir [un]."]);
        assert_eq!((v[0].mood, v[1].mood, v[2].mood, v[3].mood), (None, joy, joy, None));
        assert!(v[1].pause >= 2.0 && v[0].pause == BREATH);
        assert_eq!(v[3].spans.len(), 1);
        let (r, m) = v[3].spans[0].clone();
        assert_eq!((v[3].text.chars().skip(r.start).take(r.len()).collect::<String>().trim(), Some(m)), ("pleure", mood_of("sad")));

        let long = "Il marche dans la rue, et le vent se lève sur la ville endormie. ".repeat(400);
        let v = pieces(&long);
        assert!(v.iter().all(|p| p.text.ends_with('.') && p.text.chars().count() <= LONG), "{:?}", v[0]);
        assert_eq!(v.iter().map(|p| p.text.len() + 1).sum::<usize>(), long.len());
        assert!(pieces(&"mot ".repeat(500)).iter().all(|p| p.text.len() < LONG * 2));
        assert!(pieces(" … \n [pause] ").is_empty());
        assert_eq!(pieces("« Tu viens ? » dit-il. « Oui ! »\nFin").iter().map(|p| p.text.clone()).collect::<Vec<_>>(), ["« Tu viens ? » dit-il. « Oui ! »", "Fin"]);
        assert_eq!(pieces("[lent] Doucement.")[0].speed, 0.8);
    }

    #[test]
    fn only_french_is_spelled_out() {
        assert!(is_french("Il y a 3 chats dans la rue.") && !is_french("There are 3 cats in the street.") && !is_french("Hay 3 gatos en la calle y una casa."));
        assert_eq!(pieces("There are 3 cats in the street.")[0].text, "There are 3 cats in the street.");
    }
}
