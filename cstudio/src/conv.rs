//! Convolutions d'images, canaux à la suite pour chaque point : (image, ligne, colonne, canal).
//!
//! Les filtres 3 × 3 passent par la méthode de Winograd : chaque carré de 4 × 4 points devient 36 valeurs par canal,
//! le filtre aussi, et le résultat ne demande que 36 multiplications au lieu de 144. Les poids restent en demi-précision
//! et ne sont transformés que par petits paquets, au moment de servir.

use crate::gemm::{self, KC, NR, Right, block, block_on, ready_at, ready_len};
use crate::layers::{Linear, Weights};
use crate::math;
use crate::pool::{Out, Pool};
use crate::quant::{Ty, to_f16};
use std::cell::RefCell;

/// `n` images de `h` × `w` points et `c` canaux.
#[derive(Clone, Default)]
pub(crate) struct Map {
    pub n: usize,
    pub h: usize,
    pub w: usize,
    pub c: usize,
    pub d: Vec<f32>,
}
impl Map {
    pub fn points(&self) -> usize {
        self.h * self.w
    }
}

/// Tampons rendus après usage : Windows met longtemps à fournir de la mémoire neuve.
#[derive(Default)]
pub(crate) struct Pile(RefCell<Vec<Vec<f32>>>);
impl Pile {
    /// Un tampon de `n` cases au contenu quelconque.
    pub fn take(&self, n: usize) -> Vec<f32> {
        let mut p = self.0.borrow_mut();
        let best = (0..p.len()).filter(|i| p[*i].capacity() >= n).min_by_key(|i| p[*i].capacity());
        let mut v = best.map(|i| p.swap_remove(i)).unwrap_or_default();
        v.resize(n, 0.0);
        v
    }
    pub fn map(&self, n: usize, h: usize, w: usize, c: usize) -> Map {
        Map { n, h, w, c, d: self.take(n * h * w * c) }
    }
    pub fn give(&self, v: Vec<f32>) {
        let mut p = self.0.borrow_mut();
        p.push(v);
        if p.len() > 12 {
            let i = (0..p.len()).min_by_key(|i| p[*i].capacity()).unwrap_or(0);
            p.swap_remove(i);
        }
    }
}

type V = [f32; 8];
#[inline(always)]
fn add(a: V, b: V) -> V {
    std::array::from_fn(|i| a[i] + b[i])
}
#[inline(always)]
fn sub(a: V, b: V) -> V {
    std::array::from_fn(|i| a[i] - b[i])
}
#[inline(always)]
fn times(a: V, k: f32) -> V {
    std::array::from_fn(|i| a[i] * k)
}

/// Six points d'une ligne vers le domaine de Winograd.
#[inline(always)]
fn there(d: [V; 6]) -> [V; 6] {
    let (a, b) = (sub(d[4], times(d[2], 4.0)), sub(d[3], times(d[1], 4.0)));
    let (c, e) = (sub(d[4], d[2]), times(sub(d[3], d[1]), 2.0));
    [
        add(sub(times(d[0], 4.0), times(d[2], 5.0)), d[4]),
        add(a, b),
        sub(a, b),
        add(c, e),
        sub(c, e),
        add(sub(times(d[1], 4.0), times(d[3], 5.0)), d[5]),
    ]
}
/// Et le retour, vers quatre points.
#[inline(always)]
fn back(m: [V; 6]) -> [V; 4] {
    let (p, q, r, s) = (add(m[1], m[2]), sub(m[1], m[2]), add(m[3], m[4]), sub(m[3], m[4]));
    [add(add(m[0], p), r), add(q, times(s, 2.0)), add(p, times(r, 4.0)), add(add(q, times(s, 8.0)), m[5])]
}
/// Trois poids d'une ligne du filtre.
#[inline(always)]
fn spread(g: [V; 3]) -> [V; 6] {
    let (a, b) = (add(times(g[0], 1.0 / 24.0), times(g[2], 1.0 / 6.0)), times(g[1], 1.0 / 12.0));
    let (c, d) = (times(add(g[0], g[2]), -1.0 / 6.0), times(g[1], 1.0 / 6.0));
    [times(g[0], 0.25), sub(c, d), add(c, d), add(a, b), sub(a, b), g[2]]
}

#[inline(always)]
fn load(x: &[f32]) -> V {
    match x.first_chunk() {
        Some(v) => *v,
        None => std::array::from_fn(|i| x.get(i).copied().unwrap_or(0.0)),
    }
}

/// Convolution 3 × 3, un point sur un, bord de zéros.
pub(crate) struct Conv {
    pub ins: usize,
    pub outs: usize,
    /// Par paquets de seize sorties : entrée, place dans le filtre, sortie. En demi-précision.
    w: Vec<u16>,
    bias: Vec<f32>,
}

// Zones de travail d'un fil : poids transformés, entrées, sorties.
thread_local!(static ROOM: RefCell<[Vec<f32>; 3]> = const { RefCell::new([const { Vec::new() }; 3]) });

/// Octets de poids transformés qui tiennent dans le cache partagé.
const FIT: usize = 6 << 20;

impl Conv {
    pub fn open(f: &Weights, k: &str, ins: usize, outs: usize, pool: &Pool) -> Result<Conv, String> {
        let (ty, b) = f.raw(&format!("{k}.weight"), &[3, 3, ins, outs], 0..3 * ins * outs)?;
        let flat: Vec<u16> = match ty {
            Ty::F16 => b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect(),
            Ty::F32 => {
                let v: Vec<f32> = b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
                let mut o = vec![0u16; v.len()];
                // SAFETY: même longueur ; AVX2 et F16C vérifiés au chargement.
                unsafe { to_f16(&v, o.as_mut_ptr()) };
                o
            }
            _ => return Err(format!("{} : {k} a un format inattendu.", f.name)),
        };
        Ok(Conv::new(&flat, bias(f, k, outs)?, ins, pool))
    }

    /// `flat` : sortie, entrée, ligne, colonne.
    fn new(flat: &[u16], bias: Vec<f32>, ins: usize, pool: &Pool) -> Conv {
        let (outs, each) = (bias.len(), ins * 9 * NR);
        let mut w = vec![0u16; outs.div_ceil(NR) * each];
        let o = Out(w.as_mut_ptr());
        pool.run(outs.div_ceil(NR), |p| {
            // SAFETY: un paquet par tâche.
            let w = unsafe { o.slice(p * each, each) };
            for r in p * NR..(p * NR + NR).min(outs) {
                for (i, v) in flat[r * ins * 9..][..ins * 9].iter().enumerate() {
                    w[i * NR + r % NR] = *v;
                }
            }
        });
        Conv { ins, outs, w, bias }
    }

    /// Transforme les poids du paquet `p` pour les entrées `from..from + many`, rangés comme le veut le produit.
    /// `at(entrée)` donne la place de ses seize valeurs, et `next` l'écart entre deux des 36 matrices.
    #[cfg_attr(target_arch = "x86_64", target_feature(enable = "avx2,fma,f16c"))]
    unsafe fn turn(&self, p: usize, from: usize, many: usize, next: usize, at: impl Fn(usize) -> usize, out: Out<f32>) {
        for k in 0..many {
            let g = &self.w[(p * self.ins + from + k) * 9 * NR..][..9 * NR];
            for half in [0, 8] {
                let g: [[V; 3]; 3] = std::array::from_fn(|y| std::array::from_fn(|x| widen(&g[(y * 3 + x) * NR + half..])));
                let a = g.map(|r| spread(r));
                for x in 0..6 {
                    for (y, v) in spread([a[0][x], a[1][x], a[2][x]]).into_iter().enumerate() {
                        // SAFETY: place promise par l'appelant.
                        unsafe { *(out.at((y * 6 + x) * next + at(k) + half) as *mut V) = v };
                    }
                }
            }
        }
    }

    /// Les 36 valeurs de chaque canal pour un carré. `wide` : canaux arrondis à huit.
    #[cfg_attr(target_arch = "x86_64", target_feature(enable = "avx2,fma"))]
    unsafe fn enter(x: &Map, tile: usize, wide: usize, out: &mut [f32]) {
        let (n, y, l) = place(x.h, x.w, tile);
        let img = &x.d[n * x.points() * x.c..][..x.points() * x.c];
        for c in (0..x.c).step_by(8) {
            let rows: [[V; 6]; 6] = std::array::from_fn(|i| {
                let row: [V; 6] = std::array::from_fn(|j| {
                    let (y, l) = (y * 4 + i, l * 4 + j);
                    if y == 0 || l == 0 || y > x.h || l > x.w { [0.0; 8] } else { load(&img[((y - 1) * x.w + l - 1) * x.c + c..][..(x.c - c).min(8)]) }
                });
                there(row)
            });
            for j in 0..6 {
                for (i, v) in there(std::array::from_fn(|i| rows[i][j])).into_iter().enumerate() {
                    out[(i * 6 + j) * wide + c..][..8].copy_from_slice(&v);
                }
            }
        }
    }

    /// Le retour : seize points par carré, pour les canaux `from..from + many`.
    #[cfg_attr(target_arch = "x86_64", target_feature(enable = "avx2,fma"))]
    #[allow(clippy::too_many_arguments)]
    unsafe fn leave(&self, m: &[f32], wide: usize, from: usize, many: usize, (h, w): (usize, usize), tile: usize, out: Out<f32>) {
        let (n, y, l) = place(h, w, tile);
        for c in (0..many).step_by(8) {
            let bias = load(&self.bias[from + c..][..(many - c).min(8)]);
            let rows: [[V; 4]; 6] = std::array::from_fn(|i| back(std::array::from_fn(|j| load(&m[(i * 6 + j) * wide + c..][..8]))));
            for j in 0..4.min(w - l * 4) {
                for (i, v) in back(std::array::from_fn(|i| rows[i][j])).into_iter().enumerate().take(h - y * 4) {
                    let v = add(v, bias);
                    let at = (((n * h + y * 4 + i) * w) + l * 4 + j) * self.outs + from + c;
                    let some = (many - c).min(8);
                    // SAFETY: un point de l'image et des canaux que seule cette tâche écrit.
                    unsafe { if some == 8 { *(out.at(at) as *mut V) = v } else { out.slice(at, some).copy_from_slice(&v[..some]) } }
                }
            }
        }
    }

    pub fn run(&self, pool: &Pool, pile: &Pile, x: &Map) -> Map {
        assert_eq!(x.c, self.ins, "canaux incohérents");
        let mut out = pile.map(x.n, x.h, x.w, self.outs);
        let o = Out(out.d.as_mut_ptr());
        let tiles = x.n * x.h.div_ceil(4) * x.w.div_ceil(4);
        let (size, wi) = ((x.h, x.w), self.ins.next_multiple_of(8));
        let len = ready_len(self.ins, self.outs);
        let heavy = len * 36 * 4 > FIT;
        if !heavy || tiles >= 400 {
            // Peu de poids : tous d'un coup, puis chaque fil prend une suite de carrés.
            let mut w = pile.take(len * 36);
            let wp = Out(w.as_mut_ptr());
            // SAFETY: chaque paquet a ses places dans les 36 matrices ; AVX2 vérifié au chargement.
            pool.run(self.outs.div_ceil(NR), |p| unsafe { self.turn(p, 0, self.ins, len, |k| ready_at(k, p, self.ins, self.outs), wp) });
            let wo = self.outs.next_multiple_of(8);
            let part = if heavy { tiles.div_ceil(pool.threads() * 2).clamp(48, 192).next_multiple_of(6) } else { ((768 << 10) / (36 * 4 * (wi + wo))).clamp(1, 16) * 6 };
            pool.run(tiles.div_ceil(part), |i| {
                let (from, many) = (i * part, part.min(tiles - i * part));
                ROOM.with_borrow_mut(|[_, a, b]| {
                    a.resize(many * 36 * wi, 0.0);
                    b.resize(many * 36 * wo, 0.0);
                    // SAFETY: tampons de ce fil, carrés de cette tâche ; `block` vérifie les poids.
                    unsafe {
                        a.chunks_exact_mut(36 * wi).enumerate().for_each(|(t, a)| Conv::enter(x, from + t, wi, a));
                        for f in 0..36 {
                            block(a.as_ptr().add(f * wi), 36 * wi, many, Right::Ready(&w[f * len..][..len]), self.ins, 0..self.outs, b.as_mut_ptr().add(f * wo), 36 * wo);
                        }
                        b.chunks_exact(36 * wo).enumerate().for_each(|(t, b)| self.leave(b, wo, 0, self.outs, size, from + t, o));
                    }
                })
            });
            pile.give(w);
        } else {
            // Beaucoup de poids, peu de carrés : tous les carrés d'abord, puis chaque fil prend seize sorties.
            let mut a = pile.take(tiles * 36 * wi);
            let ap = Out(a.as_mut_ptr());
            // SAFETY: un carré par tâche.
            pool.run(tiles, |t| unsafe { Conv::enter(x, t, wi, ap.slice(t * 36 * wi, 36 * wi)) });
            pool.run(self.outs.div_ceil(NR), |p| {
                ROOM.with_borrow_mut(|[w, _, b]| {
                    w.resize(36 * KC * NR, 0.0);
                    b.resize(tiles * 36 * NR, 0.0);
                    for k0 in (0..self.ins).step_by(KC) {
                        let kc = KC.min(self.ins - k0);
                        // SAFETY: tampons de ce fil ; `block_on` vérifie les poids.
                        unsafe {
                            self.turn(p, k0, kc, kc * NR, |k| k * NR, Out(w.as_mut_ptr()));
                            for f in 0..36 {
                                block_on(a.as_ptr().add(f * wi + k0), 36 * wi, tiles, Right::Ready(&w[f * kc * NR..][..kc * NR]), kc, 0..NR, b.as_mut_ptr().add(f * NR), 36 * NR, k0 > 0);
                            }
                        }
                    }
                    for (t, b) in b.chunks_exact(36 * NR).enumerate() {
                        // SAFETY: seuls ces canaux, à cette tâche.
                        unsafe { self.leave(b, NR, p * NR, NR.min(self.outs - p * NR), size, t, o) };
                    }
                })
            });
            pile.give(a);
        }
        out
    }
}

/// Image, ligne et colonne d'un carré de 4 × 4.
#[inline(always)]
fn place(h: usize, w: usize, tile: usize) -> (usize, usize, usize) {
    let (th, tw) = (h.div_ceil(4), w.div_ceil(4));
    (tile / (th * tw), tile / tw % th, tile % tw)
}

#[inline(always)]
fn widen(x: &[u16]) -> V {
    let x: &[u16; 8] = x.first_chunk().expect("seize valeurs par paquet");
    #[cfg(target_arch = "x86_64")]
    // SAFETY: F16C vérifié au chargement ; huit valeurs lues.
    unsafe {
        #[target_feature(enable = "avx2,f16c")]
        #[inline]
        unsafe fn go(x: &[u16; 8]) -> V {
            use std::arch::x86_64::*;
            unsafe { std::mem::transmute(_mm256_cvtph_ps(_mm_loadu_si128(x.as_ptr() as *const _))) }
        }
        go(x)
    }
    #[cfg(target_arch = "aarch64")]
    return crate::neon::widen(x);
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    x.map(crate::quant::f16_to_f32)
}

/// Convolution 3 × 3 qui ne garde qu'un point sur deux. `before` : zéros ajoutés en haut et à gauche.
pub(crate) struct Halve {
    l: Linear,
    before: usize,
}
impl Halve {
    pub fn open(f: &Weights, k: &str, c: usize, before: usize) -> Result<Halve, String> {
        let (ty, b) = f.raw(&format!("{k}.weight"), &[3, 3, c, c], 0..3 * c * c)?;
        Ok(Halve { l: Linear { ty, all: b.into(), at: 0, bias: bias(f, k, c)?, ins: 9 * c, outs: c }, before })
    }
    pub fn run(&self, pool: &Pool, pile: &Pile, x: &Map) -> Map {
        let (h, w, c) = (x.h / 2, x.w / 2, x.c);
        let mut near = pile.take(x.n * h * w * 9 * c);
        crate::layers::rows(pool, &mut near, 9 * c, |i, o| {
            let (n, y, l) = (i / (h * w), i / w % h, i % w);
            for k in 0..9 {
                let (y, l) = (y * 2 + k / 3, l * 2 + k % 3);
                let inside = y >= self.before && l >= self.before && y - self.before < x.h && l - self.before < x.w;
                let from = if inside { Some(&x.d[((n * x.h + y - self.before) * x.w + l - self.before) * c..][..c]) } else { None };
                o.iter_mut().skip(k).step_by(9).enumerate().for_each(|(c, o)| *o = from.map_or(0.0, |f| f[c]));
            }
        });
        let mut out = pile.map(x.n, h, w, c);
        gemm::mul(pool, &near, Right::Packed { ty: self.l.ty, data: self.l.data() }, 9 * c, c, &mut out.d);
        self.l.shift(&mut out.d);
        pile.give(near);
        out
    }
}

/// Le biais d'une couche, ou des zéros si elle n'en a pas.
fn bias(f: &Weights, k: &str, n: usize) -> Result<Vec<f32>, String> {
    let k = format!("{k}.bias");
    if f.has(&k) { f.plain(&k, &[n]) } else { Ok(vec![0.0; n]) }
}

/// Convolution 1 × 1 : la même couche linéaire en chaque point.
pub(crate) fn point(f: &Weights, k: &str, ins: usize, outs: usize) -> Result<Linear, String> {
    let (ty, b) = f.raw(&format!("{k}.weight"), &[1, 1, ins, outs], 0..ins * outs)?;
    Ok(Linear { ty, all: b.into(), at: 0, bias: bias(f, k, outs)?, ins, outs })
}

/// Normalisation par groupes de canaux, sur toute l'image.
pub(crate) struct Even {
    gain: Vec<f32>,
    shift: Vec<f32>,
    eps: f64,
}
impl Even {
    pub fn open(f: &Weights, k: &str, c: usize, eps: f64) -> Result<Even, String> {
        Ok(Even { gain: f.plain(&format!("{k}.weight"), &[c])?, shift: f.plain(&format!("{k}.bias"), &[c])?, eps })
    }
    /// Sur place, suivie de la SiLU si `silu`.
    pub fn run(&self, pool: &Pool, x: &mut Map, silu: bool) {
        #[cfg_attr(target_arch = "x86_64", target_feature(enable = "avx2,fma"))]
        unsafe fn sum(x: &[f32], a: &mut [f32], b: &mut [f32]) {
            let c = a.len();
            for x in x.chunks_exact(c) {
                for ((x, a), b) in x.iter().zip(a.iter_mut()).zip(b.iter_mut()) {
                    *a += *x;
                    *b = x.mul_add(*x, *b);
                }
            }
        }
        #[cfg_attr(target_arch = "x86_64", target_feature(enable = "avx2,fma"))]
        unsafe fn scale(x: &mut [f32], a: &[f32], b: &[f32]) {
            x.iter_mut().zip(a).zip(b).for_each(|((x, a), b)| *x = x.mul_add(*a, *b));
        }
        const GROUPS: usize = 32;
        let (c, points) = (x.c, x.points());
        let each = c / GROUPS;
        let part = (8192 / c).max(8);
        let parts = points.div_ceil(part);
        let ones = vec![1.0; if silu { c } else { 0 }];
        for img in x.d.chunks_exact_mut(points * c) {
            let mut sums = vec![0f32; parts * 2 * c];
            let s = Out(sums.as_mut_ptr());
            pool.run(parts, |p| {
                // SAFETY: une zone par tâche ; AVX2 vérifié au chargement.
                unsafe {
                    let (a, b) = s.slice(p * 2 * c, 2 * c).split_at_mut(c);
                    sum(&img[p * part * c..((p + 1) * part).min(points) * c], a, b)
                }
            });
            let (mut gain, mut shift) = (vec![0f32; c], vec![0f32; c]);
            for g in 0..GROUPS {
                let all = |from: usize| -> f64 { (0..parts).map(|p| sums[p * 2 * c + from + g * each..][..each].iter().map(|v| *v as f64).sum::<f64>()).sum() };
                let n = (points * each) as f64;
                let mean = all(0) / n;
                let k = 1.0 / (all(c) / n - mean * mean + self.eps).sqrt();
                for i in g * each..(g + 1) * each {
                    gain[i] = (self.gain[i] as f64 * k) as f32;
                    shift[i] = (self.shift[i] as f64 - self.gain[i] as f64 * k * mean) as f32;
                }
            }
            crate::layers::rows(pool, img, c, |_, x| {
                // SAFETY: AVX2 et FMA vérifiés au chargement.
                unsafe { scale(x, &gain, &shift) };
                if silu {
                    math::silu_mul(x, &ones);
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn winograd_matches_the_definition() {
        let pool = Pool::new(3);
        // Les deux façons de découper, des tailles qui ne tombent pas juste, et plusieurs images.
        for (n, h, w, ins, outs) in [(2, 9, 14, 20, 35), (1, 4, 4, 4, 3), (1, 8, 6, 520, 200)] {
            let x = Map { n, h, w, c: ins, d: (0..n * h * w * ins).map(|i| (i as f32 * 0.37).sin()).collect() };
            let plain: Vec<f32> = (0..ins * outs * 9).map(|i| (i as f32 * 0.71).cos() * 0.1).collect();
            let mut half = vec![0u16; plain.len()];
            // SAFETY: même longueur.
            unsafe { to_f16(&plain, half.as_mut_ptr()) };
            let bias: Vec<f32> = (0..outs).map(|i| i as f32 * 0.01).collect();
            let got = Conv::new(&half, bias.clone(), ins, &pool).run(&pool, &Pile::default(), &x);
            assert_eq!((got.n, got.h, got.w, got.c, got.d.len()), (n, h, w, outs, n * h * w * outs));
            for i in (0..got.d.len()).step_by(if ins > 100 { 97 } else { 1 }) {
                let (r, p) = (i % outs, i / outs);
                let (img, y, l) = (p / (h * w), p / w % h, p % w);
                let mut want = bias[r];
                for k in 0..9 {
                    let (y, l) = (y + k / 3, l + k % 3);
                    if (1..=h).contains(&y) && (1..=w).contains(&l) {
                        for c in 0..ins {
                            want += x.d[((img * h + y - 1) * w + l - 1) * ins + c] * crate::quant::f16_to_f32(half[(r * ins + c) * 9 + k]);
                        }
                    }
                }
                assert!((got.d[i] - want).abs() < 2e-3, "{ins}x{outs} case {i} : {}, attendu {want}", got.d[i]);
            }
        }
    }
}
