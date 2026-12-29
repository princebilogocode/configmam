//! Étapes d'une vidéo avec notre moteur, sur des tableaux bruts (f32) :
//! `filmer texte <umt5> <demande> <sortie>` ; `filmer pas <modèle> <texte> <état> <images> <hauteur> <largeur> <bruit> <fixe> <sortie> [étapes]` ;
//! `filmer voir <décodeur> <état> <images> <hauteur> <largeur> <sortie.rgb>` ; `filmer depart <décodeur> <photo.rgb> <largeur> <hauteur> <sortie>`
use cstudio::film;
use std::path::Path;
use std::time::Instant;

fn floats(p: &str) -> Vec<f32> {
    std::fs::read(p).unwrap().chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}
fn save(p: &str, x: &[f32]) {
    std::fs::write(p, x.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>()).unwrap()
}
fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let n = |i: usize| a[i].parse::<usize>().unwrap();
    let t0 = Instant::now();
    match a[0].as_str() {
        "texte" => save(&a[3], &film::read(Path::new(&a[1]), &a[2], 4, &mut |_| true)?),
        "pas" => {
            let mut f = film::Film::open(Path::new(&a[1]), &floats(&a[2]), 6 << 30, 4)?;
            println!("ouverture {:.1} s", t0.elapsed().as_secs_f32());
            for _ in 0..a.get(10).map_or(1, |v| v.parse().unwrap()) {
                let t0 = Instant::now();
                save(&a[9], &f.step(&floats(&a[3]), (n(4), n(5), n(6)), a[7].parse().unwrap(), a[8] == "1", &mut |_| true)?);
                println!("étape {:.1} s", t0.elapsed().as_secs_f32());
            }
        }
        "voir" => {
            let mut all = vec![];
            film::show(Path::new(&a[1]), &floats(&a[2]), (n(3), n(4), n(5)), 4, &mut |i| {
                all.extend_from_slice(i);
                true
            })?;
            std::fs::write(&a[6], all).unwrap();
        }
        _ => save(&a[5], &film::start(Path::new(&a[1]), &std::fs::read(&a[2]).unwrap(), (n(3), n(4)), 4)?),
    }
    println!("{:.1} s en tout", t0.elapsed().as_secs_f32());
    Ok(())
}
