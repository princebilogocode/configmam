//! Débit d'un disque avec les lectures du moteur : blocs de 1,2 Mo au hasard, sans cache de Windows.
use cstudio::os::{Direct, Region};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
fn main() {
    let p = std::path::PathBuf::from(std::env::args().nth(1).expect("fichier ?"));
    let size = std::fs::metadata(&p).unwrap().len();
    let len = 1200 << 10;
    for th in [1usize, 2, 4, 8] {
        let total = AtomicU64::new(0);
        let t = std::time::Instant::now();
        std::thread::scope(|s| {
            for i in 0..th {
                let (p, total) = (&p, &total);
                s.spawn(move || {
                    let f = Direct::open(p).unwrap();
                    let mut r = Region::new(len).unwrap();
                    let mut x = 0x9E37_79B9u64 * (i as u64 + 1) + th as u64;
                    while t.elapsed().as_secs_f32() < 4.0 {
                        x ^= x << 13; x ^= x >> 7; x ^= x << 17;
                        let at = x % (size - len as u64) / 4096 * 4096;
                        total.fetch_add(f.read(at, &mut r).unwrap() as u64, Relaxed);
                    }
                });
            }
        });
        println!("{th} lectures à la fois : {:.0} Mo/s", total.load(Relaxed) as f64 / t.elapsed().as_secs_f64() / 1e6);
    }
}
