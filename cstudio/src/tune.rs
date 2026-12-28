//! Musique et bruitages : les petits modèles Stable Audio 3, calculés sur le processeur. Un texte passe dans T5Gemma,
//! un transformeur débruite le son en quelques étapes, puis un décodeur en fait deux canaux à 44,1 kHz.
//!
//! La mémoire suit les besoins : chaque réseau est lu quand son tour vient et rendu ensuite, seuls les mots utiles de
//! la table de T5Gemma sont lus, et le décodeur avance par fenêtres. Ce qui ne change pas d'une étape à l'autre
//! (le texte vu par chaque couche, l'apport de la retouche quand il n'y en a pas) n'est calculé qu'une fois.

use crate::gemm::{Right, block};
use crate::gguf::Gguf;
use crate::layers::{Keys, Linear, rows};
use crate::math;
use crate::pool::{Out, Pool};
use crate::quant::{Ty, decode_fast};
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const RATE: usize = 44_100;
/// Échantillons par image de son latente, et valeurs de chacune.
const FRAME: usize = 4096;
const IO: usize = 256;
/// Silence que le modèle peut composer après la fin demandée, pour ne pas être forcé de conclure.
const MARGIN: usize = 6;
/// Images décodées à la fois : la mémoire du décodeur ne dépend pas de la durée.
const WINDOW: usize = 64;
/// Secondes que le modèle compose d'un seul tenant ; au-delà, durée d'un passage, secondes réécoutées pour enchaîner
/// et secondes jetées à la fin, là où il est tenté de conclure.
const WHOLE: usize = 120;
const PASS: usize = 90;
const HEARD: usize = 20;
const TAIL: usize = 10;
/// Secondes où un silence est une fin normale.
const ENDING: usize = 10;
/// Durée la plus longue d'un morceau, en secondes.
pub const LONGEST: u32 = 600;

pub struct Files {
    pub dit: PathBuf,
    pub decoder: PathBuf,
    pub cond: PathBuf,
    pub text: PathBuf,
    pub words: PathBuf,
}
pub struct Options<'a> {
    pub prompt: &'a str,
    pub secs: u32,
    pub seed: u64,
    pub steps: usize,
    pub threads: usize,
}
/// Où en est le calcul. Rendre `false` l'arrête.
pub enum Event<'a> {
    /// Rien de neuf : l'occasion de s'arrêter.
    Pulse,
    /// Le texte est compris.
    Text,
    /// Étape finie, sur combien.
    Step(usize, usize),
    /// Fenêtre de son finie, sur combien.
    Sound(usize, usize),
    /// Valeur intermédiaire, pour comparer à une référence.
    Value(&'a str, &'a [f32]),
}
const STOPPED: &str = "Arrêté.";
fn tell(watch: &mut dyn FnMut(Event) -> bool, e: Event) -> Result<(), String> {
    if watch(e) { Ok(()) } else { Err(STOPPED.into()) }
}

/// Un morceau tel que le modèle le voit, 256 valeurs par image : de quoi le prolonger sans jamais le recoder.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Score {
    pub frames: Vec<f32>,
    /// Volume appliqué au son.
    pub gain: f32,
}
pub struct Piece {
    pub score: Score,
    /// Échantillons du morceau prolongé qui restent valables : `sound` prend la suite.
    pub kept: usize,
    /// Deux canaux entrelacés, prêts à être écrits.
    pub sound: Vec<i16>,
}

/// Durée couverte par une partition, en secondes.
pub fn length(s: &Score) -> f64 {
    (s.frames.len() / IO * FRAME) as f64 / RATE as f64
}
/// Le début d'une partition, jusqu'à `secs` secondes au plus.
pub fn cut(s: &Score, secs: u32) -> Score {
    let n = (secs as usize * RATE / FRAME / 2 * 2 * IO).min(s.frames.len());
    Score { frames: s.frames[..n].to_vec(), gain: s.gain }
}

/// Un passage du modèle sur une partie du morceau.
#[derive(Debug, PartialEq)]
struct Part {
    /// Première image vue, images déjà composées parmi celles vues, et images calculées en tout.
    from: usize,
    known: usize,
    canvas: usize,
    /// Images gardées depuis `from`.
    keep: usize,
    /// Durée annoncée au modèle : c'est elle qui lui fait composer une fin.
    secs: usize,
}

/// Images qu'il faut pour `secs` secondes. Le décodeur les prend deux par deux.
fn images(secs: usize) -> usize {
    (secs * RATE).div_ceil(FRAME).next_multiple_of(2)
}

/// Découpe `secs` secondes, dont `done` images existent déjà. Chaque passage réécoute la fin du précédent ; seul le
/// dernier conclut.
fn parts(done: usize, secs: usize) -> Vec<Part> {
    let total = images(secs);
    let (whole, full, heard, tail) = (images(WHOLE), images(PASS), images(HEARD), images(TAIL));
    let (mut at, mut out) = (done, vec![]);
    while at < total {
        let known = at.min(heard);
        let from = at - known;
        let left = total - from;
        // La durée annoncée est celle qui reste, pas celle du passage : sinon il conclut et laisse un silence.
        let told = secs - from * FRAME / RATE;
        if left <= whole {
            out.push(Part { from, known, canvas: images(told + MARGIN), keep: left, secs: told });
            break;
        }
        // Il doit rester assez de neuf au dernier passage pour amener une fin.
        let keep = (full - tail).min(left - heard) / 2 * 2;
        out.push(Part { from, known, canvas: keep + tail, keep, secs: told.min(380) });
        at = from + keep;
    }
    out
}

/// Où couper si le son se tait trop tôt entre les images `from` et `to` : juste avant que la musique ne retombe, sans
/// toucher à ce qui précède `floor`.
fn early_end(x: &[f32], floor: usize, from: usize, to: usize) -> Option<usize> {
    let size = RATE / 4 * 2;
    let level: Vec<f32> = x.chunks_exact(size).map(|c| 10.0 * (c.iter().map(|v| v * v).sum::<f32>() / size as f32 + 1e-9).log10()).collect();
    let mut order = level.clone();
    order.sort_by(f32::total_cmp);
    let usual = *order.get(order.len() / 2)?;
    let block = |image: usize| image * FRAME * 2 / size;
    let (least, floor) = (floor, block(floor));
    let (from, to) = (block(from), block(to).min(level.len()));
    // Une seconde et demie très en dessous du niveau habituel : plus court, c'est un arrêt voulu, la musique repart.
    let quiet = (from..to.saturating_sub(5)).find(|i| level[*i..i + 6].iter().all(|l| *l < usual - 18.0))?;
    let start = (floor..quiet).rev().find(|i| level[*i] > usual - 9.0).map_or(floor, |i| i.saturating_sub(4).max(floor));
    Some((start * size / 2 / FRAME / 2 * 2).max(least))
}

/// Compose un morceau de `o.secs` secondes, ou la suite de `before` jusqu'à cette durée.
pub fn compose(f: &Files, o: &Options, before: Option<Score>, watch: &mut dyn FnMut(Event) -> bool) -> Result<Piece, String> {
    if !crate::ear::cpu_ok() {
        return Err("Ce processeur est trop ancien : AVX2 est nécessaire.".into());
    }
    if o.secs == 0 || o.secs > LONGEST || o.steps == 0 {
        return Err("Durée ou nombre d'étapes impossible.".into());
    }
    let pool = &Pool::new(o.threads);
    let want = o.secs as usize * RATE;
    let total = images(o.secs as usize);
    let (mut z, gain) = before.map_or((vec![], None), |s| (s.frames, Some(s.gain)));
    let done = z.len() / IO;
    if z.len() % IO != 0 || done % 2 != 0 || done >= total || z.iter().any(|v| !v.is_finite()) {
        return Err("Ce morceau ne peut pas être prolongé.".into());
    }

    let mut noise = Noise::new(o.seed);
    // Le décodeur regarde deux images plus loin : les dernières d'avant sont refaites avec leur nouvelle suite.
    let first = done.saturating_sub(4);
    let mut out = Vec::new();
    let (mut gone, mut redone) = (0, 0);
    while z.len() < total * IO {
        let at = z.len() / IO;
        let plan = parts(at, o.secs as usize);
        let p = &plan[0];
        let steps = gone + o.steps * plan.len();
        let cond = Conditions::read(f, pool, o.prompt, p.secs as f32)?;
        tell(watch, Event::Value("cross", &cond.cross))?;
        if gone == 0 {
            tell(watch, Event::Text)?;
        }
        let known = &z[p.from * IO..];
        let t = p.canvas;
        let mut x = noise.draw(t);
        tell(watch, Event::Value("noise0", &x))?;
        let mut net = Denoiser::open(&f.dit, pool, &cond, t, known)?;
        let times = schedule(o.steps);
        for (i, w) in times.windows(2).enumerate() {
            let v = net.run(pool, &x, w[0], &mut || watch(Event::Pulse)).ok_or(STOPPED)?;
            tell(watch, Event::Value(&format!("step{i}_v"), &v))?;
            let fresh = noise.draw(t);
            for ((x, v), n) in x.iter_mut().zip(&v).zip(&fresh) {
                *x = (1.0 - w[1]) * (*x - w[0] * v) + w[1] * n;
            }
            // Ce qui est déjà composé ne bouge pas : seul son bruit suit celui du reste.
            for ((x, z), n) in x.iter_mut().zip(known).zip(&fresh) {
                *x = (1.0 - w[1]) * z + w[1] * n;
            }
            gone += 1;
            tell(watch, Event::Step(gone, steps))?;
        }
        drop(net);
        tell(watch, Event::Value("latent", &x))?;
        let new = known.len()..p.keep * IO;
        z.extend_from_slice(&x[new]);

        let dec = Decoder::open(&f.decoder)?;
        let end = z.len() / IO;
        let start = first + out.len() / (FRAME * 2);
        let windows = (end - start).div_ceil(WINDOW);
        for k in 0..windows {
            let from = start + k * WINDOW;
            dec.run(pool, &z, from..(from + WINDOW).min(end), &mut out);
            tell(watch, if end == total { Event::Sound(k + 1, windows) } else { Event::Pulse })?;
        }
        // Un passage peut conclure trop tôt : on coupe avant cette fin et on recompose la suite.
        if (at > 0 || end < total) && redone < 4 {
            let until = if end == total { end.saturating_sub(images(ENDING)) } else { end };
            if let Some(cut) = early_end(&out, done - first, at - first, until.saturating_sub(first)) {
                redone += 1;
                // Trop peu de neuf : autant refaire tout le passage.
                let cut = first + cut;
                z.truncate(if (at..at + images(8)).contains(&cut) { at } else { cut } * IO);
            }
        }
        let end = z.len() / IO;
        if end < total {
            out.truncate(end.saturating_sub(first + 4) * FRAME * 2);
        }
    }
    let kept = first * FRAME;
    out.truncate((want - kept) * 2);
    let gain = gain.unwrap_or_else(|| level(&out));
    Ok(Piece { score: Score { frames: z, gain }, kept, sound: finish(&out, gain) })
}

/// Le volume qui amène les crêtes à +2 dB.
fn level(x: &[f32]) -> f32 {
    let peak = x.iter().fold(0f32, |a, v| a.max(v.abs()));
    if peak > 1e-6 { 10f32.powf(2.0 / 20.0) / peak } else { 1.0 }
}
/// Applique le volume, puis adoucit ce qui dépasse sous -0,3 dB.
fn finish(x: &[f32], gain: f32) -> Vec<i16> {
    let top = 10f32.powf(-0.3 / 20.0);
    let knee = 0.8 * top;
    x.iter()
        .map(|v| {
            let v = v * gain;
            let a = v.abs();
            let a = if a > knee { knee + (top - knee) * ((a - knee) / (top - knee)).tanh() } else { a };
            (a.copysign(v) * 32767.0).round() as i16
        })
        .collect()
}

/// Les instants du débruitage, de 1 (bruit) à 0 (son).
fn schedule(steps: usize) -> Vec<f32> {
    (0..=steps)
        .map(|i| match i {
            0 => 1.0,
            i if i == steps => 0.0,
            i => {
                let t = 1.0 - i as f32 / steps as f32;
                1.0 / (1.0 + (2.0 - t * (2.0 + 6.2)).exp())
            }
        })
        .collect()
}

/// Cosinus puis sinus de `t`, à des fréquences réparties de `low` à `high`.
fn waves(t: f32, n: usize, low: f32, high: f32) -> Vec<f32> {
    let half = n / 2;
    let arg = |i: usize| {
        let ramp = if half > 1 { i as f32 / (half - 1) as f32 } else { 0.0 };
        t * (ramp * (high.ln() - low.ln()) + low.ln()).exp() * std::f32::consts::TAU
    };
    (0..half).map(|i| arg(i).cos()).chain((0..half).map(|i| arg(i).sin())).collect()
}

// ---------------------------------------------------------------- le hasard

/// La même suite que PyTorch sur une carte NVIDIA (Philox 4x32-10) : une graine donne le même morceau que les autres
/// logiciels qui utilisent ce modèle.
struct Noise {
    seed: u64,
    at: u64,
}
impl Noise {
    /// Blocs de 256 valeurs que la carte de référence calcule à la fois.
    const GRID: usize = 288;

    fn new(seed: u64) -> Noise {
        Noise { seed, at: 0 }
    }
    /// `t` lignes de `IO` valeurs normales.
    fn draw(&mut self, t: usize) -> Vec<f32> {
        let n = t * IO;
        let step = 256 * n.div_ceil(256).min(Self::GRID);
        let trips = (n - 1) / (4 * step) + 1;
        let mut out = vec![0.0; n];
        for i in 0..step {
            for j in 0..trips {
                let c = self.at / 4 + j as u64;
                let r = philox([c as u32, (c >> 32) as u32, i as u32, 0], self.seed);
                let (a, b) = (bell(r[0], r[1]), bell(r[2], r[3]));
                for (k, v) in [a.0, a.1, b.0, b.1].into_iter().enumerate() {
                    let l = i + (j * 4 + k) * step;
                    if l < n {
                        // La référence range par canal, puis par instant.
                        out[l % t * IO + l / t] = v;
                    }
                }
            }
        }
        self.at += trips as u64 * 4;
        out
    }
}
fn philox(mut c: [u32; 4], seed: u64) -> [u32; 4] {
    let (mut a, mut b) = (seed as u32, (seed >> 32) as u32);
    for _ in 0..10 {
        let (p, q) = (0xD251_1F53u64 * c[0] as u64, 0xCD9E_8D57u64 * c[2] as u64);
        c = [(q >> 32) as u32 ^ c[1] ^ a, q as u32, (p >> 32) as u32 ^ c[3] ^ b, p as u32];
        (a, b) = (a.wrapping_add(0x9E37_79B9), b.wrapping_add(0xBB67_AE85));
    }
    c
}
fn bell(a: u32, b: u32) -> (f32, f32) {
    let u = a as f32 * 2.328_306_4e-10 + 1.164_153_2e-10;
    let v = b as f32 * 1.462_918_1e-9 + 7.314_590_4e-10;
    let s = (-2.0 * u.ln()).sqrt();
    (s * v.sin(), s * v.cos())
}

// ---------------------------------------------------------------- lecture des fichiers

struct Weights {
    g: Gguf,
    f: File,
    name: String,
}
impl Weights {
    fn open(p: &Path) -> Result<Weights, String> {
        let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let bad = |e: std::io::Error| format!("{name} ne s'ouvre pas : {e}");
        Ok(Weights { g: Gguf::open(p).map_err(bad)?, f: File::open(p).map_err(bad)?, name })
    }
    fn int(&self, k: &str) -> Result<usize, String> {
        self.g.int(k).and_then(|v| usize::try_from(v).ok()).ok_or_else(|| format!("{} : il manque {k}.", self.name))
    }
    fn float(&self, k: &str) -> Result<f32, String> {
        self.g.float(k).ok_or_else(|| format!("{} : il manque {k}.", self.name))
    }
    fn has(&self, k: &str) -> bool {
        self.g.tensors.contains_key(k)
    }
    /// Les lignes demandées d'un tenseur, telles qu'elles sont dans le fichier.
    fn raw(&self, k: &str, dims: &[usize], lines: std::ops::Range<usize>) -> Result<(Ty, Vec<u8>), String> {
        let t = self.g.tensors.get(k).ok_or_else(|| format!("{} : il manque {k}.", self.name))?;
        let ty = t.ty().filter(|_| t.dims == dims).ok_or_else(|| format!("{} : {k} n'a pas la forme attendue ({:?}).", self.name, t.dims))?;
        let rb = ty.row_bytes(dims[0]);
        let mut b = vec![0; rb * lines.len()];
        let mut f = &self.f;
        f.seek(SeekFrom::Start(t.offset + (rb * lines.start) as u64)).and_then(|_| f.read_exact(&mut b)).map_err(|e| format!("{} : {e}", self.name))?;
        Ok((ty, b))
    }
    fn plain(&self, k: &str, dims: &[usize]) -> Result<Vec<f32>, String> {
        let lines = dims[1..].iter().product();
        let (ty, b) = self.raw(k, dims, 0..lines)?;
        let mut out = vec![0.0; dims[0] * lines];
        b.chunks_exact(ty.row_bytes(dims[0])).zip(out.chunks_exact_mut(dims[0])).for_each(|(b, o)| decode_fast(ty, b, o));
        Ok(out)
    }
    fn linear(&self, k: &str, ins: usize, outs: usize) -> Result<Linear, String> {
        let (ty, b) = self.raw(&format!("{k}.weight"), &[ins, outs], 0..outs)?;
        let bias = format!("{k}.bias");
        let bias = if self.has(&bias) { self.plain(&bias, &[outs])? } else { vec![] };
        Ok(Linear { ty, all: Arc::new(b), at: 0, bias, ins, outs })
    }
}

/// Deux couches séparées par une SiLU.
fn two(pool: &Pool, a: &Linear, b: &Linear, x: &[f32]) -> Vec<f32> {
    let (mut y, mut out) = (vec![], vec![]);
    a.wide(pool, x, &mut y);
    let ones = vec![1.0; y.len()];
    math::silu_mul(&mut y, &ones);
    b.wide(pool, &y, &mut out);
    out
}

/// `f` porte deux moitiés par ligne : la seconde, passée par une SiLU, multiplie la première.
fn gated(pool: &Pool, f: &[f32], wide: usize, out: &mut Vec<f32>) {
    let half = wide / 2;
    out.resize(f.len() / 2, 0.0);
    rows(pool, out, half, |i, o| {
        let (v, g) = f[i * wide..][..wide].split_at(half);
        o.copy_from_slice(g);
        math::silu_mul(o, v);
    });
}

/// Rotation des `2 * half` premières valeurs de chaque tête selon la position.
struct Turn {
    half: usize,
    cos: Vec<f32>,
    sin: Vec<f32>,
}
impl Turn {
    fn new(t: usize, half: usize, base: f32) -> Turn {
        let arg = |i: usize| (i / half) as f32 * base.powf(-((i % half) as f32) / half as f32);
        Turn { half, cos: (0..t * half).map(|i| arg(i).cos()).collect(), sin: (0..t * half).map(|i| arg(i).sin()).collect() }
    }
    fn apply(&self, t: usize, x: &mut [f32]) {
        let h = self.half;
        let (a, b) = x[..2 * h].split_at_mut(h);
        for (((a, b), c), s) in a.iter_mut().zip(b).zip(&self.cos[t * h..]).zip(&self.sin[t * h..]) {
            (*a, *b) = (*a * c - *b * s, *a * s + *b * c);
        }
    }
}

// ---------------------------------------------------------------- le texte

struct Conditions {
    /// Une ligne par mot, complétée à 256, puis la durée.
    cross: Vec<f32>,
    dim: usize,
    /// La durée seule.
    global: Vec<f32>,
}
impl Conditions {
    fn read(f: &Files, pool: &Pool, prompt: &str, secs: f32) -> Result<Conditions, String> {
        let w = Weights::open(&f.text)?;
        let (n, room) = (w.int("t5g.dim")?, w.int("t5g.max_length")?);
        let mut ids = Words::open(&f.words)?.ids(prompt);
        ids.truncate(room);
        let mut cross = encode(&w, pool, &ids)?;

        let c = Weights::open(&f.cond)?;
        let empty = c.plain("te.padding_embedding", &[n])?;
        (ids.len()..room).for_each(|_| cross.extend_from_slice(&empty));
        let (low, high, size) = (c.float("t5g.secs_min")?, c.float("t5g.secs_max")?, c.int("t5g.secs_dim")?);
        let at = (secs.clamp(low, high) - low) / (high - low);
        let mut global = vec![];
        c.linear("te.secs", size, n)?.wide(pool, &waves(at, size, 0.5, 10_000.0), &mut global);
        cross.extend_from_slice(&global);
        Ok(Conditions { cross, dim: n, global })
    }
}

/// L'encodeur T5Gemma, sur les seuls mots du texte : le remplissage serait masqué de toute façon.
fn encode(w: &Weights, pool: &Pool, ids: &[u32]) -> Result<Vec<f32>, String> {
    let (n, layers, heads, d) = (w.int("t5g.dim")?, w.int("t5g.layers")?, w.int("t5g.heads")?, w.int("t5g.head_dim")?);
    let (wide, vocab) = (w.int("t5g.intermediate")?, w.int("t5g.vocab")?);
    let (eps, cap) = (w.float("t5g.eps")?, w.float("t5g.attn_softcap")?);
    let scale = w.float("t5g.normalizer")?;
    let k = 1.0 / w.float("t5g.query_scalar")?.sqrt() / cap;
    if heads * d != n || d % 2 != 0 || d == 0 {
        return Err(format!("{} : forme inconnue.", w.name));
    }
    let t = ids.len();
    let mut x = vec![0.0; t * n];
    for (id, x) in ids.iter().zip(x.chunks_exact_mut(n)) {
        let id = *id as usize;
        let (ty, b) = w.raw("te.embed.weight", &[n, vocab], id..id + 1)?;
        decode_fast(ty, &b, x);
        x.iter_mut().for_each(|v| *v *= scale);
    }
    if t == 0 {
        return Ok(x);
    }
    let turn = Turn::new(t, d / 2, w.float("t5g.rope_theta")?);
    let norm = |x: &[f32], g: &[f32], out: &mut Vec<f32>| {
        out.resize(x.len(), 0.0);
        rows(pool, out, n, |i, o| math::rms_norm(&x[i * n..][..n], g, eps, o));
    };
    let [mut y, mut q, mut kk, mut v, mut z] = [const { Vec::new() }; 5];
    let mut keys = Keys::default();
    for l in 0..layers {
        let lin = |s: &str, a, b| w.linear(&format!("te.{l}.{s}"), a, b);
        let gain = |s: &str| w.plain(&format!("te.{l}.{s}.weight"), &[n]);
        norm(&x, &gain("attn_norm")?, &mut y);
        lin("q", n, n)?.wide(pool, &y, &mut q);
        lin("k", n, n)?.wide(pool, &y, &mut kk);
        lin("v", n, n)?.wide(pool, &y, &mut v);
        for m in [&mut q, &mut kk] {
            rows(pool, m, n, |i, r| r.chunks_exact_mut(d).for_each(|h| turn.apply(i, h)));
        }
        keys.set(pool, &kk, &v, n, heads, d);
        keys.look(pool, &q, n, &mut y, |s| {
            math::tanh(s, k);
            math::soften(s, cap);
        });
        lin("o", n, n)?.wide(pool, &y, &mut z);
        norm(&z, &gain("attn_post_norm")?, &mut y);
        math::add(&mut x, &y);

        norm(&x, &gain("ffn_norm")?, &mut y);
        lin("gate", n, wide)?.wide(pool, &y, &mut q);
        lin("up", n, wide)?.wide(pool, &y, &mut v);
        rows(pool, &mut q, wide, |i, r| {
            math::gelu_tanh(r);
            r.iter_mut().zip(&v[i * wide..]).for_each(|(a, b)| *a *= b);
        });
        lin("down", wide, n)?.wide(pool, &q, &mut z);
        norm(&z, &gain("ffn_post_norm")?, &mut y);
        math::add(&mut x, &y);
    }
    norm(&x, &w.plain("te.norm.weight", &[n])?, &mut y);
    Ok(y)
}

/// Le découpage en mots de Gemma : on fusionne d'abord les paires les plus fréquentes.
struct Words {
    ids: HashMap<String, u32>,
    ranks: HashMap<String, u32>,
    start: Option<u32>,
    unknown: u32,
}
impl Words {
    fn open(p: &Path) -> Result<Words, String> {
        let mut w = Weights::open(p)?;
        let mut take = |k: &str| match w.g.meta.remove(k) {
            // À l'envers : si un mot est là deux fois, le premier numéro l'emporte.
            Some(crate::gguf::Val::Strs(s)) if !s.is_empty() => Ok((0..s.len() as u32).zip(s).rev().map(|(i, s)| (s, i)).collect::<HashMap<_, _>>()),
            _ => Err(format!("{} : il manque {k}.", w.name)),
        };
        let (ids, ranks) = (take("tok.tokens")?, take("tok.merges")?);
        let id = |k: &str, d: i64| w.g.int(k).unwrap_or(d) as u32;
        Ok(Words { ids, ranks, start: (id("tok.add_bos", 0) != 0).then(|| id("tok.bos_id", 2)), unknown: id("tok.unk_id", 3) })
    }
    fn ids(&self, text: &str) -> Vec<u32> {
        let mut parts: Vec<String> = text.chars().map(|c| if c == ' ' { '\u{2581}' } else { c }.to_string()).collect();
        while let Some((_, i)) = parts.windows(2).enumerate().filter_map(|(i, p)| Some((*self.ranks.get(&format!("{} {}", p[0], p[1]))?, i))).min() {
            let next = parts.remove(i + 1);
            parts[i].push_str(&next);
        }
        let mut out: Vec<u32> = self.start.into_iter().collect();
        for p in &parts {
            match self.ids.get(p) {
                Some(i) => out.push(*i),
                None => out.extend(p.bytes().map(|b| self.ids.get(&format!("<0x{b:02X}>")).copied().unwrap_or(self.unknown))),
            }
        }
        out
    }
}

// ---------------------------------------------------------------- le débruitage

struct Block {
    /// Six réglages de `n` valeurs, auxquels s'ajoute l'instant : échelle, décalage et porte, pour l'attention puis le reste.
    base: Vec<f32>,
    norms: [Vec<f32>; 3],
    /// Pour les questions puis les clés : attention propre, attention au texte.
    own: [Vec<f32>; 2],
    ask: Vec<f32>,
    qkv: Linear,
    own_out: Linear,
    q: Linear,
    text_out: Linear,
    up: Linear,
    down: Linear,
    text: Keys,
    /// Ce que la branche de retouche ajoute aux images à composer, puis à chacune des images déjà connues.
    still: Vec<f32>,
    told: Vec<f32>,
}
struct Denoiser {
    n: usize,
    heads: usize,
    d: usize,
    eps: (f32, f32),
    waves: (usize, f32, f32),
    memory: Vec<f32>,
    time: [Linear; 2],
    mix: [Linear; 2],
    global: Vec<f32>,
    ends: [Linear; 4],
    blocks: Vec<Block>,
    turn: Turn,
}

impl Denoiser {
    fn open(p: &Path, pool: &Pool, c: &Conditions, t: usize, heard: &[f32]) -> Result<Denoiser, String> {
        let w = Weights::open(p)?;
        let (n, heads, d, depth) = (w.int("dit.dim")?, w.int("dit.heads")?, w.int("dit.head_dim")?, w.int("dit.depth")?);
        let (memory, turned, tw) = (w.int("dit.mem_tokens")?, w.int("dit.rot")?, w.int("dit.time_dim")?);
        let known = w.int("dit.differential")? == 0 && w.int("dit.io")? == IO && w.int("dit.cond_dim")? == c.dim;
        if !known || heads * d != n || turned > d || turned < 2 || turned % 2 != 0 || depth > 64 {
            return Err(format!("{} : forme inconnue.", w.name));
        }
        let eps = (w.float("dit.norm_eps")?, w.float("dit.qk_eps")?);
        let pair = |s: &str, a, b, c| Ok::<_, String>([w.linear(&format!("dit.{s}.0"), a, b)?, w.linear(&format!("dit.{s}.2"), b, c)?]);
        let [a, b] = pair("cond_embed", c.dim, n, n)?;
        let text = two(pool, &a, &b, &c.cross);
        let [a, b] = pair("global_embed", c.dim, n, n)?;
        let global = two(pool, &a, &b, &c.global);
        // Pour chaque image connue : 1, puis ses valeurs. Les autres seraient à zéro.
        let hints: Vec<f32> = heard.chunks_exact(IO).flat_map(|z| std::iter::once(1.0).chain(z.iter().copied())).collect();
        if !hints.is_empty() && !w.has("dit.0.local.0.weight") {
            return Err("Ce modèle ne sait pas prolonger un morceau.".into());
        }
        let mut kv = vec![];
        let mut blocks = vec![];
        for l in 0..depth {
            let k = |s: &str| format!("dit.{l}.{s}");
            let gain = |s: &str, n| w.plain(&k(&format!("{s}.gamma")), &[n]);
            let lin = |s: &str, a, b| w.linear(&k(s), a, b);
            lin("cross.kv", n, 2 * n)?.wide(pool, &text, &mut kv);
            let gk = gain("cross.k_norm", d)?;
            rows(pool, &mut kv, 2 * n, |_, r| r[..n].chunks_exact_mut(d).for_each(|h| math::rms_scale(h, &gk, eps.1)));
            let mut keys = Keys::default();
            keys.set(pool, &kv, &kv[n..], 2 * n, heads, d);
            let (mut still, mut told) = (vec![], vec![]);
            if w.has(&k("local.0.weight")) {
                let last = lin("local.2", n, n)?;
                let mut y = w.plain(&k("local.0.bias"), &[n])?;
                math::silu_mul(&mut y, &vec![1.0; n]);
                last.wide(pool, &y, &mut still);
                if !hints.is_empty() {
                    told = two(pool, &lin("local.0", IO + 1, n)?, &last, &hints);
                }
            }
            let wide = w.g.tensors.get(&k("ff.proj.weight")).and_then(|t| t.dims.get(1)).copied().filter(|w| w % 2 == 0).ok_or("Modèle de musique incomplet.")?;
            blocks.push(Block {
                base: w.plain(&k("ssg"), &[6 * n])?,
                norms: [gain("pre_norm", n)?, gain("cross_norm", n)?, gain("ff_norm", n)?],
                own: [gain("self.q_norm", d)?, gain("self.k_norm", d)?],
                ask: gain("cross.q_norm", d)?,
                qkv: lin("self.qkv", n, 3 * n)?,
                own_out: lin("self.out", n, n)?,
                q: lin("cross.q", n, n)?,
                text_out: lin("cross.out", n, n)?,
                up: lin("ff.proj", n, wide)?,
                down: lin("ff.out", wide / 2, n)?,
                text: keys,
                still,
                told,
            });
        }
        Ok(Denoiser {
            n,
            heads,
            d,
            eps,
            waves: (tw, w.float("dit.time_min_freq")?, w.float("dit.time_max_freq")?),
            memory: w.plain("dit.memory_tokens", &[n, memory])?,
            time: pair("time_embed", tw, n, n)?,
            mix: pair("gce", n, n, 6 * n)?,
            global,
            ends: [w.linear("dit.pre_conv", IO, IO)?, w.linear("dit.proj_in", IO, n)?, w.linear("dit.proj_out", n, IO)?, w.linear("dit.post_conv", IO, IO)?],
            blocks,
            turn: Turn::new(memory + t, turned / 2, w.float("dit.rope_base")?),
        })
    }

    /// La direction du débruitage à l'instant `time`. `None` si `go` a demandé l'arrêt.
    fn run(&mut self, pool: &Pool, x: &[f32], time: f32, go: &mut dyn FnMut() -> bool) -> Option<Vec<f32>> {
        let (n, d, heads, eps) = (self.n, self.d, self.heads, self.eps);
        let (tw, low, high) = self.waves;
        let mut g = two(pool, &self.time[0], &self.time[1], &waves(time, tw, low, high));
        math::add(&mut g, &self.global);
        let g = two(pool, &self.mix[0], &self.mix[1], &g);

        let [mut y, mut z, mut w] = [const { Vec::new() }; 3];
        self.ends[0].wide(pool, x, &mut y);
        math::add(&mut y, x);
        self.ends[1].wide(pool, &y, &mut z);
        let mut x = self.memory.clone();
        x.extend_from_slice(&z);
        let mut own = Keys::default();
        for b in &self.blocks {
            if !go() {
                return None;
            }
            let mut set = b.base.clone();
            math::add(&mut set, &g);
            let set: Vec<&mut [f32]> = set.chunks_exact_mut(n).collect();
            let [sa, ha, ga, sf, hf, gf] = <[&mut [f32]; 6]>::try_from(set).ok()?;
            for (s, norm) in [(&mut *sa, &b.norms[0]), (&mut *sf, &b.norms[2])] {
                s.iter_mut().zip(norm).for_each(|(s, n)| *s = (*s + 1.0) * n);
            }
            [&mut *ga, &mut *gf].into_iter().flatten().for_each(|v| *v = 1.0 / (1.0 + (*v - 1.0).exp()));

            norm_to(pool, &x, sa, ha, eps.0, &mut y);
            b.qkv.wide(pool, &y, &mut z);
            rows(pool, &mut z, 3 * n, |i, r| {
                for (part, gain) in r.chunks_exact_mut(n).zip(&b.own) {
                    for h in part.chunks_exact_mut(d) {
                        math::rms_scale(h, gain, eps.1);
                        self.turn.apply(i, h);
                    }
                }
            });
            let k = 1.0 / (d as f32).sqrt();
            own.set(pool, &z[n..], &z[2 * n..], 3 * n, heads, d);
            own.look(pool, &z, 3 * n, &mut y, |s| math::soften(s, k));
            b.own_out.wide(pool, &y, &mut z);
            rows(pool, &mut x, n, |i, r| math::add_mul(r, &z[i * n..][..n], ga));

            norm_to(pool, &x, &b.norms[1], &[], eps.0, &mut y);
            b.q.wide(pool, &y, &mut z);
            rows(pool, &mut z, n, |_, r| r.chunks_exact_mut(d).for_each(|h| math::rms_scale(h, &b.ask, eps.1)));
            b.text.look(pool, &z, n, &mut y, |s| math::soften(s, k));
            b.text_out.wide(pool, &y, &mut z);
            math::add(&mut x, &z);
            if !b.still.is_empty() {
                let (known, fresh) = x[self.memory.len()..].split_at_mut(b.told.len());
                math::add(known, &b.told);
                fresh.chunks_exact_mut(n).for_each(|r| math::add(r, &b.still));
            }

            norm_to(pool, &x, sf, hf, eps.0, &mut y);
            b.up.wide(pool, &y, &mut z);
            gated(pool, &z, b.up.outs, &mut w);
            b.down.wide(pool, &w, &mut z);
            rows(pool, &mut x, n, |i, r| math::add_mul(r, &z[i * n..][..n], gf));
        }
        self.ends[2].wide(pool, &x[self.memory.len()..], &mut y);
        self.ends[3].wide(pool, &y, &mut z);
        math::add(&mut z, &y);
        Some(z)
    }
}

/// Chaque ligne ramenée à une force de 1, puis `x * gain + shift`.
fn norm_to(pool: &Pool, x: &[f32], gain: &[f32], shift: &[f32], eps: f32, out: &mut Vec<f32>) {
    let n = gain.len();
    out.resize(x.len(), 0.0);
    rows(pool, out, n, |i, o| {
        o.copy_from_slice(&x[i * n..][..n]);
        math::rms_scale(o, gain, eps);
        math::add(o, shift);
    });
}

// ---------------------------------------------------------------- du latent au son

/// `y = tanh(a x) * gain + shift`
struct Squash {
    a: f32,
    gain: Vec<f32>,
    shift: Vec<f32>,
}
struct Layer {
    norm: Squash,
    q: Squash,
    k: Squash,
    /// Deux jeux de questions et de clés : leurs attentions se soustraient.
    qkv: Linear,
    out: Linear,
    ff: Squash,
    up: Linear,
    down: Linear,
}
struct Decoder {
    n: usize,
    heads: usize,
    d: usize,
    /// Jetons par image, le premier porte le latent ; et jetons qui se regardent entre eux.
    group: usize,
    chunk: usize,
    scale: f32,
    enter: Linear,
    fresh: Vec<f32>,
    layers: Vec<Layer>,
    exit: [Linear; 3],
    bias: Vec<f32>,
    turned: usize,
    base: f32,
}
impl Decoder {
    fn open(p: &Path) -> Result<Decoder, String> {
        let w = Weights::open(p)?;
        let int = |k: &str| w.int(&format!("sa3.ae.{k}"));
        let (n, heads, d, depth, group) = (int("dim")?, int("n_heads")?, int("dim_heads")?, int("depth")?, int("sub_chunk")?);
        let step = int("output_seg")?;
        let chunk = int("chunk_size")? + int("chunk_size")? / step.max(1);
        let known = int("chunk")? == 1 && int("dec_conv_mapping")? == 1 && int("sinusoidal_blocks")? == 0 && int("latent_dim")? == IO;
        // Un paquet couvre deux images : c'est ce qui permet de décoder par fenêtres sans changer le résultat.
        if !known || heads * d != n || group != step + 1 || step * int("patch_size")? != FRAME || chunk != 2 * group || int("out_channels")? != 2 * int("patch_size")? || depth > 64 {
            return Err(format!("{} : forme inconnue.", w.name));
        }
        let outs = int("out_channels")?;
        let squash = |k: String, n| Ok::<_, String>(Squash { a: w.plain(&format!("{k}.alpha"), &[1])?[0], gain: w.plain(&format!("{k}.gamma"), &[n])?, shift: w.plain(&format!("{k}.beta"), &[n])? });
        let layer = |l: usize| {
            let k = |s: &str| format!("ae.dec.{l}.{s}");
            let wide = w.g.tensors.get(&k("ff.proj.weight")).and_then(|t| t.dims.get(1)).copied().filter(|w| w % 2 == 0).ok_or("Décodeur incomplet.")?;
            Ok::<_, String>(Layer {
                norm: squash(k("pre_norm"), n)?,
                q: squash(k("self_attn.q_norm"), d)?,
                k: squash(k("self_attn.k_norm"), d)?,
                qkv: w.linear(&k("self_attn.to_qkv"), n, 5 * n)?,
                out: w.linear(&k("self_attn.to_out"), n, n)?,
                ff: squash(k("ff_norm"), n)?,
                up: w.linear(&k("ff.proj"), n, wide)?,
                down: w.linear(&k("ff.out"), wide / 2, n)?,
            })
        };
        let tap = |i: usize| {
            let (ty, b) = w.raw(&format!("ae.dec.mapping.w{i}"), &[n, outs], 0..outs)?;
            Ok::<_, String>(Linear { ty, all: Arc::new(b), at: 0, bias: vec![], ins: n, outs })
        };
        Ok(Decoder {
            n,
            heads,
            d,
            group,
            chunk,
            scale: w.plain("ae.running_std", &[1])?[0],
            enter: w.linear("ae.in_proj", IO, n)?,
            fresh: w.plain("ae.dec.new_tokens", &[n])?,
            layers: (0..depth).map(layer).collect::<Result<_, _>>()?,
            exit: [tap(0)?, tap(1)?, tap(2)?],
            bias: w.plain("ae.dec.mapping.bias", &[outs])?,
            turned: d / 2,
            base: w.float("sa3.ae.rope_base")?,
        })
    }

    /// Ajoute à `out` le son des images `want` (début et fin pairs). Les paquets de la seconde moitié du réseau sont
    /// décalés d'une image : deux images de plus de chaque côté suffisent pour un résultat identique au calcul entier.
    fn run(&self, pool: &Pool, z: &[f32], want: std::ops::Range<usize>, out: &mut Vec<f32>) {
        let (n, g) = (self.n, self.group);
        let (from, to) = (want.start.saturating_sub(2), (want.end + 2).min(z.len() / IO));
        let z: Vec<f32> = z[from * IO..to * IO].iter().map(|v| v * self.scale).collect();
        let mut y = vec![];
        self.enter.wide(pool, &z, &mut y);
        let mut x = Vec::with_capacity((to - from + 2) * g * n);
        for r in y.chunks_exact(n) {
            x.extend_from_slice(r);
            (1..g).for_each(|_| x.extend_from_slice(&self.fresh));
        }
        let turn = Turn::new(x.len() / n + self.chunk, self.turned / 2, self.base);
        let (first, second) = self.layers.split_at(self.layers.len() / 2);
        let mut room = [const { Vec::new() }; 3];
        first.iter().for_each(|l| self.layer(pool, l, &turn, &mut x, &mut room));
        let edge = self.chunk / 2 * n;
        let last = x[x.len() - edge..].to_vec();
        let mut x = [&x[..edge], &x, &last].concat();
        second.iter().for_each(|l| self.layer(pool, l, &turn, &mut x, &mut room));

        // Les jetons du son, avec un voisin de chaque côté pour la dernière convolution.
        let x = &x[edge..x.len() - edge];
        let mut up = vec![0.0; n];
        x.chunks_exact(g * n).for_each(|f| up.extend_from_slice(&f[n..]));
        up.resize(up.len() + n, 0.0);
        let step = g - 1;
        let rows_n = want.len() * step;
        let at = (want.start - from) * step;
        let outs = self.bias.len();
        let mut sum = vec![0.0; rows_n * outs];
        for (i, w) in self.exit.iter().enumerate() {
            w.wide(pool, &up[(at + i) * n..][..rows_n * n], &mut y);
            math::add(&mut sum, &y);
        }
        for r in sum.chunks_exact_mut(outs) {
            math::add(r, &self.bias);
            let (a, b) = r.split_at(outs / 2);
            a.iter().zip(b).for_each(|(a, b)| out.extend([*a, *b]));
        }
    }

    /// `room` : des tampons qui servent à toutes les couches.
    fn layer(&self, pool: &Pool, l: &Layer, turn: &Turn, x: &mut [f32], room: &mut [Vec<f32>; 3]) {
        let (n, d, c) = (self.n, self.d, self.chunk);
        let squash = |s: &Squash, x: &[f32], y: &mut Vec<f32>| {
            y.resize(x.len(), 0.0);
            rows(pool, y, n, |i, o| {
                o.copy_from_slice(&x[i * n..][..n]);
                math::squash(o, s.a, &s.gain, &s.shift);
            });
        };
        let [y, z, w] = room;
        squash(&l.norm, x, y);
        l.qkv.wide(pool, y, z);
        rows(pool, z, 5 * n, |i, r| {
            for (part, s) in r.chunks_exact_mut(n).zip([Some(&l.q), Some(&l.k), None, Some(&l.q), Some(&l.k)]) {
                let Some(s) = s else { continue };
                for h in part.chunks_exact_mut(d) {
                    math::squash(h, s.a, &s.gain, &s.shift);
                    turn.apply(i, h);
                }
            }
        });
        let k = 1.0 / (d as f32).sqrt();
        let wide = 5 * n;
        let o = Out(y.as_mut_ptr());
        pool.run(x.len() / n / c, |i| {
            let z = &z[i * c * wide..][..c * wide];
            let (mut s, mut less) = (vec![0.0; c * c], vec![0.0; c * c]);
            for h in 0..self.heads {
                let at = h * d;
                // SAFETY: chaque tâche écrit les lignes de son paquet ; `block` vérifie la matrice de droite.
                unsafe {
                    for (s, q) in [(&mut s, 0), (&mut less, 3 * n)] {
                        block(z.as_ptr().add(q + at), wide, c, Right::Floats { data: &z[q + n + at..], row: wide, col: 1 }, d, 0..c, s.as_mut_ptr(), c);
                        s.chunks_exact_mut(c).for_each(|s| math::soften(s, k));
                    }
                    s.iter_mut().zip(&less).for_each(|(a, b)| *a -= b);
                    block(s.as_ptr(), c, c, Right::Floats { data: &z[2 * n + at..], row: 1, col: wide }, c, 0..d, o.at(i * c * n + at), n);
                }
            }
        });
        l.out.wide(pool, y, z);
        math::add(x, z);
        squash(&l.ff, x, y);
        l.up.wide(pool, y, z);
        gated(pool, z, l.up.outs, w);
        l.down.wide(pool, w, z);
        math::add(x, z);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_goes_from_noise_to_sound() {
        let s = schedule(8);
        assert_eq!((s[0], s[8], s.len()), (1.0, 0.0, 9));
        assert!(s.windows(2).all(|w| w[0] > w[1]));
    }

    #[test]
    fn noise_is_normal_and_repeats() {
        let (mut a, mut b) = (Noise::new(5), Noise::new(5));
        let (x, y) = (a.draw(400), b.draw(400));
        assert_eq!(x, y);
        assert_ne!(x, a.draw(400));
        let n = x.len() as f32;
        let mean = x.iter().sum::<f32>() / n;
        let var = x.iter().map(|v| v * v).sum::<f32>() / n;
        assert!(mean.abs() < 0.01 && (var - 1.0).abs() < 0.02, "{mean} {var}");
        // Vecteur de contrôle publié avec Philox 4x32-10.
        assert_eq!(philox([0; 4], 0), [0x6627_e8d5, 0xe169_c58d, 0xbc57_ac4c, 0x9b00_dbd8]);
    }

    #[test]
    fn long_pieces_are_covered_without_gaps() {
        for (done, secs) in [(0, 1), (0, 120), (0, 121), (0, 300), (0, 600), (1000, 100), (320, 465), (2, 121)] {
            let p = parts(done, secs);
            let mut at = done;
            for q in &p {
                assert_eq!(q.from + q.known, at, "{q:?}");
                assert!(q.keep > q.known && q.canvas > q.keep && q.canvas <= 1360 && q.canvas % 2 == 0 && q.keep % 2 == 0, "{q:?}");
                at = q.from + q.keep;
            }
            assert_eq!(at, images(secs));
        }
        // Un morceau court se fait d'un coup, comme avant.
        assert_eq!(parts(0, 10), [Part { from: 0, known: 0, canvas: 174, keep: 108, secs: 10 }]);
    }

    #[test]
    fn a_piece_that_ends_too_early_is_cut_before_its_end() {
        // 60 s de son, un fondu de 40 à 44 s puis 3 s de silence.
        let x: Vec<f32> = (0..60 * RATE)
            .flat_map(|i| {
                let t = i as f32 / RATE as f32;
                let g = if t < 40.0 || t > 47.0 { 1.0 } else { (1.0 - (t - 40.0) / 4.0).max(0.0) };
                [g * 0.3 * (t * 1000.0).sin(); 2]
            })
            .collect();
        let at = |s: usize| s * RATE / FRAME;
        let cut = early_end(&x, 0, 0, at(60)).unwrap();
        assert!((at(38)..=at(43)).contains(&cut) && cut % 2 == 0, "{cut}");
        assert_eq!(early_end(&x, 0, 0, at(39)), None);
        assert_eq!(early_end(&x, 0, at(48), at(60)), None);
        assert_eq!(early_end(&[], 0, 0, 10), None);
        // Le fondu a commencé avant la jonction : on remonte, mais jamais dans ce que l'utilisateur garde.
        assert_eq!(early_end(&x, 0, at(43), at(60)), Some(cut));
        assert!(early_end(&x, at(42), at(43), at(60)).unwrap() >= at(42));
        // Des arrêts d'une seconde sont de la musique.
        let x: Vec<f32> = (0..60 * RATE).flat_map(|i| [if i / RATE % 4 == 3 { 0.0 } else { 0.3 * (i as f32 * 0.02).sin() }; 2]).collect();
        assert_eq!(early_end(&x, 0, 0, at(60)), None);
    }

    #[test]
    fn finish_never_clips() {
        let x: Vec<f32> = (0..1000).map(|i| (i as f32 * 0.1).sin() * 3.0).collect();
        let top = finish(&x, level(&x)).iter().map(|v| v.unsigned_abs()).max().unwrap();
        assert!((26_000..32_000).contains(&top), "{top}");
        assert!(finish(&[0.0; 4], level(&[0.0; 4])).iter().all(|v| *v == 0));
    }
}
