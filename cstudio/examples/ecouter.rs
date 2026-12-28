//! `ecouter modele.bin son.wav [langue|auto] [phrases] [positions] [fils]` : transcrit un wav mono de 16 bits à 16 kHz.
use cstudio::ear::{Ear, Options};
use std::time::Instant;

fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let n = |i: usize, d: usize| a.get(i).and_then(|x| x.parse().ok()).unwrap_or(d);
    let b = std::fs::read(&a[1]).map_err(|e| e.to_string())?;
    let at = b.windows(4).position(|w| w == b"data").ok_or("pas un wav")? + 8;
    let sound: Vec<f32> = b[at..].chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect();
    let t = Instant::now();
    let mut e = Ear::open(a[0].as_ref(), n(5, cstudio::os::physical_cores()))?;
    let open = t.elapsed();
    for _ in 0..1 {
        let t = Instant::now();
        let lang = a.get(2).filter(|l| *l != "auto").cloned().unwrap_or_default();
        let h = e.hear(&sound, &Options { lang, beams: n(3, 5), room: n(4, 1500) }, &mut |_| true)?;
        for s in &h.segments {
            println!("[{:6.2} - {:6.2}] {}", s.from, s.to, s.text);
        }
        println!("langue {}, son {:.1} s, ouverture {:.2?}, transcription {:.2?}\n", h.lang, sound.len() as f32 / 16000.0, open, t.elapsed());
    }
    Ok(())
}
