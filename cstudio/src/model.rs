//! Le modèle : attention, mémoire de conversation, et l'enchaînement des couches.

use crate::delta::{Delta, State};
use crate::experts::{Act, Experts, Need};
use crate::gguf::{Gguf, Val};
use crate::math::*;
use crate::os::{Direct, PAGE, Region};
use crate::pool::{Out, Pool};
use crate::quant::{Input, Ty, axpy_f16, decode, dot_f16, to_f16};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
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
    /// Ampleur donnée aux clés et aux questions par l'extension de contexte YaRN.
    gain: f32,
    /// Une couche sur deux ne regarde que ce nombre de tokens en arrière ; 0 : aucune.
    window: usize,
    pub act: Act,
    /// Une couche sur ce nombre relit toute la conversation, les autres tiennent un état récurrent ; 1 : toutes.
    every: usize,
    /// Une couche de prédiction suit celles du modèle.
    next: bool,
}

/// Un modèle à trois valeurs que ce moteur sait lire. Rend le numéro de son format.
pub fn ternary(g: &Gguf) -> Option<u32> {
    let raw = g.tensors.get("token_embd.weight")?.raw;
    (TERNARY.contains(&raw) && Config::new(g).is_ok()).then_some(raw)
}

pub const ARCHS: &[&str] = &["qwen3moe", "qwen3", "qwen2", "llama", "gpt-oss", "qwen35"];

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
        let yarn = g.str(&format!("{arch}.rope.scaling.type")) == Some("yarn");
        if !yarn && g.str(&format!("{arch}.rope.scaling.type")).is_some_and(|t| t != "none") || g.tensors.contains_key("rope_freqs.weight") {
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
        // Qwen 3.5 ne tourne que le premier quart de chaque tête.
        let turned = g.a("rope.dimension_count").map_or(head_dim, |v| v as usize);
        if turned == 0 || turned > head_dim || turned % 2 != 0 {
            return Err("configuration du modèle incohérente".into());
        }
        let turned = if arch == "qwen35" { turned } else { head_dim };
        let mut rope: Vec<f32> = (0..turned / 2).map(|i| base.powf(-2.0 * i as f32 / turned as f32)).collect();
        let every = if arch == "qwen35" { g.a("full_attention_interval").unwrap_or(4).clamp(1, 1024) as usize } else { 1 };
        // Comptée parmi les couches quand elle est dans le même fichier, pas quand elle vient d'un fichier à part.
        let blocks = need("block_count")?;
        let next = arch == "qwen35" && g.a("nextn_predict_layers") == Some(1);
        let joined = |i: usize| next && g.tensors.contains_key(&format!("blk.{i}.nextn.eh_proj.weight"));
        let layers = if joined(blocks - 1) { blocks - 1 } else { blocks };
        let next = joined(layers);
        if !next && g.a("nextn_predict_layers").is_some_and(|n| n > 0) {
            return Err("couches de prédiction (MTP) d'une forme non gérée par le moteur CStudio".into());
        }
        let mut gain = 1.0;
        if yarn {
            // Les fréquences rapides restent, les lentes sont étirées, avec une rampe entre les deux.
            let f = |k: &str, d: f32| g.af(&format!("rope.scaling.{k}")).filter(|v| *v > 0.0).unwrap_or(d);
            if g.af("rope.scaling.yarn_log_multiplier").is_some_and(|v| v != 0.0) {
                return Err("variante de YaRN non gérée par le moteur CStudio".into());
            }
            let factor = f("factor", 1.0);
            let orig = f("original_context_length", 4096.0);
            let dim = |turns: f32| head_dim as f32 * (orig / (turns * std::f32::consts::TAU)).ln() / (2.0 * base.ln());
            let low = dim(f("yarn_beta_fast", 32.0)).floor().max(0.0);
            let high = dim(f("yarn_beta_slow", 1.0)).ceil().min(head_dim as f32 - 1.0);
            for (i, r) in rope.iter_mut().enumerate() {
                let keep = 1.0 - ((i as f32 - low) / (high - low).max(0.001)).clamp(0.0, 1.0);
                *r *= (1.0 - keep) / factor + keep;
            }
            gain = if factor > 1.0 { 1.0 + 0.1 * factor.ln() } else { 1.0 };
        }
        Ok(Config {
            layers,
            next,
            kv_heads,
            vocab: g.tensors.get("token_embd.weight").and_then(|t| t.dims.get(1).copied()).ok_or("plongements absents")?,
            active,
            ff: g.a(if experts > 0 { "expert_feed_forward_length" } else { "feed_forward_length" }).unwrap_or(0) as usize,
            ctx: need("context_length")?,
            eps: g.af("attention.layer_norm_rms_epsilon").unwrap_or(1e-6),
            rope,
            gain,
            pairs: arch == "llama",
            window: if arch == "gpt-oss" { need("attention.sliding_window")? } else { 0 },
            act: if arch == "gpt-oss" { Act::Oai } else { Act::Silu },
            every,
            arch,
            dim,
            heads,
            head_dim,
            experts,
        })
    }
    /// Octets de mémoire de conversation par token.
    pub fn kv_bytes(&self) -> usize {
        (self.layers / self.every + self.next as usize) * self.kv_heads * self.head_dim * 2 * 2
    }
    /// Cette couche tient-elle un état récurrent ?
    fn recurrent(&self, layer: usize) -> bool {
        layer < self.layers && (layer + 1) % self.every != 0
    }
}

/// Un poids gardé en mémoire en permanence.
struct Dense {
    data: Arc<Region>,
    at: usize,
    ty: Ty,
    ins: usize,
    outs: usize,
    /// Poids écrits dans une base tournée : l'entrée doit l'être aussi.
    turned: bool,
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

/// Rotation de Hadamard repliée dans les poids à trois valeurs : elle étale l'information sur toutes les positions,
/// et rend l'arrondi à trois valeurs supportable.
struct Turn {
    signs: HashMap<usize, Vec<f32>>,
}
impl Turn {
    fn apply(&self, x: &[f32], width: usize) -> Vec<f32> {
        let s = &self.signs[&width];
        let mut y: Vec<f32> = x.chunks_exact(width).flat_map(|x| x.iter().zip(s).map(|(a, b)| a * b)).collect();
        crate::tern::hadamard(&mut y);
        y
    }
    fn undo(&self, x: &mut [f32]) {
        let s = &self.signs[&x.len()];
        crate::tern::hadamard(x);
        x.iter_mut().zip(s).for_each(|(a, b)| *a *= b);
    }
}

struct Layer {
    attn_norm: Vec<f32>,
    ffn_norm: Vec<f32>,
    mix: Mix,
    ffn: Ffn,
}
enum Mix {
    Attn(Attn),
    Delta(Box<Linear>),
}
/// Tête de prédiction livrée avec certains modèles (« MTP ») : une seule couche, qui devine le token d'après.
/// Elle est rangée après les couches du modèle, avec sa propre mémoire de conversation.
struct Next {
    join: Dense,
    word_norm: Vec<f32>,
    state_norm: Vec<f32>,
    norm: Vec<f32>,
    /// Tokens lus par le modèle depuis la position `first`, et son état après chacun.
    words: Vec<u32>,
    hidden: Vec<f32>,
    first: usize,
    /// État juste avant `first`.
    before: Vec<f32>,
    /// Positions déjà lues par la tête avec le véritable état du modèle.
    seen: usize,
}
struct Linear {
    qkv: Dense,
    gate: Dense,
    alpha: Dense,
    beta: Dense,
    o: Dense,
    core: Delta,
}
struct Attn {
    /// Rang parmi les couches qui gardent la conversation.
    slot: usize,
    /// `q` porte aussi, pour chaque tête, une porte sur sa réponse.
    gated: bool,
    q: Dense,
    k: Dense,
    v: Dense,
    o: Dense,
    bias: Option<[Vec<f32>; 3]>,
    out_bias: Option<Vec<f32>>,
    /// Score fixe par tête, qui absorbe l'attention que rien ne mérite.
    sinks: Option<Vec<f32>>,
    qk_norm: Option<[Vec<f32>; 2]>,
}
enum Ffn {
    Dense { gate: Dense, up: Dense, down: Dense },
    Moe { router: Dense, bias: Option<Vec<f32>> },
}

/// Plongements : lus ligne par ligne sur le disque quand rien d'autre n'a besoin de toute la table.
enum Embed {
    Memory(Dense),
    /// Table tournée, coupée en deux : `a` porte un quart de chaque bloc de 512, `b` le reste. La rotation étale
    /// l'information partout, si bien que `a` seule suffit à trouver les tokens qui méritent un calcul complet.
    Split { a: Dense, b: Dense },
    Disk { file: Direct, at: u64, ty: Ty, outs: usize },
}

/// Positions par morceau de mémoire de conversation ; un morceau n'est réservé que lorsqu'il sert.
const SEG: usize = 512;

pub struct Model {
    pub cfg: Config,
    embed: Embed,
    out_norm: Vec<f32>,
    output: Option<Dense>,
    layers: Vec<Layer>,
    pub experts: Option<Experts>,
    kv: Vec<Region>,
    turn: Option<Turn>,
    /// États des couches récurrentes, après `at` tokens.
    states: Vec<State>,
    at: usize,
    /// États gardés à des positions passées, pour reprendre une discussion sans tout relire.
    marks: Vec<(usize, Vec<State>)>,
    next: Option<Next>,
    pub pool: Pool,
    /// Ne noter exactement que les meilleurs tokens : plus rapide, et sans effet sur un tirage parmi les premiers.
    pub quick: bool,
    tmp: Vec<Input>,
}

/// Scores bruts de l'aiguillage vers la part de chaque expert.
fn scores(r: &mut [f32], n: usize, bias: &Option<Vec<f32>>) {
    r.chunks_exact_mut(n).for_each(|r| {
        if let Some(b) = bias {
            add(r, b);
        }
        softmax(r);
    });
}

/// Une matrice `Q8_0` ramenée à `Q4_0`. Les autres formats restent tels quels.
fn lighter(pool: &Pool, m: Dense) -> Result<Dense, String> {
    if m.ty != Ty::Q8_0 {
        return Ok(m);
    }
    let blocks = m.ins * m.outs / 32;
    let mut out = Region::new(blocks * 18).ok_or("mémoire insuffisante")?;
    let n = 4096;
    let to = Out(out.as_mut_ptr());
    let one = |o: &mut [u8], b: &[u8]| {
        let v = |i: usize| b[2 + i] as i8 as f32;
        let top = (0..32).map(v).fold(0f32, |a, x| if x.abs() > a.abs() { x } else { a });
        let step = top / -8.0;
        let mut scale = [0f32; 8];
        scale[0] = step * crate::quant::f16_to_f32(u16::from_le_bytes([b[0], b[1]]));
        let mut half = [0u16; 8];
        // SAFETY: 8 valeurs lues, 8 écrites.
        unsafe { to_f16(&scale, half.as_mut_ptr()) };
        o[..2].copy_from_slice(&half[0].to_le_bytes());
        let q = |i: usize| if step == 0.0 { 8 } else { (v(i) / step + 8.5).min(15.0) as u8 };
        for i in 0..16 {
            o[2 + i] = q(i) | q(i + 16) << 4;
        }
    };
    pool.run(blocks.div_ceil(n), |c| {
        let r = c * n..((c + 1) * n).min(blocks);
        // SAFETY: chaque tâche a ses blocs.
        let o = unsafe { to.slice(r.start * 18, r.len() * 18) };
        o.chunks_exact_mut(18).zip(m.data[m.at + r.start * 34..].chunks_exact(34)).for_each(|(o, b)| one(o, b));
    });
    Ok(Dense { data: Arc::new(out), at: 0, ty: Ty::Q4_0, ..m })
}

/// Tokens notés exactement après le premier tri de la table.
const SHORTLIST: usize = 1024;
const TURN: usize = 512;

/// Les colonnes de chaque moitié de la table coupée.
fn split(x: &[f32]) -> (Vec<f32>, Vec<f32>) {
    let q = TURN / 4;
    (x.chunks_exact(TURN).flat_map(|c| &c[..q]).copied().collect(), x.chunks_exact(TURN).flat_map(|c| &c[q..]).copied().collect())
}

/// Numéro GGUF du format à trois valeurs (Q2_0).
const TERNARY: [u32; 2] = [42, 142];

/// L'entrée telle que ces poids l'attendent.
fn turned<'a>(turn: &Option<Turn>, w: &Dense, x: &'a [f32]) -> Cow<'a, [f32]> {
    match turn {
        Some(t) if w.turned => Cow::Owned(t.apply(x, w.ins)),
        _ => Cow::Borrowed(x),
    }
}

/// Deux matrices pour la même entrée, ensemble si leurs formats le permettent.
fn pair(pool: &Pool, [a, b]: [&Dense; 2], x: &[f32], [p, q]: [&mut [f32]; 2], tmp: &mut Vec<Input>) {
    if a.ty == b.ty {
        mul_all(pool, &[a.mat(), b.mat()], x, &mut [p, q], tmp);
    } else {
        mul(pool, &a.mat(), x, p, tmp);
        mul(pool, &b.mat(), x, q, tmp);
    }
}

/// La rotation décrite par le fichier, et les poids qu'elle concerne.
fn turn(g: &Gguf) -> Result<(Option<Turn>, HashSet<String>), String> {
    let k = |s: &str| format!("prism.hadamard.{s}");
    let Some(block) = g.int(&k("block_size")) else { return Ok((None, HashSet::new())) };
    let yes = |s: &str| matches!(g.meta.get(&k(s)), Some(Val::Bool(true)));
    let known = block == 512
        && g.str(&k("transform")) == Some("normalized-sylvester-walsh-hadamard")
        && g.str(&k("axis")) == Some("input-last-dimension")
        && g.str(&k("sign_mode")) == Some("explicit")
        && g.strs(&k("inverse_weight_names")) == ["token_embd.weight"]
        && yes("tied_output")
        && g.arch() == "qwen35";
    let (widths, values) = (g.ints(&k("sign_widths")), g.ints(&k("sign_values")));
    let sane = widths.iter().all(|w| (1..=1 << 16).contains(w) && w % 512 == 0) && widths.iter().sum::<i64>() == values.len() as i64 && values.iter().all(|v| v.abs() == 1);
    if !known || !sane {
        return Err("rotation des poids non gérée par le moteur CStudio".into());
    }
    let mut at = 0;
    let signs: HashMap<usize, Vec<f32>> = widths
        .iter()
        .map(|&w| {
            at += w as usize;
            (w as usize, values[at - w as usize..at].iter().map(|v| *v as f32).collect())
        })
        .collect();
    // La table des mots sert aussi de sortie.
    let names: HashSet<String> = g.strs(&k("weight_names")).iter().cloned().chain(["token_embd.weight".to_owned()]).collect();
    if names.iter().any(|n| g.tensors.get(n).is_none_or(|t| !signs.contains_key(&t.dims[0]))) {
        return Err("rotation des poids incohérente".into());
    }
    Ok((Some(Turn { signs }), names))
}

/// Les poids d'une couche récurrente.
fn linear(g: &Gguf, cfg: &Config, mat: &dyn Fn(&str, usize, usize) -> Result<Dense, String>, vec: &dyn Fn(&str, usize) -> Result<Vec<f32>, String>) -> Result<Linear, String> {
    let n = |k: &str| g.a(k).filter(|v| (1..=1 << 16).contains(v)).map(|v| v as usize).ok_or(format!("métadonnée absente : {k}"));
    let (keys, vals, inner) = (n("ssm.group_count")?, n("ssm.time_step_rank")?, n("ssm.inner_size")?);
    if n("ssm.conv_kernel")? != 4 || n("ssm.state_size")? != crate::delta::S || inner != vals * crate::delta::S || vals % keys != 0 {
        return Err("attention linéaire d'une forme non gérée".into());
    }
    let (d, w) = (cfg.dim, (2 * keys + vals) * crate::delta::S);
    let grouped = matches!(g.meta.get("prism.hadamard.gdn_v_grouped"), Some(Val::Bool(true)));
    let conv = mat("ssm_conv1d.weight", 4, w)?.floats();
    Ok(Linear {
        qkv: mat("attn_qkv.weight", d, w)?,
        gate: mat("attn_gate.weight", d, inner)?,
        alpha: mat("ssm_alpha.weight", d, vals)?,
        beta: mat("ssm_beta.weight", d, vals)?,
        o: mat("ssm_out.weight", inner, d)?,
        core: Delta::new(keys, vals, &conv, vec("ssm_dt.bias", vals)?, vec("ssm_a", vals)?, vec("ssm_norm.weight", crate::delta::S)?, grouped),
    })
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
        #[cfg(target_arch = "x86_64")]
        if !is_x86_feature_detected!("avx2") || !is_x86_feature_detected!("fma") || !is_x86_feature_detected!("f16c") {
            return Err("ce processeur est trop ancien pour le moteur CStudio (AVX2 absent)".into());
        }
        let cfg = Config::new(g)?;
        let direct = files.iter().map(|p| Direct::open(p).map_err(|e| format!("{} : {e}", p.display()))).collect::<Result<Vec<_>, _>>()?;
        let pool = Pool::new(threads);
        let (turn, folded) = turn(g)?;
        let get = |n: &str| -> Result<Option<Dense>, String> {
            let Some(t) = g.tensors.get(n) else { return Ok(None) };
            let turned = folded.contains(n);
            if TERNARY.contains(&t.raw) {
                let (ins, outs) = (t.dims[0], t.len() / t.dims[0]);
                let ty = Ty::T2;
                let bad = || format!("poids à trois valeurs d'une forme non gérée ({n})");
                #[cfg(target_arch = "x86_64")]
                if ins % 128 != 0 || !is_x86_feature_detected!("bmi2") {
                    return Err(bad());
                }
                #[cfg(not(target_arch = "x86_64"))]
                if ins % 128 != 0 {
                    return Err(bad());
                }
                let (r, at) = read_block(&direct[t.file], t.offset, crate::tern::source_row(ins, t.raw == 142) * outs)?;
                let mut m = Region::new(crate::tern::bytes(ty, ins, outs)).ok_or("mémoire insuffisante")?;
                if !crate::tern::pack(&pool, ty, &r[at..], t.raw == 142, ins, outs, &mut m) {
                    return Err(bad());
                }
                return Ok(Some(Dense { data: Arc::new(m), at: 0, ty, ins, outs, turned }));
            }
            let ty = t.ty().ok_or_else(|| format!("format de poids {} non géré ({n})", t.raw))?;
            let ins = t.dims[0];
            if ins % ty.block().0 != 0 {
                return Err(format!("dimensions inattendues : {n}"));
            }
            let (r, at) = read_block(&direct[t.file], t.offset, ty.row_bytes(t.len()))?;
            Ok(Some(Dense { data: Arc::new(r), at, ty, ins, outs: t.len() / ins, turned }))
        };
        let shape = |d: Dense, ins: usize, outs: usize, n: &str| {
            if (d.ins, d.outs) == (ins, outs) { Ok(d) } else { Err(format!("dimensions inattendues : {n}")) }
        };
        let mut layers = vec![];
        let mut next = None;
        for i in 0..cfg.layers + cfg.next as usize {
            let n = |s: &str| format!("blk.{i}.{s}");
            let mat = |s: &str, ins, outs| {
                let m = shape(get(&n(s))?.ok_or(format!("poids absent : {}", n(s)))?, ins, outs, s)?;
                // La tête de prédiction ne fait que proposer : à 4 bits elle se relit deux fois plus vite.
                if i == cfg.layers { lighter(&pool, m) } else { Ok(m) }
            };
            let vec = |s: &str, len| mat(s, len, 1).map(|d| d.floats());
            let (d, h) = (cfg.dim, cfg.head_dim);
            let maybe = |s: &str, len| if g.tensors.contains_key(&n(s)) { vec(s, len).map(Some) } else { Ok(None) };
            if i == cfg.layers {
                next = Some(Next {
                    join: mat("nextn.eh_proj.weight", 2 * d, d)?,
                    word_norm: vec("nextn.enorm.weight", d)?,
                    state_norm: vec("nextn.hnorm.weight", d)?,
                    norm: vec("nextn.shared_head_norm.weight", d)?,
                    words: vec![],
                    hidden: vec![],
                    first: 0,
                    before: vec![0.0; d],
                    seen: 0,
                });
            }
            let moe = g.tensors.contains_key(&n("ffn_gate_inp.weight"));
            let gated = cfg.arch == "qwen35";
            let ffn_norm = if matches!(cfg.arch.as_str(), "gpt-oss" | "qwen35") { "post_attention_norm.weight" } else { "ffn_norm.weight" };
            layers.push(Layer {
                attn_norm: vec("attn_norm.weight", d)?,
                ffn_norm: vec(ffn_norm, d)?,
                mix: if cfg.recurrent(i) { Mix::Delta(Box::new(linear(g, &cfg, &mat, &vec)?)) } else { Mix::Attn(Attn {
                slot: i / cfg.every,
                gated,
                q: mat("attn_q.weight", d, cfg.heads * h * (1 + gated as usize))?,
                k: mat("attn_k.weight", d, cfg.kv_heads * h)?,
                v: mat("attn_v.weight", d, cfg.kv_heads * h)?,
                o: mat("attn_output.weight", cfg.heads * h, d)?,
                bias: if g.tensors.contains_key(&n("attn_q.bias")) {
                    Some([vec("attn_q.bias", cfg.heads * h)?, vec("attn_k.bias", cfg.kv_heads * h)?, vec("attn_v.bias", cfg.kv_heads * h)?])
                } else {
                    None
                },
                out_bias: maybe("attn_output.bias", d)?,
                sinks: maybe("attn_sinks.weight", cfg.heads)?,
                qk_norm: if g.tensors.contains_key(&n("attn_q_norm.weight")) {
                    Some([vec("attn_q_norm.weight", h)?, vec("attn_k_norm.weight", h)?])
                } else {
                    None
                },
                }) },
                ffn: if moe {
                    Ffn::Moe { router: mat("ffn_gate_inp.weight", d, cfg.experts)?, bias: maybe("ffn_gate_inp.bias", cfg.experts)? }
                } else {
                    Ffn::Dense { gate: mat("ffn_gate.weight", d, cfg.ff)?, up: mat("ffn_up.weight", d, cfg.ff)?, down: mat("ffn_down.weight", cfg.ff, d)? }
                },
            });
        }
        if experts.is_none() && layers.iter().any(|l| matches!(l.ffn, Ffn::Moe { .. })) {
            return Err("ce modèle à experts doit d'abord être préparé".into());
        }
        let output = get("output.weight")?.map(|d| shape(d, cfg.dim, cfg.vocab, "output")).transpose()?;
        let t = g.tensors.get("token_embd.weight").ok_or("plongements absents")?;
        let embed = match t.ty() {
            Some(ty) if turn.is_none() && output.is_some() && t.dims == [cfg.dim, cfg.vocab] && cfg.dim % ty.block().0 == 0 => {
                let p = files[t.file];
                Embed::Disk { file: Direct::open(p).map_err(|e| format!("{} : {e}", p.display()))?, at: t.offset, ty, outs: cfg.vocab }
            }
            None if TERNARY.contains(&t.raw) && output.is_none() && turn.is_some() => {
                let (d, v) = (cfg.dim, cfg.vocab);
                if d % TURN != 0 || t.dims != [d, v] {
                    return Err("table des mots d'une forme non gérée".into());
                }
                let wide = t.raw == 142;
                let rb = crate::tern::source_row(d, wide);
                let (r, at) = read_block(&direct[t.file], t.offset, rb * v)?;
                let part = |low: bool| -> Result<Dense, String> {
                    let ins = if low { d / 4 } else { d / 4 * 3 };
                    let mut src = Region::new(crate::tern::source_row(ins, wide) * v).ok_or("mémoire insuffisante")?;
                    // Un bloc de 512 poids occupe `rb / (d / 512)` octets ; son premier quart va dans `a`.
                    let (b, q) = (rb / (d / TURN), rb / (d / TURN) / 4);
                    let (w, k) = (if low { q } else { b - q }, d / TURN);
                    let to = Out(src.as_mut_ptr());
                    pool.run(v, |row| {
                        // SAFETY: une ligne par tâche.
                        let o = unsafe { to.slice(row * k * w, k * w) };
                        for (o, c) in o.chunks_exact_mut(w).zip(r[at + row * rb..].chunks_exact(b)) {
                            o.copy_from_slice(if low { &c[..q] } else { &c[q..] });
                        }
                    });
                    let mut m = Region::new(crate::tern::bytes(Ty::T2, ins, v)).ok_or("mémoire insuffisante")?;
                    if !crate::tern::pack(&pool, Ty::T2, &src, wide, ins, v, &mut m) {
                        return Err("poids à trois valeurs d'une forme non gérée (table des mots)".into());
                    }
                    Ok(Dense { data: Arc::new(m), at: 0, ty: Ty::T2, ins, outs: v, turned: true })
                };
                Embed::Split { a: part(true)?, b: part(false)? }
            }
            _ => Embed::Memory(shape(get("token_embd.weight")?.ok_or("plongements absents")?, cfg.dim, cfg.vocab, "token_embd")?),
        };
        // Une même entrée tournée sert plusieurs matrices : elles doivent toutes l'attendre.
        let same = |l: &Layer| {
            let mix = match &l.mix {
                Mix::Attn(a) => a.q.turned == a.k.turned && a.k.turned == a.v.turned,
                Mix::Delta(a) => a.qkv.turned == a.gate.turned && !a.alpha.turned && !a.beta.turned,
            };
            mix && if let Ffn::Dense { gate, up, .. } = &l.ffn { gate.turned == up.turned } else { !folded.iter().any(|n| n.contains("ffn")) }
        };
        if !layers.iter().all(same) {
            return Err("rotation des poids non gérée par le moteur CStudio".into());
        }
        let states: Vec<State> = layers.iter().filter_map(|l| if let Mix::Delta(d) = &l.mix { Some(d.core.state()) } else { None }).collect();
        Ok(Model {
            turn,
            states,
            at: 0,
            marks: vec![],
            next,
            embed,
            out_norm: shape(get("output_norm.weight")?.ok_or("norme de sortie absente")?, cfg.dim, 1, "output_norm")?.floats(),
            output,
            layers,
            experts,
            kv: vec![],
            pool,
            quick: false,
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
                let mix = match &l.mix {
                    Mix::Attn(a) => d(&a.q) + d(&a.k) + d(&a.v) + d(&a.o),
                    Mix::Delta(a) => d(&a.qkv) + d(&a.gate) + d(&a.o) + (a.core.vals * crate::delta::S * crate::delta::S * 4) as u64,
                };
                mix + match &l.ffn {
                        Ffn::Dense { gate, up, down } => d(gate) + d(up) + d(down),
                        Ffn::Moe { router, .. } => d(router),
                    }
            })
            .sum();
        let embed = match &self.embed {
            Embed::Memory(e) => d(e),
            Embed::Split { a, b } => d(a) + d(b),
            Embed::Disk { .. } => 0,
        };
        l + embed + self.output.as_ref().map_or(0, d) + self.kv.iter().map(|r| r.len() as u64).sum::<u64>()
    }

    /// Ne garde que les `len` premiers tokens, ou moins si l'état ne permet pas d'y revenir. Rend le nombre gardé.
    pub fn trim(&mut self, len: usize) -> usize {
        let len = self.back(len);
        self.kv.truncate(len.div_ceil(SEG));
        len
    }

    /// Octets d'une lecture de `n` tokens gardée sur le disque, états compris ou presque.
    pub fn dump_size(&self, n: usize) -> u64 {
        (self.cfg.kv_bytes() * n) as u64
    }

    /// Écrit ce que le modèle a retenu des `n` tokens lus. Faux si ce n'est pas possible à cet endroit.
    pub fn dump(&mut self, n: usize, w: &mut dyn std::io::Write) -> Result<bool, String> {
        if self.recurrent() && self.at != n || self.states.iter().any(|s| s.dump(&mut std::io::sink()).is_ok_and(|ok| !ok)) {
            return Ok(false);
        }
        self.settle(None)?;
        let row = self.cfg.head_dim * 2;
        for (s, seg) in self.kv.iter().enumerate().take(n.div_ceil(SEG)) {
            let used = (n - s * SEG).min(SEG) * row;
            for r in seg.chunks_exact(SEG * row).take(self.cfg.kv_bytes() / row) {
                w.write_all(&r[..used]).map_err(|e| e.to_string())?;
            }
        }
        for s in &self.states {
            s.dump(w).map_err(|e| e.to_string())?;
        }
        Ok(true)
    }

    /// Relit une lecture de `n` tokens. Après une erreur, il faut repartir de zéro avec `trim(0)`.
    pub fn restore(&mut self, n: usize, r: &mut dyn std::io::Read) -> Result<(), String> {
        self.trim(0);
        let row = self.cfg.head_dim * 2;
        while self.kv.len() * SEG < n {
            self.kv.push(Region::new(self.cfg.kv_bytes() * SEG).ok_or("mémoire insuffisante pour la conversation")?);
        }
        let rows = self.cfg.kv_bytes() / row;
        for (s, seg) in self.kv.iter_mut().enumerate() {
            let used = (n - s * SEG).min(SEG) * row;
            for o in seg.chunks_exact_mut(SEG * row).take(rows) {
                r.read_exact(&mut o[..used]).map_err(|e| e.to_string())?;
            }
        }
        for s in &mut self.states {
            s.restore(r).map_err(|e| e.to_string())?;
        }
        self.at = n;
        self.marks.clear();
        if let Some(m) = &mut self.next {
            (m.words, m.hidden, m.before, m.first, m.seen) = (vec![], vec![], vec![0.0; self.cfg.dim], n, n);
        }
        self.mark();
        Ok(())
    }

    fn back(&mut self, len: usize) -> usize {
        if self.states.is_empty() || len == self.at {
            return len;
        }
        let len = self.back_states(len);
        if let Some(m) = &mut self.next {
            let d = self.cfg.dim;
            if len < m.first {
                (m.words, m.hidden, m.before, m.first, m.seen) = (vec![], vec![], vec![0.0; d], len, len);
            }
            m.words.truncate(len - m.first);
            m.hidden.truncate((len - m.first) * d);
            m.seen = m.seen.min(len);
        }
        len
    }

    fn back_states(&mut self, len: usize) -> usize {
        self.marks.retain(|m| m.0 <= len);
        if len < self.at {
            let n = self.at - len;
            let cores = self.layers.iter().filter_map(|l| if let Mix::Delta(d) = &l.mix { Some(&d.core) } else { None });
            // Toutes les couches ont le même nombre de tokens en attente : la première décide pour les autres.
            if cores.zip(&mut self.states).all(|(c, s)| c.forget(s, n)) {
                self.at = len;
                return len;
            }
        }
        self.at = match self.marks.last() {
            Some((at, s)) => {
                self.states.clone_from(s);
                *at
            }
            None => {
                let fresh = self.layers.iter().filter_map(|l| if let Mix::Delta(d) = &l.mix { Some(d.core.state()) } else { None });
                self.states = fresh.collect();
                0
            }
        };
        self.at
    }

    /// Le modèle a-t-il une tête de prédiction ?
    pub fn foresees(&self) -> bool {
        self.next.is_some()
    }
    /// Le modèle tient-il un état qui ne se rembobine pas ?
    pub fn recurrent(&self) -> bool {
        !self.states.is_empty()
    }
    /// Retient l'état actuel, pour y revenir plus tard.
    pub fn mark(&mut self) {
        if self.recurrent() && self.marks.last().is_none_or(|m| m.0 != self.at) {
            if self.marks.len() == 2 {
                self.marks.remove(0);
            }
            self.marks.push((self.at, self.states.clone()));
        }
    }

    /// Adresse des clés (`which` = 0) ou valeurs (1) d'une tête, au début d'un morceau.
    fn kv_at(&self, seg: usize, slot: usize, head: usize, which: usize) -> *mut u16 {
        let h = SEG * self.cfg.head_dim;
        // SAFETY: indices bornés par la configuration ; le morceau est dimensionné pour toutes les couches.
        unsafe { self.kv[seg].ptr().cast::<u16>().add(((slot * 2 + which) * self.cfg.kv_heads + head) * h) }
    }

    /// Le vecteur d'un token.
    fn word(&self, id: u32, o: &mut [f32]) -> Result<(), String> {
        let d = self.cfg.dim;
        let id = id as usize;
        if id >= self.cfg.vocab {
            return Err("token hors du vocabulaire".into());
        }
        match &self.embed {
            Embed::Split { a, b } => {
                let (mut p, mut q) = (vec![0f32; a.ins], vec![0f32; b.ins]);
                crate::tern::row(a.ty, &a.data, a.ins, a.outs, id, &mut p);
                crate::tern::row(b.ty, &b.data, b.ins, b.outs, id, &mut q);
                for (i, o) in o.chunks_exact_mut(TURN).enumerate() {
                    let (x, y) = o.split_at_mut(TURN / 4);
                    let (n, m) = (x.len(), y.len());
                    x.copy_from_slice(&p[i * n..][..n]);
                    y.copy_from_slice(&q[i * m..][..m]);
                }
                self.turn.iter().for_each(|t| t.undo(o));
            }
            Embed::Memory(e) if e.ty.is_tern() => {
                crate::tern::row(e.ty, &e.data, d, e.outs, id, o);
                self.turn.iter().for_each(|t| t.undo(o));
            }
            Embed::Memory(e) => {
                let rb = e.ty.row_bytes(d);
                decode(e.ty, &e.data[e.at + id * rb..][..rb], o);
            }
            Embed::Disk { file, at, ty, outs } => {
                debug_assert!(id < *outs);
                let rb = ty.row_bytes(d);
                let (r, skip) = read_block(file, at + (id * rb) as u64, rb)?;
                decode(*ty, &r[skip..][..rb], o);
            }
        }
        Ok(())
    }

    /// Avance de `tokens.len()` positions à partir de `pos`. Rend les scores des `last` derniers tokens.
    pub fn forward(&mut self, tokens: &[u32], pos: usize, need: Need, last: usize) -> Result<Vec<f32>, String> {
        let (t, d) = (tokens.len(), self.cfg.dim);
        if self.recurrent() {
            // Une proposition refusée laisse l'état en avance.
            if pos != self.at && self.back(pos) != pos {
                return Err("état de la conversation perdu".into());
            }
        }
        while self.kv.len() * SEG < pos + t {
            self.kv.push(Region::new(self.cfg.kv_bytes() * SEG).ok_or("mémoire insuffisante pour la conversation")?);
        }
        let mut x = vec![0f32; t * d];
        for (o, &id) in x.chunks_exact_mut(d).zip(tokens) {
            self.word(id, o)?;
        }
        let mut n = vec![0f32; t * d];
        let mut y = vec![0f32; t * d];
        let mut linear = 0;
        for i in 0..self.cfg.layers {
            let eps = self.cfg.eps;
            for (o, v) in n.chunks_exact_mut(d).zip(x.chunks_exact(d)) {
                rms_norm(v, &self.layers[i].attn_norm, eps, o);
            }
            if self.cfg.recurrent(i) {
                self.linear(i, linear, &n, &mut y);
                linear += 1;
            } else {
                self.attention(i, &n, pos, &mut y);
            }
            add(&mut x, &y);
            for (o, v) in n.chunks_exact_mut(d).zip(x.chunks_exact(d)) {
                rms_norm(v, &self.layers[i].ffn_norm, eps, o);
            }
            match &self.layers[i].ffn {
                Ffn::Dense { .. } => self.dense(i, &n, &mut y),
                Ffn::Moe { router, bias } => {
                    let e = self.cfg.experts;
                    let mut r = vec![0f32; t * e];
                    mul(&self.pool, &router.mat(), &n, &mut r, &mut self.tmp);
                    scores(&mut r, e, bias);
                    let ex = self.experts.as_mut().unwrap();
                    // Ce que la couche suivante demandera se devine déjà : son aiguillage, appliqué à l'état actuel.
                    if let (Some(Layer { ffn: Ffn::Moe { router, bias }, ffn_norm, .. }), true) = (self.layers.get(i + 1), need != Need::Memory) {
                        let (mut g, mut m) = (vec![0f32; t * e], vec![0f32; t * d]);
                        for (o, v) in m.chunks_exact_mut(d).zip(x.chunks_exact(d)) {
                            rms_norm(v, ffn_norm, eps, o);
                        }
                        mul(&self.pool, &router.mat(), &m, &mut g, &mut self.tmp);
                        scores(&mut g, e, bias);
                        ex.ahead(i + 1, &g, need)?;
                    }
                    ex.run(&self.pool, i, &n, &r, need, &mut y)?;
                }
            }
            add(&mut x, &y);
        }
        let last = last.min(t);
        let mut out = vec![];
        // La tête de prédiction lit l'état après chaque token, pas seulement après les derniers.
        let kept = if self.next.is_some() { t } else { last };
        let mut h = vec![0f32; kept * d];
        for (o, v) in h.chunks_exact_mut(d).zip(x[(t - kept) * d..].chunks_exact(d)) {
            rms_norm(v, &self.out_norm, self.cfg.eps, o);
        }
        if last > 0 {
            out = self.scores(&h[(kept - last) * d..], self.quick)?;
        }
        self.at = pos + t;
        if let Some(m) = &mut self.next {
            m.words.extend_from_slice(tokens);
            m.hidden.append(&mut h);
            if m.words.len() > 32 {
                self.settle(None)?;
            }
        }
        Ok(out)
    }

    fn dense(&mut self, l: usize, n: &[f32], y: &mut [f32]) {
        let Ffn::Dense { gate, up, down } = &self.layers[l].ffn else { return };
        let t = n.len() / self.cfg.dim;
        let (mut a, mut b) = (vec![0f32; t * self.cfg.ff], vec![0f32; t * self.cfg.ff]);
        pair(&self.pool, [gate, up], &turned(&self.turn, gate, n), [&mut a, &mut b], &mut self.tmp);
        silu_mul(&mut a, &b);
        mul(&self.pool, &down.mat(), &turned(&self.turn, down, &a), y, &mut self.tmp);
    }

    /// Propose jusqu'à `n` tokens après `next`, qui suit lui-même le texte lu. Rend moins si le doute est trop grand.
    pub fn guess(&mut self, next: u32, n: usize) -> Result<Vec<u32>, String> {
        let mut out = vec![];
        if self.next.is_none() || n == 0 || self.kv.len() * SEG < self.at + n + 1 {
            return Ok(out);
        }
        let mut h = self.settle(Some(next))?;
        let mut sure = 1.0;
        loop {
            let (id, p) = self.likely(&h)?;
            // Vérifier un token de plus coûte un quart de passage : autant s'abstenir quand il a peu de chances.
            // Il ne sert que si tous ceux d'avant sont bons aussi.
            sure *= p;
            if sure < 0.35 {
                break;
            }
            out.push(id);
            if out.len() == n {
                break;
            }
            h = self.next_layer(&[id], h, self.at + out.len())?;
        }
        Ok(out)
    }

    /// Le token le plus probable après l'état `h`.
    fn likely(&mut self, h: &[f32]) -> Result<(u32, f32), String> {
        let l = self.scores(h, true)?;
        let (id, top) = l.iter().enumerate().fold((0, f32::NEG_INFINITY), |a, (i, &v)| if v > a.1 { (i as u32, v) } else { a });
        // Seuls comptent les tokens proches du meilleur ; les autres vaudraient des nombres minuscules, lents à additionner.
        let sum: f32 = l.iter().filter(|v| **v > top - 20.0).map(|v| (v - top).exp()).sum();
        Ok((id, 1.0 / sum))
    }

    /// Scores de tous les tokens du vocabulaire pour chaque ligne de `h`. `quick` : seuls ceux des meilleurs sont
    /// calculés, exactement ; les autres valent moins l'infini.
    fn scores(&mut self, h: &[f32], quick: bool) -> Result<Vec<f32>, String> {
        let (d, v) = (self.cfg.dim, self.cfg.vocab);
        let mut tmp = std::mem::take(&mut self.tmp);
        let mut out = vec![0f32; h.len() / d * v];
        match (&self.output, &self.embed) {
            (None, Embed::Split { a, b }) => {
                let t = self.turn.as_ref().ok_or("rotation absente")?;
                let x = t.apply(h, d);
                let (xa, xb) = split(&x);
                mul(&self.pool, &a.mat(), &xa, &mut out, &mut tmp);
                for (o, xb) in out.chunks_exact_mut(v).zip(xb.chunks_exact(b.ins)) {
                    if tmp.is_empty() {
                        tmp.push(Input::default());
                    }
                    tmp[0].set(b.ty, xb);
                    crate::tern::refine(&self.pool, b.ty, b.mat().p, b.ins, b.outs, &tmp[0], o, if quick { SHORTLIST } else { 0 });
                }
            }
            (Some(o), _) | (None, Embed::Memory(o)) => mul(&self.pool, &o.mat(), &turned(&self.turn, o, h), &mut out, &mut tmp),
            _ => return Err("table de sortie absente".into()),
        }
        self.tmp = tmp;
        Ok(out)
    }

    /// Fait lire à la tête de prédiction les tokens qu'elle n'a pas encore vus, puis `next`. Rend sa dernière sortie.
    fn settle(&mut self, next: Option<u32>) -> Result<Vec<f32>, String> {
        let d = self.cfg.dim;
        let Some(m) = &mut self.next else { return Ok(vec![]) };
        // Chaque token se lit avec l'état du modèle juste avant lui ; perdu après un retour en arrière, il vaut zéro.
        let from = m.seen;
        let skip = from - m.first;
        let mut words = m.words.split_off(skip);
        words.extend(next);
        // `all[i]` : l'état avant la position `first + i`.
        let mut all = std::mem::take(&mut m.before);
        all.append(&mut m.hidden);
        m.before = all[all.len() - d..].to_vec();
        let prev = all[skip * d..][..words.len() * d].to_vec();
        (m.words, m.hidden, m.first, m.seen) = (vec![], vec![], self.at, from + words.len());
        if words.is_empty() {
            return Ok(vec![]);
        }
        let y = self.next_layer(&words, prev, from)?;
        Ok(y[y.len() - d..].to_vec())
    }

    /// La couche de prédiction : le token `words[i]` et l'état du modèle avant lui donnent l'état après lui.
    fn next_layer(&mut self, words: &[u32], h: Vec<f32>, pos: usize) -> Result<Vec<f32>, String> {
        let (d, t, eps, l) = (self.cfg.dim, words.len(), self.cfg.eps, self.cfg.layers);
        let mut both = vec![0f32; t * 2 * d];
        let mut e = vec![0f32; d];
        let m = self.next.as_ref().unwrap();
        for ((o, w), h) in both.chunks_exact_mut(2 * d).zip(words).zip(h.chunks_exact(d)) {
            self.word(*w, &mut e)?;
            let (a, b) = o.split_at_mut(d);
            rms_norm(&e, &m.word_norm, eps, a);
            rms_norm(h, &m.state_norm, eps, b);
        }
        let mut x = vec![0f32; t * d];
        mul(&self.pool, &m.join.mat(), &both, &mut x, &mut self.tmp);
        let (mut n, mut y) = (vec![0f32; t * d], vec![0f32; t * d]);
        let norm = |x: &[f32], g: &[f32], n: &mut [f32]| n.chunks_exact_mut(d).zip(x.chunks_exact(d)).for_each(|(o, v)| rms_norm(v, g, eps, o));
        norm(&x, &self.layers[l].attn_norm, &mut n);
        self.attention(l, &n, pos, &mut y);
        add(&mut x, &y);
        norm(&x, &self.layers[l].ffn_norm, &mut n);
        self.dense(l, &n, &mut y);
        add(&mut x, &y);
        norm(&x, &self.next.as_ref().unwrap().norm, &mut n);
        Ok(n)
    }

    fn rotate(&self, v: &mut [f32], pos: usize) {
        let h = self.cfg.rope.len();
        for (i, f) in self.cfg.rope.iter().enumerate() {
            let (s, c) = (pos as f32 * f).sin_cos();
            let (s, c) = (s * self.cfg.gain, c * self.cfg.gain);
            let (a, b) = if self.cfg.pairs { (2 * i, 2 * i + 1) } else { (i, i + h) };
            (v[a], v[b]) = (v[a] * c - v[b] * s, v[a] * s + v[b] * c);
        }
    }

    /// Couche récurrente : le `n`-ième état avance d'autant de tokens.
    fn linear(&mut self, l: usize, n: usize, x: &[f32], out: &mut [f32]) {
        let Mix::Delta(a) = &self.layers[l].mix else { return };
        let t = x.len() / self.cfg.dim;
        let (pool, tmp) = (&self.pool, &mut self.tmp);
        let (mut qkv, mut z) = (vec![0f32; t * a.qkv.outs], vec![0f32; t * a.gate.outs]);
        let (mut al, mut be) = (vec![0f32; t * a.core.vals], vec![0f32; t * a.core.vals]);
        let r = turned(&self.turn, &a.qkv, x);
        pair(pool, [&a.qkv, &a.gate], &r, [&mut qkv, &mut z], tmp);
        pair(pool, [&a.alpha, &a.beta], x, [&mut al, &mut be], tmp);
        let mut y = vec![0f32; z.len()];
        a.core.run(pool, &mut self.states[n], &qkv, &z, &al, &be, self.cfg.eps, &mut y);
        mul(pool, &a.o.mat(), &turned(&self.turn, &a.o, &y), out, tmp);
    }

    fn attention(&mut self, l: usize, x: &[f32], pos: usize, out: &mut [f32]) {
        let (hd, nh, nk) = (self.cfg.head_dim, self.cfg.heads, self.cfg.kv_heads);
        let t = x.len() / self.cfg.dim;
        let Mix::Attn(layer) = &self.layers[l].mix else { return };
        // Une tête à porte occupe deux largeurs dans `q` : la question, puis la porte.
        let wide = hd * (1 + layer.gated as usize);
        let slot = layer.slot;
        let (mut q, mut k, mut v) = (vec![0f32; t * nh * wide], vec![0f32; t * nk * hd], vec![0f32; t * nk * hd]);
        let mut tmp = std::mem::take(&mut self.tmp);
        let r = turned(&self.turn, &layer.q, x);
        mul(&self.pool, &layer.q.mat(), &r, &mut q, &mut tmp);
        pair(&self.pool, [&layer.k, &layer.v], &r, [&mut k, &mut v], &mut tmp);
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
                    let r = qp.slice((i * nh + h) * wide, hd);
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
                    to_f16(r, me.kv_at(s, slot, h, 0).add(p));
                    to_f16(&vp[(i * nk + h) * hd..][..hd], me.kv_at(s, slot, h, 1).add(p));
                }
            }
        });
        // Les couches paires de gpt-oss ne voient que les derniers tokens.
        let window = if self.cfg.window > 0 && l % 2 == 0 { self.cfg.window } else { usize::MAX };
        let mut mixed = vec![0f32; t * nh * hd];
        let mp = Out(mixed.as_mut_ptr());
        let q = &q;
        self.pool.run(t * nh, |j| {
            let (i, h) = (j / nh, j % nh);
            let len = pos + i + 1;
            let kh = h * nk / nh;
            let qv = &q[j * wide..][..hd];
            let scale = 1.0 / (hd as f32).sqrt();
            let first = len.saturating_sub(window);
            let sink = layer.sinks.as_ref().map(|s| s[h]);
            let mut w = vec![0f32; len - first + sink.is_some() as usize];
            // SAFETY: positions < len déjà écrites ; la sortie est propre à ce fil.
            unsafe {
                for s in first / SEG..=(len - 1) / SEG {
                    let base = me.kv_at(s, slot, kh, 0);
                    for p in first.max(s * SEG)..len.min((s + 1) * SEG) {
                        w[p - first] = dot_f16(base.add((p - s * SEG) * hd), qv.as_ptr(), hd) * scale;
                    }
                }
                if let Some(v) = sink {
                    w[len - first] = v;
                }
                softmax(&mut w);
                let o = mp.slice(j * hd, hd);
                for s in first / SEG..=(len - 1) / SEG {
                    let base = me.kv_at(s, slot, kh, 1);
                    for p in first.max(s * SEG)..len.min((s + 1) * SEG) {
                        if w[p - first] > 1e-7 {
                            axpy_f16(o, w[p - first], base.add((p - s * SEG) * hd));
                        }
                    }
                }
                if layer.gated {
                    o.iter_mut().zip(&q[j * wide + hd..][..hd]).for_each(|(o, g)| *o /= 1.0 + (-g).exp());
                }
            }
        });
        mul(&self.pool, &layer.o.mat(), &turned(&self.turn, &layer.o, &mixed), out, &mut tmp);
        if let Some(b) = &layer.out_bias {
            out.chunks_exact_mut(b.len()).for_each(|r| add(r, b));
        }
        self.tmp = tmp;
    }
}
