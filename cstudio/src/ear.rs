//! Transcription : le modèle Whisper d'OpenAI (MIT), au format de fichier de whisper.cpp (MIT). Le calcul est écrit ici.
//!
//! Le son devient une image de fréquences, l'encodeur la résume en une fois, puis le décodeur écrit les mots un par un
//! en gardant plusieurs phrases possibles en parallèle.

use crate::gemm::{self, Right, block, ready, ready_len};
use crate::math::{self, Mat};
use crate::pool::{Out, Pool};
use crate::quant::{Input, Ty, axpy_f16, decode, decode_fast, dot_f16, dot_f32, encode_q8, to_f16};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

pub const RATE: usize = 16_000;
const HOP: usize = 160;
const FFT: usize = 400;
const BINS: usize = FFT / 2 + 1;
/// Une fenêtre d'écoute : 30 secondes, soit 3000 colonnes de fréquences et 1500 positions.
const WINDOW: usize = 3000;
/// Une position de l'encodeur, ou un jeton de temps, vaut deux colonnes : 20 ms.
const STEP: usize = 2;

struct Tensor {
    dims: Vec<usize>,
    ty: Ty,
    at: usize,
    len: usize,
}

/// Une couche linéaire : poids dans le fichier (encodeur) ou recodés en Q8 (décodeur), et un biais éventuel.
struct Linear {
    ty: Ty,
    /// Le fichier entier, partagé, et l'endroit où commencent ces poids ; ou les poids recodés, à partir de 0.
    all: Arc<Vec<u8>>,
    at: usize,
    bias: Vec<f32>,
    ins: usize,
    outs: usize,
}
struct Norm(Vec<f32>, Vec<f32>);
struct Attention {
    q: Linear,
    k: Linear,
    v: Linear,
    o: Linear,
    norm: Norm,
}
struct Layer {
    own: Attention,
    /// Le décodeur seul regarde aussi le son.
    cross: Option<Attention>,
    up: Linear,
    down: Linear,
    norm: Norm,
}
/// Une convolution de largeur 3, vue comme une couche linéaire sur trois colonnes voisines.
struct Conv {
    w: Vec<f32>,
    bias: Vec<f32>,
    ins: usize,
    outs: usize,
}

pub struct Ear {
    pool: Pool,
    filters: Vec<f32>,
    mels: usize,
    words: Vec<Vec<u8>>,
    conv: [Conv; 2],
    enc_pos: Vec<f32>,
    enc: Vec<Layer>,
    enc_norm: Norm,
    dec_pos: Vec<f32>,
    dec: Vec<Layer>,
    dec_norm: Norm,
    /// Table des mots : sert à l'entrée et à la sortie.
    table: Linear,
    heads: (usize, usize),
    max_words: usize,
    sp: Special,
    tmp: Vec<Input>,
}

/// Numéros des jetons spéciaux, déduits de la taille du vocabulaire.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Special {
    end: u32,
    start: u32,
    langs: u32,
    transcribe: u32,
    before: u32,
    silence: u32,
    time: u32,
}
impl Special {
    fn new(vocab: usize) -> Special {
        // Les modèles anglais seuls n'ont ni langue ni tâche à choisir.
        let multi = vocab >= 51865;
        let end = if multi { 50257 } else { 50256 };
        let langs = if multi { vocab as u32 - 51765 - 1 } else { 99 };
        let t = end + 2 + langs;
        Special { end, start: end + 1, langs: if multi { langs } else { 0 }, transcribe: t + 1, before: t + 3, silence: t + 4, time: t + 6 }
    }
}

pub const LANGS: &str = "en zh de es ru ko fr ja pt tr pl ca nl ar sv it id hi fi vi he uk el ms cs ro da hu ta no th ur hr bg lt la mi ml cy sk te fa lv bn sr az sl kn et mk br eu is hy ne mn bs kk sq sw gl mr pa si km sn yo so af oc ka be tg sd gu am yi lo uz fo ht ps tk nn mt sa lb my bo tl mg as tt haw ln ha ba jw su yue";

#[derive(Clone)]
pub struct Options {
    /// Code à deux lettres ; vide : reconnue au début du son.
    pub lang: String,
    /// Phrases gardées en parallèle.
    pub beams: usize,
    /// Positions écoutées par fenêtre ; 1500 pour 30 secondes, moins pour une phrase courte.
    pub room: usize,
}
impl Default for Options {
    fn default() -> Self {
        Options { lang: String::new(), beams: 5, room: WINDOW / STEP }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    pub from: f32,
    pub to: f32,
    pub text: String,
}

#[derive(Debug, Default)]
pub struct Heard {
    pub lang: String,
    pub segments: Vec<Segment>,
}
impl Heard {
    pub fn text(&self) -> String {
        self.segments.iter().map(|s| s.text.trim()).collect::<Vec<_>>().join("\n")
    }
}

// ---------------------------------------------------------------- lecture du fichier

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let r = self.at.checked_add(n).and_then(|e| self.b.get(self.at..e)).ok_or("Ce fichier Whisper est incomplet.")?;
        self.at += n;
        Ok(r)
    }
    fn int(&mut self) -> Result<usize, String> {
        let v = i32::from_le_bytes(self.take(4)?.try_into().unwrap());
        usize::try_from(v).map_err(|_| "Ce fichier Whisper est abîmé.".into())
    }
}

fn floats(b: &[u8]) -> Vec<f32> {
    b.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect()
}

struct File {
    bytes: Arc<Vec<u8>>,
    tensors: HashMap<String, Tensor>,
}
impl File {
    fn get(&self, name: &str, dims: &[usize]) -> Result<&Tensor, String> {
        let t = self.tensors.get(name).ok_or_else(|| format!("Il manque {name} dans ce fichier Whisper."))?;
        if t.dims != dims {
            return Err(format!("{name} n'a pas la taille attendue : {:?} au lieu de {dims:?}.", t.dims));
        }
        Ok(t)
    }
    fn plain(&self, name: &str, dims: &[usize]) -> Result<Vec<f32>, String> {
        let t = self.get(name, dims)?;
        let mut out = vec![0.0; dims.iter().product()];
        decode(t.ty, &self.bytes[t.at..][..t.len], &mut out);
        Ok(out)
    }
    fn norm(&self, name: &str, n: usize) -> Result<Norm, String> {
        Ok(Norm(self.plain(&format!("{name}.weight"), &[n])?, self.plain(&format!("{name}.bias"), &[n])?))
    }
    /// `q8` : recode les poids pour un calcul ligne par ligne.
    fn linear(&self, pool: &Pool, name: &str, ins: usize, outs: usize, bias: bool, q8: bool) -> Result<Linear, String> {
        let t = self.get(&format!("{name}.weight"), &[ins, outs])?;
        let src = &self.bytes[t.at..][..t.len];
        let bias = if bias { self.plain(&format!("{name}.bias"), &[outs])? } else { vec![] };
        if !q8 || t.ty == Ty::Q8_0 {
            return Ok(Linear { ty: t.ty, all: self.bytes.clone(), at: t.at, bias, ins, outs });
        }
        let (rb, rq) = (t.ty.row_bytes(ins), Ty::Q8_0.row_bytes(ins));
        let mut data = vec![0u8; rq * outs];
        let o = Out(data.as_mut_ptr());
        pool.run(outs.div_ceil(256), |i| {
            let mut x = vec![0.0; ins];
            for r in i * 256..(i * 256 + 256).min(outs) {
                decode_fast(t.ty, &src[r * rb..][..rb], &mut x);
                // SAFETY: une ligne par tour, dans le tampon.
                encode_q8(&x, unsafe { o.slice(r * rq, rq) });
            }
        });
        Ok(Linear { ty: Ty::Q8_0, all: Arc::new(data), at: 0, bias, ins, outs })
    }
    fn attention(&self, pool: &Pool, name: &str, n: usize, q8: bool) -> Result<Attention, String> {
        let l = |s: &str, bias| self.linear(pool, &format!("{name}.{s}"), n, n, bias, q8);
        Ok(Attention { q: l("query", true)?, k: l("key", false)?, v: l("value", true)?, o: l("out", true)?, norm: self.norm(&format!("{name}_ln"), n)? })
    }
    fn layer(&self, pool: &Pool, side: &str, i: usize, n: usize) -> Result<Layer, String> {
        let (at, q8) = (format!("{side}.blocks.{i}"), side == "decoder");
        Ok(Layer {
            own: self.attention(pool, &format!("{at}.attn"), n, q8)?,
            cross: if q8 { Some(self.attention(pool, &format!("{at}.cross_attn"), n, q8)?) } else { None },
            up: self.linear(pool, &format!("{at}.mlp.0"), n, 4 * n, true, q8)?,
            down: self.linear(pool, &format!("{at}.mlp.2"), 4 * n, n, true, q8)?,
            norm: self.norm(&format!("{at}.mlp_ln"), n)?,
        })
    }
    fn conv(&self, name: &str, ins: usize, outs: usize) -> Result<Conv, String> {
        Ok(Conv { w: self.plain(&format!("{name}.weight"), &[3, ins, outs])?, bias: self.plain(&format!("{name}.bias"), &[1, outs])?, ins, outs })
    }
}

impl Linear {
    fn data(&self) -> &[u8] {
        &self.all[self.at..][..self.ty.row_bytes(self.ins) * self.outs]
    }
    fn shift(&self, out: &mut [f32]) {
        if !self.bias.is_empty() {
            out.chunks_exact_mut(self.outs).for_each(|r| math::add(r, &self.bias));
        }
    }
    /// Beaucoup de lignes à la fois.
    fn wide(&self, pool: &Pool, x: &[f32], out: &mut Vec<f32>) {
        out.resize(x.len() / self.ins * self.outs, 0.0);
        gemm::mul(pool, x, Right::Packed { ty: self.ty, data: self.data() }, self.ins, self.outs, out);
        self.shift(out);
    }
    /// Quelques lignes : les mots en cours d'écriture.
    fn few(&self, pool: &Pool, x: &[f32], tmp: &mut Vec<Input>) -> Vec<f32> {
        let mut out = vec![0.0; x.len() / self.ins * self.outs];
        math::mul(pool, &Mat { p: self.data().as_ptr(), ty: self.ty, ins: self.ins, outs: self.outs }, x, &mut out, tmp);
        self.shift(&mut out);
        out
    }
}

impl Norm {
    fn apply(&self, x: &[f32]) -> Vec<f32> {
        let mut out = vec![0.0; x.len()];
        self.rows(x, &mut out);
        out
    }
    fn apply_to(&self, pool: &Pool, x: &[f32], out: &mut Vec<f32>) {
        out.resize(x.len(), 0.0);
        let part = 64 * self.0.len();
        let o = Out(out.as_mut_ptr());
        pool.run(x.len().div_ceil(part), |i| {
            let x = &x[i * part..(i * part + part).min(x.len())];
            // SAFETY: des lignes disjointes.
            self.rows(x, unsafe { o.slice(i * part, x.len()) });
        });
    }
    fn rows(&self, x: &[f32], out: &mut [f32]) {
        let n = self.0.len();
        for (x, o) in x.chunks_exact(n).zip(out.chunks_exact_mut(n)) {
            let sum = |f: &dyn Fn(f32) -> f32| x.chunks(16).map(|c| c.iter().map(|&v| f(v)).sum::<f32>()).sum::<f32>() / n as f32;
            let mean = sum(&|v| v);
            let k = 1.0 / (sum(&|v| (v - mean) * (v - mean)) + 1e-5).sqrt();
            for (((o, x), g), b) in o.iter_mut().zip(x).zip(&self.0).zip(&self.1) {
                *o = (x - mean) * k * g + b;
            }
        }
    }
}

impl Conv {
    fn apply(&self, pool: &Pool, x: &[f32], stride: usize) -> Vec<f32> {
        let (n, t) = (self.ins, x.len() / self.ins);
        let mut near = vec![0.0; t.div_ceil(stride) * n * 3];
        for (i, o) in near.chunks_exact_mut(n * 3).enumerate() {
            for k in 0..3 {
                if let Some(r) = (i * stride + k).checked_sub(1).filter(|r| *r < t) {
                    x[r * n..][..n].iter().enumerate().for_each(|(c, v)| o[c * 3 + k] = *v);
                }
            }
        }
        let mut out = vec![0.0; near.len() / (n * 3) * self.outs];
        gemm::mul(pool, &near, Right::Floats { data: &self.w, row: n * 3, col: 1 }, n * 3, self.outs, &mut out);
        out.chunks_exact_mut(self.outs).for_each(|r| math::add(r, &self.bias));
        gelu(pool, &mut out);
        out
    }
}

fn gelu(pool: &Pool, x: &mut [f32]) {
    let (n, o) = (x.len(), Out(x.as_mut_ptr()));
    const PART: usize = 16 << 10;
    // SAFETY: des morceaux disjoints.
    pool.run(n.div_ceil(PART), |i| math::gelu(unsafe { o.slice(i * PART, PART.min(n - i * PART)) }));
}

// ---------------------------------------------------------------- le son

/// L'image de fréquences : une ligne de `mels` valeurs tous les centièmes de seconde, suivie de 30 s de silence.
fn spectrum(pool: &Pool, sound: &[f32], filters: &[f32], mels: usize) -> Vec<f32> {
    let half = FFT / 2;
    let n = sound.len() / HOP + WINDOW;
    let at = |i: isize| {
        // Le tout début est complété par son reflet, comme à l'entraînement.
        let i = i.unsigned_abs();
        sound.get(i).copied().unwrap_or(0.0)
    };
    let turn = |i: usize| i as f64 / FFT as f64 * std::f64::consts::TAU;
    let bell: Vec<f32> = (0..FFT).map(|i| (0.5 - 0.5 * turn(i).cos()) as f32).collect();
    let mut waves = vec![0f32; 2 * BINS * FFT];
    for (f, w) in waves.chunks_exact_mut(2 * FFT).enumerate() {
        for i in 0..FFT {
            let (s, c) = turn(f * i % FFT).sin_cos();
            (w[i], w[FFT + i]) = (c as f32, s as f32);
        }
    }
    let mut out = vec![0f32; n * mels];
    let o = Out(out.as_mut_ptr());
    const PART: usize = 96;
    pool.run(n.div_ceil(PART), |p| {
        let t = PART.min(n - p * PART);
        let mut x = vec![0f32; t * FFT];
        for (r, x) in x.chunks_exact_mut(FFT).enumerate() {
            let from = ((p * PART + r) * HOP) as isize - half as isize;
            x.iter_mut().zip(&bell).enumerate().for_each(|(i, (x, w))| *x = at(from + i as isize) * w);
        }
        let (mut y, mut power) = (vec![0f32; t * 2 * BINS], vec![0f32; t * BINS]);
        // SAFETY: tampons à la bonne taille ; chaque tâche écrit ses propres lignes de `out`.
        unsafe {
            block(x.as_ptr(), FFT, t, Right::Floats { data: &waves, row: FFT, col: 1 }, FFT, 0..2 * BINS, y.as_mut_ptr(), 2 * BINS);
            power.iter_mut().zip(y.chunks_exact(2)).for_each(|(p, y)| *p = y[0] * y[0] + y[1] * y[1]);
            block(power.as_ptr(), BINS, t, Right::Floats { data: filters, row: BINS, col: 1 }, BINS, 0..mels, o.at(p * PART * mels), mels);
        }
    });
    out.iter_mut().for_each(|v| *v = v.max(1e-10).log10());
    let top = out.iter().fold(f32::MIN, |a, &b| a.max(b)) - 8.0;
    out.iter_mut().for_each(|v| *v = (v.max(top) + 4.0) / 4.0);
    out
}

// ---------------------------------------------------------------- le modèle

/// Ce que le décodeur a gardé d'une fenêtre. Chaque mot écrit occupe une case ; une phrase est une suite de cases, donc
/// deux phrases qui commencent pareil partagent leurs cases, et changer de phrase ne copie rien.
struct Memory {
    cross: Vec<Sound>,
    room: usize,
    own: Vec<(Vec<f32>, Vec<f32>)>,
    slots: usize,
}
struct Word<'a> {
    id: u32,
    /// Les cases des mots précédents, puis la sienne.
    path: &'a [u32],
}

/// Ce processeur a-t-il les instructions que ce moteur utilise ?
#[cfg(target_arch = "x86_64")]
pub fn cpu_ok() -> bool {
    is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") && is_x86_feature_detected!("f16c")
}

/// Sur Apple Silicon, la transcription passe par whisper.cpp, plus rapide que les noyaux scalaires.
#[cfg(not(target_arch = "x86_64"))]
pub fn cpu_ok() -> bool {
    false
}

impl Ear {
    pub fn open(path: &Path, threads: usize) -> Result<Ear, String> {
        if !cpu_ok() {
            return Err("Ce processeur est trop ancien : AVX2 est nécessaire.".into());
        }
        let bytes = std::fs::read(path).map_err(|e| format!("Le modèle ne s'ouvre pas : {e}"))?;
        let mut r = Reader { b: &bytes, at: 0 };
        if r.take(4)? != 0x67676d6cu32.to_le_bytes() {
            return Err("Ce fichier n'est pas un modèle Whisper.".into());
        }
        let mut h = [0; 11];
        for v in &mut h {
            *v = r.int()?;
        }
        let [vocab, room, n, heads, layers, max_words, dn, dheads, dlayers, mels, _] = h;
        let sane = room == WINDOW / STEP && (51864..=51866).contains(&vocab) && n == dn && (64..=4096).contains(&n) && n % 32 == 0 && heads > 0 && dheads > 0 && n % heads == 0 && n % dheads == 0 && layers.max(dlayers) <= 64 && (1..=4096).contains(&max_words) && (1..=512).contains(&mels);
        if !sane {
            return Err("Ce modèle Whisper n'a pas une forme connue.".into());
        }
        if (r.int()?, r.int()?) != (mels, BINS) {
            return Err("Les filtres de ce modèle Whisper sont inconnus.".into());
        }
        let filters = floats(r.take(4 * mels * BINS)?);
        let count = r.int()?;
        let mut words = Vec::new();
        for _ in 0..count.min(vocab) {
            let l = r.int()?;
            words.push(r.take(l)?.to_vec());
        }
        let mut tensors = HashMap::new();
        while r.at < r.b.len() {
            let (nd, l, ty) = (r.int()?, r.int()?, r.int()?);
            let ty = match ty {
                0 => Ty::F32,
                1 => Ty::F16,
                2 => Ty::Q4_0,
                6 => Ty::Q5_0,
                7 => Ty::Q5_1,
                8 => Ty::Q8_0,
                _ => return Err("Ce modèle Whisper est compressé dans un format inconnu.".into()),
            };
            let dims = (0..nd.min(4)).map(|_| r.int()).collect::<Result<Vec<_>, _>>()?;
            let name = String::from_utf8_lossy(r.take(l)?).into_owned();
            let len = dims.iter().try_fold(1usize, |a, b| a.checked_mul(*b)).filter(|n| n % ty.block().0 == 0).ok_or("Ce fichier Whisper est abîmé.")?;
            let len = ty.row_bytes(len);
            let at = r.at;
            r.take(len)?;
            tensors.insert(name, Tensor { dims, ty, at, len });
        }
        let pool = Pool::new(threads);
        let f = File { bytes: Arc::new(bytes), tensors };
        Ok(Ear {
            filters,
            mels,
            words,
            conv: [f.conv("encoder.conv1", mels, n)?, f.conv("encoder.conv2", n, n)?],
            enc_pos: f.plain("encoder.positional_embedding", &[n, room])?,
            enc: (0..layers).map(|i| f.layer(&pool, "encoder", i, n)).collect::<Result<_, _>>()?,
            enc_norm: f.norm("encoder.ln_post", n)?,
            dec_pos: f.plain("decoder.positional_embedding", &[n, max_words])?,
            dec: (0..dlayers).map(|i| f.layer(&pool, "decoder", i, n)).collect::<Result<_, _>>()?,
            dec_norm: f.norm("decoder.ln", n)?,
            table: Linear { bias: vec![], ..f.linear(&pool, "decoder.token_embedding", n, vocab, false, true)? },
            heads: (heads, dheads),
            max_words,
            sp: Special::new(vocab),
            tmp: vec![],
            pool,
        })
    }

    /// Rend `None` si `go` a demandé l'arrêt.
    fn encode(&self, mel: &[f32], go: &mut dyn FnMut() -> bool) -> Option<Vec<f32>> {
        let p = &self.pool;
        let mut x = self.conv[1].apply(p, &self.conv[0].apply(p, mel, 1), STEP);
        math::add(&mut x, &self.enc_pos);
        // Les mêmes tampons servent à toutes les couches : en demander de neufs coûte autant que le calcul.
        let [mut y, mut q, mut k, mut v, mut near] = [const { Vec::new() }; 5];
        for l in &self.enc {
            if !go() {
                return None;
            }
            let a = &l.own;
            a.norm.apply_to(p, &x, &mut y);
            for (l, out) in [(&a.q, &mut q), (&a.k, &mut k), (&a.v, &mut v)] {
                l.wide(p, &y, out);
            }
            look(p, [&q, &k, &v], self.heads.0, a.q.outs, &mut near, &mut y);
            a.o.wide(p, &y, &mut q);
            math::add(&mut x, &q);
            l.norm.apply_to(p, &x, &mut y);
            l.up.wide(p, &y, &mut k);
            gelu(p, &mut k);
            l.down.wide(p, &k, &mut q);
            math::add(&mut x, &q);
        }
        Some(self.enc_norm.apply(&x))
    }

    /// Prépare une fenêtre pour le décodeur.
    fn listen(&self, mel: &[f32], go: &mut dyn FnMut() -> bool) -> Option<Memory> {
        let x = self.encode(mel, go)?;
        let (mut k, mut v) = (vec![], vec![]);
        let cross = self.dec.iter().filter_map(|l| l.cross.as_ref()).map(|a| {
            a.k.wide(&self.pool, &x, &mut k);
            a.v.wide(&self.pool, &x, &mut v);
            Sound::new(&k, &v, self.heads.1, self.table.ins)
        }).collect();
        Some(Memory { cross, room: x.len() / self.table.ins, own: self.dec.iter().map(|_| (vec![], vec![])).collect(), slots: 0 })
    }

    /// Avance d'un pas chaque mot de `words`, et rend les scores des mots suivants (pour les `last` derniers).
    fn read(&mut self, m: &mut Memory, words: &[Word], last: usize) -> Vec<f32> {
        let (n, heads) = (self.table.ins, self.heads.1);
        let (d, t) = (n / heads, words.len());
        let (pool, tmp) = (&self.pool, &mut self.tmp);
        let rb = self.table.ty.row_bytes(n);
        let mut x = vec![0.0; t * n];
        for (w, x) in words.iter().zip(x.chunks_exact_mut(n)) {
            decode_fast(self.table.ty, &self.table.data()[w.id as usize * rb..][..rb], x);
            math::add(x, &self.dec_pos[(w.path.len() - 1) * n..][..n]);
        }
        for (i, l) in self.dec.iter().enumerate() {
            let y = l.own.norm.apply(&x);
            let q = l.own.q.few(pool, &y, tmp);
            let (k, v) = (l.own.k.few(pool, &y, tmp), l.own.v.few(pool, &y, tmp));
            let (mk, mv) = &mut m.own[i];
            for (all, new) in [(&mut *mk, &k), (&mut *mv, &v)] {
                all.resize(all.len().max(m.slots * n), 0.0);
                words.iter().zip(new.chunks_exact(n)).for_each(|(w, r)| all[*w.path.last().unwrap() as usize * n..][..n].copy_from_slice(r));
            }
            let y = recall(pool, &q, mk, mv, heads, d, words);
            math::add(&mut x, &l.own.o.few(pool, &y, tmp));

            let a = l.cross.as_ref().expect("le décodeur regarde le son");
            let q = a.q.few(pool, &a.norm.apply(&x), tmp);
            let y = m.cross[i].recall(pool, &q, heads, n);
            math::add(&mut x, &a.o.few(pool, &y, tmp));

            let mut y = l.up.few(pool, &l.norm.apply(&x), tmp);
            gelu(pool, &mut y);
            math::add(&mut x, &l.down.few(pool, &y, tmp));
        }
        self.table.few(pool, &self.dec_norm.apply(&x[(t - last) * n..]), tmp)
    }
}

/// L'attention de l'encodeur : chaque instant regarde tous les autres.
fn look(pool: &Pool, [q, k, v]: [&[f32]; 3], heads: usize, n: usize, near: &mut Vec<f32>, out: &mut Vec<f32>) {
    let (d, t) = (n / heads, q.len() / n);
    out.resize(t * n, 0.0);
    // Clés et valeurs de chaque tête, rangées une fois pour tous les paquets de lignes.
    let (lk, lv) = (ready_len(d, t), ready_len(t, d));
    near.resize(heads * (lk + lv), 0.0);
    let np = Out(near.as_mut_ptr());
    pool.run(heads * 2, |i| {
        let (h, at) = (i / 2 * d, i / 2 * (lk + lv));
        // SAFETY: une zone par tête et par tableau.
        unsafe {
            if i % 2 == 0 { ready(&k[h..], n, 1, d, t, np.slice(at, lk)) } else { ready(&v[h..], 1, n, t, d, np.slice(at + lk, lv)) }
        }
    });
    let o = Out(out.as_mut_ptr());
    const PART: usize = 48;
    let parts = t.div_ceil(PART);
    thread_local!(static SCORES: RefCell<Vec<f32>> = const { RefCell::new(Vec::new()) });
    pool.run(heads * parts, |i| {
        let (h, from) = (i / parts, i % parts * PART);
        let rows = PART.min(t - from);
        let (nk, nv) = near[h * (lk + lv)..][..lk + lv].split_at(lk);
        SCORES.with_borrow_mut(|s| {
            s.resize(rows * t, 0.0);
            // SAFETY: chaque tâche écrit ses lignes et les colonnes de sa tête ; `block` vérifie la matrice de droite.
            unsafe {
                block(q.as_ptr().add(from * n + h * d), n, rows, Right::Ready(nk), d, 0..t, s.as_mut_ptr(), t);
                s.chunks_exact_mut(t).for_each(|s| math::soften(s, 1.0 / (d as f32).sqrt()));
                block(s.as_ptr(), t, rows, Right::Ready(nv), t, 0..d, o.at(from * n + h * d), n);
            }
        })
    });
}

/// Le son, vu par le décodeur : clés et valeurs d'une couche, tête par tête, en demi-précision.
struct Sound {
    k: Vec<u16>,
    v: Vec<u16>,
}
impl Sound {
    fn new(k: &[f32], v: &[f32], heads: usize, n: usize) -> Sound {
        let (d, t) = (n / heads, k.len() / n);
        let turn = |x: &[f32]| {
            let mut out = vec![0u16; x.len()];
            for (r, x) in x.chunks_exact(n).enumerate() {
                for (h, x) in x.chunks_exact(d).enumerate() {
                    // SAFETY: F16C vérifié à l'ouverture ; `d` valeurs dans la zone de la tête.
                    unsafe { to_f16(x, out[(h * t + r) * d..][..d].as_mut_ptr()) };
                }
            }
            out
        };
        Sound { k: turn(k), v: turn(v) }
    }
    /// Tous les mots de `q` regardent le son en une seule lecture.
    fn recall(&self, pool: &Pool, q: &[f32], heads: usize, n: usize) -> Vec<f32> {
        let (d, t, w) = (n / heads, self.k.len() / n, q.len() / n);
        let mut out = vec![0.0; q.len()];
        let o = Out(out.as_mut_ptr());
        pool.run(heads, |h| {
            let (k, v) = (&self.k[h * t * d..][..t * d], &self.v[h * t * d..][..t * d]);
            let mut s = vec![0f32; w * t];
            for (j, k) in k.chunks_exact(d).enumerate() {
                for i in 0..w {
                    // SAFETY: `d` valeurs de chaque côté.
                    s[i * t + j] = unsafe { dot_f16(k.as_ptr(), q[i * n + h * d..][..d].as_ptr(), d) };
                }
            }
            s.chunks_exact_mut(t).for_each(|s| math::soften(s, 1.0 / (d as f32).sqrt()));
            for (j, v) in v.chunks_exact(d).enumerate() {
                for i in 0..w {
                    let s = s[i * t + j];
                    // Un instant sans poids ne change rien au résultat.
                    if s > 1e-7 {
                        // SAFETY: chaque tâche écrit la tête `h` des mots.
                        unsafe { axpy_f16(o.slice(i * n + h * d, d), s, v.as_ptr()) };
                    }
                }
            }
        });
        out
    }
}

/// Chaque mot regarde les cases de sa phrase.
fn recall(pool: &Pool, q: &[f32], k: &[f32], v: &[f32], heads: usize, d: usize, words: &[Word]) -> Vec<f32> {
    let n = heads * d;
    let mut out = vec![0.0; q.len()];
    let o = Out(out.as_mut_ptr());
    let one = |i: usize| {
        let (t, h) = (i / heads, i % heads * d);
        let q = &q[t * n + h..][..d];
        let place = |j: &u32| *j as usize * n + h;
        // SAFETY: AVX2 vérifié à l'ouverture ; `d` valeurs de chaque côté, par tranches vérifiées.
        let mut s: Vec<f32> = words[t].path.iter().map(|j| unsafe { dot_f32(k[place(j)..][..d].as_ptr(), q.as_ptr(), d) }).collect();
        math::soften(&mut s, 1.0 / (d as f32).sqrt());
        // SAFETY: chaque tâche écrit la tête d'un mot.
        let o = unsafe { o.slice(t * n + h, d) };
        for (j, s) in words[t].path.iter().zip(&s) {
            math::add_scaled(o, *s, &v[place(j)..][..d]);
        }
    };
    if words.iter().map(|w| w.path.len()).sum::<usize>() * n < 32 << 10 { (0..q.len() / d).for_each(one) } else { pool.run(q.len() / d, one) }
    out
}

// ---------------------------------------------------------------- l'écriture des mots

/// Une phrase en cours.
#[derive(Clone, Default)]
struct Line {
    path: Vec<u32>,
    said: Vec<u32>,
    score: f32,
    done: bool,
}
impl Line {
    fn mean(&self) -> f32 {
        self.score / (self.said.len() + 1) as f32
    }
}

/// Interdit les jetons impossibles ici, puis passe aux logarithmes de probabilité.
fn rules(s: &mut [f32], said: &[u32], sp: &Special, blank: Option<u32>, room: usize) {
    let no = f32::NEG_INFINITY;
    let (time, len) = (sp.time as usize, s.len());
    s[sp.start as usize..time].fill(no);
    s[(time + room + 1).min(len)..].fill(no);
    if said.is_empty() {
        // On commence toujours par un temps, dans la première seconde.
        s[..time].fill(no);
        s[(time + 51).min(len)..].fill(no);
        blank.into_iter().for_each(|b| s[b as usize] = no);
    } else {
        let is = |i: usize| said.len().checked_sub(i).is_some_and(|i| said[i] >= sp.time);
        match (is(1), said.len() < 2 || is(2)) {
            (true, true) => s[time..].fill(no),
            (true, false) => s[..sp.end as usize].fill(no),
            _ => {}
        }
        if let Some(t) = said.iter().rev().find(|t| **t >= sp.time) {
            // Le temps avance ; il ne se répète que pour enchaîner deux phrases.
            let next = if is(1) && !(said.len() < 2 || is(2)) { *t } else { t + 1 };
            s[time..next as usize].fill(no);
        }
    }
    math::log_softmax(s);
    let sum: f32 = s[time..].iter().filter(|v| **v > -30.0).map(|v| v.exp()).sum();
    let top = s[..time].iter().fold(no, |a, &b| a.max(b));
    if sum.ln() > top {
        s[..time].fill(no);
        math::log_softmax(s);
    }
}

/// Les `n` meilleurs, du plus probable au moins probable.
fn best(s: &[f32], n: usize) -> Vec<(u32, f32)> {
    let mut v: Vec<(u32, f32)> = Vec::with_capacity(n + 1);
    let mut low = f32::NEG_INFINITY;
    for (i, &x) in s.iter().enumerate() {
        if x > low {
            let at = v.partition_point(|y| y.1 >= x);
            v.insert(at, (i as u32, x));
            v.truncate(n);
            if v.len() == n {
                low = v[n - 1].1;
            }
        }
    }
    v
}

/// Une phrase qui tourne en rond utilise peu de mots différents : variété des 32 derniers, en nats.
fn variety(said: &[u32]) -> f32 {
    let end = &said[said.len().saturating_sub(32)..];
    let mut n: HashMap<u32, f32> = HashMap::new();
    end.iter().for_each(|t| *n.entry(*t).or_default() += 1.0);
    -n.values().map(|c| c / end.len() as f32).map(|p| p * p.ln()).sum::<f32>()
}

impl Ear {
    /// La langue parlée, d'après la première fenêtre.
    fn tongue(&mut self, m: &mut Memory) -> u32 {
        m.slots = m.slots.max(1);
        let s = self.read(m, &[Word { id: self.sp.start, path: &[0] }], 1);
        let from = self.sp.start as usize + 1;
        best(&s[from..from + self.sp.langs as usize], 1).first().map_or(0, |b| b.0)
    }

    /// Écrit une fenêtre. `heat` : 0 pour les phrases les plus probables, plus pour tirer au sort.
    fn write(&mut self, m: &mut Memory, prompt: &[u32], beams: usize, heat: f32, seed: &mut u64) -> (Line, f32) {
        let sp = self.sp;
        let blank = self.words.iter().position(|w| w == b" ").map(|i| i as u32);
        m.slots = prompt.len();
        let path: Vec<u32> = (0..prompt.len() as u32).collect();
        let words: Vec<Word> = prompt.iter().enumerate().map(|(i, id)| Word { id: *id, path: &path[..=i] }).collect();
        let first = prompt.iter().position(|t| *t == sp.start).unwrap_or(0);
        let all = self.read(m, &words, prompt.len() - first);
        let vocab = self.table.outs;
        let mut start = all[..vocab].to_vec();
        math::log_softmax(&mut start);
        let quiet = start[sp.silence as usize].exp();
        let mut scores = all[all.len() - vocab..].to_vec();
        let mut lines = vec![Line { path, ..Line::default() }];
        let mut done: Vec<Line> = vec![];
        for step in 0..self.max_words / 2 - 4 {
            let mut next: Vec<(usize, u32, f32)> = vec![];
            for (i, (l, s)) in lines.iter().zip(scores.chunks_exact_mut(vocab)).enumerate() {
                rules(s, &l.said, &sp, blank, m.room);
                if heat == 0.0 {
                    next.extend(best(s, beams).into_iter().map(|(t, p)| (i, t, l.score + p)));
                } else {
                    for _ in 0..if step == 0 { beams } else { 1 } {
                        let t = draw(s, heat, seed);
                        next.push((i, t, l.score + s[t as usize]));
                    }
                }
            }
            next.retain(|x| x.2.is_finite());
            next.sort_by(|a, b| b.2.total_cmp(&a.2));
            let keep = beams - if heat == 0.0 { 0 } else { done.len() };
            let mut new: Vec<Line> = vec![];
            for (i, t, score) in next.into_iter().take(keep) {
                let mut l = Line { score, ..lines[i].clone() };
                if t == sp.end {
                    l.done = true;
                    done.push(l);
                } else {
                    l.said.push(t);
                    l.path.push((m.slots + new.len()) as u32);
                    new.push(l);
                }
            }
            lines = new;
            // Une phrase ouverte moins probable que toutes les phrases finies peut encore gagner à la moyenne :
            // on s'arrête quand assez de phrases sont finies.
            if lines.is_empty() || done.len() >= beams {
                break;
            }
            m.slots += lines.len();
            let words: Vec<Word> = lines.iter().map(|l| Word { id: *l.said.last().unwrap(), path: &l.path }).collect();
            scores = self.read(m, &words, words.len());
        }
        if done.is_empty() {
            done = lines;
        }
        let l = done.into_iter().max_by(|a, b| a.mean().total_cmp(&b.mean())).unwrap_or_default();
        (l, quiet)
    }

    fn text(&self, ids: &[u32]) -> Vec<u8> {
        ids.iter().filter(|t| **t < self.sp.end).filter_map(|t| self.words.get(*t as usize)).flatten().copied().collect()
    }

    /// Transcrit un son mono à 16 kHz. `watch` reçoit l'avancement et rend faux pour arrêter.
    pub fn hear(&mut self, sound: &[f32], o: &Options, watch: &mut dyn FnMut(f32) -> bool) -> Result<Heard, String> {
        let sp = self.sp;
        let room = o.room.clamp(64, WINDOW / STEP);
        let wide = room * STEP;
        let end = sound.len() / HOP;
        let mel = spectrum(&self.pool, sound, &self.filters, self.mels);
        let mut lang = LANGS.split(' ').position(|l| l == o.lang).map(|i| i as u32).filter(|i| *i < sp.langs);
        let mut out = Heard::default();
        let (mut at, mut past, mut seed) = (0, Vec::<u32>::new(), 0x9e37_79b9_7f4a_7c15u64);
        // Moins d'un dixième de seconde ne contient aucun mot.
        while at + 10 <= end {
            let mut go = || watch(at as f32 / end as f32);
            let mut m = self.listen(&mel[at * self.mels..][..wide * self.mels], &mut go).ok_or("Arrêté.")?;
            if lang.is_none() && sp.langs > 0 {
                lang = Some(self.tongue(&mut m));
            }
            let mut chosen = None;
            for heat in [0.0, 0.4, 0.8] {
                let mut prompt = vec![];
                if !past.is_empty() && heat < 0.5 {
                    prompt.push(sp.before);
                    prompt.extend(&past[past.len().saturating_sub(self.max_words / 2 - 1)..]);
                }
                prompt.push(sp.start);
                if let Some(l) = lang {
                    prompt.extend([sp.start + 1 + l, sp.transcribe]);
                }
                let (l, quiet) = self.write(&mut m, &prompt, o.beams.max(1), heat, &mut seed);
                let round = l.said.len() > 32 && variety(&l.said) < 2.4;
                let good = l.mean() >= -1.0 && !round && l.done;
                chosen = Some((l, quiet, heat));
                if good || quiet > 0.6 && !round {
                    break;
                }
            }
            let (l, quiet, heat) = chosen.expect("au moins un essai");
            let left = wide.min(end - at);
            if quiet > 0.6 && l.mean() < -1.0 {
                at += left;
                continue;
            }
            let (parts, used) = cut(&l.said, sp.time, left);
            for (a, b, ids) in parts {
                let text = String::from_utf8_lossy(&self.text(ids)).into_owned();
                if !text.trim().is_empty() {
                    let time = |x: usize| (at + x).min(end) as f32 * HOP as f32 / RATE as f32;
                    out.segments.push(Segment { from: time(a), to: time(b), text });
                }
            }
            if heat >= 0.5 {
                past.clear();
            }
            past.extend(l.said.iter().filter(|t| **t < sp.end));
            at += used;
        }
        out.lang = lang.and_then(|l| LANGS.split(' ').nth(l as usize)).unwrap_or("en").into();
        watch(1.0);
        Ok(out)
    }
}

/// Un tirage au sort parmi les logarithmes de probabilité `s`.
fn draw(s: &[f32], heat: f32, seed: &mut u64) -> u32 {
    let top = s.iter().fold(f32::MIN, |a, &b| a.max(b));
    let p = |v: f32| if v < top - 12.0 * heat { 0.0 } else { ((v - top) / heat).exp() };
    let sum: f32 = s.iter().map(|v| p(*v)).sum();
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    let mut x = (*seed >> 40) as f32 / (1u64 << 24) as f32 * sum;
    let mut pick = 0;
    for (i, v) in s.iter().enumerate() {
        let v = p(*v);
        if v > 0.0 {
            pick = i;
            x -= v;
            if x < 0.0 {
                break;
            }
        }
    }
    pick as u32
}

/// Découpe ce qui a été écrit aux jetons de temps : (début, fin, mots) en colonnes, et ce qui a été entendu en tout.
fn cut(said: &[u32], time: u32, left: usize) -> (Vec<(usize, usize, &[u32])>, usize) {
    let col = |t: u32| ((t - time) as usize * STEP).min(left);
    let mut out = vec![];
    let (mut from, mut start) = (0, None);
    let mut last = 0;
    for (i, &t) in said.iter().enumerate().filter(|(_, t)| **t >= time) {
        if let Some(a) = start.filter(|_| i > from) {
            out.push((a, col(t), &said[from..i]));
            last = col(t);
        }
        (from, start) = (i + 1, Some(col(t)));
    }
    let n = said.len();
    let pair = n >= 2 && said[n - 1] >= time && said[n - 2] >= time;
    if from < n {
        // La fin n'a pas de temps : sans phrase finie avant elle, elle va jusqu'au bout ; sinon on la réécoute.
        if last == 0 {
            out.push((start.unwrap_or(0), left, &said[from..]));
            last = left;
        }
    } else if !pair {
        // Une seule marque de temps à la fin : plus rien n'est dit après.
        last = left;
    }
    // Toujours avancer, même si le modèle n'a rien écrit d'utile.
    (out, if last < 10 { left } else { last })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn special_tokens_follow_the_vocabulary() {
        let s = Special::new(51865);
        assert_eq!((s.end, s.start, s.langs, s.transcribe, s.before, s.silence, s.time), (50257, 50258, 99, 50359, 50361, 50362, 50364));
        assert_eq!((Special::new(51866).langs, Special::new(51866).time), (100, 50365));
        assert_eq!((Special::new(51864).end, Special::new(51864).langs, Special::new(51864).time), (50256, 0, 50363));
        assert_eq!(LANGS.split(' ').count(), 100);
    }

    #[test]
    fn cuts_at_the_marks() {
        let t = |x: u32| 1000 + x;
        // deux phrases, la troisième coupée : on reprend à la fin de la deuxième
        let s = [t(0), 1, 2, t(50), t(50), 3, t(90), t(90), 4];
        let (p, used) = cut(&s, 1000, 3000);
        assert_eq!(p, vec![(0, 100, &s[1..3]), (100, 180, &s[5..6])]);
        assert_eq!(used, 180);
        // une seule marque finale : la fenêtre est terminée
        assert_eq!(cut(&[t(0), 1, t(50)], 1000, 700), (vec![(0, 100, &[1][..])], 700));
        assert_eq!(cut(&[t(0), 1, 2], 1000, 700), (vec![(0, 700, &[1, 2][..])], 700));
        assert_eq!(cut(&[], 1000, 700).1, 700);
    }

    #[test]
    fn spectrum_finds_the_note() {
        // Un filtre par fréquence : la note de 1000 Hz tombe sur la raie 25.
        let mut f = vec![0.0; BINS * BINS];
        (0..BINS).for_each(|i| f[i * BINS + i] = 1.0);
        let x: Vec<f32> = (0..RATE).map(|i| (i as f32 * 1000.0 / RATE as f32 * std::f32::consts::TAU).sin()).collect();
        let m = spectrum(&Pool::new(2), &x, &f, BINS);
        assert_eq!(m.len(), (100 + WINDOW) * BINS);
        assert_eq!(best(&m[50 * BINS..][..BINS], 1)[0].0, 25);
    }

    #[test]
    fn broken_files_are_refused() {
        let p = std::env::temp_dir().join(format!("cstudio-ear-{}", std::process::id()));
        for b in [&b"rien"[..], b"lmgg", &[0x6c, 0x6d, 0x67, 0x67, 255, 255, 255, 255]] {
            std::fs::write(&p, b).unwrap();
            assert!(Ear::open(&p, 1).is_err());
        }
        std::fs::remove_file(&p).unwrap();
    }
}
