//! Empreinte d'une voix : 192 nombres tirés d'un enregistrement, que le modèle de parole lit pour parler avec cette
//! voix. C'est l'encodeur livré avec ZONOS3 Mini. Quelques secondes de parole suffisent.
//!
//! Une image de son est un tableau de fréquences et de canaux, rangé canal après canal. Chaque bloc y ajoute ce qu'il
//! a trouvé, avec des convolutions pour le détail et une attention pour l'ensemble.

use crate::gemm::{Right, block};
use crate::layers::{Linear, Weights, attend, even_out, rows};
use crate::math;
use crate::pool::{Out, Pool};
use crate::quant::Ty;
use crate::speak::VOICE;
use std::path::Path;
use std::sync::Arc;

pub const RATE: usize = 16_000;
/// Au-delà, l'empreinte ne change presque plus et la mémoire monte.
const LONGEST: usize = 30 * RATE;
const FRAME: usize = 400;
const HOP: usize = 160;
const FFT: usize = 512;
const BINS: usize = FFT / 2 + 1;
const MELS: usize = 80;
const FLOOR: f32 = 1.192_092_9e-7;
/// Valeurs par image, puis dans la partie qui regarde l'ensemble, ses têtes et ses experts.
const WIDE: usize = 2560;
const N: usize = 64;
const HEADS: usize = 4;
const EXPERTS: usize = 4;
const NEAR: usize = 113;

/// `x * gain + shift` sur chaque canal.
struct Scale([Vec<f32>; 2]);
impl Scale {
    fn open(w: &Weights, k: &str, n: usize) -> Result<Scale, String> {
        Ok(Scale([w.plain(&format!("{k}.scale"), &[n])?, w.plain(&format!("{k}.shift"), &[n])?]))
    }
    fn run(&self, pool: &Pool, x: &mut [f32], then: impl Fn(&mut [f32]) + Sync) {
        rows(pool, x, self.0[0].len(), |_, r| {
            r.iter_mut().zip(&self.0[0]).zip(&self.0[1]).for_each(|((x, g), s)| *x = *x * g + s);
            then(r);
        });
    }
}

/// Convolution de trois images par trois fréquences. Les canaux vont par groupes de `taken`, et chaque groupe en
/// donne `given`.
struct Square {
    w: Vec<Vec<f32>>,
    outs: usize,
    given: usize,
}
impl Square {
    fn open(w: &Weights, keys: &[String], ins: usize, outs: usize) -> Result<Square, String> {
        let taken = keys.len();
        if taken == 0 || !ins.is_multiple_of(taken) || !outs.is_multiple_of(ins / taken) {
            return Err(format!("{} : une convolution n'a pas la forme attendue.", w.name));
        }
        // Une ligne de canaux par case du carré, image puis fréquence.
        let turn = |x: Vec<f32>| (0..9).flat_map(|i| x.iter().skip(i % 3 * 3 + i / 3).step_by(9).copied().collect::<Vec<_>>()).collect();
        Ok(Square { w: keys.iter().map(|k| w.plain(k, &[3, 3, 1, outs]).map(turn)).collect::<Result<_, _>>()?, outs, given: outs * taken / ins })
    }
    /// `high` fréquences par image ; un pas de `st` images et `sf` fréquences.
    fn run(&self, pool: &Pool, x: &[f32], high: usize, [st, sf]: [usize; 2]) -> Vec<f32> {
        let (taken, n) = (self.w.len(), self.outs);
        let ins = n / self.given * taken;
        let t = x.len() / high / ins;
        let (wide, tall) = (t.div_ceil(st), high.div_ceil(sf));
        let mut out = vec![0.0; wide * tall * n];
        rows(pool, &mut out, tall * n, |i, o| {
            let mut near = vec![0.0; n];
            for dt in 0..3 {
                let Some(at) = (i * st + dt).checked_sub(1).filter(|a| *a < t) else { continue };
                for (f, o) in o.chunks_exact_mut(n).enumerate() {
                    for df in 0..3 {
                        let Some(high) = (f * sf + df).checked_sub(1).filter(|h| *h < high).map(|h| at * high + h) else { continue };
                        let x = &x[high * ins..][..ins];
                        for (j, w) in self.w.iter().enumerate() {
                            let w = &w[(dt * 3 + df) * n..][..n];
                            if ins == n && taken == 1 {
                                math::add_mul(o, x, w);
                            } else {
                                near.chunks_exact_mut(self.given).zip(x.iter().skip(j).step_by(taken)).for_each(|(n, x)| n.fill(*x));
                                math::add_mul(o, &near, w);
                            }
                        }
                    }
                }
            }
        });
        out
    }
}

struct Step {
    near: [Square; 2],
    mix: [Linear; 2],
    even: [Scale; 2],
    short: Option<(Linear, Scale)>,
}
struct Block {
    steps: Vec<Step>,
    stride: [usize; 2],
    shrink: Option<(Linear, Scale)>,
    enter: Linear,
    norms: [[Vec<f32>; 2]; 3],
    near: Vec<f32>,
    near_shift: Vec<f32>,
    near_even: Scale,
    near_exit: Linear,
    look: [Linear; 4],
    gate: Linear,
    experts: Linear,
    down: Linear,
    exit: Linear,
}

/// Une couche rangée comme une convolution d'une seule case, ou comme une matrice.
fn layer(w: &Weights, k: &str, dims: &[usize], bias: bool) -> Result<Linear, String> {
    let (ins, outs) = (dims[dims.len() - 2], dims[dims.len() - 1]);
    let (ty, b) = w.raw(&format!("{k}.weight"), dims, 0..dims[1..].iter().product())?;
    if ty != Ty::F32 {
        return Err(format!("{} : {k} n'est pas dans le format attendu.", w.name));
    }
    Ok(Linear { ty, all: Arc::new(b), at: 0, bias: if bias { w.plain(&format!("{k}.bias"), &[outs])? } else { vec![] }, ins, outs })
}

impl Block {
    /// `c` canaux et `high` fréquences à l'entrée ; `outs` canaux, élargis `grow` fois pendant le calcul.
    fn open(w: &Weights, at: &str, [c, high]: [usize; 2], many: usize, outs: usize, stride: [usize; 2], grow: usize) -> Result<Block, String> {
        let wide = outs * grow;
        let steps = (0..many).map(|r| {
            let at = format!("{at}.cnn.{r}");
            let ins = if r == 0 { c } else { wide };
            let near = |k: &str| {
                let keys: Vec<String> = (0..).map(|j| format!("{at}.{k}.w{j}")).take_while(|k| w.has(k)).collect();
                Square::open(w, &keys, if k == "conv1" { ins } else { wide }, wide)
            };
            let one = |k: &str| layer(w, &format!("{at}.{k}"), &[1, 1, wide, wide], true);
            let even = |k: &str| Scale::open(w, &format!("{at}.{k}"), wide);
            let short = if r == 0 { Some((layer(w, &format!("{at}.sc"), &[1, 1, ins, wide], false)?, even("sc.bn")?)) } else { None };
            Ok(Step { near: [near("conv1")?, near("conv2")?], mix: [one("pw1")?, one("pw2")?], even: [even("bn1")?, even("bn2")?], short })
        });
        let steps = steps.collect::<Result<_, String>>()?;
        let after = if grow > 1 { c * stride[1] } else { wide };
        if after * (high / stride[1]) != WIDE {
            return Err(format!("{} : {at} n'a pas la forme attendue.", w.name));
        }
        let k = |k: &str| format!("{at}.{k}");
        let lin = |n: &str, a, b| layer(w, &k(n), &[a, b], true);
        let bare = |n: &str, b| layer(w, &k(n), &[N, b], false);
        let norm = |n: &str| Ok::<_, String>([w.plain(&k(&format!("{n}.weight")), &[N])?, w.plain(&k(&format!("{n}.bias")), &[N])?]);
        let near = w.plain(&k("pos.dw.weight"), &[NEAR, N])?;
        Ok(Block {
            steps,
            stride,
            shrink: if grow > 1 { Some((layer(w, &k("reduce"), &[1, 1, wide, after], true)?, Scale::open(w, &k("reduce.bn"), after)?)) } else { None },
            enter: lin("rproj", WIDE, N)?,
            norms: [norm("rproj.ln")?, norm("ln1")?, norm("ln2")?],
            near: (0..NEAR).flat_map(|i| near.iter().skip(i).step_by(NEAR).copied().collect::<Vec<_>>()).collect(),
            near_shift: w.plain(&k("pos.dw.bias"), &[N])?,
            near_even: Scale::open(w, &k("pos.bn"), N)?,
            near_exit: lin("pos.pw", N, N)?,
            look: [lin("attn.q", N, N)?, lin("attn.k", N, N)?, lin("attn.v", N, N)?, lin("attn.o", N, N)?],
            gate: bare("moe.gate", EXPERTS)?,
            experts: bare("moe.experts", EXPERTS * N)?,
            down: lin("ffn_out", N, N)?,
            exit: lin("eproj", N, WIDE)?,
        })
    }

    fn run(&self, pool: &Pool, x: &mut [f32], high: &mut usize) {
        let t = x.len() / WIDE;
        let sum = |a: &mut [f32], b: &[f32], n: usize| rows(pool, a, n, |i, r| math::add(r, &b[i * n..][..n]));
        let relu = |r: &mut [f32]| r.iter_mut().for_each(|v| *v = v.max(0.0));
        let (mut y, mut z) = (vec![], vec![]);
        for (i, s) in self.steps.iter().enumerate() {
            let from = if i == 0 { &*x } else { &y[..] };
            let stride = if i == 0 { self.stride } else { [1, 1] };
            let mut a = s.near[0].run(pool, from, *high, stride);
            let ins = from.len() / t.div_ceil(if i == 0 { 1 } else { self.stride[0] }) / *high;
            let next = high.div_ceil(stride[1]);
            s.mix[0].wide(pool, &a, &mut z);
            s.even[0].run(pool, &mut z, relu);
            a = s.near[1].run(pool, &z, next, [1, 1]);
            s.mix[1].wide(pool, &a, &mut z);
            s.even[1].run(pool, &mut z, relu);
            if let Some((l, e)) = &s.short {
                let near: Vec<f32> = from.chunks_exact(*high * ins).step_by(stride[0]).flat_map(|r| r.chunks_exact(ins).step_by(stride[1]).flatten().copied()).collect();
                l.wide(pool, &near, &mut a);
                e.run(pool, &mut a, |_| {});
                sum(&mut z, &a, l.outs);
            } else {
                sum(&mut z, from, ins);
            }
            std::mem::swap(&mut y, &mut z);
            *high = next;
        }
        if let Some((l, e)) = &self.shrink {
            l.wide(pool, &y, &mut z);
            e.run(pool, &mut z, |_| {});
            std::mem::swap(&mut y, &mut z);
        }
        // L'ensemble : les voisins, puis toutes les images, puis les experts.
        let norm = |x: &mut [f32], n: &[Vec<f32>; 2]| rows(pool, x, N, |_, r| even_out(r, n, 1e-6));
        let (mut h, mut a, mut b) = (vec![], vec![], vec![]);
        self.enter.wide(pool, &y, &mut h);
        norm(&mut h, &self.norms[0]);
        a.resize(h.len(), 0.0);
        rows(pool, &mut a, N, |i, r| {
            r.copy_from_slice(&self.near_shift);
            for k in 0..NEAR {
                if let Some(x) = (i + k).checked_sub(NEAR / 2).and_then(|i| h.get(i * N..(i + 1) * N)) {
                    math::add_mul(r, x, &self.near[k * N..][..N]);
                }
            }
        });
        self.near_even.run(pool, &mut a, math::gelu);
        self.near_exit.wide(pool, &a, &mut b);
        sum(&mut h, &b, N);
        let [q, k, v, o] = &self.look;
        let mut qkv = [vec![], vec![], vec![]];
        [q, k, v].iter().zip(&mut qkv).for_each(|(l, o)| l.wide(pool, &h, o));
        let all = h.len() / N;
        attend(pool, &qkv[0], &qkv[1], &qkv[2], HEADS, HEADS, N / HEADS, |_| 0..all, &mut a);
        o.wide(pool, &a, &mut b);
        sum(&mut h, &b, N);
        norm(&mut h, &self.norms[1]);
        self.gate.wide(pool, &h, &mut a);
        self.experts.wide(pool, &h, &mut b);
        let mut mix = vec![0.0; h.len()];
        rows(pool, &mut mix, N, |i, r| {
            let mut part: [f32; EXPERTS] = std::array::from_fn(|e| a[i * EXPERTS + e]);
            math::softmax(&mut part);
            let mut e = b[i * EXPERTS * N..][..EXPERTS * N].to_vec();
            math::gelu_tanh(&mut e);
            part.iter().zip(e.chunks_exact(N)).for_each(|(p, e)| math::add_scaled(r, *p, e));
            math::gelu_tanh(r);
        });
        self.down.wide(pool, &mix, &mut b);
        sum(&mut h, &b, N);
        norm(&mut h, &self.norms[2]);
        self.exit.wide(pool, &h, &mut a);
        rows(pool, x, WIDE, |i, r| {
            let at = i / self.stride[0] * WIDE;
            math::add(r, &a[at..][..WIDE]);
            math::add(r, &y[at..][..WIDE]);
        });
    }
}

pub struct Timbre {
    window: Vec<f32>,
    mels: Vec<f32>,
    head: Square,
    head_shift: Vec<f32>,
    head_even: Scale,
    stages: Vec<Vec<Block>>,
    parts: Vec<f32>,
    pool_in: Linear,
    pool_out: Linear,
    even: Scale,
    exit: Linear,
}

impl Timbre {
    pub fn open(p: &Path) -> Result<Timbre, String> {
        if !crate::ear::cpu_ok() {
            return Err("Ce processeur n'a pas les instructions AVX2 dont la voix a besoin.".into());
        }
        let w = Weights::open(p)?;
        for (k, v) in [("sample_rate", RATE), ("n_mels", MELS), ("frame_length", FRAME), ("frame_shift", HOP), ("n_fft", FFT), ("embedding_length", VOICE), ("pos_kernel", NEAR), ("n_heads", HEADS), ("n_experts", EXPERTS)] {
            if w.int(&format!("mect_spk.{k}"))? != v {
                return Err(format!("{} : {k} vaut autre chose que {v}.", w.name));
            }
        }
        let (mut c, mut high, mut stages) = (32, MELS, vec![]);
        // Par étage : canaux, agrandissement, puis combien de blocs après le premier et leurs convolutions.
        for (s, (outs, grow, more, many)) in [(32, 4, 1, 3), (64, 2, 3, 3), (128, 2, 4, 3), (256, 1, 2, 2)].into_iter().enumerate() {
            let mut blocks = vec![];
            for b in 0..=more {
                let stride = if s == 0 { [1, 1] } else if b == 0 { [1, 2] } else { [2, 1] };
                blocks.push(Block::open(&w, &format!("fe.b{}.{b}", s + 1), [c, high], if b == 0 { 3 } else { many }, outs, stride, grow)?);
                (c, high) = (WIDE / (high / stride[1]), high / stride[1]);
            }
            stages.push(blocks);
        }
        Ok(Timbre {
            window: w.plain("frontend.window", &[FRAME])?,
            mels: w.plain("frontend.mel_banks", &[BINS, MELS])?,
            head: Square::open(&w, &["fe.head.conv.weight".into()], 1, 32)?,
            head_shift: w.plain("fe.head.conv.bias", &[32])?,
            head_even: Scale::open(&w, "fe.head.bn", 32)?,
            stages,
            parts: w.plain("fe.dense_w", &[WIDE, 4])?,
            pool_in: layer(&w, "pool.l1", &[WIDE, 128], true)?,
            pool_out: layer(&w, "pool.l2", &[128, WIDE], true)?,
            even: Scale::open(&w, "bn", 2 * WIDE)?,
            exit: layer(&w, "linear", &[2 * WIDE, VOICE], false)?,
        })
    }

    /// L'empreinte d'un son sur un canal à 16 kHz.
    pub fn read(&self, pool: &Pool, sound: &[f32]) -> Result<Vec<f32>, String> {
        let sound = &sound[..sound.len().min(LONGEST)];
        if sound.len() < RATE {
            return Err("L'enregistrement est trop court.".into());
        }
        let mel = self.spectrum(pool, sound);
        let mut x = self.head.run(pool, &mel, MELS, [1, 1]);
        rows(pool, &mut x, 32, |_, r| math::add(r, &self.head_shift));
        self.head_even.run(pool, &mut x, |_| {});
        let mut high = MELS;
        let mut all = vec![0.0; x.len()];
        for (s, blocks) in self.stages.iter().enumerate() {
            blocks.iter().for_each(|b| b.run(pool, &mut x, &mut high));
            rows(pool, &mut all, WIDE, |i, r| math::add_mul(r, &x[i * WIDE..][..WIDE], &self.parts[s * WIDE..][..WIDE]));
        }
        // La moyenne et l'écart de chaque valeur dans le temps, les images qui en disent le plus comptant davantage.
        let (mut a, mut b) = (vec![], vec![]);
        self.pool_in.wide(pool, &all, &mut a);
        a.iter_mut().for_each(|v| *v = v.tanh());
        self.pool_out.wide(pool, &a, &mut b);
        let mut top = vec![f32::MIN; WIDE];
        b.chunks_exact(WIDE).for_each(|r| top.iter_mut().zip(r).for_each(|(t, v)| *t = t.max(*v)));
        let mut sums = vec![[0f64; 3]; WIDE];
        for (r, x) in b.chunks_exact(WIDE).zip(all.chunks_exact(WIDE)) {
            for (((s, v), t), x) in sums.iter_mut().zip(r).zip(&top).zip(x) {
                let (w, x) = (f64::from((v - t).exp()), f64::from(*x));
                *s = [s[0] + w, s[1] + w * x, s[2] + w * x * x];
            }
        }
        let mean = sums.iter().map(|s| (s[1] / s[0]) as f32);
        let mut both: Vec<f32> = mean.chain(sums.iter().map(|s| (s[2] / s[0] - (s[1] / s[0]).powi(2)).max(1e-7).sqrt() as f32)).collect();
        self.even.run(pool, &mut both, |_| {});
        let mut out = vec![];
        self.exit.wide(pool, &both, &mut out);
        if out.iter().all(|v| v.is_finite()) { Ok(out) } else { Err("Cet enregistrement ne donne pas de voix.".into()) }
    }

    /// Le spectre de chaque image, sans la couleur moyenne de l'enregistrement.
    fn spectrum(&self, pool: &Pool, sound: &[f32]) -> Vec<f32> {
        let t = 1 + (sound.len() - FRAME) / HOP;
        let waves: Vec<f32> = (0..2 * BINS * FRAME)
            .map(|i| {
                let (f, i) = (i / FRAME, i % FRAME);
                let a = (f / 2 * i % FFT) as f64 / FFT as f64 * std::f64::consts::TAU;
                (if f % 2 == 0 { a.cos() } else { a.sin() }) as f32
            })
            .collect();
        let mut out = vec![0.0; t * MELS];
        let o = Out(out.as_mut_ptr());
        const PART: usize = 96;
        pool.run(t.div_ceil(PART), |p| {
            let many = PART.min(t - p * PART);
            let mut x = vec![0f32; many * FRAME];
            for (r, x) in x.chunks_exact_mut(FRAME).enumerate() {
                let from = &sound[(p * PART + r) * HOP..][..FRAME];
                let mean = from.iter().map(|v| f64::from(*v)).sum::<f64>() / FRAME as f64;
                let one = |i: usize| (from[i] - mean as f32) * 32768.0;
                x.iter_mut().zip(&self.window).enumerate().for_each(|(i, (x, w))| *x = (one(i) - 0.97 * one(i.saturating_sub(1))) * w);
            }
            let (mut y, mut power) = (vec![0f32; many * 2 * BINS], vec![0f32; many * BINS]);
            // SAFETY: tampons à la bonne taille ; chaque tâche écrit ses propres lignes de `out`.
            unsafe {
                block(x.as_ptr(), FRAME, many, Right::Floats { data: &waves, row: FRAME, col: 1 }, FRAME, 0..2 * BINS, y.as_mut_ptr(), 2 * BINS);
                power.iter_mut().zip(y.chunks_exact(2)).for_each(|(p, y)| *p = y[0] * y[0] + y[1] * y[1]);
                block(power.as_ptr(), BINS, many, Right::Floats { data: &self.mels, row: BINS, col: 1 }, BINS, 0..MELS, o.at(p * PART * MELS), MELS);
            }
        });
        out.iter_mut().for_each(|v| *v = v.max(FLOOR).ln());
        for b in 0..MELS {
            let mean = out.iter().skip(b).step_by(MELS).map(|v| f64::from(*v)).sum::<f64>() / t as f64;
            out.iter_mut().skip(b).step_by(MELS).for_each(|v| *v -= mean as f32);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// La même empreinte que le programme d'origine : `VOIX_ESSAI` est un dossier avec le modèle, un son et sa réponse.
    #[test]
    #[ignore]
    fn same_voice_as_the_reference() {
        let d = std::path::PathBuf::from(std::env::var("VOIX_ESSAI").unwrap());
        let floats = |b: &[u8]| -> Vec<f32> { b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect() };
        let sound = floats(&std::fs::read(d.join("voix16.wav.f32")).unwrap());
        let b = std::fs::read(d.join("voix16.npy")).unwrap();
        let want = floats(&b[b.len() - VOICE * 4..]);
        let t = Timbre::open(&d.join("spk-encoder.gguf")).unwrap();
        let t0 = std::time::Instant::now();
        let ours = t.read(&Pool::new(4), &sound).unwrap();
        let dot = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f32>();
        let gap: Vec<f32> = ours.iter().zip(&want).map(|(a, b)| a - b).collect();
        let far = (dot(&gap, &gap) / dot(&want, &want)).sqrt();
        println!("écart {far:.5} pour {:.1} s de son, {:.2} s de calcul", sound.len() as f32 / 16000.0, t0.elapsed().as_secs_f32());
        assert!(far < 0.01);
    }
}
