//! Produit de deux grandes matrices, en flottants. Brique commune au son et à l'image, où l'on traite des centaines
//! de lignes à la fois : les poids restent compressés en mémoire et ne sont dépliés que par petits paquets, dans le
//! cache du processeur, le temps de servir à toutes ces lignes.

use crate::pool::{Out, Pool};
use crate::quant::{Ty, decode_fast};
#[cfg(target_arch = "x86_64")]
use std::arch::x86_64::*;
use std::cell::RefCell;
use std::ops::Range;

/// Colonnes d'un panneau, lignes traitées ensemble, profondeur d'un paquet, et lignes de poids dépliées à la fois.
pub(crate) const NR: usize = 16;
const MR: usize = 6;
pub(crate) const KC: usize = 256;
const GROUP: usize = 64;

/// La matrice de droite : `outs` lignes de `ins` valeurs.
#[derive(Clone, Copy)]
pub enum Right<'a> {
    /// La valeur `k` de la ligne `r` est en `r * row + k * col` : `col` autre que 1 lit une matrice transposée.
    Floats { data: &'a [f32], row: usize, col: usize },
    /// Des lignes entières au format compressé.
    Packed { ty: Ty, data: &'a [u8] },
    /// Déjà rangée par [`ready`], pour une matrice qui sert à plusieurs appels.
    Ready(&'a [f32]),
}

/// Range une matrice en panneaux, une fois pour toutes. Il faut `ready_len(ins, outs)` cases.
pub fn ready(data: &[f32], row: usize, col: usize, ins: usize, outs: usize, out: &mut [f32]) {
    let wide = outs.next_multiple_of(NR);
    for k0 in (0..ins).step_by(KC) {
        let kc = KC.min(ins - k0);
        for (p, panel) in out[k0 * wide..][..kc * wide].chunks_exact_mut(NR * kc).enumerate() {
            for (k, o) in panel.chunks_exact_mut(NR).enumerate() {
                for (j, o) in o.iter_mut().enumerate() {
                    let r = p * NR + j;
                    *o = if r < outs { data[r * row + (k0 + k) * col] } else { 0.0 };
                }
            }
        }
    }
}
pub fn ready_len(ins: usize, outs: usize) -> usize {
    ins * outs.next_multiple_of(NR)
}
/// Où [`ready`] met les `NR` valeurs de l'entrée `k`, pour le panneau `p`.
pub fn ready_at(k: usize, p: usize, ins: usize, outs: usize) -> usize {
    let k0 = k / KC * KC;
    k0 * outs.next_multiple_of(NR) + (p * KC.min(ins - k0) + k - k0) * NR
}

thread_local!(static ROOM: RefCell<(Vec<f32>, Vec<f32>)> = const { RefCell::new((Vec::new(), Vec::new())) });

/// `out[t][r - rows.start] = Σ x[t][k] · w[r][k]`, sur le fil courant.
/// # Safety
/// `x` contient `t` lignes de `ins` valeurs tous les `ldx` ; `out` a la place de `t` lignes tous les `ldo`, et aucun
/// autre fil n'écrit ces cases. Avec `Right::Ready`, `rows` couvre toute la matrice.
pub unsafe fn block(x: *const f32, ldx: usize, t: usize, w: Right, ins: usize, rows: Range<usize>, out: *mut f32, ldo: usize) {
    // SAFETY: mêmes conditions.
    unsafe { block_on(x, ldx, t, w, ins, rows, out, ldo, false) }
}

/// Comme [`block`] ; avec `more`, le produit s'ajoute à ce que `out` contient.
/// # Safety
/// Voir [`block`].
#[allow(clippy::too_many_arguments)]
pub unsafe fn block_on(x: *const f32, ldx: usize, t: usize, w: Right, ins: usize, rows: Range<usize>, out: *mut f32, ldo: usize, more: bool) {
    match w {
        Right::Floats { data, row, col } => assert!(rows.is_empty() || ins == 0 || (rows.end - 1) * row + (ins - 1) * col < data.len()),
        Right::Packed { ty, data } => assert!(rows.end * ty.row_bytes(ins) <= data.len()),
        Right::Ready(data) => assert!(rows.start == 0 && ready_len(ins, rows.end) == data.len()),
    }
    ROOM.with_borrow_mut(|(plain, pack)| {
        pack.resize(GROUP * KC, 0.0);
        for g in rows.clone().step_by(GROUP) {
            let n = GROUP.min(rows.end - g);
            if let Right::Packed { ty, data } = w {
                plain.resize(GROUP * ins, 0.0);
                let rb = ty.row_bytes(ins);
                for r in 0..n {
                    decode_fast(ty, &data[(g + r) * rb..][..rb], &mut plain[r * ins..][..ins]);
                }
            }
            for k0 in (0..ins).step_by(KC) {
                let kc = KC.min(ins - k0);
                let todo = if matches!(w, Right::Ready(_)) { 0 } else { n.div_ceil(NR) };
                for (p, panel) in pack.chunks_exact_mut(NR * KC).enumerate().take(todo) {
                    let lines = match w {
                        Right::Floats { data, row, col: 1 } => Some((&data[(g + p * NR) * row + k0..], row)),
                        Right::Packed { .. } => Some((&plain[p * NR * ins + k0..], ins)),
                        _ => None,
                    };
                    if let Some((src, row)) = lines.filter(|_| n - p * NR >= NR) {
                        // SAFETY: seize lignes entières de `kc` valeurs dans `src`, et `NR * KC` cases dans `panel`.
                        unsafe { turn(src, row, kc, panel) };
                        continue;
                    }
                    for j in 0..NR {
                        let r = p * NR + j;
                        // Une matrice transposée, ou les dernières lignes d'une matrice.
                        let (src, col): (&[f32], usize) = match w {
                            _ if r >= n => (&[], 1),
                            Right::Floats { data, row, col } => (&data[(g + r) * row + k0 * col..], col),
                            _ => (&plain[r * ins + k0..], 1),
                        };
                        if src.is_empty() {
                            (0..kc).for_each(|k| panel[k * NR + j] = 0.0);
                        } else {
                            for (o, v) in panel.iter_mut().skip(j).step_by(NR).zip(src.iter().step_by(col)).take(kc) {
                                *o = *v;
                            }
                        }
                    }
                }
                for i in (0..t).step_by(MR) {
                    let m = MR.min(t - i);
                    for p in 0..n.div_ceil(NR) {
                        let wide = NR.min(n - p * NR);
                        // SAFETY: les bornes sont celles promises par l'appelant ; AVX2 vérifié au chargement.
                        unsafe {
                            let x = x.add(i * ldx + k0);
                            let o = out.add(i * ldo + g - rows.start + p * NR);
                            let w = match w {
                                Right::Ready(data) => data.as_ptr().add(k0 * rows.end.next_multiple_of(NR) + (g + p * NR) * kc),
                                _ => pack.as_ptr().add(p * NR * KC),
                            };
                            if wide == NR {
                                kernel(m, kc, x, ldx, w, o, ldo, more || k0 > 0);
                            } else {
                                let mut tmp = [0f32; MR * NR];
                                if more || k0 > 0 {
                                    (0..m).for_each(|l| std::ptr::copy_nonoverlapping(o.add(l * ldo), tmp.as_mut_ptr().add(l * NR), wide));
                                }
                                kernel(m, kc, x, ldx, w, tmp.as_mut_ptr(), NR, more || k0 > 0);
                                (0..m).for_each(|l| std::ptr::copy_nonoverlapping(tmp.as_ptr().add(l * NR), o.add(l * ldo), wide));
                            }
                        }
                    }
                }
            }
        }
    })
}

/// Range `NR` lignes de `kc` valeurs en un panneau, par carrés de 8 × 8.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn turn(src: &[f32], row: usize, kc: usize, panel: &mut [f32]) {
    assert!((NR - 1) * row + kc <= src.len() && NR * kc <= panel.len());
    for half in [0, 8] {
        for k in (0..kc / 8 * 8).step_by(8) {
            unsafe {
                let r: [__m256; 8] = std::array::from_fn(|i| _mm256_loadu_ps(src.as_ptr().add((half + i) * row + k)));
                let (a, b) = (|x, y| _mm256_unpacklo_ps(x, y), |x, y| _mm256_unpackhi_ps(x, y));
                let t = [a(r[0], r[1]), b(r[0], r[1]), a(r[2], r[3]), b(r[2], r[3]), a(r[4], r[5]), b(r[4], r[5]), a(r[6], r[7]), b(r[6], r[7])];
                let (a, b) = (|x, y| _mm256_shuffle_ps(x, y, 0x44), |x, y| _mm256_shuffle_ps(x, y, 0xee));
                let u = [a(t[0], t[2]), b(t[0], t[2]), a(t[1], t[3]), b(t[1], t[3]), a(t[4], t[6]), b(t[4], t[6]), a(t[5], t[7]), b(t[5], t[7])];
                for i in 0..4 {
                    let o = panel.as_mut_ptr().add((k + i) * NR + half);
                    _mm256_storeu_ps(o, _mm256_permute2f128_ps(u[i], u[i + 4], 0x20));
                    _mm256_storeu_ps(o.add(4 * NR), _mm256_permute2f128_ps(u[i], u[i + 4], 0x31));
                }
            }
        }
    }
    for k in kc / 8 * 8..kc {
        (0..NR).for_each(|j| panel[k * NR + j] = src[j * row + k]);
    }
}

#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
unsafe fn turn(src: &[f32], row: usize, kc: usize, panel: &mut [f32]) {
    for (k, o) in panel.chunks_exact_mut(NR).enumerate().take(kc) {
        (0..NR).for_each(|j| o[j] = src[j * row + k]);
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
#[allow(clippy::too_many_arguments)]
unsafe fn kernel(m: usize, kc: usize, x: *const f32, ldx: usize, w: *const f32, o: *mut f32, ldo: usize, add: bool) {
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

#[inline]
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn tile<const M: usize>(kc: usize, x: *const f32, ldx: usize, w: *const f32, o: *mut f32, ldo: usize, add: bool) {
    unsafe {
        let mut s = [[_mm256_setzero_ps(); 2]; M];
        if add {
            for (l, s) in s.iter_mut().enumerate() {
                *s = [_mm256_loadu_ps(o.add(l * ldo)), _mm256_loadu_ps(o.add(l * ldo + 8))];
            }
        }
        for k in 0..kc {
            let (a, b) = (_mm256_loadu_ps(w.add(k * NR)), _mm256_loadu_ps(w.add(k * NR + 8)));
            for (l, s) in s.iter_mut().enumerate() {
                let v = _mm256_broadcast_ss(&*x.add(l * ldx + k));
                s[0] = _mm256_fmadd_ps(v, a, s[0]);
                s[1] = _mm256_fmadd_ps(v, b, s[1]);
            }
        }
        for (l, s) in s.iter().enumerate() {
            _mm256_storeu_ps(o.add(l * ldo), s[0]);
            _mm256_storeu_ps(o.add(l * ldo + 8), s[1]);
        }
    }
}

#[cfg(target_arch = "aarch64")]
use crate::neon::{kernel, turn};

/// Version scalaire : même produit, sans intrinsèques.
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
#[allow(clippy::too_many_arguments)]
unsafe fn kernel(m: usize, kc: usize, x: *const f32, ldx: usize, w: *const f32, o: *mut f32, ldo: usize, add: bool) {
    unsafe {
        for l in 0..m {
            for j in 0..NR {
                let mut sum = if add { *o.add(l * ldo + j) } else { 0.0 };
                for k in 0..kc {
                    sum += *x.add(l * ldx + k) * *w.add(k * NR + j);
                }
                *o.add(l * ldo + j) = sum;
            }
        }
    }
}

/// `out = x · wᵀ`, réparti sur les fils : `x` a des lignes de `ins` valeurs, `out` des lignes de `outs`.
pub fn mul(pool: &Pool, x: &[f32], w: Right, ins: usize, outs: usize, out: &mut [f32]) {
    let t = x.len() / ins;
    assert!(x.len() == t * ins && out.len() == t * outs, "dimensions incohérentes");
    // Assez de lignes par tâche pour rembourser le dépliage des poids.
    let high = t.div_ceil(t.div_ceil(512).max(1)).next_multiple_of(MR);
    let (a, b) = (t.div_ceil(high.max(1)), outs.div_ceil(GROUP));
    let o = Out(out.as_mut_ptr());
    pool.run(a * b, |i| {
        let (t0, r0) = (i / b * high, i % b * GROUP);
        let rows = r0..(r0 + GROUP).min(outs);
        // SAFETY: chaque tâche a ses lignes et ses colonnes ; les tailles sont vérifiées plus haut.
        unsafe { block(x.as_ptr().add(t0 * ins), ins, high.min(t - t0), w, ins, rows, o.at(t0 * outs + r0), outs) }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_plain_product() {
        let mut s = 7u32;
        let mut rnd = |n: usize| -> Vec<f32> {
            (0..n)
                .map(|_| {
                    s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (s >> 16) as f32 / 32768.0 - 1.0
                })
                .collect()
        };
        let pool = Pool::new(3);
        for (t, ins, outs) in [(1, 1, 1), (7, 300, 17), (13, 512, 130), (600, 33, 80), (5, 257, 64)] {
            let (x, w) = (rnd(t * ins), rnd(outs * ins));
            let turned: Vec<f32> = (0..ins * outs).map(|i| w[i % outs * ins + i / outs]).collect();
            for r in [Right::Floats { data: &w, row: ins, col: 1 }, Right::Floats { data: &turned, row: 1, col: outs }] {
                let mut out = vec![9.0; t * outs];
                if let Right::Floats { data, row, col } = r {
                    let mut w = vec![0.0; ready_len(ins, outs)];
                    ready(data, row, col, ins, outs, &mut w);
                    // SAFETY: tailles prises ci-dessus.
                    unsafe { block(x.as_ptr(), ins, t, Right::Ready(&w), ins, 0..outs, out.as_mut_ptr(), outs) };
                    let mut same = vec![0.0; t * outs];
                    mul(&pool, &x, r, ins, outs, &mut same);
                    assert!(out.iter().zip(&same).all(|(a, b)| (a - b).abs() < 1e-3));
                }
                mul(&pool, &x, r, ins, outs, &mut out);
                for (i, o) in out.iter().enumerate() {
                    let want: f32 = (0..ins).map(|k| x[i / outs * ins + k] * w[i % outs * ins + k]).sum();
                    assert!((o - want).abs() < 1e-3, "{t}x{ins}x{outs} case {i} : {o}, attendu {want}");
                }
            }
        }
    }
}
