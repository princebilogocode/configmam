//! `chanter <dossier des modèles> <secondes, 0 = au choix> <graine> <sortie.wav> <style> <paroles.txt ou -> [langue]`
use cstudio::sing::{self, Event, Files, Options, Sheet};
use std::path::Path;

fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().collect();
    let at = |n: &str| Path::new(&a[1]).join(n);
    let f = Files { plan: at("acestep-5Hz-lm-1.7B-Q8_0.gguf"), text: at("Qwen3-Embedding-0.6B-Q8_0.gguf"), dit: at("acestep-v15-turbo-Q4_K_M.gguf"), decoder: at("vae-BF16.gguf") };
    let start = std::time::Instant::now();
    let mut last = 0;
    let mut watch = |e: Event| {
        let t = start.elapsed().as_secs_f32();
        match e {
            Event::Pulse => {}
            Event::Sheet(s) => println!("{t:7.1} s  {s:?}"),
            Event::Words(w) if w.len() > last + 80 => { last = w.len(); println!("{t:7.1} s  {last} lettres") }
            Event::Words(_) => {}
            Event::Notes(i, n) if i % 25 == 0 || i == n => println!("{t:7.1} s  note {i} sur {n}"),
            Event::Notes(..) => {}
            Event::Step(i, n) => println!("{t:7.1} s  étape {i} sur {n}"),
            Event::Sound(i, n) => println!("{t:7.1} s  son {i} sur {n}"),
        }
        true
    };
    let o = Options { seed: a[3].parse().unwrap_or(1), steps: 8, threads: 4, enrich: std::env::var("SIMPLE").is_err(), longest: 240 };
    let mut want = Sheet { style: a[5].clone(), secs: a[2].parse().unwrap_or(0), language: a.get(7).cloned().unwrap_or("fr".into()), ..Sheet::default() };
    if a[6] == "-" {
        want = sing::write(&f, &a[5], &want, &o, &mut watch)?;
        println!("{want:?}\n{}", want.lyrics);
        return Ok(());
    }
    want.lyrics = std::fs::read_to_string(&a[6]).map_err(|e| e.to_string())?.trim().to_owned();
    let out = sing::sing(&f, &want, &o, &mut watch)?.sound;
    let n = out.len() as u32 * 2;
    let mut b = Vec::new();
    b.extend(b"RIFF");
    b.extend((36 + n).to_le_bytes());
    b.extend(b"WAVEfmt ");
    b.extend(16u32.to_le_bytes());
    b.extend([1u16, 2].map(u16::to_le_bytes).concat());
    b.extend([sing::RATE as u32, sing::RATE as u32 * 4].map(u32::to_le_bytes).concat());
    b.extend([4u16, 16].map(u16::to_le_bytes).concat());
    b.extend(b"data");
    b.extend(n.to_le_bytes());
    out.iter().for_each(|v| b.extend(v.to_le_bytes()));
    std::fs::write(&a[4], b).map_err(|e| e.to_string())
}
