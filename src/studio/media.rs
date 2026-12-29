//! Images, voix, musique et transcription : modèles proposés, création, lecture des images et du son.

use super::*;
use crate::ai::{Budget, Level};
use eframe::egui::ColorImage;
use std::process::Stdio;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Kind {
    Image,
    Voice,
    /// Musique et bruitages.
    Music,
    /// Chansons avec paroles.
    Song,
    Video,
    Listen,
    /// Lecture naturelle, avec des voix livrées ou la sienne.
    Read,
    /// Imitation d'une voix enregistrée.
    Clone,
    /// Nettoyage d'un enregistrement.
    Clean,
    /// Remplacement de la voix d'une chanson.
    Swap,
}
impl Kind {
    pub fn noun(self) -> &'static str {
        match self {
            Kind::Image => "image",
            Kind::Voice => "voix de synthèse",
            Kind::Music => "musique et bruitages",
            Kind::Song => "chansons",
            Kind::Video => "vidéo",
            Kind::Listen => "transcription",
            Kind::Read => "lecture naturelle",
            Kind::Clone => "imitation d'une voix",
            Kind::Clean => "nettoyage du son",
            Kind::Swap => "ma voix dans une chanson",
        }
    }
    pub fn engine(self) -> &'static str {
        match self {
            Kind::Image | Kind::Video => "sd",
            Kind::Voice | Kind::Clean => "voix",
            Kind::Read => "parole",
            Kind::Clone => "llama",
            Kind::Music => "musique",
            Kind::Song => "chansons",
            Kind::Swap => "chant",
            Kind::Listen => "ecoute",
        }
    }
}

/// (nom sur le disque, adresse, taille, empreinte)
pub type Part = (&'static str, &'static str, u64, &'static str);

pub struct Asset {
    pub id: &'static str,
    pub name: &'static str,
    pub what: &'static str,
    pub kind: Kind,
    pub files: &'static [Part],
    /// Réglages du programme ; « {x} » désigne le fichier x du modèle.
    pub args: &'static [&'static str],
    pub steps: u32,
    /// Go de mémoire vive et vidéo à réunir.
    pub need: f32,
}

macro_rules! hf { ($r:literal, $f:literal) => { concat!("https://huggingface.co/", $r, "/resolve/main/", $f) }; }
macro_rules! tts { ($f:literal) => { concat!("https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/", $f) }; }

pub const Z_VAE: Part = ("flux1-vae-bf16.safetensors", hf!("wbruna/Z-Image-Turbo-sdcpp-GGUF", "ae_bf16.safetensors"), 167666902, "f5b59a26851551b67ae1fe58d32e76486e1e812def4696a4bea97f16604d40a3");
pub const FLUX2_VAE: Part = ("flux2-vae.safetensors", hf!("ai-toolkit/flux2_vae", "ae.safetensors"), 336211292, "868fe7b343cc8f3a19dbcfcafbc3d5f888802be3f89bd81b65b3621a066ce8f3");
pub const UMT5: Part = ("umt5-xxl-q4.gguf", hf!("city96/umt5-xxl-encoder-gguf", "umt5-xxl-encoder-Q4_K_M.gguf"), 3655145312, "17cf97a5bbbc60a646d6105b832b6f657ce904a8a1ad970e4b59df0c67584a40");
pub const TAE22: Part = ("taew2_2.safetensors", "https://raw.githubusercontent.com/madebyollin/taehv/main/safetensors/taew2_2.safetensors", 22848048, "b84609b2a133d48434bd9636bfcb44bf05168dc436e2d3cecf26256faa1f5325");
pub const QWEN4B: Part = ("qwen3-4b-q4.gguf", hf!("unsloth/Qwen3-4B-GGUF", "Qwen3-4B-Q4_K_M.gguf"), 2497281312, "f6f851777709861056efcdad3af01da38b31223a3ba26e61a4f8bf3a2195813a");

// Partagés entre la musique et les bruitages.
const T5: Part = ("t5gemma-encoder-q8.gguf", hf!("thepatch/t5gemma-b-b-ul2-GGUF", "t5gemma-b-b-ul2-encoder-0.3B-v1.0-Q8_0.gguf"), 299297568, "3a182ed5d3c9d551069dd715f4f7714768a9da1783a48e0558e7bcb3b9acb1b6");
const T5_WORDS: Part = ("t5gemma-vocab.gguf", hf!("thepatch/t5gemma-b-b-ul2-GGUF", "t5gemma-b-b-ul2-v1.0-vocab.gguf"), 13838496, "d58ef75568789d5d394a67231c853803bd24778d136aa0d1990210bcdd485d32");
const SA3: &[&str] = &["--dit", "{0}", "--same", "{1}", "--cond", "{2}", "--t5", "{3}", "--tok", "{4}"];
/// Conditions d'usage des modèles de musique et de bruitages.
pub const MUSIC_LICENSE: &str = "https://huggingface.co/stabilityai/stable-audio-3-small-music/blob/main/LICENSE.md";

pub static ASSETS: &[Asset] = &[
    Asset {
        id: "dreamshaper", name: "DreamShaper 8 LCM", what: "Illustrations et portraits, en 6 étapes. Le meilleur choix sans grosse carte.", kind: Kind::Image, steps: 6, need: 3.0,
        files: &[("dreamshaper8-lcm-q8.gguf", hf!("haven-ai-companion/dreamshaper8-lcm-gguf", "DreamShaper8_LCM_q8_0.gguf"), 1802206336, "dd06826d1eca711efa38190395a5ee949d0427fc6422c39433358a815e5b066c")],
        args: &["-m", "{0}", "--sampling-method", "lcm", "--cfg-scale", "1.5"],
    },
    Asset {
        id: "sd-turbo", name: "SD Turbo", what: "Le plus rapide : une image en 2 étapes, moins de détails.", kind: Kind::Image, steps: 2, need: 3.2,
        files: &[("sd-turbo-q8.gguf", hf!("Green-Sky/SD-Turbo-GGUF", "sd_turbo-f16-q8_0.gguf"), 2023745376, "d50be7655f0a554cf8041c145d88b210bd5f3c545423119dee62ae08cae51580")],
        args: &["-m", "{0}", "--sampling-method", "euler_a", "--cfg-scale", "1"],
    },
    Asset {
        id: "sdxl-turbo", name: "SDXL Turbo", what: "Plus de détails et de réalisme, en 4 étapes.", kind: Kind::Image, steps: 4, need: 6.0,
        files: &[("sdxl-turbo-q8.gguf", hf!("OlegSkutte/sdxl-turbo-GGUF", "sd_xl_turbo_1.0.q8_0.gguf"), 4098988672, "f5659e6cdad699b1432870cc9fe811359e45c8a331687be505d0ba05c8364720")],
        args: &["-m", "{0}", "--sampling-method", "euler_a", "--cfg-scale", "1"],
    },
    Asset {
        id: "flux2-klein", name: "FLUX.2 klein 4B", what: "Suit très bien la description et sait modifier une image, en 4 étapes.", kind: Kind::Image, steps: 4, need: 7.0,
        files: &[
            ("flux2-klein-4b-q4.gguf", hf!("unsloth/FLUX.2-klein-4B-GGUF", "flux-2-klein-4b-Q4_0.gguf"), 2460394048, "d7d4c306c1ad9568a26d33cfd32a35aefdb180ca134e76e40d7acdf04b7e62f5"),
            QWEN4B,
            FLUX2_VAE,
        ],
        args: &["--diffusion-model", "{0}", "--llm", "{1}", "--vae", "{2}", "--cfg-scale", "1"],
    },
    Asset {
        id: "z-image", name: "Z-Image Turbo", what: "Photos réalistes et texte lisible dans l'image, en 8 étapes.", kind: Kind::Image, steps: 8, need: 8.0,
        files: &[
            ("z-image-turbo-q4.gguf", hf!("leejet/Z-Image-Turbo-GGUF", "z_image_turbo-Q4_0.gguf"), 3683370944, "2bc57986874c84f7ec6d02d9d7070a53b0029954a0e38a6e1342eb91095572f5"),
            QWEN4B,
            Z_VAE,
        ],
        args: &["--diffusion-model", "{0}", "--llm", "{1}", "--vae", "{2}", "--cfg-scale", "1"],
    },
    Asset {
        id: "wan-5b", name: "Wan 2.2 5B Turbo", what: "Belles vidéos en 4 étapes, à partir d'un texte ou d'une image.", kind: Kind::Video, steps: 4, need: 3.0,
        files: &[
            ("wan22-5b-turbo-q4.gguf", hf!("hum-ma/Wan2.2-TI2V-5B-Turbo-GGUF", "Wan2_2-TI2V-5B-Turbo-Q4_K_M.gguf"), 3437927136, "13b3bee8fcafd9f9a3778ed1a0ca973f4a7d152094ea305f8384b0abd7e1ad51"),
            UMT5,
            TAE22,
        ],
        args: &["{0}", "{1}", "{2}"],
    },
    Asset {
        id: "lingbot-30b", name: "LingBot-Video 30B", what: "Le plus puissant : 30 milliards de paramètres, réduits de 60 à 18 Go pendant leur arrivée.", kind: Kind::Video, steps: 8, need: 4.0,
        files: &[
            // Adresse d'un dossier : le modèle est compressé pendant son arrivée, voir flux.rs.
            ("lingbot-30b-dmd-q4.gguf", "https://huggingface.co/robbyant/lingbot-video-moe-dmd-30b-a3b/resolve/3541a488761a6ce7a19456c3cbf881319565dea6/transformer/", 17650543296, "93525cc9d48f48be8782cd39a70ee1a2aca79b082630e889b23e80100389a1e1"),
            ("qwen3-vl-4b-q4.gguf", hf!("Qwen/Qwen3-VL-4B-Instruct-GGUF", "Qwen3VL-4B-Instruct-Q4_K_M.gguf"), 2497281664, "66358cb18bb6b3b1b6675aa412c7a88ef01d228f481184d13668e5201c730a0a"),
            ("taew2_1.safetensors", "https://raw.githubusercontent.com/madebyollin/taehv/main/safetensors/taew2_1.safetensors", 22642902, "04766eac0221b5390b985ae3fdcca652cbb4b1e8b82b28ea7ff89dfad1b1a93f"),
        ],
        args: &["{0}", "{1}", "{2}"],
    },
    #[cfg(target_arch = "x86_64")]
    Asset {
        id: reader::MODEL, name: "Voix naturelle", what: "Douze voix, et la tienne à partir de dix secondes. Émotions, vitesse, textes très longs. ZONOS3 Mini.", kind: Kind::Read, steps: 0, need: 1.6,
        files: &[
            ("parole-modele.gguf", hf!("Zyphra/ZONOS3-Mini", "gguf/backbone-ptq.gguf"), 663150624, "66fceb6d73a8c30bde80249e4112bb308380ab7f3384fa11c8e4048115e4ceec"),
            ("parole-decodeur.gguf", hf!("Zyphra/ZONOS3-Mini", "gguf/zac-keep2.gguf"), 452325440, "834e5b70b88294afc3c702a478487e0664dcc6b574c16fc6167d72444aabeafd"),
            ("parole-nuances.gguf", hf!("Zyphra/ZONOS3-Mini", "gguf/steer.gguf"), 204960, "6e8e3f86e89a09801ce083b9286f43263ec696acfaff72e25aca537aa9efa90c"),
            ("parole-empreinte.gguf", hf!("Zyphra/ZONOS3-Mini", "gguf/spk-encoder.gguf"), 45385728, "9539f340b70be246005403b9c254732e180e85e0b3c57fb1973f0d6bc6c59bdc"),
            ("parole-gaspard.npy", hf!("Zyphra/ZONOS3-Mini", "gguf/voices/French/Gaspard_fr_M_1.embedding.npy"), 896, "6e19a9a545af6a263c00b997368d8396ff8abc761b53dce2a6d4df735f0766e9"),
            ("parole-ginevra.npy", hf!("Zyphra/ZONOS3-Mini", "gguf/voices/Italian/Ginevra_it_F_1.embedding.npy"), 896, "950ecf44f57fd053effd83c65f7f35059df0dcd1bb99dbc197b6649507171621"),
            ("parole-ximena.npy", hf!("Zyphra/ZONOS3-Mini", "gguf/voices/Spanish/Ximena_es_F_1.embedding.npy"), 896, "b9cc1284c52003705619b37f2c25c59e170d2c70650af39e5692b2fe91782bd6"),
            ("parole-rodrigo.npy", hf!("Zyphra/ZONOS3-Mini", "gguf/voices/Spanish/Rodrigo_es_M_1.embedding.npy"), 896, "0305b7ab40d5d4a1df07ed7aa1c164f64ede1ac4b6250fa56383b4c3ae03e1e1"),
            ("parole-thiago.npy", hf!("Zyphra/ZONOS3-Mini", "gguf/voices/Portuguese/Thiago_pt_M_1.embedding.npy"), 896, "fd1eee487091ef60636fe08cbafc15133c34a3f697629e1057e749c5b9893dc0"),
            ("parole-liesel.npy", hf!("Zyphra/ZONOS3-Mini", "gguf/voices/German/Liesel_de_F_1.embedding.npy"), 896, "2d44e40f8c1f43fcabaabf301e14bfc48325bf4596cb04e076d662d8b2724c5d"),
            ("parole-savannah.npy", hf!("Zyphra/ZONOS3-Mini", "gguf/voices/English/Savannah_en-American_F_1.embedding.npy"), 896, "dd81587e66f96fb62da47ef13d5d867de464ca386a83f01b4403cdd19629ca6c"),
            ("parole-imogen.npy", hf!("Zyphra/ZONOS3-Mini", "gguf/voices/English/Imogen_en-British_F_1.embedding.npy"), 896, "683424b91faeade48c8a92e05e1c3679366abbba443ef62eccba8dc40de48e9e"),
            ("parole-thaddeus.npy", hf!("Zyphra/ZONOS3-Mini", "gguf/voices/English/Thaddeus_en-announcervoice_M_1.embedding.npy"), 896, "fc8e21356730988aa20da70123991404345e0bdbfe3afe31e6371d8d93095461"),
            ("parole-rupert.npy", hf!("Zyphra/ZONOS3-Mini", "gguf/voices/English/Rupert_en-British_M_1.embedding.npy"), 896, "0c68e699376dbafdc1ab0fadc133f48e7df9cb33b3a7b80b05f42c5c0aad8fa7"),
        ],
        args: &[],
    },
    Asset {
        id: "siwis", name: "Siwis, français", what: "Voix féminine claire.", kind: Kind::Voice, steps: 0, need: 0.4,
        files: &[("vits-piper-fr_FR-siwis-medium", tts!("vits-piper-fr_FR-siwis-medium.tar.bz2"), 67207459, "375909aa30842b3a4efa10b1beb1d761af792960ae6873b4d53889f96c66195b")],
        args: &["{0}", "fr_FR-siwis-medium.onnx"],
    },
    Asset {
        id: "tom", name: "Tom, français", what: "Voix masculine posée.", kind: Kind::Voice, steps: 0, need: 0.4,
        files: &[("vits-piper-fr_FR-tom-medium", tts!("vits-piper-fr_FR-tom-medium.tar.bz2"), 67202955, "3d8258ef8466b5d5f2cc46c06e1415d3d01c9cbaeed8b6d5b3d152073672472c")],
        args: &["{0}", "fr_FR-tom-medium.onnx"],
    },
    Asset {
        id: "amy", name: "Amy, anglais", what: "Voix féminine américaine.", kind: Kind::Voice, steps: 0, need: 0.4,
        files: &[("vits-piper-en_US-amy-medium", tts!("vits-piper-en_US-amy-medium.tar.bz2"), 67223746, "9a5d1fc497f85e8022b785bff5f8105203b1e33099ee6265203efc70b0cb0264")],
        args: &["{0}", "en_US-amy-medium.onnx"],
    },
    Asset {
        id: voice::MODEL, name: "Imiter une voix, français", what: "Lit un texte avec ta voix, à partir de dix secondes d'enregistrement. Pocket TTS, de Kyutai.", kind: Kind::Clone, steps: 0, need: 1.0,
        files: &[
            ("pocket-tts-fr.gguf", hf!("EryriLabs/pocket-tts-GGUF", "french/pocket-tts-french.gguf"), 612681760, "73db75f9ead052c3b488ff1e3aea4a1558ce9d22ebcb7bd6489687fb89c62a1c"),
            ("pocket-tts-fr.mmproj.gguf", hf!("EryriLabs/pocket-tts-GGUF", "french/mmproj-pocket-tts-french.gguf"), 59858080, "ef157baf2b7c422caa2f66bee1f0b14829348ede347e1c756cb306925c23b8b7"),
        ],
        args: &["-m", "{0}", "--mmproj", "{1}", "--device", "none"],
    },
    Asset {
        id: voice::CLEANER, name: "Nettoyage du son", what: "Retire le souffle et les bruits de fond d'un enregistrement.", kind: Kind::Clean, steps: 0, need: 0.3,
        files: &[("dpdfnet2-48k.onnx", "https://github.com/k2-fsa/sherpa-onnx/releases/download/speech-enhancement-models/dpdfnet2_48khz_hr.onnx", 10596848, "0b399f8a58dc4d70d8cd97541f5c39869406145193b957d00a03b66070944928")],
        args: &["--speech-denoiser-dpdfnet-model={0}"],
    },
    Asset {
        id: "stable-audio-musique", name: "Stable Audio 3, musique", what: if cfg!(target_arch = "x86_64") { "Morceaux instrumentaux en stéréo, jusqu'à dix minutes." } else { "Morceaux instrumentaux en stéréo, jusqu'à deux minutes." }, kind: Kind::Music, steps: 8, need: 1.6,
        files: &[
            ("sa3-musique-dit-q8.gguf", hf!("thepatch/stable-audio-3-small-music-GGUF", "stable-audio-3-small-music-dit-0.5B-v1.0-Q8_0.gguf"), 504750784, "a68cfcd0d4c14aef0bc08a53d58b1ab0402822203e48388e2574d84a999d2042"),
            ("sa3-musique-same-f16.gguf", hf!("thepatch/stable-audio-3-small-music-GGUF", "stable-audio-3-small-music-same-s-v1.0-F16.gguf"), 216721728, "ae34819e33cb188e54c4102125e0926d6739978772923b05e00ce9e74684e736"),
            ("sa3-musique-cond.gguf", hf!("thepatch/stable-audio-3-small-music-GGUF", "stable-audio-3-small-music-conditioner-v1.0-F32.gguf"), 793184, "b9c24f2617a9b9a6ef28970b6d70cd6d97f39440c7c8f85720a6ecf8f0703862"),
            T5,
            T5_WORDS,
        ],
        args: SA3,
    },
    Asset {
        id: "stable-audio-bruitages", name: "Stable Audio 3, bruitages", what: "Pluie, pas, portes, moteurs, ambiances.", kind: Kind::Music, steps: 8, need: 1.6,
        files: &[
            ("sa3-bruitages-dit-q8.gguf", hf!("thepatch/stable-audio-3-small-sfx-GGUF", "stable-audio-3-small-sfx-dit-0.5B-v1.0-Q8_0.gguf"), 494224064, "cceae541b7241d0fd67b1d0bae036e03d0cd8cbdd7a485db7d5505ddc118943a"),
            ("sa3-bruitages-same-f16.gguf", hf!("thepatch/stable-audio-3-small-sfx-GGUF", "stable-audio-3-small-sfx-same-s-v1.0-F16.gguf"), 216721696, "e1854b7045a059f355639e0b92dd52a5f8701becb4a8a599035adb43124f4c89"),
            ("sa3-bruitages-cond.gguf", hf!("thepatch/stable-audio-3-small-sfx-GGUF", "stable-audio-3-small-sfx-conditioner-v1.0-F32.gguf"), 793184, "c4f253c47d8feadb236619b2fe72a5df9c6a99751382738ed4b96be7ad1bc517"),
            T5,
            T5_WORDS,
        ],
        args: SA3,
    },
    #[cfg(target_arch = "x86_64")]
    Asset {
        id: song::MODEL, name: "ACE-Step 1.5, chansons", what: "Chante tes paroles en cinquante langues, dans tous les styles, jusqu'à dix minutes.", kind: Kind::Song, steps: 8, need: 3.0,
        files: &[
            ("ace-step-1.5-partition-q8.gguf", hf!("Serveurperso/ACE-Step-1.5-GGUF", "acestep-5Hz-lm-1.7B-Q8_0.gguf"), 1975837568, "726f99a82f050b32ebc5c5e36acaa9d7acd06bfe5e579a62b00e0d0d6d0b7ec6"),
            ("ace-step-1.5-texte-q8.gguf", hf!("Serveurperso/ACE-Step-1.5-GGUF", "Qwen3-Embedding-0.6B-Q8_0.gguf"), 784144960, "972f23255e46adfe744a0eb9a0039f3c63988f65753b0968d776e8b27168c321"),
            ("ace-step-1.5-turbo-q4.gguf", hf!("Serveurperso/ACE-Step-1.5-GGUF", "acestep-v15-turbo-Q4_K_M.gguf"), 1445710272, "55b4d8514850f3d0f82536f37e99673aaf48df802b5ae5b153eea32a2e2daa5e"),
            ("ace-step-1.5-son.gguf", hf!("Serveurperso/ACE-Step-1.5-GGUF", "vae-BF16.gguf"), 337420928, "0599862ac5d15cd308e1d2e368373aea6c02e25ebd1737ad4a4562a0901b0ef8"),
        ],
        args: &[],
    },
    Asset {
        id: song::YUE, name: "YuE2 3B, chansons", what: "Voix très naturelles. Usage non commercial seulement, et bien plus lent sans grosse carte graphique.", kind: Kind::Song, steps: 0, need: 6.0,
        files: &[
            ("yue2/yue2-3b-q4_0.gguf", hf!("audio-cpp/Yue2-3B-GGUF", "yue2-3b-q4_0.gguf"), 2665641504, "b80215b59a7fe41a4c76b6163c0ae1031672f892b5951d66fefaa2053a815029"),
            ("yue2/yue2-vae-f16.gguf", hf!("audio-cpp/Yue2-3B-GGUF", "yue2-vae-f16.gguf"), 265218656, "d4f4a05d8f291ae820cd1e43609da3fa91b56465810091a2b08c3350b751719d"),
            ("yue2/sidecars/yue2-generation-config.json", hf!("audio-cpp/Yue2-3B-GGUF", "sidecars/yue2-generation-config.json"), 466, "203830cebde6e3644eb291925362990d198e66c3b6006cd11f1aaa21904bcc61"),
            ("yue2/sidecars/yue2-model-config.json", hf!("audio-cpp/Yue2-3B-GGUF", "sidecars/yue2-model-config.json"), 959, "ad3477bbef890bf98ae196c1e4b44779494a6231c4ab66f32708eabadf265329"),
            ("yue2/sidecars/yue2-qwen.tiktoken", hf!("audio-cpp/Yue2-3B-GGUF", "sidecars/yue2-qwen.tiktoken"), 2561218, "b2b1b8dfb5cc5f024bafc373121c6aba3f66f9a5a0269e243470a1de16a33186"),
            ("yue2/sidecars/yue2-vae-config.json", hf!("audio-cpp/Yue2-3B-GGUF", "sidecars/yue2-vae-config.json"), 1378, "f0191bb9694009956de44e0c361a6f1334760be4c8f848e599bde242a54a0970"),
        ],
        args: &[],
    },
    Asset {
        id: song::SWAP, name: "Ma voix chante", what: "Remplace la voix d'une chanson par la tienne, à partir d'un enregistrement. HTDemucs et SoulX-Singer.", kind: Kind::Swap, steps: 8, need: 3.0,
        files: &[
            ("htdemucs-q8.gguf", hf!("audio-cpp/audio.cpp-gguf", "HTDemucs-GGUF/htdemucs-q8_0.gguf"), 61940768, "b0f532ac6e5f373aeb11fa0df73253251e133832d9c8b9942dc58f50bc5b4388"),
            ("soulx-singer-svc-q8.gguf", hf!("audio-cpp/SoulX-Singer-GGUF", "SoulX-Singer-SVC-GGUF/soulx-singer-svc-q8_0.gguf"), 1593903776, "1ed47055d338ddaadd7951fd8e19057fb9c367725c91e21b1b3761515db39bbb"),
        ],
        args: &["{0}", "{1}"],
    },
    Asset {
        id: "whisper-base", name: "Whisper base", what: "Rapide, pour un son net.", kind: Kind::Listen, steps: 0, need: 0.5,
        files: &[("ggml-base-q5_1.bin", hf!("ggerganov/whisper.cpp", "ggml-base-q5_1.bin"), 59707625, "422f1ae452ade6f30a004d7e5c6a43195e4433bc370bf23fac9cc591f01a8898")],
        args: &["-m", "{0}"],
    },
    Asset {
        id: "whisper-small", name: "Whisper small", what: "Bon équilibre, une centaine de langues.", kind: Kind::Listen, steps: 0, need: 1.0,
        files: &[("ggml-small-q5_1.bin", hf!("ggerganov/whisper.cpp", "ggml-small-q5_1.bin"), 190085487, "ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb")],
        args: &["-m", "{0}"],
    },
    Asset {
        id: "whisper-turbo", name: "Whisper large v3 turbo", what: "Le plus précis, demande un processeur solide.", kind: Kind::Listen, steps: 0, need: 1.8,
        files: &[("ggml-large-v3-turbo-q5_0.bin", hf!("ggerganov/whisper.cpp", "ggml-large-v3-turbo-q5_0.bin"), 574041195, "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2")],
        args: &["-m", "{0}"],
    },
];

pub fn asset(id: &str) -> Option<&'static Asset> {
    ASSETS.iter().find(|a| a.id == id).or_else(|| hub::known().into_iter().find(|a| a.id == id))
}

/// Le catalogue, puis les modèles pris sur Hugging Face.
pub fn all() -> impl DoubleEndedIterator<Item = &'static Asset> {
    ASSETS.iter().chain(hub::known())
}

/// À l'aise ou non sur cette machine, pour un modèle qui demande `need` Go.
pub fn level(kind: Kind, need: f32, b: &Budget) -> Level {
    match kind {
        Kind::Image | Kind::Music | Kind::Song | Kind::Video if need > b.ram + b.vram => Level::No,
        Kind::Image if need <= b.vram => Level::Great,
        Kind::Image if need <= 3.5 => Level::Ok,
        Kind::Video if b.vram >= 8.0 => Level::Great,
        Kind::Song | Kind::Swap if b.vram < 6.0 => Level::Slow,
        Kind::Image | Kind::Video => Level::Slow,
        _ if need > 1.5 && b.vram < 4.0 => Level::Ok,
        _ => Level::Great,
    }
}

impl Asset {
    pub fn size(&self) -> u64 {
        self.files.iter().map(|f| f.2).sum()
    }
    pub fn key(&self) -> String {
        format!("media {}", self.id)
    }
    /// Le moteur qui le fait fonctionner.
    pub fn engine(&self) -> &'static str {
        if self.id == song::YUE { "chant" } else { self.kind.engine() }
    }
    /// Place sur cette machine.
    pub fn level(&self, b: &Budget) -> Level {
        level(self.kind, self.need, b)
    }
    pub fn args(&self, dir: &Path) -> Vec<String> {
        self.args
            .iter()
            .map(|a| (0..self.files.len()).fold((*a).to_owned(), |s, i| s.replace(&format!("{{{i}}}"), &dir.join(self.files[i].0).to_string_lossy())))
            .collect()
    }
}

/// Ce qui est complet sur le disque, avec les fichiers ajoutés à la main dans « studio\perso ».
pub fn installed(dirs: &[PathBuf]) -> BTreeMap<String, PathBuf> {
    let mut m = BTreeMap::new();
    for d in dirs.iter().rev().map(|d| d.join("studio")) {
        hub::load(&d);
        for a in all() {
            if a.files.iter().all(|f| d.join(f.0).exists()) {
                m.insert(a.id.to_owned(), d.clone());
            }
        }
        for p in std::fs::read_dir(d.join("perso")).into_iter().flatten().flatten().map(|e| e.path()) {
            if p.extension().is_some_and(|e| ["gguf", "safetensors", "ckpt"].iter().any(|x| e.eq_ignore_ascii_case(x))) {
                m.insert(format!("perso:{}", p.file_stem().unwrap_or_default().to_string_lossy()), p);
            }
        }
    }
    m
}

pub fn install(s: &Studio, a: &'static Asset, h: Hw) {
    install_then(s, a, h, |_| Ok(()));
}

/// Installe un modèle ; `first` reçoit le dossier avant le premier téléchargement.
pub fn install_then(s: &Studio, a: &'static Asset, h: Hw, first: impl FnOnce(&Path) -> Result<(), String> + Send + 'static) {
    s.start(&a.key(), a.name, move |t| {
        // Sans disque assez libre pour de gros modèles, le dossier par défaut suffit ; `room` vérifie la place.
        let _ = engines::choose_home(t, &h);
        if t.stopped() {
            return Err(win::STOPPED.into());
        }
        // Pour les images et les vidéos, notre moteur ne connaît qu'une partie des modèles.
        if !engines::own(&t.studio, a.engine(), &h) || a.engine() == "sd" && !ours_alone(a.id, a.what, a.args) {
            engines::install(t, a.engine(), &h)?;
        }
        let dir = t.studio.dirs()[0].join("studio");
        room(&dir, a.files.iter().filter(|f| !dir.join(f.0).exists()).map(|f| f.2).sum())?;
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        first(&dir)?;
        for (k, (name, url, size, sha)) in a.files.iter().enumerate() {
            let what = if a.files.len() > 1 { format!("Téléchargement, fichier {} sur {}", k + 1, a.files.len()) } else { "Téléchargement".into() };
            let to = dir.join(name);
            if to.exists() {
                continue;
            }
            if url.ends_with('/') {
                flux::install(t, url, &to, sha)?;
            } else if url.ends_with(".tar.bz2") {
                let file = dir.join(format!("{name}.tar.bz2"));
                t.fetch(&what, url, &file, *size, Some(sha))?;
                t.note("Décompression");
                // d'abord à côté : un dossier à moitié rempli ne doit pas passer pour installé
                let tmp = dir.join(format!("{name}.tmp"));
                let _ = std::fs::remove_dir_all(&tmp);
                engines::extract(&file, &tmp)?;
                std::fs::rename(tmp.join(name), &to).map_err(|e| e.to_string())?;
                let _ = std::fs::remove_dir(&tmp);
                let _ = std::fs::remove_file(&file);
            } else {
                t.fetch(&what, url, &to, *size, Some(sha))?;
            }
        }
        t.studio.change(|s| match a.kind {
            Kind::Image => s.image = a.id.into(),
            Kind::Voice => s.voice = a.id.into(),
            Kind::Read => s.voice = reader::stocks().next().map_or(String::new(), |v| v.0),
            _ => {}
        });
        Ok("Installé".into())
    });
}

/// Retire un modèle, sauf les fichiers qu'un autre modèle installé utilise.
pub fn remove(s: &Studio, id: &str) -> Result<(), String> {
    let Some(at) = s.has(id) else { return Ok(()) };
    let Some(a) = asset(id) else {
        std::fs::remove_file(&at).map_err(|e| e.to_string())?;
        s.refresh();
        return Ok(());
    };
    let kept: Vec<&str> = all().filter(|o| o.id != id && s.has(o.id).is_some()).flat_map(|o| o.files.iter().map(|f| f.0)).collect();
    for f in a.files.iter().filter(|f| !kept.contains(&f.0)) {
        let p = at.join(f.0);
        if p.is_dir() { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) }.map_err(|e| e.to_string())?;
        // Un sous-dossier du modèle disparaît avec son dernier fichier ; un dossier non vide refuse de lui-même.
        p.ancestors().skip(1).take(f.0.matches('/').count()).for_each(|d| drop(std::fs::remove_dir(d)));
    }
    hub::forget(&at, id);
    s.refresh();
    Ok(())
}

// ---------------------------------------------------------------- création

/// Dossier des créations, dans Images, Musique ou Vidéos.
pub fn out_dir(kind: Kind) -> PathBuf {
    if std::env::var_os("CSTUDIO_DOSSIER").is_some() {
        return base().join("creations");
    }
    #[cfg(windows)]
    {
        use windows::Win32::UI::Shell::{FOLDERID_Music, FOLDERID_Pictures, FOLDERID_Videos, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
        let id = match kind {
            Kind::Image => &FOLDERID_Pictures,
            Kind::Video => &FOLDERID_Videos,
            _ => &FOLDERID_Music,
        };
        // SAFETY: la chaîne rendue par Windows est copiée puis libérée.
        let p = unsafe {
            SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok().and_then(|p| {
                let s = p.to_string().ok();
                windows::Win32::System::Com::CoTaskMemFree(Some(p.0.cast()));
                s
            })
        };
        p.map(PathBuf::from).unwrap_or_else(base).join("CStudio")
    }
    #[cfg(target_os = "macos")]
    {
        let home = crate::win::home();
        let dir = match kind {
            Kind::Image => home.join("Pictures"),
            Kind::Video => home.join("Movies"),
            _ => home.join("Music"),
        };
        dir.join("CStudio")
    }
}

pub fn stamp() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis())
}

/// Suit un programme : chaque morceau de sa sortie passe par `line`, qui rend faux pour l'arrêter.
pub fn follow(mut c: std::process::Command, line: &mut dyn FnMut(&str) -> bool) -> Result<(), String> {
    cstudio::os::quiet(&mut c);
    let mut child = c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| format!("Le moteur ne démarre pas : {e}"))?;
    let _bound = cstudio::os::bind(&child);
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    let pipes: [Option<Box<dyn Read + Send>>; 2] = [child.stdout.take().map(|x| Box::new(x) as _), child.stderr.take().map(|x| Box::new(x) as _)];
    for mut p in pipes.into_iter().flatten() {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let (mut b, mut l) = ([0u8; 4096], Vec::new());
            while let Ok(n @ 1..) = p.read(&mut b) {
                for &x in &b[..n] {
                    if matches!(x, b'\r' | b'\n') {
                        let _ = tx.send(String::from_utf8_lossy(&std::mem::take(&mut l)).into_owned());
                    } else {
                        l.push(x);
                    }
                }
            }
            let _ = tx.send(String::from_utf8_lossy(&l).into_owned());
        });
    }
    drop(tx);
    let mut last = String::new();
    loop {
        let l = match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(l) => l,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => String::new(),
            Err(_) => break,
        };
        if !line(&l) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Arrêté.".into());
        }
        if l.to_lowercase().contains("error") || l.to_lowercase().contains("failed") {
            last = l;
        }
    }
    let s = child.wait().map_err(|e| e.to_string())?;
    if s.success() {
        return Ok(());
    }
    let m = last.to_lowercase();
    Err(if m.contains("memory") || m.contains("alloc") { "Mémoire insuffisante. Demande une création plus petite ou ferme un logiciel gourmand.".into() } else { format!("Le moteur s'est arrêté. {}", last.trim().trim_start_matches("error: ")) })
}

/// « 3/6 » dans une barre d'avancement de stable-diffusion.cpp.
fn step(l: &str) -> Option<(u64, u64)> {
    let t = l.rsplit('|').next()?.split_whitespace().next()?;
    let (a, b) = t.split_once('/')?;
    if !l.contains('|') { None } else { Some((a.parse().ok()?, b.parse().ok()?)) }
}

#[derive(Clone)]
pub struct Paint {
    pub model: String,
    pub prompt: String,
    pub size: (u32, u32),
    pub steps: u32,
    pub seed: u64,
    /// Image de départ, et part à réinventer.
    pub from: Option<PathBuf>,
    pub strength: f32,
}

pub fn preview() -> PathBuf {
    base().join("apercu.png")
}

pub fn paint_args(p: &Paint, at: &Path, out: &Path) -> Vec<String> {
    let mut v = match asset(&p.model) {
        Some(a) => a.args(at),
        None => vec!["-m".into(), at.to_string_lossy().into_owned()],
    };
    let n = |x: &dyn ToString| x.to_string();
    let path = |p: &Path| p.to_string_lossy().into_owned();
    v.extend(["-p".into(), p.prompt.clone(), "-W".into(), n(&p.size.0), "-H".into(), n(&p.size.1), "--steps".into(), n(&p.steps), "-s".into(), n(&p.seed), "-o".into(), path(out)]);
    v.extend(["--preview".into(), "proj".into(), "--preview-path".into(), path(&preview()), "--vae-tiling".into(), "-t".into(), n(&cstudio::os::physical_cores())]);
    if let Some(f) = &p.from {
        if p.model == "flux2-klein" {
            v.extend(["-r".into(), path(f)]); // ce modèle modifie d'après une référence
        } else {
            v.extend(["-i".into(), path(f), "--strength".into(), format!("{:.2}", p.strength)]);
        }
    }
    v
}

/// Écrit une image en PNG. `max` : le plus grand côté voulu, pour agrandir un aperçu.
fn save(p: &cstudio::paint::Picture, to: &Path, max: u32) -> Result<(), String> {
    let img = image::RgbImage::from_raw(p.w as u32, p.h as u32, p.rgb.clone()).ok_or("Image incomplète.")?;
    let k = max / img.width().max(img.height()).max(1);
    let img = if k > 1 { image::imageops::resize(&img, img.width() * k, img.height() * k, image::imageops::FilterType::Triangle) } else { img };
    img.save_with_format(to, image::ImageFormat::Png).map_err(|e| format!("L'image ne s'écrit pas : {e}"))
}

/// L'image de départ, recadrée au centre et mise à la taille demandée.
fn start_from(p: &Path, (w, h): (u32, u32)) -> Result<cstudio::paint::Picture, String> {
    let i = picture(p, 4096).ok_or("L'image de départ ne se lit pas.")?;
    let (iw, ih) = (i.resolution()[0] as u32, i.resolution()[1] as u32);
    let rgb: Vec<u8> = i.pixels().iter().flat_map(|c| [c.r(), c.g(), c.b()]).collect();
    let img = image::RgbImage::from_raw(iw, ih, rgb).ok_or("L'image de départ ne se lit pas.")?;
    let k = (iw as f64 / w as f64).min(ih as f64 / h as f64);
    let (cw, ch) = (((w as f64 * k) as u32).clamp(1, iw), ((h as f64 * k) as u32).clamp(1, ih));
    let cut = image::imageops::crop_imm(&img, (iw - cw) / 2, (ih - ch) / 2, cw, ch).to_image();
    let img = image::imageops::resize(&cut, w, h, image::imageops::FilterType::Triangle);
    Ok(cstudio::paint::Picture { w: w as usize, h: h as usize, rgb: img.into_raw() })
}

/// Notre moteur calcule-t-il ce modèle sans aide ? S'il se trompe, l'autre moteur s'installe au premier dessin.
pub fn ours_alone(id: &str, what: &str, args: &[&str]) -> bool {
    !args.contains(&"--prediction") && (["dreamshaper", "wan-5b"].contains(&id) || [hub::SD15, hub::WAN5].contains(&what))
}

/// Le fichier du modèle, si notre moteur sait dessiner avec.
fn ours(p: &Paint, at: &Path) -> Option<PathBuf> {
    let file = match asset(&p.model) {
        // Ce réglage n'est pas écrit dans le fichier, et notre moteur ne l'a pas : l'image serait grise.
        Some(a) if a.files.len() == 1 && !a.args.contains(&"--prediction") => at.join(a.files[0].0),
        Some(_) => return None,
        None => at.to_owned(),
    };
    cstudio::paint::knows(&file).then_some(file)
}

/// Le dessin par notre moteur.
fn draw(t: &Ticket, p: &Paint, file: &Path, out: &Path) -> Result<(), String> {
    use cstudio::paint::{Ask, Event, Way};
    let args = asset(&p.model).map_or(&[][..], |a| a.args);
    let after = |k: &str| args.iter().position(|a| *a == k).and_then(|i| args.get(i + 1)).copied();
    let from = p.from.as_ref().map(|f| start_from(f, p.size)).transpose()?;
    let ask = Ask {
        prompt: &p.prompt,
        avoid: "",
        size: (p.size.0 as usize, p.size.1 as usize),
        steps: p.steps as usize,
        guide: after("--cfg-scale").and_then(|v| v.parse().ok()).unwrap_or(7.0),
        seed: p.seed,
        way: if after("--sampling-method") == Some("lcm") { Way::Lcm } else { Way::Euler },
        from: from.as_ref().map(|f| (f, p.strength)),
    };
    let mut shown = (String::new(), 0);
    let pic = cstudio::paint::paint(file, &ask, cstudio::os::physical_cores(), &mut |e| {
        let (note, part) = match e {
            Event::Load => ("Chargement du modèle", 0.0),
            Event::Draw(x) => ("Dessin", x),
            Event::Finish(x) => ("Finition", x),
            Event::View(v) => {
                let _ = save(v, &preview(), 512);
                t.studio.0.ctx.request_repaint();
                return !t.stopped();
            }
        };
        let now = (note.to_owned(), (part * 100.0) as u64);
        if now != shown {
            t.edit(|j| (j.note, j.done, j.total) = (now.0.clone(), now.1, if part > 0.0 { 100 } else { 0 }));
            t.studio.0.ctx.request_repaint();
            shown = now;
        }
        !t.stopped()
    })?;
    save(&pic, out, 0)
}

pub fn paint(s: &Studio, p: Paint, h: Hw) {
    s.start("image", "Image", move |t| {
        let at = t.studio.has(&p.model).ok_or("Ce modèle n'est plus là.")?;
        if let Some(file) = ours(&p, &at).filter(|_| engines::own(&t.studio, "sd", &h)) {
            t.note("Chargement du modèle");
            t.studio.free_memory();
            let dir = t.studio.out(Kind::Image);
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let _ = std::fs::remove_file(preview());
            let (out, since) = (dir.join(format!("image-{}.png", stamp())), Instant::now());
            draw(t, &p, &file, &out)?;
            t.studio.0.ctx.request_repaint();
            return Ok(format!("{}\n{:.0} s", out.display(), since.elapsed().as_secs_f32()));
        }
        let exe = engines::ready(t, "sd", "sd-cli.exe")?.map_or_else(|| engines::install(t, "sd", &h).and_then(|_| engines::ready(t, "sd", "sd-cli.exe")).and_then(|e| e.ok_or("Installe d'abord un modèle d'images.".into())), Ok)?;
        t.note("Chargement du modèle");
        t.studio.free_memory(); // le modèle de texte et l'image se gêneraient
        let dir = t.studio.out(Kind::Image);
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let _ = std::fs::remove_file(preview());
        let out = dir.join(format!("image-{}.png", stamp()));
        let mut c = win::hidden(&exe);
        c.args(paint_args(&p, &at, &out)).current_dir(exe.parent().unwrap_or(Path::new(".")));
        let (mut drawing, mut finishing) = (false, false);
        let since = Instant::now();
        follow(c, &mut |l| {
            drawing |= l.contains("sampling started");
            finishing |= l.contains("sample completed");
            if let Some((a, b)) = step(l).filter(|_| drawing) {
                t.edit(|j| (j.note, j.done, j.total) = (if finishing { "Finition" } else { "Dessin" }.into(), a, b));
                t.studio.0.ctx.request_repaint();
            }
            !t.stopped()
        })?;
        if !out.is_file() {
            return Err("Le moteur n'a rendu aucune image.".into());
        }
        t.studio.0.ctx.request_repaint();
        Ok(format!("{}\n{:.0} s", out.display(), since.elapsed().as_secs_f32()))
    });
}

pub fn speak(s: &Studio, voice: String, text: String, speed: f32) {
    s.start("voix", "Voix", move |t| {
        let dll = engines::ready(t, "voix", "sherpa-onnx-c-api.dll")?.ok_or("Installe d'abord une voix.")?;
        let at = t.studio.has(&voice).ok_or("Cette voix n'est plus là.")?;
        let a = asset(&voice).ok_or("Voix inconnue.")?.args(&at);
        t.note("Lecture du texte");
        let dir = t.studio.out(Kind::Voice);
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let out = dir.join(format!("voix-{}.wav", stamp()));
        let ask = base().join("voix.json");
        std::fs::write(&ask, json!({"dll": dll, "dir": a[0], "model": a[1], "text": text.trim(), "speed": speed, "out": out}).to_string()).map_err(|e| e.to_string())?;
        let mut c = win::hidden(std::env::current_exe().map_err(|e| e.to_string())?);
        c.arg("--cstudio-voix").arg(&ask);
        let since = Instant::now();
        let r = follow(c, &mut |_| !t.stopped());
        let _ = std::fs::remove_file(&ask);
        r?;
        if !out.is_file() {
            return Err("Le moteur n'a rendu aucun son.".into());
        }
        play(&out);
        Ok(format!("{}\n{:.1} s", out.display(), since.elapsed().as_secs_f32()))
    });
}

/// Musique avec sa3.cpp, pour les cartes de 5 Go et plus et les processeurs sans AVX2.
pub fn compose_apart(t: &Ticket, a: &Asset, at: &Path, prompt: &str, secs: u32, seed: u64, out: &Path) -> Result<(), String> {
    let exe = engines::ready(t, "musique", "sa3-generate.exe")?.ok_or("Installe d'abord un modèle de musique ou de bruitages.")?;
    t.note("Chargement du modèle");
    t.studio.free_memory();
    let since = Instant::now();
    // Ce moteur lit mal les dossiers accentués : il travaille en chemins relatifs, puis le son est déplacé.
    let name = out.file_name().unwrap_or_default();
    let tmp = at.join(name);
    let mut c = win::hidden(&exe);
    c.current_dir(at).args(a.args(Path::new(""))).args(["--prompt", prompt, "--duration", &secs.to_string(), "--seed", &seed.to_string(), "--steps", &a.steps.to_string()]);
    c.args(["--threads", &cstudio::os::physical_cores().to_string(), "--out"]).arg(name);
    // Ce moteur n'écrit ses étapes qu'à la fin : on montre le temps écoulé.
    let mut shown = u64::MAX;
    let r = follow(c, &mut |_| {
        let now = since.elapsed().as_secs();
        if now != shown {
            shown = now;
            t.note(&format!("Composition, {now} s"));
            t.studio.0.ctx.request_repaint();
        }
        !t.stopped()
    });
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r?;
    if !tmp.is_file() {
        return Err("Le moteur n'a rendu aucun son.".into());
    }
    if std::fs::rename(&tmp, out).is_err() {
        std::fs::copy(&tmp, out).map_err(|e| e.to_string())?; // autre disque
        let _ = std::fs::remove_file(&tmp);
    }
    Ok(())
}

/// Processus à part : charge la bibliothèque de voix, lit le texte, écrit le fichier son.
pub fn speak_process(file: &str) -> i32 {
    let run = || -> Result<(), String> {
        let v: Value = serde_json::from_slice(&std::fs::read(file).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        let f = |k: &str| v[k].as_str().unwrap_or_default().to_owned();
        // Chemins relatifs : la bibliothèque lit mal les dossiers accentués.
        std::env::set_current_dir(f("dir")).map_err(|e| e.to_string())?;
        let speed = v["speed"].as_f64().unwrap_or(1.0) as f32;
        let tts = Tts::open(Path::new(&f("dll")), &f("model"))?;
        // Conversation : une phrase JSON par ligne en entrée, puis fréquence, nombre d'échantillons et son en sortie.
        if v["flow"] == true {
            let mut out = std::io::stdout().lock();
            for l in std::io::stdin().lines() {
                let text: String = serde_json::from_str(&l.map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
                let (sound, rate) = tts.say(&text, speed).unwrap_or_default();
                let pcm = voice::pcm(&sound);
                let mut b = Vec::with_capacity(8 + pcm.len() * 2);
                b.extend(rate.to_le_bytes());
                b.extend((pcm.len() as u32).to_le_bytes());
                pcm.iter().for_each(|x| b.extend(x.to_le_bytes()));
                out.write_all(&b).and_then(|()| out.flush()).map_err(|e| e.to_string())?;
            }
            return Ok(());
        }
        let (sound, rate) = tts.say(&f("text"), speed)?;
        std::fs::write(f("out"), voice::wav(&voice::pcm(&sound), rate, None)).map_err(|e| e.to_string())
    };
    run().map_or_else(
        |e| {
            eprintln!("error: {e}");
            1
        },
        |()| 0,
    )
}

/// SherpaOnnxOfflineTtsConfig de la version 1.13.8, seule version que nous installons.
#[repr(C)]
struct VoiceConfig {
    model: *const i8,
    lexicon: *const i8,
    tokens: *const i8,
    data_dir: *const i8,
    noise_scale: f32,
    noise_scale_w: f32,
    length_scale: f32,
    dict_dir: *const i8,
    threads: i32,
    debug: i32,
    provider: *const i8,
    /// Les autres familles de voix, inutilisées.
    others: [usize; 43],
    rule_fsts: *const i8,
    max_sentences: i32,
    rule_fars: *const i8,
    silence_scale: f32,
}
const _: () = assert!(size_of::<VoiceConfig>() == 448);

#[repr(C)]
struct Sound {
    samples: *const f32,
    n: i32,
    rate: i32,
}

/// La bibliothèque de voix et une voix chargée. Vit jusqu'à la fin du processus.
struct Tts {
    voice: *const std::ffi::c_void,
    generate: unsafe extern "C" fn(*const std::ffi::c_void, *const i8, i32, f32) -> *const Sound,
    free: unsafe extern "C" fn(*const Sound),
}
impl Tts {
fn open(dll: &Path, model: &str) -> Result<Tts, String> {
    use std::ffi::{CString, c_void};
    let c = |t: &str| CString::new(t.replace('\0', " ")).map_err(|e| e.to_string());
    let (model, tokens, data, cpu, none) = (c(model)?, c("tokens.txt")?, c("espeak-ng-data")?, c("cpu")?, c("")?);
    let e = none.as_ptr();
    let cfg = VoiceConfig {
        model: model.as_ptr(), lexicon: e, tokens: tokens.as_ptr(), data_dir: data.as_ptr(), noise_scale: 0.667, noise_scale_w: 0.8, length_scale: 1.0, dict_dir: e,
        threads: cstudio::os::physical_cores() as i32, debug: 0, provider: cpu.as_ptr(), others: [0; 43], rule_fsts: e, max_sentences: 1, rule_fars: e, silence_scale: 0.2,
    };
    #[cfg(windows)]
    let (create, generate, free) = {
        use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_WITH_ALTERED_SEARCH_PATH, LoadLibraryExW};
        use windows::core::{HSTRING, s};
        // SAFETY: bibliothèque à l'empreinte vérifiée ; types repris de son en-tête c-api.h ; chaînes vivantes jusqu'à la fin.
        unsafe {
            let h = LoadLibraryExW(&HSTRING::from(dll), None, LOAD_WITH_ALTERED_SEARCH_PATH).map_err(|e| format!("bibliothèque de voix : {}", e.message()))?;
            let create = GetProcAddress(h, s!("SherpaOnnxCreateOfflineTts")).ok_or("bibliothèque de voix inattendue")?;
            let generate = GetProcAddress(h, s!("SherpaOnnxOfflineTtsGenerate")).ok_or("bibliothèque de voix inattendue")?;
            let free = GetProcAddress(h, s!("SherpaOnnxDestroyOfflineTtsGeneratedAudio")).ok_or("bibliothèque de voix inattendue")?;
            (create as *mut c_void, generate as *mut c_void, free as *mut c_void)
        }
    };
    #[cfg(target_os = "macos")]
    let (create, generate, free) = {
        use std::os::unix::ffi::OsStrExt;
        let path = CString::new(dll.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
        // SAFETY: bibliothèque à l'empreinte vérifiée ; symboles de son en-tête c-api.h.
        unsafe {
            let h = libc::dlopen(path.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL);
            if h.is_null() {
                let e = libc::dlerror();
                let m = if e.is_null() { "inconnue".into() } else { std::ffi::CStr::from_ptr(e).to_string_lossy().into_owned() };
                return Err(format!("bibliothèque de voix : {m}"));
            }
            let sym = |n: &[u8]| {
                let p = libc::dlsym(h, n.as_ptr().cast());
                (!p.is_null()).then_some(p)
            };
            (
                sym(b"SherpaOnnxCreateOfflineTts\0").ok_or("bibliothèque de voix inattendue")?,
                sym(b"SherpaOnnxOfflineTtsGenerate\0").ok_or("bibliothèque de voix inattendue")?,
                sym(b"SherpaOnnxDestroyOfflineTtsGeneratedAudio\0").ok_or("bibliothèque de voix inattendue")?,
            )
        }
    };
    // SAFETY: le symbole vient de la bibliothèque vérifiée ; l'adresse est valide pour toute la durée du processus.
    unsafe {
        let create: unsafe extern "C" fn(*const VoiceConfig) -> *const c_void = std::mem::transmute(create);
        let voice = create(&cfg);
        if voice.is_null() {
            return Err("cette voix n'a pas pu être chargée".into());
        }
        Ok(Tts {
            voice,
            generate: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*const c_void, *const i8, i32, f32) -> *const Sound>(generate),
            free: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*const Sound)>(free),
        })
    }
}

fn say(&self, text: &str, speed: f32) -> Result<(Vec<f32>, u32), String> {
    let text = std::ffi::CString::new(text.replace('\0', " ")).map_err(|e| e.to_string())?;
    // SAFETY: voix ouverte par `open` ; le son est copié avant d'être rendu à la bibliothèque.
    unsafe {
        let r = (self.generate)(self.voice, text.as_ptr(), 0, speed.clamp(0.5, 2.0));
        if r.is_null() || (*r).n <= 0 || (*r).samples.is_null() {
            return Err("rien à lire dans ce texte".into());
        }
        let sound = (std::slice::from_raw_parts((*r).samples, (*r).n as usize).to_vec(), (*r).rate.max(1) as u32);
        (self.free)(r);
        Ok(sound)
    }
}
}

pub fn listen(s: &Studio, model: String, file: PathBuf) {
    s.start("ecoute", "Transcription", move |t| {
        let at = t.studio.has(&model).ok_or("Ce modèle n'est plus là.")?;
        let a = asset(&model).ok_or("Modèle inconnu.")?;
        // Sans l'autre moteur sous la main, le nôtre reste là.
        let apart = engines::other(&t.studio, "ecoute") && engines::exe("ecoute", "whisper-cli.exe").is_some();
        if cstudio::ear::cpu_ok() && !apart {
            t.note("Lecture du fichier");
            match voice::decode(&file, 16_000, 4.0 * 3600.0) {
                Ok(x) => {
                    t.note("Écoute");
                    let mut ear = cstudio::ear::Ear::open(&at.join(a.files[0].0), cstudio::os::physical_cores())?;
                    let r = ear.hear(&x, &Default::default(), &mut |p| {
                        t.edit(|j| (j.done, j.total) = ((p * 100.0) as u64, 100));
                        t.studio.0.ctx.request_repaint();
                        !t.stopped()
                    });
                    if t.stopped() {
                        return Err("Arrêté.".into());
                    }
                    let r = r?.text();
                    return if r.is_empty() { Err("Aucune parole reconnue.".into()) } else { Ok(r) };
                }
                // Un format que Windows ne lit pas : l'ancien moteur, s'il est là, en connaît d'autres.
                Err(e) if engines::exe("ecoute", "whisper-cli.exe").is_none() => return Err(e),
                Err(_) => {}
            }
        }
        let exe = engines::ready(t, "ecoute", "whisper-cli.exe")?.ok_or("Installe d'abord un modèle Whisper.")?;
        let out = base().join("transcription");
        // Whisper ne lit que quelques formats : Windows décode les autres, vidéos comprises.
        let direct = file.extension().is_some_and(|e| ["wav", "mp3", "flac", "ogg"].iter().any(|x| e.eq_ignore_ascii_case(x)));
        let sound = out.with_extension("wav");
        let file = if direct {
            file
        } else {
            t.note("Lecture du fichier");
            let x = voice::decode(&file, 16_000, 4.0 * 3600.0)?;
            std::fs::write(&sound, voice::wav(&voice::pcm(&x), 16_000, None)).map_err(|e| e.to_string())?;
            sound.clone()
        };
        t.note("Écoute");
        let txt = out.with_extension("txt");
        let _ = std::fs::remove_file(&txt);
        let mut c = win::hidden(&exe);
        c.args(a.args(&at)).args(["-l", "auto", "-np", "-pp", "-otxt", "-of"]).arg(&out).args(["-t", &cstudio::os::physical_cores().to_string()]).arg("-f").arg(&file);
        let r = follow(c, &mut |l| {
            if let Some(x) = l.split("progress =").nth(1).and_then(|x| x.trim().trim_end_matches('%').parse().ok()) {
                t.edit(|j| (j.done, j.total) = (x, 100));
                t.studio.0.ctx.request_repaint();
            }
            !t.stopped()
        });
        let _ = std::fs::remove_file(&sound);
        r?;
        let r = std::fs::read(&txt).map(|b| String::from_utf8_lossy(&b).trim().to_owned()).map_err(|_| "Ce fichier n'a pas pu être lu. Formats acceptés : wav, mp3, flac, ogg, m4a et mp4.")?;
        let _ = std::fs::remove_file(&txt);
        if r.is_empty() { Err("Aucune parole reconnue.".into()) } else { Ok(r) }
    });
}

pub fn play(wav: &Path) {
    #[cfg(windows)]
    {
        use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_FILENAME, SND_NODEFAULT};
        // SAFETY: Windows copie le nom avant de rendre la main.
        let _ = unsafe { PlaySoundW(&windows::core::HSTRING::from(wav), None, SND_ASYNC | SND_FILENAME | SND_NODEFAULT) };
    }
    #[cfg(target_os = "macos")]
    {
        silence();
        if let Ok(mut g) = PLAYER.lock() {
            *g = std::process::Command::new("/usr/bin/afplay")
                .arg(wav)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .ok();
        }
    }
}
pub fn silence() {
    #[cfg(windows)]
    {
        use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC};
        // SAFETY: un nom nul arrête la lecture en cours.
        let _ = unsafe { PlaySoundW(windows::core::PCWSTR::null(), None, SND_ASYNC) };
    }
    #[cfg(target_os = "macos")]
    if let Ok(mut g) = PLAYER.lock() {
        if let Some(mut c) = g.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

#[cfg(target_os = "macos")]
static PLAYER: std::sync::Mutex<Option<std::process::Child>> = std::sync::Mutex::new(None);

/// Lit une image, réduite à `max` pixels de côté.
pub fn picture(path: &Path, max: u32) -> Option<ColorImage> {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::GENERIC_READ;
        use windows::Win32::Graphics::Imaging::*;
        use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
        // SAFETY: interfaces COM comptées par la bibliothèque ; le tampon a la taille annoncée.
        return unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let f: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
            let d = f.CreateDecoderFromFilename(&windows::core::HSTRING::from(path), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand).ok()?;
            let fr = d.GetFrame(0).ok()?;
            let (mut w, mut h) = (0, 0);
            fr.GetSize(&mut w, &mut h).ok()?;
            if w == 0 || h == 0 {
                return None;
            }
            let k = (max as f32 / w.max(h) as f32).min(1.0);
            let (w, h) = (((w as f32 * k) as u32).max(1), ((h as f32 * k) as u32).max(1));
            let s = f.CreateBitmapScaler().ok()?;
            s.Initialize(&fr, w, h, WICBitmapInterpolationModeFant).ok()?;
            let c = f.CreateFormatConverter().ok()?;
            c.Initialize(&s, &GUID_WICPixelFormat32bppRGBA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom).ok()?;
            let mut b = vec![0u8; (w * h * 4) as usize];
            c.CopyPixels(std::ptr::null(), w * 4, &mut b).ok()?;
            Some(ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &b))
        };
    }
    #[cfg(target_os = "macos")]
    {
        let img = image::open(path).ok()?;
        let (w, h) = (img.width(), img.height());
        if w == 0 || h == 0 {
            return None;
        }
        let k = (max as f32 / w.max(h) as f32).min(1.0);
        let (nw, nh) = (((w as f32 * k) as u32).max(1), ((h as f32 * k) as u32).max(1));
        let img = if k < 1.0 { img.resize(nw, nh, image::imageops::FilterType::Triangle) } else { img };
        let rgba = img.to_rgba8();
        Some(ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], rgba.as_raw()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_the_drawing() {
        assert_eq!(step("  |=====>      | 3/6 -   2.10s/it - ETA 00:07\u{1b}[K"), Some((3, 6)));
        assert_eq!(step("loading 3/6"), None);
    }

    #[test]
    fn catalogue_is_consistent() {
        for a in ASSETS {
            assert!(a.files.iter().all(|f| f.3.len() == 64 && f.1.starts_with("https://") && !f.0.contains(['\\', ':']) && f.0.split('/').all(|p| !matches!(p, "" | "." | ".."))), "{}", a.id);
            if matches!(a.kind, Kind::Song | Kind::Swap | Kind::Read) {
                continue; // ces modèles prennent leurs fichiers par leur nom
            }
            if a.kind == Kind::Music {
                assert!(a.args(Path::new("")).iter().all(|x| !x.contains(['/', '\\', '{'])), "chemins relatifs attendus");
            }
            let v = a.args(Path::new("C:\\m")).join(" ");
            assert!(!v.contains('{') && v.contains("C:\\m"), "{v}");
        }
        let p = Paint { model: "flux2-klein".into(), prompt: "un chat".into(), size: (512, 512), steps: 4, seed: 1, from: Some("C:\\x.png".into()), strength: 0.5 };
        assert!(paint_args(&p, Path::new("C:\\m"), Path::new("o.png")).contains(&"-r".to_owned()));
    }

    #[test]
    fn reads_pictures_with_windows() {
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("site");
        let Some(png) = std::fs::read_dir(p).into_iter().flatten().flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|e| e == "png")) else { return };
        let i = picture(&png, 64).unwrap();
        assert!(i.resolution()[0].max(i.resolution()[1]) == 64);
        assert!(picture(Path::new("C:\\rien.png"), 64).is_none());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn reads_pictures_on_mac() {
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/icon-256.png");
        let i = picture(&p, 64).unwrap();
        assert!(i.resolution()[0].max(i.resolution()[1]) == 64);
        assert!(picture(Path::new("/tmp/rien-qui-nexiste-pas.png"), 64).is_none());
    }
}
