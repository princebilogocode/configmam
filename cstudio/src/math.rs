//! Petites opérations vectorielles, et la multiplication de matrices répartie sur les fils.

use crate::pool::{Out, Pool};
use crate::quant::{Input, Ty, dot, dot_n};
use std::arch::x86_64::*;

/// exp() sur 8 valeurs, erreur relative ~2e-7 (réduction par ln 2 puis polynôme).
#[inline]
#[target_feature(enable = "avx2,fma")]
unsafe fn exp8(x: __m256) -> __m256 {
    let x = _mm256_max_ps(_mm256_min_ps(x, _mm256_set1_ps(88.0)), _mm256_set1_ps(-87.0));
    let n = _mm256_round_ps(_mm256_mul_ps(x, _mm256_set1_ps(std::f32::consts::LOG2_E)), 8);
    let r = _mm256_fnmadd_ps(n, _mm256_set1_ps(0.693_145_75), x);
    let r = _mm256_fnmadd_ps(n, _mm256_set1_ps(1.428_606_8e-6), r);
    let mut p = _mm256_set1_ps(1.0 / 720.0);
    for c in [1.0 / 120.0, 1.0 / 24.0, 1.0 / 6.0, 0.5, 1.0, 1.0] {
        p = _mm256_fmadd_ps(p, r, _mm256_set1_ps(c));
    }
    let e = _mm256_slli_epi32(_mm256_add_epi32(_mm256_cvtps_epi32(n), _mm256_set1_epi32(127)), 23);
    _mm256_mul_ps(p, _mm256_castsi256_ps(e))
}

/// `x = softmax(x)`
pub fn softmax(x: &mut [f32]) {
    let max = x.iter().fold(f32::MIN, |a, &b| a.max(b));
    let mut sum = 0.0;
    // SAFETY: AVX2 vérifié au chargement du modèle.
    unsafe { exp_shifted(x, max) };
    for v in x.iter() {
        sum += *v;
    }
    let k = 1.0 / sum;
    x.iter_mut().for_each(|v| *v *= k);
}

#[target_feature(enable = "avx2,fma")]
unsafe fn exp_shifted(x: &mut [f32], max: f32) {
    let m = _mm256_set1_ps(max);
    let mut it = x.chunks_exact_mut(8);
    for c in &mut it {
        unsafe { _mm256_storeu_ps(c.as_mut_ptr(), exp8(_mm256_sub_ps(_mm256_loadu_ps(c.as_ptr()), m))) };
    }
    it.into_remainder().iter_mut().for_each(|v| *v = (*v - max).exp());
}

/// `a = silu(a) * b`
pub fn silu_mul(a: &mut [f32], b: &[f32]) {
    #[target_feature(enable = "avx2,fma")]
    unsafe fn go(a: &mut [f32], b: &[f32]) {
        let one = _mm256_set1_ps(1.0);
        let n = a.len() / 8 * 8;
        for i in (0..n).step_by(8) {
            unsafe {
                let x = _mm256_loadu_ps(a.as_ptr().add(i));
                let e = exp8(_mm256_sub_ps(_mm256_setzero_ps(), x));
                let s = _mm256_div_ps(x, _mm256_add_ps(one, e));
                _mm256_storeu_ps(a.as_mut_ptr().add(i), _mm256_mul_ps(s, _mm256_loadu_ps(b.as_ptr().add(i))));
            }
        }
        for i in n..a.len() {
            a[i] = a[i] / (1.0 + (-a[i]).exp()) * b[i];
        }
    }
    debug_assert_eq!(a.len(), b.len());
    // SAFETY: AVX2 vérifié au chargement, longueurs égales.
    unsafe { go(a, b) }
}

/// `out = x / rms(x) * g`
pub fn rms_norm(x: &[f32], g: &[f32], eps: f32, out: &mut [f32]) {
    let s: f32 = x.chunks(16).map(|c| c.iter().map(|v| v * v).sum::<f32>()).sum();
    let k = 1.0 / (s / x.len() as f32 + eps).sqrt();
    for ((o, v), g) in out.iter_mut().zip(x).zip(g) {
        *o = v * k * g;
    }
}

pub fn add(a: &mut [f32], b: &[f32]) {
    a.iter_mut().zip(b).for_each(|(a, b)| *a += b);
}

/// Matrice de `outs` lignes de `ins` valeurs.
#[derive(Clone, Copy)]
pub struct Mat {
    pub p: *const u8,
    pub ty: Ty,
    pub ins: usize,
    pub outs: usize,
}
// SAFETY: les poids ne changent plus après le chargement.
unsafe impl Send for Mat {}
unsafe impl Sync for Mat {}

/// `out[t] = m · x[t]` pour chaque ligne d'entrée.
pub fn mul(pool: &Pool, m: &Mat, x: &[f32], out: &mut [f32], tmp: &mut Vec<Input>) {
    let t = x.len() / m.ins;
    // Vérifié même en version finale : un fil écrirait hors du tampon.
    assert!(x.len() == t * m.ins && out.len() == t * m.outs, "dimensions incohérentes");
    if tmp.len() < t {
        tmp.resize_with(t, Input::default);
    }
    let ip = Out(tmp.as_mut_ptr());
    if t > 4 {
        pool.run(t, |i| unsafe { ip.slice(i, 1)[0].set(m.ty, &x[i * m.ins..][..m.ins]) });
    } else {
        (0..t).for_each(|i| tmp[i].set(m.ty, &x[i * m.ins..][..m.ins]));
    }
    let inputs = &tmp[..t];
    let rb = m.ty.row_bytes(m.ins);
    // Un paquet de lignes tient dans le cache L2, et il y en a assez pour équilibrer les fils.
    let chunk = (m.outs / (pool.threads() * 4)).clamp(8, (128 << 10) / rb.min(128 << 10)).max(1);
    let o = Out(out.as_mut_ptr());
    pool.run(m.outs.div_ceil(chunk), |c| {
        let rows = c * chunk..((c + 1) * chunk).min(m.outs);
        let mut i = 0;
        // SAFETY (tout le bloc) : chaque fil écrit ses propres lignes ; la ligne `r` est dans la matrice et
        // les entrées sont préparées pour ce format.
        while i + 4 <= t {
            let x = [&inputs[i], &inputs[i + 1], &inputs[i + 2], &inputs[i + 3]];
            for r in rows.clone() {
                let v = unsafe { dot_n(m.ty, m.p.add(r * rb), x, m.ins) };
                for (c, v) in v.into_iter().enumerate() {
                    unsafe { o.slice((i + c) * m.outs + r, 1)[0] = v };
                }
            }
            i += 4;
        }
        for (i, x) in inputs.iter().enumerate().skip(i) {
            let o = unsafe { o.slice(i * m.outs + rows.start, rows.len()) };
            for (r, o) in rows.clone().zip(o) {
                *o = unsafe { dot(m.ty, m.p.add(r * rb), x, m.ins) };
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vector_functions_match_std() {
        let x: Vec<f32> = (0..100).map(|i| i as f32 * 0.37 - 20.0).collect();
        let mut a = x.clone();
        silu_mul(&mut a, &vec![1.0; 100]);
        for (a, x) in a.iter().zip(&x) {
            let w = x / (1.0 + (-x).exp());
            assert!((a - w).abs() <= 1e-6 + w.abs() * 1e-5, "silu({x}) = {a}, attendu {w}");
        }
        let mut s = x.clone();
        softmax(&mut s);
        let max = 99.0f32 * 0.37 - 20.0;
        let sum: f64 = x.iter().map(|v| ((v - max) as f64).exp()).sum();
        for (s, x) in s.iter().zip(&x) {
            let w = ((x - max) as f64).exp() / sum;
            assert!((*s as f64 - w).abs() < 1e-6);
        }
    }
}
