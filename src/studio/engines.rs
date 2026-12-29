//! Les moteurs officiels téléchargés selon la carte : llama.cpp (texte, vision), stable-diffusion.cpp (images),
//! sherpa-onnx (voix), sa3.cpp (musique, bruitages), audio.cpp (YuE2) et whisper.cpp (transcription). Notre moteur remplace les deux derniers quand [`own`] le dit. Versions et empreintes figées : rien d'autre n'est exécuté.

use super::*;

pub struct Pack {
    pub kind: &'static str,
    pub variant: &'static str,
    url: &'static str,
    size: u64,
    sha: &'static str,
}
const fn pk(kind: &'static str, variant: &'static str, url: &'static str, size: u64, sha: &'static str) -> Pack {
    Pack { kind, variant, url, size, sha }
}

macro_rules! llama { ($f:literal) => { concat!("https://github.com/ggml-org/llama.cpp/releases/download/b13712/", $f) }; }
macro_rules! sd { ($f:literal) => { concat!("https://github.com/leejet/stable-diffusion.cpp/releases/download/master-1307-0a45f1e/", $f) }; }
macro_rules! acpp { ($f:literal) => { concat!("https://github.com/0xShug0/audio.cpp/releases/download/v0.9.9/", $f) }; }
macro_rules! sa3 { ($f:literal) => { concat!("https://github.com/betweentwomidnights/sa3.cpp/releases/download/v0.2.9/", $f) }; }

#[cfg(windows)]
static PACKS: &[Pack] = &[
    pk("llama", "cpu", llama!("llama-b13712-bin-win-cpu-x64.zip"), 27791311, "6581956c33d377e206cb29090cbc36266412b47c2e9a20f710739e7f1ab3957a"),
    pk("llama", "vulkan", llama!("llama-b13712-bin-win-vulkan-x64.zip"), 31192005, "af10159ab94a14ed420f0b47107d6e912bf9385e6729e8991a0d27692c9e865b"),
    pk("llama", "cuda12", llama!("llama-b13712-bin-win-cuda-12.4-x64.zip"), 392403386, "2389ac1a959867e9bcc5ece85aef6c23cc681d407cb8a379d69816aa8c99d338"),
    pk("llama", "cuda12", llama!("cudart-llama-bin-win-cuda-12.4-x64.zip"), 391443627, "8c79a9b226de4b3cacfd1f83d24f962d0773be79f1e7b75c6af4ded7e32ae1d6"),
    pk("llama", "cuda13", llama!("llama-b13712-bin-win-cuda-13.5-x64.zip"), 229816896, "a9e90f33388c6c58017137243b78a17caaf465fe9e1d93f1ffcc80cf48675304"),
    pk("llama", "cuda13", llama!("cudart-llama-bin-win-cuda-13.5-x64.zip"), 426314199, "c2bf4cc202bfbaaa7a0b75f5082457c3811326947bb216059b72839d844e9cba"),
    pk("sd", "cpu", sd!("sd-master-0a45f1e-bin-win-cpu-x64.zip"), 20744200, "c607a9bff99c0c654561e666a26d95d266e559fca16b997b6eae28b244c137d8"),
    pk("sd", "vulkan", sd!("sd-master-0a45f1e-bin-win-vulkan-x64.zip"), 32977078, "c5243240d92027d2b59e835e8e863d83bfad5494b2ba551707189767ef56b8f8"),
    pk("sd", "cuda12", sd!("sd-master-0a45f1e-bin-win-cuda12-x64.zip"), 450331959, "b5af0f0f6ef5e758646ff217bada1ac2a922890c9ffab1871120efcd1a9f51c7"),
    pk("sd", "cuda12", sd!("cudart-sd-bin-win-cu12-x64.zip"), 563452046, "fe20366827d357c00797eebb58244dddab7fd9a348d70090c3871004c320f38d"),
    // Pas la 2.x : elle ne sait plus convertir un texte français en phonèmes (espeak-ng en a été retiré).
    pk("voix", "cpu", "https://github.com/k2-fsa/sherpa-onnx/releases/download/v1.13.8/sherpa-onnx-v1.13.8-win-x64-shared-MT-Release.tar.bz2", 24805859, "6dffdc715a4465b989446a6105265d2cb345e7101591a17d35534b6758f6e8df"),
    pk("musique", "cpu", sa3!("sa3-v0.2.9-windows-x64-core.zip"), 6763020, "b2e5b06a5c5f23a880a80930573fc51ad268bdf806771ef27df3845766452ea7"),
    pk("musique", "vulkan", sa3!("sa3-v0.2.9-windows-x64-core.zip"), 6763020, "b2e5b06a5c5f23a880a80930573fc51ad268bdf806771ef27df3845766452ea7"),
    pk("musique", "vulkan", sa3!("sa3-v0.2.9-windows-x64-vulkan.zip"), 12421183, "cbf9595d67398593aeef7d0c1e4a63e472fca4a72f2ba6ce94df4cc863973f06"),
    pk("chant", "cpu", acpp!("audio-v0.9.9-bin-windows-x64-cpu-portable.zip"), 42075187, "ff5bd6f59d5ab11b765f0b1253df74da63b4edf153845d68064ddfa2decc410f"),
    pk("chant", "vulkan", acpp!("audio-v0.9.9-bin-windows-x64-vulkan-portable.zip"), 59411087, "99e8a05111441e504b9c3df7a4f8c4a3d79abc3fd2c4ea14e50d09e11718295f"),
    pk("ecoute", "cpu", "https://github.com/ggml-org/whisper.cpp/releases/download/b5907/whisper-bin-x64.zip", 9168428, "ecca07b277d943e9b9f4712856a144b857271a6b333104e511e1988e80db582b"),
];

/// Paquets officiels pour un Mac Apple Silicon (Metal). Whisper vient de Homebrew.
#[cfg(target_os = "macos")]
static PACKS: &[Pack] = &[
    pk("llama", "metal", llama!("llama-b13712-bin-macos-arm64.tar.gz"), 17924305, "cafd1a6f5144847ca7189efe24558b932ac1e88e84f6e38be1b4b53d7500e5d8"),
    pk("sd", "metal", sd!("sd-master-0a45f1e-bin-Darwin-macOS-26.7.3-arm64.zip"), 48843882, "01c76ce533a1b1071a6e9c790de6a48f0cbdf254b19f039948e4b94caa6b3b11"),
    pk("musique", "metal", sa3!("sa3-v0.2.9-macos-universal.zip"), 21859351, "2d856d3af0bae04fbba6fafbadaac52562b2884dcbf274b1cb5f48ad0bac0aa0"),
    pk("chant", "metal", acpp!("audio-v0.9.9-bin-macos-arm64-metal.tar.gz"), 46786811, "bf02f66333e74a22cf30423e9780e4a00f6de9c61ca3236073895c3ef4098e25"),
    pk("voix", "cpu", "https://github.com/k2-fsa/sherpa-onnx/releases/download/v1.13.8/sherpa-onnx-v1.13.8-osx-arm64-shared.tar.bz2", 20314448, "b10e5c7e2c30ea03de9c442655d14860d9edc475c6251d58a8f5f06e913a1d56"),
];

/// Le moteur qui convient à cette machine. CUDA pèse près d'1 Go : réservé aux cartes qui en profitent vraiment.
#[cfg(windows)]
pub fn variant(kind: &str, h: &Hw) -> &'static str {
    if matches!(kind, "voix" | "ecoute") {
        return "cpu";
    }
    if let Some(g) = h.best_gpu().filter(|g| !matches!(kind, "musique" | "chant") && g.nvidia && g.vram >= 5 << 30) {
        let driver: f32 = g.driver.parse().unwrap_or(0.0);
        match g.cuda {
            Some(c) if c >= (7, 5) && driver >= 580.0 && kind == "llama" => return "cuda13",
            // Générations lues dans les paquets : 5.0 et plus pour le texte, 6.1 et plus pour les images.
            Some(c) if c >= (if kind == "sd" { (6, 1) } else { (6, 0) }) && driver >= 551.0 => return "cuda12",
            _ => {}
        }
    }
    // YuE2 demande plus de mémoire que n'en ont les petites cartes, où il s'arrêterait en chemin.
    if h.gpus.is_empty() || kind == "chant" && h.best_gpu().is_none_or(|g| g.vram < 6 << 30) { "cpu" } else { "vulkan" }
}

/// Sur un Mac, les binaires officiels utilisent Metal ; la voix et la transcription restent sur le processeur.
#[cfg(target_os = "macos")]
pub fn variant(kind: &str, _h: &Hw) -> &'static str {
    if kind == "voix" || kind == "ecoute" { "cpu" } else { "metal" }
}

/// Les travaux que notre moteur sait faire et qu'un autre peut reprendre : la clé du moteur, le travail, le nom de l'autre.
pub const OURS: [(&str, &str, &str); 4] = [("llama", "Texte", "llama.cpp"), ("sd", "Images et vidéos", "stable-diffusion.cpp"), ("musique", "Musique et bruitages", "sa3.cpp"), ("ecoute", "Transcription", "whisper.cpp")];

/// L'utilisateur préfère-t-il un autre moteur pour ce travail ?
pub fn other(s: &Studio, kind: &str) -> bool {
    lock(&s.0.settings).others.iter().any(|k| k == kind)
}

/// Installe l'autre moteur dès qu'il est choisi, pour ne pas l'attendre au moment de s'en servir.
pub fn fetch(s: &Studio, kind: &'static str, name: &str, h: Hw) {
    if find(kind).is_none() {
        s.start(&format!("moteur-{kind}"), name, move |t| install(t, kind, &h).map(|_| String::new()));
    }
}

/// Notre moteur fait-il ce travail ici ? Une carte de 5 Go et plus garde la musique, les images et les vidéos pour elle.
pub fn own(s: &Studio, kind: &str, h: &Hw) -> bool {
    cstudio::ear::cpu_ok()
        && !other(s, kind)
        && match kind {
            "ecoute" | "chansons" | "parole" => true,
            "musique" | "sd" => h.best_gpu().is_none_or(|g| g.vram < 5 << 30),
            _ => false,
        }
}

pub fn label(v: &str) -> &'static str {
    match v {
        "cuda12" | "cuda13" => "NVIDIA CUDA",
        "vulkan" => "Vulkan",
        "metal" => "Metal",
        _ => "processeur",
    }
}

/// Nom du programme sur ce système, à partir du nom Windows employé par les appels de l'application.
pub fn exe_name(name: &str) -> String {
    #[cfg(windows)]
    {
        name.to_owned()
    }
    #[cfg(target_os = "macos")]
    {
        match name {
            "sherpa-onnx-c-api.dll" => "libsherpa-onnx-c-api.dylib".to_owned(),
            x => x.strip_suffix(".exe").unwrap_or(x).to_owned(),
        }
    }
}

/// Whisper n'est pas publié en programme macOS par son éditeur : Homebrew le fournit.
#[cfg(target_os = "macos")]
fn mac_whisper() -> Option<PathBuf> {
    [
        "/opt/homebrew/bin/whisper-cli",
        "/usr/local/bin/whisper-cli",
        "/opt/homebrew/opt/whisper.cpp/bin/whisper-cli",
        "/opt/homebrew/opt/whisper-cpp/bin/whisper-cli",
        "/usr/local/opt/whisper.cpp/bin/whisper-cli",
        "/usr/local/opt/whisper-cpp/bin/whisper-cli",
    ]
        .into_iter()
        .map(PathBuf::from)
        .find(|p| p.is_file())
}

#[cfg(windows)]
const VARIANTS: [&str; 4] = ["cuda13", "cuda12", "vulkan", "cpu"];
#[cfg(target_os = "macos")]
const VARIANTS: [&str; 2] = ["metal", "cpu"];

pub fn size(kind: &str, variant: &str) -> u64 {
    PACKS.iter().filter(|p| p.kind == kind && p.variant == variant).map(|p| p.size).sum()
}

fn home(kind: &str, v: &str) -> PathBuf {
    base().join("moteurs").join(format!("{kind}-{v}"))
}

/// Contenu du marqueur : les empreintes des archives. Un moteur d'une autre version n'est donc plus reconnu.
fn mark(kind: &str, v: &str) -> String {
    PACKS.iter().filter(|p| p.kind == kind && p.variant == v).map(|p| p.sha).collect::<Vec<_>>().join("\n")
}

/// Dossier du moteur installé et son type.
pub fn find(kind: &str) -> Option<(PathBuf, &'static str)> {
    VARIANTS.into_iter().map(|v| (home(kind, v), v)).find(|(d, v)| std::fs::read_to_string(d.join("pret")).is_ok_and(|m| m == mark(kind, v)))
}

/// Le programme voulu, après remplacement du moteur si celui en place date d'une version précédente.
pub fn ready(t: &Ticket, kind: &str, name: &str) -> Result<Option<PathBuf>, String> {
    if find(kind).is_none()
        && let Some(v) = VARIANTS.into_iter().find(|v| home(kind, v).join("pret").is_file())
    {
        get(t, kind, v)?;
    }
    Ok(exe(kind, name))
}

/// Chemin d'un programme du moteur, où que l'archive l'ait rangé.
pub fn exe(kind: &str, name: &str) -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    if kind == "ecoute" {
        return mac_whisper();
    }
    let name = exe_name(name);
    let (d, _) = find(kind)?;
    let sub = std::fs::read_dir(&d).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir());
    let dirs: Vec<PathBuf> = std::iter::once(d.clone()).chain(sub).collect();
    dirs.iter().flat_map(|d| [d.join(&name), d.join("bin").join(&name), d.join("lib").join(&name)]).find(|p| p.is_file())
}

fn tar() -> PathBuf {
    #[cfg(windows)]
    {
        PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into())).join(r"System32\tar.exe")
    }
    #[cfg(target_os = "macos")]
    {
        PathBuf::from("/usr/bin/tar")
    }
}

/// Décompresse une archive vérifiée avec l'outil livré avec Windows.
pub fn extract(archive: &Path, dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let o = win::hidden(tar()).arg("-xf").arg(archive).arg("-C").arg(dir).output().map_err(|e| format!("Décompression impossible : {e}"))?;
    if o.status.success() { Ok(()) } else { Err(format!("Archive illisible : {}", String::from_utf8_lossy(&o.stderr).trim())) }
}
/// Un seul fichier d'une archive ZIP, sur la sortie standard.
pub fn member(archive: &Path, name: &str) -> Option<Vec<u8>> {
    let o = win::hidden(tar()).arg("-xOf").arg(archive).arg(name).output().ok()?;
    (o.status.success() && !o.stdout.is_empty()).then_some(o.stdout)
}

/// Les moteurs à essayer, du meilleur au plus sûr : une carte NVIDIA sans CUDA utilisable garde Vulkan.
#[cfg(windows)]
fn choices(best: &'static str) -> &'static [&'static str] {
    match best {
        "cuda13" => &["cuda13", "vulkan", "cpu"],
        "cuda12" => &["cuda12", "vulkan", "cpu"],
        "vulkan" => &["vulkan", "cpu"],
        _ => &["cpu"],
    }
}

#[cfg(target_os = "macos")]
fn choices(best: &'static str) -> &'static [&'static str] {
    match best {
        "metal" => &["metal"],
        _ => &["cpu"],
    }
}

/// Installe le moteur voulu ; s'il ne démarre pas sur cette machine, le suivant prend le relais.
pub fn install(t: &Ticket, kind: &str, h: &Hw) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    if kind == "ecoute" {
        return install_whisper(t);
    }
    if find(kind).is_some() {
        return Ok(());
    }
    let mut last = Ok(());
    for v in choices(variant(kind, h)) {
        last = get(t, kind, v);
        if !last.as_ref().is_err_and(|e| e.starts_with("Ce moteur")) || t.stopped() {
            break;
        }
    }
    last
}

#[cfg(target_os = "macos")]
fn install_whisper(t: &Ticket) -> Result<(), String> {
    if mac_whisper().is_some() {
        return Ok(());
    }
    let brew = ["/opt/homebrew/bin/brew", "/usr/local/bin/brew"].into_iter().map(PathBuf::from).find(|p| p.is_file()).ok_or("Homebrew est absent : installe whisper.cpp depuis brew.sh, ou utilise un autre modèle.")?;
    t.note("Installation de Whisper avec Homebrew");
    let mut path = std::ffi::OsString::from("/opt/homebrew/bin:/usr/local/bin:");
    path.push(std::env::var_os("PATH").unwrap_or_default());
    let out = win::hidden(&brew)
        .args(["install", "whisper.cpp"])
        .env("HOMEBREW_NO_AUTO_UPDATE", "1")
        .env("PATH", path)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("Homebrew ne démarre pas : {e}"))?;
    if out.status.success() && mac_whisper().is_some() {
        Ok(())
    } else {
        let e = String::from_utf8_lossy(&out.stderr);
        Err(format!("Homebrew n'a pas pu installer whisper.cpp. {}", e.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim()))
    }
}

fn get(t: &Ticket, kind: &str, v: &str) -> Result<(), String> {
    let root = base().join("moteurs");
    let dir = home(kind, v);
    if dir.is_dir() {
        std::fs::remove_dir_all(&dir).map_err(|e| format!("L'ancien moteur est encore utilisé : {e}"))?;
    }
    for p in PACKS.iter().filter(|p| p.kind == kind && p.variant == v) {
        let file = root.join(p.url.rsplit('/').next().unwrap_or("moteur.zip"));
        t.fetch(&format!("Téléchargement du moteur {}", label(v)), p.url, &file, p.size, Some(p.sha))?;
        t.note("Installation du moteur");
        extract(&file, &dir)?;
        let _ = std::fs::remove_file(&file);
    }
    std::fs::write(dir.join("pret"), mark(kind, v)).map_err(|e| e.to_string())?;
    let (name, args): (&str, &[&str]) = match kind {
        "llama" => ("llama-server.exe", &["--list-devices"]),
        "sd" => ("sd-cli.exe", &["--list-devices"]),
        "musique" => ("sa3-server.exe", &["--version"]),
        "chant" => ("audiocpp_cli.exe", &["--help"]),
        "voix" => ("sherpa-onnx-offline-tts.exe", &["--help"]),
        _ => ("whisper-cli.exe", &["--help"]),
    };
    let name = exe_name(name);
    let ok = exe(kind, &name).and_then(|x| win::hidden(x).args(args).output().ok()).is_some_and(|o| o.status.success() || matches!(kind, "voix" | "ecoute") && o.status.code().is_some_and(|c| (0..256).contains(&c)));
    if !ok {
        let _ = std::fs::remove_file(dir.join("pret"));
        return Err("Ce moteur ne démarre pas sur cette machine.".into());
    }
    Ok(())
}

/// Mesure les disques et choisit le plus rapide pour les modèles, si ce n'est pas déjà fait.
#[cfg(windows)]
pub fn choose_home(t: &Ticket, h: &Hw) -> Result<(), String> {
    static ONE: Mutex<()> = Mutex::new(()); // deux installations lancées ensemble mesureraient mal
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    if t.studio.settings().models.as_os_str().is_empty() {
        t.note("Mesure de tes disques");
        let sys = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
        let mut disks = vec![];
        for v in h.volumes.iter().filter(|v| v.free > 12 << 30) {
            let path = if v.letter.eq_ignore_ascii_case(&sys) { base().join("modeles") } else { PathBuf::from(format!("{}\\CStudio", v.letter)) };
            let new = !path.exists();
            let speed = cstudio::os::disk_speed(&path).unwrap_or(0.0);
            if new {
                let _ = std::fs::remove_dir(&path); // refuse de lui-même un dossier non vide
            }
            if speed > 0.0 {
                disks.push(Disk { letter: v.letter.clone(), path, speed: speed as f32 });
            }
            if t.stopped() {
                return Err(win::STOPPED.into());
            }
        }
        disks.sort_by(|a, b| b.speed.total_cmp(&a.speed));
        let best = disks.first().ok_or("Aucun disque n'a 12 Go libres pour les modèles.")?.path.clone();
        std::fs::create_dir_all(&best).map_err(|e| e.to_string())?;
        t.studio.change(|s| (s.models, s.disks) = (best, disks));
    }
    Ok(())
}

/// Sur macOS, un seul disque de démarrage : on mesure le dossier du compte.
#[cfg(target_os = "macos")]
pub fn choose_home(t: &Ticket, _h: &Hw) -> Result<(), String> {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    if t.studio.settings().models.as_os_str().is_empty() {
        t.note("Mesure de ton disque");
        let path = base().join("modeles");
        let new = !path.exists();
        let speed = cstudio::os::disk_speed(&path).unwrap_or(0.0);
        if new {
            let _ = std::fs::remove_dir(&path); // refuse de lui-même un dossier non vide
        }
        if speed <= 0.0 {
            return Err("Le dossier des modèles n'a pas pu être mesuré. Vérifie l'espace libre.".into());
        }
        std::fs::create_dir_all(&path).map_err(|e| e.to_string())?;
        t.studio.change(|s| (s.models, s.disks) = (path.clone(), vec![Disk { letter: "Disque de démarrage".into(), path, speed: speed as f32 }]));
    }
    Ok(())
}

/// Premier lancement : choisit le disque, puis prend le moteur de la carte.
pub fn first_run(t: &Ticket, h: &Hw) -> Result<String, String> {
    choose_home(t, h)?;
    install(t, "llama", h)?;
    Ok("Prêt".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    use crate::hw::GpuInfo;

    #[cfg(windows)]
    #[test]
    fn picks_the_engine_for_the_card() {
        let gpu = |vram: u64, driver: &str, cuda, nvidia| Hw { gpus: vec![GpuInfo { vram: vram << 30, driver: driver.into(), discrete: true, nvidia, cuda, ..Default::default() }], ..Default::default() };
        assert_eq!(variant("llama", &Hw::default()), "cpu");
        assert_eq!(variant("llama", &gpu(2, "582.53", Some((5, 0)), true)), "vulkan");
        assert_eq!(variant("llama", &gpu(8, "591.10", Some((8, 6)), true)), "cuda13");
        assert_eq!(variant("sd", &gpu(8, "591.10", Some((8, 6)), true)), "cuda12");
        assert_eq!(variant("llama", &gpu(6, "560.00", Some((6, 1)), true)), "cuda12");
        assert_eq!(variant("sd", &gpu(16, "560.00", Some((6, 0)), true)), "vulkan");
        assert_eq!(variant("sd", &gpu(16, "32.0", None, false)), "vulkan");
        // AMD et Intel, puce intégrée comprise ; et le repli de chaque moteur finit toujours sur le processeur.
        assert_eq!(variant("llama", &gpu(16, "32.0.21001.9024", None, false)), "vulkan");
        assert_eq!(variant("llama", &gpu(0, "31.0.101.2115", None, false)), "vulkan");
        assert_eq!(choices("cuda12"), ["cuda12", "vulkan", "cpu"]);
        for v in VARIANTS {
            assert!(choices(v)[0] == v && choices(v).last() == Some(&"cpu") && choices(v).iter().all(|x| size("llama", x) > 0));
        }
        assert_eq!(variant("voix", &gpu(8, "591.10", Some((8, 6)), true)), "cpu");
        assert_eq!(variant("musique", &gpu(8, "591.10", Some((8, 6)), true)), "vulkan");
        assert_eq!(variant("musique", &Hw::default()), "cpu");
        for k in ["llama", "sd", "voix", "musique", "ecoute"] {
            for v in ["cpu", "vulkan", "cuda12", "cuda13"] {
                assert_eq!(size(k, v) > 0, !matches!((k, v), ("sd", "cuda13") | ("musique", "cuda12" | "cuda13") | ("voix" | "ecoute", "vulkan" | "cuda12" | "cuda13")), "{k} {v}");
            }
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn picks_metal_on_mac() {
        assert_eq!(variant("llama", &Hw::default()), "metal");
        assert_eq!(variant("sd", &Hw::default()), "metal");
        assert_eq!(variant("musique", &Hw::default()), "metal");
        assert_eq!(variant("voix", &Hw::default()), "cpu");
        assert_eq!(variant("ecoute", &Hw::default()), "cpu");
        assert_eq!(choices("metal"), ["metal"]);
        for k in ["llama", "sd", "musique", "voix"] {
            assert!(size(k, variant(k, &Hw::default())) > 0, "{k}");
        }
        assert_eq!(exe_name("llama-server.exe"), "llama-server");
        assert_eq!(exe_name("sherpa-onnx-c-api.dll"), "libsherpa-onnx-c-api.dylib");
        assert_eq!(label("metal"), "Metal");
    }
}
