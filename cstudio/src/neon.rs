//! Produits scalaires pour les puces ARM : téléphones et Mac. Mêmes dispositions que dans `quant`, même résultat.
//!
//! Chaque produit existe en deux versions : avec l'instruction SDOT, présente sur les puces depuis 2018 environ, et sans.

use crate::quant::{Ty, f16_to_f32, scales6};
use std::arch::aarch64::*;
use std::sync::OnceLock;

/// La puce a-t-elle SDOT ? Demandé une seule fois.
#[inline]
pub fn sdot() -> bool {
    static YES: OnceLock<bool> = OnceLock::new();
    *YES.get_or_init(|| std::arch::is_aarch64_feature_detected!("dotprod"))
}

/// `acc + a·b`, par groupes de quatre octets signés. |a| ≤ 128 et |b| ≤ 127.
#[inline(always)]
unsafe fn add<const SDOT: bool>(acc: int32x4_t, a: int8x16_t, b: int8x16_t) -> int32x4_t {
    unsafe {
        if SDOT {
            let mut r = acc;
            // SAFETY: SDOT vérifié par l'appelant ; calcul entre registres, sans mémoire ni drapeaux.
            std::arch::asm!(".arch_extension dotprod", "sdot {r:v}.4s, {a:v}.16b, {b:v}.16b", r = inout(vreg) r, a = in(vreg) a, b = in(vreg) b, options(pure, nomem, nostack, preserves_flags));
            r
        } else {
            let low = vmull_s8(vget_low_s8(a), vget_low_s8(b));
            // Deux produits de 128 × 127 tiennent dans 16 bits.
            vpadalq_s16(acc, vmlal_high_s8(low, a, b))
        }
    }
}

#[inline(always)]
unsafe fn load(p: *const i8) -> int8x16_t {
    unsafe { vld1q_s8(p) }
}
/// Les deux moitiés de 16 octets : valeurs basses, valeurs hautes.
#[inline(always)]
unsafe fn nibbles(p: *const u8) -> (int8x16_t, int8x16_t) {
    unsafe {
        let v = vld1q_u8(p);
        (vreinterpretq_s8_u8(vandq_u8(v, vdupq_n_u8(15))), vreinterpretq_s8_u8(vshrq_n_u8::<4>(v)))
    }
}
#[inline(always)]
unsafe fn half(p: *const u8) -> f32 {
    unsafe { f16_to_f32(p.cast::<u16>().read_unaligned()) }
}

/// Un vecteur d'entrée préparé : octets, échelle par bloc, sommes par 32 valeurs.
#[derive(Clone, Copy)]
pub struct X<'a> {
    pub q: &'a [i8],
    pub d: &'a [f32],
    pub pairs: &'a [i16],
}

/// Q4_K et Q5_K.
unsafe fn k45<const N: usize, const FIVE: bool, const S: bool>(mut w: *const u8, x: [X; N], nb: usize) -> [f32; N] {
    unsafe {
        let mut out = [0f32; N];
        for b in 0..nb {
            let (sc, mn) = scales6(&*w.add(4).cast::<[u8; 12]>());
            let (d, dm) = (half(w), half(w.add(2)));
            let q = w.add(if FIVE { 48 } else { 16 });
            let mut sum = [vdupq_n_s32(0); N];
            let bits = if FIVE { [vld1q_u8(w.add(16)), vld1q_u8(w.add(32))] } else { [vdupq_n_u8(0); 2] };
            for c in 0..4 {
                let (a0, b0) = nibbles(q.add(c * 32));
                let (a1, b1) = nibbles(q.add(c * 32 + 16));
                let mut v = [a0, a1, b0, b1];
                if FIVE {
                    for (i, v) in v.iter_mut().enumerate() {
                        let m = vtstq_u8(bits[i % 2], vdupq_n_u8(1 << (c * 2 + i / 2)));
                        *v = vorrq_s8(*v, vreinterpretq_s8_u8(vandq_u8(m, vdupq_n_u8(16))));
                    }
                }
                for k in 0..N {
                    let p = x[k].q.as_ptr().add(b * 256 + c * 64);
                    let z = vdupq_n_s32(0);
                    let lo = add::<S>(add::<S>(z, v[0], load(p)), v[1], load(p.add(16)));
                    let hi = add::<S>(add::<S>(z, v[2], load(p.add(32))), v[3], load(p.add(48)));
                    sum[k] = vmlaq_n_s32(vmlaq_n_s32(sum[k], lo, sc[c * 2] as i32), hi, sc[c * 2 + 1] as i32);
                }
            }
            let mins = vmovl_u8(vld1_u8(mn.as_ptr()));
            let mins = vreinterpretq_s16_u16(mins);
            for k in 0..N {
                let p = vld1q_s16(x[k].pairs.as_ptr().add(b * 8));
                let m = vmlal_high_s16(vmull_s16(vget_low_s16(p), vget_low_s16(mins)), p, mins);
                out[k] += x[k].d[b] * (d * vaddvq_s32(sum[k]) as f32 - dm * vaddvq_s32(m) as f32);
            }
            w = w.add(if FIVE { 176 } else { 144 });
        }
        out
    }
}

/// Q6_K.
unsafe fn k6<const N: usize, const S: bool>(mut w: *const u8, x: [X; N], nb: usize) -> [f32; N] {
    unsafe {
        let mut out = [0f32; N];
        let (three, mid) = (vdupq_n_u8(3), vdupq_n_s8(32));
        for b in 0..nb {
            let sc = w.add(192).cast::<i8>();
            let mut sum = [vdupq_n_s32(0); N];
            for i in 0..16 {
                // Seize valeurs qui se suivent : 4 bits d'un côté, 2 bits de l'autre.
                let (j, k, h) = (i / 8, i % 8 / 2, i % 2 * 16);
                let (lo, hi) = nibbles(w.add(j * 64 + k % 2 * 32 + h));
                let up = vshlq_u8(vld1q_u8(w.add(128 + j * 32 + h)), vdupq_n_s8(-2 * k as i8));
                let v = vorrq_s8(if k < 2 { lo } else { hi }, vreinterpretq_s8_u8(vshlq_n_u8::<4>(vandq_u8(up, three))));
                let v = vsubq_s8(v, mid);
                for c in 0..N {
                    let s = add::<S>(vdupq_n_s32(0), v, load(x[c].q.as_ptr().add(b * 256 + i * 16)));
                    sum[c] = vmlaq_n_s32(sum[c], s, *sc.add(i) as i32);
                }
            }
            for c in 0..N {
                out[c] += x[c].d[b] * half(w.add(208)) * vaddvq_s32(sum[c]) as f32;
            }
            w = w.add(210);
        }
        out
    }
}

/// Q8_0, Q4_0 et Q5_0 : blocs de 32 valeurs, une échelle chacun. `K` : 8, 4 ou 5.
unsafe fn k32<const N: usize, const K: u8, const S: bool>(mut w: *const u8, x: [X; N], nb: usize) -> [f32; N] {
    unsafe {
        let size = match K { 8 => 34, 5 => 22, _ => 18 };
        let mut out = [0f32; N];
        for b in 0..nb {
            let (p, r) = if K == 8 {
                (load(w.add(2).cast()), load(w.add(18).cast()))
            } else {
                let (lo, hi) = nibbles(w.add(size - 16));
                if K == 5 {
                    // Le cinquième bit vaut 16 ; sans lui, la valeur baisse de 16.
                    let one = vld1q_u8([1u8, 2, 4, 8, 16, 32, 64, 128, 1, 2, 4, 8, 16, 32, 64, 128].as_ptr());
                    let up = |v: int8x16_t, at: usize| {
                        let m = vcombine_u8(vdup_n_u8(*w.add(2 + at)), vdup_n_u8(*w.add(3 + at)));
                        let miss = vceqq_u8(vandq_u8(m, one), vdupq_n_u8(0));
                        vsubq_s8(v, vreinterpretq_s8_u8(vandq_u8(miss, vdupq_n_u8(16))))
                    };
                    (up(lo, 0), up(hi, 2))
                } else {
                    (vsubq_s8(lo, vdupq_n_s8(8)), vsubq_s8(hi, vdupq_n_s8(8)))
                }
            };
            let d = half(w);
            for c in 0..N {
                let q = x[c].q.as_ptr().add(b * 32);
                let s = add::<S>(add::<S>(vdupq_n_s32(0), p, load(q)), r, load(q.add(16)));
                out[c] += d * x[c].d[b] * vaddvq_s32(s) as f32;
            }
            w = w.add(size);
        }
        out
    }
}

/// Les formats calculés ici.
pub const fn knows(ty: Ty) -> bool {
    matches!(ty, Ty::Q4_K | Ty::Q5_K | Ty::Q6_K | Ty::Q4_0 | Ty::Q5_0 | Ty::Q8_0)
}

/// Une ligne contre plusieurs vecteurs.
/// # Safety
/// `ty` accepté par [`knows`] ; `w` contient `n` valeurs ; `x` préparés pour ce format ; `S` seulement si la puce a SDOT.
pub unsafe fn dot<const N: usize, const S: bool>(ty: Ty, w: *const u8, x: [X; N], n: usize) -> [f32; N] {
    unsafe {
        match ty {
            Ty::Q4_K => k45::<N, false, S>(w, x, n / 256),
            Ty::Q5_K => k45::<N, true, S>(w, x, n / 256),
            Ty::Q6_K => k6::<N, S>(w, x, n / 256),
            Ty::Q8_0 => k32::<N, 8, S>(w, x, n / 32),
            Ty::Q5_0 => k32::<N, 5, S>(w, x, n / 32),
            _ => k32::<N, 4, S>(w, x, n / 32),
        }
    }
}

/// Poids à trois valeurs, rangés par le moteur en `T2` : blocs de 128, une échelle entière chacun.
/// Les poids se déplient une fois pour les `N` entrées. Deux totaux par entrée : les petits cœurs attendent sinon
/// chaque addition avant de commencer la suivante, et `tern::cap` borne les échelles pour des totaux de cette taille.
/// # Safety
/// `n` blocs lisibles dans `w` et `scales` ; `x` : chaque entrée et sa somme par bloc ; `S` comme [`dot`].
pub unsafe fn ternary<const N: usize, const S: bool>(w: *const u8, scales: *const u8, x: [(&[i8], &[i16]); N], n: usize) -> [f32; N] {
    unsafe {
        let three = vdupq_n_u8(3);
        let mut sum = [[vdupq_n_s32(0); 2]; N];
        for b in 0..n {
            let (v0, v1) = (vld1q_u8(w.add(b * 32)), vld1q_u8(w.add(b * 32 + 16)));
            let k = scales.add(b * 2).cast::<i16>().read_unaligned() as i32;
            let t = [
                [vandq_u8(v0, three), vandq_u8(v1, three)],
                [vandq_u8(vshrq_n_u8::<2>(v0), three), vandq_u8(vshrq_n_u8::<2>(v1), three)],
                [vandq_u8(vshrq_n_u8::<4>(v0), three), vandq_u8(vshrq_n_u8::<4>(v1), three)],
                [vshrq_n_u8::<6>(v0), vshrq_n_u8::<6>(v1)],
            ];
            for c in 0..N {
                let p = x[c].0.as_ptr().add(b * 128);
                let mut s = [vdupq_n_s32(0); 2];
                for (r, t) in t.iter().enumerate() {
                    s[0] = add::<S>(s[0], vreinterpretq_s8_u8(t[0]), load(p.add(r * 32)));
                    s[1] = add::<S>(s[1], vreinterpretq_s8_u8(t[1]), load(p.add(r * 32 + 16)));
                }
                sum[c][0] = vmlaq_n_s32(sum[c][0], s[0], k);
                sum[c][1] = vmlaq_n_s32(sum[c][1], s[1], k);
            }
        }
        // Les valeurs sont lues comme 0, 1, 2 : on retire une fois la somme de chaque bloc.
        std::array::from_fn(|c| {
            let less: i64 = (0..n).map(|b| x[c].1[b] as i64 * scales.add(b * 2).cast::<i16>().read_unaligned() as i64).sum();
            (vaddlvq_s32(sum[c][0]) + vaddlvq_s32(sum[c][1]) - less) as f32
        })
    }
}

/// `q = x` sur 127 crans ; rend la valeur d'un cran.
pub fn quantize(x: &[f32], q: &mut [i8]) -> f32 {
    assert!(x.len() == q.len() && x.len() % 16 == 0);
    // SAFETY: seize valeurs lues et écrites par tour, longueurs vérifiées.
    unsafe {
        let mut m = vdupq_n_f32(0.0);
        for c in x.chunks_exact(4) {
            m = vmaxq_f32(m, vabsq_f32(vld1q_f32(c.as_ptr())));
        }
        let max = vmaxvq_f32(m);
        if max == 0.0 {
            q.fill(0);
            return 0.0;
        }
        let k = 127.0 / max;
        for (c, o) in x.chunks_exact(16).zip(q.chunks_exact_mut(16)) {
            let g = |i: usize| vqmovn_s32(vcvtnq_s32_f32(vmulq_n_f32(vld1q_f32(c.as_ptr().add(i)), k)));
            let (a, b) = (vcombine_s16(g(0), g(4)), vcombine_s16(g(8), g(12)));
            vst1q_s8(o.as_mut_ptr(), vcombine_s8(vqmovn_s16(a), vqmovn_s16(b)));
        }
        max / 127.0
    }
}

/// # Safety
/// `n` valeurs lisibles de chaque côté.
pub unsafe fn dot_f32(a: *const f32, b: *const f32, n: usize) -> f32 {
    unsafe {
        let mut s = [vdupq_n_f32(0.0); 4];
        let whole = n / 16 * 16;
        for i in (0..whole).step_by(16) {
            for (j, s) in s.iter_mut().enumerate() {
                *s = vfmaq_f32(*s, vld1q_f32(a.add(i + j * 4)), vld1q_f32(b.add(i + j * 4)));
            }
        }
        let mut r = vaddvq_f32(vaddq_f32(vaddq_f32(s[0], s[1]), vaddq_f32(s[2], s[3])));
        for i in whole..n {
            r += *a.add(i) * *b.add(i);
        }
        r
    }
}

/// Quatre demi-précisions dépliées. L'instruction existe sur toutes les puces 64 bits.
#[inline(always)]
unsafe fn wide(p: *const u16) -> float32x4_t {
    unsafe {
        let h = vld1_u16(p);
        let r: float32x4_t;
        // SAFETY: conversion entre registres.
        std::arch::asm!("fcvtl {r:v}.4s, {h:v}.4h", r = lateout(vreg) r, h = in(vreg) h, options(pure, nomem, nostack, preserves_flags));
        r
    }
}
#[inline(always)]
unsafe fn narrow(v: float32x4_t) -> uint16x4_t {
    unsafe {
        let r: uint16x4_t;
        // SAFETY: conversion entre registres, au plus proche pair.
        std::arch::asm!("fcvtn {r:v}.4h, {v:v}.4s", r = lateout(vreg) r, v = in(vreg) v, options(pure, nomem, nostack, preserves_flags));
        r
    }
}

/// # Safety
/// `n` valeurs lisibles de chaque côté.
pub unsafe fn dot_f16(a: *const u16, b: *const f32, n: usize) -> f32 {
    unsafe {
        let mut s = [vdupq_n_f32(0.0); 4];
        let whole = n / 16 * 16;
        for i in (0..whole).step_by(16) {
            for (j, s) in s.iter_mut().enumerate() {
                *s = vfmaq_f32(*s, wide(a.add(i + j * 4)), vld1q_f32(b.add(i + j * 4)));
            }
        }
        let mut r = vaddvq_f32(vaddq_f32(vaddq_f32(s[0], s[1]), vaddq_f32(s[2], s[3])));
        for i in whole..n {
            r += f16_to_f32(a.add(i).read_unaligned()) * *b.add(i);
        }
        r
    }
}

/// `y += k a`
/// # Safety
/// `a` contient autant de valeurs que `y`.
pub unsafe fn axpy_f16(y: &mut [f32], k: f32, a: *const u16) {
    let whole = y.len() / 4 * 4;
    unsafe {
        for i in (0..whole).step_by(4) {
            let p = y.as_mut_ptr().add(i);
            vst1q_f32(p, vfmaq_n_f32(vld1q_f32(p), wide(a.add(i)), k));
        }
        for i in whole..y.len() {
            y[i] += k * f16_to_f32(a.add(i).read_unaligned());
        }
    }
}

/// # Safety
/// `out` a la place de toutes les valeurs de `x`.
pub unsafe fn to_f16(x: &[f32], out: *mut u16) {
    let whole = x.len() / 4 * 4;
    unsafe {
        for i in (0..whole).step_by(4) {
            vst1_u16(out.add(i), narrow(vld1q_f32(x.as_ptr().add(i))));
        }
        if whole < x.len() {
            let (mut t, mut h) = ([0f32; 4], [0u16; 4]);
            t[..x.len() - whole].copy_from_slice(&x[whole..]);
            vst1_u16(h.as_mut_ptr(), narrow(vld1q_f32(t.as_ptr())));
            for (i, h) in h[..x.len() - whole].iter().enumerate() {
                out.add(whole + i).write_unaligned(*h);
            }
        }
    }
}

/// exp() sur quatre valeurs, erreur relative d'environ 2e-7 : la même réduction que `math::exp8`.
#[inline(always)]
unsafe fn exp4(x: float32x4_t) -> float32x4_t {
    unsafe {
        let x = vmaxq_f32(vminq_f32(x, vdupq_n_f32(88.0)), vdupq_n_f32(-87.0));
        let n = vrndnq_f32(vmulq_n_f32(x, std::f32::consts::LOG2_E));
        let r = vfmsq_n_f32(x, n, 0.693_145_75);
        let r = vfmsq_n_f32(r, n, 1.428_606_8e-6);
        let mut p = vdupq_n_f32(1.0 / 720.0);
        for c in [1.0 / 120.0, 1.0 / 24.0, 1.0 / 6.0, 0.5, 1.0, 1.0] {
            p = vfmaq_f32(vdupq_n_f32(c), p, r);
        }
        let e = vshlq_n_s32::<23>(vaddq_s32(vcvtq_s32_f32(n), vdupq_n_s32(127)));
        vmulq_f32(p, vreinterpretq_f32_s32(e))
    }
}

/// `x = exp(x - max)`
pub fn exp_shifted(x: &mut [f32], max: f32) {
    let mut it = x.chunks_exact_mut(4);
    for c in &mut it {
        // SAFETY: quatre valeurs lues et écrites.
        unsafe { vst1q_f32(c.as_mut_ptr(), exp4(vsubq_f32(vld1q_f32(c.as_ptr()), vdupq_n_f32(max)))) };
    }
    it.into_remainder().iter_mut().for_each(|v| *v = (*v - max).exp());
}

/// `a = silu(a) * b`
pub fn silu_mul(a: &mut [f32], b: &[f32]) {
    assert_eq!(a.len(), b.len());
    let whole = a.len() / 4 * 4;
    for i in (0..whole).step_by(4) {
        // SAFETY: quatre valeurs lues et écrites, longueurs égales.
        unsafe {
            let x = vld1q_f32(a.as_ptr().add(i));
            let s = vdivq_f32(x, vaddq_f32(vdupq_n_f32(1.0), exp4(vnegq_f32(x))));
            vst1q_f32(a.as_mut_ptr().add(i), vmulq_f32(s, vld1q_f32(b.as_ptr().add(i))));
        }
    }
    for i in whole..a.len() {
        a[i] = a[i] / (1.0 + (-a[i]).exp()) * b[i];
    }
}

/// `f` sur quatre valeurs à la fois ; la fin de `x` passe par un tampon.
#[inline(always)]
fn each4(x: &mut [f32], f: impl Fn(float32x4_t) -> float32x4_t) {
    let mut it = x.chunks_exact_mut(4);
    for c in &mut it {
        // SAFETY: quatre valeurs lues et écrites.
        unsafe { vst1q_f32(c.as_mut_ptr(), f(vld1q_f32(c.as_ptr()))) };
    }
    let r = it.into_remainder();
    let mut t = [0f32; 4];
    t[..r.len()].copy_from_slice(r);
    // SAFETY: tampon de quatre valeurs.
    unsafe { vst1q_f32(t.as_mut_ptr(), f(vld1q_f32(t.as_ptr()))) };
    r.copy_from_slice(&t[..r.len()]);
}

/// Le maximum de `k x`, et la somme de `exp(k x - max)`, écrite dans `x` si `KEEP`.
pub fn exp_sum<const KEEP: bool>(x: &mut [f32], k: f32) -> (f32, f32) {
    let top = x.iter().fold(f32::NEG_INFINITY, |a, v| a.max(k * *v));
    let mut it = x.chunks_exact_mut(4);
    // SAFETY: quatre valeurs lues et écrites par tour.
    let mut sum = unsafe {
        let mut s = vdupq_n_f32(0.0);
        for c in &mut it {
            let v = vsubq_f32(vmulq_n_f32(vld1q_f32(c.as_ptr()), k), vdupq_n_f32(top));
            // `exp4` borne son entrée : une valeur interdite doit rester nulle.
            let e = vreinterpretq_f32_u32(vandq_u32(vreinterpretq_u32_f32(exp4(v)), vcgeq_f32(v, vdupq_n_f32(-87.0))));
            s = vaddq_f32(s, e);
            if KEEP {
                vst1q_f32(c.as_mut_ptr(), e);
            }
        }
        vaddvq_f32(s)
    };
    for v in it.into_remainder() {
        let e = (k * *v - top).exp();
        sum += e;
        if KEEP {
            *v = e;
        }
    }
    (top, sum)
}

#[inline(always)]
unsafe fn tanh4(x: float32x4_t) -> float32x4_t {
    unsafe {
        let (one, e) = (vdupq_n_f32(1.0), exp4(vminq_f32(vaddq_f32(x, x), vdupq_n_f32(40.0))));
        vdivq_f32(vsubq_f32(e, one), vaddq_f32(e, one))
    }
}

/// `x = tanh(k x)`
pub fn tanh(x: &mut [f32], k: f32) {
    // SAFETY: calcul entre registres.
    each4(x, |v| unsafe { tanh4(vmulq_n_f32(v, k)) });
}

/// Voir `math::gelu`.
pub fn gelu(x: &mut [f32]) {
    // SAFETY: calcul entre registres.
    each4(x, |x| unsafe {
        let one = vdupq_n_f32(1.0);
        let z = vmulq_n_f32(vabsq_f32(x), std::f32::consts::FRAC_1_SQRT_2);
        let t = vdivq_f32(one, vfmaq_n_f32(one, z, 0.327_591_1));
        let mut s = vdupq_n_f32(1.061_405_4);
        for c in [-1.453_152, 1.421_413_7, -0.284_496_74, 0.254_829_6] {
            s = vfmaq_f32(vdupq_n_f32(c), s, t);
        }
        let tail = vmulq_f32(vmulq_n_f32(vmulq_f32(s, t), 0.5), exp4(vnegq_f32(vmulq_f32(z, z))));
        let tail = vreinterpretq_f32_u32(vandq_u32(vreinterpretq_u32_f32(tail), vcltq_f32(z, vdupq_n_f32(6.0))));
        vmulq_f32(x, vbslq_f32(vcltzq_f32(x), tail, vsubq_f32(one, tail)))
    });
}

/// Voir `math::gelu_tanh`.
pub fn gelu_tanh(x: &mut [f32]) {
    // SAFETY: calcul entre registres.
    each4(x, |v| unsafe {
        let one = vdupq_n_f32(1.0);
        let y = vmulq_f32(vmulq_n_f32(v, 0.797_884_6), vfmaq_n_f32(one, vmulq_f32(v, v), 0.044_715));
        vmulq_f32(vmulq_n_f32(v, 0.5), vaddq_f32(one, tanh4(y)))
    });
}

pub fn widen(x: &[u16; 8]) -> [f32; 8] {
    let mut o = [0f32; 8];
    // SAFETY: huit valeurs de chaque côté.
    unsafe {
        vst1q_f32(o.as_mut_ptr(), wide(x.as_ptr()));
        vst1q_f32(o.as_mut_ptr().add(4), wide(x.as_ptr().add(4)));
    }
    o
}

/// Déplie des poids d'image ou de son. Rend `false` pour les formats que cette version ne connaît pas.
pub fn unpack(ty: Ty, w: &[u8], out: &mut [f32]) -> bool {
    match ty {
        Ty::Q8_0 => {
            for (b, o) in w.chunks_exact(34).zip(out.chunks_exact_mut(32)) {
                // SAFETY: un bloc entier de part et d'autre.
                unsafe {
                    let d = half(b.as_ptr());
                    for i in 0..4 {
                        let q = vmovl_s8(vld1_s8(b.as_ptr().add(2 + i * 8).cast()));
                        let f = |q| vmulq_n_f32(vcvtq_f32_s32(vmovl_s16(q)), d);
                        vst1q_f32(o.as_mut_ptr().add(i * 8), f(vget_low_s16(q)));
                        vst1q_f32(o.as_mut_ptr().add(i * 8 + 4), f(vget_high_s16(q)));
                    }
                }
            }
        }
        Ty::F16 => {
            let whole = out.len() / 4 * 4;
            assert!(w.len() >= out.len() * 2);
            for (i, o) in out.iter_mut().enumerate().skip(whole) {
                *o = f16_to_f32(u16::from_le_bytes([w[i * 2], w[i * 2 + 1]]));
            }
            for i in (0..whole).step_by(4) {
                // SAFETY: quatre valeurs, longueurs vérifiées ; la lecture accepte toute adresse.
                unsafe { vst1q_f32(out.as_mut_ptr().add(i), wide(w.as_ptr().add(i * 2).cast())) };
            }
        }
        _ => return false,
    }
    true
}

/// Range seize lignes de `kc` valeurs en un panneau, par carrés de 4 × 4. Voir `gemm`.
/// # Safety
/// Seize lignes de `kc` valeurs tous les `row` dans `src`, `16 * kc` cases dans `panel`.
pub(crate) unsafe fn turn(src: &[f32], row: usize, kc: usize, panel: &mut [f32]) {
    assert!(15 * row + kc <= src.len() && 16 * kc <= panel.len());
    let whole = kc / 4 * 4;
    for part in 0..4 {
        for k in (0..whole).step_by(4) {
            // SAFETY: bornes vérifiées ci-dessus.
            unsafe {
                let r: [float32x4_t; 4] = std::array::from_fn(|i| vld1q_f32(src.as_ptr().add((part * 4 + i) * row + k)));
                let (a, b) = (vtrnq_f32(r[0], r[1]), vtrnq_f32(r[2], r[3]));
                let o = panel.as_mut_ptr().add(k * 16 + part * 4);
                vst1q_f32(o, vcombine_f32(vget_low_f32(a.0), vget_low_f32(b.0)));
                vst1q_f32(o.add(16), vcombine_f32(vget_low_f32(a.1), vget_low_f32(b.1)));
                vst1q_f32(o.add(32), vcombine_f32(vget_high_f32(a.0), vget_high_f32(b.0)));
                vst1q_f32(o.add(48), vcombine_f32(vget_high_f32(a.1), vget_high_f32(b.1)));
            }
        }
    }
    for k in whole..kc {
        (0..16).for_each(|j| panel[k * 16 + j] = src[j * row + k]);
    }
}

/// Le cœur du produit de matrices : `m` lignes, seize colonnes. Voir `gemm`.
/// # Safety
/// `m` ≤ 6 lignes de `kc` valeurs dans `x`, un panneau de `16 * kc` dans `w`, `m` lignes de seize cases dans `o`.
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn kernel(m: usize, kc: usize, x: *const f32, ldx: usize, w: *const f32, o: *mut f32, ldo: usize, add: bool) {
    unsafe {
        match m {
            6 => tile::<6>(kc, x, ldx, w, o, ldo, add),
            5 => tile::<5>(kc, x, ldx, w, o, ldo, add),
            4 => tile::<4>(kc, x, ldx, w, o, ldo, add),
            3 => tile::<3>(kc, x, ldx, w, o, ldo, add),
            2 => tile::<2>(kc, x, ldx, w, o, ldo, add),
            _ => tile::<1>(kc, x, ldx, w, o, ldo, add),
        }
    }
}

/// Six lignes de quatre registres, quatre pour les poids : vingt-huit sur trente-deux.
#[inline]
unsafe fn tile<const M: usize>(kc: usize, x: *const f32, ldx: usize, w: *const f32, o: *mut f32, ldo: usize, add: bool) {
    unsafe {
        let mut s = [[vdupq_n_f32(0.0); 4]; M];
        if add {
            for (l, s) in s.iter_mut().enumerate() {
                *s = std::array::from_fn(|j| vld1q_f32(o.add(l * ldo + j * 4)));
            }
        }
        for k in 0..kc {
            let p = w.add(k * 16);
            let b = [vld1q_f32(p), vld1q_f32(p.add(4)), vld1q_f32(p.add(8)), vld1q_f32(p.add(12))];
            for (l, s) in s.iter_mut().enumerate() {
                let v = *x.add(l * ldx + k);
                s[0] = vfmaq_n_f32(s[0], b[0], v);
                s[1] = vfmaq_n_f32(s[1], b[1], v);
                s[2] = vfmaq_n_f32(s[2], b[2], v);
                s[3] = vfmaq_n_f32(s[3], b[3], v);
            }
        }
        for (l, s) in s.iter().enumerate() {
            for (j, s) in s.iter().enumerate() {
                vst1q_f32(o.add(l * ldo + j * 4), *s);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quant::{Input, decode, encode_q8};

    fn dice(mut s: u64) -> impl FnMut() -> u64 {
        move || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s
        }
    }

    /// Avec et sans SDOT, pour un et quatre vecteurs : le même résultat que le décodage exact.
    #[test]
    fn both_versions_match_the_reference() {
        let mut rnd = dice(0x1234_5678_9abc_def1);
        eprintln!("SDOT : {}", sdot());
        for ty in [Ty::Q4_K, Ty::Q5_K, Ty::Q6_K, Ty::Q8_0, Ty::Q4_0, Ty::Q5_0] {
            let n = 1024;
            let (_, size) = ty.block();
            let mut w: Vec<u8> = (0..ty.row_bytes(n)).map(|_| rnd() as u8).collect();
            for b in w.chunks_exact_mut(size) {
                let at: &[usize] = match ty { Ty::Q4_K | Ty::Q5_K => &[0, 2], Ty::Q6_K => &[208], _ => &[0] };
                at.iter().for_each(|i| b[*i..i + 2].copy_from_slice(&0x211Eu16.to_le_bytes()));
            }
            let mut f = vec![0f32; n];
            decode(ty, &w, &mut f);
            let x: Vec<Vec<f32>> = (0..4).map(|_| (0..n).map(|i| if i % 32 == 0 { -127.0 } else { (rnd() % 255) as f32 - 127.0 }).collect()).collect();
            let inputs: Vec<Input> = x.iter().map(|x| { let mut q = Input::default(); q.set(ty, x); q }).collect();
            let v: [X; 4] = std::array::from_fn(|i| inputs[i].bytes());
            for fast in [false, true] {
                if fast && !sdot() {
                    continue;
                }
                // SAFETY: tailles ci-dessus, SDOT vérifié.
                let (four, one) = unsafe { if fast { (dot::<4, true>(ty, w.as_ptr(), v, n), dot::<1, true>(ty, w.as_ptr(), [v[2]], n)) } else { (dot::<4, false>(ty, w.as_ptr(), v, n), dot::<1, false>(ty, w.as_ptr(), [v[2]], n)) } };
                assert_eq!(one[0], four[2]);
                for (got, x) in four.iter().zip(&x) {
                    let want: f64 = f.iter().zip(x).map(|(a, b)| *a as f64 * *b as f64).sum();
                    assert!((*got as f64 - want).abs() <= 1e-3 * want.abs().max(100.0), "{ty:?} sdot {fast} : {got} au lieu de {want}");
                }
            }
        }
    }

    #[test]
    fn both_ternary_versions_match_plain_integers() {
        let mut rnd = dice(7);
        let n = 5;
        // Quatre fois deux bits par octet ; 3 n'existe pas dans ce format.
        let w: Vec<u8> = (0..n * 32).map(|_| (0..4).fold(0, |a, i| a | ((rnd() % 3) as u8) << (i * 2))).collect();
        let scales: Vec<i16> = (0..n).map(|_| (rnd() % 400) as i16 - 200).collect();
        let x: Vec<Vec<i8>> = (0..4).map(|_| (0..n * 128).map(|_| (rnd() % 255) as i8).map(|v| v.max(-127)).collect()).collect();
        let sums: Vec<Vec<i16>> = x.iter().map(|x| x.chunks(128).map(|c| c.iter().map(|v| *v as i16).sum()).collect()).collect();
        let v: [(&[i8], &[i16]); 4] = std::array::from_fn(|i| (&x[i][..], &sums[i][..]));
        let want: Vec<f32> = x.iter().map(|x| (0..n * 128).map(|i| ((w[i / 128 * 32 + i % 32] >> (i % 128 / 32 * 2) & 3) as i64 - 1) * x[i] as i64 * scales[i / 128] as i64).sum::<i64>() as f32).collect();
        // SAFETY: tailles ci-dessus, SDOT vérifié.
        unsafe {
            let s = scales.as_ptr().cast();
            assert_eq!(ternary::<4, false>(w.as_ptr(), s, v, n)[..], want[..]);
            assert_eq!(ternary::<1, false>(w.as_ptr(), s, [v[1]], n), [want[1]]);
            if sdot() {
                assert_eq!(ternary::<4, true>(w.as_ptr(), s, v, n)[..], want[..]);
                assert_eq!(ternary::<1, true>(w.as_ptr(), s, [v[1]], n), [want[1]]);
            }
        }
    }

    #[test]
    fn sound_and_picture_helpers_match_plain_arithmetic() {
        let mut rnd = dice(3);
        let x: Vec<f32> = (0..203).map(|_| rnd() as u32 as f32 / 3e8 - 7.0).collect();
        let near = |got: &[f32], want: &dyn Fn(f32) -> f32| got.iter().zip(&x).for_each(|(g, x)| assert!((g - want(*x)).abs() < 2e-5 * want(*x).abs().max(1.0), "{x} : {g} au lieu de {}", want(*x)));
        let run = |f: &dyn Fn(&mut [f32])| {
            let mut y = x.clone();
            f(&mut y);
            y
        };
        near(&run(&|y| tanh(y, 0.7)), &|x| (0.7 * x).tanh());
        near(&run(&gelu_tanh), &|x| 0.5 * x * (1.0 + (0.797_884_6 * x * (1.0 + 0.044_715 * x * x)).tanh()));
        let y = run(&gelu);
        assert!((y[0] - x[0]).abs() < 1e-4 || x[0] < 4.0);
        let mut few = [-1.0, 0.0, 1.0, 3.0, -9.0];
        gelu(&mut few);
        for (g, w) in few.iter().zip([-0.158_655_25, 0.0, 0.841_344_7, 2.995_950_3, 0.0]) {
            assert!((g - w).abs() < 1e-6, "{g} au lieu de {w}");
        }
        let mut y = x.clone();
        y[5] = f32::NEG_INFINITY;
        let top = y.iter().fold(f32::NEG_INFINITY, |a, v| a.max(0.5 * v));
        let want: f32 = y.iter().map(|v| (0.5 * v - top).exp()).sum();
        let (t, s) = exp_sum::<true>(&mut y, 0.5);
        assert!(t == top && (s - want).abs() < 1e-3 && y[5] == 0.0);
        for ty in [Ty::F16, Ty::Q8_0] {
            let w: Vec<u8> = (0..ty.row_bytes(96)).map(|i| if ty == Ty::F16 && i % 2 == 1 || ty == Ty::Q8_0 && i % 34 == 1 { 0x2e } else { rnd() as u8 }).collect();
            let (mut a, mut b) = (vec![0f32; 96], vec![0f32; 96]);
            decode(ty, &w, &mut a);
            assert!(unpack(ty, &w, &mut b) && a == b, "{ty:?}");
        }
    }

    #[test]
    fn float_helpers_match_plain_arithmetic() {
        let mut rnd = dice(99);
        for n in [0, 1, 7, 16, 33, 67] {
            let mut v = || (0..n).map(|_| rnd() as u32 as f32 / 4e8 - 5.0).collect::<Vec<f32>>();
            let (a, b, mut y) = (v(), v(), v());
            let want: f32 = a.iter().zip(&b).map(|(a, b)| a * b).sum();
            let mut h = vec![0u16; n];
            // SAFETY: longueurs égales.
            unsafe {
                assert!((dot_f32(a.as_ptr(), b.as_ptr(), n) - want).abs() < 1e-3);
                to_f16(&a, h.as_mut_ptr());
                assert!(h.iter().zip(&a).all(|(h, a)| (f16_to_f32(*h) - a).abs() <= a.abs() / 2000.0 + 1e-6));
                assert!((dot_f16(h.as_ptr(), b.as_ptr(), n) - want).abs() < 0.05);
                let z = y.clone();
                axpy_f16(&mut y, 0.5, h.as_ptr());
                assert!(y.iter().zip(&z).zip(&a).all(|((y, z), a)| (y - z - 0.5 * a).abs() < 3e-3));
            }
            let mut s = a.clone();
            silu_mul(&mut s, &b);
            assert!(s.iter().zip(&a).zip(&b).all(|((s, a), b)| (s - a / (1.0 + (-a).exp()) * b).abs() < 1e-4));
            let mut e = a.clone();
            exp_shifted(&mut e, 5.0);
            assert!(e.iter().zip(&a).all(|(e, a)| (e / (a - 5.0).exp() - 1.0).abs() < 1e-5));
        }
        let x: Vec<f32> = (0..64).map(|i| i as f32 * 0.37 - 11.0).collect();
        let mut q = vec![0u8; 68];
        encode_q8(&x, &mut q);
        let mut back = vec![0f32; 64];
        decode(Ty::Q8_0, &q, &mut back);
        assert!(x.iter().zip(&back).all(|(a, b)| (a - b).abs() < 0.06));
    }
}
