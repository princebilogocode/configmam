//! Dessine une image avec notre moteur : `peindre <modèle.gguf> <image.ppm> <largeur> <hauteur> <étapes> <fidélité> <lcm|euler> <graine> <description> [départ.ppm part]`
use cstudio::paint::{Ask, Event, Picture, Way, paint};
use std::path::Path;
use std::time::Instant;

fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let n = |i: usize| a[i].parse::<usize>().map_err(|e| e.to_string());
    let from = match a.get(9) {
        Some(p) => {
            let b = std::fs::read(p).map_err(|e| e.to_string())?;
            let (w, h) = (n(2)?, n(3)?);
            Some(Picture { w, h, rgb: b[b.len() - w * h * 3..].to_vec() })
        }
        None => None,
    };
    let part = a.get(10).and_then(|v| v.parse().ok()).unwrap_or(0.6);
    let ask = Ask {
        prompt: &a[8], avoid: "", size: (n(2)?, n(3)?), steps: n(4)?, guide: a[5].parse().map_err(|_| "fidélité")?, seed: n(7)? as u64,
        way: if a[6] == "lcm" { Way::Lcm } else { Way::Euler }, from: from.as_ref().map(|p| (p, part)),
    };
    let t0 = Instant::now();
    let mut last = -1;
    let p = paint(Path::new(&a[0]), &ask, 4, &mut |e| {
        let now = t0.elapsed().as_secs_f32();
        match e {
            Event::View(_) => println!("{now:7.2} s  étape"),
            Event::Finish(p) if (p * 10.0) as i32 != last => {
                last = (p * 10.0) as i32;
                println!("{now:7.2} s  décodage {:.0} %", p * 100.0)
            }
            Event::Load => println!("{now:7.2} s  chargement"),
            _ => {}
        }
        true
    })?;
    println!("{:.2} s en tout", t0.elapsed().as_secs_f32());
    let mut out = format!("P6\n{} {}\n255\n", p.w, p.h).into_bytes();
    out.extend(p.rgb);
    std::fs::write(&a[1], out).map_err(|e| e.to_string())
}
