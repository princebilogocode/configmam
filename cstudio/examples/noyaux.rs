//! Débit des noyaux de calcul sur un cœur, puis sur tous.
use cstudio::math::{Mat, mul};
use cstudio::pool::Pool;
use cstudio::quant::{Input, Ty, dot, dot_mx_layers, dot_n, mx_row};
use std::time::Instant;
fn main() {
    let (ins, outs) = (1024usize, 256usize);
    let x: Vec<f32> = (0..ins).map(|i| (i as f32).sin()).collect();
    for ty in [Ty::Q4_K, Ty::Q6_K, Ty::Q8_0, Ty::MXFP4, Ty::F16] {
        let w = vec![17u8; ty.row_bytes(ins) * outs];
        let mut q = Input::default();
        q.set(ty, &x);
        let rb = ty.row_bytes(ins);
        let mut s = 0f32;
        let t = Instant::now();
        for _ in 0..400 { for r in 0..outs { s += unsafe { dot(ty, w.as_ptr().add(r * rb), &q, ins) }; } }
        let one = (400 * ins * outs) as f64 / t.elapsed().as_secs_f64() / 1e9;
        let t = Instant::now();
        for _ in 0..100 { for r in 0..outs { s += unsafe { dot_n(ty, w.as_ptr().add(r * rb), [&q; 4], ins) }[0]; } }
        let four = (400 * ins * outs) as f64 / t.elapsed().as_secs_f64() / 1e9;
        println!("{ty:?} : 1 vecteur {one:.1}, 4 vecteurs {four:.1} milliards de produits/s et par cœur ({s:e})");
    }
    {
        let (ins, outs) = (2880usize, 96usize);
        let (a, b) = mx_row(ins);
        let (sk, de) = (vec![118u8; a * outs], vec![17u8; b * outs]);
        let mut q = Input::default();
        q.set(Ty::MXFP4, &(0..ins).map(|i| (i as f32).sin()).collect::<Vec<_>>());
        for (name, full) in [("complet", true), ("ébauche", false)] {
            let mut s = 0f32;
            let d = |r: usize| if full { unsafe { de.as_ptr().add(r * b) } } else { std::ptr::null() };
            let t = Instant::now();
            for _ in 0..400 { for r in 0..outs { s += unsafe { dot_mx_layers(sk.as_ptr().add(r * a), d(r), [&q], ins) }[0]; } }
            let one = (400 * ins * outs) as f64 / t.elapsed().as_secs_f64() / 1e9;
            let t = Instant::now();
            for _ in 0..100 { for r in 0..outs { s += unsafe { dot_mx_layers(sk.as_ptr().add(r * a), d(r), [&q; 4], ins) }[0]; } }
            println!("MXFP4 en couches, {name} : 1 vecteur {one:.1}, 4 vecteurs {:.1} ({s:e})", (400 * ins * outs) as f64 / t.elapsed().as_secs_f64() / 1e9);
        }
    }
    for th in [1, 2, 4, 8] {
        let p = Pool::new(th);
        let (ins, outs, t) = (2048, 2048, 64);
        let w = vec![17u8; Ty::Q4_K.row_bytes(ins) * outs];
        let m = Mat { p: w.as_ptr(), ty: Ty::Q4_K, ins, outs };
        let x = vec![0.5f32; ins * t];
        let mut o = vec![0f32; outs * t];
        let mut tmp = vec![];
        let s = Instant::now();
        for _ in 0..4 { mul(&p, &m, &x, &mut o, &mut tmp); }
        let g = (4 * ins * outs * t) as f64 / s.elapsed().as_secs_f64() / 1e9;
        let s = Instant::now();
        for _ in 0..20000 { p.run(8, |_| {}); }
        println!("{th} fils : {g:.1} milliards/s ; une étape vide coûte {:.1} µs", s.elapsed().as_secs_f64() * 50.0);
    }
}
