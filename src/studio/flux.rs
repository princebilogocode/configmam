//! Installe un modèle trop gros pour être téléchargé entier : il est compressé pendant qu'il arrive.

use super::*;
use cstudio::compact::{Plan, Pour, plan};
use std::fs::File;

/// Un fichier du modèle d'origine : adresse, taille, empreinte.
pub struct Source {
    pub url: String,
    pub size: u64,
    pub sha: String,
}

/// Taille et empreinte des fichiers d'origine de LingBot-Video, dans l'ordre, version figée.
const LINGBOT: &[(u64, &str)] = &[
    (4735021800, "109e94c62bb1023243613ff500177f7713c467fb9e03005f1963901e4176f094"),
    (4605704096, "118097afb90defe326030b78c58e7d2e1083a5f6fcd32f2eb7243fabbf61b80b"),
    (4605704128, "0a767661782869dd9774976e4fc0bfb758dbbc1f624ce7e40cb9678b66d8635f"),
    (4998898704, "9a034c76514929ffb9be15e5698c196b21255d4fc26c9949a969ed9d0c218a6f"),
    (4999967560, "d239a41697979a76449aef080b634b2a74d2cc4dcd59cfa368b6788657a768e3"),
    (4999968760, "4584db0eade6408f860a1dfbe1f4f441dfcaded48ac75d4a6d6c67793a736375"),
    (4999968760, "1a5d0e502163067199ac703d350b65143e2794e4e49f4341efe853040f710dd8"),
    (4998854096, "62fbd8d954d77c9071cd9cbaf053a850ef71e197a76164166e61681acd27f998"),
    (4605704160, "6e5991b13b50861e26e4cf97d13e1ced910351d6b9f74dac70e6a829879d671f"),
    (4605704176, "5fdabc7d20d7a8985c887713581d7b3b5828ef946fccfc29bf76a0afc04ccff0"),
    (4605704176, "950260e700ca20e2747d72bfe15043812db646dfa4095638e5f376fa7a46dae0"),
    (4998898704, "790ab8aa9ba8b2fd5adfb8342bf7866a77ca838154354ebe953d092ad8fabfdd"),
    (2512787328, "e6a3e5d33027ad942f72cdee40017fcb2f282d0ffef46153bc66bfb72fea9ce2"),
];

/// Les fichiers derrière une adresse de dossier du catalogue.
pub fn sources(folder: &str) -> Vec<Source> {
    let n = LINGBOT.len();
    LINGBOT.iter().enumerate().map(|(k, (size, sha))| Source { url: format!("{folder}diffusion_pytorch_model-{:05}-of-{n:05}.safetensors", k + 1), size: *size, sha: (*sha).into() }).collect()
}

/// Installe le modèle d'un dossier ; `sha` est l'empreinte attendue de l'en-tête produit.
pub fn install(t: &Ticket, folder: &str, to: &Path, sha: &str) -> Result<(), String> {
    let from = sources(folder);
    t.note("Lecture du plan du modèle");
    let p = prepare(&from)?;
    let mut h = win::Sha::new().ok_or("Windows ne peut pas calculer d'empreinte.")?;
    h.add(&p.header);
    if !h.end().eq_ignore_ascii_case(sha) {
        return Err("Ce modèle a changé sur Hugging Face : il a été refusé par sécurité.".into());
    }
    t.note("Compression pendant le téléchargement");
    pour(&from, &p, to, &mut |d, n| t.progress(d, n))
}

fn err(e: std::io::Error) -> String {
    format!("Compression impossible : {e}")
}

/// Lit les en-têtes des fichiers d'origine, quelques centaines de Ko, et prépare la place de chaque tenseur.
pub fn prepare(from: &[Source]) -> Result<Plan, String> {
    let mut heads = vec![];
    for s in from {
        let n = u64::from_le_bytes(win::piece(&s.url, 0, 8)?.try_into().map_err(|_| "En-tête trop court.")?);
        if n > 64 << 20 || n + 8 > s.size {
            return Err("Ce fichier n'est pas un modèle safetensors.".into());
        }
        heads.push((win::piece(&s.url, 8, 8 + n)?, s.size));
    }
    plan(&heads).map_err(err)
}

/// Compresse le modèle vers `to`. Chaque fichier d'origine est vérifié en entier, puis noté : une reprise ne refait que le dernier.
pub fn pour(from: &[Source], p: &Plan, to: &Path, step: &mut dyn FnMut(u64, u64) -> bool) -> Result<(), String> {
    let side = |e: &str| {
        let mut n = to.as_os_str().to_owned();
        n.push(e);
        PathBuf::from(n)
    };
    let (part, log) = (side(".partiel"), side(".etapes"));
    let id = |b: &[u8]| {
        let mut h = win::Sha::new()?;
        h.add(b);
        Some(h.end())
    };
    let mine = id(&p.header).ok_or("Windows ne peut pas calculer d'empreinte.")?;
    let mut done: Vec<String> = std::fs::read_to_string(&log).unwrap_or_default().lines().map(Into::into).collect();
    if done.first() != Some(&mine) || part.metadata().map_or(0, |m| m.len()) != p.total {
        done = vec![mine];
    }
    let f = File::options().read(true).write(true).create(true).truncate(false).open(&part).map_err(err)?;
    f.set_len(p.total).map_err(err)?;
    std::os::windows::fs::FileExt::seek_write(&f, &p.header, 0).map_err(err)?;
    let total: u64 = from.iter().map(|s| s.size).sum();
    let mut before = 0;
    for (k, s) in from.iter().enumerate() {
        if !done.contains(&s.sha) {
            let mut w = Pour::new(p, k, &f);
            let mut h = win::Sha::new().ok_or("Windows ne peut pas calculer d'empreinte.")?;
            let mut n = 0;
            win::stream(&s.url, 0, s.size, &mut |b| {
                h.add(b);
                n += b.len() as u64;
                if !step(before + n, total) {
                    return Err(win::STOPPED.into());
                }
                w.push(b).map_err(err)
            })?;
            if !w.done() || !h.end().eq_ignore_ascii_case(&s.sha) {
                return Err("Un fichier reçu ne correspond pas à son empreinte : il a été refusé par sécurité. Réessaie.".into());
            }
            f.sync_data().map_err(err)?;
            done.push(s.sha.clone());
            std::fs::write(&log, done.join("\n")).map_err(err)?;
        }
        before += s.size;
    }
    f.sync_all().map_err(err)?;
    drop(f);
    std::fs::rename(&part, to).map_err(err)?;
    let _ = std::fs::remove_file(log);
    Ok(())
}

/// Lit les en-têtes d'un GGUF distant. L'erreur dit pourquoi notre moteur ne peut pas en répartir les experts.
pub fn gguf_heads(from: &[Source]) -> Result<Vec<(PathBuf, Vec<u8>, u64)>, String> {
    from.iter()
        .enumerate()
        .map(|(k, s)| {
            // Le vocabulaire est dans la première partie, une quinzaine de Mo au plus chez les modèles connus.
            let n = s.size.min(if k == 0 { 40 << 20 } else { 4 << 20 });
            Ok((PathBuf::from(s.url.rsplit('/').next().unwrap_or("modele.gguf")), win::piece(&s.url, 0, n)?, s.size))
        })
        .collect()
}

/// Range un modèle à experts à sa place pendant qu'il arrive : son fichier d'origine n'est jamais écrit.
/// `second` : dossier sur un autre disque, qui reçoit alors la moitié des experts.
pub fn spread(from: &[Source], heads: &[(PathBuf, Vec<u8>, u64)], dir: &Path, second: Option<(&Path, u8)>, step: &mut dyn FnMut(u64, u64) -> bool) -> Result<(), String> {
    use cstudio::prepare;
    let p = prepare::Plan::new(heads, second.map_or(0, |s| s.1))?;
    let second = second.map(|s| s.0);
    let mut w = prepare::Pour::new(&p, dir, second, cstudio::os::physical_cores(), true)?;
    let left = 1.0 - w.done() as f64 / p.total() as f64;
    let need = p.needed().map(|n| (n as f64 * left) as u64);
    let place = room(dir, need[0]).and_then(|()| second.map_or(Ok(()), |s| room(s, need[1])));
    if let Err(e) = place {
        if w.done() == 0 {
            w.discard();
        }
        return Err(e);
    }
    while !w.complete() {
        let s = &from[w.file];
        let at = w.at;
        win::stream(&s.url, at, s.size, &mut |b| {
            w.push(b)?;
            if step(w.done(), p.total()) { Ok(()) } else { Err(win::STOPPED.into()) }
        })?;
        w.next(Some(&s.sha))?;
    }
    w.finish().map(|_| ())
}

/// Mise au point : `configmam --cstudio-repartir adresse,taille,empreinte dossier second`.
#[cfg(debug_assertions)]
pub fn spread_by_hand(from: &str, dir: &str, second: &str) -> i32 {
    let v: Vec<&str> = from.split(',').collect();
    let from = [Source { url: v[0].into(), size: v[1].parse().unwrap_or(0), sha: v[2].into() }];
    let (t, mut last) = (Instant::now(), u64::MAX);
    let r = gguf_heads(&from).and_then(|h| {
        spread(&from, &h, Path::new(dir), Some(second).filter(|s| *s != "-").map(|s| (Path::new(s), cstudio::prepare::started(Path::new(dir)).unwrap_or(50))), &mut |d, n| {
            if d >> 30 != last {
                last = d >> 30;
                eprintln!("{:.1} sur {:.1} Go, {:.0} s", d as f64 / 1e9, n as f64 / 1e9, t.elapsed().as_secs_f32());
            }
            true
        })
    });
    eprintln!("{r:?} en {:.0} s", t.elapsed().as_secs_f32());
    r.is_err() as i32
}

/// Mise au point : `configmam --cstudio-flux liste.txt sortie.gguf`, une ligne « adresse taille empreinte » par fichier.
#[cfg(debug_assertions)]
pub fn by_hand(list: &str, to: &str) -> i32 {
    let from: Vec<Source> = std::fs::read_to_string(list).unwrap_or_default().lines().filter_map(|l| {
        let v: Vec<&str> = l.split_whitespace().collect();
        Some(Source { url: (*v.first()?).into(), size: v.get(1)?.parse().ok()?, sha: (*v.get(2)?).into() })
    }).collect();
    let t = Instant::now();
    let mut last = 0;
    let r = prepare(&from).and_then(|p| {
        eprintln!("{} fichiers, {:.2} Go compressés", from.len(), p.total as f64 / 1e9);
        pour(&from, &p, Path::new(to), &mut |d, n| {
            if d >> 30 != last {
                last = d >> 30;
                eprintln!("{:.1} sur {:.1} Go, {:.0} s", d as f64 / 1e9, n as f64 / 1e9, t.elapsed().as_secs_f32());
            }
            true
        })
    });
    eprintln!("{r:?} en {:.0} s", t.elapsed().as_secs_f32());
    r.is_err() as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Demande Internet : les en-têtes du grand modèle donnent bien le fichier attendu par le catalogue.
    #[test]
    fn live_plan_matches_the_catalogue() {
        if win::https_get("huggingface.co", "/api/models/hf-internal-testing/tiny-random-LlamaForCausalLM").is_err() {
            return;
        }
        let (_, folder, size, sha) = media::asset("lingbot-30b").unwrap().files[0];
        let p = prepare(&sources(folder)).unwrap();
        let mut h = win::Sha::new().unwrap();
        h.add(&p.header);
        assert_eq!((p.total, h.end().to_lowercase().as_str()), (size, sha));
    }

    /// Demande Internet : un petit modèle réel, coupé puis repris, avec refus d'une mauvaise empreinte.
    #[test]
    fn live_model_is_compacted_while_it_arrives() {
        let base = "https://huggingface.co/hf-internal-testing/tiny-random-LlamaForCausalLM/resolve/main/model.safetensors";
        let Ok((body, _)) = win::https_get("huggingface.co", "/api/models/hf-internal-testing/tiny-random-LlamaForCausalLM/tree/main") else { return };
        let v: Value = serde_json::from_str(&body).unwrap();
        let Some(m) = v.as_array().unwrap().iter().find(|f| f["path"] == "model.safetensors") else { return };
        let src = |sha: &str| [Source { url: base.into(), size: m["size"].as_u64().unwrap(), sha: sha.into() }];
        let good = src(m["lfs"]["oid"].as_str().unwrap());
        let p = prepare(&good).unwrap();
        let to = std::env::temp_dir().join(format!("configmam-flux-{}.gguf", std::process::id()));
        assert_eq!(pour(&good, &p, &to, &mut |_, _| false), Err(win::STOPPED.into()));
        assert!(pour(&src(&"0".repeat(64)), &p, &to, &mut |_, _| true).unwrap_err().contains("empreinte") && !to.exists());
        pour(&good, &p, &to, &mut |_, _| true).unwrap();
        let g = cstudio::gguf::Gguf::open(&to).unwrap();
        assert!(!g.tensors.is_empty() && to.metadata().unwrap().len() == p.total);
        std::fs::remove_file(&to).unwrap();
    }
}
