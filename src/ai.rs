//! Quels modèles tournent ici, à quelle vitesse, et avec quels logiciels.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use crate::hw::Hw;

pub const CHAT: u8 = 1;
pub const CODE: u8 = 2;
pub const VISION: u8 = 4;
pub const THINK: u8 = 8;
pub const EMBED: u8 = 16;
/// Images, vidéos et sons : la liste est celle de CStudio, dans studio/media.rs.
pub const MEDIA: u8 = 32;
/// Refus retirés : « abliterated », « uncensored », Dolphin.
pub const FREE: u8 = 64;
pub const OTHER: u8 = 128;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tool {
    Ollama,
    Strata,
}

pub struct Model {
    pub name: &'static str,
    /// Identifiant Ollama, ou page à ouvrir pour les autres logiciels.
    pub id: &'static str,
    pub tool: Tool,
    /// Milliards de paramètres au total, puis réellement lus pour chaque mot (MoE).
    pub params: f32,
    pub active: f32,
    /// Taille du téléchargement en Go (10⁹ octets), relevée sur ollama.com ou chez l'éditeur.
    pub size: f32,
    pub uses: u8,
    /// Génération : 3 = actuelle, 2 = récente, 1 = ancienne. Sert aux recommandations.
    pub generation: u8,
    /// VRAM minimale imposée par le logiciel, en Go.
    pub min_vram: f32,
}

pub const fn m(name: &'static str, id: &'static str, params: f32, active: f32, size: f32, uses: u8, generation: u8) -> Model {
    Model { name, id, tool: Tool::Ollama, params, active, size, uses, generation, min_vram: 0.0 }
}
const fn s(name: &'static str, id: &'static str, params: f32, active: f32, size: f32, uses: u8, min_vram: f32) -> Model {
    Model { name, id, tool: Tool::Strata, params, active, size, uses, generation: 3, min_vram }
}

pub static MODELS: &[Model] = &[
    m("Qwen 3.5 0.8B", "qwen3.5:0.8b", 0.8, 0.8, 1.2, CHAT | VISION | THINK, 3),
    m("Qwen 3.5 2B", "qwen3.5:2b", 2.0, 2.0, 2.7, CHAT | VISION | THINK, 3),
    m("Qwen 3.5 4B", "qwen3.5:4b", 4.0, 4.0, 3.3, CHAT | VISION | THINK, 3),
    m("Qwen 3.5 9B", "qwen3.5:9b", 9.0, 9.0, 6.6, CHAT | VISION | THINK, 3),
    m("Qwen 3.5 122B", "qwen3.5:122b", 122.0, 10.0, 81.0, CHAT | VISION | THINK, 3),
    m("Qwen 3.6 35B A3B", "qwen3.6:35b", 35.0, 3.0, 23.0, CHAT | VISION | THINK | CODE, 3),
    m("Qwen 3.8 27B", "qwen3.8:27b", 27.0, 27.0, 18.0, CHAT | VISION | THINK | CODE, 3),
    m("Qwen 4 35B A3B", "qwen4:35b-a3b", 35.0, 3.0, 37.0, CHAT | VISION | THINK | CODE, 3),
    m("Qwen 3 0.6B", "qwen3:0.6b", 0.6, 0.6, 0.523, CHAT | THINK, 2),
    m("Qwen 3 1.7B", "qwen3:1.7b", 1.7, 1.7, 1.4, CHAT | THINK, 2),
    m("Qwen 3 4B", "qwen3:4b", 4.0, 4.0, 2.5, CHAT | THINK, 2),
    m("Qwen 3 8B", "qwen3:8b", 8.0, 8.0, 5.2, CHAT | THINK, 2),
    m("Qwen 3 14B", "qwen3:14b", 14.0, 14.0, 9.3, CHAT | THINK, 2),
    m("Qwen 3 32B", "qwen3:32b", 32.0, 32.0, 20.0, CHAT | THINK, 2),
    m("Qwen 3 235B", "qwen3:235b", 235.0, 22.0, 142.0, CHAT | THINK, 2),
    m("Gemma 4 E2B", "gemma4:e2b", 5.0, 2.3, 4.6, CHAT | VISION | THINK, 3),
    m("Gemma 4 E4B", "gemma4:e4b", 8.0, 4.5, 6.6, CHAT | VISION | THINK, 3),
    m("Gemma 4 12B", "gemma4:12b", 12.0, 12.0, 7.7, CHAT | VISION | THINK, 3),
    m("Gemma 4 26B", "gemma4:26b", 26.0, 4.0, 16.0, CHAT | VISION | THINK, 3),
    m("Gemma 4 31B", "gemma4:31b", 31.0, 31.0, 19.0, CHAT | VISION | THINK, 3),
    m("Gemma 3 1B", "gemma3:1b", 1.0, 1.0, 0.806, CHAT, 2),
    m("Gemma 3 4B", "gemma3:4b", 4.0, 4.0, 3.4, CHAT | VISION, 2),
    m("Gemma 3 12B", "gemma3:12b", 12.0, 12.0, 8.2, CHAT | VISION, 2),
    m("Gemma 3 27B", "gemma3:27b", 27.0, 27.0, 17.0, CHAT | VISION, 2),
    m("LFM 3 1.7B", "lfm3:1.7b", 1.7, 1.7, 1.1, CHAT | THINK, 3),
    m("LFM 3 VL 2B", "lfm3-vl:2b", 2.0, 2.0, 1.5, CHAT | VISION | THINK, 3),
    m("LFM 2.5 8B A1B", "lfm2.5:8b", 8.0, 1.0, 5.2, CHAT | THINK, 3),
    m("LFM 2.5 24B A2B", "lfm2.5:24b", 24.0, 2.0, 15.0, CHAT | THINK, 3),
    m("Bonsai 2 2B", "bonsai-2:2b", 2.0, 2.0, 0.911, CHAT | VISION | THINK, 3),
    m("Bonsai 2 4B", "bonsai-2:4b", 4.0, 4.0, 1.6, CHAT | VISION | THINK, 3),
    m("Bonsai 2 9B", "bonsai-2:9b", 9.0, 9.0, 3.2, CHAT | VISION | THINK, 3),
    m("Bonsai 2 27B", "bonsai-2:27b", 27.0, 27.0, 8.3, CHAT | VISION | THINK, 3),
    m("MiMo 2.6 9B", "mimo-v2.6:9b", 9.0, 9.0, 6.6, CHAT | VISION | THINK, 3),
    m("Granite 4.2 3B", "granite4.2:3b", 3.0, 3.0, 2.2, CHAT, 3),
    m("Granite 4.2 8B", "granite4.2:8b", 8.0, 8.0, 5.3, CHAT, 3),
    m("Granite 4.2 30B", "granite4.2:30b", 30.0, 30.0, 18.0, CHAT, 3),
    m("Ministral 3 3B", "ministral-3:3b", 3.0, 3.0, 3.0, CHAT | VISION, 2),
    m("Ministral 3 8B", "ministral-3:8b", 8.0, 8.0, 6.0, CHAT | VISION, 2),
    m("Ministral 3 14B", "ministral-3:14b", 14.0, 14.0, 9.1, CHAT | VISION, 2),
    m("Mistral 7B", "mistral:7b", 7.0, 7.0, 4.4, CHAT, 1),
    m("Mistral Small 3.2 24B", "mistral-small3.2:24b", 24.0, 24.0, 15.0, CHAT | VISION, 2),
    m("Mistral 5 Nano 95B A7B", "mistral-5-nano:95b-a7b", 95.0, 7.0, 53.0, CHAT | THINK, 3),
    m("Mistral 5 Flash 422B A24B", "mistral-5-flash:422b-a24b", 422.0, 24.0, 232.0, CHAT | THINK, 3),
    m("Llama 3.2 1B", "llama3.2:1b", 1.2, 1.2, 1.3, CHAT, 1),
    m("Llama 3.2 3B", "llama3.2:3b", 3.2, 3.2, 2.0, CHAT, 1),
    m("Llama 3.1 8B", "llama3.1:8b", 8.0, 8.0, 4.9, CHAT, 1),
    m("Llama 3.3 70B", "llama3.3:70b", 70.0, 70.0, 43.0, CHAT, 1),
    m("GPT-OSS 20B", "gpt-oss:20b", 21.0, 3.6, 14.0, CHAT | THINK, 2),
    m("GPT-OSS 120B", "gpt-oss:120b", 117.0, 5.1, 65.0, CHAT | THINK, 2),
    m("Nemotron 3 Super 120B", "nemotron-3-super:120b", 120.0, 12.0, 87.0, CHAT | THINK, 3),
    m("Inkling 2 Mini 26B A5B", "inkling-2-mini:26b-a5b", 26.0, 5.0, 19.0, CHAT | VISION | THINK, 3),
    m("Muse Glimmer 1.5 30B", "muse-glimmer-1.5:30b", 30.0, 30.0, 19.0, CHAT | VISION | THINK, 3),
    m("DeepSeek R1 1.5B", "deepseek-r1:1.5b", 1.5, 1.5, 1.1, THINK, 1),
    m("DeepSeek R1 8B", "deepseek-r1:8b", 8.0, 8.0, 5.2, THINK, 1),
    m("DeepSeek R1 14B", "deepseek-r1:14b", 14.0, 14.0, 9.0, THINK, 1),
    m("DeepSeek R1 32B", "deepseek-r1:32b", 32.0, 32.0, 20.0, THINK, 1),
    m("DeepSeek R1 671B", "deepseek-r1:671b", 671.0, 37.0, 404.0, THINK, 1),
    m("Phi 4 Mini 3.8B", "phi4-mini:3.8b", 3.8, 3.8, 2.5, CHAT, 1),
    m("Phi 4 14B", "phi4:14b", 14.0, 14.0, 9.1, CHAT, 1),
    m("Molmo 3 4B", "molmo3:4b", 4.0, 4.0, 4.5, VISION, 3),
    m("Molmo 3 8B", "molmo3:8b", 8.0, 8.0, 7.4, VISION, 3),
    m("Qwen 3 VL 2B", "qwen3-vl:2b", 2.0, 2.0, 1.9, VISION | THINK, 2),
    m("Qwen 3 VL 8B", "qwen3-vl:8b", 8.0, 8.0, 6.2, VISION | THINK, 2),
    m("GLM OCR", "glm-ocr", 0.9, 0.9, 2.7, VISION, 2),
    m("Qwen 2.5 Coder 1.5B", "qwen2.5-coder:1.5b", 1.5, 1.5, 0.986, CODE, 1),
    m("Qwen 2.5 Coder 3B", "qwen2.5-coder:3b", 3.0, 3.0, 1.9, CODE, 1),
    m("Qwen 2.5 Coder 7B", "qwen2.5-coder:7b", 7.0, 7.0, 4.7, CODE, 1),
    m("Qwen 2.5 Coder 14B", "qwen2.5-coder:14b", 14.0, 14.0, 9.0, CODE, 1),
    m("Qwen 3 Coder 30B A3B", "qwen3-coder:30b", 30.0, 3.3, 19.0, CODE, 2),
    m("Qwen 3 Coder Next 80B", "qwen3-coder-next", 80.0, 3.0, 52.0, CODE, 2),
    m("Devstral Small 2 24B", "devstral-small-2:24b", 24.0, 24.0, 15.0, CODE | VISION, 2),
    m("GLM 4.7 Flash", "glm-4.7-flash", 30.0, 3.0, 19.0, CODE | CHAT | THINK, 2),
    m("Nomic Embed Text", "nomic-embed-text", 0.14, 0.14, 0.274, EMBED, 1),
    m("EmbeddingGemma 300M", "embeddinggemma:300m", 0.3, 0.3, 0.622, EMBED, 2),
    m("EmbeddingGemma 2 740M", "embeddinggemma-2:740m", 0.74, 0.74, 1.3, EMBED, 3),
    m("Qwen 3 Embedding 0.6B", "qwen3-embedding:0.6b", 0.6, 0.6, 0.639, EMBED, 2),
    m("Qwen 3 Embedding 8B", "qwen3-embedding:8b", 8.0, 8.0, 4.7, EMBED, 2),
    s("Qwen 4 35B, pack Compact", "https://huggingface.co/strata-engine/Qwen4-35B-A3B-Strata", 35.0, 3.0, 11.49, CHAT | CODE | THINK, 6.0),
    s("Qwen 4 35B, pack Balanced", "https://huggingface.co/strata-engine/Qwen4-35B-A3B-Strata", 35.0, 3.0, 22.64, CHAT | CODE | THINK, 6.0),
    s("Qwen 4 35B, pack Ultra", "https://huggingface.co/strata-engine/Qwen4-35B-A3B-Strata", 35.0, 3.0, 28.08, CHAT | CODE | THINK, 6.0),
    s("Mistral 5 Nano 95B, pack Compact", "https://huggingface.co/strata-engine/NemoChonk-Nano-95B-A7B-Preview-Strata", 95.0, 7.0, 38.15, CHAT | THINK, 8.0),
];

/// Sélection commentée, puis toute la bibliothèque Ollama et les versions sans refus.
pub fn catalog() -> &'static [&'static Model] {
    static ALL: OnceLock<Vec<&'static Model>> = OnceLock::new();
    ALL.get_or_init(|| {
        let known: std::collections::HashSet<&str> = MODELS.iter().map(|m| m.id).collect();
        MODELS.iter().chain(crate::catalogue::OLLAMA.iter().filter(|m| !known.contains(m.id))).collect()
    })
}

// ---------------------------------------------------------------- estimation

/// Ce que la machine peut offrir à un modèle, en Go (10⁹ octets) et Go/s.
#[derive(Clone, Copy, Debug, Default)]
pub struct Budget {
    pub vram: f32,
    pub ram: f32,
    pub gpu_bw: f32,
    pub ram_bw: f32,
    /// Go de RAM libres en ce moment.
    pub ram_free: f32,
}

impl Budget {
    pub fn new(h: &Hw, ram_free: u64) -> Self {
        let g = h.best_gpu();
        let ram = h.ram_total as f32 / 1e9;
        Self {
            // L'affichage de Windows garde un peu de mémoire vidéo pour lui.
            vram: g.map_or(0.0, |g| (g.vram as f32 / 1e9 - 0.4).max(0.0)),
            ram: (ram - (ram * 0.2).max(4.5)).max(0.0),
            gpu_bw: g.map_or(0.0, |g| g.bandwidth),
            ram_bw: h.ram_bandwidth(),
            ram_free: ram_free as f32 / 1e9,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Level {
    No,
    Slow,
    Ok,
    Great,
}

#[derive(Clone, Copy, Debug)]
pub struct Fit {
    pub level: Level,
    /// Mémoire totale nécessaire, en Go.
    pub need: f32,
    /// Part du modèle chargée sur la carte graphique, de 0 à 1.
    pub gpu: f32,
    /// Mots-morceaux par seconde ; None quand la notion n'a pas de sens.
    pub speed: Option<f32>,
    /// RAM à libérer avant de lancer, en Go.
    pub free_up: f32,
    pub min_vram: bool,
    /// Dépasse la mémoire : CStudio en laisse une partie sur le SSD.
    pub disk: bool,
}

/// Fraction du débit mémoire théorique atteinte en pratique par llama.cpp.
const EFFICIENCY: f32 = 0.6;

/// Travail fixe à chaque token, en Go relus : il domine sur les très petits modèles.
/// Calé sur trois modèles mesurés avec Ollama 0.40 (Quadro M1000M) : 47, 31 et 26 tokens/s réels, 48, 30 et 42 estimés.
const PER_TOKEN: f32 = 0.6;

/// Le modèle réduit à ce qui compte pour l'estimation.
#[derive(Clone, Copy)]
pub struct Spec {
    pub params: f32,
    pub active: f32,
    pub size: f32,
    pub uses: u8,
    pub min_vram: f32,
    pub overhead: f32,
}

pub fn fit(m: &Model, b: &Budget, ctx_k: f32) -> Fit {
    estimate(&Spec { params: m.params, active: m.active, size: m.size, uses: m.uses, min_vram: m.min_vram, overhead: 0.4 }, b, ctx_k)
}

pub fn estimate(m: &Spec, b: &Budget, ctx_k: f32) -> Fit {
    let moe = m.active < m.params * 0.7;
    // Mémoire de conversation : ≈ 0,13 Go par millier de tokens pour un 8B, croît comme √taille.
    let kv = if m.uses & EMBED != 0 {
        0.0
    } else {
        0.045 * m.params.sqrt() * if moe { 0.5 } else { 1.0 } * ctx_k
    };
    let need = m.size + kv + m.overhead;
    let gpu = (b.vram / need).min(1.0);
    let gpu = if gpu < 0.1 { 0.0 } else { gpu };
    let in_ram = need * (1.0 - gpu);
    let mut f = Fit { level: Level::No, need, gpu, speed: None, free_up: 0.0, min_vram: false, disk: false };

    if m.min_vram > 0.0 && b.vram + 0.5 < m.min_vram {
        f.min_vram = true;
        return f;
    }
    if in_ram > b.ram {
        return f;
    }
    f.free_up = (in_ram - b.ram_free).max(0.0);
    if m.uses & EMBED != 0 {
        f.level = if gpu == 1.0 || m.params < 1.0 { Level::Great } else { Level::Ok };
        return f;
    }
    // Chaque token oblige à relire les poids actifs : le débit mémoire fixe la vitesse.
    let read = PER_TOKEN + m.size * if moe { (m.active / m.params * 1.5).min(1.0) } else { 1.0 };
    let mut time = read * (1.0 - gpu) / (b.ram_bw * EFFICIENCY).max(1.0);
    if gpu > 0.0 {
        time += read * gpu / (b.gpu_bw * EFFICIENCY).max(1.0);
    }
    let v = (1.0 / time.max(1e-4)).min(250.0);
    f.speed = Some(v);
    f.level = match v {
        v if v >= 18.0 => Level::Great,
        v if v >= 6.0 => Level::Ok,
        _ => Level::Slow,
    };
    f
}

/// Le meilleur choix pour un usage : génération récente d'abord, puis le plus gros qui reste agréable.
pub fn recommend(usage: u8, b: &Budget, ctx_k: f32) -> Option<(&'static Model, Fit)> {
    let best = |min: f32| {
        MODELS
            .iter()
            .filter(|m| m.uses & usage != 0)
            .map(|m| (m, fit(m, b, ctx_k)))
            .filter(|(_, f)| f.level > Level::No && f.speed.is_none_or(|v| v >= min))
            .max_by(|(a, fa), (c, fc)| {
                let k = |m: &Model, f: &Fit| (m.generation.max(2), m.size, f.speed.unwrap_or(0.0));
                k(a, fa).partial_cmp(&k(c, fc)).unwrap_or(std::cmp::Ordering::Equal)
            })
    };
    best(12.0).or_else(|| best(6.0)).or_else(|| best(0.0))
}

// ---------------------------------------------------------------- logiciels d'IA

pub struct ToolDef {
    pub name: &'static str,
    pub what: &'static str,
    pub url: &'static str,
    /// Débuts possibles du nom de processus, en minuscules.
    procs: &'static [&'static str],
    /// Emplacements connus, relatifs au dossier utilisateur.
    pub paths: &'static [&'static str],
    /// Programme à chercher dans le PATH.
    bin: &'static str,
    /// Identifiant du paquet officiel.
    pub winget: &'static str,
    /// Outil en ligne de commande, sans fenêtre à ouvrir.
    pub console: bool,
}

/// Logiciels proposés sur macOS (installation par Homebrew, ou page officielle).
#[cfg(target_os = "macos")]
pub static TOOLS: &[ToolDef] = &[
    ToolDef { name: "Ollama", what: "Le plus simple, en ligne de commande ou avec son app", url: "https://ollama.com/download", procs: &["ollama"], paths: &["/Applications/Ollama.app"], bin: "ollama", winget: "cask:ollama-app", console: false },
    ToolDef { name: "Strata", what: "Gros modèles MoE répartis entre GPU, RAM et SSD", url: "https://github.com/Niko1221/Strata", procs: &["strata"], paths: &[], bin: "strata", winget: "", console: false },
    ToolDef { name: "Pinokio", what: "Installe en un clic les IA d'image, voix et vidéo", url: "https://pinokio.co", procs: &["pinokio"], paths: &["/Applications/Pinokio.app"], bin: "", winget: "", console: false },
    ToolDef { name: "LM Studio", what: "Interface complète pour chercher et discuter", url: "https://lmstudio.ai", procs: &["lm studio"], paths: &["/Applications/LM Studio.app"], bin: "", winget: "cask:lm-studio", console: false },
    ToolDef { name: "Jan", what: "Alternative libre à ChatGPT, hors ligne", url: "https://jan.ai", procs: &["jan"], paths: &["/Applications/Jan.app"], bin: "", winget: "cask:jan", console: false },
    ToolDef { name: "GPT4All", what: "Discussion et questions sur tes documents", url: "https://www.nomic.ai/gpt4all", procs: &["gpt4all"], paths: &["/Applications/GPT4All.app", "/Applications/gpt4all.app"], bin: "", winget: "cask:gpt4all", console: false },
    ToolDef { name: "ComfyUI", what: "Création d'images et de vidéos par nœuds", url: "https://www.comfy.org/download", procs: &["comfyui"], paths: &["/Applications/Comfy Desktop.app"], bin: "", winget: "cask:comfy", console: false },
    ToolDef { name: "llama.cpp", what: "Le moteur de référence, pour utilisateurs avancés", url: "https://github.com/ggml-org/llama.cpp/releases", procs: &["llama-server", "llama-cli"], paths: &[], bin: "llama-server", winget: "formula:llama.cpp", console: true },
    ToolDef { name: "Msty", what: "Plusieurs modèles côte à côte, prise en main facile", url: "https://msty.ai", procs: &["msty"], paths: &["/Applications/Msty.app"], bin: "", winget: "cask:msty", console: false },
    ToolDef { name: "Lemonade Server", what: "Serveur local d'AMD pour GPU et puces Ryzen AI", url: "https://lemonade-server.ai", procs: &["lemonade"], paths: &[], bin: "", winget: "", console: false },
];

/// Logiciels proposés sur Windows.
#[cfg(windows)]
pub static TOOLS: &[ToolDef] = &[
    ToolDef { name: "Ollama", what: "Le plus simple, en ligne de commande ou avec son app", url: "https://ollama.com/download", procs: &["ollama"], paths: &["AppData/Local/Programs/Ollama/ollama.exe"], bin: "ollama.exe", winget: "Ollama.Ollama", console: false },
    ToolDef { name: "Strata", what: "Gros modèles MoE répartis entre GPU, RAM et SSD", url: "https://github.com/Niko1221/Strata", procs: &["strata"], paths: &["AppData/Local/Strata", ".strata"], bin: "strata.exe", winget: "Niko1221.Strata", console: false },
    ToolDef { name: "Pinokio", what: "Installe en un clic les IA d'image, voix et vidéo", url: "https://pinokio.co", procs: &["pinokio"], paths: &["AppData/Local/Programs/Pinokio", "pinokio"], bin: "", winget: "pinokiocomputer.pinokio", console: false },
    ToolDef { name: "LM Studio", what: "Interface complète pour chercher et discuter", url: "https://lmstudio.ai", procs: &["lm studio"], paths: &["AppData/Local/Programs/LM Studio", "AppData/Local/Programs/lm-studio"], bin: "", winget: "ElementLabs.LMStudio", console: false },
    ToolDef { name: "Jan", what: "Alternative libre à ChatGPT, hors ligne", url: "https://jan.ai", procs: &["jan.exe"], paths: &["AppData/Local/Programs/jan"], bin: "", winget: "Jan.Jan", console: false },
    ToolDef { name: "GPT4All", what: "Discussion et questions sur tes documents", url: "https://www.nomic.ai/gpt4all", procs: &["gpt4all"], paths: &["gpt4all"], bin: "", winget: "nomic.gpt4all", console: false },
    ToolDef { name: "ComfyUI", what: "Création d'images et de vidéos par nœuds", url: "https://www.comfy.org/download", procs: &["comfyui"], paths: &["AppData/Local/Programs/ComfyUI", "AppData/Local/Programs/@comfyorgcomfyui-electron"], bin: "", winget: "Comfy.ComfyUI-Desktop", console: false },
    ToolDef { name: "llama.cpp", what: "Le moteur de référence, pour utilisateurs avancés", url: "https://github.com/ggml-org/llama.cpp/releases", procs: &["llama-server", "llama-cli"], paths: &[], bin: "llama-server.exe", winget: "ggml.llamacpp", console: true },
    ToolDef { name: "Msty", what: "Plusieurs modèles côte à côte, prise en main facile", url: "https://msty.ai", procs: &["msty"], paths: &["AppData/Local/Programs/Msty"], bin: "", winget: "CloudStack.Msty", console: false },
    ToolDef { name: "Lemonade Server", what: "Serveur local d'AMD pour GPU et puces Ryzen AI", url: "https://lemonade-server.ai", procs: &["lemonade"], paths: &["AppData/Local/lemonade_server"], bin: "", winget: "AMD.LemonadeServer", console: false },
];

impl ToolDef {
    pub fn is_running(&self, process: &str) -> bool {
        self.procs.iter().any(|p| process.starts_with(p))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Suits {
    No,
    Limited,
    Yes,
}

/// Ce logiciel convient-il à cette machine ? D'après les exigences publiées par chaque éditeur (décembre 2026).
pub fn suits(tool: &str, h: &Hw) -> (Suits, String) {
    #[cfg(target_os = "macos")]
    {
        return suits_mac(tool, h);
    }
    #[cfg(not(target_os = "macos"))]
    {
        suits_other(tool, h)
    }
}

#[cfg(target_os = "macos")]
fn suits_mac(tool: &str, h: &Hw) -> (Suits, String) {
    use Suits::*;
    let ram = h.ram_total as f32 / 1e9;
    let r = |s, t: &str| (s, t.to_owned());
    match tool {
        "Strata" => r(No, "Demande une carte NVIDIA dédiée, absente de ce Mac"),
        "Lemonade Server" => r(No, "Pensé pour les puces AMD Ryzen AI"),
        "LM Studio" if ram < 15.0 => r(Limited, "Conseillé : 16 Go de mémoire unifiée"),
        "Jan" if ram < 7.5 => r(No, "Demande 8 Go de mémoire"),
        "ComfyUI" if ram < 8.0 => r(Limited, "Petits modèles seulement, calcul sur le processeur"),
        "Pinokio" if ram < 8.0 => r(Limited, "Beaucoup de ses IA demandent une carte dédiée"),
        "Msty" if ram < 7.5 => r(Limited, "8 Go de mémoire conseillés"),
        "Ollama" => r(Yes, "Fonctionne sur le processeur et profite des puces Apple"),
        "llama.cpp" => r(Yes, "Fonctionne sur le processeur, et sur Metal en option"),
        _ => r(Yes, "Ta machine convient"),
    }
}

#[cfg(not(target_os = "macos"))]
fn suits_other(tool: &str, h: &Hw) -> (Suits, String) {
    use Suits::*;
    let g = h.best_gpu();
    let ram = h.ram_total as f32 / (1u64 << 30) as f32;
    let vram = g.map_or(0.0, |g| g.vram as f32 / (1u64 << 30) as f32);
    let nv = g.filter(|g| g.nvidia);
    let cuda = nv.and_then(|g| g.cuda);
    let driver: f32 = nv.and_then(|g| g.driver.parse().ok()).unwrap_or(0.0);
    #[cfg(target_arch = "x86_64")]
    let (avx, avx2) = (is_x86_feature_detected!("avx"), is_x86_feature_detected!("avx2"));
    #[cfg(not(target_arch = "x86_64"))]
    let (avx, avx2) = (true, true);
    let r = |s, t: &str| (s, t.to_owned());

    match tool {
        "Ollama" => match cuda {
            Some(c) if c < (5, 0) => r(Limited, "Carte NVIDIA trop ancienne : le processeur fera le travail"),
            Some(c) if driver > 0.0 && driver < if c < (7, 0) { 570.0 } else { 551.0 } => {
                r(Limited, "Mets à jour le pilote NVIDIA pour profiter de ta carte")
            }
            Some(_) => r(Yes, "Ta carte NVIDIA est prise en charge"),
            None if g.is_some() => r(Yes, "Ta carte passe par Vulkan"),
            None => r(Yes, "Fonctionne sur le processeur"),
        },
        "Strata" => match (g, cuda) {
            (None, _) => r(No, "Demande une carte graphique dédiée"),
            (_, Some(c)) if c < (6, 0) => r(No, "Demande une NVIDIA GTX 10 ou plus récente"),
            _ if vram < 5.5 => (No, format!("Ses modèles démarrent à 6 Go de VRAM, tu en as {vram:.0}")),
            (_, Some(c)) if c < (7, 5) => r(Limited, "Carte acceptée par le moteur CUDA 12, à titre expérimental"),
            (_, Some(_)) => r(Yes, "Ta carte RTX est prise en charge"),
            _ => r(Limited, "Vérifie que ta carte est dans la liste AMD ou Intel de Strata"),
        },
        "LM Studio" if !avx2 => r(No, "Demande un processeur AVX2"),
        "LM Studio" if ram < 15.0 || vram < 3.5 => r(Limited, "Conseillé : 16 Go de RAM et 4 Go de VRAM"),
        "Jan" if ram < 7.5 => r(No, "Demande 8 Go de RAM"),
        "Jan" if ram < 15.0 => r(Limited, "Petits modèles de 3B seulement"),
        "GPT4All" if !avx => r(No, "Processeur trop ancien"),
        "GPT4All" => r(Yes, "Fonctionne même sans carte graphique"),
        "ComfyUI" if vram < 1.9 => r(Limited, "Sans carte dédiée, une image prend de longues minutes"),
        "ComfyUI" if vram < 5.5 => (Limited, format!("{vram:.0} Go de VRAM : petits modèles seulement, lents")),
        "Pinokio" if vram < 5.5 => r(Limited, "Beaucoup de ses IA demandent 6 Go de VRAM"),
        "Lemonade Server" if nv.is_some() || g.is_none() => r(Limited, "Pensé pour les puces AMD, sans avantage ici"),
        "Msty" if ram < 7.5 => r(Limited, "8 Go de RAM conseillés"),
        "llama.cpp" => r(Yes, "Accepte toutes les cartes, en ligne de commande"),
        _ => r(Yes, "Ta machine convient"),
    }
}

#[derive(Clone, Default)]
pub struct Local {
    pub installed: Vec<bool>,
    /// Modèles Ollama présents sur le disque : nom et taille en octets.
    pub models: Vec<(String, u64)>,
    /// Modèles Ollama chargés en mémoire à cet instant.
    pub loaded: Vec<String>,
}

fn home() -> PathBuf {
    crate::win::home()
}

#[cfg(windows)]
fn installed_names() -> Vec<String> {
    use windows_registry::{CURRENT_USER, LOCAL_MACHINE};
    const U: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall";
    const W: &str = "Software\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall";
    let mut v = Vec::new();
    for (root, path) in [(CURRENT_USER, U), (LOCAL_MACHINE, U), (LOCAL_MACHINE, W)] {
        let Ok(k) = root.open(path) else { continue };
        let Ok(keys) = k.keys() else { continue };
        v.extend(keys.filter_map(|n| k.open(n).ok()?.get_string("DisplayName").ok()));
    }
    v
}

/// Les applications installées dans /Applications et ~/Applications.
#[cfg(target_os = "macos")]
fn installed_names() -> Vec<String> {
    crate::installed::list().into_iter().map(|s| s.name).collect()
}

/// « Jan 0.7.1 » désigne Jan ; « January Planner » non.
pub fn same_product(display: &str, name: &str) -> bool {
    let (d, n) = (display.trim().to_lowercase(), name.to_lowercase());
    d.strip_prefix(&n).is_some_and(|r| {
        let r = r.trim_start_matches([' ', '-']);
        r.is_empty() || r.starts_with(|c: char| c.is_ascii_digit()) || r.starts_with("version") || r.starts_with("desktop")
    })
}

fn ollama_models(root: &Path) -> Vec<(String, u64)> {
    fn walk(dir: &Path, base: &Path, depth: u8, out: &mut Vec<(String, u64)>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                if depth < 6 {
                    walk(&p, base, depth + 1, out);
                }
                continue;
            }
            let Some(j) = std::fs::read(&p).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()) else {
                continue;
            };
            let size = j["layers"].as_array().map_or(0, |l| l.iter().filter_map(|x| x["size"].as_u64()).sum());
            let parts: Vec<_> =
                p.strip_prefix(base).unwrap_or(&p).iter().map(|x| x.to_string_lossy().into_owned()).collect();
            // registre / espace / modèle / étiquette
            if let [_, ns @ .., model, tag] = parts.as_slice() {
                let ns = ns.join("/");
                let pre = if ns.is_empty() || ns == "library" { String::new() } else { format!("{ns}/") };
                out.push((format!("{pre}{model}:{tag}"), size));
            }
        }
    }
    let mut v = Vec::new();
    let base = root.join("manifests");
    walk(&base, &base, 0, &mut v);
    v.sort();
    v
}

/// Petite requête HTTP locale : évite d'embarquer un client complet pour une seule adresse.
fn ollama_loaded() -> Vec<String> {
    let get = || -> Option<Vec<String>> {
        let a: SocketAddr = "127.0.0.1:11434".parse().ok()?;
        let mut c = TcpStream::connect_timeout(&a, Duration::from_millis(300)).ok()?;
        c.set_read_timeout(Some(Duration::from_millis(800))).ok()?;
        c.write_all(b"GET /api/ps HTTP/1.0\r\nHost: localhost\r\n\r\n").ok()?;
        let mut s = String::new();
        c.take(1 << 20).read_to_string(&mut s).ok()?;
        let j: serde_json::Value = serde_json::from_str(s.split_once("\r\n\r\n")?.1).ok()?;
        Some(j["models"].as_array()?.iter().filter_map(|m| m["name"].as_str().map(str::to_owned)).collect())
    };
    get().unwrap_or_default()
}

pub fn scan() -> Local {
    let names = installed_names();
    let home = home();
    let path: Vec<PathBuf> =
        std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    let installed = TOOLS
        .iter()
        .map(|t| {
            names.iter().any(|n| same_product(n, t.name))
                || t.paths.iter().any(|p| {
                    let p = Path::new(p);
                    if p.is_absolute() { p.exists() } else { home.join(p).exists() }
                })
                || (!t.bin.is_empty() && path.iter().any(|d| d.join(t.bin).is_file()))
        })
        .collect();
    let root = std::env::var_os("OLLAMA_MODELS").map_or_else(|| home.join(".ollama/models"), PathBuf::from);
    Local { installed, models: ollama_models(&root), loaded: ollama_loaded() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(id: &str) -> &'static Model {
        MODELS.iter().find(|m| m.id == id).unwrap()
    }
    const RTX4090: Budget = Budget { vram: 25.3, ram: 50.0, gpu_bw: 1008.0, ram_bw: 90.0, ram_free: 40.0 };
    const ZBOOK: Budget = Budget { vram: 1.7, ram: 12.5, gpu_bw: 80.0, ram_bw: 34.0, ram_free: 6.0 };
    const OFFICE: Budget = Budget { vram: 0.0, ram: 3.5, gpu_bw: 0.0, ram_bw: 25.0, ram_free: 3.0 };

    #[test]
    fn big_gpu_runs_8b_fully_and_fast() {
        let f = fit(get("llama3.1:8b"), &RTX4090, 8.0);
        assert_eq!(f.gpu, 1.0);
        // Mesures publiées pour ce couple : environ 100 à 140 tokens/s.
        assert!((80.0..170.0).contains(&f.speed.unwrap()), "{f:?}");
    }

    #[test]
    fn small_gpu_shares_with_ram() {
        let f = fit(get("llama3.1:8b"), &ZBOOK, 4.0);
        assert!(f.gpu > 0.2 && f.gpu < 0.5 && f.level < Level::Great && f.level > Level::No, "{f:?}");
        assert_eq!(fit(get("llama3.3:70b"), &ZBOOK, 4.0).level, Level::No);
        assert_eq!(fit(get("llama3.1:8b"), &OFFICE, 4.0).level, Level::No);
    }

    #[test]
    fn moe_is_faster_than_dense_of_same_size() {
        let moe = fit(get("qwen3-coder:30b"), &RTX4090, 8.0).speed.unwrap();
        let dense = fit(get("muse-glimmer-1.5:30b"), &RTX4090, 8.0).speed.unwrap();
        assert!(moe > dense * 2.0);
    }

    #[test]
    fn more_context_needs_more_memory_and_min_vram_blocks() {
        let m = get("qwen3:8b");
        assert!(fit(m, &ZBOOK, 32.0).need > fit(m, &ZBOOK, 4.0).need + 2.0);
        let s = MODELS.iter().find(|m| m.tool == Tool::Strata).unwrap();
        assert!(fit(s, &ZBOOK, 4.0).min_vram && !fit(s, &RTX4090, 4.0).min_vram);
    }

    #[test]
    fn every_machine_gets_a_sound_recommendation() {
        for b in [RTX4090, ZBOOK, OFFICE] {
            for u in [CHAT, CODE, VISION] {
                let (m, f) = recommend(u, &b, 4.0).expect("aucune recommandation");
                println!("{:>5} Go VRAM usage {u}: {} {:.0} tok/s", b.vram, m.name, f.speed.unwrap_or(0.0));
                assert!(f.level > Level::No && f.need <= b.vram + b.ram);
            }
        }
    }

    #[test]
    fn catalog_is_consistent() {
        let mut seen = std::collections::HashSet::new();
        for m in MODELS {
            assert!(seen.insert(m.name), "doublon {}", m.name);
            assert!(m.active <= m.params && m.size > 0.0 && m.uses != 0, "{}", m.name);
        }
    }

    #[test]
    fn full_catalog_has_no_duplicate_and_has_uncensored() {
        let c = catalog();
        let ids: std::collections::HashSet<_> = c.iter().filter(|m| m.tool == Tool::Ollama).map(|m| m.id).collect();
        assert_eq!(ids.len(), c.iter().filter(|m| m.tool == Tool::Ollama).count());
        assert!(c.len() > 500 && c.iter().filter(|m| m.uses & FREE != 0).count() > 100);
        assert!(c.iter().all(|m| m.active <= m.params && m.size > 0.0 && m.uses != 0));
        // Images et sons viennent du catalogue de CStudio : aucun modèle ne renvoie vers un autre logiciel.
        assert!(c.iter().all(|m| m.uses & MEDIA == 0 && !m.id.contains("pinokio")));
        assert!(c.iter().filter(|m| m.tool == Tool::Ollama).all(|m| crate::hf::id_ok(m.id)));
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn tools_match_hardware() {
        use crate::hw::GpuInfo;
        let mk = |vram: u64, cuda, driver: &str| Hw {
            ram_total: 16 << 30,
            gpus: vec![GpuInfo { discrete: true, nvidia: true, vram: vram << 30, cuda: Some(cuda), driver: driver.into(), ..Default::default() }],
            ..Default::default()
        };
        let old = mk(2, (5, 0), "582.53");
        let rtx = mk(12, (8, 9), "590.10");
        assert_eq!((suits("Ollama", &old).0, suits("Strata", &old).0), (Suits::Yes, Suits::No));
        assert_eq!((suits("Ollama", &rtx).0, suits("Strata", &rtx).0), (Suits::Yes, Suits::Yes));
        assert_eq!(suits("Ollama", &mk(2, (5, 0), "550.00")).0, Suits::Limited);
        assert_eq!(suits("Strata", &Hw { ram_total: 16 << 30, ..Default::default() }).0, Suits::No);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn tools_match_hardware() {
        let h = Hw { ram_total: 16 << 30, ..Default::default() };
        assert_eq!(suits("Ollama", &h).0, Suits::Yes);
        assert_eq!(suits("llama.cpp", &h).0, Suits::Yes);
        assert_eq!(suits("Strata", &h).0, Suits::No);
        assert_eq!(suits("Lemonade Server", &h).0, Suits::No);
        let small = Hw { ram_total: 4 << 30, ..Default::default() };
        assert_eq!(suits("Jan", &small).0, Suits::No);
    }

    #[test]
    fn product_names() {
        assert!(same_product("LM Studio 0.4.2", "LM Studio") && same_product("Jan", "Jan"));
        assert!(same_product("Ollama version 0.21.0", "Ollama"));
        assert!(!same_product("January Planner", "Jan") && !same_product("Strata Design 3D", "Strata"));
    }

    #[test]
    fn manifests_are_read() {
        let d = std::env::temp_dir().join(format!("configmam-test-{}", std::process::id()));
        let f = d.join("manifests/registry.ollama.ai/library/qwen3");
        std::fs::create_dir_all(&f).unwrap();
        std::fs::write(f.join("4b"), r#"{"layers":[{"size":10},{"size":5}]}"#).unwrap();
        let v = ollama_models(&d);
        std::fs::remove_dir_all(&d).unwrap();
        assert_eq!(v, vec![("qwen3:4b".to_owned(), 15)]);
    }
}
