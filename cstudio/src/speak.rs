//! Parole : ZONOS3 Mini, calculé sur le processeur. Un modèle lit le texte et l'empreinte d'une voix, puis écrit la
//! parole en codes, quinze images par seconde. Un décodeur les change en son au fur et à mesure.
//!
//! Neuf couches sur onze retiennent le passé dans une mémoire de taille fixe : une longue phrase ne coûte pas plus
//! par image qu'une courte.

use crate::gemm::{Right, block, ready, ready_len};
use crate::gguf::Val;
use crate::layers::{Linear, Weights, attend, even_out, rows, several};
use crate::math;
use crate::pool::{Out, Pool};
use crate::quant::{Input, Ty, dot, dot_f32};
use std::collections::{HashMap, VecDeque};
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

pub const RATE: usize = 44_100;
/// Images de parole par seconde.
pub const PER_SECOND: usize = 15;
/// Valeurs de l'empreinte d'une voix.
pub const VOICE: usize = 192;

const N: usize = 1024;
/// Codes par image, valeurs que chacun peut prendre avec les deux marqueurs, puis ces marqueurs.
const CODES: usize = 10;
const EACH: usize = 4098;
const WORDS: usize = 4096;
const STOP: usize = 4096;
const VOID: usize = 4097;
const NO_TEXT: usize = 8196;
/// Images de silence placées avant la parole.
const HUSH: usize = 3;
const EPS: f32 = 1e-5;
/// Mémoire récurrente : têtes, valeurs par tête, toutes ensemble, images relues.
const H: usize = 4;
const S: usize = 128;
const I: usize = H * S;
const BACK: usize = 3;
/// Attention : têtes des questions, des clés, et valeurs de chacune.
const ASK: usize = 16;
const KEY: usize = 4;
const D: usize = 32;

const STOPPED: &str = "Arrêté.";

/// Une phrase à dire.
#[derive(Clone, Debug, Default)]
pub struct Line {
    pub text: String,
    /// Débit voulu en octets de texte par seconde, volume en LUFS ; rien : au choix du modèle.
    pub rate: Option<f32>,
    pub loud: Option<f32>,
    /// Nuances et leur dose, pour toute la phrase.
    pub tints: Vec<(String, f32)>,
    /// De même pour certains caractères seulement.
    pub spans: Vec<(Range<usize>, Vec<(String, f32)>)>,
    pub seed: u64,
    /// Toujours le code le plus probable : pour les essais.
    pub flat: bool,
}

// ---------------------------------------------------------------- les couches

struct Recall {
    enter: Linear,
    /// Quatre lignes de `3 * I` valeurs, de la plus ancienne à la plus récente.
    conv: Vec<f32>,
    norm: Vec<f32>,
    fade: Vec<f32>,
    lift: Vec<f32>,
    exit: Linear,
}
struct Look {
    q: Linear,
    k: Linear,
    v: Linear,
    gate: Linear,
    exit: Linear,
    heat: Vec<f32>,
}
enum Mix {
    Recall(Recall),
    Look(Look),
}
/// Les experts d'une couche, à la suite dans le même tampon.
struct Stack {
    ty: Ty,
    b: Vec<u8>,
    ins: usize,
    outs: usize,
}
impl Stack {
    fn open(w: &Weights, k: &str, ins: usize, outs: usize, many: usize) -> Result<Stack, String> {
        let (ty, b) = w.raw(k, &[ins, outs, many], 0..outs * many)?;
        Ok(Stack { ty, b, ins, outs })
    }
    fn row(&self, expert: usize, r: usize) -> *const u8 {
        let n = self.ty.row_bytes(self.ins);
        self.b[(expert * self.outs + r) * n..][..n].as_ptr()
    }
}
struct Experts {
    norm: Vec<f32>,
    router: Linear,
    bias: Vec<f32>,
    keep: usize,
    shrink: Linear,
    gate: Stack,
    up: Stack,
    down: Stack,
    widen: Linear,
}
enum Think {
    Dense { gate: Linear, up: Linear, down: Linear },
    Experts(Experts),
}
struct Layer {
    before: Vec<f32>,
    between: Vec<f32>,
    mix: Mix,
    think: Think,
}

/// Ce qu'une couche retient de ce qu'elle a lu.
#[derive(Clone, Default)]
struct Past {
    /// Récurrence : les trois dernières lignes, puis une matrice par tête.
    near: Vec<f32>,
    memory: Vec<f32>,
    /// Attention : clés et valeurs, tête par tête.
    keys: [Vec<f32>; KEY],
    values: [Vec<f32>; KEY],
}

#[derive(Default)]
struct Room {
    tmp: Vec<Input>,
    hidden: Vec<Input>,
    a: Vec<f32>,
    b: Vec<f32>,
    c: Vec<f32>,
    d: Vec<f32>,
}

fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

/// Une ligne de la mémoire : elle s'estompe, apprend `v` sous la clé `k`, puis répond à la question `q`.
fn remember(m: &mut [f32], fade: f32, k: &[f32], v: f32, learn: f32, q: &[f32]) -> f32 {
    #[cfg_attr(target_arch = "x86_64", target_feature(enable = "avx2,fma"))]
    unsafe fn go(m: &mut [f32], fade: f32, k: &[f32], v: f32, learn: f32, q: &[f32]) -> f32 {
        // SAFETY: trois lignes de même longueur, vérifiée ci-dessous.
        let known = fade * unsafe { dot_f32(m.as_ptr(), k.as_ptr(), S) };
        let d = (v - known) * learn;
        m.iter_mut().zip(k).for_each(|(m, k)| *m = m.mul_add(fade, d * k));
        unsafe { dot_f32(m.as_ptr(), q.as_ptr(), S) }
    }
    assert!(m.len() == S && k.len() == S && q.len() == S);
    // SAFETY: AVX2 et FMA vérifiés au chargement.
    unsafe { go(m, fade, k, v, learn, q) }
}

impl Recall {
    fn run(&self, pool: &Pool, x: &[f32], past: &mut Past, room: &mut Room, out: &mut Vec<f32>) {
        const WIDE: usize = 4 * I + 2 * H;
        let t = x.len() / N;
        room.a.resize(t * WIDE, 0.0);
        several(pool, &[&self.enter], x, &mut [&mut room.a], &mut room.tmp);
        // Les lignes passées puis les nouvelles.
        let near = &mut past.near;
        near.resize(BACK * 3 * I, 0.0);
        room.a.chunks_exact(WIDE).for_each(|r| near.extend_from_slice(&r[..3 * I]));
        past.memory.resize(H * S * S, 0.0);
        room.b.resize(t * I, 0.0);
        let (near, wide, m, o) = (&*near, &room.a, Out(past.memory.as_mut_ptr()), Out(room.b.as_mut_ptr()));
        pool.run(H, |h| {
            // SAFETY: une matrice par tête.
            let m = unsafe { m.slice(h * S * S, S * S) };
            let mut qkv = [[0f32; S]; 3];
            for i in 0..t {
                for (p, r) in qkv.iter_mut().enumerate() {
                    let at = (p * H + h) * S;
                    r.fill(0.0);
                    for b in 0..=BACK {
                        math::add_mul(r, &near[(i + b) * 3 * I + at..][..S], &self.conv[b * 3 * I + at..][..S]);
                    }
                    r.iter_mut().for_each(|v| *v *= sigmoid(*v));
                }
                let [q, k, v] = &mut qkv;
                for r in [&mut *q, &mut *k] {
                    let n = 1.0 / (r.iter().map(|v| v * v).sum::<f32>() + 1e-6).sqrt();
                    r.iter_mut().for_each(|v| *v *= n);
                }
                let r = &wide[i * WIDE..][..WIDE];
                let slope = r[4 * I + h] + self.lift[h];
                // log(1 + e^x), sans déborder pour un grand x.
                let soft = slope.max(0.0) + (-slope.abs()).exp().ln_1p();
                let (fade, learn) = ((-soft * self.fade[h]).exp(), sigmoid(r[4 * I + H + h]));
                // SAFETY: chaque tête écrit ses colonnes.
                let o = unsafe { o.slice(i * I + h * S, S) };
                for ((m, v), o) in m.chunks_exact_mut(S).zip(&*v).zip(&mut *o) {
                    *o = remember(m, fade, k, *v, learn, q) / (S as f32).sqrt();
                }
                math::rms_scale(o, &self.norm, EPS);
                o.iter_mut().zip(&r[3 * I + h * S..]).for_each(|(o, z)| *o *= z * sigmoid(*z));
            }
        });
        past.near.drain(..t * 3 * I);
        out.resize(t * N, 0.0);
        several(pool, &[&self.exit], &room.b, &mut [out], &mut room.tmp);
    }
}

/// Tourne chaque couple de valeurs voisines selon la position.
fn turn(x: &mut [f32], at: usize, base: f32) {
    let n = x.len() as f32;
    for (i, p) in x.as_chunks_mut::<2>().0.iter_mut().enumerate() {
        let (s, c) = (at as f64 * f64::from(base.powf(-2.0 * i as f32 / n))).sin_cos();
        let (s, c) = (s as f32, c as f32);
        *p = [p[0] * c - p[1] * s, p[0] * s + p[1] * c];
    }
}

impl Look {
    fn run(&self, pool: &Pool, x: &[f32], past: &mut Past, room: &mut Room, out: &mut Vec<f32>) {
        let t = x.len() / N;
        let from = past.keys[0].len() / D;
        let mut g = vec![0.0; t * ASK];
        let (mut q, mut k) = (std::mem::take(&mut room.a), std::mem::take(&mut room.b));
        room.c.resize(t * KEY * D, 0.0);
        q.resize(t * ASK * D, 0.0);
        k.resize(t * KEY * D, 0.0);
        several(pool, &[&self.q, &self.k, &self.v], x, &mut [&mut q, &mut k, &mut room.c], &mut room.tmp);
        several(pool, &[&self.gate], x, &mut [&mut g], &mut room.tmp);
        for (i, r) in q.chunks_exact_mut(D).enumerate() {
            math::rms_scale(r, &[self.heat[i % ASK]; D], 1e-6);
            turn(r, from + i / ASK, 10_000.0);
        }
        for (i, r) in k.chunks_exact_mut(D).enumerate() {
            math::rms_scale(r, &[1.0; D], 1e-6);
            turn(r, from + i / KEY, 10_000.0);
            past.keys[i % KEY].extend_from_slice(r);
            past.values[i % KEY].extend_from_slice(&room.c[i * D..][..D]);
        }
        room.d.clear();
        room.d.resize(t * ASK * D, 0.0);
        let o = Out(room.d.as_mut_ptr());
        let each = |h: usize| {
            let (keys, values) = (&past.keys[h * KEY / ASK], &past.values[h * KEY / ASK]);
            let mut w = vec![0f32; from + t];
            for i in 0..t {
                let q = &q[(i * ASK + h) * D..][..D];
                let w = &mut w[..from + i + 1];
                // SAFETY: des lignes entières de `D` valeurs ; AVX2 vérifié au chargement.
                w.iter_mut().zip(keys.chunks_exact(D)).for_each(|(w, k)| *w = unsafe { dot_f32(q.as_ptr(), k.as_ptr(), D) });
                math::soften(w, 1.0 / (D as f32).sqrt());
                // SAFETY: chaque tête écrit ses colonnes.
                let o = unsafe { o.slice((i * ASK + h) * D, D) };
                w.iter().zip(values.chunks_exact(D)).for_each(|(w, v)| math::add_scaled(o, *w, v));
                let g = sigmoid(g[i * ASK + h]);
                o.iter_mut().for_each(|o| *o *= g);
            }
        };
        pool.run(ASK, each);
        out.resize(t * N, 0.0);
        several(pool, &[&self.exit], &room.d, &mut [out], &mut room.tmp);
        (room.a, room.b) = (q, k);
    }
}

impl Experts {
    fn run(&self, pool: &Pool, x: &[f32], room: &mut Room, out: &mut Vec<f32>) {
        let (t, latent, wide, many) = (x.len() / N, self.gate.ins, self.gate.outs, self.bias.len());
        let mut y = x.to_vec();
        y.chunks_exact_mut(N).for_each(|r| math::rms_scale(r, &self.norm, EPS));
        let mut s = vec![0.0; t * many];
        several(pool, &[&self.router], &y, &mut [&mut s], &mut room.tmp);
        // Les experts retenus pour chaque ligne, et la part de chacun.
        let mut picks = Vec::with_capacity(t * self.keep);
        for s in s.chunks_exact(many) {
            let mut order: Vec<usize> = (0..many).collect();
            order.sort_unstable_by(|a, b| (s[*b] - self.bias[*b]).total_cmp(&(s[*a] - self.bias[*a])));
            let mut part: Vec<f32> = order[..self.keep].iter().map(|e| s[*e]).collect();
            math::softmax(&mut part);
            picks.extend(order.into_iter().zip(part));
        }
        room.a.resize(t * latent, 0.0);
        several(pool, &[&self.shrink], x, &mut [&mut room.a], &mut room.tmp);
        let grow = |v: &mut Vec<Input>, n: usize| if v.len() < n { v.resize_with(n, Input::default) };
        grow(&mut room.tmp, t);
        grow(&mut room.hidden, picks.len());
        room.tmp.iter_mut().zip(room.a.chunks_exact(latent)).for_each(|(i, x)| i.set(self.gate.ty, x));
        // Une image seule n'occuperait que deux fils : on partage alors chaque expert.
        let cut = if picks.len() < pool.threads() { pool.threads().div_ceil(picks.len()) } else { 1 };
        let part = |p: usize, n: usize| {
            let step = n.div_ceil(cut);
            (p / cut, (p % cut * step).min(n)..((p % cut + 1) * step).min(n))
        };
        room.b.resize(picks.len() * wide, 0.0);
        let (o, input) = (Out(room.b.as_mut_ptr()), &room.tmp);
        pool.run(picks.len() * cut, |p| {
            let (p, r) = part(p, wide);
            let (e, x) = (picks[p].0, &input[p / self.keep]);
            // SAFETY: des lignes disjointes ; `row` vérifie que les poids existent, l'entrée est au bon format.
            unsafe {
                let o = o.slice(p * wide + r.start, r.len());
                let up: Vec<f32> = r.clone().map(|r| dot(self.up.ty, self.up.row(e, r), x, latent)).collect();
                o.iter_mut().zip(r).for_each(|(o, r)| *o = dot(self.gate.ty, self.gate.row(e, r), x, latent));
                math::silu_mul(o, &up);
            }
        });
        room.hidden.iter_mut().zip(room.b.chunks_exact(wide)).for_each(|(i, x)| i.set(self.down.ty, x));
        room.c.resize(picks.len() * latent, 0.0);
        let (o, input) = (Out(room.c.as_mut_ptr()), &room.hidden);
        pool.run(picks.len() * cut, |p| {
            let (p, r) = part(p, latent);
            // SAFETY: de même.
            unsafe { o.slice(p * latent + r.start, r.len()).iter_mut().zip(r).for_each(|(o, r)| *o = dot(self.down.ty, self.down.row(picks[p].0, r), &input[p], wide)) };
        });
        room.a.fill(0.0);
        for (p, (y, pick)) in room.c.chunks_exact(latent).zip(&picks).enumerate() {
            math::add_scaled(&mut room.a[p / self.keep * latent..][..latent], pick.1, y);
        }
        out.resize(t * N, 0.0);
        several(pool, &[&self.widen], &room.a, &mut [out], &mut room.tmp);
    }
}

// ---------------------------------------------------------------- le modèle

struct Brain {
    /// Un tableau par code, puis celui du texte, en demi-précision.
    codes: Vec<Vec<u8>>,
    words: Vec<u8>,
    voice: Linear,
    /// Volume, bande de fréquences et débit : les seuils, puis une ligne par palier et une pour « inconnu ».
    asks: Vec<(Vec<f32>, Vec<f32>)>,
    layers: Vec<Layer>,
    /// Une question par endroit où les sorties des couches précédentes se mélangent.
    routes: Vec<f32>,
    norm: Vec<f32>,
    exit: Linear,
    hush: Vec<usize>,
    text: Bpe,
}

/// Une lecture en cours.
#[derive(Default)]
struct Reading {
    past: Vec<Past>,
    room: Room,
}

impl Brain {
    fn open(p: &Path) -> Result<Brain, String> {
        let w = Weights::open(p)?;
        let same = |k: &str, v: usize| if w.int(k)? == v { Ok(()) } else { Err(format!("{} : {k} vaut autre chose que {v}.", w.name)) };
        for (k, v) in [
            ("zonos3.embedding_length", N), ("zonos3.audio_vocab", EACH), ("zonos3.n_codebooks", CODES), ("zonos3.codebook_size", WORDS), ("zonos3.eoa_id", STOP), ("zonos3.audio_pad_id", VOID),
            ("zonos3.text_vocab", NO_TEXT), ("zonos3.gdn.head_count", H), ("zonos3.gdn.head_dim", S), ("zonos3.gdn.conv_kernel", BACK + 1), ("zonos3.attention.head_count", ASK),
            ("zonos3.attention.head_count_kv", KEY), ("zonos3.head_dim", D), ("zonos3.speaker.embedding_length", VOICE),
        ] {
            same(k, v)?;
        }
        let many = w.int("zonos3.block_count")?;
        let used = w.g.ints("zonos3.expert_used_count_per_layer").to_vec();
        let ff = w.int("zonos3.feed_forward_length")?;
        let mut layers = vec![];
        for l in 0..many {
            let at = |k: &str| format!("blk.{l}.{k}");
            let plain = |k: &str, d: &[usize]| w.plain(&at(k), d);
            let lin = |k: &str, a: usize, b: usize| w.linear(&at(k), a, b);
            let mix = if w.has(&at("gdn_in.weight")) {
                let conv = plain("gdn_conv.weight", &[BACK + 1, 3 * I])?;
                Mix::Recall(Recall {
                    enter: lin("gdn_in", N, 4 * I + 2 * H)?,
                    conv: (0..=BACK).flat_map(|b| conv.iter().skip(b).step_by(BACK + 1).copied().collect::<Vec<_>>()).collect(),
                    norm: plain("gdn_norm.weight", &[S])?,
                    fade: plain("gdn_A_log", &[H])?.iter().map(|v| v.exp()).collect(),
                    lift: plain("gdn_dt_bias", &[H])?,
                    exit: lin("attn_output", I, N)?,
                })
            } else {
                Mix::Look(Look { q: lin("attn_q", N, ASK * D)?, k: lin("attn_k", N, KEY * D)?, v: lin("attn_v", N, KEY * D)?, gate: lin("attn_gate", N, ASK)?, exit: lin("attn_output", ASK * D, N)?, heat: heat(&w, &at("attn_temp"))? })
            };
            let keep = usize::try_from(used.get(l).copied().unwrap_or(0)).unwrap_or(0);
            let think = if keep == 0 {
                Think::Dense { gate: lin("ffn_gate", N, ff)?, up: lin("ffn_up", N, ff)?, down: lin("ffn_down", ff, N)? }
            } else {
                let k = at("ffn_gate_exps.weight");
                let d = w.g.tensors.get(&k).map(|t| t.dims.clone()).filter(|d| d.len() == 3 && keep <= d[2]).ok_or_else(|| format!("{} : il manque {k}.", w.name))?;
                let stack = |k: &str, a, b| Stack::open(&w, &at(k), a, b, d[2]);
                Think::Experts(Experts {
                    norm: plain("router_norm.weight", &[N])?,
                    router: lin("router", N, d[2])?,
                    bias: plain("router_bias", &[d[2]])?,
                    keep,
                    shrink: lin("ffn_latent_down", N, d[0])?,
                    gate: stack("ffn_gate_exps.weight", d[0], d[1])?,
                    up: stack("ffn_up_exps.weight", d[0], d[1])?,
                    down: stack("ffn_down_exps.weight", d[1], d[0])?,
                    widen: lin("ffn_latent_up", d[0], N)?,
                })
            };
            layers.push(Layer { before: plain("attn_norm.weight", &[N])?, between: plain("ffn_norm.weight", &[N])?, mix, think });
        }
        let half = |k: &str, lines: usize| match w.raw(k, &[N, lines], 0..lines)? {
            (Ty::F16, b) => Ok(b),
            _ => Err(format!("{} : {k} n'est pas dans le format attendu.", w.name)),
        };
        let mut asks = vec![];
        for (i, k) in ["loudness", "fmax", "speaking_rate"].iter().enumerate() {
            let edges = match w.g.meta.get(&format!("zonos3.condition.edges.{k}")) {
                Some(Val::Floats(v)) => v.clone(),
                _ => return Err(format!("{} : il manque les paliers de {k}.", w.name)),
            };
            let table = w.plain(&format!("cond_embd.{i}.weight"), &[N, edges.len() + 2])?;
            asks.push((edges, table));
        }
        let hush: Vec<usize> = w.g.ints("zonos3.silence_frame").iter().filter_map(|v| usize::try_from(*v).ok().filter(|v| *v < WORDS)).collect();
        if hush.len() != CODES {
            return Err(format!("{} : il manque l'image de silence.", w.name));
        }
        let mut exit = w.linear("output", N, CODES * EACH)?;
        light(&mut exit);
        Ok(Brain {
            codes: (0..CODES).map(|c| half(&format!("audio_embd.{c}.weight"), EACH)).collect::<Result<_, _>>()?,
            words: half("text_embd.weight", NO_TEXT + 1)?,
            voice: w.linear("speaker_proj", VOICE, N)?,
            asks,
            layers,
            routes: w.plain("attnres_q.weight", &[N, 2 * many + 1])?,
            norm: w.plain("output_norm.weight", &[N])?,
            exit,
            hush,
            text: Bpe::open(w.g.str("zonos3.tokenizer.json").ok_or("Le vocabulaire de la voix manque.")?)?,
        })
    }

    /// La ligne d'entrée d'une image et d'un mot.
    fn row(&self, codes: &[usize], word: usize, out: &mut Vec<f32>) {
        let at = out.len();
        out.resize(at + N, 0.0);
        let half = |b: &[u8], i: usize, o: &mut [f32]| {
            let b = &b[i * N * 2..][..N * 2];
            // SAFETY: `N` valeurs de deux octets ; F16C vérifié au chargement.
            unsafe { crate::quant::axpy_f16(o, 1.0, b.as_ptr().cast()) };
        };
        codes.iter().zip(&self.codes).for_each(|(c, t)| half(t, *c, &mut out[at..]));
        half(&self.words, word, &mut out[at..]);
    }

    /// Lit des lignes et rend les scores des codes qui suivent la dernière. `tint` : des valeurs à ajouter à la sortie
    /// de certaines couches.
    fn read(&self, pool: &Pool, r: &mut Reading, mut x: Vec<f32>, tint: &[(usize, &[f32])]) -> Vec<f32> {
        let (t, stops) = (x.len() / N, self.routes.len() / N);
        let one = [1.0; N];
        r.past.resize_with(self.layers.len(), Past::default);
        x.chunks_exact_mut(N).for_each(|r| math::rms_scale(r, &one, EPS));
        // Toutes les sorties jusqu'ici, et la ressemblance de chacune avec chaque question.
        let mut all: Vec<Vec<f32>> = vec![];
        let mut like: Vec<Vec<f32>> = vec![];
        let mut route = |mut x: Vec<f32>, stop: usize| -> Vec<f32> {
            for (_, v) in tint.iter().filter(|(s, _)| *s == stop) {
                x.chunks_exact_mut(N).for_each(|r| math::add(r, v));
            }
            let mut s = vec![0.0; t * stops];
            for (r, s) in x.chunks_exact(N).zip(s.chunks_exact_mut(stops)) {
                let k = 1.0 / (r.iter().map(|v| v * v).sum::<f32>() / N as f32 + EPS).sqrt();
                // SAFETY: des lignes entières ; AVX2 vérifié au chargement.
                s.iter_mut().zip(self.routes.chunks_exact(N)).for_each(|(s, q)| *s = k * unsafe { dot_f32(r.as_ptr(), q.as_ptr(), N) });
            }
            all.push(x);
            like.push(s);
            if all.len() == 1 {
                return all[0].clone();
            }
            let mut out = vec![0.0; t * N];
            for (i, o) in out.chunks_exact_mut(N).enumerate() {
                let mut part: Vec<f32> = like.iter().map(|s| s[i * stops + stop]).collect();
                math::softmax(&mut part);
                part.iter().zip(&all).for_each(|(p, x)| math::add_scaled(o, *p, &x[i * N..][..N]));
            }
            out
        };
        for (l, (layer, past)) in self.layers.iter().zip(&mut r.past).enumerate() {
            let mut y = route(x, 2 * l);
            y.chunks_exact_mut(N).for_each(|r| math::rms_scale(r, &layer.before, EPS));
            let mut z = vec![];
            match &layer.mix {
                Mix::Recall(m) => m.run(pool, &y, past, &mut r.room, &mut z),
                Mix::Look(m) => m.run(pool, &y, past, &mut r.room, &mut z),
            }
            let mut y = route(z, 2 * l + 1);
            y.chunks_exact_mut(N).for_each(|r| math::rms_scale(r, &layer.between, EPS));
            x = vec![];
            match &layer.think {
                Think::Dense { gate, up, down } => {
                    let Room { a, b, tmp, .. } = &mut r.room;
                    a.resize(t * gate.outs, 0.0);
                    b.resize(t * gate.outs, 0.0);
                    several(pool, &[gate, up], &y, &mut [a, b], tmp);
                    math::silu_mul(a, b);
                    x.resize(t * N, 0.0);
                    several(pool, &[down], a, &mut [&mut x], tmp);
                }
                Think::Experts(e) => e.run(pool, &y, &mut r.room, &mut x),
            }
        }
        let y = route(x, stops - 1);
        let mut y = y[(t - 1) * N..].to_vec();
        math::rms_scale(&mut y, &self.norm, EPS);
        let mut out = vec![0.0; CODES * EACH];
        several(pool, &[&self.exit], &y, &mut [&mut out], &mut r.room.tmp);
        math::tanh(&mut out, 1.0 / 15.0);
        out.iter_mut().for_each(|v| *v *= 15.0);
        out
    }

    /// Les lignes qui précèdent la parole : la voix, les réglages, le texte, puis un peu de silence.
    fn prompt(&self, pool: &Pool, voice: &[f32], line: &Line) -> Vec<f32> {
        let mut x = vec![];
        self.voice.wide(pool, voice, &mut x);
        for ((edges, table), want) in self.asks.iter().zip([line.loud, None, line.rate]) {
            let i = want.map_or(edges.len() + 1, |v| edges.iter().filter(|e| **e <= v).count());
            x.extend_from_slice(&table[i * N..][..N]);
        }
        for w in self.text.ids(&line.text) {
            self.row(&[VOID; CODES], w, &mut x);
        }
        for r in 0..HUSH {
            self.row(&self.quiet(r), NO_TEXT, &mut x);
        }
        x
    }
    fn quiet(&self, r: usize) -> [usize; CODES] {
        std::array::from_fn(|c| if c <= r { self.hush[c] } else { VOID })
    }
}

/// `attn_temp` est rangé sur une ou trois dimensions selon le convertisseur.
fn heat(w: &Weights, k: &str) -> Result<Vec<f32>, String> {
    let k = if w.has(k) { k.to_string() } else { format!("{k}.weight") };
    let d = w.g.tensors.get(&k).map(|t| t.dims.clone()).filter(|d| d.iter().product::<usize>() == ASK).ok_or_else(|| format!("{} : il manque {k}.", w.name))?;
    w.plain(&k, &d)
}

impl Linear {
    /// Une couche en huit bits se calcule en entiers, même pour quelques lignes.
    fn quick(&self, pool: &Pool, x: &[f32], out: &mut Vec<f32>) {
        thread_local!(static TMP: std::cell::RefCell<Vec<Input>> = const { std::cell::RefCell::new(vec![]) });
        if self.ty != Ty::Q8_0 {
            return self.wide(pool, x, out);
        }
        out.resize(x.len() / self.ins * self.outs, 0.0);
        TMP.with_borrow_mut(|tmp| several(pool, &[self], x, &mut [&mut *out], tmp));
        self.shift(out);
    }
}

/// Passe une grande couche en huit bits : deux fois moins de mémoire à relire à chaque image.
fn light(l: &mut Linear) {
    if l.ty != Ty::F16 || !l.ins.is_multiple_of(32) {
        return;
    }
    let to = Ty::Q8_0.row_bytes(l.ins);
    let mut b = vec![0; to * l.outs];
    let mut x = vec![0.0; l.ins];
    for (r, o) in l.data().chunks_exact(Ty::F16.row_bytes(l.ins)).zip(b.chunks_exact_mut(to)) {
        crate::quant::decode_fast(Ty::F16, r, &mut x);
        crate::quant::encode_q8(&x, o);
    }
    (l.ty, l.all, l.at) = (Ty::Q8_0, Arc::new(b), 0);
}

// ---------------------------------------------------------------- le tirage des codes

const HEAT: f32 = 0.75;
const BEST: usize = 80;
const TOP: f32 = 0.69;
/// Un code déjà dit récemment perd de ses chances, pour les premiers codes de l'image seulement.
const AGAIN: f32 = 2.4;
const RECENT: usize = 96;
const AGAIN_CODES: usize = 6;

struct Dice {
    seed: u64,
    flat: bool,
    said: Vec<VecDeque<usize>>,
}
impl Dice {
    fn draw(&mut self, scores: &[f32], c: usize) -> usize {
        let mut s = scores.to_vec();
        s[VOID] = f32::NEG_INFINITY;
        if c < AGAIN_CODES {
            let mut said: Vec<usize> = self.said[c].iter().copied().filter(|v| *v < WORDS).collect();
            said.sort_unstable();
            said.dedup();
            said.iter().for_each(|v| s[*v] = if s[*v] > 0.0 { s[*v] / AGAIN } else { s[*v] * AGAIN });
        }
        let mut order: Vec<usize> = (0..s.len()).collect();
        order.select_nth_unstable_by(BEST, |a, b| s[*b].total_cmp(&s[*a]));
        order.truncate(BEST);
        order.sort_unstable_by(|a, b| s[*b].total_cmp(&s[*a]).then(a.cmp(b)));
        if self.flat {
            return order[0];
        }
        let mut p: Vec<f32> = order.iter().map(|i| s[*i] / HEAT).collect();
        math::softmax(&mut p);
        let mut before = 0.0;
        let keep = p.iter().position(|p| { let over = before > TOP; before += p; over }).unwrap_or(p.len());
        self.seed = self.seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.seed;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        let mut left = ((z ^ (z >> 31)) >> 40) as f32 / (1u32 << 24) as f32 * p[..keep].iter().sum::<f32>();
        for (p, i) in p[..keep].iter().zip(&order) {
            left -= p;
            if left <= 0.0 {
                return *i;
            }
        }
        order[0]
    }
    fn said(&mut self, row: &[usize]) {
        for (s, v) in self.said.iter_mut().zip(row) {
            s.push_back(*v);
            if s.len() > RECENT {
                s.pop_front();
            }
        }
    }
}

// ---------------------------------------------------------------- les mots

struct Bpe {
    ids: HashMap<Vec<u8>, usize>,
    /// Le rang de chaque fusion, selon les deux morceaux.
    ranks: HashMap<(Vec<u8>, Vec<u8>), usize>,
    /// Marqueurs reconnus tels quels.
    marks: Vec<(String, usize)>,
}
impl Bpe {
    fn open(json: &str) -> Result<Bpe, String> {
        let bad = || "Le vocabulaire de la voix est illisible.".to_string();
        let j: serde_json::Value = serde_json::from_str(json).map_err(|_| bad())?;
        let back: HashMap<char, u8> = (0..=255).map(|b| (crate::tokenizer::byte_char(b), b)).collect();
        let raw = |s: &str| s.chars().map(|c| back.get(&c).copied()).collect::<Option<Vec<u8>>>();
        // Les numéros du modèle commencent quatre plus loin que ceux du vocabulaire.
        let id = |v: &serde_json::Value| v.as_u64().map(|v| v as usize + 4).filter(|v| *v < NO_TEXT);
        let mut ids = HashMap::new();
        for (k, v) in j["model"]["vocab"].as_object().ok_or_else(bad)? {
            if let Some(k) = raw(k) {
                ids.insert(k, id(v).ok_or_else(bad)?);
            }
        }
        let mut ranks = HashMap::new();
        for (i, m) in j["model"]["merges"].as_array().ok_or_else(bad)?.iter().enumerate() {
            let side = |i: usize| m[i].as_str().and_then(raw).ok_or_else(bad);
            ranks.entry((side(0)?, side(1)?)).or_insert(i);
        }
        let marks = j["added_tokens"].as_array().into_iter().flatten().filter_map(|a| Some((a["content"].as_str().filter(|s| !s.is_empty())?.to_string(), id(&a["id"])?))).collect();
        Ok(Bpe { ids, ranks, marks })
    }

    /// Le texte entre ses deux bornes.
    fn ids(&self, text: &str) -> Vec<usize> {
        let mut out = vec![2];
        let mut left = text;
        while !left.is_empty() {
            let next = self.marks.iter().filter_map(|(m, id)| Some((left.find(m.as_str())?, usize::MAX - m.len(), *id))).min();
            let (at, len, id) = next.map_or((left.len(), 0, None), |(at, l, id)| (at, usize::MAX - l, Some(id)));
            pieces(&left[..at]).into_iter().for_each(|p| self.piece(p.as_bytes(), &mut out));
            out.extend(id);
            left = &left[at + len..];
        }
        out.push(3);
        out
    }

    fn piece(&self, p: &[u8], out: &mut Vec<usize>) {
        let mut v: Vec<Vec<u8>> = p.iter().map(|b| vec![*b]).collect();
        while v.len() > 1 {
            let best = (0..v.len() - 1).filter_map(|i| Some((*self.ranks.get(&(v[i].clone(), v[i + 1].clone()))?, i))).min();
            let Some((_, i)) = best else { break };
            let next = v.remove(i + 1);
            v[i].extend(next);
        }
        out.extend(v.iter().filter_map(|p| self.ids.get(p)));
    }
}

/// Coupe le texte aux nombres (trois chiffres au plus), aux suites de signes et aux espaces répétés ; le reste forme
/// de longs morceaux, où un mot peut se fondre avec le suivant.
fn pieces(text: &str) -> Vec<&str> {
    let c: Vec<(usize, char)> = text.char_indices().collect();
    let n = c.len();
    let sign = |c: char| !c.is_whitespace() && !c.is_alphabetic() && !c.is_numeric();
    let end = |i: usize| -> usize {
        let run = |from: usize, f: &dyn Fn(char) -> bool| (from..n).find(|j| !f(c[*j].1)).unwrap_or(n);
        if c[i].1.is_numeric() {
            return run(i, &|c| c.is_numeric()).min(i + 3);
        }
        let j = i + usize::from(c[i].1 == ' ');
        let k = run(j, &sign);
        if k >= j + 2 {
            return run(k, &|c| matches!(c, '\r' | '\n' | '/'));
        }
        if c[i].1 == ' ' {
            let e = run(i, &|c| c == ' ');
            if e == n || c[e].1.is_whitespace() {
                return e;
            }
            if e >= i + 2 {
                return e - 1;
            }
        }
        i
    };
    let at = |i: usize| c.get(i).map_or(text.len(), |c| c.0);
    let (mut out, mut gap, mut i) = (vec![], 0, 0);
    while i < n {
        let e = end(i);
        if e == i {
            i += 1;
            continue;
        }
        if gap < i {
            out.push(&text[at(gap)..at(i)]);
        }
        out.push(&text[at(i)..at(e)]);
        (gap, i) = (e, e);
    }
    if gap < n {
        out.push(&text[at(gap)..]);
    }
    out
}

// ---------------------------------------------------------------- les nuances

struct Tint {
    /// La couche dont la sortie est changée ; rien : l'empreinte de la voix.
    stop: Option<usize>,
    v: Vec<f32>,
}
/// Des nuances mesurées sur de vraies voix : une émotion, un chuchotement, une intonation.
pub struct Tints {
    all: HashMap<String, Tint>,
    /// Durée d'une phrase selon la dose, pour les nuances qui la changent.
    timing: HashMap<String, Vec<(f32, f32)>>,
}
/// Une nuance tenue trop longtemps s'emballe : pleine dose pendant quatre secondes, puis un tiers.
const ONSET: usize = 4 * PER_SECOND;
const HOLD: f32 = 0.35;
/// Images pour passer d'une nuance à l'autre au milieu d'une phrase.
const SLIDE: f32 = 3.0;

impl Tints {
    pub fn open(p: &Path) -> Result<Tints, String> {
        let w = Weights::open(p)?;
        let strs = |k: &str| w.g.strs(&format!("zonos3_steer.{k}"));
        let sets: HashMap<&str, Option<usize>> = strs("set.names").iter().zip(w.g.ints("zonos3_steer.set.sources")).map(|(k, s)| (k.as_str(), usize::try_from(*s).ok())).collect();
        let mut all = HashMap::new();
        for (i, id) in strs("direction.ids").iter().enumerate() {
            let stop = *id.split_once('.').and_then(|(s, _)| sets.get(s)).ok_or_else(|| format!("{} : {id} est inconnu.", w.name))?;
            all.insert(id.clone(), Tint { stop, v: w.plain(&format!("steer.dir.{i}"), &[if stop.is_some() { N } else { VOICE }])? });
        }
        let timing = w.g.str("zonos3_steer.timing").and_then(|t| serde_json::from_str(t).ok()).unwrap_or_default();
        Ok(Tints { all, timing })
    }
    fn get(&self, k: &str) -> Result<&Tint, String> {
        self.all.get(k).ok_or_else(|| format!("La nuance {k} n'existe pas."))
    }
    /// Combien de fois plus long.
    fn stretch(&self, tints: &[(String, f32)]) -> f32 {
        let one = |t: &Vec<(f32, f32)>, x: f32| {
            let i = t.iter().position(|p| p.0 >= x).unwrap_or(t.len());
            match (i.checked_sub(1).and_then(|i| t.get(i)), t.get(i)) {
                (Some(a), Some(b)) => a.1 + (b.1 - a.1) * (x - a.0) / (b.0 - a.0),
                (Some(p), None) | (None, Some(p)) => p.1,
                _ => 1.0,
            }
        };
        tints.iter().filter_map(|(k, x)| Some(one(self.timing.get(k)?, *x))).product()
    }
    /// L'empreinte changée par les nuances qui la concernent, à force égale.
    fn voice(&self, voice: &[f32], tints: &[(String, f32)]) -> Result<Vec<f32>, String> {
        let force = |v: &[f32]| v.iter().map(|v| v * v).sum::<f32>().sqrt();
        let mut out = voice.to_vec();
        for (k, x) in tints {
            let t = self.get(k)?;
            if t.stop.is_none() {
                math::add_scaled(&mut out, *x, &t.v);
            }
        }
        let k = force(voice) / force(&out).max(1e-8);
        out.iter_mut().for_each(|v| *v *= k);
        Ok(out)
    }
    /// Ce qu'il faut ajouter à la sortie de chaque couche.
    fn push(&self, tints: &[(String, f32)]) -> Result<Vec<(usize, Vec<f32>)>, String> {
        let mut out: Vec<(usize, Vec<f32>)> = vec![];
        for (k, x) in tints.iter().filter(|t| t.1 != 0.0) {
            let t = self.get(k)?;
            let Some(stop) = t.stop else { continue };
            let i = out.iter().position(|o| o.0 == stop).unwrap_or_else(|| {
                out.push((stop, vec![0.0; N]));
                out.len() - 1
            });
            math::add_scaled(&mut out[i].1, *x, &t.v);
        }
        Ok(out)
    }
}

/// Les nuances d'une phrase, image par image.
struct Course {
    /// Celles qui durent, celles qui s'atténuent, puis celles de quelques mots avec leurs images.
    steady: Vec<(usize, Vec<f32>)>,
    fading: Vec<(usize, Vec<f32>)>,
    spans: Vec<(f32, f32, Vec<(usize, Vec<f32>)>)>,
}
impl Course {
    fn new(t: &Tints, line: &Line) -> Result<Course, String> {
        // Le chuchotement et le débit ne s'emballent pas : ils tiennent toute la phrase.
        let (a, b): (Vec<_>, Vec<_>) = line.tints.iter().cloned().partition(|t| matches!(t.0.as_str(), "delivery.tempo" | "delivery.whisper"));
        let many = line.text.chars().count();
        let bytes = line.text.len().max(1) as f32 / many.max(1) as f32;
        let pace = PER_SECOND as f32 * bytes / line.rate.unwrap_or(15.0) * t.stretch(&line.tints);
        let mut each = vec![pace; many];
        for (r, tints) in &line.spans {
            each.get_mut(r.clone()).ok_or("Une émotion dépasse la fin du texte.")?.fill(pace * t.stretch(tints));
        }
        let when = |i: usize| each[..i].iter().sum::<f32>();
        let spans = line.spans.iter().map(|(r, tints)| Ok((when(r.start), when(r.end), t.push(tints)?))).collect::<Result<_, String>>()?;
        Ok(Course { steady: t.push(&a)?, fading: t.push(&b)?, spans })
    }
    fn at(&self, frame: usize) -> Vec<(usize, Vec<f32>)> {
        let f = frame as f32;
        let fall = if frame < ONSET { 1.0 } else { (1.0 - (frame - ONSET) as f32 / PER_SECOND as f32 * (1.0 - HOLD)).max(HOLD) };
        let mut out = self.steady.clone();
        let spans = self.spans.iter().map(|(a, b, v)| (((f - a + SLIDE) / SLIDE).min((b + SLIDE - f) / SLIDE).clamp(0.0, 1.0), v));
        for (k, v) in std::iter::once((fall, &self.fading)).chain(spans).filter(|s| s.0 > 0.0) {
            for (stop, v) in v {
                match out.iter_mut().find(|o| o.0 == *stop) {
                    Some(o) => math::add_scaled(&mut o.1, k, v),
                    None => out.push((*stop, v.iter().map(|v| v * k).collect())),
                }
            }
        }
        out
    }
}

// ---------------------------------------------------------------- le décodeur

/// Deux couches et une petite convolution, qui ne regarde que le passé.
struct Blend {
    near: Vec<f32>,
    shift: Vec<f32>,
    norm: [Vec<f32>; 2],
    up: Linear,
    down: Linear,
}
const SEEN: usize = 7;
struct Block {
    norms: [[Vec<f32>; 2]; 2],
    qkv: Linear,
    exit: Linear,
    scales: [Vec<f32>; 2],
    up: Linear,
    down: Linear,
}
struct Stage {
    enter: Linear,
    exit: Option<Linear>,
    blocks: Vec<Block>,
    heads: usize,
    /// Lignes visibles, et lignes rendues pour chaque ligne lue.
    context: usize,
    step: usize,
}
struct Head {
    exit: Linear,
    n: usize,
    /// Partie paire puis impaire du passage des fréquences au son, fenêtre comprise.
    even: Vec<f32>,
    odd: Vec<f32>,
    window: Vec<f32>,
}
struct Mouth {
    /// Un tableau par code. Le premier passe par ses propres couches.
    codes: Vec<Vec<f32>>,
    first: Vec<f32>,
    first_shift: Vec<f32>,
    first_blocks: Vec<Blend>,
    first_exit: Linear,
    shift: Vec<f32>,
    stages: Vec<Stage>,
    blocks: Vec<Blend>,
    norm: [Vec<f32>; 2],
    heads: Vec<Head>,
    loudest: f32,
    /// Mélange les deux sons, puis change 736 échantillons en 735.
    mixer: Vec<f32>,
    kernel: Vec<f32>,
    gain: f32,
}

const SEM: usize = 768;
const HOP: usize = 184;
const TAPS: usize = 127;
const OLD: usize = 736;
const NEW: usize = 735;
const SIDE: usize = 17;
const MOUTH_EPS: f32 = 1e-6;

/// Ce que le décodeur retient d'un morceau au suivant.
#[derive(Default)]
struct Flow {
    done: usize,
    near: Vec<Vec<f32>>,
    seen: Vec<[Vec<f32>; 2]>,
    /// Par tête, les sons qui se chevauchent encore et le poids des fenêtres, puis ce qui attend le mélange.
    over: [Vec<f32>; 2],
    weight: [Vec<f32>; 2],
    skip: [usize; 2],
    dry: [Vec<f32>; 2],
    wet: Vec<f32>,
}

impl Blend {
    fn open(w: &Weights, at: &str, n: usize, wide: usize) -> Result<Blend, String> {
        let near = w.plain(&format!("{at}.dw.weight"), &[SEEN, n])?;
        Ok(Blend {
            near: (0..SEEN).flat_map(|k| near.iter().skip(k).step_by(SEEN).copied().collect::<Vec<_>>()).collect(),
            shift: w.plain(&format!("{at}.dw.bias"), &[n])?,
            norm: pair(w, &format!("{at}.norm"), n)?,
            up: w.linear(&format!("{at}.pw1"), n, wide)?,
            down: w.linear(&format!("{at}.pw2"), wide, n)?,
        })
    }
    fn run(&self, pool: &Pool, x: &mut [f32], past: &mut Vec<f32>, [a, b]: [&mut Vec<f32>; 2]) {
        let n = self.shift.len();
        past.resize((SEEN - 1) * n, 0.0);
        past.extend_from_slice(x);
        a.resize(x.len(), 0.0);
        rows(pool, a, n, |i, o| {
            o.copy_from_slice(&self.shift);
            (0..SEEN).for_each(|k| math::add_mul(o, &past[(i + k) * n..][..n], &self.near[k * n..][..n]));
            even_out(o, &self.norm, MOUTH_EPS);
        });
        self.up.quick(pool, a, b);
        rows(pool, b, self.up.outs, |_, r| math::gelu(r));
        self.down.quick(pool, b, a);
        rows(pool, x, n, |i, r| math::add(r, &a[i * n..][..n]));
        past.drain(..past.len() - (SEEN - 1) * n);
    }
}

fn pair(w: &Weights, at: &str, n: usize) -> Result<[Vec<f32>; 2], String> {
    Ok([w.plain(&format!("{at}.weight"), &[n])?, w.plain(&format!("{at}.bias"), &[n])?])
}

impl Block {
    fn run(&self, pool: &Pool, x: &mut Vec<f32>, from: usize, s: &Stage, past: &mut [Vec<f32>; 2], [a, b]: [&mut Vec<f32>; 2]) {
        let n = self.scales[0].len();
        let (t, d) = (x.len() / n, n / s.heads);
        a.clone_from(x);
        rows(pool, a, n, |_, r| even_out(r, &self.norms[0], EPS));
        self.qkv.quick(pool, a, b);
        let spin: Vec<(f32, f32)> = (0..t * d / 2).map(|i| ((from + i / (d / 2)) as f64 * 10_000f64.powf(-((i % (d / 2) * 2) as f64) / d as f64)).sin_cos()).map(|(s, c)| (s as f32, c as f32)).collect();
        rows(pool, b, 3 * n, |i, r| {
            for h in r[..2 * n].chunks_exact_mut(d) {
                for (p, (s, c)) in h.as_chunks_mut::<2>().0.iter_mut().zip(&spin[i * d / 2..]) {
                    *p = [p[0] * c - p[1] * s, p[0] * s + p[1] * c];
                }
            }
        });
        a.clear();
        for r in b.chunks_exact(3 * n) {
            a.extend_from_slice(&r[..n]);
            past[0].extend_from_slice(&r[n..2 * n]);
            past[1].extend_from_slice(&r[2 * n..]);
        }
        let old = past[0].len() / n - t;
        attend(pool, a, &past[0], &past[1], s.heads, s.heads, d, |i| (old + i + 1).saturating_sub(s.context)..old + i + 1, b);
        let much = (old + t).saturating_sub(s.context - 1) * n;
        past.iter_mut().for_each(|p| drop(p.drain(..much)));
        self.exit.quick(pool, b, a);
        rows(pool, x, n, |i, r| math::add_mul(r, &a[i * n..][..n], &self.scales[0]));
        a.clone_from(x);
        rows(pool, a, n, |_, r| even_out(r, &self.norms[1], EPS));
        self.up.quick(pool, a, b);
        rows(pool, b, self.up.outs, |_, r| math::gelu(r));
        self.down.quick(pool, b, a);
        rows(pool, x, n, |i, r| math::add_mul(r, &a[i * n..][..n], &self.scales[1]));
    }
}

impl Head {
    fn open(w: &Weights, i: usize, n: usize, d: usize) -> Result<Head, String> {
        let window = w.plain(&format!("head.window.{i}"), &[n])?;
        // `x[j] = p[j] + q[j]` et `x[n - j] = p[j] - q[j]` : deux matrices de moitié suffisent.
        let half = n / 2 + 1;
        let table = |f: &dyn Fn(f64) -> f64, edge: f64| {
            let m: Vec<f32> = (0..half * half)
                .map(|i| {
                    let (j, k) = (i / half, i % half);
                    let each = if k == 0 || k == n / 2 { edge } else { 2.0 };
                    (each / n as f64 * f((j * k % n) as f64 * std::f64::consts::TAU / n as f64)) as f32
                })
                .collect();
            let mut out = vec![0.0; ready_len(half, half)];
            ready(&m, half, 1, half, half, &mut out);
            out
        };
        Ok(Head { exit: w.linear(&format!("head.out.{i}"), d, n + 2)?, n, even: table(&f64::cos, 1.0), odd: table(&|a| -a.sin(), 0.0), window })
    }

    /// Les lignes de son, avant chevauchement.
    fn run(&self, pool: &Pool, x: &[f32], loudest: f32) -> Vec<f32> {
        let (n, half, t) = (self.n, self.n / 2 + 1, x.len() / self.exit.ins);
        let mut y = vec![];
        self.exit.quick(pool, x, &mut y);
        rows(pool, &mut y, n + 2, |_, r| {
            let (force, angle) = r.split_at_mut(half);
            for (f, a) in force.iter_mut().zip(angle) {
                let (s, c) = a.sin_cos();
                let e = f.min(loudest).exp();
                (*f, *a) = (e * c, e * s);
            }
        });
        let side = |at: usize| -> Vec<f32> { y.chunks_exact(n + 2).flat_map(|r| &r[at..at + half]).copied().collect() };
        let (mut p, mut q) = (vec![0.0; t * half], vec![0.0; t * half]);
        for (at, m, o) in [(0, &self.even, &mut p), (half, &self.odd, &mut q)] {
            let x = side(at);
            // Des groupes de lignes : une matrice rangée se lit entière.
            const LINES: usize = 12;
            let o = Out(o.as_mut_ptr());
            pool.run(t.div_ceil(LINES), |i| {
                let (from, many) = (i * LINES, LINES.min(t - i * LINES));
                // SAFETY: `many` lignes entières de chaque côté, propres à cette tâche ; AVX2 vérifié au chargement.
                unsafe { block(x[from * half..].as_ptr(), half, many, Right::Ready(m), half, 0..half, o.at(from * half), half) };
            });
        }
        let mut out = vec![0.0; t * n];
        rows(pool, &mut out, n, |i, o| {
            let (p, q) = (&p[i * half..][..half], &q[i * half..][..half]);
            for (j, (o, w)) in o.iter_mut().zip(&self.window).enumerate() {
                *o = w * if j < half { p[j] + q[j] } else { p[n - j] - q[n - j] };
            }
        });
        out
    }
}

impl Mouth {
    fn open(p: &Path) -> Result<Mouth, String> {
        let w = Weights::open(p)?;
        let int = |k: &str| w.int(&format!("mossdual_istft.{k}"));
        let ints = |k: &str| -> Vec<usize> { w.g.ints(&format!("mossdual_istft.{k}")).iter().filter_map(|v| usize::try_from(*v).ok()).collect() };
        let known = [("latent_dim", N), ("semantic_dim", SEM), ("sample_rate", RATE), ("frame_rate", PER_SECOND), ("head.hop", HOP), ("head.fir_kernel", TAPS), ("resample.orig", OLD), ("resample.new", NEW), ("resample.width", SIDE)];
        for (k, v) in known {
            if int(k)? != v {
                return Err(format!("{} : {k} vaut autre chose que {v}.", w.name));
            }
        }
        let [ins, outs, wide, heads, many, ff, context, step] = ["in_dim", "out_dim", "d_model", "n_head", "n_layer", "n_ff", "context", "patch"].map(|k| ints(&format!("stage.{k}")));
        if [&outs, &wide, &heads, &many, &ff, &context, &step].iter().any(|v| v.len() != ins.len()) || ins.is_empty() || step.iter().product::<usize>() * HOP != 2944 {
            return Err(format!("{} : les étages ne correspondent pas.", w.name));
        }
        let mut stages = vec![];
        for s in 0..ins.len() {
            let n = wide[s];
            let at = |k: &str| format!("stage.{s}.{k}");
            let mut blocks = vec![];
            for l in 0..many[s] {
                let at = |k: &str| at(&format!("l{l}.{k}"));
                blocks.push(Block {
                    norms: [pair(&w, &at("norm1"), n)?, pair(&w, &at("norm2"), n)?],
                    qkv: w.linear(&at("qkv"), n, 3 * n)?,
                    exit: w.linear(&at("wo"), n, n)?,
                    scales: [w.plain(&at("attn_scale"), &[n])?, w.plain(&at("ffn_scale"), &[n])?],
                    up: w.linear(&at("ffn1"), n, ff[s])?,
                    down: w.linear(&at("ffn2"), ff[s], n)?,
                });
            }
            let exit = if outs[s] > 0 { Some(w.linear(&at("out"), n, outs[s])?) } else { None };
            stages.push(Stage { enter: w.linear(&at("in"), ins[s], n)?, exit, blocks, heads: heads[s], context: context[s], step: step[s] });
        }
        let d = *wide.last().unwrap_or(&SEM);
        let sizes = ints("head.n_fft");
        let mut m = Mouth {
            codes: (0..CODES - 1).map(|c| w.plain(&format!("res.{c}.table"), &[N, WORDS])).collect::<Result<_, _>>()?,
            first: w.plain("sem.table", &[SEM, WORDS])?,
            first_shift: w.plain("sem.bias", &[SEM])?,
            first_blocks: (0..int("sem_head.depth")?).map(|b| Blend::open(&w, &format!("sem_head.{b}"), SEM, 2048)).collect::<Result<_, _>>()?,
            first_exit: w.linear("sem_head.out", SEM, N)?,
            shift: w.plain("res.bias", &[N])?,
            stages,
            blocks: (0..int("head.depth")?).map(|b| Blend::open(&w, &format!("head.{b}"), d, int("head.hidden")?)).collect::<Result<_, _>>()?,
            norm: pair(&w, "head.norm", d)?,
            heads: if sizes.len() == 2 { sizes.iter().enumerate().map(|(i, n)| Head::open(&w, i, *n, d)).collect::<Result<_, _>>()? } else { return Err(format!("{} : il faut deux têtes.", w.name)) },
            loudest: w.float("mossdual_istft.head.max_log_magnitude")?,
            mixer: w.plain("head.mixer.weight", &[TAPS, 2])?,
            kernel: w.plain("resample.kernel", &[2 * SIDE + OLD, NEW])?,
            gain: 10f32.powf(-w.float("mossdual_istft.headroom_db")? / 20.0),
        };
        m.lighten();
        Ok(m)
    }

    /// Les deux premiers étages n'ont qu'une ligne ou deux par image : lire leurs poids y coûte plus que le calcul.
    /// L'écart reste 34 dB sous le son.
    fn lighten(&mut self) {
        for s in self.stages.iter_mut().take(2) {
            light(&mut s.enter);
            s.exit.iter_mut().for_each(light);
            s.blocks.iter_mut().for_each(|b| [&mut b.qkv, &mut b.exit, &mut b.up, &mut b.down].into_iter().for_each(light));
        }
    }

    /// Change des images en son. Rend ce qui est définitif ; `last` rend aussi le reste.
    fn run(&self, pool: &Pool, f: &mut Flow, frames: &[[usize; CODES]], last: bool) -> Vec<f32> {
        if !frames.is_empty() {
            let x = self.shape(pool, f, frames);
            for (i, h) in self.heads.iter().enumerate() {
                if f.done == 0 {
                    f.skip[i] = h.n / 2;
                    f.dry[i] = vec![0.0; TAPS / 2];
                }
                let y = h.run(pool, &x, self.loudest);
                let (over, weight) = (&mut f.over[i], &mut f.weight[i]);
                for y in y.chunks_exact(h.n) {
                    over.resize(h.n, 0.0);
                    weight.resize(h.n, 0.0);
                    math::add(over, y);
                    math::add_mul(weight, &h.window, &h.window);
                    f.dry[i].extend(over.drain(..HOP).zip(weight.drain(..HOP)).map(|(v, w)| v / w).skip(f.skip[i]));
                    f.skip[i] = f.skip[i].saturating_sub(HOP);
                }
            }
            if f.done == 0 {
                f.wet = vec![0.0; SIDE];
            }
            f.done += frames.len();
        }
        if last && f.done > 0 {
            // Le bord droit complète la durée exacte, suivie du silence que lisent les deux filtres.
            for i in 0..2 {
                let (over, weight) = (std::mem::take(&mut f.over[i]), std::mem::take(&mut f.weight[i]));
                f.dry[i].extend(over.iter().zip(weight).map(|(v, w)| v / w).take(self.heads[i].n / 2));
                let len = f.dry[i].len() + TAPS / 2;
                f.dry[i].resize(len, 0.0);
            }
        }
        let many = f.dry[0].len().min(f.dry[1].len()).saturating_sub(TAPS - 1);
        for i in 0..many {
            let one = |c: usize| -> f32 { unsafe { dot_f32(self.mixer[c * TAPS..][..TAPS].as_ptr(), f.dry[c][i..][..TAPS].as_ptr(), TAPS) } };
            f.wet.push(one(0) + one(1));
        }
        f.dry.iter_mut().for_each(|d| drop(d.drain(..many)));
        let (wide, mut keep) = (2 * SIDE + OLD, usize::MAX);
        if last && f.done > 0 {
            let real = f.wet.len() - SIDE;
            keep = (real * NEW).div_ceil(OLD);
            f.wet.resize(f.wet.len() + wide, 0.0);
        }
        let mut out = vec![];
        let mut at = 0;
        while at + wide <= f.wet.len() {
            let x = &f.wet[at..][..wide];
            // SAFETY: `wide` valeurs de chaque côté ; AVX2 vérifié au chargement.
            out.extend(self.kernel.chunks_exact(wide).map(|k| unsafe { dot_f32(k.as_ptr(), x.as_ptr(), wide) }));
            at += OLD;
        }
        f.wet.drain(..at);
        out.truncate(keep);
        out.iter_mut().for_each(|v| *v = bend(*v * self.gain));
        out
    }

    /// Des codes aux seize lignes de spectre de chaque image.
    fn shape(&self, pool: &Pool, f: &mut Flow, frames: &[[usize; CODES]]) -> Vec<f32> {
        f.near.resize(self.first_blocks.len() + self.blocks.len(), vec![]);
        f.seen.resize_with(self.stages.iter().map(|s| s.blocks.len()).sum(), Default::default);
        let (mut a, mut b) = (vec![], vec![]);
        let mut x: Vec<f32> = frames.iter().flat_map(|r| self.first[r[0].min(WORDS - 1) * SEM..][..SEM].iter().zip(&self.first_shift).map(|(a, b)| a + b)).collect();
        let (first, near) = f.near.split_at_mut(self.first_blocks.len());
        self.first_blocks.iter().zip(first).for_each(|(l, p)| l.run(pool, &mut x, p, [&mut a, &mut b]));
        let mut y = vec![];
        self.first_exit.quick(pool, &x, &mut y);
        for (r, y) in frames.iter().zip(y.chunks_exact_mut(N)) {
            r[1..].iter().zip(&self.codes).for_each(|(c, t)| math::add(y, &t[(*c).min(WORDS - 1) * N..][..N]));
            math::add(y, &self.shift);
        }
        let (mut from, mut seen) = (f.done, f.seen.iter_mut());
        for s in &self.stages {
            s.enter.quick(pool, &y, &mut x);
            s.blocks.iter().zip(&mut seen).for_each(|(l, p)| l.run(pool, &mut x, from, s, p, [&mut a, &mut b]));
            let last = if let Some(e) = &s.exit { e.quick(pool, &x, &mut a); &a } else { &x };
            // Chaque ligne en donne `step`, une valeur sur `step` à chacune.
            y.clear();
            for r in last.chunks_exact(s.exit.as_ref().map_or(s.enter.outs, |e| e.outs)) {
                (0..s.step).for_each(|j| y.extend(r.iter().skip(j).step_by(s.step)));
            }
            from *= s.step;
        }
        self.blocks.iter().zip(near).for_each(|(l, p)| l.run(pool, &mut y, p, [&mut a, &mut b]));
        rows(pool, &mut y, self.norm[0].len(), |_, r| even_out(r, &self.norm, MOUTH_EPS));
        y
    }
}

/// Arrondit les pointes au-dessus de -1 dB au lieu de les couper.
fn bend(x: f32) -> f32 {
    const KNEE: f32 = 0.891_251;
    if x.abs() <= KNEE { x } else { x.signum() * (KNEE + (1.0 - KNEE) * ((x.abs() - KNEE) / (1.0 - KNEE)).tanh()) }
}

// ---------------------------------------------------------------- tout ensemble

pub struct Speaker {
    brain: Brain,
    mouth: Mouth,
    tints: Option<Tints>,
    pool: Pool,
}

/// Images rendues d'un coup : peu au début pour parler vite, puis de plus en plus pour calculer moins. Chaque morceau
/// n'est jamais plus long que ce qui a déjà été rendu : il se calcule pendant que le précédent s'écoute.
const FIRST: usize = 6;
const NEXT: usize = 30;

impl Speaker {
    pub fn open(brain: &Path, mouth: &Path, tints: Option<&Path>, threads: usize) -> Result<Speaker, String> {
        if cfg!(target_arch = "x86_64") && !crate::ear::cpu_ok() {
            return Err("Ce processeur n'a pas les instructions AVX2 dont la voix a besoin.".into());
        }
        Ok(Speaker { brain: Brain::open(brain)?, mouth: Mouth::open(mouth)?, tints: tints.map(Tints::open).transpose()?, pool: Pool::new(threads) })
    }

    /// Dit une phrase avec cette voix. `out` reçoit le son au fur et à mesure, sur un canal, et répond s'il faut continuer.
    pub fn say(&self, voice: &[f32], line: &Line, out: &mut dyn FnMut(&[f32]) -> bool) -> Result<(), String> {
        let mut flow = Flow::default();
        let mut done = 0;
        let mut skip = HUSH * 2940;
        let rows = self.write(voice, line, &mut |rows, end| {
            // Le code `c` d'une image est écrit `c` lignes plus loin.
            let ready = end.unwrap_or(usize::MAX).min(rows.len().saturating_sub(CODES - 1));
            if end.is_none() && ready < done + if done == 0 { FIRST + HUSH } else { (done - HUSH).clamp(FIRST, NEXT) } {
                return true;
            }
            let frames: Vec<[usize; CODES]> = (done..ready.max(done)).map(|f| std::array::from_fn(|c| rows[f + c][c])).collect();
            done = ready.max(done);
            let x = self.mouth.run(&self.pool, &mut flow, &frames, end.is_some());
            let cut = skip.min(x.len());
            skip -= cut;
            out(&x[cut..])
        })?;
        debug_assert!(rows.len() >= HUSH);
        Ok(())
    }

    /// Les codes d'une phrase, ligne par ligne, silence compris. `each` les voit après chaque ligne, puis avec le
    /// nombre d'images une fois la phrase finie.
    pub fn write(&self, voice: &[f32], line: &Line, each: &mut dyn FnMut(&[[usize; CODES]], Option<usize>) -> bool) -> Result<Vec<[usize; CODES]>, String> {
        if voice.len() != VOICE || line.text.trim().is_empty() {
            return Err("Il faut une voix et un texte.".into());
        }
        let (mut voice, mut course) = (voice.to_vec(), None);
        if !line.tints.is_empty() || !line.spans.is_empty() {
            let t = self.tints.as_ref().ok_or("Les émotions ne sont pas installées.")?;
            voice = t.voice(&voice, &line.tints)?;
            course = Some(Course::new(t, line)?);
        }
        let b = &self.brain;
        let mut r = Reading::default();
        let mut scores = b.read(&self.pool, &mut r, b.prompt(&self.pool, &voice, line), &[]);
        let mut dice = Dice { seed: line.seed, flat: line.flat, said: vec![VecDeque::new(); CODES] };
        let mut said: Vec<[usize; CODES]> = (0..HUSH).map(|r| b.quiet(r)).collect();
        // Une phrase normale prend une image par caractère ; bien plus long, le modèle s'est perdu.
        let most = HUSH + 60 + line.text.chars().count() * 5;
        let (mut end, mut left) = (None, 0);
        loop {
            let n = said.len();
            let row: [usize; CODES] = std::array::from_fn(|c| dice.draw(&scores[c * EACH..][..EACH], c));
            let row = std::array::from_fn(|c| if c > n { VOID } else { row[c] });
            dice.said(&row);
            said.push(row);
            if end.is_none() && let Some(c) = row.iter().rposition(|v| *v == STOP) {
                (end, left) = (Some(n.saturating_sub(c)), CODES + 1);
            }
            left -= usize::from(left > 0);
            if (end.is_some() && left == 0) || said.len() >= most {
                break;
            }
            if end.is_none() && !each(&said, None) {
                return Err(STOPPED.into());
            }
            let mut x = vec![];
            b.row(&row, NO_TEXT, &mut x);
            let tint = course.as_ref().map(|c| c.at(n + 1 - HUSH)).unwrap_or_default();
            let tint: Vec<(usize, &[f32])> = tint.iter().map(|(s, v)| (*s, &v[..])).collect();
            scores = b.read(&self.pool, &mut r, x, &tint);
        }
        let end = end.unwrap_or(said.len() - CODES + 1).min(said.len() - CODES + 1);
        if !each(&said, Some(end)) {
            return Err(STOPPED.into());
        }
        Ok(said)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Écart avec le programme d'origine : `VOIX_ESSAI` est un dossier avec les modèles et ses réponses.
    #[test]
    #[ignore]
    fn same_as_the_reference() {
        let d = std::path::PathBuf::from(std::env::var("VOIX_ESSAI").unwrap());
        let npy = |k: &str| -> Vec<f32> {
            let b = std::fs::read(d.join(k)).unwrap();
            b[10 + u16::from_le_bytes([b[8], b[9]]) as usize..].chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
        };
        let s = Speaker::open(&d.join("backbone-ptq.gguf"), &d.join("zac-keep2.gguf"), None, 4).unwrap();
        let line = Line { text: std::fs::read_to_string(d.join("court.txt")).unwrap(), ..Default::default() };
        let ids: Vec<Vec<usize>> = npy("ref-ids.npy").chunks_exact(11).map(|r| r.iter().map(|v| *v as usize).collect()).collect();
        let ours = s.brain.text.ids(&line.text);
        assert_eq!(ours, ids[4..4 + ours.len()].iter().map(|r| r[10]).collect::<Vec<_>>());
        let want = npy("ref-logits.npy");
        let voice = npy("voix/gaspard.embedding.npy");
        let mut r = Reading::default();
        let mut x = s.brain.prompt(&s.pool, &voice, &line);
        let first = x.len() / N;
        let (mut worst, mut sum, mut same) = (0f32, 0f64, 0);
        let steps = want.len() / (CODES * EACH);
        for (i, w) in want.chunks_exact(CODES * EACH).enumerate() {
            let y = s.brain.read(&s.pool, &mut r, std::mem::take(&mut x), &[]);
            let gap = y.iter().zip(w).enumerate().filter(|(j, _)| j % EACH != VOID).map(|(_, (a, b))| (a - b).abs());
            worst = gap.clone().fold(worst, f32::max);
            sum += gap.map(f64::from).sum::<f64>();
            let top = |v: &[f32]| v[..VOID].iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap().0;
            same += y.chunks_exact(EACH).zip(w.chunks_exact(EACH)).filter(|(a, b)| top(a) == top(b)).count();
            if let Some(n) = ids.get(first + i) {
                s.brain.row(&n[..10], n[10], &mut x);
            }
        }
        println!("scores : écart moyen {:.4}, au pire {worst:.3}, même premier choix {same}/{}", sum / want.len() as f64, steps * CODES);

        let codes: Vec<[usize; CODES]> = npy("ref.npy").chunks_exact(CODES).map(|r| std::array::from_fn(|c| r[c] as usize)).collect();
        let frames: Vec<[usize; CODES]> = (0..144).map(|f| std::array::from_fn(|c| codes[f + c][c])).collect();
        for cut in [144, 7, 15, 30] {
            let (mut f, mut y) = (Flow::default(), vec![]);
            let t0 = std::time::Instant::now();
            for (i, c) in frames.chunks(cut).enumerate() {
                y.extend(s.mouth.run(&s.pool, &mut f, c, (i + 1) * cut >= frames.len()));
            }
            let took = t0.elapsed().as_secs_f32();
            let b = std::fs::read(d.join("ref.npy.wav")).unwrap();
            let w: Vec<f32> = b[44..].chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect();
            let rms = |f: &dyn Fn(usize) -> f32, n: usize| ((0..n).map(|i| f64::from(f(i)).powi(2)).sum::<f64>() / n as f64).sqrt();
            let y = &y[HUSH * 2940..];
            println!("son par {cut} : {} et {} valeurs, écart {:.5} pour un son de {:.4}, {took:.2} s", y.len(), w.len(), rms(&|i| y[i] - w[i], y.len().min(w.len())), rms(&|i| w[i], w.len()));
        }
    }
}
