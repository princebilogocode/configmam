//! Formats de poids GGUF et produits scalaires AVX2.
//! Dispositions des blocs : ggml (MIT). Le calcul est écrit ici.

use std::arch::x86_64::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
#[allow(non_camel_case_types)]
pub enum Ty {
    F32,
    F16,
    BF16,
    Q4_0,
    Q5_0,
    Q8_0,
    Q2_K,
    Q3_K,
    Q4_K,
    Q5_K,
    Q6_K,
}

impl Ty {
    pub fn from_gguf(t: u32) -> Option<Ty> {
        Some(match t {
            0 => Ty::F32,
            1 => Ty::F16,
            2 => Ty::Q4_0,
            6 => Ty::Q5_0,
            8 => Ty::Q8_0,
            10 => Ty::Q2_K,
            11 => Ty::Q3_K,
            12 => Ty::Q4_K,
            13 => Ty::Q5_K,
            14 => Ty::Q6_K,
            30 => Ty::BF16,
            _ => return None,
        })
    }
    /// (valeurs par bloc, octets par bloc)
    pub const fn block(self) -> (usize, usize) {
        match self {
            Ty::F32 => (1, 4),
            Ty::F16 | Ty::BF16 => (1, 2),
            Ty::Q4_0 => (32, 18),
            Ty::Q5_0 => (32, 22),
            Ty::Q8_0 => (32, 34),
            Ty::Q2_K => (256, 84),
            Ty::Q3_K => (256, 110),
            Ty::Q4_K => (256, 144),
            Ty::Q5_K => (256, 176),
            Ty::Q6_K => (256, 210),
        }
    }
    pub const fn row_bytes(self, n: usize) -> usize {
        let (v, b) = self.block();
        n / v * b
    }
    const fn is_k(self) -> bool {
        self.block().0 == 256
    }
}

/// Vecteur d'entrée d'un produit, préparé une fois pour toutes les lignes de la matrice.
#[derive(Default)]
pub struct Input {
    f: Vec<f32>,
    q: Vec<i8>,
    /// Une échelle par bloc (32 ou 256 valeurs).
    d: Vec<f32>,
    /// Sommes par 16 et par 32 valeurs, pour les formats K.
    sums: Vec<i16>,
    pairs: Vec<i16>,
}

impl Input {
    pub fn set(&mut self, ty: Ty, x: &[f32]) {
        match ty {
            Ty::F32 | Ty::F16 | Ty::BF16 => {
                self.f.clear();
                self.f.extend_from_slice(x);
            }
            _ => {
                let bs = if ty.is_k() { 256 } else { 32 };
                debug_assert_eq!(x.len() % bs, 0);
                self.q.resize(x.len(), 0);
                self.d.clear();
                self.sums.clear();
                for (b, q) in x.chunks_exact(bs).zip(self.q.chunks_exact_mut(bs)) {
                    // SAFETY: AVX2 vérifié au démarrage du moteur, tailles multiples de 32.
                    self.d.push(unsafe { quantize(b, q) });
                }
                self.pairs.clear();
                if ty.is_k() {
                    self.sums.extend(self.q.chunks_exact(16).map(|c| c.iter().map(|&v| v as i16).sum::<i16>()));
                    self.pairs.extend(self.sums.chunks_exact(2).map(|c| c[0] + c[1]));
                }
            }
        }
    }
}

#[target_feature(enable = "avx2,fma")]
unsafe fn quantize(x: &[f32], q: &mut [i8]) -> f32 {
    unsafe {
        let sign = _mm256_set1_ps(-0.0);
        let mut m = _mm256_setzero_ps();
        for c in x.chunks_exact(8) {
            m = _mm256_max_ps(m, _mm256_andnot_ps(sign, _mm256_loadu_ps(c.as_ptr())));
        }
        let mut t = [0f32; 8];
        _mm256_storeu_ps(t.as_mut_ptr(), m);
        let max = t.iter().fold(0f32, |a, &b| a.max(b));
        if max == 0.0 {
            q.fill(0);
            return 0.0;
        }
        let k = _mm256_set1_ps(127.0 / max);
        let perm = _mm256_setr_epi32(0, 4, 1, 5, 2, 6, 3, 7);
        for (c, o) in x.chunks_exact(32).zip(q.chunks_exact_mut(32)) {
            let g = |i: usize| _mm256_cvtps_epi32(_mm256_mul_ps(k, _mm256_loadu_ps(c.as_ptr().add(i))));
            let a = _mm256_packs_epi32(g(0), g(8));
            let b = _mm256_packs_epi32(g(16), g(24));
            let r = _mm256_permutevar8x32_epi32(_mm256_packs_epi16(a, b), perm);
            _mm256_storeu_si256(o.as_mut_ptr().cast(), r);
        }
        max / 127.0
    }
}

pub fn f16_to_f32(h: u16) -> f32 {
    let (s, e, m) = ((h as u32 & 0x8000) << 16, h as u32 >> 10 & 31, h as u32 & 1023);
    let bits = match (e, m) {
        (0, 0) => s,
        (0, _) => return f32::from_bits(s | 0x3f80_0000) * m as f32 * 2f32.powi(-24),
        (31, _) => s | 0x7f80_0000 | m << 13,
        _ => s | (e + 112) << 23 | m << 13,
    };
    f32::from_bits(bits)
}

#[inline(always)]
unsafe fn half(p: *const u8) -> f32 {
    unsafe { _mm_cvtss_f32(_mm_cvtph_ps(_mm_cvtsi32_si128(p.cast::<u16>().read_unaligned() as i32))) }
}

#[inline]
#[target_feature(enable = "avx2,fma")]
unsafe fn hsum(v: __m256) -> f32 {
    let q = _mm_add_ps(_mm256_castps256_ps128(v), _mm256_extractf128_ps(v, 1));
    let q = _mm_add_ps(q, _mm_movehl_ps(q, q));
    _mm_cvtss_f32(_mm_add_ss(q, _mm_shuffle_ps(q, q, 1)))
}

#[inline]
#[target_feature(enable = "avx2")]
unsafe fn load(p: *const u8) -> __m256i {
    unsafe { _mm256_loadu_si256(p.cast()) }
}

/// Deux échelles i16, une par moitié de 128 bits.
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn two(a: i32, b: i32) -> __m256i {
    _mm256_set_m128i(_mm_set1_epi16(b as i16), _mm_set1_epi16(a as i16))
}

/// 32 bits -> 32 octets valant 0 ou 0xFF.
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn spread(bits: u32) -> __m256i {
    let v = _mm256_shuffle_epi8(
        _mm256_set1_epi32(bits as i32),
        _mm256_setr_epi64x(0, 0x0101_0101_0101_0101, 0x0202_0202_0202_0202, 0x0303_0303_0303_0303),
    );
    let m = _mm256_set1_epi64x(0x8040_2010_0804_0201u64 as i64);
    _mm256_cmpeq_epi8(_mm256_and_si256(v, m), m)
}

/// Échelles 6 bits de Q4_K et Q5_K : (échelles, minimums).
#[inline(always)]
fn scales6(s: &[u8]) -> ([u8; 8], [u8; 8]) {
    let (mut a, mut m) = ([0; 8], [0; 8]);
    for j in 0..4 {
        a[j] = s[j] & 63;
        m[j] = s[j + 4] & 63;
        a[j + 4] = (s[j + 8] & 15) | (s[j] >> 6) << 4;
        m[j + 4] = (s[j + 8] >> 4) | (s[j + 4] >> 6) << 4;
    }
    (a, m)
}

/// Produit scalaire d'une ligne `w` au format `ty` avec l'entrée préparée.
/// # Safety
/// AVX2, FMA et F16C présents ; `w` contient `ty.row_bytes(n)` octets ; `x` préparé pour `ty`.
#[target_feature(enable = "avx2,fma,f16c")]
pub unsafe fn dot(ty: Ty, w: *const u8, x: &Input, n: usize) -> f32 {
    unsafe {
        match ty {
            Ty::F32 => dot_f32(w.cast(), x.f.as_ptr(), n),
            Ty::F16 => dot_f16(w.cast(), x.f.as_ptr(), n),
            Ty::BF16 => {
                let mut s = _mm256_setzero_ps();
                for i in (0..n / 8 * 8).step_by(8) {
                    let v = _mm256_slli_epi32(_mm256_cvtepu16_epi32(_mm_loadu_si128(w.add(i * 2).cast())), 16);
                    s = _mm256_fmadd_ps(_mm256_castsi256_ps(v), _mm256_loadu_ps(x.f.as_ptr().add(i)), s);
                }
                let mut r = hsum(s);
                for i in n / 8 * 8..n {
                    r += f32::from_bits((w.cast::<u16>().add(i).read_unaligned() as u32) << 16) * x.f[i];
                }
                r
            }
            Ty::Q4_0 | Ty::Q5_0 | Ty::Q8_0 => dot_n(ty, w, [x], n)[0],
            Ty::Q2_K => dot_q2k(w, x, n / 256),
            Ty::Q3_K => dot_q3k(w, x, n / 256),
            Ty::Q4_K | Ty::Q5_K | Ty::Q6_K => dot_n(ty, w, [x], n)[0],
        }
    }
}

/// # Safety
/// AVX2 et FMA présents, `n` valeurs lisibles des deux côtés.
#[target_feature(enable = "avx2,fma")]
pub unsafe fn dot_f32(a: *const f32, b: *const f32, n: usize) -> f32 {
    unsafe {
        let (mut s, mut t) = (_mm256_setzero_ps(), _mm256_setzero_ps());
        let mut i = 0;
        while i + 16 <= n {
            s = _mm256_fmadd_ps(_mm256_loadu_ps(a.add(i)), _mm256_loadu_ps(b.add(i)), s);
            t = _mm256_fmadd_ps(_mm256_loadu_ps(a.add(i + 8)), _mm256_loadu_ps(b.add(i + 8)), t);
            i += 16;
        }
        let mut r = hsum(_mm256_add_ps(s, t));
        while i < n {
            r += a.add(i).read_unaligned() * *b.add(i);
            i += 1;
        }
        r
    }
}

/// # Safety
/// AVX2, FMA et F16C présents, `n` valeurs lisibles des deux côtés.
#[target_feature(enable = "avx2,fma,f16c")]
pub unsafe fn dot_f16(a: *const u16, b: *const f32, n: usize) -> f32 {
    unsafe {
        let (mut s, mut t) = (_mm256_setzero_ps(), _mm256_setzero_ps());
        let mut i = 0;
        while i + 16 <= n {
            s = _mm256_fmadd_ps(_mm256_cvtph_ps(_mm_loadu_si128(a.add(i).cast())), _mm256_loadu_ps(b.add(i)), s);
            t = _mm256_fmadd_ps(_mm256_cvtph_ps(_mm_loadu_si128(a.add(i + 8).cast())), _mm256_loadu_ps(b.add(i + 8)), t);
            i += 16;
        }
        let mut r = hsum(_mm256_add_ps(s, t));
        while i < n {
            r += f16_to_f32(a.add(i).read_unaligned()) * *b.add(i);
            i += 1;
        }
        r
    }
}

/// `y += k * a`, avec `a` en demi-précision.
/// # Safety
/// AVX2, FMA et F16C présents, `y.len()` valeurs lisibles dans `a`.
#[target_feature(enable = "avx2,fma,f16c")]
pub unsafe fn axpy_f16(y: &mut [f32], k: f32, a: *const u16) {
    unsafe {
        let v = _mm256_set1_ps(k);
        let n = y.len();
        let p = y.as_mut_ptr();
        let mut i = 0;
        while i + 8 <= n {
            let r = _mm256_fmadd_ps(v, _mm256_cvtph_ps(_mm_loadu_si128(a.add(i).cast())), _mm256_loadu_ps(p.add(i)));
            _mm256_storeu_ps(p.add(i), r);
            i += 8;
        }
        while i < n {
            *p.add(i) += k * f16_to_f32(a.add(i).read_unaligned());
            i += 1;
        }
    }
}

/// # Safety
/// F16C présent.
#[target_feature(enable = "avx2,f16c")]
pub unsafe fn to_f16(x: &[f32], out: *mut u16) {
    unsafe {
        let mut i = 0;
        while i + 8 <= x.len() {
            _mm_storeu_si128(out.add(i).cast(), _mm256_cvtps_ph(_mm256_loadu_ps(x.as_ptr().add(i)), 0));
            i += 8;
        }
        while i < x.len() {
            let mut t = [0u16; 8];
            _mm_storeu_si128(t.as_mut_ptr().cast(), _mm256_cvtps_ph(_mm256_set1_ps(x[i]), 0));
            out.add(i).write_unaligned(t[0]);
            i += 1;
        }
    }
}

/// Blocs de 32 : `K` vaut 0 pour Q4_0, 5 pour Q5_0, 8 pour Q8_0.
#[target_feature(enable = "avx2,fma,f16c")]
unsafe fn dot_32<const N: usize, const K: u8>(mut w: *const u8, x: [&Input; N], nb: usize) -> [f32; N] {
    unsafe {
        let (low, one) = (_mm256_set1_epi8(15), _mm256_set1_epi16(1));
        let size = if K == 8 { 34 } else if K == 5 { 22 } else { 18 };
        let mut acc = [_mm256_setzero_ps(); N];
        for b in 0..nb {
            let q = if K == 8 {
                load(w.add(2))
            } else {
                let p = _mm_loadu_si128(w.add(size - 16).cast());
                let v = _mm256_and_si256(low, _mm256_set_m128i(_mm_srli_epi16(p, 4), p));
                if K == 5 {
                    // bit de poids fort absent : -16
                    let h = spread(w.add(2).cast::<u32>().read_unaligned());
                    _mm256_or_si256(v, _mm256_andnot_si256(h, _mm256_set1_epi8(0xF0u8 as i8)))
                } else {
                    _mm256_sub_epi8(v, _mm256_set1_epi8(8))
                }
            };
            let (abs, d) = (_mm256_sign_epi8(q, q), _mm256_cvtph_ps(_mm_set1_epi16(w.cast::<i16>().read_unaligned())));
            for c in 0..N {
                let a = load(x[c].q.as_ptr().add(b * 32).cast());
                let s = _mm256_madd_epi16(one, _mm256_maddubs_epi16(abs, _mm256_sign_epi8(a, q)));
                let k = _mm256_mul_ps(d, _mm256_broadcast_ss(x[c].d.get_unchecked(b)));
                acc[c] = _mm256_fmadd_ps(k, _mm256_cvtepi32_ps(s), acc[c]);
            }
            w = w.add(size);
        }
        let mut r = [0f32; N];
        for c in 0..N {
            r[c] = hsum(acc[c]);
        }
        r
    }
}

#[target_feature(enable = "avx2,fma,f16c")]
unsafe fn dot_q2k(mut w: *const u8, x: &Input, nb: usize) -> f32 {
    unsafe {
        let three = _mm256_set1_epi8(3);
        let mut acc = _mm256_setzero_ps();
        let mut mins = 0f32;
        for b in 0..nb {
            let sc = std::slice::from_raw_parts(w, 16);
            let sums = &x.sums[b * 16..b * 16 + 16];
            let m: i32 = (0..16).map(|j| (sc[j] >> 4) as i32 * sums[j] as i32).sum();
            mins += half(w.add(82)) * x.d[b] * m as f32;
            let a = x.q.as_ptr().add(b * 256).cast::<u8>();
            let mut s = _mm256_setzero_si256();
            for j in 0..2 {
                let v = load(w.add(16 + j * 32));
                let q = [v, _mm256_srli_epi16(v, 2), _mm256_srli_epi16(v, 4), _mm256_srli_epi16(v, 6)];
                for (k, q) in q.into_iter().enumerate() {
                    let g = j * 8 + k * 2;
                    let p = _mm256_maddubs_epi16(_mm256_and_si256(q, three), load(a.add(j * 128 + k * 32)));
                    s = _mm256_add_epi32(s, _mm256_madd_epi16(two((sc[g] & 15) as i32, (sc[g + 1] & 15) as i32), p));
                }
            }
            acc = _mm256_fmadd_ps(_mm256_set1_ps(half(w.add(80)) * x.d[b]), _mm256_cvtepi32_ps(s), acc);
            w = w.add(84);
        }
        hsum(acc) - mins
    }
}

#[inline(always)]
fn scales_q3(s: &[u8]) -> [i32; 16] {
    std::array::from_fn(|j| {
        let l = if j < 8 { s[j] & 15 } else { s[j - 8] >> 4 };
        let h = s[8 + j % 4] >> (2 * (j / 4)) & 3;
        (l | h << 4) as i32 - 32
    })
}

#[target_feature(enable = "avx2,fma,f16c")]
unsafe fn dot_q3k(mut w: *const u8, x: &Input, nb: usize) -> f32 {
    unsafe {
        let three = _mm256_set1_epi8(3);
        let mut acc = _mm256_setzero_ps();
        for b in 0..nb {
            let sc = scales_q3(std::slice::from_raw_parts(w.add(96), 12));
            let sums = &x.sums[b * 16..b * 16 + 16];
            let m: i32 = (0..16).map(|j| sc[j] * sums[j] as i32).sum();
            let hm = load(w);
            let a = x.q.as_ptr().add(b * 256).cast::<u8>();
            let mut s = _mm256_setzero_si256();
            for j in 0..2 {
                let v = load(w.add(32 + j * 32));
                let q = [v, _mm256_srli_epi16(v, 2), _mm256_srli_epi16(v, 4), _mm256_srli_epi16(v, 6)];
                for (k, q) in q.into_iter().enumerate() {
                    let (g, bit) = (j * 8 + k * 2, _mm256_set1_epi8((1u8 << (j * 4 + k)) as i8));
                    let h = _mm256_and_si256(_mm256_cmpeq_epi8(_mm256_and_si256(hm, bit), bit), _mm256_set1_epi8(4));
                    let q = _mm256_or_si256(_mm256_and_si256(q, three), h);
                    let p = _mm256_maddubs_epi16(q, load(a.add(j * 128 + k * 32)));
                    s = _mm256_add_epi32(s, _mm256_madd_epi16(two(sc[g], sc[g + 1]), p));
                }
            }
            let mut t = [0i32; 8];
            _mm256_storeu_si256(t.as_mut_ptr().cast(), s);
            let v = t.iter().sum::<i32>() - 4 * m;
            acc = _mm256_add_ps(acc, _mm256_set_ps(0., 0., 0., 0., 0., 0., 0., half(w.add(108)) * x.d[b] * v as f32));
            w = w.add(110);
        }
        hsum(acc)
    }
}

/// Ébauche : 80 octets pour 256 valeurs, `d, dmin, 12 octets d'échelles, 64 octets de bits forts`.
/// Un bloc Q4_K se coupe exactement en une ébauche et un détail de 64 octets (bits faibles).
pub const SKETCH: usize = 80;
pub const DETAIL: usize = 64;

/// Coupe un bloc Q4_K de 144 octets.
pub fn split_q4k(b: &[u8], sketch: &mut [u8], detail: &mut [u8]) {
    sketch[..16].copy_from_slice(&b[..16]);
    let (hi, qs) = (&mut sketch[16..80], &b[16..144]);
    hi.fill(0);
    detail.fill(0);
    for i in 0..256 {
        let (c, r) = (i / 64, i % 64);
        let q = if r < 32 { qs[c * 32 + r] & 15 } else { qs[c * 32 + r - 32] >> 4 };
        let (at, sh) = (i / 128 * 32 + i % 32, i % 128 / 32 * 2);
        hi[at] |= (q >> 2) << sh;
        detail[at] |= (q & 3) << sh;
    }
}

/// Ébauche de 256 valeurs quelconques : 4 niveaux par groupe de 32, au pas optimal d'une loi normale.
pub fn sketch_of(x: &[f32], out: &mut [u8]) {
    let mut step = [0f32; 8];
    let mut low = [0f32; 8];
    for (j, g) in x.chunks_exact(32).enumerate() {
        let mean = g.iter().sum::<f32>() / 32.0;
        let sd = (g.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / 32.0).sqrt();
        step[j] = sd * 0.996 / 4.0;
        // valeur = 4·pas·(h + 0,375) - minimum ; les 4 niveaux sont centrés sur la moyenne
        low[j] = (step[j] * 7.5 - mean).max(0.0);
    }
    let unit = |v: &[f32; 8]| v.iter().fold(0f32, |a, &b| a.max(b)) / 63.0;
    let (d, m) = (half_up(unit(&step)), half_up(unit(&low)));
    out.fill(0);
    out[..2].copy_from_slice(&d.0.to_le_bytes());
    out[2..4].copy_from_slice(&m.0.to_le_bytes());
    let q = |v: f32, u: f32| if u > 0.0 { (v / u).round().clamp(0.0, 63.0) as u8 } else { 0 };
    let (sc, mn): ([u8; 8], [u8; 8]) = (std::array::from_fn(|j| q(step[j], d.1)), std::array::from_fn(|j| q(low[j], m.1)));
    for j in 0..4 {
        out[4 + j] = sc[j] | (sc[j + 4] >> 4) << 6;
        out[8 + j] = mn[j] | (mn[j + 4] >> 4) << 6;
        out[12 + j] = (sc[j + 4] & 15) | (mn[j + 4] & 15) << 4;
    }
    for (i, v) in x.iter().enumerate() {
        let (a, b) = (d.1 * sc[i / 32] as f32 * 4.0, m.1 * mn[i / 32] as f32);
        let h = if a > 0.0 { ((v + b) / a - 0.375).round().clamp(0.0, 3.0) as u8 } else { 0 };
        out[16 + i / 128 * 32 + i % 32] |= h << (i % 128 / 32 * 2);
    }
}

fn half_up(v: f32) -> (u16, f32) {
    let mut h = [0u16];
    // SAFETY: F16C vérifié avant la préparation d'un modèle.
    unsafe { to_f16(&[v], h.as_mut_ptr()) };
    (h[0], f16_to_f32(h[0]))
}

/// Échelles et minimums 6 bits, en i16 : (échelles répétées dans les deux moitiés, minimums).
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn scales_vec(p: *const u8) -> (__m256i, __m128i) {
    unsafe {
        let p = p.cast::<u32>();
        let (a, b, c) = (p.read_unaligned(), p.add(1).read_unaligned(), p.add(2).read_unaligned());
        let (m6, m4, m2) = (0x3f3f_3f3fu32, 0x0f0f_0f0fu32, 0x0303_0303u32);
        let v = _mm_setr_epi32(
            (a & m6) as i32,
            (c & m4 | (a >> 6 & m2) << 4) as i32,
            (b & m6) as i32,
            (c >> 4 & m4 | (b >> 6 & m2) << 4) as i32,
        );
        let v = _mm256_cvtepu8_epi16(v);
        (_mm256_permute2x128_si256(v, v, 0), _mm256_extracti128_si256(v, 1))
    }
}

/// Copie l'échelle numéro `k` dans les 16 cases.
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn pick_scale(sc: __m256i, k: usize) -> __m256i {
    _mm256_shuffle_epi8(sc, _mm256_set1_epi16((2 * k as i16) | (2 * k as i16 + 1) << 8))
}

#[inline]
#[target_feature(enable = "avx2,fma")]
unsafe fn hsum4(q: __m128) -> f32 {
    let q = _mm_add_ps(q, _mm_movehl_ps(q, q));
    _mm_cvtss_f32(_mm_add_ss(q, _mm_shuffle_ps(q, q, 1)))
}

/// Une ligne contre `N` vecteurs : les poids ne sont décodés qu'une fois.
#[target_feature(enable = "avx2,fma,f16c")]
unsafe fn dot_q45k<const N: usize, const FIVE: bool>(mut w: *const u8, x: [&Input; N], nb: usize) -> [f32; N] {
    unsafe {
        let low = _mm256_set1_epi8(15);
        let mut acc = [_mm256_setzero_ps(); N];
        let mut mins = [_mm_setzero_ps(); N];
        for b in 0..nb {
            let (sc, mn) = scales_vec(w.add(4));
            let (d, dm) = (half(w), half(w.add(2)));
            let qs = w.add(if FIVE { 48 } else { 16 });
            let hb = if FIVE { load(w.add(16)) } else { _mm256_setzero_si256() };
            let mut s = [_mm256_setzero_si256(); N];
            for j in 0..4 {
                let v = load(qs.add(j * 32));
                let (mut l, mut h) = (_mm256_and_si256(v, low), _mm256_and_si256(_mm256_srli_epi16(v, 4), low));
                if FIVE {
                    let bit = |k: usize| {
                        let m = _mm256_set1_epi8((1u8 << k) as i8);
                        _mm256_and_si256(_mm256_cmpeq_epi8(_mm256_and_si256(hb, m), m), _mm256_set1_epi8(16))
                    };
                    l = _mm256_or_si256(l, bit(j * 2));
                    h = _mm256_or_si256(h, bit(j * 2 + 1));
                }
                let (sl, sh) = (pick_scale(sc, j * 2), pick_scale(sc, j * 2 + 1));
                for c in 0..N {
                    let a = x[c].q.as_ptr().add(b * 256 + j * 64).cast::<u8>();
                    let pl = _mm256_madd_epi16(sl, _mm256_maddubs_epi16(l, load(a)));
                    let ph = _mm256_madd_epi16(sh, _mm256_maddubs_epi16(h, load(a.add(32))));
                    s[c] = _mm256_add_epi32(s[c], _mm256_add_epi32(pl, ph));
                }
            }
            for c in 0..N {
                let k = *x[c].d.get_unchecked(b);
                let m = _mm_madd_epi16(mn, _mm_loadu_si128(x[c].pairs.as_ptr().add(b * 8).cast()));
                mins[c] = _mm_fmadd_ps(_mm_set1_ps(dm * k), _mm_cvtepi32_ps(m), mins[c]);
                acc[c] = _mm256_fmadd_ps(_mm256_set1_ps(d * k), _mm256_cvtepi32_ps(s[c]), acc[c]);
            }
            w = w.add(if FIVE { 176 } else { 144 });
        }
        let mut r = [0f32; N];
        for c in 0..N {
            r[c] = hsum(acc[c]) - hsum4(mins[c]);
        }
        r
    }
}

#[target_feature(enable = "avx2,fma,f16c")]
unsafe fn dot_q6k<const N: usize>(mut w: *const u8, x: [&Input; N], nb: usize) -> [f32; N] {
    unsafe {
        let (low, three) = (_mm256_set1_epi8(15), _mm256_set1_epi8(3));
        // répète l'échelle 2k dans la moitié basse et 2k+1 dans la haute
        let shuf = _mm256_set_m128i(_mm_set1_epi16(0x0302), _mm_set1_epi16(0x0100));
        let mut acc = [_mm256_setzero_ps(); N];
        for b in 0..nb {
            let sc = _mm256_cvtepi8_epi16(_mm_loadu_si128(w.add(192).cast()));
            let d = half(w.add(208));
            let mut s = [_mm256_setzero_si256(); N];
            for c in 0..N {
                let m = _mm256_madd_epi16(sc, load(x[c].sums.as_ptr().add(b * 16).cast()));
                s[c] = _mm256_sub_epi32(s[c], _mm256_slli_epi32(m, 5));
            }
            for j in 0..2 {
                let (l0, l1, h) = (load(w.add(j * 64)), load(w.add(j * 64 + 32)), load(w.add(128 + j * 32)));
                let hi = |v: __m256i| _mm256_slli_epi16(_mm256_and_si256(v, three), 4);
                let q = [
                    _mm256_or_si256(_mm256_and_si256(l0, low), hi(h)),
                    _mm256_or_si256(_mm256_and_si256(l1, low), hi(_mm256_srli_epi16(h, 2))),
                    _mm256_or_si256(_mm256_and_si256(_mm256_srli_epi16(l0, 4), low), hi(_mm256_srli_epi16(h, 4))),
                    _mm256_or_si256(_mm256_and_si256(_mm256_srli_epi16(l1, 4), low), hi(_mm256_srli_epi16(h, 6))),
                ];
                let half = if j == 0 { _mm256_permute2x128_si256(sc, sc, 0x00) } else { _mm256_permute2x128_si256(sc, sc, 0x11) };
                for (k, q) in q.into_iter().enumerate() {
                    let sv = _mm256_shuffle_epi8(half, _mm256_add_epi8(shuf, _mm256_set1_epi8(4 * k as i8)));
                    for c in 0..N {
                        let a = x[c].q.as_ptr().add(b * 256 + j * 128 + k * 32).cast::<u8>();
                        s[c] = _mm256_add_epi32(s[c], _mm256_madd_epi16(sv, _mm256_maddubs_epi16(q, load(a))));
                    }
                }
            }
            for c in 0..N {
                acc[c] = _mm256_fmadd_ps(_mm256_set1_ps(d * *x[c].d.get_unchecked(b)), _mm256_cvtepi32_ps(s[c]), acc[c]);
            }
            w = w.add(210);
        }
        let mut r = [0f32; N];
        for c in 0..N {
            r[c] = hsum(acc[c]);
        }
        r
    }
}

/// Une ligne contre plusieurs vecteurs.
/// # Safety
/// Comme [`dot`], pour chaque vecteur.
#[inline]
#[target_feature(enable = "avx2,fma,f16c")]
pub unsafe fn dot_n<const N: usize>(ty: Ty, w: *const u8, x: [&Input; N], n: usize) -> [f32; N] {
    unsafe {
        match ty {
            Ty::Q4_K => dot_q45k::<N, false>(w, x, n / 256),
            Ty::Q5_K => dot_q45k::<N, true>(w, x, n / 256),
            Ty::Q6_K => dot_q6k(w, x, n / 256),
            Ty::Q4_0 => dot_32::<N, 0>(w, x, n / 32),
            Ty::Q5_0 => dot_32::<N, 5>(w, x, n / 32),
            Ty::Q8_0 => dot_32::<N, 8>(w, x, n / 32),
            _ => x.map(|x| dot(ty, w, x, n)),
        }
    }
}

/// Produit avec un expert en deux couches ; `detail` nul : l'ébauche seule.
/// # Safety
/// AVX2, FMA, F16C ; `n / 256` blocs lisibles dans chaque couche ; `x` préparés pour un format K.
#[target_feature(enable = "avx2,fma,f16c")]
pub unsafe fn dot_layers<const N: usize>(w: *const u8, detail: *const u8, x: [&Input; N], n: usize) -> [f32; N] {
    unsafe { if detail.is_null() { layers::<N, false>(w, w, x, n) } else { layers::<N, true>(w, detail, x, n) } }
}

#[target_feature(enable = "avx2,fma,f16c")]
unsafe fn layers<const N: usize, const FULL: bool>(mut w: *const u8, mut detail: *const u8, x: [&Input; N], n: usize) -> [f32; N] {
    unsafe {
        let three = _mm256_set1_epi8(3);
        let mut acc = [_mm256_setzero_ps(); N];
        let mut rest = [_mm_setzero_ps(); N];
        for b in 0..n / 256 {
            let (sc, mn) = scales_vec(w.add(4));
            let (d, dm) = (half(w), half(w.add(2)));
            let mut s = [_mm256_setzero_si256(); N];
            for j in 0..2 {
                let h = load(w.add(16 + j * 32));
                let l = if FULL { load(detail.add(j * 32)) } else { h };
                macro_rules! part {
                    ($k:expr, $sh:expr) => {{
                        let mut q = _mm256_and_si256(_mm256_srli_epi16::<$sh>(h), three);
                        if FULL {
                            q = _mm256_or_si256(_mm256_slli_epi16::<2>(q), _mm256_and_si256(_mm256_srli_epi16::<$sh>(l), three));
                        }
                        let sv = pick_scale(sc, j * 4 + $k);
                        for c in 0..N {
                            let a = x[c].q.as_ptr().add(b * 256 + j * 128 + $k * 32).cast::<u8>();
                            s[c] = _mm256_add_epi32(s[c], _mm256_madd_epi16(sv, _mm256_maddubs_epi16(q, load(a))));
                        }
                    }};
                }
                part!(0, 0);
                part!(1, 2);
                part!(2, 4);
                part!(3, 6);
            }
            for c in 0..N {
                let k = *x[c].d.get_unchecked(b);
                let sums = _mm_loadu_si128(x[c].pairs.as_ptr().add(b * 8).cast());
                rest[c] = _mm_fnmadd_ps(_mm_set1_ps(dm * k), _mm_cvtepi32_ps(_mm_madd_epi16(mn, sums)), rest[c]);
                let mut u = d * k;
                if !FULL {
                    // milieu de l'intervalle caché par le détail absent
                    let m = _mm_madd_epi16(_mm256_castsi256_si128(sc), sums);
                    rest[c] = _mm_fmadd_ps(_mm_set1_ps(u * 1.5), _mm_cvtepi32_ps(m), rest[c]);
                    u *= 4.0;
                }
                acc[c] = _mm256_fmadd_ps(_mm256_set1_ps(u), _mm256_cvtepi32_ps(s[c]), acc[c]);
            }
            w = w.add(SKETCH);
            detail = detail.add(DETAIL);
        }
        let mut r = [0f32; N];
        for c in 0..N {
            r[c] = hsum(acc[c]) + hsum4(rest[c]);
        }
        r
    }
}

/// Décode une ligne en flottants : plongements, et référence des tests.
pub fn decode(ty: Ty, w: &[u8], out: &mut [f32]) {
    let h = |b: &[u8], i: usize| f16_to_f32(u16::from_le_bytes([b[i], b[i + 1]]));
    let (v, size) = ty.block();
    for (b, o) in w.chunks_exact(size).zip(out.chunks_exact_mut(v)) {
        match ty {
            Ty::F32 => o[0] = f32::from_le_bytes(b.try_into().unwrap()),
            Ty::F16 => o[0] = h(b, 0),
            Ty::BF16 => o[0] = f32::from_bits((u16::from_le_bytes([b[0], b[1]]) as u32) << 16),
            Ty::Q8_0 => (0..32).for_each(|i| o[i] = h(b, 0) * b[2 + i] as i8 as f32),
            Ty::Q4_0 | Ty::Q5_0 => {
                let (d, q) = (h(b, 0), &b[size - 16..]);
                let bits = if ty == Ty::Q5_0 { u32::from_le_bytes(b[2..6].try_into().unwrap()) } else { 0 };
                for i in 0..32 {
                    let n = if i < 16 { q[i] & 15 } else { q[i - 16] >> 4 } as i32;
                    let n = if ty == Ty::Q5_0 { n + ((bits >> i & 1) << 4) as i32 - 16 } else { n - 8 };
                    o[i] = d * n as f32;
                }
            }
            Ty::Q4_K | Ty::Q5_K => {
                let (sc, mn) = scales6(&b[4..16]);
                let (d, dm) = (h(b, 0), h(b, 2));
                let q = &b[if ty == Ty::Q5_K { 48 } else { 16 }..];
                for i in 0..256 {
                    let (c, r) = (i / 64, i % 64);
                    let n = if r < 32 { q[c * 32 + r] & 15 } else { q[c * 32 + r - 32] >> 4 };
                    let e = if ty == Ty::Q5_K { (b[16 + r % 32] >> (c * 2 + r / 32) & 1) << 4 } else { 0 };
                    o[i] = d * sc[i / 32] as f32 * (n | e) as f32 - dm * mn[i / 32] as f32;
                }
            }
            Ty::Q6_K | Ty::Q2_K | Ty::Q3_K => {
                let q3 = scales_q3(if ty == Ty::Q3_K { &b[96..108] } else { &[0; 12] });
                for i in 0..256 {
                    let (j, k, l) = (i / 128, i % 128 / 32, i % 32);
                    o[i] = match ty {
                        Ty::Q6_K => {
                            let n = b[j * 64 + (k % 2) * 32 + l] >> (k / 2 * 4) & 15 | (b[128 + j * 32 + l] >> (k * 2) & 3) << 4;
                            h(b, 208) * b[192 + i / 16] as i8 as f32 * (n as f32 - 32.0)
                        }
                        Ty::Q2_K => {
                            let (n, s) = (b[16 + j * 32 + l] >> (k * 2) & 3, b[i / 16]);
                            h(b, 80) * (s & 15) as f32 * n as f32 - h(b, 82) * (s >> 4) as f32
                        }
                        _ => {
                            let n = (b[32 + j * 32 + l] >> (k * 2) & 3) as i32 - if b[l] >> (i / 32) & 1 == 1 { 0 } else { 4 };
                            h(b, 108) * q3[i / 16] as f32 * n as f32
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Des blocs au hasard : le produit rapide doit égaler le décodage exact, à l'arrondi de l'entrée près.
    #[test]
    fn fast_products_match_the_reference() {
        let mut s = 0x1234_5678_9abc_def1u64;
        let mut rnd = move || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s
        };
        for ty in [Ty::F32, Ty::F16, Ty::BF16, Ty::Q4_0, Ty::Q5_0, Ty::Q8_0, Ty::Q2_K, Ty::Q3_K, Ty::Q4_K, Ty::Q5_K, Ty::Q6_K] {
            let n = 768;
            let (v, size) = ty.block();
            let mut w: Vec<u8> = (0..ty.row_bytes(n)).map(|_| rnd() as u8).collect();
            for b in w.chunks_exact_mut(size) {
                // échelles raisonnables : 0,01 en demi-précision
                let mut half = |i: usize| b[i..i + 2].copy_from_slice(&0x211Eu16.to_le_bytes());
                match ty {
                    Ty::F16 => half(0),
                    Ty::BF16 => b.copy_from_slice(&0x3c23u16.to_le_bytes()),
                    Ty::F32 => b.copy_from_slice(&0.01f32.to_le_bytes()),
                    Ty::Q4_K | Ty::Q5_K => (half(0), half(2)).0,
                    Ty::Q2_K => (half(80), half(82)).0,
                    Ty::Q3_K => half(108),
                    Ty::Q6_K => half(208),
                    _ => half(0),
                }
            }
            // entrée déjà sur la grille i8, avec un maximum de 127 par bloc : aucune erreur d'arrondi
            let x: Vec<f32> = (0..n).map(|i| if i % 32 == 0 { 127.0 } else { (rnd() % 255) as f32 - 127.0 }).collect();
            let mut f = vec![0f32; n];
            decode(ty, &w, &mut f);
            let want: f64 = f.iter().zip(&x).map(|(a, b)| *a as f64 * *b as f64).sum();
            let mut q = Input::default();
            q.set(ty, &x);
            let got = unsafe { dot(ty, w.as_ptr(), &q, n) } as f64;
            assert!((got - want).abs() <= 1e-3 * want.abs().max(100.0), "{ty:?} ({v}) : {got} au lieu de {want}");
        }
    }

    #[test]
    fn two_layers_rebuild_the_expert_exactly() {
        let mut s = 7u32;
        let mut rnd = move || {
            s = s.wrapping_mul(1664525).wrapping_add(1013904223);
            s >> 16
        };
        let mut w: Vec<u8> = (0..144 * 3).map(|_| rnd() as u8).collect();
        for b in w.chunks_exact_mut(144) {
            b[..2].copy_from_slice(&0x211Eu16.to_le_bytes());
            b[2..4].copy_from_slice(&0x2A00u16.to_le_bytes());
        }
        let x: Vec<f32> = (0..768).map(|i| if i % 32 == 0 { 127.0 } else { (rnd() % 255) as f32 - 127.0 }).collect();
        let (mut h, mut l) = (vec![0; SKETCH * 3], vec![0; DETAIL * 3]);
        for i in 0..3 {
            split_q4k(&w[i * 144..][..144], &mut h[i * SKETCH..][..SKETCH], &mut l[i * DETAIL..][..DETAIL]);
        }
        let mut q = Input::default();
        q.set(Ty::Q4_K, &x);
        let (a, b) = unsafe { (dot(Ty::Q4_K, w.as_ptr(), &q, 768), dot_layers(h.as_ptr(), l.as_ptr(), [&q], 768)[0]) };
        assert!((a - b).abs() <= a.abs() * 1e-6, "{a} et {b}");
    }

    #[test]
    fn a_sketch_keeps_the_shape_of_the_weights() {
        // somme de 12 tirages : à peu près une loi normale
        let mut s = 99u32;
        let mut rnd = move || {
            s = s.wrapping_mul(1664525).wrapping_add(1013904223);
            (s >> 16) as f32 / 65536.0
        };
        let x: Vec<f32> = (0..256).map(|_| ((0..12).map(|_| rnd()).sum::<f32>() - 6.0) * 0.02 + 0.001).collect();
        let mut b = vec![0; SKETCH];
        sketch_of(&x, &mut b);
        // chaque valeur retrouvée par un produit avec un vecteur unité
        let mut err = 0.0;
        for i in 0..256 {
            let mut e = vec![0f32; 256];
            e[i] = 1.0;
            let mut q = Input::default();
            q.set(Ty::Q4_K, &e);
            let v = unsafe { dot_layers(b.as_ptr(), std::ptr::null(), [&q], 256)[0] };
            err += (v - x[i]).powi(2);
        }
        let rel = (err / x.iter().map(|v| v * v).sum::<f32>()).sqrt();
        assert!(rel < 0.42, "erreur relative {rel}");
    }

    #[test]
    fn half_floats() {
        for (h, f) in [(0x3c00, 1.0), (0xc000, -2.0), (0x7bff, 65504.0), (1, 5.960_464_5e-8), (0, 0.0)] {
            assert_eq!(f16_to_f32(h), f);
        }
    }
}
