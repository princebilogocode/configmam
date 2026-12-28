//! Installer un modèle de texte vers Ollama, LM Studio et CStudio : un seul téléchargement, partagé entre eux.

use super::*;
use super::flux::Source;
use crate::ai::{self, Budget, Fit, Level};
use crate::hf::{File, Quant, id_ok};

pub const OLLAMA: usize = 0;
pub const LMSTUDIO: usize = 1;
pub const CSTUDIO: usize = 2;
pub const NAMES: [&str; 3] = ["Ollama", "LM Studio", "CStudio"];

#[derive(Clone, Debug)]
pub enum From {
    /// Bibliothèque Ollama, « qwen3:4b ».
    Library,
    Hub { repo: String, quant: Quant },
}

#[derive(Clone, Debug)]
pub struct Item {
    pub name: String,
    /// Ce que comprend « ollama pull ». Absent si Ollama ne sait pas le prendre.
    pub ollama: Option<String>,
    /// Go
    pub size: f32,
    pub from: From,
}

impl Item {
    pub fn library(name: &str, id: &str, size: f32) -> Item {
        Item { name: name.into(), ollama: Some(id.into()), size, from: From::Library }
    }
    pub fn hub(repo: &str, q: &Quant) -> Item {
        Item { name: repo.rsplit('/').next().unwrap_or(repo).into(), ollama: q.tag.as_ref().map(|t| format!("hf.co/{repo}:{t}")), size: q.size, from: From::Hub { repo: repo.into(), quant: q.clone() } }
    }
    pub fn key(&self) -> String {
        match &self.from {
            From::Library => format!("texte {}", self.ollama.as_deref().unwrap_or(&self.name)),
            From::Hub { repo, quant } => format!("texte {repo} {}", quant.name),
        }
    }
    /// Nom du modèle une fois dans CStudio.
    pub fn id(&self) -> String {
        match &self.from {
            From::Library => clean(self.ollama.as_deref().unwrap_or(&self.name)),
            From::Hub { quant, .. } => quant.files.first().map_or_else(|| clean(&self.name), |f| stem(&f.path)),
        }
    }
}

fn stem(path: &str) -> String {
    clean(path.rsplit('/').next().unwrap_or(path).trim_end_matches(".gguf"))
}
/// Un nom sans danger pour un fichier Windows.
pub fn clean(s: &str) -> String {
    let t: String = s.chars().map(|c| if c.is_ascii_alphanumeric() || "-_.".contains(c) { c } else { '-' }).collect();
    t.trim_matches(['.', '-']).to_owned()
}

/// Familles dont notre moteur sait laisser les experts sur le SSD, reconnues à leur nom.
pub fn from_disk(name: &str) -> bool {
    let n = name.to_lowercase().replace([' ', '_'], "-");
    if n.contains("gpt-oss") {
        return true;
    }
    let q3 = (n.contains("qwen3-") || n.contains("qwen3:") || n.contains("qwen-3-")) && !["next", "vl", "omni", "embed", "rerank"].iter().any(|x| n.contains(x));
    q3 && ["30b", "235b", "480b", "a3b", "a22b", "a35b"].iter().any(|x| n.contains(x))
}

/// Place le verdict « réparti jusqu'au SSD » là où la mémoire seule ne suffit pas.
pub fn with_disk(f: Fit, name: &str) -> Fit {
    if f.level == Level::No && !f.min_vram && from_disk(name) { Fit { level: Level::Slow, speed: None, disk: true, free_up: 0.0, ..f } } else { f }
}

/// Le logiciel le plus adapté, et pourquoi.
pub fn best(f: &Fit, installed: [bool; 3], can: [bool; 3], b: &Budget) -> (usize, &'static str) {
    if f.disk {
        return (CSTUDIO, "le seul des trois à répartir ce modèle jusqu'au SSD : il dépasse ta mémoire");
    }
    if installed[OLLAMA] && can[OLLAMA] {
        return (OLLAMA, "déjà installé, et ce modèle tient dans ta mémoire");
    }
    if installed[LMSTUDIO] && b.ram + b.vram > 14.0 {
        return (LMSTUDIO, "déjà installé, et ta machine a la mémoire qu'il conseille");
    }
    (CSTUDIO, "rien d'autre à installer, et il prend le moteur de ta carte")
}

/// Où ce modèle se trouve déjà.
pub fn already(i: &Item, s: &Studio, l: Option<&ai::Local>) -> [bool; 3] {
    let full = |n: &str| if n.rsplit('/').next().unwrap_or(n).contains(':') { n.to_lowercase() } else { format!("{}:latest", n.to_lowercase()) };
    let ollama = i.ollama.as_deref().map(full).is_some_and(|n| l.is_some_and(|l| l.models.iter().any(|m| full(&m.0) == n)));
    let id = i.id();
    [ollama, in_lmstudio(&lmstudio_dir(), i), lock(&s.0.models).iter().any(|m| m.id == id)]
}

/// Présence des trois destinations sur ce PC.
pub fn present(l: Option<&ai::Local>) -> [bool; 3] {
    let at = |n: &str| ai::TOOLS.iter().position(|t| t.name == n).and_then(|i| l?.installed.get(i).copied()).unwrap_or(false);
    [at("Ollama"), at("LM Studio"), true]
}

fn home() -> PathBuf {
    crate::win::home()
}

/// Dossier des modèles de LM Studio : celui de ses réglages, sinon celui par défaut.
fn lmstudio_dir() -> PathBuf {
    let root = home().join(".lmstudio");
    std::fs::read(root.join("settings.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| v["downloadsFolder"].as_str().map(PathBuf::from))
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| root.join("models"))
}

/// LM Studio range ses modèles par auteur puis par dépôt.
fn lmstudio_place(root: &Path, i: &Item) -> PathBuf {
    let id = i.id();
    let (who, repo) = match &i.from {
        From::Hub { repo, .. } => repo.split_once('/').unwrap_or(("configmam", repo)),
        From::Library => ("ollama", id.as_str()),
    };
    root.join(clean(who)).join(clean(repo))
}

/// Vrai si toutes les parties de cette version sont chez LM Studio, sous notre nom ou celui du dépôt.
fn in_lmstudio(root: &Path, i: &Item) -> bool {
    let dir = lmstudio_place(root, i);
    dir.join(format!("{}.gguf", i.id())).is_file() && !matches!(&i.from, From::Hub { quant, .. } if quant.files.len() > 1)
        || matches!(&i.from, From::Hub { quant, .. } if !quant.files.is_empty() && quant.files.iter().all(|f| dir.join(f.path.rsplit('/').next().unwrap_or(&f.path)).is_file()))
}

/// Même fichier à deux endroits sans occuper deux fois la place, si les deux sont sur le même disque.
fn share(t: &Ticket, src: &Path, dst: &Path) -> Result<(), String> {
    if dst.exists() {
        return Ok(());
    }
    let dir = dst.parent().ok_or("Dossier invalide.")?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    if std::fs::hard_link(src, dst).is_ok() {
        return Ok(());
    }
    let total = std::fs::metadata(src).map_err(|e| e.to_string())?.len();
    room(dir, total)?;
    t.note("Copie sur l'autre disque");
    let tmp = dst.with_extension("partiel");
    let copy = || -> std::io::Result<bool> {
        let (mut a, mut b) = (std::fs::File::open(src)?, std::fs::File::create(&tmp)?);
        let mut buf = vec![0; 4 << 20];
        let mut done = 0;
        loop {
            let n = a.read(&mut buf)?;
            if n == 0 {
                b.sync_all()?;
                return Ok(true);
            }
            b.write_all(&buf[..n])?;
            done += n as u64;
            if !t.progress(done, total) {
                return Ok(false);
            }
        }
    };
    match copy() {
        Ok(true) => std::fs::rename(&tmp, dst).map_err(|e| e.to_string()),
        r => {
            let _ = std::fs::remove_file(&tmp);
            Err(r.map_or_else(|e| format!("Copie impossible : {e}"), |_| win::STOPPED.into()))
        }
    }
}

struct Manifest {
    model: File,
    vision: Option<File>,
}

/// « qwen3:4b » → (« library/qwen3 », « 4b »)
fn library_path(id: &str) -> Option<(String, String)> {
    if !id_ok(id) || id.starts_with("hf.co/") {
        return None;
    }
    let (name, tag) = id.split_once(':').unwrap_or((id, "latest"));
    Some((if name.contains('/') { name.to_owned() } else { format!("library/{name}") }, tag.to_owned()))
}

fn manifest(body: &str) -> Result<Manifest, String> {
    let v: Value = serde_json::from_str(body).map_err(|_| "Fiche illisible.")?;
    let layer = |kind: &str| {
        v["layers"].as_array()?.iter().find(|l| l["mediaType"].as_str().is_some_and(|m| m.ends_with(kind))).and_then(|l| {
            let sha = l["digest"].as_str()?.strip_prefix("sha256:").filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))?;
            Some(File { path: format!("sha256-{sha}"), size: l["size"].as_u64()?, sha: Some(sha.to_owned()) })
        })
    };
    Ok(Manifest { model: layer("image.model").ok_or("Ce modèle n'existe que dans le format propre à Ollama. Choisis sa version Hugging Face.")?, vision: layer("image.projector") })
}

fn ollama_store() -> PathBuf {
    std::env::var_os("OLLAMA_MODELS").map(PathBuf::from).unwrap_or_else(|| home().join(".ollama").join("models"))
}

/// Les fichiers d'un modèle déjà dans Ollama.
fn ollama_blobs(id: &str) -> Option<(PathBuf, Option<PathBuf>)> {
    let root = ollama_store();
    let file = match id.strip_prefix("hf.co/") {
        Some(r) => {
            let (n, t) = r.split_once(':')?;
            root.join("manifests").join("hf.co").join(n).join(t)
        }
        None => {
            let (n, t) = library_path(id)?;
            root.join("manifests").join("registry.ollama.ai").join(n).join(t)
        }
    };
    let m = manifest(&std::fs::read_to_string(file).ok()?).ok()?;
    let at = |f: File| Some(root.join("blobs").join(f.path)).filter(|p| p.is_file());
    Some((at(m.model)?, m.vision.and_then(at)))
}

/// Demande à Ollama de télécharger, en suivant sa progression.
fn ollama_pull(t: &Ticket, id: &str) -> Result<(), String> {
    if !id_ok(id) {
        return Err("Nom de modèle invalide.".into());
    }
    t.note("Téléchargement par Ollama");
    let up = || call(11434, "GET", "/api/version", None, Duration::from_secs(2)).is_ok();
    if !up() {
        #[cfg(windows)]
        {
            let exe = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join(r"Programs\Ollama\ollama.exe");
            let _ = win::hidden(if exe.is_file() { exe } else { "ollama".into() }).arg("serve").stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn();
        }
        #[cfg(target_os = "macos")]
        {
            // L'application Ollama démarre son serveur ; la version Homebrew lance `ollama serve`.
            let brew = ["/opt/homebrew/bin/ollama", "/usr/local/bin/ollama"].into_iter().map(PathBuf::from).find(|p| p.is_file());
            let mut c = match brew {
                Some(b) => {
                    let mut c = win::hidden(b);
                    c.arg("serve");
                    c
                }
                None => {
                    let mut c = win::hidden("/usr/bin/open");
                    c.args(["-a", "Ollama"]);
                    c
                }
            };
            let _ = c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn();
        }
        let s = Instant::now();
        while !up() {
            if s.elapsed() > Duration::from_secs(20) || t.stopped() {
                return Err("Ollama ne répond pas. Ouvre-le, puis réessaie.".into());
            }
            std::thread::sleep(Duration::from_millis(300));
        }
    }
    let (code, r) = send(11434, "POST", "/api/pull", Some(&json!({"model": id})), Duration::from_secs(1800))?; // sa vérification finale est longue et muette
    let mut ok = false;
    let mut checking = false;
    for l in r.lines() {
        let Ok(v) = serde_json::from_str::<Value>(&l.map_err(|e| format!("Ollama ne répond plus : {e}"))?) else { continue };
        if let Some(m) = message(&v) {
            return Err(format!("Ollama : {m}"));
        }
        ok |= v["status"] == "success";
        if !checking && v["status"].as_str().is_some_and(|s| s.starts_with("verifying")) {
            checking = true;
            t.note("Vérification par Ollama, parfois plusieurs minutes");
        }
        if !t.progress(v["completed"].as_u64().unwrap_or(0), v["total"].as_u64().unwrap_or(0)) {
            return Err(win::STOPPED.into()); // fermer la connexion met Ollama en pause
        }
    }
    if ok { Ok(()) } else { Err(format!("Ollama n'a pas terminé ({code}).")) }
}

fn too_big(size: u64, b: &Budget) -> bool {
    size as f32 / 1e9 + 1.5 > b.ram + b.vram
}

/// Trop gros pour la mémoire, et préparable pour notre moteur ?
fn wants_disk(gguf: &Path, b: &Budget) -> bool {
    let size: u64 = parts(gguf).iter().filter_map(|p| p.metadata().ok()).map(|m| m.len()).sum();
    too_big(size, b) && cstudio::gguf::Gguf::open(gguf).is_ok_and(|g| cstudio::prepare::needed(&g, 0).is_ok())
}

/// Dossier d'un autre disque où mettre une partie d'un très gros modèle, et cette part en pour cent.
///
/// Chaque disque reçoit de quoi travailler aussi longtemps que l'autre : à moitié-moitié, un disque trois fois plus
/// lent ferait perdre plus qu'il n'apporte. `need(part)` : octets nécessaires sur chacun.
fn second_home(s: &Settings, work: &Path, need: &dyn Fn(u8) -> [u64; 2]) -> Option<(PathBuf, u8)> {
    let letter = |p: &Path| p.components().next().map(|c| c.as_os_str().to_ascii_lowercase());
    let speed = |p: &Path| s.disks.iter().find(|d| letter(&d.path) == letter(p)).map_or(0.0, |d| d.speed);
    let main = speed(work);
    let try_on = |p: &Path| {
        if letter(p) == letter(work) {
            return None;
        }
        let v = speed(p);
        let ideal = if main > 0.0 && v > 0.0 { (100.0 * v / (main + v)).round().clamp(10.0, 80.0) as u8 } else { 50 };
        // Faute de place, la part la plus proche qui tient.
        let mut list: Vec<u8> = (10..=80).collect();
        list.sort_by_key(|x| x.abs_diff(ideal));
        list.into_iter().find(|x| {
            let [a, b] = need(*x);
            room(work, a).is_ok() && room(p, b).is_ok()
        }).map(|x| (p.to_owned(), x))
    };
    if !s.second.as_os_str().is_empty() {
        return try_on(&s.second);
    }
    let mut list: Vec<&Disk> = s.disks.iter().filter(|d| d.speed > 0.0 && d.speed >= main * 0.1).collect();
    list.sort_by(|a, b| b.speed.total_cmp(&a.speed));
    list.iter().find_map(|d| try_on(&d.path))
}

/// Les fichiers d'origine d'un modèle à experts que notre moteur sait répartir, s'il dépasse la mémoire.
fn spreadable(i: &Item, b: &Budget) -> Option<Vec<Source>> {
    // La version d'Ollama utilise un format qui lui est propre : on prend le GGUF publié par llama.cpp.
    let known: &[(&str, &str, u64, &str)] = &[
        ("gpt-oss:20b", "gpt-oss-20b", 12_109_566_624, "27cd6c432c7672cb812a92f611cf3ba7bbc35928262bb1e1253ff4ee6ae35901"),
        ("gpt-oss:120b", "gpt-oss-120b", 63_387_346_208, "582bd40f6886200101f4c4ed9f25f3fe80cc14c86e9e2b37746cd8904a0c622d"),
    ];
    let list: Vec<Source> = match &i.from {
        From::Library => {
            let (_, n, size, sha) = known.iter().find(|k| Some(k.0) == i.ollama.as_deref())?;
            vec![Source { url: format!("https://huggingface.co/ggml-org/{n}-GGUF/resolve/main/{n}-MXFP4.gguf"), size: *size, sha: (*sha).into() }]
        }
        From::Hub { repo, quant } => quant
            .files
            .iter()
            .map(|f| {
                let path: String = f.path.split('/').map(crate::hf::encode).collect::<Vec<_>>().join("/");
                Some(Source { url: format!("https://huggingface.co/{repo}/resolve/main/{path}"), size: f.size, sha: f.sha.clone()? })
            })
            .collect::<Option<_>>()?,
    };
    (!list.is_empty() && from_disk(&format!("{} {}", i.name, i.id())) && too_big(list.iter().map(|s| s.size).sum(), b)).then_some(list)
}

/// Range les experts sur le disque dans l'ordre où le moteur les lit. `check` : relit tout ensuite, car le fichier
/// d'origine va être supprimé.
fn prepare(t: &Ticket, gguf: &Path, dir: &Path, check: bool) -> Result<(), String> {
    let g = cstudio::gguf::Gguf::open(gguf).map_err(|e| e.to_string())?;
    let need = cstudio::prepare::needed(&g, 0)?[0];
    room(dir, need)?;
    t.note("Préparation pour ta machine : le modèle est réparti entre mémoire et SSD");
    let r = cstudio::prepare::prepare(gguf, dir, None, cstudio::os::physical_cores(), t.flag(), &|x| {
        t.progress((x as f64 * need as f64) as u64, need);
    });
    let r = r.and_then(|_| {
        if !check || t.stopped() {
            return Ok(());
        }
        t.note("Vérification, avant de supprimer le fichier d'origine");
        let same = cstudio::prepare::same(gguf, dir, cstudio::os::physical_cores(), t.flag(), &|x| {
            t.progress((x as f64 * need as f64) as u64, need);
        })?;
        if same || t.stopped() { Ok(()) } else { Err("La version préparée diffère de l'original : elle est effacée, et l'original est gardé.".into()) }
    });
    match r {
        Ok(()) if !t.stopped() => Ok(()),
        r => {
            for f in ["experts.bin", "base.gguf", "carte.json"] {
                let _ = std::fs::remove_file(dir.join(f));
            }
            let _ = std::fs::remove_dir(dir);
            Err(r.err().unwrap_or_else(|| win::STOPPED.into()))
        }
    }
}

pub fn start(s: &Studio, item: &Item, to: [bool; 3], b: Budget, h: Hw, after: impl FnOnce() + Send + 'static) {
    let i = item.clone();
    s.start(&item.key(), &item.name, move |t| {
        let r = run(t, &i, to, &b, &h);
        after();
        r
    });
}

fn run(t: &Ticket, i: &Item, to: [bool; 3], b: &Budget, h: &Hw) -> Result<String, String> {
    if to[CSTUDIO] {
        let _ = engines::choose_home(t, h);
        if t.stopped() {
            return Err(win::STOPPED.into());
        }
    }
    let s = t.studio.settings();
    let id = i.id();
    let work = if s.models.as_os_str().is_empty() { base().join("modeles") } else { s.models.clone() };
    if to[CSTUDIO] {
        engines::install(t, "llama", h)?;
    }
    let ollama = i.ollama.as_deref();
    if to == [false, false, true]
        && !s.keep_original
        && ollama.and_then(ollama_blobs).is_none()
        && let Some(from) = spreadable(i, b)
    {
        t.note("Lecture du plan du modèle");
        let heads = flux::gguf_heads(&from)?;
        // Une variante que notre moteur ne connaît pas suit le chemin ordinaire.
        if let Ok(p) = cstudio::prepare::Plan::new(&heads, 0) {
            let dir = work.join(&id);
            // Une reprise garde la répartition choisie au départ.
            let started = |d: &Path| d.join(&id).join("experts-2.partiel").is_file();
            let second = if dir.join("experts.partiel").is_file() {
                let part = cstudio::prepare::started(&dir).unwrap_or(50);
                s.disks.iter().map(|d| &d.path).chain([&s.second]).find(|d| started(d)).map(|d| (d.clone(), part))
            } else {
                // Tout sur un disque, moins la part de l'autre, à un expert près par couche.
                let [all, _] = p.needed();
                second_home(&s, &work, &|x| [all - p.experts() / 100 * x as u64, p.experts() / 100 * x as u64 + (64 << 20)])
            };
            let two = second.is_some();
            t.note(if two { "Téléchargement, réparti sur tes deux disques" } else { "Téléchargement, rangé pour ta machine" });
            flux::spread(&from, &heads, &dir, second.as_ref().map(|(d, _)| d.join(&id)).as_deref().zip(second.as_ref().map(|x| x.1)), &mut |d, n| t.progress(d, n))?;
            t.studio.change(|s| s.model = id.clone());
            return Ok(if two { "Installé dans CStudio, réparti entre la mémoire et tes deux disques" } else { "Installé dans CStudio, réparti entre mémoire et SSD" }.into());
        }
    }
    if to[OLLAMA] {
        ollama_pull(t, ollama.ok_or("Ollama ne prend pas les modèles en plusieurs fichiers.")?)?;
        if !to[LMSTUDIO] && !to[CSTUDIO] {
            return Ok("Installé dans Ollama".into());
        }
    }
    // Déjà dans Ollama : on partage ses fichiers au lieu de tout reprendre.
    let mut ours = false;
    let (model, vision) = match ollama.and_then(ollama_blobs) {
        Some(x) => x,
        None => {
            ours = true;
            let tmp = work.join("telechargements");
            match &i.from {
                From::Library => {
                    let (name, tag) = ollama.and_then(library_path).ok_or("Nom de modèle invalide.")?;
                    let (body, _) = win::https_get("registry.ollama.ai", &format!("/v2/{name}/manifests/{tag}"))?;
                    let m = manifest(&body)?;
                    let get = |what: &str, f: &File| {
                        let to = tmp.join(&f.path);
                        let sha = f.sha.as_deref().unwrap_or_default();
                        t.fetch(what, &format!("https://registry.ollama.ai/v2/{name}/blobs/sha256:{sha}"), &to, f.size, Some(sha)).map(|()| to)
                    };
                    let vision = m.vision.as_ref().map(|f| get("Téléchargement du module de vision", f)).transpose()?;
                    (get("Téléchargement", &m.model)?, vision)
                }
                From::Hub { repo, quant } => {
                    let get = |what: &str, f: &File, name: String| {
                        let to = tmp.join(name);
                        let path: String = f.path.split('/').map(crate::hf::encode).collect::<Vec<_>>().join("/");
                        t.fetch(what, &format!("https://huggingface.co/{repo}/resolve/main/{path}"), &to, f.size, f.sha.as_deref()).map(|()| to)
                    };
                    let vision = quant.mmproj.as_ref().map(|f| get("Téléchargement du module de vision", f, format!("{id}.mmproj.gguf"))).transpose()?;
                    let n = quant.files.len();
                    let mut first = None;
                    for (k, f) in quant.files.iter().enumerate() {
                        let what = if n > 1 { format!("Téléchargement, partie {} sur {n}", k + 1) } else { "Téléchargement".into() };
                        let p = get(&what, f, format!("{}.gguf", stem(&f.path)))?;
                        first.get_or_insert(p);
                    }
                    (first.ok_or("Aucun fichier à télécharger.")?, vision)
                }
            }
        }
    };

    let all = parts(&model);
    let named = |dir: &Path, p: &Path| dir.join(if all.len() > 1 { p.file_name().unwrap_or_default().into() } else { std::ffi::OsString::from(format!("{id}.gguf")) });
    let mut done = vec![];
    if to[OLLAMA] {
        done.push("Ollama");
    }
    if to[LMSTUDIO] {
        let dir = lmstudio_place(&lmstudio_dir(), i);
        for p in &all {
            share(t, p, &named(&dir, p))?;
        }
        if let Some(v) = &vision {
            share(t, v, &dir.join(format!("mmproj-{id}.gguf")))?;
        }
        done.push("LM Studio");
    }
    let mut disk = false;
    if to[CSTUDIO] {
        if wants_disk(&model, b) {
            prepare(t, &model, &work.join(&id), ours && !s.keep_original)?;
            disk = true;
        } else {
            for p in &all {
                share(t, p, &named(&work, p))?;
            }
            if let Some(v) = &vision {
                share(t, v, &work.join(format!("{id}.mmproj.gguf")))?;
            }
        }
        done.push("CStudio");
        t.studio.change(|s| s.model = id.clone());
    }
    // Un modèle préparé n'a plus besoin de son fichier d'origine, sauf demande contraire.
    if ours && !(disk && s.keep_original) {
        for p in all.iter().chain(&vision) {
            let _ = std::fs::remove_file(p);
        }
        let _ = std::fs::remove_dir(work.join("telechargements"));
    }
    let how = if disk { ", réparti entre mémoire et SSD" } else { "" };
    Ok(format!("Installé dans {}{how}", done.join(", ").replacen(", ", if done.len() == 2 { " et " } else { ", " }, 1)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_ollama_manifests() {
        let sha = "a".repeat(64);
        let m = manifest(&format!(r#"{{"layers":[{{"mediaType":"application/vnd.ollama.image.model","digest":"sha256:{sha}","size":5}},{{"mediaType":"application/vnd.ollama.image.projector","digest":"sha256:{sha}","size":2}}]}}"#)).unwrap();
        assert_eq!((m.model.size, m.vision.unwrap().size), (5, 2));
        // une empreinte qui sortirait du dossier est refusée
        assert!(manifest(r#"{"layers":[{"mediaType":"application/vnd.ollama.image.model","digest":"sha256:../../x","size":5}]}"#).is_err());
        assert_eq!(library_path("qwen3:4b"), Some(("library/qwen3".into(), "4b".into())));
        assert_eq!(library_path("huihui_ai/x:1b"), Some(("huihui_ai/x".into(), "1b".into())));
        assert_eq!(library_path("../x"), None);
        assert_eq!(clean("..\\a/b:c"), "a-b-c");
    }

    #[test]
    fn finds_models_that_can_live_on_the_ssd() {
        for y in ["Qwen3-Coder-30B-A3B-Instruct-GGUF", "qwen3:30b", "Qwen3-235B-A22B", "qwen3-coder:30b", "gpt-oss:120b", "Gpt oss 20B"] {
            assert!(from_disk(y), "{y}");
        }
        for n in ["qwen3:4b", "Qwen3-Next-80B-A3B", "Qwen3-VL-30B-A3B", "llama3:70b", "Qwen3.5-35B-A3B"] {
            assert!(!from_disk(n), "{n}");
        }
    }

    #[test]
    fn advises_the_right_software() {
        let b = Budget { ram: 11.0, vram: 1.6, ..Default::default() };
        let f = |level, disk| Fit { level, need: 5.0, gpu: 0.0, speed: None, free_up: 0.0, min_vram: false, disk };
        assert_eq!(best(&f(Level::Ok, false), [true, false, true], [true; 3], &b).0, OLLAMA);
        assert_eq!(best(&f(Level::Ok, false), [true, false, true], [false, true, true], &b).0, CSTUDIO);
        assert_eq!(best(&f(Level::Slow, true), [true, true, true], [true; 3], &b).0, CSTUDIO);
        assert_eq!(best(&f(Level::Ok, false), [false, false, true], [true; 3], &b).0, CSTUDIO);
    }

    #[test]
    fn recognises_models_already_in_lm_studio() {
        let root = std::env::temp_dir().join(format!("configmam-lm-{}", std::process::id()));
        let i = Item::library("Qwen 3 4B", "qwen3:4b", 2.6);
        let dir = lmstudio_place(&root, &i);
        assert_eq!(dir, root.join("ollama").join("qwen3-4b"));
        assert!(!in_lmstudio(&root, &i));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("qwen3-4b.gguf"), b"GGUF").unwrap();
        let ok = in_lmstudio(&root, &i);
        let other = in_lmstudio(&root, &Item::library("Qwen 3 8B", "qwen3:8b", 5.2));
        std::fs::remove_file(dir.join("qwen3-4b.gguf")).unwrap();
        for d in [&dir, &root.join("ollama"), &root] {
            std::fs::remove_dir(d).unwrap();
        }
        assert!(ok && !other);
    }

    /// Partage un vrai modèle d'Ollama, si cette machine en a un.
    #[test]
    fn shares_ollama_files() {
        let Some((id, _)) = ai::scan().models.into_iter().next() else { return };
        let (m, _) = ollama_blobs(&id).expect(&id);
        assert!(cstudio::gguf::Gguf::open(&m).is_ok());
    }
}
