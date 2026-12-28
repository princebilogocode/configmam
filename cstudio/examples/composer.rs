//! `composer dossier musique|bruitages secondes graine texte sortie.wav [référence] [fils]` : compose un son. Avec un
//! dossier de référence (SA3_PARITY_DUMP de sa3.cpp), affiche l'écart à chaque étape.
use cstudio::tune::{self, Event, Files, Options};
use std::path::Path;
use std::time::Instant;

fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let at = |s: String| Path::new(&a[0]).join(s);
    let f = Files { dit: at(format!("sa3-{}-dit-q8.gguf", a[1])), decoder: at(format!("sa3-{}-same-f16.gguf", a[1])), cond: at(format!("sa3-{}-cond.gguf", a[1])), text: at("t5gemma-encoder-q8.gguf".into()), words: at("t5gemma-vocab.gguf".into()) };
    let threads = a.get(7).and_then(|n| n.parse().ok()).unwrap_or(cstudio::os::physical_cores());
    let o = Options { prompt: &a[4], secs: a[2].parse().unwrap(), seed: a[3].parse().unwrap(), steps: 8, threads };
    let start = Instant::now();
    let says = |s: String| println!("{:6.2} s  {s}", start.elapsed().as_secs_f32());
    let out = tune::compose(&f, &o, None, &mut |e| {
        match e {
            Event::Pulse => {}
            Event::Text => says("texte compris".into()),
            Event::Step(i, n) => says(format!("étape {i} sur {n}")),
            Event::Sound(i, n) => says(format!("son {i} sur {n}")),
            Event::Value(name, x) => {
                if let Some(b) = a.get(6).filter(|d| *d != "-").and_then(|d| std::fs::read(Path::new(d).join(format!("{name}.f32"))).ok()) {
                    let y: Vec<f32> = b.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect();
                    let power = |f: &dyn Fn(usize) -> f32| (0..x.len().min(y.len())).map(|i| (f(i) as f64).powi(2)).sum::<f64>().sqrt();
                    says(format!("   {name} : {} valeurs pour {}, écart {:.4} %", x.len(), y.len(), 100.0 * power(&|i| x[i] - y[i]) / power(&|i| y[i])));
                }
            }
        }
        true
    })?
    .sound;
    says(format!("{} s de son", out.len() / 2 / tune::RATE));
    let mut b = Vec::new();
    let n = out.len() as u32 * 2;
    b.extend(b"RIFF");
    b.extend((36 + n).to_le_bytes());
    b.extend(b"WAVEfmt ");
    b.extend(16u32.to_le_bytes());
    b.extend([1u16, 2].map(u16::to_le_bytes).concat());
    b.extend([tune::RATE as u32, tune::RATE as u32 * 4].map(u32::to_le_bytes).concat());
    b.extend([4u16, 16].map(u16::to_le_bytes).concat());
    b.extend(b"data");
    b.extend(n.to_le_bytes());
    out.iter().for_each(|v| b.extend(v.to_le_bytes()));
    std::fs::write(&a[5], b).map_err(|e| e.to_string())
}
