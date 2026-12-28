//! Une lecture gardée sur le disque rend-elle exactement les mêmes scores qu'une lecture neuve ?
//!
//!     cargo run --release --example lecture -- modele [tolerance]
use cstudio::experts::{Limits, Need};
use cstudio::session::{Engine, Setup};
use std::path::Path;

fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let need = a.get(1).and_then(|t| t.parse().ok()).map_or(Need::Exact, Need::Within);
    let limits = Limits { keep_free: 1_500_000_000, max: 0, vram: false };
    let mut e = Engine::open(Path::new(a.first().ok_or("modèle ?")?), Setup { threads: cstudio::os::physical_cores(), limits, mirror: None })?;
    let ids = e.tok.encode("Tu es un assistant précis qui répond toujours en français, avec des phrases courtes et des exemples concrets quand ils aident la personne. Question : quelle est la capitale du Burkina Faso, et dans quel pays coule le fleuve Niger ?", true);
    let n = ids.len() - 12;
    let mut file = vec![];
    e.model.trim(0);
    e.model.forward(&ids[..n], 0, need, 0)?;
    if !e.model.dump(n, &mut file)? {
        return Err("lecture impossible à garder ici".into());
    }
    let one = e.model.forward(&ids[n..], n, need, 1)?;
    e.model.restore(n, &mut &file[..])?;
    let two = e.model.forward(&ids[n..], n, need, 1)?;
    let gap = one.iter().zip(&two).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
    println!("{n} tokens, {:.1} Mo gardés, plus grand écart : {gap}", file.len() as f64 / 1e6);
    Ok(())
}
