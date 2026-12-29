//! Découpage du texte en tokens (BPE façon GPT-2, et SentencePiece pour les modèles Llama).

use crate::gguf::Gguf;
use std::collections::HashMap;

pub struct Tokenizer {
    pieces: Vec<Vec<u8>>,
    ids: HashMap<Vec<u8>, u32>,
    merges: HashMap<(u32, u32), (u32, u32)>,
    scores: Vec<f32>,
    /// Marqueurs (`<|im_start|>`…), les plus longs d'abord.
    special: Vec<(String, u32)>,
    control: Vec<bool>,
    spm: bool,
    /// Chiffres groupés par combien : 1 pour Qwen, 3 pour Llama 3 et GPT.
    digits: usize,
    /// Règles de GPT-4o : les mots collés se coupent à la majuscule, « 's » reste avec son mot.
    camel: bool,
    /// Dialogue par canaux de gpt-oss : ses marqueurs font partie du texte à trier.
    pub harmony: bool,
    pub bos: Option<u32>,
    pub eos: Vec<u32>,
    pub add_bos: bool,
}

/// Table GPT-2 : octet -> caractère affichable.
pub(crate) fn byte_char(b: u8) -> char {
    match b {
        b'!'..=b'~' | 0xA1..=0xAC | 0xAE..=0xFF => b as char,
        0..=32 => char::from_u32(256 + b as u32).unwrap(),
        127..=160 => char::from_u32(256 + 33 + (b - 127) as u32).unwrap(),
        0xAD => '\u{143}',
    }
}

impl Tokenizer {
    pub fn new(g: &Gguf) -> Result<Tokenizer, String> {
        let model = g.str("tokenizer.ggml.model").unwrap_or("");
        let spm = match model {
            "gpt2" => false,
            "llama" => true,
            m => return Err(format!("découpage du texte « {m} » non géré")),
        };
        let tokens = g.strs("tokenizer.ggml.tokens");
        if tokens.is_empty() {
            return Err("ce fichier ne contient pas de vocabulaire".into());
        }
        let types = g.ints("tokenizer.ggml.token_type");
        // Tous ces caractères sont sous U+0200 : une table suffit, et l'ouverture d'un gros vocabulaire y gagne.
        let mut back = [None::<u8>; 512];
        (0..=255).for_each(|b| back[byte_char(b) as usize] = Some(b));
        let is_special = |i: usize| matches!(types.get(i), Some(3 | 4));
        let pieces: Vec<Vec<u8>> = tokens
            .iter()
            .enumerate()
            .map(|(i, t)| {
                if is_special(i) {
                    return t.clone().into_bytes();
                }
                if spm {
                    // <0xNN> : octet brut
                    if types.get(i) == Some(&6)
                        && let Some(b) = t.strip_prefix("<0x").and_then(|x| x.strip_suffix('>')).and_then(|x| u8::from_str_radix(x, 16).ok())
                    {
                        return vec![b];
                    }
                    return t.replace('▁', " ").into_bytes();
                }
                let mut o = Vec::with_capacity(t.len());
                for c in t.chars() {
                    match back.get(c as usize) {
                        Some(Some(b)) => o.push(*b),
                        _ => o.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
                    }
                }
                o
            })
            .collect();
        let mut ids = HashMap::with_capacity(pieces.len());
        for (i, p) in pieces.iter().enumerate() {
            if !is_special(i) {
                // les octets bruts de SentencePiece passent après un vrai token identique
                if types.get(i) == Some(&6) { ids.entry(p.clone()).or_insert(i as u32) } else { ids.entry(p.clone()).insert_entry(i as u32).into_mut() };
            }
        }
        let raw: HashMap<&str, u32> = tokens.iter().enumerate().map(|(i, t)| (t.as_str(), i as u32)).collect();
        let mut merges = HashMap::with_capacity(g.strs("tokenizer.ggml.merges").len());
        let mut both = String::new();
        for (rank, m) in g.strs("tokenizer.ggml.merges").iter().enumerate() {
            // l'espace séparateur n'est jamais le premier caractère
            let Some(cut) = m.char_indices().skip(1).find(|(_, c)| *c == ' ').map(|(i, _)| i) else { continue };
            let (a, b) = (&m[..cut], &m[cut + 1..]);
            both.clear();
            both.push_str(a);
            both.push_str(b);
            if let (Some(&x), Some(&y), Some(&z)) = (raw.get(a), raw.get(b), raw.get(both.as_str())) {
                merges.insert((x, y), (rank as u32, z));
            }
        }
        let mut special: Vec<(String, u32)> =
            tokens.iter().enumerate().filter(|(i, t)| is_special(*i) && !t.is_empty()).map(|(i, t)| (t.clone(), i as u32)).collect();
        special.sort_by_key(|s| std::cmp::Reverse(s.0.len()));
        let id = |k: &str| g.int(k).and_then(|v| u32::try_from(v).ok());
        let mut eos: Vec<u32> = ["tokenizer.ggml.eos_token_id", "tokenizer.ggml.eot_token_id"].iter().filter_map(|k| id(k)).collect();
        for s in ["<|im_end|>", "<|eot_id|>", "<|end|>", "<|endoftext|>", "<end_of_turn>", "<|return|>", "</s>"] {
            if let Some((_, i)) = special.iter().find(|x| x.0 == s) {
                eos.push(*i);
            }
        }
        let harmony = special.iter().any(|s| s.0 == "<|channel|>");
        if harmony {
            // « <|end|> » n'y ferme que la réflexion : la réponse vient après.
            eos = special.iter().filter(|s| ["<|return|>", "<|call|>", "<|endoftext|>"].contains(&s.0.as_str())).map(|s| s.1).collect();
        }
        eos.sort();
        eos.dedup();
        let pre = g.str("tokenizer.ggml.pre").unwrap_or("");
        Ok(Tokenizer {
            control: (0..tokens.len()).map(|i| types.get(i) == Some(&3)).collect(),
            scores: if let Some(crate::gguf::Val::Floats(f)) = g.meta.get("tokenizer.ggml.scores") { f.clone() } else { vec![] },
            digits: if pre.starts_with("qwen") { 1 } else { 3 },
            camel: matches!(pre, "gpt-4o" | "llama4"),
            harmony,
            bos: id("tokenizer.ggml.bos_token_id"),
            add_bos: g.int("tokenizer.ggml.add_bos_token").map_or(spm, |v| v != 0),
            pieces,
            ids,
            merges,
            special,
            spm,
            eos,
        })
    }

    /// Pour un vocabulaire de la famille Qwen qui ne le dit pas : chaque chiffre est un mot.
    pub(crate) fn one_digit(mut self) -> Tokenizer {
        self.digits = 1;
        self
    }

    pub fn vocab(&self) -> usize {
        self.pieces.len()
    }

    /// Octets d'un token. Les marqueurs de contrôle ne s'affichent pas.
    pub fn bytes(&self, id: u32) -> &[u8] {
        match self.pieces.get(id as usize) {
            Some(p) if !self.control[id as usize] || self.harmony => p,
            _ => &[],
        }
    }

    pub fn text(&self, id: u32) -> String {
        self.pieces.get(id as usize).map(|p| String::from_utf8_lossy(p).into_owned()).unwrap_or_default()
    }

    /// `markers` : reconnaît `<|im_start|>` et les autres. À couper pour un texte qui vient de l'utilisateur seul.
    pub fn encode(&self, text: &str, markers: bool) -> Vec<u32> {
        let mut out = vec![];
        let mut rest = text;
        while !rest.is_empty() {
            let hit = if markers {
                self.special.iter().filter_map(|(s, i)| rest.find(s.as_str()).map(|p| (p, std::cmp::Reverse(s.len()), *i))).min()
            } else {
                None
            };
            let (plain, next) = match hit {
                Some((p, n, i)) => (&rest[..p], Some((p + n.0, i))),
                None => (rest, None),
            };
            let plain = &plain.replace(crate::chat::GUARD, "");
            if self.spm {
                self.spm_encode(plain, out.is_empty(), &mut out);
            } else {
                split(plain, self.digits, self.camel, |w| self.word(w.as_bytes(), &mut out));
            }
            match next {
                Some((p, i)) => {
                    out.push(i);
                    rest = &rest[p..];
                }
                None => break,
            }
        }
        out
    }

    fn word(&self, w: &[u8], out: &mut Vec<u32>) {
        if let Some(i) = self.ids.get(w) {
            out.push(*i);
            return;
        }
        let mut v: Vec<u32> = w.iter().filter_map(|b| self.ids.get(&[*b][..]).copied()).collect();
        while let Some((_, at, id)) = v.windows(2).enumerate().filter_map(|(i, p)| self.merges.get(&(p[0], p[1])).map(|m| (m.0, i, m.1))).min() {
            v[at] = id;
            v.remove(at + 1);
        }
        out.extend(v);
    }

    fn spm_encode(&self, t: &str, first: bool, out: &mut Vec<u32>) {
        if t.is_empty() {
            return;
        }
        let t = if first { format!(" {t}") } else { t.to_owned() };
        let mut v: Vec<Vec<u8>> = t.chars().map(|c| c.to_string().into_bytes()).collect();
        loop {
            let best = (0..v.len().saturating_sub(1))
                .filter_map(|i| self.ids.get(&[&v[i][..], &v[i + 1][..]].concat()).map(|id| (self.scores.get(*id as usize).copied().unwrap_or(0.0), i)))
                .max_by(|a, b| a.0.total_cmp(&b.0).then(b.1.cmp(&a.1)));
            let Some((_, i)) = best else { break };
            let b = v.remove(i + 1);
            v[i].extend(b);
        }
        for p in v {
            match self.ids.get(&p) {
                Some(i) => out.push(*i),
                None => out.extend(p.iter().filter_map(|b| self.ids.get(&[*b][..]))),
            }
        }
    }
}

/// Découpe en mots comme l'expression de GPT-4 et Qwen :
/// `'s|'t|'re|'ve|'m|'ll|'d | [^\r\n\p{L}\p{N}]?\p{L}+ | \p{N}{1,k} | ?[^\s\p{L}\p{N}]+[\r\n]* | \s*[\r\n]+ | \s+(?!\S) | \s+`
///
/// Avec `camel`, comme GPT-4o : un mot est `[^a-z]*[^A-Z]+` ou `[^a-z]+[^A-Z]*` (lettres seulement), suivi de son
/// éventuel `'s`, et la ponctuation emporte aussi les `/`.
fn split(t: &str, digits: usize, camel: bool, mut f: impl FnMut(&str)) {
    let c: Vec<(usize, char)> = t.char_indices().collect();
    let at = |i: usize| c.get(i).map_or(t.len(), |x| x.0);
    let ch = |i: usize| c.get(i).map(|x| x.1);
    let letter = |i: usize| ch(i).is_some_and(char::is_alphabetic);
    let number = |i: usize| ch(i).is_some_and(char::is_numeric);
    let space = |i: usize| ch(i).is_some_and(char::is_whitespace);
    let nl = |i: usize| matches!(ch(i), Some('\r' | '\n'));
    let other = |i: usize| i < c.len() && !letter(i) && !number(i) && !space(i);
    let mut i = 0;
    while i < c.len() {
        // Longueur de « 's », « 're »… à cet endroit.
        let short = |i: usize| {
            if ch(i) != Some('\'') {
                return 0;
            }
            let two: String = (i + 1..i + 3).filter_map(ch).flat_map(char::to_lowercase).collect();
            if ["re", "ve", "ll"].contains(&two.as_str()) { 3 } else if two.starts_with(['s', 't', 'm', 'd']) { 2 } else { 0 }
        };
        let mut j = if camel { i } else { i + short(i) };
        if j == i {
            let s = if letter(i) { i } else { i + 1 };
            if letter(s) && !number(i) && !nl(i) {
                j = s;
                if camel {
                    let big = |k: usize| letter(k) && !ch(k).is_some_and(|c| c.is_ascii_lowercase());
                    let small = |k: usize| letter(k) && !ch(k).is_some_and(|c| c.is_ascii_uppercase());
                    while big(j) {
                        j += 1;
                    }
                    if small(j) {
                        while small(j) {
                            j += 1;
                        }
                    } else if let Some(k) = (s..j).rev().find(|k| small(*k)) {
                        // Que des majuscules ensuite : le mot finit sur la dernière lettre qui n'en est pas une.
                        j = k + 1;
                    }
                    j += short(j);
                } else {
                    while letter(j) {
                        j += 1;
                    }
                }
            } else if number(i) {
                while number(j) && j - i < digits {
                    j += 1;
                }
            } else {
                let s = if ch(i) == Some(' ') { i + 1 } else { i };
                if other(s) {
                    j = s;
                    while other(j) {
                        j += 1;
                    }
                    while nl(j) || camel && ch(j) == Some('/') {
                        j += 1;
                    }
                } else {
                    while space(j) {
                        j += 1;
                    }
                    match (i..j).rev().find(|k| nl(*k)) {
                        Some(k) => j = k + 1,
                        // laisse un espace au mot suivant
                        None if j < c.len() && j - i > 1 => j -= 1,
                        None => {}
                    }
                }
            }
        }
        f(&t[at(i)..at(j)]);
        i = j;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_like_gpt4() {
        let cut = |t: &str, d, camel| {
            let mut v = vec![];
            split(t, d, camel, |w| v.push(w.to_owned()));
            assert_eq!(v.concat(), t);
            v
        };
        let s = |t: &str, d| cut(t, d, false);
        assert_eq!(cut("It's HTTPServer camelCase ABC http://a", 3, true), ["It's", " HTTPServer", " camel", "Case", " ABC", " http", "://", "a"]);
        assert_eq!(s("Hello, world! It's 2026.", 1), ["Hello", ",", " world", "!", " It", "'s", " ", "2", "0", "2", "6", "."]);
        assert_eq!(s("a  b\n\n  c", 3), ["a", " ", " b", "\n\n", " ", " c"]);
        assert_eq!(s("x = foo(1234);\n", 3), ["x", " =", " foo", "(", "123", "4", ");\n"]);
        assert_eq!(s("l'été  ", 1), ["l", "'été", "  "]);
    }

    #[test]
    fn byte_table_is_reversible() {
        let all: std::collections::HashSet<char> = (0..=255).map(byte_char).collect();
        assert_eq!(all.len(), 256);
        assert_eq!((byte_char(b' '), byte_char(b'\n')), ('Ġ', 'Ċ'));
    }
}
