//! Attention linéaire à portes (« gated delta net ») : au lieu de garder chaque mot passé, chaque tête tient un
//! tableau de 128 × 128 qu'elle corrige à chaque mot. La mémoire et le temps par mot ne grandissent jamais.
//!
//! Un tel état ne se rembobine pas. Les mots seulement proposés restent donc en attente : ils répondent sur une copie
//! de travail, ligne par ligne, et n'entrent dans l'état qu'au passage suivant, s'ils ont été acceptés.

use crate::math::{rms_norm, silu_mul};
use crate::pool::{Out, Pool};
#[cfg(target_arch = "x86_64")]
use std::arch::x86_64::*;

/// Largeur d'une tête, clés et valeurs.
pub const S: usize = 128;
/// Mots passés vus par la petite convolution.
const PAST: usize = 3;
/// Un lot plus long n'est jamais une proposition : tout entre dans l'état.
const SHORT: usize = 16;

pub struct Delta {
    /// Têtes de questions et de clés, puis de valeurs (un multiple).
    pub keys: usize,
    pub vals: usize,
    /// Les poids de la convolution, un rang de temps après l'autre.
    conv: Vec<f32>,
    dt: Vec<f32>,
    a: Vec<f32>,
    norm: Vec<f32>,
    /// Les têtes de valeurs qui partagent une clé sont voisines dans la projection de sortie.
    grouped: bool,
}

/// L'état d'une couche. Les derniers tokens d'un lot court n'y sont pas encore appliqués : ils peuvent être refusés.
#[derive(Clone, Default)]
pub struct State {
    s: Vec<f32>,
    /// Entrées de la convolution : les 3 dernières appliquées, puis celles des tokens en attente.
    conv: Vec<f32>,
    wait: Vec<Word>,
}
/// Ce qu'un token fait à l'état : clés, valeurs, et par tête la part gardée et la force de la correction.
#[derive(Clone)]
struct Word {
    k: Vec<f32>,
    v: Vec<f32>,
    gates: Vec<[f32; 2]>,
}
/// Un token vu par une tête ; `q` absent s'il a déjà répondu.
struct Turn<'a> {
    q: Option<&'a [f32; S]>,
    k: &'a [f32; S],
    v: &'a [f32; S],
    g: f32,
    b: f32,
    kq: f32,
}

impl State {
    /// Écrit l'état. Faux si des tokens attendent encore d'être acceptés : il faudrait les garder aussi.
    pub fn dump(&self, w: &mut dyn std::io::Write) -> std::io::Result<bool> {
        if !self.wait.is_empty() {
            return Ok(false);
        }
        for v in [&self.s, &self.conv] {
            for c in v.chunks(4096) {
                w.write_all(&c.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>())?;
            }
        }
        Ok(true)
    }
    /// Relit un état de même forme.
    pub fn restore(&mut self, r: &mut dyn std::io::Read) -> std::io::Result<()> {
        self.wait.clear();
        for v in [&mut self.s, &mut self.conv] {
            let mut b = vec![0u8; v.len() * 4];
            r.read_exact(&mut b)?;
            v.iter_mut().zip(b.chunks_exact(4)).for_each(|(x, b)| *x = f32::from_le_bytes(b.try_into().unwrap()));
        }
        Ok(())
    }
}

impl Delta {
    /// `conv` : 4 poids par canal, à la suite.
    pub fn new(keys: usize, vals: usize, conv: &[f32], dt: Vec<f32>, a: Vec<f32>, norm: Vec<f32>, grouped: bool) -> Delta {
        let n = conv.len() / (PAST + 1);
        let conv = (0..(PAST + 1) * n).map(|i| conv[i % n * (PAST + 1) + i / n]).collect();
        Delta { keys, vals, conv, dt, a, norm, grouped }
    }
    /// Canaux : questions, clés, valeurs.
    pub fn width(&self) -> usize {
        (2 * self.keys + self.vals) * S
    }
    pub fn state(&self) -> State {
        State { s: vec![0.0; self.vals * S * S], conv: vec![0.0; PAST * self.width()], wait: vec![] }
    }

    /// Avance de `t` tokens. `qkv`, `z`, `alpha`, `beta` : les projections de l'entrée ; `out` reçoit `t × vals × 128`.
    #[allow(clippy::too_many_arguments)]
    pub fn run(&self, pool: &Pool, st: &mut State, qkv: &[f32], z: &[f32], alpha: &[f32], beta: &[f32], eps: f32, out: &mut [f32]) {
        let (w, nv, nk) = (self.width(), self.vals, self.keys);
        let t = qkv.len() / w;
        assert!(z.len() == t * nv * S && out.len() == z.len() && alpha.len() == t * nv && beta.len() == t * nv, "dimensions incohérentes");
        let old = std::mem::take(&mut st.wait);
        let mut rows = std::mem::take(&mut st.conv);
        rows.drain(..old.len() * w);
        rows.extend_from_slice(qkv);
        let mut mix = vec![0f32; t * w];
        let mp = Out(mix.as_mut_ptr());
        let ones = vec![1f32; w];
        pool.run(t, |i| {
            // SAFETY: une ligne par tâche.
            let m = unsafe { mp.slice(i * w, w) };
            for p in 0..=PAST {
                let (x, c) = (&rows[(i + p) * w..][..w], &self.conv[p * w..][..w]);
                m.iter_mut().zip(x).zip(c).for_each(|((m, x), c)| *m += x * c);
            }
            silu_mul(m, &ones);
            for h in m[..2 * nk * S].chunks_exact_mut(S) {
                let n = 1.0 / (h.iter().map(|v| v * v).sum::<f32>() + eps).sqrt();
                h.iter_mut().for_each(|v| *v *= n);
            }
        });
        let gates: Vec<[f32; 2]> = (0..t * nv)
            .map(|i| {
                let x = alpha[i] + self.dt[i % nv];
                let soft = x.max(0.0) + (-x.abs()).exp().ln_1p();
                [(soft * self.a[i % nv]).exp(), 1.0 / (1.0 + (-beta[i]).exp())]
            })
            .collect();
        // Le premier token d'un lot est toujours bon ; les suivants ne sont que proposés quand le lot est court.
        let sure = if t <= SHORT { 1 } else { t };
        let (sp, op) = (Out(st.s.as_mut_ptr()), Out(out.as_mut_ptr()));
        pool.run(nv, |h| {
            let at = h % nk;
            // La place de cette tête dans la projection de sortie.
            let to = if self.grouped { h / nk + nv / nk * at } else { h };
            let head = |m: &[f32], n: usize| -> *const [f32; S] { m[n * S..].first_chunk::<S>().unwrap() };
            // SAFETY: chaque tâche a sa tête : son état et ses colonnes de sortie ; les pointeurs visent `old` et `mix`.
            unsafe {
                let turns: Vec<Turn> = old
                    .iter()
                    .map(|o| Turn { q: None, k: &*head(&o.k, at), v: &*head(&o.v, h), g: o.gates[h][0], b: o.gates[h][1], kq: 0.0 })
                    .chain((0..t).map(|i| {
                        let m = &mix[i * w..][..w];
                        let (q, k, [g, b]) = (&*head(m, at), &*head(m, nk + at), gates[i * nv + h]);
                        Turn { q: Some(q), k, v: &*head(m, 2 * nk + h), g, b, kq: crate::quant::dot_f32(k.as_ptr(), q.as_ptr(), S) }
                    }))
                    .collect();
                let s = sp.slice(h * S * S, S * S);
                let mut y = vec![[0f32; S]; t];
                let keep = old.len() + sure;
                // Par paquets : une ligne d'état et les tokens d'un paquet tiennent dans le cache le plus proche.
                for (c, part) in turns.chunks(SHORT).enumerate() {
                    let first = c * SHORT;
                    sweep(s, part, keep.saturating_sub(first).min(part.len()), &mut y[first.saturating_sub(old.len())..], old.len().saturating_sub(first));
                }
                for (i, y) in y.iter().enumerate() {
                    let o = op.slice((i * nv + to) * S, S);
                    o.copy_from_slice(&z[(i * nv + h) * S..][..S]);
                    let mut n = [0f32; S];
                    rms_norm(y, &self.norm, eps, &mut n);
                    silu_mul(o, &n);
                }
            }
        });
        st.wait = (sure..t)
            .map(|i| {
                let m = &mix[i * w..][..w];
                Word { k: m[nk * S..2 * nk * S].to_vec(), v: m[2 * nk * S..].to_vec(), gates: gates[i * nv..][..nv].to_vec() }
            })
            .collect();
        rows.drain(..sure * w);
        st.conv = rows;
    }

    /// Oublie les `n` derniers tokens. Faux s'ils sont déjà dans l'état.
    pub fn forget(&self, st: &mut State, n: usize) -> bool {
        if n > st.wait.len() {
            return false;
        }
        st.wait.truncate(st.wait.len() - n);
        st.conv.truncate(st.conv.len() - n * self.width());
        true
    }
}

/// Une suite de tokens pour une tête, en une seule lecture du tableau. Pour chacun, l'état s'efface un peu, se corrige
/// vers `v`, puis répond à `q` :
///     s ← g·s ; d = (v − s·k)·b ; s ← s + d·kᵀ ; y = s·q / √128
/// Seuls les `keep` premiers tokens modifient le tableau. `y` reçoit les réponses des tokens après les `mute` premiers.
/// # Safety
/// AVX2 et FMA présents, `s` de 128 lignes de 128.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn sweep(s: &mut [f32], turns: &[Turn], keep: usize, y: &mut [[f32; S]], mute: usize) {
    unsafe {
        let root = 1.0 / (S as f32).sqrt();
        let mut spare = [0f32; S];
        for (j, r) in s.chunks_exact_mut(S).enumerate() {
            // Au-delà des tokens sûrs, on continue sur une copie de la ligne.
            let mut p = r.as_mut_ptr();
            for (i, t) in turns.iter().enumerate() {
                let to = if i < keep { p } else { spare.as_mut_ptr() };
                let (sk, sq) = match t.q {
                    Some(q) => dots(p, t.k, q),
                    // Le même calcul, dans le même ordre, que lorsque ce token était proposé : l'état est identique au bit près.
                    None => (dots(p, t.k, t.k).0, 0.0),
                };
                let d = (t.v[j] - t.g * sk) * t.b;
                if i >= mute {
                    y[i - mute][j] = (t.g * sq + d * t.kq) * root;
                }
                // Le dernier token n'a plus personne après lui : inutile d'écrire son effet s'il n'est pas sûr.
                if i < keep || i + 1 < turns.len() {
                    let (gv, dv) = (_mm256_set1_ps(t.g), _mm256_set1_ps(d));
                    for i in (0..S).step_by(8) {
                        let x = _mm256_mul_ps(_mm256_loadu_ps(p.add(i)), gv);
                        _mm256_storeu_ps(to.add(i), _mm256_fmadd_ps(dv, _mm256_loadu_ps(t.k.as_ptr().add(i)), x));
                    }
                }
                p = to;
            }
        }
    }
}

/// Deux produits scalaires avec la même ligne.
#[inline]
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn dots(p: *const f32, k: &[f32; S], q: &[f32; S]) -> (f32, f32) {
    unsafe {
        let z = _mm256_setzero_ps();
        let (mut a, mut b, mut c, mut d) = (z, z, z, z);
        for i in (0..S).step_by(16) {
            let (x, z) = (_mm256_loadu_ps(p.add(i)), _mm256_loadu_ps(p.add(i + 8)));
            a = _mm256_fmadd_ps(x, _mm256_loadu_ps(k.as_ptr().add(i)), a);
            b = _mm256_fmadd_ps(z, _mm256_loadu_ps(k.as_ptr().add(i + 8)), b);
            c = _mm256_fmadd_ps(x, _mm256_loadu_ps(q.as_ptr().add(i)), c);
            d = _mm256_fmadd_ps(z, _mm256_loadu_ps(q.as_ptr().add(i + 8)), d);
        }
        let t = _mm256_hadd_ps(_mm256_add_ps(a, b), _mm256_add_ps(c, d));
        let t = _mm_add_ps(_mm256_castps256_ps128(t), _mm256_extractf128_ps::<1>(t));
        let t = _mm_hadd_ps(t, t);
        (_mm_cvtss_f32(t), _mm_cvtss_f32(_mm_shuffle_ps::<1>(t, t)))
    }
}

/// La même suite d'opérations, scalaire, pour les machines sans AVX2.
#[cfg(not(target_arch = "x86_64"))]
unsafe fn sweep(s: &mut [f32], turns: &[Turn], keep: usize, y: &mut [[f32; S]], mute: usize) {
    unsafe {
        let root = 1.0 / (S as f32).sqrt();
        let mut spare = [0f32; S];
        for (j, r) in s.chunks_exact_mut(S).enumerate() {
            let mut p = r.as_mut_ptr();
            for (i, t) in turns.iter().enumerate() {
                let to = if i < keep { p } else { spare.as_mut_ptr() };
                let (sk, sq) = match t.q {
                    Some(q) => dots(p, t.k, q),
                    None => (dots(p, t.k, t.k).0, 0.0),
                };
                let d = (t.v[j] - t.g * sk) * t.b;
                if i >= mute {
                    y[i - mute][j] = (t.g * sq + d * t.kq) * root;
                }
                if i < keep || i + 1 < turns.len() {
                    for k in 0..S {
                        *to.add(k) = *p.add(k) * t.g + d * t.k[k];
                    }
                }
                p = to;
            }
        }
    }
}

/// Produit scalaire double, version scalaire.
#[cfg(not(target_arch = "x86_64"))]
unsafe fn dots(p: *const f32, k: &[f32; S], q: &[f32; S]) -> (f32, f32) {
    let (mut a, mut b) = (0f32, 0f32);
    for i in 0..S {
        let x = unsafe { *p.add(i) };
        a += x * k[i];
        b += x * q[i];
    }
    (a, b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(n: usize, seed: f32) -> Vec<f32> {
        (0..n).map(|i| ((i as f32 + seed) * 12.9898).sin() * 0.7).collect()
    }

    #[test]
    fn batches_equal_single_steps_and_can_be_undone() {
        let (nk, nv, t) = (2, 4, 40);
        let w = (2 * nk + nv) * S;
        let d = Delta::new(nk, nv, &noise(4 * w, 1.0), noise(nv, 2.0), vec![-0.3; nv], noise(S, 3.0), true);
        let pool = Pool::new(3);
        let (qkv, z, al, be) = (noise(t * w, 4.0), noise(t * nv * S, 5.0), noise(t * nv, 6.0), noise(t * nv, 7.0));
        let go = |st: &mut State, a: usize, b: usize| {
            let mut out = vec![0f32; (b - a) * nv * S];
            let c = |v: &'_ [f32], n: usize| v[a * n..b * n].to_vec();
            d.run(&pool, st, &c(&qkv, w), &c(&z, nv * S), &c(&al, nv), &c(&be, nv), 1e-6, &mut out);
            out
        };
        let near = |a: &[f32], b: &[f32]| a.len() == b.len() && a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-5);
        let mut one = d.state();
        let singles: Vec<f32> = (0..t).flat_map(|i| go(&mut one, i, i + 1)).collect();
        let at = |a: usize, b: usize| &singles[a * nv * S..b * nv * S];
        // Un long lot d'un coup.
        let mut all = d.state();
        assert!(near(&go(&mut all, 0, t), &singles) && near(&all.s, &one.s) && near(&all.conv, &one.conv));
        // Des lots courts, dont on refuse une partie : même résultat qu'en ligne droite.
        let mut st = d.state();
        assert!(near(&go(&mut st, 0, 5), at(0, 5)));
        assert!(!d.forget(&mut st, 5) && d.forget(&mut st, 3));
        assert!(near(&go(&mut st, 2, 4), at(2, 4)));
        assert!(near(&go(&mut st, 4, 5), at(4, 5)));
        assert!(near(&go(&mut st, 5, 21), at(5, 21)));
        assert!(near(&go(&mut st, 21, t), at(21, t)));
        assert!(near(&st.s, &one.s) && near(&st.conv, &one.conv));
        // Proposer puis accepter ou refuser ne change pas un seul bit.
        let (mut a, mut b) = (d.state(), d.state());
        let plain: Vec<f32> = (0..12).flat_map(|i| go(&mut a, i, i + 1)).collect();
        let mut drafted = vec![];
        for i in (0..12).step_by(2) {
            let y = go(&mut b, i, (i + 3).min(t));
            assert!(d.forget(&mut b, 1));
            drafted.extend_from_slice(&y[..2 * nv * S]);
        }
        assert!(plain.iter().zip(&drafted).all(|(a, b)| a.to_bits() == b.to_bits()), "une proposition a changé le calcul");
    }
}
