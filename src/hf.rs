//! Recherche en direct dans Hugging Face.

use serde::Deserialize;

use crate::win::https_get;

const HOST: &str = "huggingface.co";

#[derive(Clone, Debug)]
pub struct Repo {
    pub id: String,
    pub downloads: u64,
    pub likes: u64,
    pub task: String,
    pub gated: bool,
    pub gguf: bool,
    /// Milliards de paramètres au total et réellement lus par mot, si le nom ou la fiche les donne.
    pub params: Option<(f32, f32)>,
}

/// Une variante téléchargeable : un niveau de compression.
#[derive(Clone, Debug, PartialEq)]
pub struct Quant {
    pub name: String,
    /// Go (10⁹ octets), morceaux additionnés.
    pub size: f32,
    pub parts: u32,
    /// Étiquette comprise par « ollama run hf.co/... ». Absente si le modèle est en plusieurs morceaux.
    pub tag: Option<String>,
    pub files: Vec<File>,
    /// Module de vision qui accompagne le modèle.
    pub mmproj: Option<File>,
}

/// Un fichier d'un dépôt et son empreinte.
#[derive(Clone, Debug, PartialEq)]
pub struct File {
    pub path: String,
    pub size: u64,
    pub sha: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Sort {
    Trending,
    Downloads,
    Likes,
    Recent,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Query {
    pub text: String,
    pub sort: Sort,
    /// Seulement les fichiers GGUF, ceux que lisent Ollama, LM Studio, Jan, etc.
    pub gguf: bool,
    pub free: bool,
    pub task: &'static str,
}

#[derive(Deserialize)]
struct ApiRepo {
    id: String,
    #[serde(default)]
    downloads: u64,
    #[serde(default)]
    likes: u64,
    #[serde(default)]
    pipeline_tag: Option<String>,
    #[serde(default)]
    gated: serde_json::Value,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    safetensors: Option<ApiTensors>,
}
#[derive(Deserialize)]
struct ApiTensors {
    #[serde(default)]
    total: u64,
}
#[derive(Deserialize)]
struct ApiFile {
    path: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    lfs: Option<ApiLfs>,
}
#[derive(Deserialize)]
struct ApiLfs {
    oid: String,
}
impl From<ApiFile> for File {
    fn from(f: ApiFile) -> File {
        File { path: f.path, size: f.size, sha: f.lfs.map(|l| l.oid).filter(|o| o.len() == 64) }
    }
}

pub fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn number(t: &str, unit: char) -> Option<f32> {
    let n = t.strip_suffix(unit)?;
    let n = n.strip_prefix('e').unwrap_or(n);
    if let Some((a, b)) = n.split_once('x') {
        return Some(a.parse::<f32>().ok()? * b.parse::<f32>().ok()?);
    }
    (n.starts_with(|c: char| c.is_ascii_digit())).then(|| n.parse().ok()).flatten()
}

/// Lit « 35B-A3B », « 8x7B », « 270M » dans un nom de modèle.
pub fn params_from_name(id: &str) -> Option<(f32, f32)> {
    let name = id.rsplit('/').next()?.to_lowercase();
    let mut total = None;
    let mut active = None;
    for t in name.split(['-', '_', ' ']) {
        if let Some(a) = t.strip_prefix('a').and_then(|x| number(x, 'b')) {
            active = active.or(Some(a));
        } else if let Some(b) = number(t, 'b').filter(|b| (0.01..5000.0).contains(b)) {
            total = total.or(Some(b));
        } else if let Some(m) = number(t, 'm').filter(|m| (10.0..1000.0).contains(m)) {
            total = total.or(Some(m / 1000.0));
        }
    }
    total.map(|t| (t, active.filter(|a| *a < t).unwrap_or(t)))
}

fn first_page(q: &Query) -> String {
    let mut words = q.text.trim().to_owned();
    if q.free {
        words = format!("{words} abliterated").trim().to_owned();
    }
    let mut p = String::from("/api/models?limit=50&direction=-1&sort=");
    p += match q.sort {
        Sort::Trending => "trendingScore",
        Sort::Downloads => "downloads",
        Sort::Likes => "likes",
        Sort::Recent => "createdAt",
    };
    if !words.is_empty() {
        p += &format!("&search={}", encode(&words));
    }
    let f: Vec<&str> = [if q.gguf { "gguf" } else { "" }, q.task].into_iter().filter(|x| !x.is_empty()).collect();
    if !f.is_empty() {
        p += &format!("&filter={}", f.join(","));
    }
    for e in ["downloads", "likes", "pipeline_tag", "gated", "tags"] {
        p += &format!("&expand[]={e}");
    }
    if !q.gguf {
        p += "&expand[]=safetensors";
    }
    p
}

fn parse_next(link: Option<&str>) -> Option<String> {
    let l = link?;
    let l = &l[l.find('<')? + 1..l.find('>')?];
    // On ne suit que l'API du même site.
    l.strip_prefix("https://huggingface.co").filter(|p| p.starts_with("/api/models?")).map(str::to_owned)
}

fn parse_repos(body: &str) -> Result<Vec<Repo>, String> {
    let v: Vec<ApiRepo> = serde_json::from_str(body).map_err(|_| "Réponse inattendue de Hugging Face.".to_owned())?;
    Ok(v.into_iter()
        .filter(|r| id_ok(&r.id))
        .map(|r| Repo {
            params: params_from_name(&r.id).or_else(|| {
                let n = r.safetensors.as_ref().map_or(0, |s| s.total) as f32 / 1e9;
                (n > 0.0).then_some((n, n))
            }),
            gguf: r.tags.iter().any(|t| t == "gguf"),
            gated: !matches!(r.gated, serde_json::Value::Bool(false) | serde_json::Value::Null),
            downloads: r.downloads,
            likes: r.likes,
            task: r.pipeline_tag.unwrap_or_default(),
            id: r.id,
        })
        .collect())
}

/// Une page de 50 résultats et l'adresse de la suivante.
pub fn search(q: &Query, next: Option<&str>) -> Result<(Vec<Repo>, Option<String>), String> {
    let path = next.map_or_else(|| first_page(q), str::to_owned);
    let (body, link) = https_get(HOST, &path)?;
    Ok((parse_repos(&body)?, parse_next(link.as_deref())))
}

/// Un identifiant sûr à placer dans une adresse ou une commande.
pub fn id_ok(s: &str) -> bool {
    !s.is_empty()
        && s.len() < 200
        && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_./:".contains(c))
        && !s.starts_with(['-', '/', '.'])
        && !s.contains("..")
}

/// « IQ4_XS », « Q4_K_M », « F16 » : les noms de compression reconnus.
fn is_quant(t: &str) -> bool {
    let u = t.to_uppercase();
    let q = u.strip_prefix("IQ").or_else(|| u.strip_prefix("TQ")).or_else(|| u.strip_prefix('Q'));
    q.is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit())) || matches!(u.as_str(), "F16" | "BF16" | "F32")
}

fn parse_files(body: &str) -> Result<Vec<Quant>, String> {
    let v: Vec<ApiFile> = serde_json::from_str(body).map_err(|_| "Réponse inattendue de Hugging Face.".to_owned())?;
    // (nom sans le numéro de morceau, taille, morceaux, à la racine)
    let mut g: Vec<(String, u64, u32, bool, Vec<File>)> = Vec::new();
    // Le module de vision le plus précis qui reste léger.
    let mut eyes: Vec<File> = vec![];
    for f in v {
        let Some(stem) = f.path.strip_suffix(".gguf") else { continue };
        let file = stem.rsplit('/').next().unwrap_or(stem);
        let low = stem.to_lowercase();
        // Un chemin inattendu ne doit jamais devenir un nom de fichier.
        if f.path.contains("..") || f.path.contains('\\') || f.path.contains(':') {
            continue;
        }
        if low.contains("mmproj") {
            eyes.push(f.into());
            continue;
        }
        // Modules d'appoint (vision, accélération), pas des modèles complets.
        if ["mmproj", "imatrix", "dflash", "/mtp-", "patch", "draft"].iter().any(|x| low.contains(x)) || low.starts_with("mtp") {
            continue;
        }
        let base = match file.rfind("-of-") {
            Some(i) if i >= 6 && file[..i].ends_with(|c: char| c.is_ascii_digit()) => &file[..i - 6],
            _ => file,
        };
        match g.iter_mut().find(|x| x.0 == base) {
            Some(x) => {
                x.1 += f.size;
                x.2 += 1;
                x.4.push(f.into());
            }
            None => g.push((base.to_owned(), f.size, 1, !f.path.contains('/'), vec![f.into()])),
        }
    }
    eyes.sort_by_key(|f| (!f.path.to_lowercase().contains("f16") || f.path.to_lowercase().contains("bf16"), f.size));
    let label = |s: &str| {
        let t = s.rsplit(['-', '.']).find(|t| is_quant(t));
        t.map(str::to_owned)
    };
    let labels: Vec<Option<String>> = g.iter().map(|x| label(&x.0)).collect();
    let mut out: Vec<Quant> = g
        .iter()
        .zip(&labels)
        .filter(|(x, _)| x.1 > 0)
        .map(|((base, size, parts, root, files), l)| {
            let unique = l.is_some() && labels.iter().filter(|o| *o == l).count() == 1;
            // Étiquette ambiguë : Ollama accepte aussi le nom complet du fichier.
            let tag = if unique { l.clone() } else { Some(format!("{base}.gguf")) };
            Quant {
                name: if unique { l.clone().unwrap_or_default() } else { base.clone() },
                size: *size as f32 / 1e9,
                parts: *parts,
                tag: tag.filter(|t| *parts == 1 && *root && id_ok(t)),
                files: {
                    let mut f = files.clone();
                    f.sort_by(|a, b| a.path.cmp(&b.path));
                    f
                },
                mmproj: eyes.first().cloned(),
            }
        })
        .collect();
    // Un fichier minuscule à côté d'un gros est un module d'appoint mal nommé.
    let top = out.iter().map(|q| q.size).fold(0.0, f32::max);
    out.retain(|q| q.size > top * 0.04);
    out.sort_by(|a, b| a.size.total_cmp(&b.size));
    Ok(out)
}

/// Tous les fichiers d'un dépôt, avec leur empreinte.
pub fn raw_files(id: &str) -> Result<Vec<File>, String> {
    if !id_ok(id) {
        return Err("Nom de modèle invalide.".into());
    }
    let (body, _) = https_get(HOST, &format!("/api/models/{id}/tree/main?recursive=true"))?;
    let v: Vec<ApiFile> = serde_json::from_str(&body).map_err(|_| "Réponse inattendue de Hugging Face.".to_owned())?;
    Ok(v.into_iter().map(File::from).collect())
}

pub fn files(id: &str) -> Result<Vec<Quant>, String> {
    if !id_ok(id) {
        return Err("Nom de modèle invalide.".into());
    }
    let (body, _) = https_get(HOST, &format!("/api/models/{id}/tree/main?recursive=true"))?;
    parse_files(&body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_sizes_in_names() {
        assert_eq!(params_from_name("unsloth/Qwen4-35B-A3B-GGUF"), Some((35.0, 3.0)));
        assert_eq!(params_from_name("x/Mixtral-8x7B-Instruct"), Some((56.0, 56.0)));
        assert_eq!(params_from_name("x/gemma-3-270m-it"), Some((0.27, 0.27)));
        assert_eq!(params_from_name("huihui-ai/Huihui-Qwen3.8-27B-abliterated-GGUF"), Some((27.0, 27.0)));
        assert_eq!(params_from_name("LoyalAI/loyal-6gb"), None);
    }

    #[test]
    fn unsafe_ids_are_refused() {
        for bad in ["", "a b", "x&calc", "a\"b", "../x", "-x", "a|b", "a%20", "a\nb"] {
            assert!(!id_ok(bad), "{bad}");
        }
        assert!(id_ok("hf.co/unsloth/Qwen4-35B-A3B-GGUF:Q4_K_M"));
    }

    #[test]
    fn groups_parts_and_skips_helpers() {
        let v = parse_files(
            r#"[{"path":"M-7B-Q4_K_M.gguf","size":4000000000},{"path":"M-7B-UD-Q8_0.gguf","size":7000000000},{"path":"M-7B-Q8_0.gguf","size":7100000000},
               {"path":"BF16/M-7B-BF16-00001-of-00002.gguf","size":8000000000},{"path":"BF16/M-7B-BF16-00002-of-00002.gguf","size":6000000000},
               {"path":"mmproj-F16.gguf","size":900000000},{"path":"README.md","size":10}]"#,
        )
        .unwrap();
        assert_eq!(v.len(), 4);
        assert_eq!((v[0].name.as_str(), v[0].tag.as_deref()), ("Q4_K_M", Some("Q4_K_M")));
        assert_eq!(v[1].tag.as_deref(), Some("M-7B-UD-Q8_0.gguf"));
        assert_eq!((v[3].size, v[3].parts, v[3].tag.clone()), (14.0, 2, None));
        assert!(v[3].files.len() == 2 && v[3].files[0].path.contains("00001-of"));
        assert_eq!(v[0].mmproj.as_ref().unwrap().path, "mmproj-F16.gguf");
    }

    /// Demande Internet : vérifie que l'API répond toujours comme prévu.
    #[test]
    fn live_search_and_files() {
        let q = Query { text: "qwen".into(), sort: Sort::Downloads, gguf: true, free: true, task: "" };
        let (v, next) = search(&q, None).unwrap();
        assert!(v.len() == 50 && v.iter().all(|r| r.gguf) && v[0].id.to_lowercase().contains("abliterated"));
        let (w, _) = search(&q, next.as_deref()).unwrap();
        assert!(!w.is_empty() && w[0].id != v[0].id, "la page 2 répète la page 1");
        let f = v.iter().take(5).find_map(|r| files(&r.id).ok().filter(|f| !f.is_empty())).unwrap();
        println!("{} résultats, {} : {:?}", v.len(), v[0].id, &f[0]);
        let all = Query { text: String::new(), sort: Sort::Trending, gguf: false, free: false, task: "text-to-image" };
        assert_eq!(search(&all, None).unwrap().0.len(), 50);
    }
}
