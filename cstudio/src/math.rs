//! Petites opérations vectorielles, et la multiplication de matrices répartie sur les fils.

use crate::pool::{Out, Pool};
use crate::quant::{Input, Ty, dot, dot_n};
#[cfg(target_arch = "x86_64")]
use std::arch::x86_64::*;

/// exp() sur 8 valeurs, erreur relative ~2e-7 (réduction par ln 2 puis polynôme).
#[inline]
#[cfg(target_arch = "x86_64")]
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
    #[cfg(target_arch = "x86_64")]
    unsafe { exp_shifted(x, max) };
    #[cfg(target_arch = "aarch64")]
    crate::neon::exp_shifted(x, max);
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    x.iter_mut().for_each(|v| *v = (*v - max).exp());
    for v in x.iter() {
        sum += *v;
    }
    let k = 1.0 / sum;
    x.iter_mut().for_each(|v| *v *= k);
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn exp_shifted(x: &mut [f32], max: f32) {
    let m = _mm256_set1_ps(max);
    let mut it = x.chunks_exact_mut(8);
    for c in &mut it {
        unsafe { _mm256_storeu_ps(c.as_mut_ptr(), exp8(_mm256_sub_ps(_mm256_loadu_ps(c.as_ptr()), m))) };
    }
    it.into_remainder().iter_mut().for_each(|v| *v = (*v - max).exp());
}

/// `x = softmax(k x)`, sommes comprises en vectoriel : pour les longues lignes du son et de l'image.
pub fn soften(x: &mut [f32], k: f32) {
    #[cfg(target_arch = "x86_64")]
    let sum = {
        // SAFETY: AVX2 vérifié au chargement du modèle.
        unsafe { exp_sum::<true>(x, k) }.1
    };
    #[cfg(not(target_arch = "x86_64"))]
    let sum = exp_sum_scalar::<true>(x, k).1;
    let k = 1.0 / sum;
    x.iter_mut().for_each(|v| *v *= k);
}

/// `x = ln(softmax(x))` ; les valeurs interdites (-inf) le restent.
pub fn log_softmax(x: &mut [f32]) {
    #[cfg(target_arch = "x86_64")]
    let (top, sum) = {
        // SAFETY: AVX2 vérifié au chargement du modèle.
        unsafe { exp_sum::<false>(x, 1.0) }
    };
    #[cfg(not(target_arch = "x86_64"))]
    let (top, sum) = exp_sum_scalar::<false>(x, 1.0);
    if top.is_finite() {
        let k = top + sum.ln();
        x.iter_mut().for_each(|v| *v -= k);
    }
}

/// Le maximum de `k x`, et la somme de `exp(k x - max)`, écrite dans `x` si `KEEP`.
#[cfg(not(target_arch = "x86_64"))]
fn exp_sum_scalar<const KEEP: bool>(x: &mut [f32], k: f32) -> (f32, f32) {
    #[cfg(target_arch = "aarch64")]
    return crate::neon::exp_sum::<KEEP>(x, k);
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
    let top = x.iter().fold(f32::NEG_INFINITY, |a, v| a.max(k * *v));
    let mut sum = 0.0;
    for v in x.iter_mut() {
        let e = (k * *v - top).exp();
        sum += e;
        if KEEP {
            *v = e;
        }
    }
    (top, sum)
    }
}

/// Le maximum de `k x`, et la somme de `exp(k x - max)`, écrite dans `x` si `KEEP`.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn exp_sum<const KEEP: bool>(x: &mut [f32], k: f32) -> (f32, f32) {
    let kv = _mm256_set1_ps(k);
    let n = x.len() / 8 * 8;
    let add = |v: __m256, f: fn(f32, f32) -> f32| {
        let mut t = [0f32; 8];
        // SAFETY: huit valeurs.
        unsafe { _mm256_storeu_ps(t.as_mut_ptr(), v) };
        t.into_iter().reduce(f).unwrap()
    };
    unsafe {
        let mut m = _mm256_set1_ps(f32::NEG_INFINITY);
        for i in (0..n).step_by(8) {
            m = _mm256_max_ps(m, _mm256_mul_ps(kv, _mm256_loadu_ps(x.as_ptr().add(i))));
        }
        let top = x[n..].iter().fold(add(m, f32::max), |a, v| a.max(k * v));
        let (t, mut s) = (_mm256_set1_ps(top), _mm256_setzero_ps());
        for i in (0..n).step_by(8) {
            let e = exp8(_mm256_fmsub_ps(kv, _mm256_loadu_ps(x.as_ptr().add(i)), t));
            s = _mm256_add_ps(s, e);
            if KEEP {
                _mm256_storeu_ps(x.as_mut_ptr().add(i), e);
            }
        }
        let mut sum = add(s, |a, b| a + b);
        for v in &mut x[n..] {
            let e = (k * *v - top).exp();
            sum += e;
            if KEEP {
                *v = e;
            }
        }
        (top, sum)
    }
}

/// `x = gelu(x)`, la forme exacte : x fois la probabilité qu'une loi normale soit sous x.
pub fn gelu(x: &mut [f32]) {
    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2,fma")]
    unsafe fn go(x: &mut [f32]) {
        let (one, half, sign) = (_mm256_set1_ps(1.0), _mm256_set1_ps(0.5), _mm256_set1_ps(-0.0));
        let mut last = [0f32; 8];
        let one8 = |p: *mut f32| unsafe {
            let x = _mm256_loadu_ps(p);
            let z = _mm256_mul_ps(_mm256_andnot_ps(sign, x), _mm256_set1_ps(std::f32::consts::FRAC_1_SQRT_2));
            // Abramowitz et Stegun 7.1.26 : erreur sous 1,5e-7.
            let t = _mm256_div_ps(one, _mm256_fmadd_ps(z, _mm256_set1_ps(0.327_591_1), one));
            let mut s = _mm256_set1_ps(1.061_405_4);
            for c in [-1.453_152, 1.421_413_7, -0.284_496_74, 0.254_829_6] {
                s = _mm256_fmadd_ps(s, t, _mm256_set1_ps(c));
            }
            let e = exp8(_mm256_xor_ps(sign, _mm256_mul_ps(z, z)));
            // moitié de erfc(z) : la part de la loi au-delà de |x|
            let tail = _mm256_mul_ps(half, _mm256_mul_ps(_mm256_mul_ps(s, t), e));
            // Nul au-delà de 8 : la vraie valeur (1e-17) ne compte pas, et un nombre dénormalisé freinerait les produits suivants.
            let tail = _mm256_and_ps(tail, _mm256_cmp_ps(z, _mm256_set1_ps(6.0), _CMP_LT_OQ));
            let below = _mm256_blendv_ps(_mm256_sub_ps(one, tail), tail, x);
            _mm256_storeu_ps(p, _mm256_mul_ps(x, below));
        };
        let mut it = x.chunks_exact_mut(8);
        for c in &mut it {
            one8(c.as_mut_ptr());
        }
        let r = it.into_remainder();
        last[..r.len()].copy_from_slice(r);
        one8(last.as_mut_ptr());
        r.copy_from_slice(&last[..r.len()]);
    }
    #[cfg(target_arch = "x86_64")]
    {
        // SAFETY: AVX2 vérifié au chargement du modèle.
        unsafe { go(x) }
    }
    #[cfg(target_arch = "aarch64")]
    crate::neon::gelu(x);
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    for v in x.iter_mut() {
        let a = *v;
        let z = a.abs() * std::f32::consts::FRAC_1_SQRT_2;
        let t = 1.0 / (1.0 + 0.327_591_1 * z);
        let mut s = 1.061_405_4;
        for c in [-1.453_152, 1.421_413_7, -0.284_496_74, 0.254_829_6] {
            s = s * t + c;
        }
        let tail = if z < 6.0 { 0.5 * s * t * (-z * z).exp() } else { 0.0 };
        *v = if a < 0.0 { tail } else { 1.0 - tail } * a;
    }
}

/// `f` sur huit valeurs à la fois ; la fin de `x` passe par un tampon.
#[inline]
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn each8(x: &mut [f32], f: impl Fn(__m256, usize) -> __m256) {
    let n = x.len() / 8 * 8;
    for i in (0..n).step_by(8) {
        unsafe { _mm256_storeu_ps(x.as_mut_ptr().add(i), f(_mm256_loadu_ps(x.as_ptr().add(i)), i)) };
    }
    if n < x.len() {
        let mut t = [0f32; 8];
        t[..x.len() - n].copy_from_slice(&x[n..]);
        unsafe { _mm256_storeu_ps(t.as_mut_ptr(), f(_mm256_loadu_ps(t.as_ptr()), n)) };
        let l = x.len() - n;
        x[n..].copy_from_slice(&t[..l]);
    }
}

#[inline]
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn tanh8(x: __m256) -> __m256 {
    let one = _mm256_set1_ps(1.0);
    let e = unsafe { exp8(_mm256_add_ps(x, x)) };
    _mm256_div_ps(_mm256_sub_ps(e, one), _mm256_add_ps(e, one))
}

/// `x = tanh(k x)`
pub fn tanh(x: &mut [f32], k: f32) {
    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2,fma")]
    unsafe fn go(x: &mut [f32], k: f32) {
        let k = _mm256_set1_ps(k);
        unsafe { each8(x, |v, _| tanh8(_mm256_mul_ps(v, k))) }
    }
    // SAFETY: AVX2 vérifié au chargement du modèle.
    #[cfg(target_arch = "x86_64")]
    unsafe {
        go(x, k)
    }
    #[cfg(target_arch = "aarch64")]
    crate::neon::tanh(x, k);
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    x.iter_mut().for_each(|v| *v = (*v * k).tanh());
}

/// `x = tanh(k x) * gain + shift`
pub fn squash(x: &mut [f32], k: f32, gain: &[f32], shift: &[f32]) {
    #[cfg_attr(target_arch = "x86_64", target_feature(enable = "avx2,fma"))]
    unsafe fn go(x: &mut [f32], gain: &[f32], shift: &[f32]) {
        x.iter_mut().zip(gain).zip(shift).for_each(|((x, g), s)| *x = x.mul_add(*g, *s));
    }
    tanh(x, k);
    // SAFETY: AVX2 vérifié au chargement du modèle.
    unsafe { go(x, gain, shift) }
}

/// `x = gelu(x)`, la forme approchée par une tangente hyperbolique, celle de Gemma.
pub fn gelu_tanh(x: &mut [f32]) {
    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2,fma")]
    unsafe fn go(x: &mut [f32]) {
        let (one, half) = (_mm256_set1_ps(1.0), _mm256_set1_ps(0.5));
        let (a, b) = (_mm256_set1_ps(0.044_715), _mm256_set1_ps(0.797_884_6));
        let f = |v: __m256, _| unsafe {
            let y = _mm256_mul_ps(_mm256_mul_ps(b, v), _mm256_fmadd_ps(a, _mm256_mul_ps(v, v), one));
            _mm256_mul_ps(_mm256_mul_ps(half, v), _mm256_add_ps(one, tanh8(y)))
        };
        unsafe { each8(x, f) }
    }
    // SAFETY: AVX2 vérifié au chargement du modèle.
    #[cfg(target_arch = "x86_64")]
    unsafe {
        go(x)
    }
    #[cfg(target_arch = "aarch64")]
    crate::neon::gelu_tanh(x);
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    x.iter_mut().for_each(|v| *v = 0.5 * *v * (1.0 + (0.797_884_6 * *v * (1.0 + 0.044_715 * *v * *v)).tanh()));
}

/// `a = silu(a) * b`
pub fn silu_mul(a: &mut [f32], b: &[f32]) {
    debug_assert_eq!(a.len(), b.len());
    #[cfg(target_arch = "x86_64")]
    {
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
        // SAFETY: AVX2 vérifié au chargement, longueurs égales.
        unsafe { go(a, b) }
    }
    #[cfg(target_arch = "aarch64")]
    crate::neon::silu_mul(a, b);
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    for (a, b) in a.iter_mut().zip(b) {
        *a = *a / (1.0 + (-*a).exp()) * *b;
    }
}

/// L'activation de gpt-oss : `a = sigmoïde(1,702 a) * a * (b + 1)`, entrées bornées à 7.
pub fn swiglu_oai(a: &mut [f32], b: &[f32]) {
    debug_assert_eq!(a.len(), b.len());
    #[cfg(target_arch = "x86_64")]
    {
        #[target_feature(enable = "avx2,fma")]
        unsafe fn go(a: &mut [f32], b: &[f32]) {
            let (one, k) = (_mm256_set1_ps(1.0), _mm256_set1_ps(-1.702));
            let (top, low) = (_mm256_set1_ps(7.0), _mm256_set1_ps(-7.0));
            let n = a.len() / 8 * 8;
            for i in (0..n).step_by(8) {
                unsafe {
                    let x = _mm256_min_ps(_mm256_loadu_ps(a.as_ptr().add(i)), top);
                    let y = _mm256_max_ps(_mm256_min_ps(_mm256_loadu_ps(b.as_ptr().add(i)), top), low);
                    let s = _mm256_div_ps(x, _mm256_add_ps(one, exp8(_mm256_mul_ps(k, x))));
                    _mm256_storeu_ps(a.as_mut_ptr().add(i), _mm256_mul_ps(s, _mm256_add_ps(y, one)));
                }
            }
            for i in n..a.len() {
                let x = a[i].min(7.0);
                a[i] = x / (1.0 + (-1.702 * x).exp()) * (b[i].clamp(-7.0, 7.0) + 1.0);
            }
        }
        // SAFETY: AVX2 vérifié au chargement, longueurs égales.
        unsafe { go(a, b) }
    }
    #[cfg(not(target_arch = "x86_64"))]
    for (a, b) in a.iter_mut().zip(b) {
        let x = a.min(7.0);
        *a = x / (1.0 + (-1.702 * x).exp()) * (b.clamp(-7.0, 7.0) + 1.0);
    }
}

/// `out = x / rms(x) * g`
pub fn rms_norm(x: &[f32], g: &[f32], eps: f32, out: &mut [f32]) {
    let s: f32 = x.chunks(16).map(|c| c.iter().map(|v| v * v).sum::<f32>()).sum();
    let k = 1.0 / (s / x.len() as f32 + eps).sqrt();
    for ((o, v), g) in out.iter_mut().zip(x).zip(g) {
        *o = v * k * g;
    }
}

/// `x = x / rms(x) * g`, sur place.
pub fn rms_scale(x: &mut [f32], g: &[f32], eps: f32) {
    #[cfg_attr(target_arch = "x86_64", target_feature(enable = "avx2,fma"))]
    unsafe fn go(x: &mut [f32], g: &[f32], eps: f32) {
        let s: f32 = x.chunks(16).map(|c| c.iter().map(|v| v * v).sum::<f32>()).sum();
        let k = 1.0 / (s / x.len() as f32 + eps).sqrt();
        x.iter_mut().zip(g).for_each(|(x, g)| *x *= k * g);
    }
    // SAFETY: AVX2 vérifié au chargement du modèle.
    unsafe { go(x, g, eps) }
}

/// `a += b c`
pub fn add_mul(a: &mut [f32], b: &[f32], c: &[f32]) {
    #[cfg_attr(target_arch = "x86_64", target_feature(enable = "avx2,fma"))]
    unsafe fn go(a: &mut [f32], b: &[f32], c: &[f32]) {
        a.iter_mut().zip(b).zip(c).for_each(|((a, b), c)| *a = b.mul_add(*c, *a));
    }
    // SAFETY: AVX2 et FMA vérifiés au chargement du modèle.
    unsafe { go(a, b, c) }
}

/// `x += sin²(a x) b`, la non-linéarité des décodeurs de son.
pub fn snake(x: &mut [f32], a: &[f32], b: &[f32]) {
    #[cfg_attr(target_arch = "x86_64", target_feature(enable = "avx2,fma"))]
    unsafe fn go(x: &mut [f32], a: &[f32], b: &[f32]) {
        for ((x, a), b) in x.iter_mut().zip(a).zip(b) {
            // sin² se répète tous les π : on se ramène entre -π/2 et π/2.
            let u = *x * a;
            let k = (u * std::f32::consts::FRAC_1_PI).round_ties_even();
            let u = k.mul_add(8.742_278e-8, k.mul_add(-3.141_592_7, u));
            let s = u * u;
            let p = s.mul_add(-2.388_985_9e-8, 2.752_556_2e-6);
            let p = p.mul_add(s, -1.984_087_4e-4).mul_add(s, 8.333_331e-3).mul_add(s, -1.666_666_7e-1);
            let v = (p * s).mul_add(u, u);
            *x += v * v * b;
        }
    }
    // SAFETY: AVX2 et FMA vérifiés au chargement du modèle.
    unsafe { go(x, a, b) }
}

/// `a += k b`
pub fn add_scaled(a: &mut [f32], k: f32, b: &[f32]) {
    #[cfg(target_arch = "x86_64")]
    {
        #[target_feature(enable = "avx2,fma")]
        unsafe fn go(a: &mut [f32], k: f32, b: &[f32]) {
            a.iter_mut().zip(b).for_each(|(a, b)| *a = b.mul_add(k, *a));
        }
        // SAFETY: AVX2 et FMA vérifiés au chargement du modèle.
        unsafe { go(a, k, b) }
    }
    #[cfg(not(target_arch = "x86_64"))]
    a.iter_mut().zip(b).for_each(|(a, b)| *a = b.mul_add(k, *a));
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
    mul_all(pool, &[*m], x, &mut [out], tmp);
}

/// En dessous de ce nombre d'octets à lire, réveiller les fils coûte plus que le calcul.
const SMALL: usize = 384 << 10;

/// Plusieurs matrices pour la même entrée, en une seule étape des fils. Elles ont le même format et la même largeur.
pub fn mul_all(pool: &Pool, mats: &[Mat], x: &[f32], outs: &mut [&mut [f32]], tmp: &mut Vec<Input>) {
    let Mat { ty, ins, .. } = mats[0];
    let t = x.len() / ins;
    // Vérifié même en version finale : un fil écrirait hors du tampon.
    let fits = mats.len() == outs.len() && mats.iter().zip(&*outs).all(|(m, o)| m.ty == ty && m.ins == ins && o.len() == t * m.outs);
    assert!(x.len() == t * ins && fits, "dimensions incohérentes");
    if tmp.len() < t {
        tmp.resize_with(t, Input::default);
    }
    let ip = Out(tmp.as_mut_ptr());
    if t > 4 {
        // SAFETY: une entrée par tâche.
        pool.run(t, |i| unsafe { ip.slice(i, 1)[0].set(ty, &x[i * ins..][..ins]) });
    } else {
        (0..t).for_each(|i| tmp[i].set(ty, &x[i * ins..][..ins]));
    }
    let inputs = &tmp[..t];
    let rb = ty.row_bytes(ins);
    let mut parts = vec![];
    for (i, m) in mats.iter().enumerate() {
        // Un paquet de lignes tient dans le cache L2, et il y en a assez pour équilibrer les fils.
        let chunk = if ty.is_tern() { crate::tern::chunk(ty, ins, m.outs, pool.threads()) } else { (m.outs / (pool.threads() * 4)).clamp(8, ((128 << 10) / rb.min(128 << 10)).max(8)) };
        parts.extend((0..m.outs).step_by(chunk).map(|a| (i, a..(a + chunk).min(m.outs))));
    }
    let o: Vec<Out<f32>> = outs.iter_mut().map(|o| Out(o.as_mut_ptr())).collect();
    let part = |c: usize| {
        let (i, rows) = parts[c].clone();
        let (m, o) = (&mats[i], &o[i]);
        // SAFETY (tout le bloc) : chaque fil écrit ses propres lignes ; la ligne `r` est dans la matrice et
        // les entrées sont préparées pour ce format.
        if ty.is_tern() {
            return unsafe { crate::tern::rows(ty, m.p, ins, m.outs, inputs, rows, o) };
        }
        let mut i = 0;
        while i + 4 <= t {
            let x = [&inputs[i], &inputs[i + 1], &inputs[i + 2], &inputs[i + 3]];
            for r in rows.clone() {
                let v = unsafe { dot_n(ty, m.p.add(r * rb), x, ins) };
                for (c, v) in v.into_iter().enumerate() {
                    unsafe { o.slice((i + c) * m.outs + r, 1)[0] = v };
                }
            }
            i += 4;
        }
        for (i, x) in inputs.iter().enumerate().skip(i) {
            let o = unsafe { o.slice(i * m.outs + rows.start, rows.len()) };
            for (r, o) in rows.clone().zip(o) {
                *o = unsafe { dot(ty, m.p.add(r * rb), x, ins) };
            }
        }
    };
    if mats.iter().map(|m| m.outs).sum::<usize>() * rb * t <= SMALL {
        (0..parts.len()).for_each(part);
    } else {
        pool.run(parts.len(), part);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snake_matches_std() {
        let x: Vec<f32> = (0..4000).map(|i| i as f32 * 0.037 - 74.0).collect();
        let (a, b) = (vec![1.7; x.len()], vec![0.6; x.len()]);
        let mut y = x.clone();
        snake(&mut y, &a, &b);
        for (x, y) in x.iter().zip(&y) {
            let want = x + (1.7 * x).sin().powi(2) * 0.6;
            assert!((y - want).abs() < 2e-5, "{x} : {y}, attendu {want}");
        }
    }

    #[test]
    fn vector_functions_match_std() {
        let x: Vec<f32> = (0..100).map(|i| i as f32 * 0.37 - 20.0).collect();
        let mut a = x.clone();
        silu_mul(&mut a, &vec![1.0; 100]);
        for (a, x) in a.iter().zip(&x) {
            let w = x / (1.0 + (-x).exp());
            assert!((a - w).abs() <= 1e-6 + w.abs() * 1e-5, "silu({x}) = {a}, attendu {w}");
        }
        let up: Vec<f32> = x.iter().map(|v| 3.0 - v).collect();
        let mut a = x.clone();
        swiglu_oai(&mut a, &up);
        for ((a, x), y) in a.iter().zip(&x).zip(&up) {
            let g = x.min(7.0);
            let w = g / (1.0 + (-1.702 * g).exp()) * (y.clamp(-7.0, 7.0) + 1.0);
            assert!((a - w).abs() <= 1e-5 + w.abs() * 1e-5, "{x} {y} : {a}, attendu {w}");
        }
        let mut g = vec![-3.0, -1.0, -0.1, 0.0, 0.1, 0.5, 1.0, 2.0, 5.0, -8.0];
        gelu(&mut g);
        let mut far: Vec<f32> = (0..64).map(|i| -7.0 - i as f32 * 0.2).collect();
        gelu(&mut far);
        assert!(far.iter().all(|v| *v == 0.0 || v.is_normal()));
        for (a, w) in g.iter().zip([-0.004_049_7, -0.158_655_25, -0.046_017_2, 0.0, 0.053_982_8, 0.345_731_2, 0.841_344_7, 1.954_499_7, 4.999_998_6, 0.0]) {
            assert!((a - w).abs() < 1e-6, "gelu : {a}, attendu {w}");
        }
        let (mut a, mut b) = (x.clone(), x.iter().map(|v| v * 4.0).collect::<Vec<_>>());
        softmax(&mut a);
        soften(&mut b, 0.25);
        assert!(a.iter().zip(&b).all(|(a, b)| (a - b).abs() < 1e-6));
        let mut l = x.clone();
        l[3] = f32::NEG_INFINITY;
        log_softmax(&mut l);
        assert!(l[3] == f32::NEG_INFINITY && l.iter().zip(&a).skip(4).all(|(l, a)| (l.exp() - a).abs() < 1e-5));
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
