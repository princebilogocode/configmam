//! Ce que les réseaux du son ont en commun : une couche linéaire, l'attention, et le calcul ligne par ligne.

use crate::gemm::{self, Right, block, ready, ready_len};
use crate::gguf::Gguf;
use crate::math::{self, Mat};
use crate::pool::{Out, Pool};
use crate::quant::{Input, Ty, decode_fast};
use std::cell::RefCell;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

/// Une couche linéaire et son biais éventuel. Les poids gardent leur format de fichier.
pub(crate) struct Linear {
    pub ty: Ty,
    /// Le fichier entier, partagé, et l'endroit où commencent ces poids ; ou ces poids seuls, à partir de 0.
    pub all: Arc<Vec<u8>>,
    pub at: usize,
    pub bias: Vec<f32>,
    pub ins: usize,
    pub outs: usize,
}
impl Linear {
    pub fn data(&self) -> &[u8] {
        &self.all[self.at..][..self.ty.row_bytes(self.ins) * self.outs]
    }
    pub fn shift(&self, out: &mut [f32]) {
        if !self.bias.is_empty() {
            out.chunks_exact_mut(self.outs).for_each(|r| math::add(r, &self.bias));
        }
    }
    /// Beaucoup de lignes à la fois.
    pub fn wide(&self, pool: &Pool, x: &[f32], out: &mut Vec<f32>) {
        out.resize(x.len() / self.ins * self.outs, 0.0);
        if crate::small::fits(self.ty, self.ins) {
            crate::small::mul(pool, x, self.ty, self.data(), self.ins, self.outs, out);
            self.shift(out);
        } else {
            self.sharp(pool, x, out);
        }
    }
    /// De même, sans jamais arrondir l'entrée : pour les réseaux qui le supportent mal.
    pub fn sharp(&self, pool: &Pool, x: &[f32], out: &mut Vec<f32>) {
        out.resize(x.len() / self.ins * self.outs, 0.0);
        gemm::mul(pool, x, Right::Packed { ty: self.ty, data: self.data() }, self.ins, self.outs, out);
        self.shift(out);
    }
}

/// Plusieurs couches de même forme pour la même entrée, quelques lignes à la fois.
pub(crate) fn several(pool: &Pool, l: &[&Linear], x: &[f32], outs: &mut [&mut Vec<f32>], tmp: &mut Vec<Input>) {
    let mat = |l: &Linear| Mat { p: l.data().as_ptr(), ty: l.ty, ins: l.ins, outs: l.outs };
    if l.iter().all(|m| m.ty == l[0].ty) {
        let mats: Vec<Mat> = l.iter().map(|l| mat(l)).collect();
        let mut outs: Vec<&mut [f32]> = outs.iter_mut().map(|o| &mut o[..]).collect();
        math::mul_all(pool, &mats, x, &mut outs, tmp);
    } else {
        l.iter().zip(outs).for_each(|(l, o)| math::mul(pool, &mat(l), x, o, tmp));
    }
}

/// `f(numéro, ligne)` pour chaque ligne de `n` valeurs, réparti sur les fils.
pub(crate) fn rows(pool: &Pool, x: &mut [f32], n: usize, f: impl Fn(usize, &mut [f32]) + Sync) {
    let (t, o) = (x.len() / n, Out(x.as_mut_ptr()));
    let part = (32usize << 10).div_ceil(n);
    pool.run(t.div_ceil(part), |p| {
        for i in p * part..(p * part + part).min(t) {
            // SAFETY: des lignes disjointes, dans le tampon.
            f(i, unsafe { o.slice(i * n, n) });
        }
    });
}

/// Clés et valeurs de chaque tête, rangées une fois pour toutes les questions. Le tampon ressert d'une couche à l'autre.
#[derive(Default)]
pub(crate) struct Keys {
    near: Vec<f32>,
    heads: usize,
    d: usize,
    t: usize,
}
impl Keys {
    /// Une ligne tous les `step`, `heads` têtes de `d` valeurs à la suite.
    pub fn set(&mut self, pool: &Pool, k: &[f32], v: &[f32], step: usize, heads: usize, d: usize) {
        let t = k.len().div_ceil(step);
        let (lk, lv) = (ready_len(d, t), ready_len(t, d));
        (self.heads, self.d, self.t) = (heads, d, t);
        self.near.resize(heads * (lk + lv), 0.0);
        let np = Out(self.near.as_mut_ptr());
        pool.run(heads * 2, |i| {
            let (h, at) = (i / 2 * d, i / 2 * (lk + lv));
            // SAFETY: une zone par tête et par tableau.
            unsafe {
                if i % 2 == 0 { ready(&k[h..], step, 1, d, t, np.slice(at, lk)) } else { ready(&v[h..], 1, step, t, d, np.slice(at + lk, lv)) }
            }
        });
    }

    /// Ce que chaque question retient des valeurs. `soften` change une ligne de ressemblances en proportions.
    pub fn look(&self, pool: &Pool, q: &[f32], step: usize, out: &mut Vec<f32>, soften: impl Fn(&mut [f32]) + Sync) {
        self.shared(pool, q, step, self.heads, out, soften);
    }
    /// De même avec `heads` têtes de questions, plus nombreuses que celles des clés.
    pub fn shared(&self, pool: &Pool, q: &[f32], step: usize, heads: usize, out: &mut Vec<f32>, soften: impl Fn(&mut [f32]) + Sync) {
        let (d, t, n, many) = (self.d, self.t, heads * self.d, q.len().div_ceil(step));
        let each = heads / self.heads;
        assert!(heads == each * self.heads, "têtes incohérentes");
        assert!(step >= n && q.len() >= (many.max(1) - 1) * step + n, "questions incomplètes");
        out.resize(many * n, 0.0);
        let (lk, lv) = (ready_len(d, t), ready_len(t, d));
        let o = Out(out.as_mut_ptr());
        const PART: usize = 48;
        let parts = many.div_ceil(PART);
        thread_local!(static SCORES: RefCell<Vec<f32>> = const { RefCell::new(Vec::new()) });
        pool.run(heads * parts, |i| {
            let (h, from) = (i / parts, i % parts * PART);
            let rows = PART.min(many - from);
            let (nk, nv) = self.near[h / each * (lk + lv)..][..lk + lv].split_at(lk);
            SCORES.with_borrow_mut(|s| {
                s.resize(rows * t, 0.0);
                // SAFETY: chaque tâche écrit ses lignes et les colonnes de sa tête ; `block` vérifie la matrice de droite.
                unsafe {
                    block(q.as_ptr().add(from * step + h * d), step, rows, Right::Ready(nk), d, 0..t, s.as_mut_ptr(), t);
                    s.chunks_exact_mut(t).for_each(&soften);
                    block(s.as_ptr(), t, rows, Right::Ready(nv), t, 0..d, o.at(from * n + h * d), n);
                }
            })
        });
    }
}

/// Chaque ligne de `q` regarde les lignes `see(ligne)` de `k` et `v`. `heads` têtes de `d` valeurs pour les questions ;
/// les clés et valeurs, moins nombreuses, en ont `shared`, chacune servant à plusieurs. `see` ne recule jamais.
#[allow(clippy::too_many_arguments)]
pub(crate) fn attend(pool: &Pool, q: &[f32], k: &[f32], v: &[f32], heads: usize, shared: usize, d: usize, see: impl Fn(usize) -> Range<usize> + Sync, out: &mut Vec<f32>) {
    let (n, m) = (heads * d, shared * d);
    let (t, each) = (q.len() / n, heads / shared);
    assert!(k.len() == v.len() && k.len() % m == 0 && heads == each * shared, "têtes incohérentes");
    out.resize(q.len(), 0.0);
    let o = Out(out.as_mut_ptr());
    const PART: usize = 96;
    let parts = t.div_ceil(PART);
    thread_local!(static ROOM: RefCell<[Vec<f32>; 3]> = const { RefCell::new([const { Vec::new() }; 3]) });
    let soft = 1.0 / (d as f32).sqrt();
    pool.run(shared * parts, |i| {
        let (g, from) = (i / parts, i % parts * PART);
        let many = PART.min(t - from);
        let (a, b) = (see(from).start, see(from + many - 1).end);
        let seen = b - a;
        ROOM.with_borrow_mut(|[nk, nv, s]| {
            nk.resize(ready_len(d, seen), 0.0);
            nv.resize(ready_len(seen, d), 0.0);
            s.resize(many * seen, 0.0);
            ready(&k[a * m + g * d..], m, 1, d, seen, nk);
            ready(&v[a * m + g * d..], 1, m, seen, d, nv);
            for h in (g * each..(g + 1) * each).map(|h| h * d) {
                // SAFETY: chaque tâche écrit ses lignes et les colonnes de ses têtes ; `block` vérifie la matrice de droite.
                unsafe {
                    block(q.as_ptr().add(from * n + h), n, many, Right::Ready(nk), d, 0..seen, s.as_mut_ptr(), seen);
                    for (r, s) in s.chunks_exact_mut(seen).enumerate() {
                        let w = see(from + r);
                        s[..w.start - a].fill(0.0);
                        s[w.end - a..].fill(0.0);
                        math::soften(&mut s[w.start - a..w.end - a], soft);
                    }
                    block(s.as_ptr(), seen, many, Right::Ready(nv), seen, 0..d, o.at(from * n + h), n);
                }
            }
        })
    });
}

/// Une salve de la suite Philox 4x32-10, celle des cartes NVIDIA, et deux valeurs normales tirées de deux entiers.
pub(crate) fn philox(mut c: [u32; 4], seed: u64) -> [u32; 4] {
    let (mut a, mut b) = (seed as u32, (seed >> 32) as u32);
    for _ in 0..10 {
        let (p, q) = (0xD251_1F53u64 * c[0] as u64, 0xCD9E_8D57u64 * c[2] as u64);
        c = [(q >> 32) as u32 ^ c[1] ^ a, q as u32, (p >> 32) as u32 ^ c[3] ^ b, p as u32];
        (a, b) = (a.wrapping_add(0x9E37_79B9), b.wrapping_add(0xBB67_AE85));
    }
    c
}
pub(crate) fn bell(a: u32, b: u32) -> (f32, f32) {
    let u = a as f32 * 2.328_306_4e-10 + 1.164_153_2e-10;
    let v = b as f32 * 1.462_918_1e-9 + 7.314_590_4e-10;
    let s = (-2.0 * u.ln()).sqrt();
    (s * v.sin(), s * v.cos())
}

/// La même suite que PyTorch sur une carte NVIDIA (Philox 4x32-10) : une graine donne le même résultat que les autres
/// logiciels qui utilisent ces modèles.
pub(crate) struct Noise {
    seed: u64,
    at: u64,
}
impl Noise {
    /// Blocs de 256 valeurs que la carte de référence calcule à la fois.
    const GRID: usize = 288;

    pub fn new(seed: u64) -> Noise {
        Noise { seed, at: 0 }
    }
    /// `n` valeurs normales, dans l'ordre de la référence.
    pub fn draw(&mut self, n: usize) -> Vec<f32> {
        let step = 256 * n.div_ceil(256).min(Self::GRID);
        let trips = (n - 1) / (4 * step) + 1;
        let mut out = vec![0.0; n];
        for i in 0..step {
            for j in 0..trips {
                let c = self.at / 4 + j as u64;
                let r = philox([c as u32, (c >> 32) as u32, i as u32, 0], self.seed);
                let (a, b) = (bell(r[0], r[1]), bell(r[2], r[3]));
                for (k, v) in [a.0, a.1, b.0, b.1].into_iter().enumerate() {
                    if let Some(o) = out.get_mut(i + (j * 4 + k) * step) {
                        *o = v;
                    }
                }
            }
        }
        self.at += trips as u64 * 4;
        out
    }
}

/// Un fichier GGUF et de quoi y lire les poids un par un.
pub(crate) struct Weights {
    pub g: Gguf,
    pub f: File,
    pub name: String,
}
impl Weights {
    pub fn open(p: &Path) -> Result<Weights, String> {
        let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let bad = |e: std::io::Error| format!("{name} ne s'ouvre pas : {e}");
        Ok(Weights { g: Gguf::open(p).map_err(bad)?, f: File::open(p).map_err(bad)?, name })
    }
    pub fn int(&self, k: &str) -> Result<usize, String> {
        self.g.int(k).and_then(|v| usize::try_from(v).ok()).ok_or_else(|| format!("{} : il manque {k}.", self.name))
    }
    pub fn float(&self, k: &str) -> Result<f32, String> {
        self.g.float(k).ok_or_else(|| format!("{} : il manque {k}.", self.name))
    }
    pub fn has(&self, k: &str) -> bool {
        self.g.tensors.contains_key(k)
    }
    /// Les lignes demandées d'un tenseur, telles qu'elles sont dans le fichier.
    pub fn raw(&self, k: &str, dims: &[usize], lines: Range<usize>) -> Result<(Ty, Vec<u8>), String> {
        let t = self.g.tensors.get(k).ok_or_else(|| format!("{} : il manque {k}.", self.name))?;
        let ty = t.ty().filter(|_| t.dims == dims).ok_or_else(|| format!("{} : {k} n'a pas la forme attendue ({:?}).", self.name, t.dims))?;
        let rb = ty.row_bytes(dims[0]);
        let mut b = vec![0; rb * lines.len()];
        let mut f = &self.f;
        f.seek(SeekFrom::Start(t.offset + (rb * lines.start) as u64)).and_then(|_| f.read_exact(&mut b)).map_err(|e| format!("{} : {e}", self.name))?;
        Ok((ty, b))
    }
    pub fn plain(&self, k: &str, dims: &[usize]) -> Result<Vec<f32>, String> {
        let lines = dims[1..].iter().product();
        let (ty, b) = self.raw(k, dims, 0..lines)?;
        let mut out = vec![0.0; dims[0] * lines];
        b.chunks_exact(ty.row_bytes(dims[0])).zip(out.chunks_exact_mut(dims[0])).for_each(|(b, o)| decode_fast(ty, b, o));
        Ok(out)
    }
    /// Les premières lignes d'un tenseur dont la longueur est libre.
    pub fn plain_lines(&self, k: &str, n: usize, lines: usize) -> Result<Vec<f32>, String> {
        let dims = self.g.tensors.get(k).map(|t| t.dims.clone()).filter(|d| d.len() == 2 && d[0] == n && d[1] >= lines).ok_or_else(|| format!("{} : il manque {k}.", self.name))?;
        let (ty, b) = self.raw(k, &dims, 0..lines)?;
        let mut out = vec![0.0; n * lines];
        b.chunks_exact(ty.row_bytes(n)).zip(out.chunks_exact_mut(n)).for_each(|(b, o)| decode_fast(ty, b, o));
        Ok(out)
    }
    pub fn linear(&self, k: &str, ins: usize, outs: usize) -> Result<Linear, String> {
        let (ty, b) = self.raw(&format!("{k}.weight"), &[ins, outs], 0..outs)?;
        let bias = format!("{k}.bias");
        let bias = if self.has(&bias) { self.plain(&bias, &[outs])? } else { vec![] };
        Ok(Linear { ty, all: Arc::new(b), at: 0, bias, ins, outs })
    }
}

/// Rotation des `2 * half` premières valeurs de chaque tête selon la position.
pub(crate) struct Turn {
    pub half: usize,
    pub cos: Vec<f32>,
    pub sin: Vec<f32>,
}
impl Turn {
    pub fn new(t: usize, half: usize, base: f32) -> Turn {
        let arg = |i: usize| (i / half) as f32 * base.powf(-((i % half) as f32) / half as f32);
        Turn { half, cos: (0..t * half).map(|i| arg(i).cos()).collect(), sin: (0..t * half).map(|i| arg(i).sin()).collect() }
    }
    pub fn apply(&self, t: usize, x: &mut [f32]) {
        let h = self.half;
        let (a, b) = x[..2 * h].split_at_mut(h);
        for (((a, b), c), s) in a.iter_mut().zip(b).zip(&self.cos[t * h..]).zip(&self.sin[t * h..]) {
            (*a, *b) = (*a * c - *b * s, *a * s + *b * c);
        }
    }
}

/// Moyenne à zéro, force à un, puis `x * gain + shift`.
pub(crate) fn even_out(x: &mut [f32], [gain, shift]: &[Vec<f32>; 2], eps: f32) {
    #[cfg_attr(target_arch = "x86_64", target_feature(enable = "avx2,fma"))]
    unsafe fn go(x: &mut [f32], gain: &[f32], shift: &[f32], eps: f32) {
        let n = x.len() as f32;
        let sum = |f: &dyn Fn(f32) -> f32| x.chunks(16).map(|c| c.iter().map(|v| f(*v)).sum::<f32>()).sum::<f32>();
        let mean = sum(&|v| v) / n;
        let k = 1.0 / (sum(&|v| (v - mean) * (v - mean)) / n + eps).sqrt();
        x.iter_mut().zip(gain).zip(shift).for_each(|((x, g), s)| *x = ((*x - mean) * k).mul_add(*g, *s));
    }
    // SAFETY: AVX2 et FMA vérifiés au chargement.
    unsafe { go(x, gain, shift, eps) }
}

/// Chaque ligne ramenée à une force de 1, puis `x * gain + shift`.
pub(crate) fn norm_to(pool: &Pool, x: &[f32], gain: &[f32], shift: &[f32], eps: f32, out: &mut Vec<f32>) {
    let n = gain.len();
    out.resize(x.len(), 0.0);
    rows(pool, out, n, |i, o| {
        o.copy_from_slice(&x[i * n..][..n]);
        math::rms_scale(o, gain, eps);
        math::add(o, shift);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chance_is_the_published_one() {
        // Vecteur de contrôle publié avec Philox 4x32-10.
        assert_eq!(philox([0; 4], 0), [0x6627_e8d5, 0xe169_c58d, 0xbc57_ac4c, 0x9b00_dbd8]);
    }

    #[test]
    fn attention_matches_the_definition() {
        let (heads, d, step) = (2, 8, 20);
        let make = |t: usize, s: f32| -> Vec<f32> { (0..t * step).map(|i| (i as f32 * s).sin()).collect() };
        let (q, k, v) = (make(53, 0.7), make(19, 1.3), make(19, 0.3));
        let pool = Pool::new(3);
        let (mut keys, mut out) = (Keys::default(), vec![]);
        keys.set(&pool, &k, &v, step, heads, d);
        keys.look(&pool, &q, step, &mut out, |s| math::soften(s, 0.5));
        for (i, o) in out.iter().enumerate() {
            let (row, c) = (i / (heads * d), i % (heads * d));
            let h = c / d * d;
            let w: Vec<f32> = (0..19).map(|r| (0.5 * (0..d).map(|j| q[row * step + h + j] * k[r * step + h + j]).sum::<f32>()).exp()).collect();
            let want = w.iter().enumerate().map(|(r, w)| w * v[r * step + c]).sum::<f32>() / w.iter().sum::<f32>();
            assert!((o - want).abs() < 1e-4, "{i} : {o}, attendu {want}");
        }
    }

    #[test]
    fn shared_heads_and_windows_match_the_definition() {
        let (heads, shared, d, t) = (4, 2, 8, 210);
        let make = |n: usize, s: f32| -> Vec<f32> { (0..n).map(|i| (i as f32 * s).sin()).collect() };
        let (q, k, v) = (make(t * heads * d, 0.7), make(t * shared * d, 1.3), make(t * shared * d, 0.3));
        let pool = Pool::new(3);
        let near = |i: usize| i.saturating_sub(20)..(i + 21).min(t);
        let past = |i: usize| 0..i + 1;
        for see in [&near as &(dyn Fn(usize) -> Range<usize> + Sync), &past, &|_| 0..t] {
            let mut out = vec![];
            attend(&pool, &q, &k, &v, heads, shared, d, see, &mut out);
            for i in [0, 5, 95, 96, 209] {
                for h in 0..heads {
                    let dot = |r: usize| (0..d).map(|j| q[(i * heads + h) * d + j] * k[(r * shared + h / 2) * d + j]).sum::<f32>();
                    let w: Vec<(usize, f32)> = see(i).map(|r| (r, (dot(r) / (d as f32).sqrt()).exp())).collect();
                    let sum: f32 = w.iter().map(|w| w.1).sum();
                    for j in 0..d {
                        let want: f32 = w.iter().map(|(r, w)| w * v[(r * shared + h / 2) * d + j]).sum::<f32>() / sum;
                        let got = out[(i * heads + h) * d + j];
                        assert!((got - want).abs() < 1e-4, "{i} {h} {j} : {got}, attendu {want}");
                    }
                }
            }
            if see(0).len() == t {
                let (mut keys, mut same) = (Keys::default(), vec![]);
                keys.set(&pool, &k, &v, shared * d, shared, d);
                keys.shared(&pool, &q, heads * d, heads, &mut same, |s| math::soften(s, 1.0 / (d as f32).sqrt()));
                assert!(same.iter().zip(&out).all(|(a, b)| (a - b).abs() < 1e-4));
            }
        }
    }
}
