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
            cstudio::prepare::prepare(Path::new(src), Path::new(dir), opt("--second").as_deref().map(Path::new), threads, &stop, &|p| eprint!("\r{:.1} %", p * 100.0))?;
            eprintln!("\nprêt en {:.0} s", t.elapsed().as_secs_f32());
        }
        (Some("comparer"), Some(src)) => {
            let dir = a.get(2).ok_or("dossier préparé ?")?;
            let stop = std::sync::atomic::AtomicBool::new(false);
            let same = cstudio::prepare::same(Path::new(src), Path::new(dir), threads, &stop, &|p| eprint!("\r{:.1} %", p * 100.0))?;
            println!("\n{}", if same { "identiques" } else { "différents" });
        }
        (Some("dire"), Some(path)) => {
            let limits = cstudio::experts::Limits { keep_free: (num("--libre", 1.0) * 1e9) as u64, max: (num("--cache", 0.0) * 1e9) as u64, vram: !a.iter().any(|x| x == "--sans-carte") };
            let mut e = Engine::open(Path::new(path), Setup { threads, limits, mirror: opt("--miroir").map(Into::into) })?;
            let q = opt("-p").unwrap_or("Bonjour".into());
            let think = a.iter().any(|x| x == "--reflechir");
            let system = opt("--systeme");
            let talk = |q: &str| -> Vec<serde_json::Value> {
                system.iter().map(|s| serde_json::json!({"role": "system", "content": s})).chain([serde_json::json!({"role": "user", "content": q})]).collect()
            };
            e.memo = opt("--lectures").map(Into::into);
            let other = cstudio::chat::render(e.template.as_deref(), &talk("\u{1}"), &[], think)?;
            let q = if a.iter().any(|x| x == "--brut") { q } else { cstudio::chat::render(e.template.as_deref(), &talk(&q), &[], think)? };
            if a.iter().any(|x| x == "--gabarit") {
                eprintln!("{q}");
            }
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
                tolerance: num("--tolerance", 0.1) as f32,
                mode: if a.iter().any(|x| x == "--fluide") { Mode::Fluid } else { Mode::Faithful },
                keep: if system.is_some() { e.tok.encode(&other, true).iter().zip(&ids).take_while(|(a, b)| a == b).count().saturating_sub(1) } else { 0 },
                ..Default::default()
            };
            let mut asked = None;
            let r = e.generate(&ids, &o, &mut |s, r| {
                if r.tokens == 0 {
                    asked = r.experts;
                }
                print!("{s}");
                std::io::stdout().flush().is_ok()
            })?;
            println!();
            eprintln!(
                "question {} tokens {:.2} tok/s | réponse {} tokens {:.2} tok/s | proposés {} acceptés {} | toujours en mémoire {:.2} Go",
                r.prompt, r.prompt as f32 / r.prompt_time.as_secs_f32(), r.tokens, r.tokens as f32 / r.time.as_secs_f32(), r.drafted, r.accepted, e.model.resident() as f64 / 1e9
            );
            if let (Some(s), Some(q)) = (r.experts, asked) {
                let mean = |e: f64, n: u64| 100.0 * e / n.max(1) as f64;
                eprintln!("repris {} | erreur moyenne : question {:.1} %, réponse {:.1} %", r.reused, mean(q.error, q.seen), mean(s.error - q.error, s.seen - q.seen));
            }
            if let Some(s) = r.experts {
                eprintln!(
                    "experts : {} présents, {} lus, {} en ébauche, {} ignorés | lu {:.1} Go, attente {:.1} s | cache {:.2}/{:.2} Go sur {:.1} | carte {:.2}/{:.2} Go, {:.1} Go repris",
                    s.hits, s.misses, s.sketched, s.skipped, s.read as f64 / 1e9, s.wait.as_secs_f32(), s.used as f64 / 1e9, s.budget as f64 / 1e9, s.total as f64 / 1e9, s.vram_used as f64 / 1e9, s.vram_budget as f64 / 1e9, s.fetched as f64 / 1e9
                );
            }
        }
        (Some("peindre"), Some(path)) => {
            use cstudio::paint::{Ask, Event, Way, paint};
            let side = num("--cote", 512.0) as usize;
            let way = if a.iter().any(|x| x == "--euler") { Way::Euler } else { Way::Lcm };
            let ask = Ask { prompt: &opt("-p").unwrap_or("un chat".into()), avoid: "", size: (side, side), steps: num("--etapes", 6.0) as usize, guide: num("--guide", 1.5) as f32, seed: num("--graine", 1.0) as u64, way, from: None };
            let t = std::time::Instant::now();
            let img = paint(Path::new(path), &ask, threads, &mut |e| {
                let (what, part) = match e {
                    Event::Load => ("chargement", 0.0),
                    Event::Draw(p) => ("dessin", p),
                    Event::View(_) => return true,
                    Event::Finish(p) => ("décodage", p),
                };
                eprintln!("{what} {:.0} % à {:.1} s, {:.2} Go libres", part * 100.0, t.elapsed().as_secs_f32(), cstudio::os::memory().0 as f64 / 1e9);
                true
            })?;
            let mut f = format!("P6 {} {} 255\n", img.w, img.h).into_bytes();
            f.extend(img.rgb);
            std::fs::write(opt("-o").unwrap_or("image.ppm".into()), f).map_err(|e| e.to_string())?;
            eprintln!("image en {:.1} s", t.elapsed().as_secs_f32());
        }
        (Some("parler"), Some(dir)) => {
            use cstudio::speak::{Line, RATE, Speaker, VOICE};
            let at = |n: &str| Path::new(dir).join(n);
            let s = Speaker::open(&at("parole-modele.gguf"), &at("parole-decodeur.gguf"), Some(&at("parole-nuances.gguf")), threads)?;
            let b = std::fs::read(at(&opt("--voix").unwrap_or("parole-gaspard.npy".into()))).map_err(|e| e.to_string())?;
            let voice: Vec<f32> = b[b.len() - VOICE * 4..].chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
            let line = Line { text: opt("-p").unwrap_or("Bonjour, je suis ta voix.".into()), seed: 7, ..Default::default() };
            let (t, mut out, mut first) = (std::time::Instant::now(), vec![], None);
            s.say(&voice, &line, &mut |x| {
                first.get_or_insert(t.elapsed());
                out.extend_from_slice(x);
                true
            })?;
            eprintln!("{:.1} s de son en {:.1} s, première parole après {:.1} s", out.len() as f32 / RATE as f32, t.elapsed().as_secs_f32(), first.unwrap_or_default().as_secs_f32());
            let pcm: Vec<u8> = out.iter().flat_map(|v| ((v.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()).collect();
            std::fs::write(opt("-o").unwrap_or("voix.pcm".into()), pcm).map_err(|e| e.to_string())?;
        }
        (Some("juger"), Some(path)) => {
            let limits = cstudio::experts::Limits { keep_free: (num("--libre", 1.0) * 1e9) as u64, max: (num("--cache", 0.0) * 1e9) as u64, vram: !a.iter().any(|x| x == "--sans-carte") };
            let text = std::fs::read_to_string(a.get(2).ok_or("texte ?")?).map_err(|e| e.to_string())?;
            let mut e = Engine::open(Path::new(path), Setup { threads, limits, mirror: opt("--miroir").map(Into::into) })?;
            let all = e.tok.encode(&text, true);
            let (warm, n) = (num("--avant", 64.0) as usize, num("-n", 48.0) as usize);
            let ids = &all[..(warm + n + 1).min(all.len())];
            let need = cstudio::experts::Need::Exact;
            let truth = e.model.forward(&ids[..ids.len() - 1], 0, need, n)?;
            let v = e.model.cfg.vocab;
            let soft = |l: &[f32]| { let mut p = l.to_vec(); cstudio::math::softmax(&mut p); p };
            let top = |l: &[f32]| (0..v).max_by(|a, b| l[*a].total_cmp(&l[*b])).unwrap();
            let truth: Vec<Vec<f32>> = truth.chunks(v).map(soft).collect();
            let nll = |p: &[f32], id: u32| -(p[id as usize].max(1e-9) as f64).ln();
            let base: f64 = truth.iter().enumerate().map(|(i, p)| nll(p, ids[warm + i + 1])).sum::<f64>() / n as f64;
            println!("modèle complet : perplexité {:.3}", base.exp());
            for tol in opt("--tolerances").unwrap_or("0,0.05,0.1,0.2,0.3".into()).split(',') {
                let tol: f32 = tol.parse().map_err(|_| "tolérance ?")?;
                let need = if tol < 0.0 { cstudio::experts::Need::Memory } else { cstudio::experts::Need::Within(tol) };
                let s0 = e.model.experts.as_ref().map(|x| x.stats).unwrap_or_default();
                // Le passage exact a rempli la mémoire : sans ça, le réglage serait jugé sans jamais atteindre sa limite.
                if a.iter().any(|x| x == "--froid")
                    && let Some(x) = &mut e.model.experts
                {
                    x.blank = true;
                }
                let t = std::time::Instant::now();
                let (mut same, mut loss, mut kl) = (0, 0.0, 0.0);
                for i in 0..n {
                    let p = soft(&e.model.forward(&ids[warm + i..warm + i + 1], warm + i, need, 1)?);
                    same += (top(&p) == top(&truth[i])) as usize;
                    loss += nll(&p, ids[warm + i + 1]);
                    kl += truth[i].iter().zip(&p).filter(|x| *x.0 > 1e-9).map(|(a, b)| (*a * (a / b.max(1e-12)).ln()) as f64).sum::<f64>();
                }
                let t = t.elapsed().as_secs_f64();
                let s = e.model.experts.as_ref().map(|x| x.stats).unwrap_or_default();
                println!("tolérance {tol:<5} erreur {:4.1} % | {:.2} tok/s | même mot {:3.0} % | perplexité {:.3} | écart {:.4} | {:.0} Mo lus par mot | présents {} lus {} ignorés {} | cache {:.2} Go, carte {:.2} Go, {:.0} Mo repris de la carte par mot",
                    100.0 * (s.error - s0.error) / (s.seen - s0.seen).max(1) as f64, n as f64 / t, 100.0 * same as f64 / n as f64, (loss / n as f64).exp(), kl / n as f64, (s.read - s0.read) as f64 / 1e6 / n as f64,
                    s.hits - s0.hits, s.misses - s0.misses, s.skipped - s0.skipped, s.used as f64 / 1e9, s.vram_used as f64 / 1e9, (s.fetched - s0.fetched) as f64 / 1e6 / n as f64);
            }
        }
        (Some("servir"), Some(dir)) => cstudio::server::run(cstudio::server::Config {
            port: num("--port", 11500.0) as u16,
            dirs: vec![dir.into()],
            llama: opt("--llama").map(Into::into),
            threads,
            keep_free: (num("--libre", 1.0) * 1e9) as u64,
            tolerance: num("--tolerance", 0.2) as f32,
            idle_minutes: 10,
            context: num("--contexte", 8192.0) as usize,
            models: num("--modeles", 2.0) as usize,
        })?,
        _ => return Err("cstudio preparer <modele.gguf> <dossier> | cstudio dire <modele> -p <question>".into()),
    }
    Ok(())
}
