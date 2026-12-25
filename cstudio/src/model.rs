//! Le modèle : attention, mémoire de conversation, et l'enchaînement des couches.

use crate::experts::{Experts, Need};
use crate::gguf::Gguf;
use crate::math::*;
use crate::os::{Direct, PAGE, Region};
use crate::pool::{Out, Pool};
use crate::quant::{Input, Ty, axpy_f16, decode, dot_f16, to_f16};
use std::path::Path;
use std::sync::Arc;

pub struct Config {
    pub arch: String,
    pub layers: usize,
    pub dim: usize,
    pub heads: usize,
    pub kv_heads: usize,
    pub head_dim: usize,
    pub vocab: usize,
    pub experts: usize,
    pub active: usize,
    pub ff: usize,
    pub ctx: usize,
    eps: f32,
    rope: Vec<f32>,
    /// Llama tourne les valeurs par paires voisines, Qwen par moitiés.
    pairs: bool,
}

pub const ARCHS: &[&str] = &["qwen3moe", "qwen3", "qwen2", "llama"];

impl Config {
    pub fn new(g: &Gguf) -> Result<Config, String> {
        let arch = g.arch().to_owned();
        if !ARCHS.contains(&arch.as_str()) {
            return Err(format!("architecture « {arch} » non gérée par le moteur CStudio"));
        }
        let need = |k: &str| g.a(k).filter(|v| *v > 0).map(|v| v as usize).ok_or(format!("métadonnée absente : {k}"));
        let (dim, heads) = (need("embedding_length")?, need("attention.head_count")?);
        let head_dim = g.a("attention.key_length").map_or(dim / heads, |v| v as usize);
        let experts = g.a("expert_count").unwrap_or(0) as usize;
        if g.str(&format!("{arch}.rope.scaling.type")).is_some_and(|t| t != "none") || g.tensors.contains_key("rope_freqs.weight") {
            return Err("extension de contexte (rope scaling) non gérée par le moteur CStudio".into());
        }
        let kv_heads = g.a("attention.head_count_kv").map_or(heads, |v| v as usize);
        let active = g.a("expert_used_count").unwrap_or(0) as usize;
        let sane = dim <= 1 << 16
            && heads <= 1024
            && (1..=heads).contains(&kv_heads)
            && heads % kv_heads == 0
            && (2..=4096).contains(&head_dim)
            && head_dim % 2 == 0
            && need("block_count")? <= 1024
            && (experts == 0 || experts <= 4096 && (1..=experts).contains(&active));
        if !sane {
            return Err("configuration du modèle incohérente".into());
        }
        let base = g.af("rope.freq_base").unwrap_or(10000.0);
        Ok(Config {
            layers: need("block_count")?,
            kv_heads,
            vocab: g.tensors.get("token_embd.weight").and_then(|t| t.dims.get(1).copied()).ok_or("plongements absents")?,
            active,
            ff: g.a(if experts > 0 { "expert_feed_forward_length" } else { "feed_forward_length" }).unwrap_or(0) as usize,
            ctx: need("context_length")?,
            eps: g.af("attention.layer_norm_rms_epsilon").unwrap_or(1e-6),
            rope: (0..head_dim / 2).map(|i| base.powf(-2.0 * i as f32 / head_dim as f32)).collect(),
            pairs: arch == "llama",
            arch,
            dim,
            heads,
            head_dim,
            experts,
        })
    }
    /// Octets de mémoire de conversation par token.
    pub fn kv_bytes(&self) -> usize {
        self.layers * self.kv_heads * self.head_dim * 2 * 2
    }
}

/// Un poids gardé en mémoire en permanence.
struct Dense {
    data: Arc<Region>,
    at: usize,
    ty: Ty,
    ins: usize,
    outs: usize,
}
impl Dense {
    fn mat(&self) -> Mat {
        Mat { p: self.data[self.at..].as_ptr(), ty: self.ty, ins: self.ins, outs: self.outs }
    }
    fn floats(&self) -> Vec<f32> {
        let n = self.ins * self.outs;
        let mut v = vec![0.0; n];
        decode(self.ty, &self.data[self.at..][..self.ty.row_bytes(n)], &mut v);
        v
    }
}

struct Layer {
    attn_norm: Vec<f32>,
    ffn_norm: Vec<f32>,
    q: Dense,
    k: Dense,
    v: Dense,
    o: Dense,
    bias: Option<[Vec<f32>; 3]>,
    qk_norm: Option<[Vec<f32>; 2]>,
    ffn: Ffn,
}
enum Ffn {
    Dense { gate: Dense, up: Dense, down: Dense },
    Moe { router: Dense },
}

/// Positions par morceau de mémoire de conversation ; un morceau n'est réservé que lorsqu'il sert.
const SEG: usize = 512;

pub struct Model {
    pub cfg: Config,
    embed: Dense,
    out_norm: Vec<f32>,
    output: Option<Dense>,
    layers: Vec<Layer>,
    pub experts: Option<Experts>,
    kv: Vec<Region>,
    pub pool: Pool,
    tmp: Vec<Input>,
}

/// Lit un morceau de fichier de taille et de position quelconques dans une zone alignée.
pub fn read_block(f: &Direct, at: u64, len: usize) -> Result<(Region, usize), String> {
    let skip = (at % PAGE as u64) as usize;
    let mut r = Region::new(skip + len).ok_or("mémoire insuffisante")?;
    let n = f.read(at - skip as u64, &mut r).map_err(|e| e.to_string())?;
    if n < skip + len { Err("fichier du modèle incomplet".into()) } else { Ok((r, skip)) }
}

impl Model {
    /// `g` décrit le modèle ; `experts` est fourni pour les MoE, dont les poids vivent ailleurs.
    pub fn load(g: &Gguf, files: &[&Path], experts: Option<Experts>, threads: usize) -> Result<Model, String> {
        if !is_x86_feature_detected!("avx2") || !is_x86_feature_detected!("fma") || !is_x86_feature_detected!("f16c") {
            return Err("ce processeur est trop ancien pour le moteur CStudio (AVX2 absent)".into());
        }
        let cfg = Config::new(g)?;
        let direct = files.iter().map(|p| Direct::open(p).map_err(|e| format!("{} : {e}", p.display()))).collect::<Result<Vec<_>, _>>()?;
        let get = |n: &str| -> Result<Option<Dense>, String> {
            let Some(t) = g.tensors.get(n) else { return Ok(None) };
            let ty = t.ty().ok_or_else(|| format!("format de poids {} non géré ({n})", t.raw))?;
            let ins = t.dims[0];
            if ins % ty.block().0 != 0 {
                return Err(format!("dimensions inattendues : {n}"));
            }
            let (r, at) = read_block(&direct[t.file], t.offset, ty.row_bytes(t.len()))?;
            Ok(Some(Dense { data: Arc::new(r), at, ty, ins, outs: t.len() / ins }))
        };
        let shape = |d: Dense, ins: usize, outs: usize, n: &str| {
            if (d.ins, d.outs) == (ins, outs) { Ok(d) } else { Err(format!("dimensions inattendues : {n}")) }
        };
        let mut layers = vec![];
        for i in 0..cfg.layers {
            let n = |s: &str| format!("blk.{i}.{s}");
            let mat = |s: &str, ins, outs| shape(get(&n(s))?.ok_or(format!("poids absent : {}", n(s)))?, ins, outs, s);
            let vec = |s: &str, len| mat(s, len, 1).map(|d| d.floats());
            let (d, h) = (cfg.dim, cfg.head_dim);
            layers.push(Layer {
                attn_norm: vec("attn_norm.weight", d)?,
                ffn_norm: vec("ffn_norm.weight", d)?,
                q: mat("attn_q.weight", d, cfg.heads * h)?,
                k: mat("attn_k.weight", d, cfg.kv_heads * h)?,
                v: mat("attn_v.weight", d, cfg.kv_heads * h)?,
                o: mat("attn_output.weight", cfg.heads * h, d)?,
                bias: if g.tensors.contains_key(&n("attn_q.bias")) {
                    Some([vec("attn_q.bias", cfg.heads * h)?, vec("attn_k.bias", cfg.kv_heads * h)?, vec("attn_v.bias", cfg.kv_heads * h)?])
                } else {
                    None
                },
                qk_norm: if g.tensors.contains_key(&n("attn_q_norm.weight")) {
                    Some([vec("attn_q_norm.weight", h)?, vec("attn_k_norm.weight", h)?])
                } else {
                    None
                },
                ffn: if g.tensors.contains_key(&n("ffn_gate_inp.weight")) {
                    Ffn::Moe { router: mat("ffn_gate_inp.weight", d, cfg.experts)? }
                } else {
                    Ffn::Dense { gate: mat("ffn_gate.weight", d, cfg.ff)?, up: mat("ffn_up.weight", d, cfg.ff)?, down: mat("ffn_down.weight", cfg.ff, d)? }
                },
            });
        }
        if experts.is_none() && layers.iter().any(|l| matches!(l.ffn, Ffn::Moe { .. })) {
            return Err("ce modèle à experts doit d'abord être préparé".into());
        }
        Ok(Model {
            embed: shape(get("token_embd.weight")?.ok_or("plongements absents")?, cfg.dim, cfg.vocab, "token_embd")?,
            out_norm: shape(get("output_norm.weight")?.ok_or("norme de sortie absente")?, cfg.dim, 1, "output_norm")?.floats(),
            output: get("output.weight")?.map(|d| shape(d, cfg.dim, cfg.vocab, "output")).transpose()?,
            layers,
            experts,
            kv: vec![],
            pool: Pool::new(threads),
            tmp: vec![],
            cfg,
        })
    }

    /// Octets toujours en mémoire, conversation comprise.
    pub fn resident(&self) -> u64 {
        let d = |d: &Dense| d.data.len() as u64;
        let l: u64 = self
            .layers
            .iter()
            .map(|l| {
                d(&l.q) + d(&l.k) + d(&l.v) + d(&l.o)
                    + match &l.ffn {
                        Ffn::Dense { gate, up, down } => d(gate) + d(up) + d(down),
                        Ffn::Moe { router } => d(router),
                    }
            })
            .sum();
        l + d(&self.embed) + self.output.as_ref().map_or(0, d) + self.kv.iter().map(|r| r.len() as u64).sum::<u64>()
    }

    /// Rend les morceaux de conversation au-delà de `len` tokens.
    pub fn trim(&mut self, len: usize) {
        self.kv.truncate(len.div_ceil(SEG));
    }

    /// Adresse des clés (`which` = 0) ou valeurs (1) d'une tête, au début d'un morceau.
    fn kv_at(&self, seg: usize, layer: usize, head: usize, which: usize) -> *mut u16 {
        let h = SEG * self.cfg.head_dim;
        // SAFETY: indices bornés par la configuration ; le morceau est dimensionné pour toutes les couches.
        unsafe { self.kv[seg].ptr().cast::<u16>().add(((layer * 2 + which) * self.cfg.kv_heads + head) * h) }
    }

    /// Avance de `tokens.len()` positions à partir de `pos`. Rend les scores des `last` derniers tokens.
    pub fn forward(&mut self, tokens: &[u32], pos: usize, need: Need, last: usize) -> Result<Vec<f32>, String> {
        let (t, d) = (tokens.len(), self.cfg.dim);
        while self.kv.len() * SEG < pos + t {
            self.kv.push(Region::new(self.cfg.kv_bytes() * SEG).ok_or("mémoire insuffisante pour la conversation")?);
        }
        let mut x = vec![0f32; t * d];
        let rb = self.embed.ty.row_bytes(d);
        for (o, &id) in x.chunks_exact_mut(d).zip(tokens) {
            if id as usize >= self.embed.outs {
                return Err("token hors du vocabulaire".into());
            }
            decode(self.embed.ty, &self.embed.data[self.embed.at + id as usize * rb..][..rb], o);
        }
        let mut n = vec![0f32; t * d];
        let mut y = vec![0f32; t * d];
        for i in 0..self.layers.len() {
            let eps = self.cfg.eps;
            for (o, v) in n.chunks_exact_mut(d).zip(x.chunks_exact(d)) {
                rms_norm(v, &self.layers[i].attn_norm, eps, o);
            }
            self.attention(i, &n, pos, &mut y);
            add(&mut x, &y);
            for (o, v) in n.chunks_exact_mut(d).zip(x.chunks_exact(d)) {
                rms_norm(v, &self.layers[i].ffn_norm, eps, o);
            }
            match &self.layers[i].ffn {
                Ffn::Dense { gate, up, down } => {
                    let mut a = vec![0f32; t * self.cfg.ff];
                    let mut b = vec![0f32; t * self.cfg.ff];
                    mul(&self.pool, &gate.mat(), &n, &mut a, &mut self.tmp);
                    mul(&self.pool, &up.mat(), &n, &mut b, &mut self.tmp);
                    silu_mul(&mut a, &b);
                    mul(&self.pool, &down.mat(), &a, &mut y, &mut self.tmp);
                }
                Ffn::Moe { router } => {
                    let e = self.cfg.experts;
                    let mut r = vec![0f32; t * e];
                    mul(&self.pool, &router.mat(), &n, &mut r, &mut self.tmp);
                    r.chunks_exact_mut(e).for_each(softmax);
                    let ex = self.experts.as_mut().unwrap();
                    // Ce que la couche suivante demandera se devine déjà : son aiguillage, appliqué à l'état actuel.
                    if let (Some(Layer { ffn: Ffn::Moe { router }, ffn_norm, .. }), true) = (self.layers.get(i + 1), need != Need::Memory) {
                        let (mut g, mut m) = (vec![0f32; t * e], vec![0f32; t * d]);
                        for (o, v) in m.chunks_exact_mut(d).zip(x.chunks_exact(d)) {
                            rms_norm(v, ffn_norm, eps, o);
                        }
                        mul(&self.pool, &router.mat(), &m, &mut g, &mut self.tmp);
                        g.chunks_exact_mut(e).for_each(softmax);
                        ex.ahead(i + 1, &g, need)?;
                    }
                    ex.run(&self.pool, i, &n, &r, need, &mut y)?;
                }
            }
            add(&mut x, &y);
        }
        let last = last.min(t);
        let mut out = vec![0f32; last * self.cfg.vocab];
        if last > 0 {
            let mut h = vec![0f32; last * d];
            for (o, v) in h.chunks_exact_mut(d).zip(x[(t - last) * d..].chunks_exact(d)) {
                rms_norm(v, &self.out_norm, self.cfg.eps, o);
            }
            mul(&self.pool, &self.output.as_ref().unwrap_or(&self.embed).mat(), &h, &mut out, &mut self.tmp);
        }
        Ok(out)
    }

    fn rotate(&self, v: &mut [f32], pos: usize) {
        let h = v.len() / 2;
        for (i, f) in self.cfg.rope.iter().enumerate() {
            let (s, c) = (pos as f32 * f).sin_cos();
            let (a, b) = if self.cfg.pairs { (2 * i, 2 * i + 1) } else { (i, i + h) };
            (v[a], v[b]) = (v[a] * c - v[b] * s, v[a] * s + v[b] * c);
        }
    }

    fn attention(&mut self, l: usize, x: &[f32], pos: usize, out: &mut [f32]) {
        let (hd, nh, nk) = (self.cfg.head_dim, self.cfg.heads, self.cfg.kv_heads);
        let t = x.len() / self.cfg.dim;
        let (mut q, mut k, mut v) = (vec![0f32; t * nh * hd], vec![0f32; t * nk * hd], vec![0f32; t * nk * hd]);
        let mut tmp = std::mem::take(&mut self.tmp);
        let layer = &self.layers[l];
        mul(&self.pool, &layer.q.mat(), x, &mut q, &mut tmp);
        mul(&self.pool, &layer.k.mat(), x, &mut k, &mut tmp);
        mul(&self.pool, &layer.v.mat(), x, &mut v, &mut tmp);
        if let Some(b) = &layer.bias {
            for (m, b) in [&mut q, &mut k, &mut v].into_iter().zip(b) {
                m.chunks_exact_mut(b.len()).for_each(|r| add(r, b));
            }
        }
        let me = &*self;
        let (qp, kp, vp) = (Out(q.as_mut_ptr()), Out(k.as_mut_ptr()), &v);
        self.pool.run(t, |i| {
            let mut n = vec![0f32; hd];
            // SAFETY: chaque fil traite sa position ; les zones sont disjointes.
            unsafe {
                for h in 0..nh {
                    let r = qp.slice((i * nh + h) * hd, hd);
                    if let Some(g) = &layer.qk_norm {
                        rms_norm(r, &g[0], me.cfg.eps, &mut n);
                        r.copy_from_slice(&n);
                    }
                    me.rotate(r, pos + i);
                }
                for h in 0..nk {
                    let r = kp.slice((i * nk + h) * hd, hd);
                    if let Some(g) = &layer.qk_norm {
                        rms_norm(r, &g[1], me.cfg.eps, &mut n);
                        r.copy_from_slice(&n);
                    }
                    me.rotate(r, pos + i);
                    let (s, p) = ((pos + i) / SEG, (pos + i) % SEG * hd);
                    to_f16(r, me.kv_at(s, l, h, 0).add(p));
                    to_f16(&vp[(i * nk + h) * hd..][..hd], me.kv_at(s, l, h, 1).add(p));
                }
            }
        });
        let mut mixed = vec![0f32; t * nh * hd];
        let mp = Out(mixed.as_mut_ptr());
        let q = &q;
        self.pool.run(t * nh, |j| {
            let (i, h) = (j / nh, j % nh);
            let len = pos + i + 1;
            let kh = h * nk / nh;
            let qv = &q[j * hd..][..hd];
            let scale = 1.0 / (hd as f32).sqrt();
            let mut w = vec![0f32; len];
            // SAFETY: positions < len déjà écrites ; la sortie est propre à ce fil.
            unsafe {
                for (s, w) in w.chunks_mut(SEG).enumerate() {
                    let base = me.kv_at(s, l, kh, 0);
                    for (p, w) in w.iter_mut().enumerate() {
                        *w = dot_f16(base.add(p * hd), qv.as_ptr(), hd) * scale;
                    }
                }
                softmax(&mut w);
                let o = mp.slice(j * hd, hd);
                for (s, w) in w.chunks(SEG).enumerate() {
                    let base = me.kv_at(s, l, kh, 1);
                    for (p, w) in w.iter().enumerate() {
                        if *w > 1e-7 {
                            axpy_f16(o, *w, base.add(p * hd));
                        }
                    }
                }
            }
        });
        mul(&self.pool, &layer.o.mat(), &mixed, out, &mut tmp);
        self.tmp = tmp;
    }
}
