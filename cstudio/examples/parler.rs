//! Fait dire un texte par notre moteur : `parler <modèle> <décodeur> <nuances|-> <voix.npy> <texte.txt> <son.wav|codes.txt> [graine] [nuance=dose…]`
use cstudio::speak::{Line, RATE, Speaker};
use std::path::Path;
use std::time::Instant;

fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let read = |p: &str| std::fs::read(p).map_err(|e| format!("{p} : {e}"));
    let b = read(&a[3])?;
    let voice: Vec<f32> = b[b.len() - 768..].chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    let text = String::from_utf8(read(&a[4])?).map_err(|e| e.to_string())?;
    let t0 = Instant::now();
    let s = Speaker::open(Path::new(&a[0]), Path::new(&a[1]), Some(Path::new(&a[2])).filter(|_| a[2] != "-"), 4)?;
    println!("ouverture {:.2} s", t0.elapsed().as_secs_f32());
    let mut line = Line { text: text.trim().into(), seed: a.get(6).and_then(|v| v.parse().ok()).unwrap_or(1), ..Default::default() };
    line.tints = a.iter().skip(7).filter_map(|t| t.split_once('=')).filter_map(|(k, v)| Some((k.to_string(), v.parse().ok()?))).collect();
    if a[5].ends_with(".txt") {
        line.flat = true;
        let t0 = Instant::now();
        let rows = s.write(&voice, &line, &mut |_, _| true)?;
        println!("{} lignes en {:.2} s", rows.len(), t0.elapsed().as_secs_f32());
        let all: Vec<String> = rows.iter().map(|r| r.map(|v| v.to_string()).join(" ")).collect();
        return std::fs::write(&a[5], all.join("\n")).map_err(|e| e.to_string());
    }
    let (t0, mut first, mut sound) = (Instant::now(), None, vec![]);
    s.say(&voice, &line, &mut |x| {
        first.get_or_insert(t0.elapsed().as_secs_f32());
        sound.extend_from_slice(x);
        true
    })?;
    let (took, long) = (t0.elapsed().as_secs_f32(), sound.len() as f32 / RATE as f32);
    println!("{long:.2} s de son en {took:.2} s ({:.2}), premier son après {:.2} s", took / long, first.unwrap_or(0.0));
    let data: Vec<u8> = sound.iter().flat_map(|v| ((v.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()).collect();
    let mut w = b"RIFF".to_vec();
    w.extend((36 + data.len() as u32).to_le_bytes());
    w.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    w.extend((RATE as u32).to_le_bytes());
    w.extend((RATE as u32 * 2).to_le_bytes());
    w.extend(b"\x02\0\x10\0data");
    w.extend((data.len() as u32).to_le_bytes());
    w.extend(data);
    std::fs::write(&a[5], w).map_err(|e| e.to_string())
}
