//! Hugging Face vu d'un téléphone : l'adresse à interroger, puis le tri de la réponse. Seul ce que CStudio sait lancer
//! et que la mémoire du téléphone accepte est montré. L'application se charge d'aller chercher les pages.

use crate::catalogue::{self, Card, Fit, IMAGE, Part, TEXT, VOICE, address, fit};
use serde_json::{Value, json};

const API: &str = "https://huggingface.co/api/models";
/// Les architectures de texte du moteur, sans celles qui n'existent qu'en trop gros pour un téléphone.
const HEAVY: &[&str] = &["gpt-oss", "qwen3moe"];
/// Octets par paramètre d'un modèle de texte réduit à 4 bits, un peu au-dessus de ce qu'on observe.
const PACKED: f64 = 0.65;

fn escape(s: &str) -> String {
    s.trim().bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// La page à demander. `free` : les modèles sans censure.
pub fn address_of(kind: &str, free: bool, words: &str, sort: &str, total: u64) -> Result<String, String> {
    let sort = match sort {
        "" | "tendance" => "trendingScore",
        "telechargements" => "downloads",
        "aimes" => "likes",
        "recents" => "createdAt",
        _ => return Err("Tri inconnu.".into()),
    };
    let words = words.trim();
    // Hugging Face cherche dans le nom des dépôts : le mot de la famille s'ajoute à ceux de l'utilisateur.
    let (family, filter) = match kind {
        TEXT if free => ("abliterated", format!("&filter=gguf&num_parameters=min:{LEAST},max:{}", params(total))),
        TEXT => ("", format!("&filter=gguf&num_parameters=min:{LEAST},max:{}", params(total))),
        VOICE => ("zonos3", "&filter=gguf".into()),
        IMAGE => ("", "&filter=stable-diffusion".into()),
        _ => return Err("Genre inconnu.".into()),
    };
    let search = if words.to_lowercase().contains(family) { words.to_owned() } else { format!("{family} {words}") };
    let search = if search.trim().is_empty() { String::new() } else { format!("&search={}", escape(&search)) };
    let seen: String = ["gguf", "downloads", "likes", "gated", "tags", "createdAt", "siblings"].iter().map(|k| format!("&expand[]={k}")).collect();
    Ok(format!("{API}?limit=100&direction=-1&sort={sort}{filter}{search}{seen}"))
}

/// En dessous, ce n'est plus un modèle avec qui discuter : des fragments, des modèles de son ou d'essai.
const LEAST: u64 = 250_000_000;
/// En dessous, un modèle invente souvent : mieux vaut le dire avant l'installation.
const SHAKY: u64 = 1_500_000_000;
/// Paramètres au plus, pour un modèle de texte.
fn params(total: u64) -> u64 {
    ((catalogue::largest(total) as f64 / PACKED) as u64).max(LEAST)
}

/// Un nom de dépôt « auteur/nom » sans surprise : il entre dans une adresse.
fn repo(s: &str) -> Option<(&str, &str)> {
    let ok = |s: &str| !s.is_empty() && s.len() <= 100 && !s.contains("..") && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b));
    s.split_once('/').filter(|(a, n)| ok(a) && ok(n))
}

pub fn address_of_repo(id: &str) -> Result<String, String> {
    repo(id).map(|_| format!("{API}/{id}?blobs=true")).ok_or_else(|| "Nom de dépôt invalide.".into())
}

/// La page suivante, telle que l'annonce l'en-tête `Link`.
pub fn next(link: &str) -> Option<&str> {
    let l = link.split(',').find(|l| l.contains("rel=\"next\""))?;
    let u = l.split_once('<')?.1.split_once('>')?.0;
    u.starts_with(&format!("{API}?")).then_some(u)
}

fn tags(m: &Value) -> impl Iterator<Item = &str> {
    m["tags"].as_array().into_iter().flatten().filter_map(Value::as_str)
}
fn names(m: &Value) -> impl Iterator<Item = &str> {
    m["siblings"].as_array().into_iter().flatten().filter_map(|s| s["rfilename"].as_str())
}

/// Un nom qui se lit : sans l'auteur recopié ni les mentions de format.
fn title(name: &str) -> String {
    let mut s = name.replace(['_', '-'], " ");
    for end in [" GGUF", " gguf", " i1"] {
        s = s.strip_suffix(end).unwrap_or(&s).into();
    }
    s
}

/// Les dépôts d'une page que ce téléphone peut utiliser, et combien ont été écartés.
pub fn sorted(page: &str, kind: &str, total: u64) -> Result<Value, String> {
    let list: Vec<Value> = serde_json::from_str(page).map_err(|_| "Hugging Face a renvoyé une réponse illisible. Réessaie.")?;
    let all = list.len();
    // Les copies d'une même voix chez d'autres auteurs n'apportent rien : la plus haute dans la liste reste.
    let mut heard = std::collections::HashSet::from(["zonos3-mini".to_owned()]);
    let v: Vec<Value> = list
        .iter()
        .filter_map(|m| {
            let id = m["id"].as_str()?;
            let (author, name) = repo(id)?;
            // Un accès à demander ne se fait pas depuis le téléphone ; les dépôts pour adultes ne sont pas proposés.
            if m["gated"].as_bool() != Some(false) || tags(m).any(|t| t == "not-for-all-audiences") {
                return None;
            }
            let count = m["gguf"]["total"].as_u64().unwrap_or(0);
            let (size, verdict) = match kind {
                TEXT => {
                    let arch = m["gguf"]["architecture"].as_str()?;
                    if count < LEAST || !cstudio::model::ARCHS.contains(&arch) || HEAVY.contains(&arch) || !names(m).any(text_file) {
                        return None;
                    }
                    let size = (count as f64 * PACKED) as u64;
                    (size, fit(TEXT, size, total))
                }
                VOICE => {
                    if !VOICE_FILES.iter().all(|f| names(m).any(|n| n.ends_with(f))) || !heard.insert(name.to_lowercase()) {
                        return None;
                    }
                    (0, Fit::Good)
                }
                IMAGE => {
                    if tags(m).any(|t| ["lora", "controlnet", "stable-diffusion-xl"].contains(&t) || t.contains("XL") || t.contains("base_model:adapter")) || !names(m).any(|n| image_file(id, n)) {
                        return None;
                    }
                    (0, Fit::Good)
                }
                _ => return None,
            };
            (verdict != Fit::TooBig).then(|| {
                json!({
                    "depot": id, "nom": title(name), "auteur": author, "fragile": kind == TEXT && count < SHAKY, "taille": size,
                    "verdict": if kind == TEXT { verdict.id() } else { "" }, "telechargements": m["downloads"].as_u64().unwrap_or(0), "aimes": m["likes"].as_u64().unwrap_or(0),
                })
            })
        })
        .collect();
    Ok(json!({"ecartes": all - v.len(), "depots": v}))
}

/// Les fichiers d'une voix ZONOS3, tels que ses auteurs les nomment.
const VOICE_FILES: [&str; 3] = ["backbone-ptq.gguf", "zac-keep2.gguf", "steer.gguf"];

/// Les compressions que le moteur sait lire, de la meilleure pour un téléphone à la moins utile, et ce qu'elles valent.
const PACKS: &[(&str, &str)] = &[
    ("PQ2_0", "Très compact, prévu ainsi par ses auteurs."),
    ("Q4_K_M", "Le bon équilibre entre qualité et taille."),
    ("Q4_K_S", "Un peu plus léger que le Q4_K_M."),
    ("Q4_K_XL", "Le bon équilibre entre qualité et taille."),
    ("Q4_0", "Bon équilibre, format plus ancien."),
    ("Q5_K_M", "Un peu plus fidèle, un peu plus lent."),
    ("Q5_K_S", "Un peu plus fidèle, un peu plus lent."),
    ("Q5_0", "Un peu plus fidèle, format plus ancien."),
    ("Q3_K_L", "Plus léger, moins précis."),
    ("Q3_K_M", "Plus léger, moins précis."),
    ("Q3_K_S", "Plus léger, moins précis."),
    ("Q6_K", "Très fidèle, plus lourd."),
    ("Q8_0", "Presque identique à l'original, lourd et lent."),
    ("Q2_K_L", "Le plus léger, qualité nettement réduite."),
    ("Q2_K", "Le plus léger, qualité nettement réduite."),
    ("BF16", "L'original, bien trop lourd pour ce qu'il apporte."),
    ("F16", "L'original, bien trop lourd pour ce qu'il apporte."),
];

fn stem(path: &str) -> &str {
    let n = path.rsplit('/').next().unwrap_or(path);
    n.rsplit_once('.').map_or(n, |x| x.0)
}

/// La place dans `PACKS`, d'après la fin du nom.
fn pack(path: &str) -> Option<usize> {
    let up = stem(path).to_uppercase();
    PACKS.iter().position(|(p, _)| up.strip_suffix(p).is_some_and(|r| r.is_empty() || r.ends_with(['-', '.', '_']) && !r.ends_with("IQ_") && !r.ends_with("-MTP-")))
        .or_else(|| up.contains("-PQ2_0-").then_some(0))
}
fn text_file(path: &str) -> bool {
    let low = path.to_lowercase();
    low.ends_with(".gguf") && !["mmproj", "-of-0", "imatrix", "draft", "vocab"].iter().any(|w| low.contains(w)) && pack(path).is_some()
}
/// Un Stable Diffusion 1.5 d'un seul tenant, d'après son chemin. Le début du fichier tranchera.
fn image_file(repo: &str, path: &str) -> bool {
    let low = format!("{repo}/{path}").to_lowercase();
    let not = ["xl", "inpaint", "lora", "vae", "unet", "text_encoder", "safety_checker", "transformer", "controlnet", "refiner", "vpred", "v-pred", "v_pred", "embedding", "-of-0", "sd3", "flux", "instruct", "768", "zimage", "diffusion-3", "diffusion-2", "sd2", "z-image", "lumina", "animatediff", "pony", "hyper-sd", "nsfw", "porn", "hentai", "nude"];
    (low.ends_with(".gguf") || low.ends_with(".safetensors")) && !not.iter().any(|w| low.contains(w))
}

/// Les versions installables d'un dépôt, la conseillée d'abord. Ce qui dépasse la mémoire du téléphone n'y est pas.
pub fn offers(page: &str, kind: &str, total: u64) -> Result<Value, String> {
    let m: Value = serde_json::from_str(page).map_err(|_| "Hugging Face a renvoyé une réponse illisible. Réessaie.")?;
    let id = m["id"].as_str().unwrap_or("");
    let (_, name) = repo(id).ok_or("Nom de dépôt invalide.")?;
    let rev = m["sha"].as_str().filter(|s| s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())).ok_or("Ce dépôt n'a pas de version publiée.")?;
    let files: Vec<(&str, u64, &str)> = m["siblings"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| Some((s["rfilename"].as_str()?, s["size"].as_u64()?, s["lfs"]["sha256"].as_str().filter(|h| h.len() == 64)?)))
        .collect();
    let mut v: Vec<(usize, Card, &str, &str)> = vec![];
    match kind {
        TEXT => v.extend(files.iter().filter(|f| text_file(f.0)).filter_map(|f| {
            let at = pack(f.0)?;
            Some((at, single(TEXT, name, id, rev, f), PACKS[at].0, PACKS[at].1))
        })),
        IMAGE => v.extend(files.iter().filter(|f| image_file(id, f.0) && (900_000_000..5_000_000_000).contains(&f.1)).map(|f| {
            let low = format!("{id}/{}", f.0).to_lowercase();
            let has = |w: &[&str]| w.iter().any(|w| low.contains(w));
            let mut c = single(IMAGE, stem(f.0), id, rev, f);
            let lcm = has(&["lcm"]);
            (c.etapes, c.guide, c.lcm) = if lcm { (4, 1.5, true) } else if has(&["turbo", "lightning", "hyper"]) { (6, 1.5, false) } else { (20, 7.0, false) };
            // Les modèles rapides d'abord, puis les plus légers.
            let at = usize::from(c.etapes > 6) * 100_000 + (f.1 >> 20) as usize;
            (at, c, "", if at < 100_000 { "Rapide : quelques étapes suffisent." } else { "Lent sur un téléphone : il lui faut vingt étapes par image." })
        })),
        VOICE => {
            let own = VOICE_FILES.map(|n| files.iter().find(|f| f.0.ends_with(n)));
            if let [Some(a), Some(b), Some(c)] = own {
                let (what, key) = ("Les mêmes douze voix, dites par ce modèle.", &a.2[..8]);
                v.push((0, catalogue::voice(&key_of(name, key), &title(name), what, id, rev, [*a, *b, *c]), "", what));
            }
        }
        _ => {}
    }
    v.sort_by_key(|x| x.0);
    let judged: Vec<_> = v.into_iter().map(|x| (fit(kind, x.1.size(), total), x)).filter(|x| x.0 != Fit::TooBig).collect();
    // Celle qui tient à l'aise passe avant une meilleure qui serrerait la mémoire.
    let best = judged.iter().position(|x| x.0 == Fit::Good).unwrap_or(0);
    let mut out: Vec<Value> = judged
        .iter()
        .enumerate()
        .map(|(i, (f, (_, c, pack, what)))| json!({"fiche": c, "version": pack, "description": what, "taille": c.size(), "verdict": f.id(), "conseille": i == best}))
        .collect();
    if best > 0 && best < out.len() {
        out[..=best].rotate_right(1);
    }
    Ok(json!({"depot": id, "licence": m["cardData"]["license"], "offres": out}))
}

/// Un identifiant lisible et unique : il sert de nom de fichier.
fn key_of(name: &str, sha: &str) -> String {
    let s: String = name.chars().filter(|c| c.is_ascii_alphanumeric() || "-_.".contains(*c)).take(70).collect();
    format!("{}-{sha}", s.trim_start_matches('.'))
}
fn single(kind: &str, name: &str, repo: &str, rev: &str, f: &(&str, u64, &str)) -> Card {
    let id = key_of(stem(f.0), &f.2[..8]);
    let ext = if f.0.to_lowercase().ends_with(".safetensors") { "safetensors" } else { "gguf" };
    let what = pack(f.0).filter(|_| kind == TEXT).map_or(String::new(), |p| format!(", version {}", PACKS[p].0));
    Card {
        nom: title(name),
        description: format!("Depuis {repo}{what}."),
        genre: kind.into(),
        depot: repo.into(),
        fichiers: vec![Part { nom: format!("{id}.{ext}"), adresse: address(repo, rev, f.0), taille: f.1, sha256: f.2.into() }],
        id,
        ..Default::default()
    }
}

/// Une fiche revenue de l'interface ou relue sur le disque : ses noms restent des noms, ses adresses vont chez Hugging Face.
pub fn sound(c: &Card) -> bool {
    [TEXT, VOICE, IMAGE].contains(&c.genre.as_str())
        && crate::plain(&c.id).is_ok()
        && !c.fichiers.is_empty()
        && c.fichiers.iter().all(|p| crate::plain(&p.nom).is_ok() && p.nom.starts_with(&c.id) && p.taille > 0 && p.sha256.len() == 64 && p.adresse.starts_with("https://huggingface.co/"))
        && (c.genre != VOICE || c.fichiers.len() == 13)
}

#[cfg(test)]
mod tests {
    use super::*;
    const GO8: u64 = 8 << 30;

    #[test]
    fn the_question_asked_to_hugging_face() {
        let a = address_of(TEXT, true, "qwen 4b&x", "telechargements", GO8).unwrap();
        assert!(a.contains("search=abliterated%20qwen%204b%26x&") && a.contains("sort=downloads") && a.contains("num_parameters=min:"), "{a}");
        assert!(!address_of(TEXT, false, " ", "", GO8).unwrap().contains("search="));
        assert!(address_of(VOICE, false, "Zonos3 small", "", GO8).unwrap().contains("search=Zonos3%20small&"));
        assert!(address_of(TEXT, false, "", "x", GO8).is_err() && address_of("video", false, "", "", GO8).is_err());
        assert!(address_of_repo("a/b").is_ok() && ["a", "a/b/c", "a/../b", "a/b?x", "../b"].iter().all(|r| address_of_repo(r).is_err()));
        assert_eq!(next("<https://huggingface.co/api/models?cursor=x>; rel=\"next\""), Some("https://huggingface.co/api/models?cursor=x"));
        assert_eq!(next("<https://ailleurs.example/api/models?cursor=x>; rel=\"next\""), None);
    }

    #[test]
    fn only_what_the_phone_can_run_is_listed() {
        let m = |id: &str, arch: &str, n: u64, gated: Value, tag: &str| json!({"id": id, "gguf": {"architecture": arch, "total": n}, "gated": gated, "tags": [tag], "siblings": [{"rfilename": "a-Q4_K_M.gguf"}], "downloads": 5, "likes": 1});
        let no = json!(false);
        let page = json!([
            m("a/Bon-4B-GGUF", "qwen35", 4_200_000_000, no.clone(), ""), m("a/gros", "qwen35", 30_000_000_000, no.clone(), ""), m("a/inconnu", "gemma9", 1_000_000_000, no.clone(), ""),
            m("a/ferme", "qwen35", 1_000_000_000, json!("auto"), ""), m("a/adulte", "qwen35", 1_000_000_000, no, "not-for-all-audiences"),
        ]);
        let r = sorted(&page.to_string(), TEXT, GO8).unwrap();
        assert_eq!((r["ecartes"].as_u64(), r["depots"].as_array().unwrap().len()), (Some(4), 1));
        assert_eq!((r["depots"][0]["nom"].as_str(), r["depots"][0]["verdict"].as_str()), (Some("Bon 4B"), Some("juste")));
        let tiny = json!([m("a/mini", "qwen35", 750_000_000, json!(false), "")]);
        assert!(r["depots"][0]["fragile"] == false && sorted(&tiny.to_string(), TEXT, GO8).unwrap()["depots"][0]["fragile"] == true);
        assert!(sorted("{}", TEXT, GO8).is_err());
    }

    fn repo_page(id: &str, files: &[(&str, u64)]) -> String {
        let f: Vec<Value> = files.iter().enumerate().map(|(i, (n, s))| json!({"rfilename": n, "size": s, "lfs": {"sha256": format!("{i:064x}")}})).collect();
        json!({"id": id, "sha": "ab".repeat(20), "siblings": f}).to_string()
    }

    #[test]
    fn the_best_version_comes_first() {
        let p = repo_page("m/Essai-2B-GGUF", &[
            ("Essai-2B.IQ4_XS.gguf", 1_100_000_000), ("Essai-2B.Q2_K.gguf", 900_000_000), ("Essai-2B.Q4_K_M.gguf", 1_270_000_000), ("Essai-2B.Q8_0.gguf", 2_000_000_000),
            ("Essai-2B.f16.gguf", 3_770_000_000), ("Essai-2B.mmproj-Q8_0.gguf", 364_000_000), ("gros-Q4_K_M-00001-of-00002.gguf", 1_000_000_000), ("README.md", 10),
        ]);
        let of = |go: u64| -> Vec<String> { offers(&p, TEXT, go << 30).unwrap()["offres"].as_array().unwrap().iter().map(|o| o["version"].as_str().unwrap().to_owned()).collect() };
        assert_eq!(of(8), ["Q4_K_M", "Q8_0", "Q2_K", "F16"]);
        assert_eq!(of(4), ["Q2_K", "Q4_K_M"]);
        let o = offers(&p, TEXT, GO8).unwrap()["offres"][0].clone();
        assert_eq!(o["conseille"], true);
        let c: Card = serde_json::from_value(o["fiche"].clone()).unwrap();
        assert!(sound(&c) && c.nom == "Essai 2B" && c.fichiers[0].adresse.ends_with("/Essai-2B.Q4_K_M.gguf"), "{c:?}");
        let bad = |f: &dyn Fn(&mut Card)| {
            let mut x = c.clone();
            f(&mut x);
            !sound(&x)
        };
        assert!(bad(&|x| x.fichiers[0].nom = "../x".into()) && bad(&|x| x.fichiers[0].adresse = "http://a".into()) && bad(&|x| x.genre = "autre".into()));
    }

    #[test]
    fn pictures_and_voices_are_recognised_by_name() {
        let p = repo_page("l/dreamshaper-8-lcm", &[("unet/model.safetensors", 1_700_000_000), ("lent_fp16.safetensors", 2_100_000_000), ("DreamShaper8_LCM_INPAINTING.safetensors", 2_100_000_000), ("vae.safetensors", 300_000_000)]);
        let o = offers(&p, IMAGE, GO8).unwrap()["offres"].clone();
        assert!(o.as_array().unwrap().len() == 1 && o[0]["fiche"]["lcm"] == true && o[0]["fiche"]["fichiers"][0]["nom"].as_str().unwrap().ends_with(".safetensors"), "{o}");
        let v = repo_page("z/ZONOS3-Mini-Vif", &[("gguf/backbone-ptq.gguf", 663_000_000), ("gguf/zac-keep2.gguf", 452_000_000), ("gguf/steer.gguf", 204_960)]);
        let o = offers(&v, VOICE, GO8).unwrap()["offres"].clone();
        assert!(sound(&serde_json::from_value(o[0]["fiche"].clone()).unwrap()), "{o}");
        assert_eq!(["x-Q4_K_M.gguf", "x.f16.gguf", "x-IQ4_K_M.gguf", "x-UD-Q4_K_XL.gguf", "x-PQ2_0-MTP-Q8_0.gguf", "x-Q4_1.gguf"].map(|n| pack(n).map(|i| PACKS[i].0)), [Some("Q4_K_M"), Some("F16"), None, Some("Q4_K_XL"), Some("PQ2_0"), None]);
    }

    /// Avec de vraies pages : `cargo test -- --ignored --nocapture`, réseau et `curl` nécessaires.
    #[test]
    #[ignore = "interroge Hugging Face"]
    fn real_pages() {
        let get = |u: &str| String::from_utf8(std::process::Command::new("curl").args(["-sg", "-m", "30", u]).output().unwrap().stdout).unwrap();
        for (kind, free, words, sort) in [(TEXT, false, "", ""), (TEXT, true, "", "telechargements"), (TEXT, false, "llama 3.2", "telechargements"), (VOICE, false, "", "telechargements"), (IMAGE, false, "", "telechargements"), (IMAGE, false, "lcm", "telechargements")] {
            let r = sorted(&get(&address_of(kind, free, words, sort, GO8).unwrap()), kind, GO8).unwrap();
            let v = r["depots"].as_array().unwrap();
            println!("== {kind} {free} « {words} » : {} gardés, {} écartés", v.len(), r["ecartes"]);
            v.iter().take(12).for_each(|d| println!("   {} | {} | {}", d["depot"], d["verdict"], d["telechargements"]));
            for d in v.iter().take(2) {
                let o = offers(&get(&address_of_repo(d["depot"].as_str().unwrap()).unwrap()), kind, GO8).unwrap();
                o["offres"].as_array().unwrap().iter().take(4).for_each(|o| println!("      - {} {} {} {} {}", o["fiche"]["id"], o["version"], o["taille"], o["verdict"], o["conseille"]));
            }
        }
    }
}
