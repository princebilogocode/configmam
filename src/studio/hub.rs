//! Modèles d'image, de vidéo et de transcription trouvés sur Hugging Face. Le début du fichier suffit à reconnaître
//! ce qu'il contient ; CStudio ajoute alors les fichiers qui l'accompagnent, ou dit pourquoi il ne sait pas le lancer.

use super::media::{self, ASSETS, Asset, FLUX2_VAE, Kind, Part, QWEN4B, TAE22, UMT5, Z_VAE};
use super::*;
use crate::hf::File;

/// Un fichier d'un dépôt, et ce que CStudio peut en faire.
#[derive(Clone)]
pub struct Offer {
    pub size: u64,
    pub model: Result<Saved, &'static str>,
}

/// Un modèle hors catalogue, tel qu'il est noté sur le disque.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    pub id: String,
    pub name: String,
    pub what: String,
    pub kind: Kind,
    pub steps: u32,
    pub need: f32,
    pub files: Vec<(String, String, u64, String)>,
    args: Vec<String>,
}

/// Les modèles de la même tâche sont listés et reconnus ici, les autres sont des modèles de texte.
pub fn is_media(task: &str) -> bool {
    matches!(task, "text-to-image" | "image-to-image" | "text-to-video" | "image-to-video" | "automatic-speech-recognition" | "text-to-speech" | "text-to-audio" | "audio-to-audio")
}

/// Dépôts officiels dont les fichiers ne s'installent pas tels quels, et la version de CStudio du même modèle.
const READY: &[(&str, &[&str])] = &[
    ("openai/whisper-base", &["whisper-base"]),
    ("openai/whisper-small", &["whisper-small"]),
    ("openai/whisper-large-v3-turbo", &["whisper-turbo"]),
    ("stabilityai/sd-turbo", &["sd-turbo"]),
    ("stabilityai/sdxl-turbo", &["sdxl-turbo"]),
    ("lykon/dreamshaper-8-lcm", &["dreamshaper"]),
    ("black-forest-labs/flux.2-klein-4b", &["flux2-klein"]),
    ("tongyi-mai/z-image-turbo", &["z-image"]),
    ("robbyant/lingbot-video-moe-dmd-30b-a3b", &["lingbot-30b"]),
    ("ace-step/ace-step1.5", &[song::MODEL]),
    ("m-a-p/yue2-3b", &[song::YUE]),
    ("stabilityai/stable-audio-3-small-music", &["stable-audio-musique"]),
    ("stabilityai/stable-audio-3-small-sfx", &["stable-audio-bruitages"]),
    ("soul-ailab/soulx-singer", &[song::SWAP]),
    ("kyutai/pocket-tts", &[voice::MODEL]),
];

/// Les modèles du catalogue qui viennent de ce dépôt : son fichier principal, ou la version prête d'un dépôt officiel.
pub fn ready(repo: &str) -> Vec<&'static Asset> {
    let low = repo.to_lowercase();
    let ids = READY.iter().find(|r| r.0 == low).map_or(&[][..], |r| r.1);
    let from = format!("https://huggingface.co/{low}/");
    ASSETS.iter().filter(|a| ids.contains(&a.id) || a.files[0].1.to_lowercase().starts_with(&from)).collect()
}

/// Les modèles du catalogue qui font cette tâche.
pub fn starters(task: &str) -> impl Iterator<Item = &'static Asset> {
    use Kind::*;
    let kinds: &[Kind] = match task {
        "text-to-image" | "image-to-image" => &[Image],
        "text-to-video" | "image-to-video" => &[Video],
        "text-to-speech" => &[Read, Voice, Clone],
        "text-to-audio" | "audio-to-audio" => &[Song, Music, Swap],
        "automatic-speech-recognition" => &[Listen],
        _ => &[],
    };
    ASSETS.iter().filter(|a| kinds.contains(&a.kind))
}

struct Recipe {
    kind: Kind,
    what: &'static str,
    steps: u32,
    /// Go en plus du fichier lui-même.
    more: f32,
    args: Vec<&'static str>,
    with: &'static [Part],
}

const FAST: &[&str] = &["turbo", "lightning", "lcm", "hyper", "schnell", "dmd"];
/// Les familles que notre moteur calcule sans aide.
pub const SD15: &str = "Famille Stable Diffusion 1.5.";
pub const WAN5: &str = "Famille Wan 2.2 5B Turbo.";
const LATER: &str = "CStudio ne sait pas encore lancer ce type de modèle.";
const PIECE: &str = "Ce fichier n'est qu'une partie d'un modèle.";

/// Le nom de l'architecture et le nombre de tenseurs d'un GGUF, s'ils sont au tout début comme d'habitude.
fn gguf(b: &[u8]) -> Option<(String, u64)> {
    let n = |at: usize| Some(u64::from_le_bytes(b.get(at..at + 8)?.try_into().ok()?));
    let text = |at: usize| {
        let l = usize::try_from(n(at)?).ok().filter(|l| *l < 4096)?;
        Some((std::str::from_utf8(b.get(at + 8..at + 8 + l)?).ok()?.to_owned(), at + 8 + l))
    };
    let tensors = n(8)?;
    if n(16)? == 0 {
        return Some((String::new(), tensors));
    }
    let (key, at) = text(24)?;
    let word = b.get(at..at + 4)? == 8u32.to_le_bytes();
    let arch = if key == "general.architecture" && word { text(at + 4)?.0 } else { String::new() };
    Some((arch, tensors))
}

/// Reconnaît un modèle. `head` est le début du fichier : tout l'en-tête pour un safetensors.
fn recognise(name: &str, head: &[u8]) -> Result<Recipe, &'static str> {
    let low = name.to_lowercase();
    let has = |w: &[&str]| w.iter().any(|w| low.contains(w));
    let fast = has(FAST);
    if head.starts_with(b"lmgg") {
        return Ok(Recipe { kind: Kind::Listen, what: "Transcription, modèle Whisper.", steps: 0, more: 0.4, args: vec!["-m", "{0}"], with: &[] });
    }
    if head.starts_with(b"GGUF") {
        let (arch, n) = gguf(head).ok_or("Ce fichier est abîmé.")?;
        return match (arch.as_str(), n) {
            ("" | "lumina2", 453) => Ok(Recipe {
                kind: Kind::Image, what: "Famille Z-Image.", steps: if fast { 8 } else { 28 }, more: 1.5,
                args: vec!["--diffusion-model", "{0}", "--llm", "{1}", "--vae", "{2}", "--cfg-scale", if fast { "1" } else { "4" }], with: &[QWEN4B, Z_VAE],
            }),
            // Le grand frère de 9 milliards et les FLUX.1 ont un autre nombre de tenseurs et d'autres compagnons.
            ("" | "flux", 149) if has(&["klein"]) => Ok(Recipe {
                kind: Kind::Image, what: "Famille FLUX.2 klein 4B.", steps: if has(&["base"]) { 28 } else { 4 }, more: 1.5,
                args: vec!["--diffusion-model", "{0}", "--llm", "{1}", "--vae", "{2}", "--cfg-scale", if has(&["base"]) { "4" } else { "1" }], with: &[QWEN4B, FLUX2_VAE],
            }),
            // Un Stable Diffusion converti ne dit pas sa famille, mais ses tenseurs ont gardé leur nom.
            ("" | "sd" | "sdxl", _) if let Some(xl) = whole(|p| head.windows(p.len()).any(|w| w == p.as_bytes())) => Ok(checkpoint(&low, xl)),
            // Même architecture et mêmes compagnons que celui du catalogue ; sans « turbo », il faudrait dix fois plus d'étapes.
            ("wan", 825) if has(&["ti2v-5b", "ti2v_5b"]) && fast => Ok(Recipe { kind: Kind::Video, what: WAN5, steps: 4, more: 0.6, args: vec!["{0}", "{1}", "{2}"], with: &[UMT5, TAE22] }),
            ("audiocpp", _) => Err("CStudio ne sait pas encore piloter ce modèle de son."),
            _ => Err(LATER),
        };
    }
    if head.get(8) != Some(&b'{') {
        return Err(LATER);
    }
    let v: BTreeMap<String, serde::de::IgnoredAny> = serde_json::from_slice(&head[8..]).map_err(|_| "Ce fichier est abîmé.")?;
    let any = |p: &str| v.range(p.to_owned()..).next().is_some_and(|(k, _)| k.starts_with(p));
    match whole(any) {
        Some(xl) => Ok(checkpoint(&low, xl)),
        None if v.keys().any(|k| k.contains("lora")) => Err("C'est un complément de style (LoRA), pas un modèle."),
        None => Err(PIECE),
    }
}

/// Un Stable Diffusion complet, avec son lecteur de texte et son décodeur. `true` : la famille SDXL.
fn whole(any: impl Fn(&str) -> bool) -> Option<bool> {
    let (xl, sd1) = (any("conditioner.embedders."), any("cond_stage_model.transformer."));
    (any("model.diffusion_model.") && any("first_stage_model.") && (xl || sd1)).then_some(xl)
}

fn checkpoint(low: &str, xl: bool) -> Recipe {
    let has = |w: &[&str]| w.iter().any(|w| low.contains(w));
    let fast = has(FAST);
    // Ces modèles prédisent autre chose que le bruit : sans réglage particulier, l'image est grise.
    let v_pred = has(&["vpred", "v-pred", "v_pred"]);
    let mut args = vec!["-m", "{0}", "--sampling-method"];
    args.extend(if has(&["lcm"]) { ["lcm", "--cfg-scale", "1.5"] } else if fast { ["euler_a", "--cfg-scale", "1.5"] } else { ["euler_a", "--cfg-scale", if xl { "5" } else { "7" }] });
    if v_pred {
        args.extend(["--prediction", "v"]);
    }
    let what = if xl { "Famille SDXL. Choisis le format « Grand » pour le meilleur résultat." } else { SD15 };
    Recipe { kind: Kind::Image, what, steps: if fast { 6 } else { 25 }, more: 1.0, args, with: &[] }
}

/// Un fichier peut contenir un modèle : assez gros, d'un format connu, d'un seul tenant, au chemin sans surprise.
fn worth(f: &File) -> bool {
    let low = f.path.to_lowercase();
    let folders = ["text_encoder", "vae/", "unet/", "transformer/", "tokenizer", "lora", "controlnet"];
    let ggml = low.ends_with(".bin") && low.rsplit('/').next().is_some_and(|n| n.starts_with("ggml-"));
    (low.ends_with(".gguf") || low.ends_with(".safetensors") || ggml)
        && f.size > 20 << 20
        && f.sha.is_some()
        && !low.contains("-of-0")
        && !folders.iter().any(|w| low.contains(w))
        && !f.path.contains("..") && !f.path.contains(['\\', ':'])
}

/// Le début du fichier : tout l'en-tête d'un safetensors, 4 Ko sinon, ou la liste des tenseurs d'un GGUF qui ne dit pas ce qu'il est.
fn head(url: &str, size: u64) -> Result<Vec<u8>, String> {
    if url.ends_with(".gguf") {
        let b = win::piece(url, 0, 4096)?;
        let silent = gguf(&b).is_some_and(|(a, n)| matches!(a.as_str(), "" | "sd" | "sdxl") && n > 600);
        return if silent { win::piece(url, 0, size.min(1 << 19)) } else { Ok(b) };
    }
    if !url.ends_with(".safetensors") {
        return win::piece(url, 0, 4096);
    }
    let n = u64::from_le_bytes(win::piece(url, 0, 8)?.try_into().map_err(|_| "En-tête trop court.")?);
    if n > 8 << 20 || n + 8 > size {
        return Err("Ce fichier n'est pas un modèle safetensors.".into());
    }
    win::piece(url, 0, 8 + n)
}

fn describe(repo: &str, f: &File, head: &[u8]) -> Result<Saved, &'static str> {
    let r = recognise(&format!("{repo}/{}", f.path), head)?;
    let sha = f.sha.clone().ok_or("Ce fichier n'a pas d'empreinte à vérifier.")?;
    let file = f.path.rsplit('/').next().unwrap_or(&f.path);
    let (stem, ext) = file.rsplit_once('.').ok_or(LATER)?;
    // L'empreinte dans le nom : deux dépôts peuvent donner le même nom à des fichiers différents.
    let id = format!("hf-{}-{}", install::clean(stem), &sha[..8]);
    let own = (format!("{id}.{ext}"), format!("https://huggingface.co/{repo}/resolve/main/{}", f.path.split('/').map(crate::hf::encode).collect::<Vec<_>>().join("/")), f.size, sha);
    Ok(Saved {
        name: stem.to_owned(),
        what: r.what.into(),
        kind: r.kind,
        steps: r.steps,
        need: f.size as f32 / 1e9 + r.more,
        files: std::iter::once(own).chain(r.with.iter().map(|w| (w.0.into(), w.1.into(), w.2, w.3.into()))).collect(),
        args: r.args.iter().map(|a| (*a).to_owned()).collect(),
        id,
    })
}

/// Lit un dépôt : ses fichiers et ce qu'ils sont. Les vingt premiers suffisent, les dépôts plus gros se répètent.
pub fn look(repo: &str) -> Result<Vec<Offer>, String> {
    let mut v = crate::hf::raw_files(repo)?;
    v.retain(worth);
    v.sort_by_key(|f| f.size);
    v.truncate(20);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let out = Mutex::new(vec![]);
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                while let Some(f) = v.get(next.fetch_add(1, Relaxed)) {
                    let url = format!("https://huggingface.co/{repo}/resolve/main/{}", f.path.split('/').map(crate::hf::encode).collect::<Vec<_>>().join("/"));
                    let model = head(&url, f.size).map_err(|_| "Le début de ce fichier n'a pas pu être lu.").and_then(|h| describe(repo, f, &h));
                    lock(&out).push(Offer { size: f.size, model });
                }
            });
        }
    });
    let mut out = out.into_inner().unwrap_or_else(|e| e.into_inner());
    out.sort_by_key(|o| (o.model.is_err(), o.size));
    Ok(out)
}

static KNOWN: Mutex<Vec<&'static Asset>> = Mutex::new(vec![]);

/// Les modèles pris sur Hugging Face, installés ou en cours d'installation.
pub fn known() -> Vec<&'static Asset> {
    lock(&KNOWN).clone()
}

impl Saved {
    /// Le même objet que ceux du catalogue. Il vit jusqu'à la fin de l'application : quelques centaines d'octets par modèle installé.
    pub fn asset(&self) -> &'static Asset {
        let mut k = lock(&KNOWN);
        if let Some(a) = k.iter().find(|a| a.id == self.id) {
            return a;
        }
        let s = |t: &str| -> &'static str { Box::leak(t.to_owned().into_boxed_str()) };
        let files: Vec<Part> = self.files.iter().map(|f| (s(&f.0), s(&f.1), f.2, s(&f.3))).collect();
        let args: Vec<&'static str> = self.args.iter().map(|a| s(a)).collect();
        let a: &'static Asset = Box::leak(Box::new(Asset { id: s(&self.id), name: s(&self.name), what: s(&self.what), kind: self.kind, files: Box::leak(files.into_boxed_slice()), args: Box::leak(args.into_boxed_slice()), steps: self.steps, need: self.need }));
        k.push(a);
        a
    }
    /// Une fiche lue sur le disque ne doit désigner que des fichiers de son dossier.
    fn sound(&self) -> bool {
        let plain = |t: &str| !t.is_empty() && !t.contains(['/', '\\', ':']) && !t.contains("..");
        plain(&self.id) && self.id.starts_with("hf-") && !self.files.is_empty() && self.files.iter().all(|f| plain(&f.0) && f.1.starts_with("https://") && f.3.len() == 64)
    }
}

fn card(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.json"))
}

/// Relit les fiches d'un dossier « studio ».
pub fn load(dir: &Path) {
    for p in std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()) {
        let ours = p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("hf-") && n.ends_with(".json"));
        if ours && let Some(s) = std::fs::read(&p).ok().and_then(|b| serde_json::from_slice::<Saved>(&b).ok()).filter(Saved::sound) {
            s.asset();
        }
    }
}

/// Note le modèle sur le disque, puis l'installe comme ceux du catalogue.
pub fn install(s: &Studio, m: &Saved, h: Hw) {
    let (a, m) = (m.asset(), m.clone());
    media::install_then(s, a, h, move |dir| write(&card(dir, &m.id), &serde_json::to_vec_pretty(&m).map_err(|e| e.to_string())?).map_err(|e| e.to_string()));
}

/// Retire la fiche d'un modèle effacé.
pub fn forget(dir: &Path, id: &str) {
    if id.starts_with("hf-") {
        let _ = std::fs::remove_file(card(dir, id));
        lock(&KNOWN).retain(|a| a.id != id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gg(arch: &str, n: u64) -> Vec<u8> {
        let mut b = b"GGUF\x03\0\0\0".to_vec();
        b.extend(n.to_le_bytes());
        b.extend(u64::from(!arch.is_empty()).to_le_bytes());
        if !arch.is_empty() {
            for (t, tag) in [("general.architecture", Some(8u32)), (arch, None)] {
                b.extend((t.len() as u64).to_le_bytes());
                b.extend(t.as_bytes());
                b.extend(tag.iter().flat_map(|x| x.to_le_bytes()));
            }
        }
        b
    }
    fn st(keys: &[&str]) -> Vec<u8> {
        let j = serde_json::to_vec(&keys.iter().map(|k| (*k, json!({"dtype": "F16", "shape": [1], "data_offsets": [0, 2]}))).collect::<BTreeMap<_, _>>()).unwrap();
        [(j.len() as u64).to_le_bytes().to_vec(), j].concat()
    }

    #[test]
    fn recognises_what_a_file_holds() {
        let full = ["model.diffusion_model.a", "first_stage_model.b", "conditioner.embedders.0.c"];
        let r = recognise("x/Juggernaut-XL_v9.safetensors", &st(&full)).unwrap();
        assert!(r.kind == Kind::Image && r.steps == 25 && r.args.ends_with(&["--cfg-scale", "5"]) && r.with.is_empty());
        assert_eq!(recognise("x/DreamShaperXL_Turbo.safetensors", &st(&full)).unwrap().steps, 6);
        assert!(recognise("x/noobai-Vpred.safetensors", &st(&full)).unwrap().args.contains(&"--prediction"));
        assert_eq!(recognise("x/unet.safetensors", &st(&full[..1])).err(), Some(PIECE));
        assert_eq!(recognise("z-image-turbo-Q4.gguf", &gg("lumina2", 453)).unwrap().with.len(), 2);
        assert_eq!(recognise("z_image_turbo-Q2.gguf", &gg("", 453)).unwrap().steps, 8);
        assert_eq!(recognise("flux-2-klein-4b-Q4.gguf", &gg("flux", 149)).unwrap().steps, 4);
        let mut old = gg("", 1130);
        old.extend(full[..2].join(" ").bytes());
        assert!(recognise("sd.gguf", &old).is_err());
        old.extend(b"cond_stage_model.transformer.x");
        // Notre moteur suffit pour cette famille : rien d'autre à télécharger. Pas pour les autres, ni pour un réglage qu'il n'a pas.
        let alone = |n: &str, h: &[u8]| {
            let r = recognise(n, h).unwrap();
            media::ours_alone("hf-x", r.what, &r.args)
        };
        assert!(alone("DreamShaper8_LCM.gguf", &old) && !alone("sd15-vpred.gguf", &old));
        assert!(!alone("x/Juggernaut-XL_v9.safetensors", &st(&full)) && !alone("z-image-turbo-Q4.gguf", &gg("lumina2", 453)));
        assert!(alone("x/Wan2.2-TI2V-5B-Turbo-GGUF/a-Q3_K_S.gguf", &gg("wan", 825)));
        assert_eq!(recognise("DreamShaper8_LCM.gguf", &old).unwrap().steps, 6);
        assert_eq!(recognise("ggml-small.bin", b"lmgg\0\0\0\0").unwrap().kind, Kind::Listen);
        for (n, h) in [("flux1-dev.gguf", gg("flux", 780)), ("qwen.gguf", gg("qwen_image", 1933)), ("a.gguf", gg("audiocpp", 1400)), ("b.gguf", b"GGUF".to_vec()), ("c.bin", vec![])] {
            assert!(recognise(n, &h).is_err(), "{n}");
        }
    }

    #[test]
    fn a_card_becomes_a_model_again() {
        let f = File { path: "sous dossier/Mon-Modèle.safetensors".into(), size: 2_000_000_000, sha: Some("ab".repeat(32)) };
        let s = describe("moi/depot", &f, &st(&["model.diffusion_model.a", "first_stage_model.b", "cond_stage_model.transformer.c"])).unwrap();
        assert!(s.sound() && s.files[0].1.contains("sous%20dossier/") && s.id.ends_with("-abababab"), "{s:?}");
        let back: Saved = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
        assert_eq!(back, s);
        let a = s.asset();
        assert!(std::ptr::eq(a, media::asset(&s.id).unwrap()) && a.args(Path::new("D"))[1].contains(&s.files[0].0));
        let bad = Saved { files: vec![("..\\x".into(), s.files[0].1.clone(), 1, "ab".repeat(32))], ..s.clone() };
        assert!(!bad.sound());
        forget(Path::new("nulle part"), &s.id);
        assert!(media::asset(&s.id).is_none());
    }

    #[test]
    fn official_repositories_lead_to_a_ready_version() {
        let ids = |r: &str| ready(r).iter().map(|a| a.id).collect::<Vec<_>>();
        assert!(READY.iter().all(|(r, _)| *r == r.to_lowercase()));
        // Toutes les fiches existent, sauf celles que ce processeur n'a pas.
        #[cfg(target_arch = "x86_64")]
        assert!(READY.iter().all(|(r, v)| ids(r) == *v), "{:?}", READY.iter().map(|(r, _)| ids(r)).collect::<Vec<_>>());
        assert_eq!(ids("OpenAI/whisper-small"), ["whisper-small"]);
        assert_eq!(ids("hum-ma/Wan2.2-TI2V-5B-Turbo-GGUF"), ["wan-5b"]);
        assert!(ids("openai/whisper-small-en").is_empty());
        assert!(starters("text-to-video").all(|a| a.kind == Kind::Video) && starters("text-generation").next().is_none());
        let wan = recognise("x/Wan2.2-TI2V-5B-Turbo-GGUF/a-Q3_K_S.gguf", &gg("wan", 825)).unwrap();
        assert!(wan.kind == Kind::Video && wan.with.len() == 2);
        assert!(recognise("x/Wan2.2-TI2V-5B-GGUF/a.gguf", &gg("wan", 825)).is_err());
    }

    /// Demande Internet : un vrai dépôt de chaque sorte.
    #[test]
    fn live_repositories() {
        for (repo, kind) in [("leejet/Z-Image-Turbo-GGUF", Kind::Image), ("ggerganov/whisper.cpp", Kind::Listen), ("Lykon/dreamshaper-xl-v2-turbo", Kind::Image), ("haven-ai-companion/dreamshaper8-lcm-gguf", Kind::Image), ("Kiijoku/Wan2.2-TI2V-5B-Turbo-GGUF", Kind::Video)] {
            let v = look(repo).unwrap();
            let m = v.iter().find_map(|o| o.model.as_ref().ok()).unwrap_or_else(|| panic!("{repo} : {:?}", v.iter().map(|o| (o.size, o.model.as_ref().err())).collect::<Vec<_>>()));
            assert_eq!(m.kind, kind, "{repo}");
        }
    }
}
