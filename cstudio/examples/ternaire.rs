//! Débit des noyaux à trois valeurs sur un modèle entier : la RAM est relue à chaque passage, comme en vrai.
//! On garde le meilleur passage : les autres logiciels ralentissent les autres.
use cstudio::{os::Region, pool::Pool, quant::{Input, Ty}, tern};
use std::time::Instant;
fn best(n: usize, mut f: impl FnMut()) -> f64 {
    (0..n).map(|_| { let s = Instant::now(); f(); s.elapsed().as_secs_f64() }).fold(f64::MAX, f64::min)
}
fn main() {
    let (ins, outs) = (2560usize, 700_000usize);
    let x: Vec<f32> = (0..ins).map(|i| (i as f32).sin()).collect();
    for ty in if std::env::args().any(|a| a == "--serre") { [Ty::T3] } else { [Ty::T2] } {
        let n = tern::bytes(ty, ins, outs);
        let mut m = Region::new(n).unwrap();
        m.iter_mut().enumerate().for_each(|(i, b)| *b = (i * 31 % 251) as u8);
        let one = Pool::new(1);
        for t in [1usize, 2, 4] {
            let inputs: Vec<Input> = (0..t).map(|_| { let mut i = Input::default(); i.set(ty, &x); i }).collect();
            let mut o = vec![0f32; 128 * t];
            let e = best(3000, || tern::mul(&one, ty, m.ptr(), ins, 128, &inputs, &mut o));
            print!("{ty:?}, {t} vecteur(s) : {:.0} milliards/s par cœur en cache", (ins * 128 * t) as f64 / e / 1e9);
            for th in [4, 8] {
                let p = Pool::new(th);
                let mut o = vec![0f32; outs * t];
                let e = best(12, || tern::mul(&p, ty, m.ptr(), ins, outs, &inputs, &mut o));
                print!(" ; {th} fils {:.1} Go/s, {:.1} passages/s", n as f64 / e / 1e9, (ins * outs) as f64 / 4.3e9 / e);
            }
            println!(" (pour 4,3 milliards de poids)");
        }
    }
}
