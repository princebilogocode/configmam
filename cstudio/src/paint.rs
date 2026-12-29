//! Images : la famille Stable Diffusion, calculée sur le processeur. CLIP lit la description, un réseau en U enlève
//! peu à peu le bruit d'une petite image latente, et un décodeur la change en points.
//!
//! La version avec la description et celle sans avancent ensemble : les poids ne sont lus qu'une fois pour les deux.
//! Ce que chaque couche retient du texte ne change pas d'une étape à l'autre : c'est calculé une seule fois.

use crate::conv::{Conv, Even, Halve, Map, Pile, point};
use crate::layers::{Keys, Linear, Noise, Weights, attend, even_out, rows};
use crate::math;
use crate::pool::{Out, Pool};
use std::collections::HashMap;
use std::path::Path;

/// Une image : trois octets par point.
#[derive(Clone, Default)]
pub struct Picture {
    pub w: usize,
    pub h: usize,
    pub rgb: Vec<u8>,
}

pub struct Ask<'a> {
    pub prompt: &'a str,
    /// Ce que l'image ne doit pas montrer.
    pub avoid: &'a str,
    /// Largeur et hauteur, multiples de 64.
    pub size: (usize, usize),
    pub steps: usize,
    /// Fidélité à la description. À 1, le calcul est deux fois plus court.
    pub guide: f32,
    pub seed: u64,
    pub way: Way,
    /// Image de départ, à la bonne taille, et part à réinventer.
    pub from: Option<(&'a Picture, f32)>,
}

/// Le chemin du bruit à l'image.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Way {
    /// Modèles LCM : quelques étapes, avec un peu de bruit neuf à chacune.
    Lcm,
    /// Euler avec bruit ajouté, pour les autres.
    Euler,
}

pub enum Event<'a> {
    Load,
    /// Part du dessin déjà faite, de 0 à 1.
    Draw(f32),
    /// Où en est l'image, en tout petit.
    View(&'a Picture),
    /// Part du décodage déjà faite.
    Finish(f32),
}
type Watch<'a> = &'a mut dyn FnMut(Event) -> bool;

fn halt() -> String {
    "Arrêté.".into()
}

// ---------------------------------------------------------------- les mots

const START: u32 = 49406;
const END: u32 = 49407;
/// Mots d'une page, repères compris.
const PAGE: usize = 77;

/// Le découpage en mots de CLIP.
struct Words {
    ids: HashMap<String, u32>,
    ranks: HashMap<(u32, u32), u32>,
    bytes: [char; 256],
}
impl Words {
    fn new() -> Words {
        // Chaque octet a son caractère imprimable, et sa place dans le vocabulaire suit cet ordre.
        let plain = |b: u32| (33..=126).contains(&b) || (161..=172).contains(&b) || (174..=255).contains(&b);
        let odd: Vec<u32> = (0..256).filter(|b| !plain(*b)).collect();
        let order: Vec<(u32, char)> = (0..256).filter(|b| plain(*b)).map(|b| (b, b)).chain(odd.iter().enumerate().map(|(i, b)| (*b, 256 + i as u32))).filter_map(|(b, c)| Some((b, char::from_u32(c)?))).collect();
        let mut bytes = ['\0'; 256];
        let mut ids = HashMap::new();
        for (i, (b, c)) in order.iter().enumerate() {
            bytes[*b as usize] = *c;
            ids.insert(c.to_string(), i as u32);
            ids.insert(format!("{c}</w>"), i as u32 + 256);
        }
        let mut ranks = HashMap::new();
        for (i, l) in include_str!("clip.txt").lines().skip(1).filter(|l| !l.is_empty()).enumerate() {
            if let Some((a, b)) = l.split_once(' ')
                && let (Some(x), Some(y)) = (ids.get(a), ids.get(b))
            {
                ranks.insert((*x, *y), i as u32);
                ids.insert(format!("{a}{b}"), 512 + i as u32);
            }
        }
        Words { ids, ranks, bytes }
    }

    fn word(&self, w: &str, out: &mut Vec<u32>) {
        let n = w.len();
        let mut p: Vec<u32> = w.bytes().enumerate().filter_map(|(i, b)| self.ids.get(&format!("{}{}", self.bytes[b as usize], if i + 1 == n { "</w>" } else { "" })).copied()).collect();
        while let Some((r, i)) = p.windows(2).enumerate().filter_map(|(i, w)| Some((*self.ranks.get(&(w[0], w[1]))?, i))).min() {
            p[i] = 512 + r;
            p.remove(i + 1);
        }
        out.extend(p);
    }

    fn cut(&self, text: &str) -> Vec<u32> {
        let text = text.to_lowercase();
        let (mut out, mut rest) = (vec![], text.trim_start());
        while let Some(c) = rest.chars().next() {
            let kind = |c: char| if c.is_whitespace() { 0 } else if c.is_alphabetic() { 1 } else if c.is_numeric() { 2 } else { 3 };
            let tail = ["'s", "'t", "'re", "'ve", "'m", "'ll", "'d"].into_iter().find(|t| rest.starts_with(t));
            // Les chiffres vont un par un, le reste par suites de même nature.
            let n = match (tail, kind(c)) {
                (Some(t), _) => t.len(),
                (_, 2) => c.len_utf8(),
                (_, k) => rest.find(|x| kind(x) != k).unwrap_or(rest.len()),
            };
            self.word(&rest[..n], &mut out);
            rest = rest[n..].trim_start();
        }
        out
    }
}

/// Une description découpée en pages, avec l'importance de chaque mot : `(brume:1.3)` la renforce, `[brume]` l'allège.
fn pages(words: &Words, text: &str) -> Vec<(Vec<u32>, Vec<f32>)> {
    let mut all: Vec<(u32, f32)> = vec![];
    for (part, k) in stress(text) {
        all.extend(words.cut(&part).into_iter().map(|w| (w, k)));
    }
    let mut out = vec![];
    for p in all.chunks(PAGE - 2).chain(std::iter::once(&[][..]).take(all.is_empty() as usize)) {
        let mut ids = vec![START];
        let mut ks = vec![1.0];
        ids.extend(p.iter().map(|w| w.0));
        ks.extend(p.iter().map(|w| w.1));
        ids.resize(PAGE, END);
        ks.resize(PAGE, 1.0);
        out.push((ids, ks));
    }
    out
}

/// Morceaux de texte et leur importance.
fn stress(text: &str) -> Vec<(String, f32)> {
    let mut out: Vec<(String, f32)> = vec![];
    let mut open: Vec<(char, usize)> = vec![];
    let mut now = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if matches!(chars.peek(), Some('(' | ')' | '[' | ']')) => now.extend(chars.next()),
            '(' | '[' => {
                out.push((std::mem::take(&mut now), 1.0));
                open.push((c, out.len()));
            }
            ')' | ']' if open.last().is_some_and(|(o, _)| (*o == '(') == (c == ')')) => {
                let mut k = if c == ')' { 1.1 } else { 1.0 / 1.1 };
                if c == ')'
                    && let Some((a, b)) = now.rsplit_once(':')
                    && let Ok(v) = b.trim().parse::<f32>()
                {
                    k = v.clamp(0.0, 3.0);
                    now = a.to_owned();
                }
                out.push((std::mem::take(&mut now), 1.0));
                let (_, from) = open.pop().unwrap_or((c, 0));
                out[from..].iter_mut().for_each(|p| p.1 *= k);
            }
            c => now.push(c),
        }
    }
    out.push((now, 1.0));
    out.retain(|p| !p.0.trim().is_empty());
    out
}

// ---------------------------------------------------------------- CLIP

struct Layer {
    norms: [[Vec<f32>; 2]; 2],
    qkv: [Linear; 3],
    out: Linear,
    up: Linear,
    down: Linear,
}
struct Clip {
    c: usize,
    words: Vec<f32>,
    places: Vec<f32>,
    layers: Vec<Layer>,
    last: [Vec<f32>; 2],
}
fn pair(f: &Weights, k: &str, n: usize) -> Result<[Vec<f32>; 2], String> {
    Ok([f.plain(&format!("{k}.weight"), &[n])?, f.plain(&format!("{k}.bias"), &[n])?])
}
impl Clip {
    fn open(f: &Weights, at: &str, ids: &[u32]) -> Result<Clip, String> {
        let name = format!("{at}.embeddings.token_embedding.weight");
        let dims = f.g.tensors.get(&name).map(|t| t.dims.clone()).filter(|d| d.len() == 2).ok_or_else(|| format!("{} : il manque le lecteur de texte.", f.name))?;
        let c = dims[0];
        let mut words = vec![];
        for id in ids {
            let (ty, b) = f.raw(&name, &dims, *id as usize..*id as usize + 1)?;
            let from = words.len();
            words.resize(from + c, 0.0);
            crate::quant::decode_fast(ty, &b, &mut words[from..]);
        }
        let mut layers = vec![];
        while f.has(&format!("{at}.encoder.layers.{}.layer_norm1.weight", layers.len())) {
            let k = format!("{at}.encoder.layers.{}", layers.len());
            let l = |n: &str| f.linear(&format!("{k}.self_attn.{n}"), c, c);
            layers.push(Layer {
                norms: [pair(f, &format!("{k}.layer_norm1"), c)?, pair(f, &format!("{k}.layer_norm2"), c)?],
                qkv: [l("q_proj")?, l("k_proj")?, l("v_proj")?],
                out: l("out_proj")?,
                up: f.linear(&format!("{k}.mlp.fc1"), c, 4 * c)?,
                down: f.linear(&format!("{k}.mlp.fc2"), 4 * c, c)?,
            });
        }
        Ok(Clip { c, words, places: f.plain(&format!("{at}.embeddings.position_embedding.weight"), &[c, PAGE])?, layers, last: pair(f, &format!("{at}.final_layer_norm"), c)? })
    }

    /// Ce que le modèle retient des mots à partir de `from`, une page à la fois. `ks` : leur importance.
    fn read(&self, pool: &Pool, from: usize, ks: &[f32]) -> Vec<f32> {
        let c = self.c;
        let mut all = self.words[from * c..][..ks.len() * c].to_vec();
        for page in all.chunks_exact_mut(PAGE * c) {
            let mut x = page.to_vec();
            math::add(&mut x, &self.places);
            let [mut q, mut k, mut v, mut a, mut o] = [const { Vec::new() }; 5];
            for l in &self.layers {
                let mut y = x.clone();
                rows(pool, &mut y, c, |_, r| even_out(r, &l.norms[0], 1e-5));
                l.qkv.iter().zip([&mut q, &mut k, &mut v]).for_each(|(l, o)| l.wide(pool, &y, o));
                attend(pool, &q, &k, &v, c / 64, c / 64, 64, |i| 0..i + 1, &mut a);
                l.out.wide(pool, &a, &mut o);
                math::add(&mut x, &o);
                y.copy_from_slice(&x);
                rows(pool, &mut y, c, |_, r| even_out(r, &l.norms[1], 1e-5));
                l.up.wide(pool, &y, &mut o);
                // La GELU approchée de CLIP : x fois la sigmoïde de 1,702 x.
                rows(pool, &mut o, 4 * c, |_, r| {
                    r.iter_mut().for_each(|v| *v *= 1.702);
                    let k = [1.0 / 1.702; 64];
                    r.chunks_mut(64).for_each(|r| math::silu_mul(r, &k[..r.len()]));
                });
                l.down.wide(pool, &o, &mut a);
                math::add(&mut x, &a);
            }
            rows(pool, &mut x, c, |_, r| even_out(r, &self.last, 1e-5));
            page.copy_from_slice(&x);
        }
        // L'importance donnée aux mots change leur force, pas la moyenne de l'ensemble.
        if ks.iter().any(|k| *k != 1.0) {
            let mean = |x: &[f32]| x.iter().map(|v| *v as f64).sum::<f64>() / x.len() as f64;
            let before = mean(&all);
            all.chunks_exact_mut(c).zip(ks).for_each(|(r, k)| r.iter_mut().for_each(|v| *v *= k));
            let k = (before / mean(&all)) as f32;
            all.iter_mut().for_each(|v| *v *= k);
        }
        all
    }
}

// ---------------------------------------------------------------- les briques

struct Kit<'a> {
    pool: &'a Pool,
    pile: Pile,
}
impl Kit<'_> {
    fn wide(&self, l: &Linear, x: &[f32]) -> Vec<f32> {
        let mut o = self.pile.take(x.len() / l.ins * l.outs);
        l.wide(self.pool, x, &mut o);
        o
    }
    fn copy(&self, x: &Map) -> Map {
        let mut o = self.pile.map(x.n, x.h, x.w, x.c);
        let (n, to) = (1 << 16, Out(o.d.as_mut_ptr()));
        // SAFETY: des morceaux disjoints, de même longueur.
        self.pool.run(x.d.len().div_ceil(n), |i| unsafe { to.slice(i * n, n.min(x.d.len() - i * n)).copy_from_slice(&x.d[i * n..(i * n + n).min(x.d.len())]) });
        o
    }
    fn add(&self, x: &mut [f32], y: &[f32]) {
        rows_any(self.pool, x, 1 << 15, |i, x| math::add(x, &y[i << 15..][..x.len()]));
    }
    fn free(&self, x: Map) {
        self.pile.give(x.d);
    }
}
/// `f(numéro, morceau)` sur des morceaux de `n` valeurs, le dernier plus court.
fn rows_any(pool: &Pool, x: &mut [f32], n: usize, f: impl Fn(usize, &mut [f32]) + Sync) {
    let (len, o) = (x.len(), Out(x.as_mut_ptr()));
    // SAFETY: des morceaux disjoints.
    pool.run(len.div_ceil(n), |i| f(i, unsafe { o.slice(i * n, n.min(len - i * n)) }));
}

struct Res {
    norms: [Even; 2],
    convs: [Conv; 2],
    time: Option<Linear>,
    skip: Option<Linear>,
}
impl Res {
    /// `k` : les noms des deux normalisations, des deux convolutions, du temps et du raccourci.
    fn open(f: &Weights, pool: &Pool, at: &str, k: [&str; 6], c: usize, eps: f64, time: usize) -> Result<Res, String> {
        let n = |k: &str| format!("{at}.{k}");
        let outs = f.g.tensors.get(&format!("{at}.{}.weight", k[2])).and_then(|t| t.dims.get(3).copied()).ok_or_else(|| format!("{} : il manque {at}.", f.name))?;
        Ok(Res {
            norms: [Even::open(f, &n(k[0]), c, eps)?, Even::open(f, &n(k[1]), outs, eps)?],
            convs: [Conv::open(f, &n(k[2]), c, outs, pool)?, Conv::open(f, &n(k[3]), outs, outs, pool)?],
            time: if time > 0 { Some(f.linear(&n(k[4]), time, outs)?) } else { None },
            skip: if c != outs { Some(point(f, &n(k[5]), c, outs)?) } else { None },
        })
    }
    /// `emb` : une ligne par image, déjà passée par la SiLU.
    fn run(&self, k: &Kit, x: Map, emb: &[f32]) -> Map {
        let mut h = k.copy(&x);
        self.norms[0].run(k.pool, &mut h, true);
        let mut y = self.convs[0].run(k.pool, &k.pile, &h);
        k.free(h);
        if let Some(l) = &self.time {
            let e = k.wide(l, emb);
            let (c, points) = (y.c, y.points());
            rows(k.pool, &mut y.d, c, |i, r| math::add(r, &e[i / points * c..][..c]));
            k.pile.give(e);
        }
        self.norms[1].run(k.pool, &mut y, true);
        let mut h = self.convs[1].run(k.pool, &k.pile, &y);
        k.free(y);
        match &self.skip {
            Some(l) => {
                let s = k.wide(l, &x.d);
                k.add(&mut h.d, &s);
                k.pile.give(s);
            }
            None => k.add(&mut h.d, &x.d),
        }
        k.free(x);
        h
    }
}

struct Block {
    norms: [[Vec<f32>; 2]; 3],
    own: [Linear; 4],
    text: [Linear; 4],
    wide: Linear,
    thin: Linear,
    /// Le texte vu par cette couche, pour chaque image.
    keys: Vec<Keys>,
}
struct Mixer {
    norm: Even,
    enter: Linear,
    blocks: Vec<Block>,
    leave: Linear,
    heads: usize,
}
fn flat(f: &Weights, k: &str, c: usize) -> Result<Linear, String> {
    if f.g.tensors.get(&format!("{k}.weight")).is_some_and(|t| t.dims.len() == 2) { f.linear(k, c, c) } else { point(f, k, c, c) }
}
impl Mixer {
    fn open(f: &Weights, at: &str, c: usize, ctx: usize) -> Result<Mixer, String> {
        let mut blocks = vec![];
        while f.has(&format!("{at}.transformer_blocks.{}.norm1.weight", blocks.len())) {
            let k = format!("{at}.transformer_blocks.{}", blocks.len());
            let four = |a: &str, from: usize| -> Result<[Linear; 4], String> {
                let l = |n: &str, ins| f.linear(&format!("{k}.{a}.{n}"), ins, c);
                Ok([l("to_q", c)?, l("to_k", from)?, l("to_v", from)?, l("to_out.0", c)?])
            };
            let n = |i: usize| pair(f, &format!("{k}.norm{i}"), c);
            blocks.push(Block {
                norms: [n(1)?, n(2)?, n(3)?],
                own: four("attn1", c)?,
                text: four("attn2", ctx)?,
                wide: f.linear(&format!("{k}.ff.net.0.proj"), c, 8 * c)?,
                thin: f.linear(&format!("{k}.ff.net.2"), 4 * c, c)?,
                keys: vec![],
            });
        }
        // Huit têtes pour la première génération, des têtes de 64 valeurs ensuite.
        let heads = if ctx == 768 { 8 } else { c / 64 };
        Ok(Mixer { norm: Even::open(f, &format!("{at}.norm"), c, 1e-6)?, enter: flat(f, &format!("{at}.proj_in"), c)?, blocks, leave: flat(f, &format!("{at}.proj_out"), c)?, heads })
    }

    fn learn(&mut self, pool: &Pool, ctx: &[f32], n: usize) {
        for b in &mut self.blocks {
            let (mut k, mut v) = (vec![], vec![]);
            b.text[1].wide(pool, ctx, &mut k);
            b.text[2].wide(pool, ctx, &mut v);
            let (c, one) = (b.text[1].outs, k.len() / n);
            b.keys = (0..n)
                .map(|i| {
                    let mut keys = Keys::default();
                    keys.set(pool, &k[i * one..][..one], &v[i * one..][..one], c, self.heads, c / self.heads);
                    keys
                })
                .collect();
        }
    }

    fn run(&self, k: &Kit, x: Map) -> Map {
        let (c, t, p) = (x.c, x.points(), k.pool);
        let mut y = k.copy(&x);
        self.norm.run(p, &mut y, false);
        let mut z = k.wide(&self.enter, &y.d);
        let mut y = y.d;
        let soft = 1.0 / ((c / self.heads) as f32).sqrt();
        let even = |z: &[f32], y: &mut [f32], n: &[Vec<f32>; 2]| {
            rows(p, y, c, |i, r| {
                r.copy_from_slice(&z[i * c..][..c]);
                even_out(r, n, 1e-5);
            })
        };
        let mut a = k.pile.take(t * c);
        for b in &self.blocks {
            even(&z, &mut y, &b.norms[0]);
            let [q, ks, v] = [0, 1, 2].map(|i| k.wide(&b.own[i], &y));
            let mut keys = Keys::default();
            for i in 0..x.n {
                let part = i * t * c..(i + 1) * t * c;
                keys.set(p, &ks[part.clone()], &v[part.clone()], c, self.heads, c / self.heads);
                keys.look(p, &q[part.clone()], c, &mut a, |s| math::soften(s, soft));
                let o = k.wide(&b.own[3], &a);
                k.add(&mut z[part], &o);
                k.pile.give(o);
            }
            [q, ks, v].into_iter().for_each(|v| k.pile.give(v));
            even(&z, &mut y, &b.norms[1]);
            let q = k.wide(&b.text[0], &y);
            for (i, keys) in b.keys.iter().take(x.n).enumerate() {
                let part = i * t * c..(i + 1) * t * c;
                keys.look(p, &q[part.clone()], c, &mut a, |s| math::soften(s, soft));
                let o = k.wide(&b.text[3], &a);
                k.add(&mut z[part], &o);
                k.pile.give(o);
            }
            k.pile.give(q);
            even(&z, &mut y, &b.norms[2]);
            let mut g = k.wide(&b.wide, &y);
            let mut half = k.pile.take(g.len() / 2);
            let from = Out(g.as_mut_ptr());
            rows(p, &mut half, 4 * c, |i, r| {
                // SAFETY: chaque ligne n'est lue que par la tâche qui l'écrit.
                let (a, b) = unsafe { from.slice(i * 8 * c, 8 * c) }.split_at_mut(4 * c);
                math::gelu(b);
                r.iter_mut().zip(a).zip(b).for_each(|((r, a), b)| *r = *a * *b);
            });
            k.pile.give(g);
            let o = k.wide(&b.thin, &half);
            k.add(&mut z, &o);
            [half, o].into_iter().for_each(|v| k.pile.give(v));
        }
        k.pile.give(a);
        k.pile.give(y);
        let mut o = k.wide(&self.leave, &z);
        k.pile.give(z);
        k.add(&mut o, &x.d);
        let r = Map { d: o, ..x };
        k.pile.give(x.d);
        r
    }
}

/// Chaque point devient un carré de quatre.
fn double(k: &Kit, x: Map) -> Map {
    let mut o = k.pile.map(x.n, x.h * 2, x.w * 2, x.c);
    let c = x.c;
    rows(k.pool, &mut o.d, x.w * 2 * c, |i, r| {
        let (n, y) = (i / (x.h * 2), i % (x.h * 2) / 2);
        let from = &x.d[(n * x.h + y) * x.w * c..][..x.w * c];
        for (o, v) in r.chunks_exact_mut(2 * c).zip(from.chunks_exact(c)) {
            o[..c].copy_from_slice(v);
            o[c..].copy_from_slice(v);
        }
    });
    k.free(x);
    o
}

// ---------------------------------------------------------------- le réseau en U

enum Part {
    Conv(Conv),
    Res(Res),
    Mix(Mixer),
    Down(Halve),
    Up(Conv),
}
struct Unet {
    time: [Linear; 2],
    first: usize,
    downs: Vec<Vec<Part>>,
    mid: Vec<Part>,
    ups: Vec<Vec<Part>>,
    norm: Even,
    last: Conv,
}
const U: &str = "model.diffusion_model";
impl Unet {
    fn open(f: &Weights, pool: &Pool, ctx: usize) -> Result<Unet, String> {
        let dim = |k: &str, i: usize| f.g.tensors.get(k).and_then(|t| t.dims.get(i).copied());
        let miss = || format!("{} : ce modèle d'images n'est pas de la famille attendue.", f.name);
        let first = dim(&format!("{U}.time_embed.0.weight"), 0).ok_or_else(miss)?;
        let emb = 4 * first;
        const NAMES: [&str; 6] = ["in_layers.0", "out_layers.0", "in_layers.2", "out_layers.3", "emb_layers.1", "skip_connection"];
        // Les parties d'un étage, lues dans l'ordre jusqu'à ce qu'il n'y en ait plus. `c` : canaux à l'entrée, puis à la sortie.
        let floor = |at: &str, c: &mut usize| -> Result<Vec<Part>, String> {
            let mut parts = vec![];
            loop {
                let k = format!("{at}.{}", parts.len());
                parts.push(if let Some(o) = dim(&format!("{k}.in_layers.2.weight"), 3) {
                    let r = Res::open(f, pool, &k, NAMES, *c, 1e-5, emb)?;
                    *c = o;
                    Part::Res(r)
                } else if f.has(&format!("{k}.norm.weight")) {
                    Part::Mix(Mixer::open(f, &k, *c, ctx)?)
                } else if f.has(&format!("{k}.op.weight")) {
                    Part::Down(Halve::open(f, &format!("{k}.op"), *c, 1)?)
                } else if f.has(&format!("{k}.conv.weight")) {
                    Part::Up(Conv::open(f, &format!("{k}.conv"), *c, *c, pool)?)
                } else if let Some(o) = dim(&format!("{k}.weight"), 3) {
                    let r = Conv::open(f, &k, *c, o, pool)?;
                    *c = o;
                    Part::Conv(r)
                } else {
                    return Ok(parts);
                });
            }
        };
        let (mut c, mut downs, mut kept) = (4, vec![], vec![]);
        loop {
            let p = floor(&format!("{U}.input_blocks.{}", downs.len()), &mut c)?;
            if p.is_empty() {
                break;
            }
            downs.push(p);
            kept.push(c);
        }
        let mid = floor(&format!("{U}.middle_block"), &mut c)?;
        let mut ups = vec![];
        while let Some(more) = kept.pop() {
            c += more;
            ups.push(floor(&format!("{U}.output_blocks.{}", ups.len()), &mut c)?);
        }
        if downs.is_empty() || ups.iter().any(|u| u.is_empty()) {
            return Err(miss());
        }
        Ok(Unet {
            time: [f.linear(&format!("{U}.time_embed.0"), first, emb)?, f.linear(&format!("{U}.time_embed.2"), emb, emb)?],
            first,
            downs,
            mid,
            ups,
            norm: Even::open(f, &format!("{U}.out.0"), c, 1e-5)?,
            last: Conv::open(f, &format!("{U}.out.2"), c, 4, pool)?,
        })
    }

    fn learn(&mut self, pool: &Pool, ctx: &[f32], n: usize) {
        for p in self.downs.iter_mut().chain([&mut self.mid]).chain(&mut self.ups).flatten() {
            if let Part::Mix(m) = p {
                m.learn(pool, ctx, n);
            }
        }
    }

    fn go(k: &Kit, parts: &[Part], mut x: Map, emb: &[f32]) -> Map {
        for p in parts {
            x = match p {
                Part::Res(r) => r.run(k, x, emb),
                Part::Mix(m) => m.run(k, x),
                Part::Conv(c) => {
                    let y = c.run(k.pool, &k.pile, &x);
                    k.free(x);
                    y
                }
                Part::Down(d) => {
                    let y = d.run(k.pool, &k.pile, &x);
                    k.free(x);
                    y
                }
                Part::Up(c) => {
                    let x = double(k, x);
                    let y = c.run(k.pool, &k.pile, &x);
                    k.free(x);
                    y
                }
            };
        }
        x
    }

    /// Le bruit que le modèle voit dans `x` à l'instant `t`. `tick` reçoit la part faite.
    fn run(&self, k: &Kit, x: Map, t: f32, tick: &mut dyn FnMut(f32) -> bool) -> Option<Map> {
        let half = self.first / 2;
        let arg = |i: usize| t * (-(10000f32.ln()) * (i % half) as f32 / half as f32).exp();
        let wave: Vec<f32> = (0..self.first).map(|i| if i < half { arg(i).cos() } else { arg(i).sin() }).collect();
        let silu = |x: &mut Vec<f32>| {
            let ones = vec![1.0; x.len()];
            math::silu_mul(x, &ones);
        };
        let mut e = k.wide(&self.time[0], &wave);
        silu(&mut e);
        let mut e = k.wide(&self.time[1], &e);
        silu(&mut e);
        let emb = e.repeat(x.n);
        let all = (self.downs.len() + self.ups.len() + 1) as f32;
        let (mut x, mut kept, mut done) = (x, vec![], 0.0);
        let mut count = || {
            done += 1.0;
            tick(done / all)
        };
        for d in &self.downs {
            x = Unet::go(k, d, x, &emb);
            kept.push(k.copy(&x));
            count().then_some(())?;
        }
        x = Unet::go(k, &self.mid, x, &emb);
        count().then_some(())?;
        for u in &self.ups {
            let old = kept.pop()?;
            let mut both = k.pile.map(x.n, x.h, x.w, x.c + old.c);
            let c = both.c;
            rows(k.pool, &mut both.d, c, |i, r| {
                r[..x.c].copy_from_slice(&x.d[i * x.c..][..x.c]);
                r[x.c..].copy_from_slice(&old.d[i * old.c..][..old.c]);
            });
            k.free(x);
            k.free(old);
            x = Unet::go(k, u, both, &emb);
            count().then_some(())?;
        }
        self.norm.run(k.pool, &mut x, true);
        let y = self.last.run(k.pool, &k.pile, &x);
        k.free(x);
        Some(y)
    }
}

// ---------------------------------------------------------------- l'image latente et l'image

const V: &str = "first_stage_model";
const RES: [&str; 6] = ["norm1", "norm2", "conv1", "conv2", "", "nin_shortcut"];

/// Le regard d'ensemble au milieu du décodeur : une seule tête.
struct Look {
    norm: Even,
    qkv: [Linear; 3],
    out: Linear,
}
impl Look {
    fn open(f: &Weights, at: &str, c: usize) -> Result<Look, String> {
        let l = |n: &str| point(f, &format!("{at}.{n}"), c, c);
        Ok(Look { norm: Even::open(f, &format!("{at}.norm"), c, 1e-6)?, qkv: [l("q")?, l("k")?, l("v")?], out: l("proj_out")? })
    }
    fn run(&self, k: &Kit, mut x: Map) -> Map {
        let c = x.c;
        let mut y = k.copy(&x);
        self.norm.run(k.pool, &mut y, false);
        let [q, ks, v] = [0, 1, 2].map(|i| k.wide(&self.qkv[i], &y.d));
        let (mut keys, mut a) = (Keys::default(), y.d);
        keys.set(k.pool, &ks, &v, c, 1, c);
        keys.look(k.pool, &q, c, &mut a, |s| math::soften(s, 1.0 / (c as f32).sqrt()));
        let o = k.wide(&self.out, &a);
        k.add(&mut x.d, &o);
        [q, ks, v, a, o].into_iter().for_each(|v| k.pile.give(v));
        x
    }
}

/// Une suite d'étapes qui changent la taille et les canaux de l'image.
enum Turn {
    Conv(Conv),
    Res(Res),
    Look(Look),
    Down(Halve),
    Up(Conv),
}
struct Coder {
    before: Option<Linear>,
    steps: Vec<Turn>,
    norm: Even,
    last: Conv,
    after: Option<Linear>,
}
impl Coder {
    fn middle(f: &Weights, pool: &Pool, at: &str, c: usize, out: &mut Vec<Turn>) -> Result<(), String> {
        out.push(Turn::Res(Res::open(f, pool, &format!("{at}.mid.block_1"), RES, c, 1e-6, 0)?));
        out.push(Turn::Look(Look::open(f, &format!("{at}.mid.attn_1"), c)?));
        out.push(Turn::Res(Res::open(f, pool, &format!("{at}.mid.block_2"), RES, c, 1e-6, 0)?));
        Ok(())
    }
    fn width(f: &Weights, k: &str) -> Result<usize, String> {
        f.g.tensors.get(k).and_then(|t| t.dims.get(3).copied()).ok_or_else(|| format!("{} : il manque {k}.", f.name))
    }
    fn decoder(f: &Weights, pool: &Pool) -> Result<Coder, String> {
        let at = format!("{V}.decoder");
        let mut c = Self::width(f, &format!("{at}.conv_in.weight"))?;
        let mut steps = vec![Turn::Conv(Conv::open(f, &format!("{at}.conv_in"), 4, c, pool)?)];
        Self::middle(f, pool, &at, c, &mut steps)?;
        for i in (0..4).rev() {
            let mut j = 0;
            while f.has(&format!("{at}.up.{i}.block.{j}.conv1.weight")) {
                let k = format!("{at}.up.{i}.block.{j}");
                steps.push(Turn::Res(Res::open(f, pool, &k, RES, c, 1e-6, 0)?));
                c = Self::width(f, &format!("{k}.conv1.weight"))?;
                j += 1;
            }
            if i > 0 {
                steps.push(Turn::Up(Conv::open(f, &format!("{at}.up.{i}.upsample.conv"), c, c, pool)?));
            }
        }
        let before = if f.has(&format!("{V}.post_quant_conv.weight")) { Some(point(f, &format!("{V}.post_quant_conv"), 4, 4)?) } else { None };
        Ok(Coder { before, steps, norm: Even::open(f, &format!("{at}.norm_out"), c, 1e-6)?, last: Conv::open(f, &format!("{at}.conv_out"), c, 3, pool)?, after: None })
    }
    fn encoder(f: &Weights, pool: &Pool) -> Result<Coder, String> {
        let at = format!("{V}.encoder");
        let mut c = Self::width(f, &format!("{at}.conv_in.weight"))?;
        let mut steps = vec![Turn::Conv(Conv::open(f, &format!("{at}.conv_in"), 3, c, pool)?)];
        for i in 0..4 {
            let mut j = 0;
            while f.has(&format!("{at}.down.{i}.block.{j}.conv1.weight")) {
                let k = format!("{at}.down.{i}.block.{j}");
                steps.push(Turn::Res(Res::open(f, pool, &k, RES, c, 1e-6, 0)?));
                c = Self::width(f, &format!("{k}.conv1.weight"))?;
                j += 1;
            }
            if i < 3 {
                steps.push(Turn::Down(Halve::open(f, &format!("{at}.down.{i}.downsample.conv"), c, 0)?));
            }
        }
        Self::middle(f, pool, &at, c, &mut steps)?;
        let after = if f.has(&format!("{V}.quant_conv.weight")) { Some(point(f, &format!("{V}.quant_conv"), 8, 8)?) } else { None };
        Ok(Coder { before: None, steps, norm: Even::open(f, &format!("{at}.norm_out"), c, 1e-6)?, last: Conv::open(f, &format!("{at}.conv_out"), c, 8, pool)?, after })
    }
    fn run(&self, k: &Kit, mut x: Map, tick: &mut dyn FnMut(f32) -> bool) -> Option<Map> {
        if let Some(l) = &self.before {
            x.d = k.wide(l, &x.d);
        }
        for (i, s) in self.steps.iter().enumerate() {
            x = match s {
                Turn::Res(r) => r.run(k, x, &[]),
                Turn::Look(l) => l.run(k, x),
                Turn::Conv(c) => c.run(k.pool, &k.pile, &x),
                Turn::Down(d) => {
                    let y = d.run(k.pool, &k.pile, &x);
                    k.free(x);
                    y
                }
                Turn::Up(c) => {
                    let x = double(k, x);
                    let y = c.run(k.pool, &k.pile, &x);
                    k.free(x);
                    y
                }
            };
            tick((i + 1) as f32 / (self.steps.len() + 1) as f32).then_some(())?;
        }
        self.norm.run(k.pool, &mut x, true);
        let mut y = self.last.run(k.pool, &k.pile, &x);
        if let Some(l) = &self.after {
            y.d = k.wide(l, &y.d);
        }
        Some(y)
    }
}

// ---------------------------------------------------------------- le dessin

/// La force du bruit aux mille instants de l'apprentissage.
fn forces() -> Vec<f32> {
    let (a, b) = (0.00085f64.sqrt(), 0.0120f64.sqrt());
    let mut keep = 1.0;
    (0..1000)
        .map(|i| {
            let beta = a + (b - a) * i as f64 / 999.0;
            keep *= 1.0 - beta * beta;
            ((1.0 - keep) / keep).sqrt() as f32
        })
        .collect()
}
/// Les instants visités.
fn times(way: Way, steps: usize) -> Vec<f32> {
    match way {
        Way::Lcm => (0..steps).map(|i| ((50 - i * 50 / steps) * 20 - 1) as f32).collect(),
        Way::Euler => (0..steps).map(|i| 999.0 - if steps > 1 { i as f32 * 999.0 / (steps - 1) as f32 } else { 0.0 }).collect(),
    }
}

/// L'image latente vue en couleurs, sans la décoder.
fn glance(x: &Map) -> Picture {
    const TINT: [[f32; 3]; 4] = [[0.3512, 0.2297, 0.3227], [0.3250, 0.4974, 0.2350], [-0.2829, 0.1762, 0.2721], [-0.2120, -0.2616, -0.7177]];
    let rgb = x.d.chunks_exact(4).flat_map(|p| [0, 1, 2].map(|c| ((p.iter().zip(&TINT).map(|(v, t)| v * t[c]).sum::<f32>() + 1.0) * 127.5) as u8)).collect();
    Picture { w: x.w, h: x.h, rgb }
}

/// Canaux d'abord, comme la référence, vers canaux à la suite.
fn spin(x: &[f32], c: usize) -> Vec<f32> {
    let n = x.len() / c;
    (0..x.len()).map(|i| x[i % c * n + i / c]).collect()
}

const SCALE: f32 = 0.18215;

/// Notre moteur sait-il dessiner avec ce fichier ? Il connaît la première génération, qui reste la plus légère.
pub fn knows(file: &Path) -> bool {
    Weights::open(file).is_ok_and(|f| {
        let dims = |k: &str| f.g.tensors.get(k).map(|t| t.dims.clone());
        dims("cond_stage_model.transformer.text_model.embeddings.token_embedding.weight").is_some_and(|d| d[0] == 768)
            && dims(&format!("{U}.input_blocks.0.0.weight")) == Some(vec![3, 3, 4, 320])
            && f.has(&format!("{U}.input_blocks.11.0.in_layers.2.weight"))
            && f.has(&format!("{V}.decoder.conv_in.weight"))
    })
}

/// Dessine une image avec le modèle `file`.
pub fn paint(file: &Path, ask: &Ask, threads: usize, watch: Watch) -> Result<Picture, String> {
    let (w, h) = ask.size;
    if w % 64 != 0 || h % 64 != 0 || w == 0 || h == 0 || w > 2048 || h > 2048 {
        return Err("La taille de l'image doit être un multiple de 64.".into());
    }
    let go = |b: bool| if b { Ok(()) } else { Err(halt()) };
    go(watch(Event::Load))?;
    let f = Weights::open(file)?;
    let k = Kit { pool: &Pool::new(threads), pile: Pile::default() };

    // La description, et ce qu'il faut éviter s'il y a lieu.
    let words = Words::new();
    let mut texts = vec![pages(&words, ask.prompt)];
    if ask.guide != 1.0 {
        texts.push(pages(&words, ask.avoid));
    }
    let n = texts.len();
    let long = texts.iter().map(Vec::len).max().unwrap_or(1);
    for t in &mut texts {
        while t.len() < long {
            t.extend(pages(&words, ""));
        }
    }
    let ids: Vec<u32> = texts.iter().flatten().flat_map(|p| p.0.clone()).collect();
    let clip = Clip::open(&f, "cond_stage_model.transformer.text_model", &ids)?;
    let (ctx, one) = (clip.c, long * PAGE);
    let mut seen = vec![];
    for (i, t) in texts.iter().enumerate() {
        let ks: Vec<f32> = t.iter().flat_map(|p| p.1.clone()).collect();
        seen.extend(clip.read(k.pool, i * one, &ks));
    }
    drop(clip);

    let (lh, lw) = (h / 8, w / 8);
    let sigma = forces();
    let mut at: Vec<f32> = times(ask.way, ask.steps.max(1));
    let mut noise = Noise::new(ask.seed);
    let mut start = vec![0.0; lh * lw * 4];
    if let Some((p, part)) = ask.from {
        if (p.w, p.h) != (w, h) || p.rgb.len() != w * h * 3 {
            return Err("L'image de départ n'a pas la bonne taille.".into());
        }
        let x = Map { n: 1, h, w, c: 3, d: p.rgb.iter().map(|v| *v as f32 / 127.5 - 1.0).collect() };
        let y = Coder::encoder(&f, k.pool)?.run(&k, x, &mut |_| watch(Event::Load)).ok_or_else(halt)?;
        start.chunks_exact_mut(4).zip(y.d.chunks_exact(8)).for_each(|(s, y)| s.iter_mut().zip(y).for_each(|(s, y)| *s = y * SCALE));
        let keep = ((ask.steps as f32 * part.clamp(0.0, 1.0)) as usize).clamp(1, at.len());
        at.drain(..at.len() - keep);
    }
    let mut net = Unet::open(&f, k.pool, ctx)?;
    go(watch(Event::Load))?;
    net.learn(k.pool, &seen, n);

    let force = |t: f32| {
        let (i, r) = (t as usize, t.fract());
        if r == 0.0 { sigma[i] } else { (sigma[i].ln() * (1.0 - r) + sigma[(i + 1).min(999)].ln() * r).exp() }
    };
    let mut x: Vec<f32> = spin(&noise.draw(start.len()), 4).iter().zip(&start).map(|(e, s)| s + e * force(at[0])).collect();
    let steps = at.len();
    for (i, &t) in at.iter().enumerate() {
        let now = force(t);
        let next = at.get(i + 1).map_or(0.0, |t| force(*t));
        let part = 1.0 / (now * now + 1.0).sqrt();
        // Les modèles LCM n'ont besoin d'être guidés que pour la composition : les détails viennent aussi bien sans, en deux
        // fois moins de temps.
        let n = if ask.way == Way::Lcm && i >= steps.div_ceil(2) { 1 } else { n };
        let mut both = k.pile.map(n, lh, lw, 4);
        both.d.chunks_exact_mut(x.len()).for_each(|o| o.iter_mut().zip(&x).for_each(|(o, x)| *o = x * part));
        let e = net.run(&k, both, t, &mut |p| watch(Event::Draw((i as f32 + p) / steps as f32))).ok_or_else(halt)?;
        let (yes, no) = e.d.split_at(x.len());
        // L'image nette que le modèle devine derrière le bruit.
        let clean: Vec<f32> = (0..x.len()).map(|i| x[i] - now * if n > 1 { no[i] + ask.guide * (yes[i] - no[i]) } else { yes[i] }).collect();
        k.free(e);
        let (keep, fresh) = match ask.way {
            Way::Lcm => (0.0, next),
            Way::Euler => {
                let up = (next * next * (now * now - next * next).max(0.0) / (now * now)).sqrt().min(next);
                ((next * next - up * up).sqrt() / now, up)
            }
        };
        // Ce qui reste du bruit d'avant, puis du bruit neuf.
        x.iter_mut().zip(&clean).for_each(|(x, c)| *x = c + (*x - c) * keep);
        if fresh > 0.0 {
            x.iter_mut().zip(spin(&noise.draw(clean.len()), 4)).for_each(|(x, e)| *x += e * fresh);
        }
        go(watch(Event::View(&glance(&Map { n: 1, h: lh, w: lw, c: 4, d: clean }))))?;
    }
    drop(net);

    x.iter_mut().for_each(|v| *v /= SCALE);
    let y = Coder::decoder(&f, k.pool)?.run(&k, Map { n: 1, h: lh, w: lw, c: 4, d: x }, &mut |p| watch(Event::Finish(p))).ok_or_else(halt)?;
    Ok(Picture { w, h, rgb: y.d.iter().map(|v| ((v + 1.0) * 127.5).round().clamp(0.0, 255.0) as u8).collect() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_are_cut_like_the_reference() {
        let w = Words::new();
        assert_eq!(w.ids.len(), 49406);
        // Numéros publiés avec CLIP.
        assert_eq!(w.cut("a photo of a cat"), [320, 1125, 539, 320, 2368]);
        assert_eq!(w.cut("  A  Photo of a CAT "), [320, 1125, 539, 320, 2368]);
        assert_eq!(w.cut("sunrise, mist").len(), 3);
        let p = pages(&w, &"cat ".repeat(80));
        assert!(p.len() == 2 && p[0].0[0] == START && p[0].0[76] == END && p[1].0[6] == END);
        assert_eq!(pages(&w, "").len(), 1);
    }

    #[test]
    fn stress_follows_the_brackets() {
        let s = |t: &str| stress(t).into_iter().map(|(t, k)| (t.trim().to_owned(), (k * 100.0).round() as i32)).collect::<Vec<_>>();
        assert_eq!(s("a (red:1.3) cat"), [("a".into(), 100), ("red".into(), 130), ("cat".into(), 100)]);
        assert_eq!(s("((big)) [small]"), [("big".into(), 121), ("small".into(), 91)]);
        assert_eq!(s(r"a \(b\) c)"), [("a (b) c)".into(), 100)]);
        assert_eq!(s("(open"), [("open".into(), 100)]);
    }

    #[test]
    fn the_path_goes_from_noise_to_picture() {
        let s = forces();
        assert!((s[999] - 14.6146).abs() < 1e-3 && (s[0] - 0.0292).abs() < 1e-3);
        assert_eq!(times(Way::Lcm, 6), [999.0, 839.0, 679.0, 499.0, 339.0, 179.0]);
        assert_eq!(times(Way::Euler, 1), [999.0]);
    }
}
