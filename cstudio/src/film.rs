//! Vidéos : Wan 2.2 5B, calculé sur le processeur. UMT5 lit la demande, un transformeur de trente couches devine
//! l'image nette derrière le bruit, et un petit décodeur change le résultat en images.
//!
//! La demande est complétée jusqu'à 512 mots par des mots vides, tous identiques : un seul est calculé, et son poids
//! dans l'attention compte pour tous les autres. Le résultat est le même. Les poids viennent du disque couche par
//! couche, et restent en mémoire d'une étape à l'autre s'il y a la place.

use crate::conv::{Conv, Halve, Map, Pile, point};
use crate::gguf::Val;
use crate::layers::{Keys, Linear, Noise, Weights, even_out, rows};
use crate::math;
use crate::pool::{Out, Pool};
use crate::quant::dot_f32;
use std::collections::HashMap;
use std::path::Path;

/// Mots que le modèle attend, et largeur de chacun.
pub const PAGE: usize = 512;
pub const WORD: usize = 4096;
/// Canaux d'une image latente ; elle est seize fois plus petite que l'image, et couvre quatre images de vidéo.
pub const DEEP: usize = 48;

type Tick<'a> = &'a mut dyn FnMut(f32) -> bool;
fn halt() -> String {
    "Arrêté.".into()
}

/// `n` valeurs de bruit, toujours les mêmes pour une même graine.
pub fn noise(seed: u64, n: usize) -> Vec<f32> {
    Noise::new(seed).draw(n)
}

// ---------------------------------------------------------------- les mots

/// Le découpage d'UMT5 : la suite de morceaux la plus probable.
struct Pieces<'a> {
    ids: HashMap<&'a str, (u32, f32)>,
    long: usize,
    worst: f32,
}
impl<'a> Pieces<'a> {
    fn new(f: &'a Weights) -> Result<Pieces<'a>, String> {
        let words = f.g.strs("tokenizer.ggml.tokens");
        let Some(Val::Floats(scores)) = f.g.meta.get("tokenizer.ggml.scores") else { return Err(format!("{} : il manque le vocabulaire.", f.name)) };
        // Les premiers numéros sont des repères, pas des mots.
        let ids: HashMap<&str, (u32, f32)> = words.iter().zip(scores).enumerate().skip(4).map(|(i, (w, s))| (w.as_str(), (i as u32, *s))).collect();
        if ids.len() < 1000 {
            return Err(format!("{} : il manque le vocabulaire.", f.name));
        }
        Ok(Pieces { long: ids.keys().map(|k| k.len()).max().unwrap_or(1).min(64), worst: scores.iter().copied().fold(0.0, f32::min) - 10.0, ids })
    }
    fn cut(&self, text: &str) -> Vec<u32> {
        let text: String = text.split_whitespace().flat_map(|w| ["\u{2581}", w]).collect();
        let n = text.len();
        // Pour chaque position : le meilleur total, d'où l'on vient, et le morceau.
        let mut best = vec![(f32::NEG_INFINITY, 0, 0u32); n + 1];
        best[0].0 = 0.0;
        for (i, c) in text.char_indices() {
            let now = best[i].0;
            let end = i + c.len_utf8();
            if now + self.worst > best[end].0 {
                best[end] = (now + self.worst, i, 3);
            }
            for j in i + 1..=(i + self.long).min(n) {
                if let Some((id, s)) = text.get(i..j).and_then(|p| self.ids.get(p))
                    && now + s > best[j].0
                {
                    best[j] = (now + s, i, *id);
                }
            }
        }
        let (mut out, mut at) = (vec![], n);
        while at > 0 {
            out.push(best[at].2);
            at = best[at].1;
        }
        out.reverse();
        out
    }
}

/// La demande vue par UMT5 : une ligne de [`WORD`] valeurs par mot, sans les mots vides.
pub fn read(file: &Path, text: &str, threads: usize, tick: Tick) -> Result<Vec<f32>, String> {
    let f = Weights::open(file)?;
    let pool = Pool::new(threads);
    let int = |k: &str| f.int(&format!("t5encoder.{k}"));
    let (c, heads, wide, layers) = (int("embedding_length")?, int("attention.head_count")?, int("feed_forward_length")?, int("block_count")?);
    if c != WORD || heads == 0 {
        return Err(format!("{} n'est pas le lecteur de texte attendu.", f.name));
    }
    let d = c / heads;
    let mut ids = Pieces::new(&f)?.cut(text);
    ids.truncate(PAGE - 1);
    ids.push(1);
    let t = ids.len();
    let name = "token_embd.weight";
    let dims = f.g.tensors.get(name).map(|t| t.dims.clone()).unwrap_or_default();
    let mut x = vec![0.0; t * c];
    for (id, o) in ids.iter().zip(x.chunks_exact_mut(c)) {
        let (ty, b) = f.raw(name, &dims, *id as usize..*id as usize + 1)?;
        crate::quant::decode_fast(ty, &b, o);
    }
    // La distance entre deux mots, en 32 classes, avec un penchant par tête.
    let class = |from: usize, to: usize| {
        let n = from.abs_diff(to);
        let k = if n < 8 { n } else { (8 + ((n as f32 / 8.0).ln() / 16f32.ln() * 8.0) as usize).min(15) };
        k + if to > from { 16 } else { 0 }
    };
    let mut lean = vec![];
    let [mut q, mut k, mut v, mut o, mut g] = [const { Vec::new() }; 5];
    for l in 0..layers {
        if !tick(l as f32 / layers as f32) {
            return Err(halt());
        }
        let at = format!("enc.blk.{l}");
        let norm = |k: &str, x: &[f32]| -> Result<Vec<f32>, String> {
            let g = f.plain(&format!("{at}.{k}.weight"), &[c])?;
            let mut y = x.to_vec();
            rows(&pool, &mut y, c, |_, r| math::rms_scale(r, &g, 1e-6));
            Ok(y)
        };
        let y = norm("attn_norm", &x)?;
        for (n, o) in [("attn_q", &mut q), ("attn_k", &mut k), ("attn_v", &mut v)] {
            f.linear(&format!("{at}.{n}"), c, c)?.sharp(&pool, &y, o);
        }
        let bias = format!("{at}.attn_rel_b.weight");
        if f.has(&bias) {
            lean = f.plain(&bias, &[heads, 32])?;
        }
        if lean.is_empty() {
            return Err(format!("{} : il manque {bias}.", f.name));
        }
        let mut a = vec![0f32; t * c];
        let ap = Out(a.as_mut_ptr());
        pool.run(heads * t, |i| {
            let (h, r) = (i / t, i % t);
            // SAFETY: AVX2 vérifié à l'ouverture ; les tranches ont `d` valeurs.
            let mut s: Vec<f32> = (0..t).map(|j| unsafe { dot_f32(q[r * c + h * d..][..d].as_ptr(), k[j * c + h * d..][..d].as_ptr(), d) } + lean[class(r, j) * heads + h]).collect();
            math::softmax(&mut s);
            // SAFETY: une ligne et une tête par tâche.
            let o = unsafe { ap.slice(r * c + h * d, d) };
            s.iter().enumerate().for_each(|(j, s)| math::add_scaled(o, *s, &v[j * c + h * d..][..d]));
        });
        f.linear(&format!("{at}.attn_o"), c, c)?.sharp(&pool, &a, &mut o);
        math::add(&mut x, &o);
        let y = norm("ffn_norm", &x)?;
        f.linear(&format!("{at}.ffn_gate"), c, wide)?.sharp(&pool, &y, &mut g);
        f.linear(&format!("{at}.ffn_up"), c, wide)?.sharp(&pool, &y, &mut o);
        rows(&pool, &mut g, wide, |i, r| {
            math::gelu_tanh(r);
            r.iter_mut().zip(&o[i * wide..]).for_each(|(a, b)| *a *= b);
        });
        f.linear(&format!("{at}.ffn_down"), wide, c)?.sharp(&pool, &g, &mut o);
        math::add(&mut x, &o);
    }
    let g = f.plain("enc.output_norm.weight", &[c])?;
    x.chunks_exact_mut(c).for_each(|r| math::rms_scale(r, &g, 1e-6));
    Ok(x)
}

// ---------------------------------------------------------------- le transformeur

/// Attention d'une couche : questions, clés, valeurs, sortie, et la force de chaque question et clé.
struct Look {
    l: [Linear; 4],
    q: Vec<f32>,
    k: Vec<f32>,
}
struct Layer {
    own: Look,
    text: Look,
    norm: [Vec<f32>; 2],
    up: Linear,
    down: Linear,
    /// Six réglages par canal, auxquels s'ajoute l'instant.
    tune: Vec<f32>,
}
impl Layer {
    fn open(f: &Weights, i: usize, c: usize, wide: usize) -> Result<Layer, String> {
        let at = format!("blocks.{i}");
        let look = |k: &str| -> Result<Look, String> {
            let l = |n: &str| f.linear(&format!("{at}.{k}.{n}"), c, c);
            let g = |n: &str| f.plain(&format!("{at}.{k}.{n}.weight"), &[c]);
            Ok(Look { l: [l("q")?, l("k")?, l("v")?, l("o")?], q: g("norm_q")?, k: g("norm_k")? })
        };
        Ok(Layer {
            own: look("self_attn")?,
            text: look("cross_attn")?,
            norm: [f.plain(&format!("{at}.norm3.weight"), &[c])?, f.plain(&format!("{at}.norm3.bias"), &[c])?],
            up: f.linear(&format!("{at}.ffn.0"), c, wide)?,
            down: f.linear(&format!("{at}.ffn.2"), wide, c)?,
            tune: f.plain(&format!("{at}.modulation"), &[c, 6, 1])?,
        })
    }
}

/// Têtes d'attention : 128 valeurs chacune.
const HEAD: usize = 128;
const EPS: f32 = 1e-6;

/// Images latentes, hauteur et largeur.
pub type Size = (usize, usize, usize);

pub struct Film {
    f: Weights,
    pool: Pool,
    c: usize,
    wide: usize,
    layers: Vec<Option<Layer>>,
    /// Garder les couches d'une étape à l'autre.
    keep: bool,
    enter: Linear,
    time: [Linear; 3],
    head: Linear,
    head_tune: Vec<f32>,
    /// La demande, prête pour l'attention, et le nombre de mots vides que représente sa dernière ligne.
    text: Vec<f32>,
    blanks: usize,
}

/// Notre moteur connaît-il ce modèle ?
pub fn knows(file: &Path) -> bool {
    Weights::open(file).is_ok_and(|f| f.g.tensors.get("patch_embedding.weight").is_some_and(|t| t.dims == [2, 2, 1, DEEP, 3072]) && f.has("blocks.29.ffn.2.weight"))
}

impl Film {
    /// `text` : le résultat de [`read`], éventuellement suivi de lignes vides. `keep` : octets de poids que l'on peut garder.
    pub fn open(file: &Path, text: &[f32], keep: u64, threads: usize) -> Result<Film, String> {
        let f = Weights::open(file)?;
        let pool = Pool::new(threads);
        let c = f.g.tensors.get("patch_embedding.weight").and_then(|t| t.dims.last().copied()).unwrap_or(0);
        let wide = f.g.tensors.get("blocks.0.ffn.0.weight").and_then(|t| t.dims.last().copied()).unwrap_or(0);
        if c == 0 || !c.is_multiple_of(HEAD) || wide == 0 {
            return Err(format!("{} n'est pas un modèle de vidéo connu.", f.name));
        }
        let (ty, b) = f.raw("patch_embedding.weight", &[2, 2, 1, DEEP, c], 0..2 * DEEP * c)?;
        let enter = Linear { ty, all: b.into(), at: 0, bias: f.plain("patch_embedding.bias", &[c])?, ins: 4 * DEEP, outs: c };
        let mut n = text.len() / WORD;
        while n > 0 && text[(n - 1) * WORD..n * WORD].iter().all(|v| *v == 0.0) {
            n -= 1;
        }
        let n = n.min(PAGE);
        let mut words = text[..n * WORD].to_vec();
        if n < PAGE {
            words.resize((n + 1) * WORD, 0.0);
        }
        let (mut a, mut b) = (vec![], vec![]);
        f.linear("text_embedding.0", WORD, c)?.wide(&pool, &words, &mut a);
        math::gelu_tanh(&mut a);
        f.linear("text_embedding.2", c, c)?.wide(&pool, &a, &mut b);
        let size = f.f.metadata().map_or(u64::MAX, |m| m.len());
        let mut layers = vec![];
        while f.has(&format!("blocks.{}.modulation", layers.len())) {
            layers.push(None);
        }
        Ok(Film {
            enter,
            time: [f.linear("time_embedding.0", 256, c)?, f.linear("time_embedding.2", c, c)?, f.linear("time_projection.1", c, 6 * c)?],
            head: f.linear("head.head", c, 4 * DEEP)?,
            head_tune: f.plain("head.modulation", &[c, 2, 1])?,
            text: b,
            blanks: PAGE - n,
            keep: size <= keep,
            layers,
            wide,
            c,
            pool,
            f,
        })
    }

    /// Ce que l'instant `t` (de 0 à 1000) change dans chaque couche, puis dans la sortie.
    fn moment(&self, t: f32) -> (Vec<f32>, Vec<f32>) {
        let wave: Vec<f32> = (0..256).map(|i| t as f64 * 10000f64.powf(-((i % 128) as f64) / 128.0)).enumerate().map(|(i, a)| if i < 128 { a.cos() } else { a.sin() } as f32).collect();
        let silu = |x: &mut [f32]| {
            let ones = vec![1.0; x.len()];
            math::silu_mul(x, &ones);
        };
        let (mut a, mut e, mut six) = (vec![], vec![], vec![]);
        self.time[0].wide(&self.pool, &wave, &mut a);
        silu(&mut a);
        self.time[1].wide(&self.pool, &a, &mut e);
        a.clone_from(&e);
        silu(&mut a);
        self.time[2].wide(&self.pool, &a, &mut six);
        (six, e)
    }

    /// L'image nette que le modèle devine dans `x`, dont `level` est la part de bruit. `x` : canal, image, ligne,
    /// colonne. Avec `still`, la première image est déjà nette et ne change pas.
    pub fn step(&mut self, x: &[f32], (f, h, w): Size, level: f32, still: bool, tick: Tick) -> Result<Vec<f32>, String> {
        let (c, pool) = (self.c, &self.pool);
        if !h.is_multiple_of(2) || !w.is_multiple_of(2) || x.len() != DEEP * f * h * w || x.is_empty() {
            return Err("La taille de la vidéo doit être un multiple de 32.".into());
        }
        let (gh, gw) = (h / 2, w / 2);
        let (one, t) = (gh * gw, f * gh * gw);
        let place = |ch: usize, p: usize, k: usize| ((ch * f + p / one) * h + p / gw % gh * 2 + k / 2) * w + p % gw * 2 + k % 2;
        let mut near = vec![0.0; t * 4 * DEEP];
        rows(pool, &mut near, 4 * DEEP, |p, r| r.iter_mut().enumerate().for_each(|(i, r)| *r = x[place(i / 4, p, i % 4)]));
        let mut z = vec![];
        self.enter.wide(pool, &near, &mut z);

        // La première image, quand elle est donnée, est à l'instant zéro.
        let times: Vec<(Vec<f32>, Vec<f32>)> = [level * 1000.0, 0.0][..1 + still as usize].iter().map(|t| self.moment(*t)).collect();
        let when = |p: usize| (still && p < one) as usize;

        // Rotation de chaque paire selon l'image, la ligne et la colonne : 22, 21 et 21 paires.
        let mut spin = vec![(0f32, 0f32); t * HEAD / 2];
        spin.chunks_exact_mut(HEAD / 2).enumerate().for_each(|(p, r)| {
            for (i, r) in r.iter_mut().enumerate() {
                let (at, i, n) = match i {
                    0..22 => (p / one, i, 22),
                    22..43 => (p / gw % gh, i - 22, 21),
                    _ => (p % gw, i - 43, 21),
                };
                let a = at as f64 * 10000f64.powf(-(i as f64) / n as f64);
                *r = (a.cos() as f32, a.sin() as f32);
            }
        });
        let turn = |p: usize, r: &mut [f32], g: &[f32]| {
            math::rms_scale(r, g, EPS);
            let s = &spin[p * HEAD / 2..][..HEAD / 2];
            r.chunks_exact_mut(HEAD).for_each(|r| {
                r.chunks_exact_mut(2).zip(s).for_each(|(v, (c, s))| (v[0], v[1]) = (v[0] * c - v[1] * s, v[0] * s + v[1] * c));
            });
        };

        let soft = 1.0 / (HEAD as f32).sqrt();
        // Le mot vide compte pour tous ceux qu'il remplace.
        let many = if self.blanks > 1 { (self.blanks as f32).ln() / soft } else { 0.0 };
        let [mut y, mut q, mut k, mut v, mut a, mut o] = [const { Vec::new() }; 6];
        y.resize(t * c, 0.0);
        let mut keys = Keys::default();
        let n = self.layers.len();
        for i in 0..n {
            let l = match self.layers[i].take() {
                Some(l) => l,
                None => Layer::open(&self.f, i, c, self.wide)?,
            };
            let six: Vec<[Vec<f32>; 6]> = times.iter().map(|(e, _)| std::array::from_fn(|j| (0..c).map(|i| l.tune[j * c + i] + e[j * c + i] + if j % 3 == 1 { 1.0 } else { 0.0 }).collect())).collect();
            // `gain` et `shift` règlent la normalisation, `force` la part de ce qui s'ajoute.
            let six: Vec<[([Vec<f32>; 2], Vec<f32>); 2]> = six.into_iter().map(|[a, b, c, d, e, f]| [([b, a], c), ([e, d], f)]).collect();
            let even = |z: &[f32], y: &mut [f32], part: usize| {
                rows(pool, y, c, |p, r| {
                    r.copy_from_slice(&z[p * c..][..c]);
                    even_out(r, &six[when(p)][part].0, EPS);
                })
            };
            let join = |z: &mut [f32], o: &[f32], from: usize, part: usize| rows(pool, z, c, |p, r| math::add_mul(r, &o[p * c..][..c], &six[when(from + p)][part].1));

            even(&z, &mut y, 0);
            l.own.l[0].wide(pool, &y, &mut q);
            l.own.l[1].wide(pool, &y, &mut k);
            l.own.l[2].wide(pool, &y, &mut v);
            rows(pool, &mut q, c, |p, r| turn(p, r, &l.own.q));
            rows(pool, &mut k, c, |p, r| turn(p, r, &l.own.k));
            keys.set(pool, &k, &v, c, c / HEAD, HEAD);
            keys.look(pool, &q, c, &mut a, |s| math::soften(s, soft));
            l.own.l[3].wide(pool, &a, &mut o);
            join(&mut z, &o, 0, 0);
            if !tick((i as f32 + 0.5) / n as f32) {
                return Err(halt());
            }

            rows(pool, &mut y, c, |p, r| {
                r.copy_from_slice(&z[p * c..][..c]);
                even_out(r, &l.norm, EPS);
            });
            l.text.l[0].wide(pool, &y, &mut q);
            l.text.l[1].wide(pool, &self.text, &mut k);
            l.text.l[2].wide(pool, &self.text, &mut v);
            rows(pool, &mut q, c, |_, r| math::rms_scale(r, &l.text.q, EPS));
            rows(pool, &mut k, c, |_, r| math::rms_scale(r, &l.text.k, EPS));
            keys.set(pool, &k, &v, c, c / HEAD, HEAD);
            keys.look(pool, &q, c, &mut a, |s| {
                if let Some(s) = s.last_mut() {
                    *s += many;
                }
                math::soften(s, soft)
            });
            l.text.l[3].wide(pool, &a, &mut o);
            rows(pool, &mut z, c, |p, r| math::add(r, &o[p * c..][..c]));

            even(&z, &mut y, 1);
            // Par morceaux : cette couche est près de cinq fois plus large.
            const PART: usize = 960;
            for (j, z) in z.chunks_mut(PART * c).enumerate() {
                l.up.wide(pool, &y[j * PART * c..][..z.len()], &mut a);
                rows(pool, &mut a, self.wide, |_, r| math::gelu_tanh(r));
                l.down.wide(pool, &a, &mut o);
                join(z, &o, j * PART, 1);
            }
            if self.keep {
                self.layers[i] = Some(l);
            }
            if !tick((i + 1) as f32 / n as f32) {
                return Err(halt());
            }
        }

        let last: Vec<[Vec<f32>; 2]> = times.iter().map(|(_, e)| [1, 0].map(|j| (0..c).map(|i| self.head_tune[j * c + i] + e[i] + j as f32).collect())).collect();
        rows(pool, &mut z, c, |p, r| even_out(r, &last[when(p)], EPS));
        self.head.wide(pool, &z, &mut o);
        let mut out = x.to_vec();
        for (p, r) in o.chunks_exact(4 * DEEP).enumerate() {
            if when(p) == 0 {
                r.iter().enumerate().for_each(|(i, v)| out[place(i % DEEP, p, i / DEEP)] -= level * v);
            }
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------- les images

/// Trois convolutions qui voient aussi l'image d'avant.
struct Past {
    convs: [Conv; 3],
    /// L'entrée de la dernière image du morceau précédent.
    last: Vec<f32>,
}
impl Past {
    fn open(f: &Weights, pool: &Pool, k: &str, c: usize) -> Result<Past, String> {
        let l = |i: usize, ins: usize| Conv::open(f, &format!("{k}.conv.{i}"), ins, c, pool);
        Ok(Past { convs: [l(0, 2 * c)?, l(2, c)?, l(4, c)?], last: vec![] })
    }
    fn run(&mut self, pool: &Pool, pile: &Pile, x: Map) -> Map {
        let (c, one) = (x.c, x.h * x.w * x.c);
        self.last.resize(one, 0.0);
        let mut both = pile.map(x.n, x.h, x.w, 2 * c);
        rows(pool, &mut both.d, 2 * c, |i, r| {
            r[..c].copy_from_slice(&x.d[i * c..][..c]);
            r[c..].copy_from_slice(if i * c < one { &self.last[i * c..][..c] } else { &x.d[i * c - one..][..c] });
        });
        self.last.copy_from_slice(&x.d[x.d.len() - one..]);
        let mut y = self.convs[0].run(pool, pile, &both);
        pile.give(both.d);
        for l in &self.convs[1..] {
            relu(pool, &mut y);
            let z = l.run(pool, pile, &y);
            pile.give(std::mem::replace(&mut y, z).d);
        }
        rows(pool, &mut y.d, c, |i, r| r.iter_mut().zip(&x.d[i * c..]).for_each(|(a, b)| *a = (*a + b).max(0.0)));
        pile.give(x.d);
        y
    }
}
fn relu(pool: &Pool, x: &mut Map) {
    rows(pool, &mut x.d, x.c, |_, r| r.iter_mut().for_each(|v| *v = v.max(0.0)));
}

/// Un étage : trois couches à mémoire, l'image agrandie, puis `more` images pour une.
struct Floor {
    past: Vec<Past>,
    grow: Linear,
    more: usize,
    conv: Conv,
}

/// Change une suite d'images latentes en images. `out` les reçoit dans l'ordre, trois octets par point.
pub fn show(file: &Path, x: &[f32], (f, h, w): Size, threads: usize, out: &mut dyn FnMut(&[u8]) -> bool) -> Result<(), String> {
    if x.len() != DEEP * f * h * w || x.is_empty() {
        return Err("Ébauche incomplète.".into());
    }
    let r = Weights::open(file)?;
    let (pool, pile) = (Pool::new(threads), Pile::default());
    let first = Conv::open(&r, "decoder.1", DEEP, 256, &pool)?;
    let mut floors = vec![];
    for (at, c, more, next) in [(3, 256, 1, 128), (9, 128, 2, 64), (15, 64, 2, 64)] {
        floors.push(Floor {
            past: (0..3).map(|i| Past::open(&r, &pool, &format!("decoder.{}", at + i), c)).collect::<Result<_, _>>()?,
            grow: point(&r, &format!("decoder.{}.conv", at + 4), c, c * more)?,
            more,
            conv: Conv::open(&r, &format!("decoder.{}", at + 5), c, next, &pool)?,
        });
    }
    let last = Conv::open(&r, "decoder.22", 64, 12, &pool)?;
    // Deux images latentes à la fois : la mémoire ne dépend pas de la durée.
    const PART: usize = 2;
    let mut skip = 3;
    let mut rgb = vec![0u8; h * w * 256 * 3];
    for from in (0..f).step_by(PART) {
        let n = PART.min(f - from);
        let mut a = pile.map(n, h, w, DEEP);
        rows(&pool, &mut a.d, DEEP, |p, r| r.iter_mut().enumerate().for_each(|(c, r)| *r = (x[(c * f + from) * h * w + p] / 3.0).tanh() * 3.0));
        let mut x = first.run(&pool, &pile, &a);
        pile.give(a.d);
        relu(&pool, &mut x);
        for l in &mut floors {
            for p in &mut l.past {
                x = p.run(&pool, &pile, x);
            }
            // D'abord les images en plus, puis l'agrandissement : même résultat, quatre fois moins de points à calculer.
            let mut g = pile.take(x.d.len() * l.more);
            l.grow.wide(&pool, &x.d, &mut g);
            let (h, w, c, one) = (x.h, x.w, x.c, x.h * x.w);
            let mut y = pile.map(x.n * l.more, 2 * h, 2 * w, c);
            rows(&pool, &mut y.d, 2 * w * c, |i, r| {
                let (n, line) = (i / (2 * h), i % (2 * h) / 2);
                for (p, r) in r.chunks_exact_mut(c).enumerate() {
                    r.copy_from_slice(&g[((n / l.more * one + line * w + p / 2) * l.more + n % l.more) * c..][..c]);
                }
            });
            pile.give(g);
            pile.give(x.d);
            x = l.conv.run(&pool, &pile, &y);
            pile.give(y.d);
        }
        relu(&pool, &mut x);
        let y = last.run(&pool, &pile, &x);
        pile.give(x.d);
        for img in y.d.chunks_exact(y.h * y.w * 12) {
            if skip > 0 {
                skip -= 1; // la première image latente n'en couvre qu'une
                continue;
            }
            let wide = y.w * 2;
            for (i, o) in rgb.chunks_exact_mut(3).enumerate() {
                let (l, c) = (i / wide, i % wide);
                let p = &img[(l / 2 * y.w + c / 2) * 12..][..12];
                (0..3).for_each(|k| o[k] = (p[k * 4 + l % 2 * 2 + c % 2].clamp(0.0, 1.0) * 255.0).round() as u8);
            }
            if !out(&rgb) {
                return Err(halt());
            }
        }
        pile.give(y.d);
    }
    Ok(())
}

/// L'image de départ, changée en image latente : `rgb` a `h` × `w` points, multiples de 32.
pub fn start(file: &Path, rgb: &[u8], (w, h): (usize, usize), threads: usize) -> Result<Vec<f32>, String> {
    if rgb.len() != w * h * 3 || !w.is_multiple_of(32) || !h.is_multiple_of(32) || rgb.is_empty() {
        return Err("L'image de départ n'a pas la bonne taille.".into());
    }
    let r = Weights::open(file)?;
    let (pool, pile) = (Pool::new(threads), Pile::default());
    // Quatre fois la même image : c'est ce que couvre une image latente.
    let mut x = pile.map(4, h / 2, w / 2, 12);
    let one = h / 2 * (w / 2);
    rows(&pool, &mut x.d, 12, |i, o| {
        let (l, c) = (i % one / (w / 2), i % (w / 2));
        o.iter_mut().enumerate().for_each(|(k, o)| *o = rgb[((l * 2 + k % 4 / 2) * w + c * 2 + k % 2) * 3 + k / 4] as f32 / 255.0);
    });
    let mut x = Conv::open(&r, "encoder.0", 12, 64, &pool)?.run(&pool, &pile, &x);
    relu(&pool, &mut x);
    for (at, less) in [(2, 2), (7, 2), (12, 1)] {
        let (n, one) = (x.n / less, x.h * x.w);
        let l = point(&r, &format!("encoder.{at}.conv"), 64 * less, 64)?;
        let mut near = pile.take(n * one * 64 * less);
        rows(&pool, &mut near, 64 * less, |i, o| o.chunks_exact_mut(64).enumerate().for_each(|(k, o)| o.copy_from_slice(&x.d[((i / one * less + k) * one + i % one) * 64..][..64])));
        let mut y = pile.map(n, x.h, x.w, 64);
        l.wide(&pool, &near, &mut y.d);
        x = Halve::open(&r, &format!("encoder.{}", at + 1), 64, 1)?.run(&pool, &pile, &y);
        for i in 2..5 {
            x = Past::open(&r, &pool, &format!("encoder.{}", at + i), 64)?.run(&pool, &pile, x);
        }
    }
    let y = Conv::open(&r, "encoder.17", 64, DEEP, &pool)?.run(&pool, &pile, &x);
    let n = y.h * y.w;
    Ok((0..DEEP * n).map(|i| y.d[i % n * DEEP + i / n]).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_cut_into_its_likeliest_pieces() {
        let ids = [("\u{2581}", (4, -3.0)), ("\u{2581}le", (5, -2.0)), ("\u{2581}l", (6, -2.5)), ("e", (7, -4.0)), ("\u{2581}lent", (8, -6.0)), ("nt", (9, -3.0))].into_iter().collect();
        let p = Pieces { ids, long: 8, worst: -20.0 };
        assert_eq!(p.cut("  le\nlent "), [5, 5, 9]);
        assert_eq!(p.cut("lé"), [6, 3]); // un caractère inconnu
        assert!(p.cut(" ").is_empty());
    }
}
