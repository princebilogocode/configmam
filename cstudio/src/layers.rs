//! Ce que les réseaux du son ont en commun : une couche linéaire, l'attention, et le calcul ligne par ligne.

use crate::gemm::{self, Right, block, ready, ready_len};
use crate::math;
use crate::pool::{Out, Pool};
use crate::quant::Ty;
use std::cell::RefCell;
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
        gemm::mul(pool, x, Right::Packed { ty: self.ty, data: self.data() }, self.ins, self.outs, out);
        self.shift(out);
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
        let (d, t, n, many) = (self.d, self.t, self.heads * self.d, q.len().div_ceil(step));
        assert!(step >= n && q.len() >= (many.max(1) - 1) * step + n, "questions incomplètes");
        out.resize(many * n, 0.0);
        let (lk, lv) = (ready_len(d, t), ready_len(t, d));
        let o = Out(out.as_mut_ptr());
        const PART: usize = 48;
        let parts = many.div_ceil(PART);
        thread_local!(static SCORES: RefCell<Vec<f32>> = const { RefCell::new(Vec::new()) });
        pool.run(self.heads * parts, |i| {
            let (h, from) = (i / parts, i % parts * PART);
            let rows = PART.min(many - from);
            let (nk, nv) = self.near[h * (lk + lv)..][..lk + lv].split_at(lk);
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
