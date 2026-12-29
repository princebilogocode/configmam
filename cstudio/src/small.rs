//! Produit de deux grandes matrices quand les poids tiennent sur 4, 5 ou 6 bits : tout se calcule en entiers.
//!
//! Les poids restent tels qu'ils sont dans le fichier. Huit lignes de 256 poids sont dépliées dans le cache, rangées
//! par groupes de quatre, puis servent à toutes les lignes d'entrée. Celles-ci sont ramenées à huit bits par paquets
//! de 256 valeurs, avec leur propre échelle : la précision de llama.cpp pour ces mêmes formats.

#[cfg(target_arch = "x86_64")]
use crate::pool::Out;
use crate::pool::Pool;
use crate::quant::Ty;
#[cfg(target_arch = "x86_64")]
use crate::quant::{f16_to_f32, scales6};
#[cfg(target_arch = "x86_64")]
use std::arch::x86_64::*;

/// Ce format et cette largeur passent-ils par ici ?
pub fn fits(ty: Ty, ins: usize) -> bool {
    cfg!(target_arch = "x86_64") && matches!(ty, Ty::Q4_K | Ty::Q5_K | Ty::Q6_K) && ins.is_multiple_of(256) && ins > 0
}

#[cfg(not(target_arch = "x86_64"))]
pub fn mul(_: &Pool, _: &[f32], _: Ty, _: &[u8], _: usize, _: usize, _: &mut [f32]) {
    unreachable!("ces formats passent par le produit ordinaire");
}

/// Lignes de poids dépliées ensemble, et valeurs par paquet.
#[cfg(target_arch = "x86_64")]
const NR: usize = 8;
#[cfg(target_arch = "x86_64")]
const B: usize = 256;

/// Huit lignes de poids, 256 de chaque, prêtes à servir.
#[cfg(target_arch = "x86_64")]
#[repr(align(32))]
struct Panel {
    /// Groupe de quatre valeurs, ligne, valeur. Sans signe.
    w: [u8; B * NR],
    /// Échelle de chaque groupe de huit, doublée pour le produit par paires.
    scale: [[i16; 16]; 32],
    /// Ce qu'il faut retirer à cause du décalage, à multiplier par les sommes de l'entrée.
    low: [[i16; 16]; 8],
    d: [f32; NR],
    dm: [f32; NR],
}

/// `out = x · wᵀ`, réparti sur les fils : `x` a des lignes de `ins` valeurs, `out` des lignes de `outs`.
#[cfg(target_arch = "x86_64")]
pub fn mul(pool: &Pool, x: &[f32], ty: Ty, data: &[u8], ins: usize, outs: usize, out: &mut [f32]) {
    let (t, blocks, rb) = (x.len() / ins, ins / B, ty.row_bytes(ins));
    assert!(fits(ty, ins) && x.len() == t * ins && out.len() == t * outs && data.len() >= rb * outs, "dimensions incohérentes");
    let (mut q, mut sums, mut unit) = (vec![0i8; x.len()], vec![0i16; t * blocks * 16], vec![0f32; t * blocks]);
    let (qp, sp, up) = (Out(q.as_mut_ptr()), Out(sums.as_mut_ptr()), Out(unit.as_mut_ptr()));
    let each = (1usize << 15).div_ceil(ins);
    pool.run(t.div_ceil(each), |i| {
        for b in i * each * blocks..((i + 1) * each).min(t) * blocks {
            // SAFETY: un paquet par passage ; AVX2 vérifié au chargement.
            unsafe { *up.at(b) = shrink(&x[b * B..][..B], qp.slice(b * B, B), sp.slice(b * 16, 16)) };
        }
    });
    const GROUP: usize = 32;
    let high = t.div_ceil(t.div_ceil(240).max(1)).next_multiple_of(ROWS).max(ROWS);
    let (a, g) = (t.div_ceil(high), outs.div_ceil(GROUP));
    let o = Out(out.as_mut_ptr());
    pool.run(a * g, |i| {
        let (t0, r0) = (i / g * high, i % g * GROUP);
        let many = high.min(t - t0);
        let mut panel = Panel { w: [0; B * NR], scale: [[0; 16]; 32], low: [[0; 16]; 8], d: [0.0; NR], dm: [0.0; NR] };
        let mut acc = vec![0f32; many * NR];
        for r in (r0..(r0 + GROUP).min(outs)).step_by(NR) {
            acc.fill(0.0);
            let wide = NR.min(outs - r);
            for b in 0..blocks {
                // SAFETY: AVX2 vérifié au chargement ; les zones lues ont été écrites plus haut, `acc` est à ce fil.
                unsafe {
                    panel.fill(ty, data, rb, r..r + wide, b);
                    for k in (0..many).step_by(ROWS) {
                        let at = ((t0 + k) * blocks + b, blocks);
                        panel.serve(ty, (many - k).min(ROWS), &q, &sums, &unit, at, acc.as_mut_ptr().add(k * NR));
                    }
                }
            }
            for (k, v) in acc.chunks_exact(NR).enumerate() {
                // SAFETY: les lignes et les colonnes de cette tâche.
                unsafe { o.slice((t0 + k) * outs + r, wide) }.copy_from_slice(&v[..wide]);
            }
        }
    });
}

/// Lignes d'entrée servies ensemble.
#[cfg(target_arch = "x86_64")]
const ROWS: usize = 6;

/// 256 valeurs sur huit bits : rend l'échelle, et remplit les sommes par seize.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn shrink(x: &[f32], q: &mut [i8], sums: &mut [i16]) -> f32 {
    unsafe {
        let mask = _mm256_castsi256_ps(_mm256_set1_epi32(0x7FFF_FFFF));
        let mut m = _mm256_setzero_ps();
        for i in (0..B).step_by(8) {
            m = _mm256_max_ps(m, _mm256_and_ps(mask, _mm256_loadu_ps(x.as_ptr().add(i))));
        }
        let top = std::mem::transmute::<__m256, [f32; 8]>(m).into_iter().fold(0.0, f32::max);
        if !(top > 0.0 && top.is_finite()) {
            q.fill(0);
            sums.fill(0);
            return 0.0;
        }
        let k = _mm256_set1_ps(127.0 / top);
        let order = _mm256_setr_epi32(0, 4, 1, 5, 2, 6, 3, 7);
        let ones = _mm256_set1_epi16(1);
        for i in (0..B).step_by(32) {
            let v: [__m256i; 4] = std::array::from_fn(|j| _mm256_cvtps_epi32(_mm256_mul_ps(k, _mm256_loadu_ps(x.as_ptr().add(i + j * 8)))));
            let v = _mm256_permutevar8x32_epi32(_mm256_packs_epi16(_mm256_packs_epi32(v[0], v[1]), _mm256_packs_epi32(v[2], v[3])), order);
            _mm256_storeu_si256(q.as_mut_ptr().add(i).cast(), v);
            for (j, h) in [_mm256_castsi256_si128(v), _mm256_extracti128_si256(v, 1)].into_iter().enumerate() {
                let s = _mm256_madd_epi16(_mm256_cvtepi8_epi16(h), ones);
                sums[i / 16 + j] = std::mem::transmute::<__m256i, [i32; 8]>(s).into_iter().sum::<i32>() as i16;
            }
        }
        top / 127.0
    }
}

#[cfg(target_arch = "x86_64")]
impl Panel {
    /// Déplie le paquet `b` des lignes `rows` ; les lignes absentes valent zéro.
    #[target_feature(enable = "avx2")]
    unsafe fn fill(&mut self, ty: Ty, data: &[u8], rb: usize, rows: std::ops::Range<usize>, b: usize) {
        let size = ty.block().1;
        let mut flat = [0u8; B * NR];
        (self.d, self.dm) = ([0.0; NR], [0.0; NR]);
        for (l, r) in rows.enumerate() {
            let s = &data[r * rb + b * size..][..size];
            let o = &mut flat[l * B..][..B];
            let half = |i: usize| f16_to_f32(u16::from_le_bytes([s[i], s[i + 1]]));
            // SAFETY: `s` est un bloc entier et `o` a 256 places.
            unsafe {
                let nib = _mm256_set1_epi8(15);
                let load = |i: usize| _mm256_loadu_si256(s.as_ptr().add(i).cast());
                let mut put = |i: usize, v| _mm256_storeu_si256(o.as_mut_ptr().add(i).cast(), v);
                if ty == Ty::Q6_K {
                    for j in 0..2 {
                        let (a, c, h) = (load(j * 64), load(j * 64 + 32), load(128 + j * 32));
                        let two = _mm256_set1_epi8(0x30);
                        put(j * 128, _mm256_or_si256(_mm256_and_si256(a, nib), _mm256_and_si256(_mm256_slli_epi16(h, 4), two)));
                        put(j * 128 + 32, _mm256_or_si256(_mm256_and_si256(c, nib), _mm256_and_si256(_mm256_slli_epi16(h, 2), two)));
                        put(j * 128 + 64, _mm256_or_si256(_mm256_and_si256(_mm256_srli_epi16(a, 4), nib), _mm256_and_si256(h, two)));
                        put(j * 128 + 96, _mm256_or_si256(_mm256_and_si256(_mm256_srli_epi16(c, 4), nib), _mm256_and_si256(_mm256_srli_epi16(h, 2), two)));
                    }
                    (self.d[l], self.dm[l]) = (half(208), half(208));
                    for i in 0..16 {
                        let k = s[192 + i] as i8 as i16;
                        for q in [i * 2, i * 2 + 1] {
                            self.scale[q][l * 2..l * 2 + 2].fill(k);
                        }
                        self.low[i / 2][l * 2 + i % 2] = k * 32;
                    }
                } else {
                    let five = ty == Ty::Q5_K;
                    let from = if five { 48 } else { 16 };
                    for j in 0..4 {
                        let v = load(from + j * 32);
                        let (mut a, mut c) = (_mm256_and_si256(v, nib), _mm256_and_si256(_mm256_srli_epi16(v, 4), nib));
                        if five {
                            let (h, one) = (_mm256_srl_epi16(load(16), _mm_cvtsi32_si128(j as i32 * 2)), _mm256_set1_epi8(1));
                            a = _mm256_or_si256(a, _mm256_slli_epi16(_mm256_and_si256(h, one), 4));
                            c = _mm256_or_si256(c, _mm256_slli_epi16(_mm256_and_si256(_mm256_srli_epi16(h, 1), one), 4));
                        }
                        put(j * 64, a);
                        put(j * 64 + 32, c);
                    }
                    (self.d[l], self.dm[l]) = (half(0), half(2));
                    let (sc, mn) = scales6(&s[4..16]);
                    for j in 0..8 {
                        for q in j * 4..j * 4 + 4 {
                            self.scale[q][l * 2..l * 2 + 2].fill(sc[j] as i16);
                        }
                        self.low[j][l * 2..l * 2 + 2].fill(mn[j] as i16);
                    }
                }
            }
        }
        // Huit lignes de 32 valeurs deviennent huit groupes de quatre valeurs par ligne.
        for i in 0..8 {
            // SAFETY: 32 octets par ligne, dans les deux tableaux.
            unsafe {
                let r: [__m256i; 8] = std::array::from_fn(|l| _mm256_loadu_si256(flat.as_ptr().add(l * B + i * 32).cast()));
                let t: [__m256i; 8] = std::array::from_fn(|k| if k % 2 == 0 { _mm256_unpacklo_epi32(r[k / 2 * 2], r[k / 2 * 2 + 1]) } else { _mm256_unpackhi_epi32(r[k / 2 * 2], r[k / 2 * 2 + 1]) });
                let u: [__m256i; 8] = std::array::from_fn(|k| {
                    let (a, b) = (t[k / 4 * 4 + k % 4 / 2], t[k / 4 * 4 + k % 4 / 2 + 2]);
                    if k % 2 == 0 { _mm256_unpacklo_epi64(a, b) } else { _mm256_unpackhi_epi64(a, b) }
                });
                for k in 0..4 {
                    _mm256_store_si256(self.w.as_mut_ptr().add((i * 8 + k) * 32).cast(), _mm256_permute2x128_si256(u[k], u[k + 4], 0x20));
                    _mm256_store_si256(self.w.as_mut_ptr().add((i * 8 + k + 4) * 32).cast(), _mm256_permute2x128_si256(u[k], u[k + 4], 0x31));
                }
            }
        }
    }

    /// Sert `m` lignes d'entrée. `at` : le premier paquet, et l'écart d'une ligne à l'autre.
    #[target_feature(enable = "avx2,fma")]
    #[allow(clippy::too_many_arguments)]
    unsafe fn serve(&self, ty: Ty, m: usize, q: &[i8], sums: &[i16], unit: &[f32], at: (usize, usize), out: *mut f32) {
        // SAFETY: mêmes conditions que `tile`.
        unsafe {
            macro_rules! go { ($($m:literal)*) => { match (m, ty) { $(
                ($m, Ty::Q4_K) => self.tile::<$m, 8>(q, sums, unit, at, out),
                ($m, Ty::Q5_K) => self.tile::<$m, 4>(q, sums, unit, at, out),
                ($m, _) => self.tile::<$m, 2>(q, sums, unit, at, out),
            )* _ => {} } } }
            go!(1 2 3 4 5 6)
        }
    }

    /// `HOLD` : groupes de quatre additionnés sur seize bits avant d'appliquer l'échelle, sans jamais déborder.
    #[inline]
    #[target_feature(enable = "avx2,fma")]
    unsafe fn tile<const M: usize, const HOLD: usize>(&self, q: &[i8], sums: &[i16], unit: &[f32], (from, step): (usize, usize), out: *mut f32) {
        assert!((from + (M - 1) * step + 1) * B <= q.len());
        // SAFETY: bornes vérifiées ci-dessus ; `out` a M lignes de huit places.
        unsafe {
            let x: [*const i8; M] = std::array::from_fn(|i| q.as_ptr().add((from + i * step) * B));
            let s: [*const i16; M] = std::array::from_fn(|i| sums.as_ptr().add((from + i * step) * 16));
            let mut acc = [_mm256_setzero_si256(); M];
            for f in 0..64 / HOLD {
                let mut part = [_mm256_setzero_si256(); M];
                for g in f * HOLD..(f + 1) * HOLD {
                    let w = _mm256_load_si256(self.w.as_ptr().add(g * 32).cast());
                    for i in 0..M {
                        let v = _mm256_set1_epi32(x[i].add(g * 4).cast::<i32>().read_unaligned());
                        part[i] = _mm256_add_epi16(part[i], _mm256_maddubs_epi16(w, v));
                    }
                }
                let k = _mm256_loadu_si256(self.scale[f * HOLD / 2].as_ptr().cast());
                for i in 0..M {
                    acc[i] = _mm256_add_epi32(acc[i], _mm256_madd_epi16(part[i], k));
                }
            }
            let (d, dm) = (_mm256_loadu_ps(self.d.as_ptr()), _mm256_loadu_ps(self.dm.as_ptr()));
            for i in 0..M {
                let mut low = _mm256_setzero_si256();
                for (p, l) in self.low.iter().enumerate() {
                    let v = _mm256_set1_epi32(s[i].add(p * 2).cast::<i32>().read_unaligned());
                    low = _mm256_add_epi32(low, _mm256_madd_epi16(v, _mm256_loadu_si256(l.as_ptr().cast())));
                }
                let v = _mm256_fnmadd_ps(dm, _mm256_cvtepi32_ps(low), _mm256_mul_ps(d, _mm256_cvtepi32_ps(acc[i])));
                let o = out.add(i * NR);
                _mm256_storeu_ps(o, _mm256_fmadd_ps(v, _mm256_set1_ps(unit[from + i * step]), _mm256_loadu_ps(o)));
            }
        }
    }
}

#[cfg(all(test, target_arch = "x86_64"))]
mod tests {
    use super::*;
    use crate::quant::decode;

    #[test]
    fn integers_match_the_plain_product() {
        let mut s = 9u32;
        let mut rnd = || {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (s >> 16) as u8
        };
        let pool = Pool::new(3);
        for ty in [Ty::Q4_K, Ty::Q5_K, Ty::Q6_K] {
            for (t, ins, outs) in [(1, 256, 3), (13, 512, 41), (250, 768, 8)] {
                let (size, rb) = (ty.block().1, ty.row_bytes(ins));
                let mut data: Vec<u8> = (0..rb * outs).map(|_| rnd()).collect();
                for b in data.chunks_exact_mut(size) {
                    // Des échelles plausibles : 0,01 et 0,02 en demi-précision.
                    let at = if ty == Ty::Q6_K { size - 2 } else { 0 };
                    b[at..at + 2].copy_from_slice(&0x211fu16.to_le_bytes());
                    if ty != Ty::Q6_K {
                        b[2..4].copy_from_slice(&0x251fu16.to_le_bytes());
                    }
                }
                let x: Vec<f32> = (0..t * ins).map(|_| rnd() as f32 / 127.5 - 1.0).collect();
                let mut plain = vec![0.0; ins * outs];
                data.chunks_exact(rb).zip(plain.chunks_exact_mut(ins)).for_each(|(d, o)| decode(ty, d, o));
                let mut out = vec![0.0; t * outs];
                mul(&pool, &x, ty, &data, ins, outs, &mut out);
                for (i, o) in out.iter().enumerate() {
                    let (x, w) = (&x[i / outs * ins..][..ins], &plain[i % outs * ins..][..ins]);
                    let want: f32 = x.iter().zip(w).map(|(a, b)| a * b).sum();
                    // L'arrondi de l'entrée sur huit bits, au pire des hasards.
                    let slack = w.iter().map(|w| w * w).sum::<f32>().sqrt() / 127.0 * 2.0 + 1e-3;
                    assert!((o - want).abs() < slack, "{ty:?} {t}x{ins}x{outs} case {i} : {o}, attendu {want} à {slack} près");
                }
            }
        }
    }
}
