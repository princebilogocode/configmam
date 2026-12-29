//! Une conversation : le texte entre, les mots sortent un par un.

use crate::experts::{Experts, Limits, Need, Stats};
use crate::gguf::Gguf;
use crate::math::softmax;
use crate::model::Model;
use crate::sha::Sha;
use crate::tokenizer::Tokenizer;
use std::fs::File;
use std::io::{Seek, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode {
    /// Résultat identique au modèle complet.
    Faithful,
    /// Laisse de côté les experts qui comptent peu, dans une limite d'erreur mesurée.
    Fluid,
}

#[derive(Clone, Debug)]
pub struct Options {
    pub max: usize,
    pub temperature: f32,
    pub top_p: f32,
    pub top_k: usize,
    pub repeat: f32,
    pub seed: u64,
    pub mode: Mode,
    /// Mots proposés d'avance, 0 : aucun.
    pub draft: usize,
    /// Tokens du début qui reviendront à chaque fois : les consignes. Leur lecture est gardée sur le disque.
    pub keep: usize,
    /// Part d'erreur du mode fluide.
    pub tolerance: f32,
}
impl Default for Options {
    fn default() -> Self {
        Options { max: 1024, temperature: 0.7, top_p: 0.8, top_k: 20, repeat: 1.05, seed: 0, mode: Mode::Faithful, draft: 4, keep: 0, tolerance: 0.1 }
    }
}

#[derive(Clone, Copy, Default, Debug)]
pub struct Report {
    pub prompt: usize,
    /// Tokens du début repris de l'échange précédent.
    pub reused: usize,
    /// Tokens du début déjà lus.
    pub read: usize,
    pub prompt_time: Duration,
    pub tokens: usize,
    pub time: Duration,
    pub drafted: usize,
    pub accepted: usize,
    pub experts: Option<Stats>,
}

pub struct Engine {
    pub model: Model,
    pub tok: Tokenizer,
    pub template: Option<String>,
    past: Vec<u32>,
    /// Dossier où garder la lecture des consignes.
    pub memo: Option<PathBuf>,
    /// Ce qui distingue ce modèle d'un autre.
    mark: String,
}

/// En dessous, relire va plus vite que chercher.
const WORTH: usize = 32;
/// Place totale des lectures gardées, et d'une seule.
const MEMO: u64 = 1_500_000_000;

/// Lecture d'une longue question par paquets : chaque expert n'est chargé qu'une fois par paquet.
const CHUNK: usize = 256;

pub struct Setup {
    pub threads: usize,
    pub limits: Limits,
    /// Copie de `experts.bin` sur un second disque.
    pub mirror: Option<PathBuf>,
}

impl Engine {
    /// `path` : un fichier GGUF, ou le dossier d'un modèle préparé.
    pub fn open(path: &Path, s: Setup) -> Result<Engine, String> {
        let (g, experts) = if path.is_dir() {
            let p = crate::prepare::open(path)?;
            let g = Gguf::open(&p.base).map_err(|e| e.to_string())?;
            let c = crate::model::Config::new(&g)?;
            if p.maps.len() != c.layers {
                return Err("modèle préparé illisible : relance sa préparation".into());
            }
            let size = |p: &Path| std::fs::metadata(p).map(|m| m.len()).ok();
            let mut files = p.experts.clone();
            // Déjà sur deux disques : une copie n'apporterait rien.
            files.extend(s.mirror.filter(|m| p.experts.len() == 1 && size(m) == size(&p.experts[0])));
            let e = Experts::open(&files, p.maps, c.experts, c.active, c.dim, c.ff, c.act, s.limits)?;
            (g, Some(e))
        } else {
            (Gguf::open(path).map_err(|e| e.to_string())?, None)
        };
        let files: Vec<&Path> = g.files.iter().map(PathBuf::as_path).collect();
        let tok = Tokenizer::new(&g)?;
        let model = Model::load(&g, &files, experts, s.threads)?;
        if tok.vocab() < model.cfg.vocab {
            return Err("vocabulaire incohérent".into());
        }
        let info = |p: &Path| std::fs::metadata(p).ok().map(|m| (m.len(), m.modified().ok()));
        let mark = format!("{:?} {:?}", g.files, g.files.iter().map(|f| info(f)).collect::<Vec<_>>());
        Ok(Engine {
            memo: None,
            mark,
            tok,
            template: g.str("tokenizer.chat_template").map(str::to_owned),
            model,
            past: vec![],
        })
    }

    /// Continue `prompt`. `emit` reçoit chaque morceau de texte et rend faux pour arrêter.
    pub fn generate(&mut self, prompt: &[u32], o: &Options, emit: &mut dyn FnMut(&str, &Report) -> bool) -> Result<Report, String> {
        let r = self.go(prompt, o, emit);
        if r.is_err() {
            self.past.clear(); // mémoire de conversation dans un état inconnu
        }
        r
    }

    /// Lit d'avance le début de la prochaine demande, tant que `free` le permet.
    pub fn read_ahead(&mut self, ids: &[u32], free: &dyn Fn() -> bool) -> Result<(), String> {
        if ids.len() + CHUNK >= self.model.cfg.ctx {
            return Ok(());
        }
        let same = self.past.iter().zip(ids).take_while(|(a, b)| a == b).count();
        let same = self.model.trim(same);
        self.past.truncate(same);
        // Petits morceaux : une vraie question ne doit pas attendre.
        for part in ids[same..].chunks(16) {
            if !free() {
                break;
            }
            if let Err(e) = self.model.forward(part, self.past.len(), Need::Exact, 0) {
                self.past.clear();
                return Err(e);
            }
            self.past.extend_from_slice(part);
        }
        Ok(())
    }

    /// Fichier d'une lecture : il dépend du modèle, des tokens et de la part d'erreur admise.
    fn memo_file(&self, ids: &[u32], o: &Options) -> Option<PathBuf> {
        let mut h = Sha::default();
        h.add(format!("1 {} {:?} {}", self.mark, o.mode, if o.mode == Mode::Fluid { o.tolerance } else { 0.0 }).as_bytes());
        h.add(&ids.iter().flat_map(|i| i.to_le_bytes()).collect::<Vec<_>>());
        Some(self.memo.as_ref()?.join(format!("{}.lecture", &h.end()[..32])))
    }

    /// Reprend une lecture gardée. Faux s'il n'y en a pas, ou si elle est abîmée.
    fn recall(&mut self, f: &Path, ids: &[u32]) -> bool {
        let Ok(file) = File::open(f) else { return false };
        let r = self.model.restore(ids.len(), &mut std::io::BufReader::with_capacity(1 << 20, &file));
        // Écrit entier puis renommé, un fichier trop court ou trop long n'est pas à nous.
        let end = r.is_ok() && (&file).stream_position().ok() == file.metadata().ok().map(|m| m.len());
        self.past.clear();
        if end {
            self.past.extend_from_slice(ids);
            let _ = File::options().write(true).open(f).and_then(|f| f.set_modified(std::time::SystemTime::now()));
        } else {
            self.model.trim(0);
            drop(file);
            let _ = std::fs::remove_file(f);
        }
        end
    }

    /// Garde la lecture des `n` premiers tokens, et efface les plus anciennes s'il y en a trop.
    fn memorize(&mut self, f: &Path, n: usize) -> Result<(), String> {
        let size = self.model.dump_size(n);
        let dir = f.parent().ok_or("dossier absent")?;
        if size > MEMO / 2 {
            return Ok(());
        }
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let mut old: Vec<_> = std::fs::read_dir(dir).map_err(|e| e.to_string())?.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "lecture")).filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.metadata().ok()?.len(), e.path()))).collect();
        old.sort();
        let mut total = size + old.iter().map(|x| x.1).sum::<u64>();
        for (_, n, p) in old {
            if total > MEMO && std::fs::remove_file(p).is_ok() {
                total -= n;
            }
        }
        let tmp = f.with_extension("tmp");
        let mut w = std::io::BufWriter::with_capacity(1 << 20, File::create(&tmp).map_err(|e| e.to_string())?);
        let r = self.model.dump(n, &mut w).and_then(|ok| w.flush().map(|()| ok).map_err(|e| e.to_string()));
        drop(w);
        match r {
            Ok(true) => std::fs::rename(&tmp, f).map_err(|e| e.to_string()),
            r => {
                let _ = std::fs::remove_file(&tmp);
                r.map(|_| ())
            }
        }
    }

    fn go(&mut self, prompt: &[u32], o: &Options, emit: &mut dyn FnMut(&str, &Report) -> bool) -> Result<Report, String> {
        let ctx = self.model.cfg.ctx;
        if prompt.is_empty() || prompt.len() >= ctx {
            return Err(format!("texte trop long : {} tokens, ce modèle en accepte {ctx}", prompt.len()));
        }
        let need = if o.mode == Mode::Faithful { Need::Exact } else { Need::Within(o.tolerance) };
        // Une question courte ne profite pas des experts chargés pour ses voisins, et la réponse entière en dépend :
        // mesurée mémoire vide, elle faisait l'essentiel de l'écart avec le modèle complet.
        let fine = if o.mode == Mode::Faithful { Need::Exact } else { Need::Within(o.tolerance / 2.0) };
        // Le dernier token est toujours recalculé : ses scores servent.
        let same = self.past.iter().zip(prompt).take_while(|(a, b)| a == b).count().min(prompt.len() - 1);
        let keep = if (WORTH..prompt.len()).contains(&o.keep) { o.keep } else { 0 };
        // D'abord revenir en arrière : un modèle à état ne s'arrête pas toujours où on le voudrait, parfois il repart de
        // zéro. C'est ce point réel qu'il faut comparer à la lecture gardée.
        let same = self.model.trim(same);
        self.past.truncate(same);
        let memo = self.memo_file(&prompt[..keep], o).filter(|_| keep > same);
        let known = memo.as_ref().is_some_and(|f| self.recall(f, &prompt[..keep]));
        let same = self.past.len();
        let memo = memo.filter(|_| !known);
        let mut rep = Report { prompt: prompt.len(), reused: same, ..Default::default() };
        if let Some(e) = &mut self.model.experts {
            let s = &mut e.stats;
            *s = Stats { used: s.used, budget: s.budget, total: s.total, ..Default::default() };
        }
        // Un tirage parmi les premiers n'a pas besoin des autres.
        self.model.quick = o.temperature <= 0.0 || (1..=200).contains(&o.top_k);
        let start = Instant::now();
        let mut logits = vec![];
        while self.past.len() < prompt.len() {
            let at = self.past.len();
            // Un état récurrent ne se rembobine pas : on en garde un juste avant la réponse, là où la question
            // suivante reprendra. Le modèle de conversation réécrit parfois les tout derniers tokens.
            let stop = prompt.len().saturating_sub(8);
            let to = if self.model.recurrent() && at < stop { stop } else { prompt.len() };
            let to = if memo.is_some() && at < keep { to.min(keep) } else { to };
            if at == stop {
                self.model.mark();
            }
            let part = &prompt[at..to.min(at + CHUNK)];
            let end = at + part.len() == prompt.len();
            logits = self.model.forward(part, at, if end && part.len() <= 64 { fine } else { need }, end as usize)?;
            self.past.extend_from_slice(part);
            rep.read = self.past.len();
            // Seulement si cette lecture a coûté du temps.
            if let Some(f) = memo.as_ref().filter(|_| rep.read == keep && start.elapsed() > Duration::from_secs(2))
                && let Err(e) = self.memorize(f, keep)
            {
                eprintln!("lecture non gardée : {e}");
            }
            rep.experts = self.model.experts.as_ref().map(|e| e.stats);
            if !emit("", &rep) {
                rep.prompt_time = start.elapsed();
                return Ok(rep);
            }
        }
        rep.prompt_time = start.elapsed();
        let start = Instant::now();
        let mut rng = o.seed ^ 0x9E37_79B9_7F4A_7C15;
        let mut text = Utf8::default();
        let vocab = self.model.cfg.vocab;
        let mut next = pick(&mut logits, &self.past, o, &mut rng);
        // Nombre de propositions, ajusté selon leur réussite.
        let mut width = o.draft as f32;
        loop {
            if self.tok.eos.contains(&next) {
                break;
            }
            rep.tokens += 1;
            rep.experts = self.model.experts.as_ref().map(|e| e.stats);
            if !emit(&text.push(self.tok.bytes(next)), &rep) || rep.tokens >= o.max || self.past.len() + 1 >= ctx {
                break;
            }
            let room = (o.max - rep.tokens).min(ctx - self.past.len() - 2);
            // En mode approché, un passage de vérification coûte presque autant que la proposition : on se contente de recopier.
            let draft = self.draft(next, (width.round() as usize).min(o.draft).min(room), o.mode == Mode::Faithful)?;
            rep.drafted += draft.len();
            let mut batch = vec![next];
            batch.extend(&draft);
            let mut all = self.model.forward(&batch, self.past.len(), need, batch.len())?;
            let mut stop = false;
            for (i, l) in all.chunks_exact_mut(vocab).enumerate() {
                self.past.push(batch[i]);
                next = pick(l, &self.past, o, &mut rng);
                if draft.get(i) != Some(&next) {
                    break;
                }
                rep.accepted += 1;
                if self.tok.eos.contains(&next) {
                    stop = true;
                    break;
                }
                rep.tokens += 1;
                if !emit(&text.push(self.tok.bytes(next)), &rep) {
                    stop = true;
                    break;
                }
                // `next` est déjà dans le lot suivant de la boucle
            }
            width = adapt(width, o.draft, &draft, rep);
            if stop {
                break;
            }
        }
        emit(&text.finish(), &rep);
        rep.time = start.elapsed();
        rep.experts = self.model.experts.as_ref().map(|e| e.stats);
        Ok(rep)
    }

    /// Propose la suite : d'abord en recopiant un passage déjà vu, sinon avec les experts en mémoire.
    fn draft(&mut self, next: u32, n: usize, guess: bool) -> Result<Vec<u32>, String> {
        if n == 0 {
            return Ok(vec![]);
        }
        let mut seq = self.past.clone();
        seq.push(next);
        let seen = lookup(&seq, n);
        if self.model.foresees() {
            // La tête de prédiction juge aussi le passage retrouvé : s'il commence comme elle le pense, il est repris
            // plus loin qu'elle n'oserait aller.
            let g = self.model.guess(next, n.min(1))?;
            return Ok(match seen {
                Some(d) if !g.is_empty() && d.len() > g.len() && d.starts_with(&g) => d,
                _ => g,
            });
        }
        if let Some(d) = seen {
            return Ok(d);
        }
        if !guess || self.model.experts.is_none() {
            return Ok(vec![]);
        }
        let mut out = vec![];
        let mut last = next;
        for i in 0..n {
            let mut l = self.model.forward(&[last], self.past.len() + i, Need::Memory, 1)?;
            softmax(&mut l);
            let (id, p) = l.iter().enumerate().fold((0, 0.0), |a, (i, &p)| if p > a.1 { (i, p) } else { a });
            if p < 0.4 {
                break; // proposition trop incertaine pour valoir une vérification
            }
            last = id as u32;
            out.push(last);
        }
        Ok(out)
    }
}

fn adapt(width: f32, max: usize, draft: &[u32], r: Report) -> f32 {
    if draft.is_empty() || r.drafted < 8 {
        return width;
    }
    let rate = r.accepted as f32 / r.drafted as f32;
    (max as f32 * (rate * 1.5)).clamp(1.0, max as f32)
}

/// La fin du texte est-elle déjà apparue ? Si oui, ce qui suivait est une bonne proposition.
fn lookup(seq: &[u32], n: usize) -> Option<Vec<u32>> {
    const K: usize = 3;
    if seq.len() <= K {
        return None;
    }
    let tail = &seq[seq.len() - K..];
    let i = (0..seq.len() - K).rev().take(8192).find(|i| &seq[*i..i + K] == tail)?;
    Some(seq[i + K..].iter().take(n).copied().collect())
}

/// Choisit le prochain token.
fn pick(l: &mut [f32], past: &[u32], o: &Options, rng: &mut u64) -> u32 {
    if o.repeat != 1.0 {
        let mut seen: Vec<u32> = past[past.len().saturating_sub(64)..].to_vec();
        seen.sort_unstable();
        seen.dedup();
        for t in seen {
            let v = &mut l[t as usize];
            *v = if *v > 0.0 { *v / o.repeat } else { *v * o.repeat };
        }
    }
    let top = |l: &[f32]| (0..l.len()).max_by(|a, b| l[*a].total_cmp(&l[*b])).unwrap_or(0) as u32;
    if o.temperature <= 0.0 {
        return top(l);
    }
    let k = if o.top_k == 0 { l.len() } else { o.top_k.min(l.len()) };
    // Les tokens écartés par le tri rapide valent moins l'infini.
    let mut ids: Vec<u32> = (0..l.len() as u32).filter(|i| l[*i as usize] > f32::NEG_INFINITY).collect();
    if k < ids.len() {
        ids.select_nth_unstable_by(k - 1, |a, b| l[*b as usize].total_cmp(&l[*a as usize]));
        ids.truncate(k);
    }
    ids.sort_by(|a, b| l[*b as usize].total_cmp(&l[*a as usize]));
    let mut p: Vec<f32> = ids.iter().map(|i| l[*i as usize] / o.temperature).collect();
    softmax(&mut p);
    let mut sum = 0.0;
    let n = p.iter().position(|v| {
        sum += v;
        sum >= o.top_p
    });
    let n = n.map_or(p.len(), |n| n + 1);
    *rng ^= *rng << 13;
    *rng ^= *rng >> 7;
    *rng ^= *rng << 17;
    let mut r = (*rng >> 40) as f32 / (1u64 << 24) as f32 * p[..n].iter().sum::<f32>();
    for (i, v) in p[..n].iter().enumerate() {
        r -= v;
        if r <= 0.0 {
            return ids[i];
        }
    }
    ids[n - 1]
}

/// Un caractère peut être à cheval sur deux tokens : on n'affiche que les caractères complets.
#[derive(Default)]
struct Utf8(Vec<u8>);
impl Utf8 {
    fn push(&mut self, b: &[u8]) -> String {
        self.0.extend_from_slice(b);
        let mut out = String::new();
        loop {
            match std::str::from_utf8(&self.0) {
                Ok(s) => {
                    out.push_str(s);
                    self.0.clear();
                    return out;
                }
                Err(e) => {
                    let n = e.valid_up_to();
                    out.push_str(std::str::from_utf8(&self.0[..n]).unwrap());
                    match e.error_len() {
                        Some(k) => {
                            out.push('\u{FFFD}');
                            self.0.drain(..n + k);
                        }
                        None => {
                            self.0.drain(..n);
                            return out;
                        }
                    }
                }
            }
        }
    }
    fn finish(&mut self) -> String {
        String::from_utf8_lossy(&std::mem::take(&mut self.0)).into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn characters_are_never_cut() {
        let mut u = Utf8::default();
        let b = "é🙂".as_bytes();
        let s: String = b.iter().map(|x| u.push(&[*x])).collect();
        assert_eq!(s, "é🙂");
        assert_eq!(u.push(&[0xff, b'a']), "\u{FFFD}a");
    }

    #[test]
    fn repeated_text_is_proposed() {
        assert_eq!(lookup(&[1, 2, 3, 4, 5, 9, 1, 2, 3], 2), Some(vec![4, 5]));
        assert_eq!(lookup(&[1, 2, 3, 4, 5], 2), None);
    }

    #[test]
    fn sampling_respects_its_limits() {
        let o = Options { temperature: 0.0, repeat: 1.0, ..Default::default() };
        assert_eq!(pick(&mut [0.1, 3.0, 2.0], &[], &o, &mut 1), 1);
        let o = Options { temperature: 1.0, top_k: 2, top_p: 1.0, repeat: 1.0, ..Default::default() };
        let mut r = 77;
        let mut n = [0; 4];
        for _ in 0..2000 {
            n[pick(&mut [1.0, 1.0, -1.0, -5.0], &[], &o, &mut r) as usize] += 1;
        }
        assert!(n[2] == 0 && n[3] == 0 && n[0] > 800 && n[1] > 800, "{n:?}");
    }
}
