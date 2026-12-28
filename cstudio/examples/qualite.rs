//! Perplexité d'un modèle sur un texte, comptée comme le fait `llama-perplexity` : par tranches de `ctx` tokens,
//! chaque tranche repart de zéro et seule sa seconde moitié est notée. Plus c'est bas, mieux le modèle devine.
//!
//!     cargo run --release --example qualite -- modele.gguf texte.txt [ctx] [tranches] [fils]
use cstudio::experts::{Limits, Need};
use cstudio::session::{Engine, Setup};
use std::path::Path;

fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let num = |i: usize, d: usize| a.get(i).and_then(|v| v.parse().ok()).unwrap_or(d);
    let (model, text) = (a.first().ok_or("modèle ?")?, a.get(1).ok_or("texte ?")?);
    let (ctx, parts, threads) = (num(2, 512), num(3, 3), num(4, cstudio::os::physical_cores()));
    let limits = Limits { keep_free: 1_000_000_000, max: 0, vram: true };
    let mut e = Engine::open(Path::new(model), Setup { threads, limits, mirror: None })?;
    let ids = e.tok.encode(&std::fs::read_to_string(text).map_err(|e| e.to_string())?, true);
    let (mut sum, mut n) = (0f64, 0usize);
    let start = std::time::Instant::now();
    for (i, c) in ids.chunks_exact(ctx).take(parts).enumerate() {
        e.model.trim(0);
        let half = ctx / 2;
        e.model.forward(&c[..half], 0, Need::Exact, 0)?;
        let l = e.model.forward(&c[half..], half, Need::Exact, ctx - half)?;
        for (row, next) in l.chunks_exact(l.len() / (ctx - half)).zip(&c[half + 1..]) {
            let top = row.iter().fold(f32::MIN, |a, v| a.max(*v)) as f64;
            let all: f64 = row.iter().map(|v| (*v as f64 - top).exp()).sum();
            sum += top + all.ln() - row[*next as usize] as f64;
            n += 1;
        }
        println!("[{}] {:.4}", i + 1, (sum / n as f64).exp());
    }
    println!("{n} tokens notés en {:.0} s", start.elapsed().as_secs_f32());
    Ok(())
}
