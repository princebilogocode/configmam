//! Poids à trois valeurs (−1, 0, +1) : rangement serré et produits AVX2.
//!
//! Dans un fichier GGUF (Q2_0), chaque valeur prend 2 bits et l'échelle est répétée. Ici, chaque échelle n'est
//! écrite qu'une fois, et les valeurs sont rangées dans l'ordre où le calcul les prend. Deux rangements, à l'identique :
//! - `T2`, 2,13 bits par poids : quatre valeurs par octet, le moins de calcul ;
//! - `T3`, 1,73 bit par poids : cinq valeurs par octet, le moins de RAM à relire, pour les PC à mémoire lente.
//!
//! Dans un vecteur de 32 octets, le rang `k` des valeurs de chaque octet couvre 32 poids voisins (`T2`) ou un bloc
//! de 128 poids entier avec ses trois voisins (`T3`) : chaque bloc garde son échelle sans rien réordonner à
//! l'exécution.
//!
//! Après les valeurs de toutes les lignes viennent leurs échelles, en entiers devant la plus grande de la ligne (13 à
//! 15 bits ; celles du fichier en ont 11), puis cette unité. Le produit d'une ligne se fait ainsi tout en entiers.

use crate::pool::{Out, Pool};
use crate::quant::{Input, Ty, f16_to_f32};
#[cfg(target_arch = "x86_64")]
use std::arch::x86_64::*;

/// Poids par groupe, octets de valeurs par groupe, poids par échelle.
pub const GROUP: usize = 640;
const BYTES: usize = 128;
pub const SCALE: usize = 128;
/// Le format d'origine : une échelle et 16 octets pour 64 poids.
const SRC: usize = 18;
/// Plus grande largeur acceptée, en blocs de 128 poids.
const MAX: usize = 120;

/// Blocs d'une ligne, remplissage compris, et octets de ses valeurs.
const fn shape(ty: Ty, ins: usize) -> (usize, usize) {
    match ty {
        Ty::T3 => (ins.div_ceil(GROUP) * 5, ins.div_ceil(GROUP) * BYTES),
        _ => (ins / SCALE, ins / 4),
    }
}
/// Avance de lecture, en octets.
#[cfg(target_arch = "x86_64")]
const AHEAD: usize = 768;

/// Octets d'une matrice, marge de lecture comprise.
pub const fn bytes(ty: Ty, ins: usize, outs: usize) -> usize {
    let (b, v) = shape(ty, ins);
    outs * (v + b * 2 + 4) + 32
}
/// Plus grande échelle entière d'une ligne de `b` blocs : la somme tient alors toujours sur 31 bits.
const fn full(b: usize) -> f32 {
    let k = i32::MAX as usize / (2 * 4 * 508 * b);
    if k > i16::MAX as usize { i16::MAX as f32 } else { k as f32 }
}
/// Les deux rangements publiés portent la même suite de poids : `Q2_0` (42) met une échelle devant 64 poids, `PQ2_0`
/// (142) une devant 128. Octets d'une ligne ; `wide` : le second.
pub const fn source_row(ins: usize, wide: bool) -> usize {
    if wide { ins / SCALE * WIDE } else { ins / 64 * SRC }
}
/// Octets d'un bloc PQ2_0.
const WIDE: usize = 34;

/// Range une ligne Q2_0. Rend faux si elle n'est pas faite de trois valeurs, ou si ses échelles ne vont pas par deux.
fn pack_row(ty: Ty, src: &[u8], out: &mut [u8], scales: &mut [u8], unit: &mut [u8]) -> bool {
    if !values(ty, src, out, scales) {
        return false;
    }
    let real: Vec<f32> = scales.chunks_exact(2).map(|s| f16_to_f32(u16::from_le_bytes([s[0], s[1]]))).collect();
    let top = real.iter().fold(0f32, |a, v| a.max(v.abs()));
    let u = if top > 0.0 { top / full(real.len()) } else { 1.0 };
    scales.chunks_exact_mut(2).zip(&real).for_each(|(s, r)| s.copy_from_slice(&((r / u).round() as i16).to_le_bytes()));
    unit.copy_from_slice(&u.to_le_bytes());
    top.is_finite()
}

/// Les valeurs, et les échelles encore au format du fichier.
fn values(ty: Ty, src: &[u8], out: &mut [u8], scales: &mut [u8]) -> bool {
    out.fill(0);
    scales.fill(0);
    if ty == Ty::T2 {
        #[cfg(target_arch = "x86_64")]
        {
            // Huit valeurs à la fois : 16 bits lus deviennent huit octets, au rang de leur quart de bloc.
            #[target_feature(enable = "bmi2")]
            fn place(b: &[u8], half: usize, out: &mut [u8]) -> bool {
                let mut bad = 0;
                for j in 0..8 {
                    let x = u16::from_le_bytes([b[2 + j * 2], b[3 + j * 2]]) as u64;
                    bad |= x & x >> 1 & 0x5555;
                    let o = out[j % 4 * 8..].first_chunk_mut::<8>().unwrap();
                    let v = _pdep_u64(x, 0x0303_0303_0303_0303) << (half * 2 + j / 4) * 2;
                    *o = (u64::from_le_bytes(*o) | v).to_le_bytes();
                }
                bad == 0
            }
            for (i, b) in src.chunks_exact(SRC).enumerate() {
                let s = &mut scales[i / 2 * 2..][..2];
                if i % 2 == 0 {
                    s.copy_from_slice(&b[..2]);
                } else if s != &b[..2] {
                    return false;
                }
                // SAFETY: BMI2 accompagne AVX2, vérifié au chargement du modèle.
                if !unsafe { place(b, i % 2, &mut out[i / 2 * 32..][..32]) } {
                    return false;
                }
            }
            return true;
        }
        #[cfg(not(target_arch = "x86_64"))]
        {
            // Le même rangement, valeurs par valeurs.
            for (i, b) in src.chunks_exact(SRC).enumerate() {
                let s = &mut scales[i / 2 * 2..][..2];
                if i % 2 == 0 {
                    s.copy_from_slice(&b[..2]);
                } else if s != &b[..2] {
                    return false;
                }
                for j in 0..8 {
                    let x = u16::from_le_bytes([b[2 + j * 2], b[3 + j * 2]]);
                    if x & (x >> 1) & 0x5555 != 0 {
                        return false;
                    }
                    for k in 0..8 {
                        let code = ((x >> (2 * k)) & 3) as u8;
                        let at = i / 2 * 32 + j % 4 * 8 + k;
                        out[at] |= code << ((i % 2 * 2 + j / 4) * 2);
                    }
                }
            }
            return true;
        }
    }
    let mut trits = [1u8; GROUP];
    for (g, part) in src.chunks(SRC * GROUP / 64).enumerate() {
        trits.fill(1);
        for (i, b) in part.chunks_exact(SRC).enumerate() {
            let at = (g * 5 + i / 2) * 2;
            if i % 2 == 0 {
                scales[at..at + 2].copy_from_slice(&b[..2]);
            } else if scales[at..at + 2] != b[..2] {
                return false;
            }
            for j in 0..64 {
                let v = b[2 + j / 4] >> (j % 4 * 2) & 3;
                if v == 3 {
                    return false;
                }
                trits[i * 64 + j] = v;
            }
        }
        for (j, o) in out[g * BYTES..][..BYTES].iter_mut().enumerate() {
            let v = (0..5).fold(0u32, |a, k| a * 3 + trits[k * SCALE + j] as u32);
            // Arrondi vers le haut : multiplier par 3 fait alors sortir les valeurs une à une.
            // Le bit haut est inversé : AVX2 ne compare que des octets signés, et multiplier par 3 garde cet écart.
            *o = (v * 256).div_ceil(243) as u8 ^ 0x80;
        }
    }
    true
}

/// Une matrice entière. `src` : ses lignes à la suite, dans l'un des deux rangements publiés. Rend faux si une ligne n'est pas compatible.
pub fn pack(pool: &Pool, ty: Ty, src: &[u8], wide: bool, ins: usize, outs: usize, out: &mut [u8]) -> bool {
    let ((b, v), rb) = (shape(ty, ins), source_row(ins, wide));
    if ins % SCALE != 0 || b > MAX {
        return false;
    }
    assert!(src.len() >= rb * outs && out.len() >= bytes(ty, ins, outs), "tailles incohérentes");
    let bad = std::sync::atomic::AtomicBool::new(false);
    let p = Out(out.as_mut_ptr());
    let n = 64;
    pool.run(outs.div_ceil(n), |c| {
        let mut same = vec![0u8; if wide { source_row(ins, false) } else { 0 }];
        for r in c * n..((c + 1) * n).min(outs) {
            // SAFETY: chaque ligne a sa zone de valeurs et sa zone d'échelles, dans une sortie assez grande.
            let (o, s, u) = unsafe { (p.slice(r * v, v), p.slice(outs * v + r * b * 2, b * 2), p.slice(outs * (v + b * 2) + r * 4, 4)) };
            let line = &src[r * rb..][..rb];
            for (o, b) in same.chunks_exact_mut(2 * SRC).zip(line.chunks_exact(WIDE)) {
                for (o, half) in o.chunks_exact_mut(SRC).zip(b[2..].chunks_exact(16)) {
                    o[..2].copy_from_slice(&b[..2]);
                    o[2..].copy_from_slice(half);
                }
            }
            if !pack_row(ty, if wide { &same } else { line }, o, s, u) {
                bad.store(true, std::sync::atomic::Ordering::Relaxed);
                return;
            }
        }
    });
    !bad.into_inner()
}

/// Décode la ligne `r`.
pub fn row(ty: Ty, m: &[u8], ins: usize, outs: usize, r: usize, out: &mut [f32]) {
    let (b, v) = shape(ty, ins);
    let (w, s) = (&m[r * v..][..v], &m[outs * v + r * b * 2..][..b * 2]);
    let unit = f32::from_le_bytes(*m[outs * (v + b * 2) + r * 4..].first_chunk().unwrap());
    for (i, o) in out[..ins].iter_mut().enumerate() {
        let (at, j) = (i / SCALE * 2, i % SCALE);
        let q = if ty == Ty::T3 {
            let x = (w[i / GROUP * BYTES + j] ^ 0x80).wrapping_mul([1, 3, 9, 27, 81][i % GROUP / SCALE]);
            (x as u32 * 3 >> 8) as u8
        } else {
            w[i / SCALE * 32 + j % 32] >> (j / 32 * 2) & 3
        };
        *o = (q as f32 - 1.0) * i16::from_le_bytes([s[at], s[at + 1]]) as f32 * unit;
    }
}

/// `3q` sur des octets. Écrit en assembleur : laissé libre, le compilateur fusionne les triplements successifs en
/// multiplications par 27 et 81, qu'AVX2 n'a pas sur des octets et qu'il émule deux fois plus lentement.
#[inline]
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn triple(q: __m256i) -> __m256i {
    let r;
    // SAFETY: deux additions entre registres, sans mémoire ni drapeaux.
    unsafe { std::arch::asm!("vpaddb {t}, {q}, {q}", "vpaddb {t}, {t}, {q}", q = in(ymm_reg) q, t = out(ymm_reg) r, options(pure, nomem, nostack, preserves_flags)) };
    r
}

/// Produit d'une ligne de `n` blocs avec `N` vecteurs préparés, à l'échelle de la ligne et de l'entrée près.
/// `DENSE` : rangement `T3`, sinon `T2`. Tout se passe en entiers.
/// # Safety
/// AVX2 ; `n` ≤ 120 blocs lisibles, et 32 octets après les échelles ; `x` préparés pour ce format.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn dot<const N: usize, const DENSE: bool>(w: *const u8, scales: *const u8, x: [&Input; N], n: usize) -> [f32; N] {
    unsafe {
        debug_assert!(n <= MAX);
        let (zero, two) = (_mm256_setzero_si256(), _mm256_set1_epi8(2));
        let scale = |b: usize| scales.add(b * 2).cast::<i16>().read_unaligned();
        let mut sum = [zero; N];
        // 3q / 256 passe à 1 pour q = 86, à 2 pour q = 171.
        let (one, high) = (_mm256_set1_epi8((86u8 ^ 0x80) as i8), _mm256_set1_epi8((171u8 ^ 0x80) as i8));
        if !DENSE {
            let three = _mm256_set1_epi8(3);
            for b in 0..n {
                if b % 2 == 0 {
                    // La lecture anticipée du processeur s'arrête à chaque page de 4 Ko : on la devance.
                    _mm_prefetch::<_MM_HINT_T0>(w.add(b * 32 + AHEAD).cast());
                }
                let q = _mm256_loadu_si256(w.add(b * 32).cast());
                let k = _mm256_set1_epi16(scale(b));
                // Pas de `map` ici : ses fermetures ne reprennent pas AVX2 et passeraient par la pile.
                let t0 = _mm256_and_si256(q, three);
                let t1 = _mm256_and_si256(_mm256_srli_epi16::<2>(q), three);
                let t2 = _mm256_and_si256(_mm256_srli_epi16::<4>(q), three);
                let t3 = _mm256_and_si256(_mm256_srli_epi16::<6>(q), three);
                for c in 0..N {
                    let a = x[c].q.as_ptr().add(b * SCALE);
                    let s0 = _mm256_maddubs_epi16(t0, _mm256_loadu_si256(a.cast()));
                    let s1 = _mm256_maddubs_epi16(t1, _mm256_loadu_si256(a.add(32).cast()));
                    let s2 = _mm256_maddubs_epi16(t2, _mm256_loadu_si256(a.add(64).cast()));
                    let s3 = _mm256_maddubs_epi16(t3, _mm256_loadu_si256(a.add(96).cast()));
                    let s = _mm256_add_epi16(_mm256_add_epi16(s0, s1), _mm256_add_epi16(s2, s3));
                    sum[c] = _mm256_add_epi32(sum[c], _mm256_madd_epi16(s, k));
                }
            }
        }
        for b in 0..if DENSE { n / 5 } else { 0 } {
            let mut s = [[zero; 5]; N];
            for v in 0..4 {
                let mut q = _mm256_loadu_si256(w.add(b * BYTES + v * 32).cast());
                macro_rules! rank {
                    ($k:literal) => {{
                        let t = _mm256_add_epi8(_mm256_add_epi8(_mm256_cmpgt_epi8(one, q), two), _mm256_cmpgt_epi8(high, q));
                        for c in 0..N {
                            let a = _mm256_loadu_si256(x[c].q.as_ptr().add(b * GROUP + $k * SCALE + v * 32).cast());
                            s[c][$k] = _mm256_add_epi16(s[c][$k], _mm256_maddubs_epi16(t, a));
                        }
                    }};
                }
                rank!(0);
                q = triple(q);
                rank!(1);
                q = triple(q);
                rank!(2);
                q = triple(q);
                rank!(3);
                q = triple(q);
                rank!(4);
            }
            for r in 0..5 {
                let k = _mm256_set1_epi16(scale(b * 5 + r));
                for c in 0..N {
                    sum[c] = _mm256_add_epi32(sum[c], _mm256_madd_epi16(s[c][r], k));
                }
            }
        }
        // Les valeurs sont lues comme 0, 1, 2 : il faut retirer une fois la somme de chaque bloc.
        let mut less = [zero; N];
        for i in (0..n).step_by(16) {
            let k = _mm256_loadu_si256(scales.add(i * 2).cast());
            for c in 0..N {
                less[c] = _mm256_add_epi32(less[c], _mm256_madd_epi16(k, _mm256_loadu_si256(x[c].sums.as_ptr().add(i).cast())));
            }
        }
        let mut out = [0f32; N];
        for c in 0..N {
            let a = _mm256_sub_ps(_mm256_cvtepi32_ps(sum[c]), _mm256_cvtepi32_ps(less[c]));
            let q = _mm_add_ps(_mm256_castps256_ps128(a), _mm256_extractf128_ps::<1>(a));
            let q = _mm_add_ps(q, _mm_movehl_ps(q, q));
            out[c] = _mm_cvtss_f32(_mm_add_ss(q, _mm_shuffle_ps::<1>(q, q)));
        }
        out
    }
}

/// Produit scalaire d'une ligne, version scalaire, sur l'entrée quantifiée.
/// # Safety
/// `n` blocs lisibles, 32 octets après les échelles ; `x` préparé pour ce format.
#[cfg(not(target_arch = "x86_64"))]
unsafe fn dot<const N: usize, const DENSE: bool>(w: *const u8, scales: *const u8, x: [&Input; N], n: usize) -> [f32; N] {
    debug_assert!(n <= MAX);
    #[cfg(target_arch = "aarch64")]
    if !DENSE {
        // SAFETY: mêmes conditions que cette fonction ; SDOT vérifié.
        return unsafe {
            let x = x.map(|x| (&x.q[..], &x.sums[..]));
            if crate::neon::sdot() { crate::neon::ternary::<N, true>(w, scales, x, n) } else { crate::neon::ternary::<N, false>(w, scales, x, n) }
        };
    }
    let mut out = [0f32; N];
    for b in 0..n {
        unsafe {
            let scale = i16::from_le_bytes([*scales.add(b * 2), *scales.add(b * 2 + 1)]) as f32;
            for c in 0..N {
                let mut sum = 0f32;
                for j in 0..SCALE {
                    let i = b * SCALE + j;
                    let q = if DENSE {
                        let x = (*w.add(i / GROUP * BYTES + j) ^ 0x80).wrapping_mul([1, 3, 9, 27, 81][i % GROUP / SCALE]);
                        (x as u32 * 3 >> 8) as u8
                    } else {
                        *w.add(i / SCALE * 32 + i % 32) >> ((i % 128) / 32 * 2) & 3
                    };
                    sum += (q as f32 - 1.0) * x[c].q[i] as f32;
                }
                out[c] += sum * scale;
            }
        }
    }
    out
}

/// Lignes par paquet : assez de paquets pour équilibrer les fils, et un paquet tient dans le cache L2.
pub fn chunk(ty: Ty, ins: usize, outs: usize, threads: usize) -> usize {
    (outs / (threads * 4)).clamp(8, ((96 << 10) / shape(ty, ins).1).max(8))
}

/// `out[t] = m · x[t]`, les entrées étant préparées.
pub fn mul(pool: &Pool, ty: Ty, m: *const u8, ins: usize, outs: usize, inputs: &[Input], out: &mut [f32]) {
    let (b, t) = (shape(ty, ins).0, inputs.len());
    assert!(out.len() == t * outs && b <= MAX && inputs.iter().all(|x| x.q.len() == b * SCALE && x.d.len() == 1 && x.sums.len() >= b), "dimensions incohérentes");
    let n = chunk(ty, ins, outs, pool.threads());
    let (o, m) = (Out(out.as_mut_ptr()), Out(m.cast_mut()));
    // SAFETY: tailles vérifiées, lignes distinctes.
    pool.run(outs.div_ceil(n), |c| unsafe { rows(ty, m.slice(0, 1).as_ptr(), ins, outs, inputs, c * n..((c + 1) * n).min(outs), &o) });
}

/// Ajoute à `out`, qui porte déjà une première partie des produits, celle de cette matrice. `best` : seulement pour
/// environ autant de lignes, les plus hautes jusque-là ; les autres tombent à moins l'infini. 0 : pour toutes.
#[allow(clippy::too_many_arguments)]
pub fn refine(pool: &Pool, ty: Ty, m: *const u8, ins: usize, outs: usize, x: &Input, out: &mut [f32], best: usize) {
    const STEP: usize = 16;
    let b = shape(ty, ins).0;
    assert!(out.len() == outs && b <= MAX && x.q.len() == b * SCALE && x.d.len() == 1 && x.sums.len() >= b, "dimensions incohérentes");
    let floor = if best == 0 || outs < best * 8 {
        f32::NEG_INFINITY
    } else {
        // Le seuil se lit sur un seizième des lignes.
        let mut some: Vec<f32> = out.iter().step_by(STEP).copied().collect();
        *some.select_nth_unstable_by(best / STEP, |a, b| b.total_cmp(a)).1
    };
    let n = 4096;
    let (o, m) = (Out(out.as_mut_ptr()), Out(m.cast_mut()));
    pool.run(outs.div_ceil(n), |c| {
        // SAFETY: tailles vérifiées ; chaque fil a ses lignes.
        unsafe {
            for (r, v) in (c * n..outs).zip(o.slice(c * n, n.min(outs - c * n))) {
                if *v < floor {
                    *v = f32::NEG_INFINITY;
                } else {
                    let mut y = 0f32;
                    let to = Out((&raw mut y).wrapping_sub(r));
                    rows(ty, m.slice(0, 1).as_ptr(), ins, outs, std::slice::from_ref(x), r..r + 1, &to);
                    *v += y;
                }
            }
        }
    });
}

/// Une partie des lignes de `mul`.
/// # Safety
/// AVX2 ; `m` et `o` aux dimensions annoncées, entrées préparées pour `ty`, lignes confiées à ce seul fil.
pub unsafe fn rows(ty: Ty, m: *const u8, ins: usize, outs: usize, inputs: &[Input], rows: std::ops::Range<usize>, o: &Out<f32>) {
    let ((b, v), t) = (shape(ty, ins), inputs.len());
    {
        let line = |r: usize| unsafe { (m.add(r * v), m.add(outs * v + r * b * 2), m.add(outs * (v + b * 2) + r * 4).cast::<f32>().read_unaligned()) };
        let mut i = 0;
        macro_rules! pass {
            ($n:literal) => {
                while i + $n <= t {
                    let x: [&Input; $n] = std::array::from_fn(|j| &inputs[i + j]);
                    for r in rows.clone() {
                        let (w, s, u) = line(r);
                        let y = unsafe { if ty == Ty::T3 { dot::<$n, true>(w, s, x, b) } else { dot::<$n, false>(w, s, x, b) } };
                        for (j, v) in y.into_iter().enumerate() {
                            unsafe { o.slice((i + j) * outs + r, 1)[0] = v * u * inputs[i + j].d[0] };
                        }
                    }
                    i += $n;
                }
            };
        }
        pass!(4);
        pass!(3);
        pass!(2);
        pass!(1);
    }
}

/// Transformée de Walsh-Hadamard normalisée, par blocs de 512. Elle est sa propre inverse.
pub fn hadamard(x: &mut [f32]) {
    debug_assert_eq!(x.len() % 512, 0);
    #[cfg(target_arch = "x86_64")]
    {
        #[target_feature(enable = "avx2,fma")]
        unsafe fn go(x: &mut [f32; 512]) {
            unsafe {
                let p = x.as_mut_ptr();
                let k = _mm256_set1_ps(1.0 / 512f32.sqrt());
                for i in (0..512).step_by(8) {
                    let v = _mm256_mul_ps(_mm256_loadu_ps(p.add(i)), k);
                    let f = |v: __m256, w: __m256, m: __m256| _mm256_add_ps(v, _mm256_xor_ps(w, m));
                    // Paires voisines, puis à distance 2, puis 4 : la moitié haute prend a − b.
                    let a = f(_mm256_shuffle_ps::<0b10_11_00_01>(v, v), v, _mm256_setr_ps(0.0, -0.0, 0.0, -0.0, 0.0, -0.0, 0.0, -0.0));
                    let b = f(_mm256_shuffle_ps::<0b01_00_11_10>(a, a), a, _mm256_setr_ps(0.0, 0.0, -0.0, -0.0, 0.0, 0.0, -0.0, -0.0));
                    let c = f(_mm256_permute2f128_ps::<1>(b, b), b, _mm256_setr_ps(0.0, 0.0, 0.0, 0.0, -0.0, -0.0, -0.0, -0.0));
                    _mm256_storeu_ps(p.add(i), c);
                }
                let mut h = 8;
                while h < 512 {
                    for i in (0..512).step_by(2 * h) {
                        for j in (i..i + h).step_by(8) {
                            let (a, b) = (_mm256_loadu_ps(p.add(j)), _mm256_loadu_ps(p.add(j + h)));
                            _mm256_storeu_ps(p.add(j), _mm256_add_ps(a, b));
                            _mm256_storeu_ps(p.add(j + h), _mm256_sub_ps(a, b));
                        }
                    }
                    h *= 2;
                }
            }
        }
        for b in x.as_chunks_mut::<512>().0 {
            // SAFETY: AVX2 vérifié au chargement du modèle.
            unsafe { go(b) };
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    for b in x.as_chunks_mut::<512>().0 {
        let k = 1.0 / 512f32.sqrt();
        for v in b.iter_mut() {
            *v *= k;
        }
        let mut h = 1;
        while h < 512 {
            for i in (0..512).step_by(2 * h) {
                for j in i..i + h {
                    let (a, c) = (b[j], b[j + h]);
                    b[j] = a + c;
                    b[j + h] = a - c;
                }
            }
            h *= 2;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Une matrice Q2_0 à trois valeurs, tirée au hasard.
    fn sample(ins: usize, outs: usize) -> Vec<u8> {
        let mut r = 7u64;
        let mut next = move || {
            r ^= r << 13;
            r ^= r >> 7;
            r ^= r << 17;
            r >> 20
        };
        let mut v = vec![];
        for _ in 0..ins * outs / 128 {
            let s = (0x1c00u16 + (next() % 2048) as u16).to_le_bytes();
            for _ in 0..2 {
                v.extend(s);
                v.extend((0..16).map(|_| (0..4).fold(0u8, |a, i| a | ((next() % 3) as u8) << (2 * i))));
            }
        }
        v
    }

    #[test]
    fn packing_loses_nothing_and_products_are_right() {
        let pool = Pool::new(3);
        for (ty, ins) in [(Ty::T2, 2560), (Ty::T3, 2560), (Ty::T2, 4096), (Ty::T3, 4096), (Ty::T2, 9216), (Ty::T3, 9216)] {
            let outs = 21;
            let src = sample(ins, outs);
            let mut m = vec![0u8; bytes(ty, ins, outs)];
            assert!(pack(&pool, ty, &src, false, ins, outs, &mut m));
            let mut rows = vec![0f32; ins * outs];
            for (r, o) in rows.chunks_exact_mut(ins).enumerate() {
                row(ty, &m, ins, outs, r, o);
                let rb = source_row(ins, false);
                for (i, v) in o.iter().enumerate() {
                    let b = &src[r * rb + i / 64 * SRC..][..SRC];
                    let q = b[2 + i % 64 / 4] >> (i % 4 * 2) & 3;
                    let want = (q as f32 - 1.0) * f16_to_f32(u16::from_le_bytes([b[0], b[1]]));
                    assert!((*v - want).abs() < 1e-3 * want.abs() + 1e-9, "{v}, attendu {want}");
                }
            }
            let x: Vec<f32> = (0..ins * 7).map(|i| (i as f32 * 0.7).sin() * (1.0 + (i % 5) as f32)).collect();
            let inputs: Vec<Input> = x
                .chunks_exact(ins)
                .map(|x| {
                    let mut i = Input::default();
                    i.set(ty, x);
                    i
                })
                .collect();
            let mut out = vec![0f32; outs * 7];
            mul(&pool, ty, m.as_ptr(), ins, outs, &inputs, &mut out);
            for (t, x) in x.chunks_exact(ins).enumerate() {
                for (r, w) in rows.chunks_exact(ins).enumerate() {
                    let want: f32 = w.iter().zip(x).map(|(a, b)| a * b).sum();
                    let size: f32 = w.iter().zip(x).map(|(a, b)| (a * b).powi(2)).sum::<f32>().sqrt();
                    let got = out[t * outs + r];
                    assert!((got - want).abs() < size * 0.03, "{ty:?} {ins} {t} {r} : {got}, attendu {want}");
                }
            }
        }
        for ty in [Ty::T2, Ty::T3] {
            // Une quatrième valeur, puis deux échelles différentes : à refuser.
            for (at, x) in [(2, 0xff), (SRC, sample(2560, 1)[0] ^ 1)] {
                let mut src = sample(2560, 1);
                src[at] = x;
                assert!(!pack(&pool, ty, &src, false, 2560, 1, &mut vec![0; bytes(ty, 2560, 1)]));
            }
        }
    }

    #[test]
    fn hadamard_matches_its_definition() {
        let x: Vec<f32> = (0..1024).map(|i| ((i * i) as f32 * 0.37).sin()).collect();
        let mut y = x.clone();
        hadamard(&mut y);
        for i in [0usize, 1, 2, 5, 77, 300, 511, 512, 900] {
            let b = i / 512 * 512;
            let want: f32 = (0..512).map(|j| if ((i - b) & j).count_ones() % 2 == 1 { -x[b + j] } else { x[b + j] }).sum::<f32>() / 512f32.sqrt();
            assert!((y[i] - want).abs() < 1e-4, "{i} : {} au lieu de {want}", y[i]);
        }
        hadamard(&mut y);
        assert!(x.iter().zip(&y).all(|(a, b)| (a - b).abs() < 1e-5));
    }
}
