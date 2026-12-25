//! Outil de mise au point du moteur. L'application passe par la bibliothèque.
use cstudio::session::{Engine, Mode, Options, Setup};
use std::io::Write;
use std::path::Path;

fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let opt = |k: &str| a.iter().position(|x| x == k).and_then(|i| a.get(i + 1)).cloned();
    let num = |k: &str, d: f64| opt(k).and_then(|v| v.parse().ok()).unwrap_or(d);
    let threads = num("--fils", cstudio::os::physical_cores() as f64) as usize;
    match (a.first().map(String::as_str), a.get(1)) {
        (Some("preparer"), Some(src)) => {
            let dir = a.get(2).ok_or("dossier de sortie ?")?;
            let t = std::time::Instant::now();
            let stop = std::sync::atomic::AtomicBool::new(false);
            cstudio::prepare::prepare(Path::new(src), Path::new(dir), threads, &stop, &|p| eprint!("\r{:.1} %", p * 100.0))?;
            eprintln!("\nprêt en {:.0} s", t.elapsed().as_secs_f32());
        }
        (Some("dire"), Some(path)) => {
            let limits = cstudio::experts::Limits { keep_free: (num("--libre", 1.0) * 1e9) as u64, max: (num("--cache", 0.0) * 1e9) as u64 };
            let mut e = Engine::open(Path::new(path), Setup { threads, limits, mirror: opt("--miroir").map(Into::into) })?;
            let q = opt("-p").unwrap_or("Bonjour".into());
            let q = if a.iter().any(|x| x == "--brut") { q } else { format!("<|im_start|>user\n{q}<|im_end|>\n<|im_start|>assistant\n") };
            let ids = e.tok.encode(&q, true);
            if a.iter().any(|x| x == "--tokens") {
                println!("{ids:?}");
            }
            if a.iter().any(|x| x == "--scores") {
                let l = e.model.forward(&ids, 0, cstudio::experts::Need::Exact, 1)?;
                let mut o: Vec<usize> = (0..l.len()).collect();
                o.sort_by(|a, b| l[*b].total_cmp(&l[*a]));
                for i in &o[..5] {
                    println!("{i} {:?} {:.4}", e.tok.text(*i as u32), l[*i]);
                }
                return Ok(());
            }
            let o = Options {
                max: num("-n", 64.0) as usize,
                temperature: num("-t", 0.0) as f32,
                repeat: num("--repeter", 1.0) as f32,
                draft: num("--ebauche", 4.0) as usize,
                mode: if a.iter().any(|x| x == "--fluide") { Mode::Fluid } else { Mode::Faithful },
                ..Default::default()
            };
            let r = e.generate(&ids, &o, &mut |s| {
                print!("{s}");
                std::io::stdout().flush().is_ok()
            })?;
            println!();
            eprintln!(
                "question {} tokens {:.2} tok/s | réponse {} tokens {:.2} tok/s | proposés {} acceptés {} | toujours en mémoire {:.2} Go",
                r.prompt, r.prompt as f32 / r.prompt_time.as_secs_f32(), r.tokens, r.tokens as f32 / r.time.as_secs_f32(), r.drafted, r.accepted, e.model.resident() as f64 / 1e9
            );
            if let Some(s) = r.experts {
                eprintln!(
                    "experts : {} présents, {} lus, {} en ébauche, {} ignorés | lu {:.1} Go, attente {:.1} s | cache {:.2}/{:.2} Go sur {:.1}",
                    s.hits, s.misses, s.sketched, s.skipped, s.read as f64 / 1e9, s.wait.as_secs_f32(), s.used as f64 / 1e9, s.budget as f64 / 1e9, s.total as f64 / 1e9
                );
            }
        }
        _ => return Err("cstudio preparer <modele.gguf> <dossier> | cstudio dire <modele> -p <question>".into()),
    }
    Ok(())
}
