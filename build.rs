fn main() {
    println!("cargo:rerun-if-changed=assets/configmam.ico");
    println!("cargo:rerun-if-changed=outils/aide_video.swift");
    let target = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();

    // L'icône et les métadonnées de l'exécutable ne concernent que Windows.
    #[cfg(windows)]
    if target == "windows" {
        let mut r = winresource::WindowsResource::new();
        r.set_icon("assets/configmam.ico")
            .set("ProductName", "configmam")
            .set("FileDescription", "configmam")
            .set("OriginalFilename", "configmam.exe")
            .set_language(0x040C);
        r.compile().expect("ressources Windows");
    }

    // Sur macOS, un petit programme Swift écrit les vidéos avec AVFoundation. Le compilateur fait
    // partie des outils de développement ; s'il manque, CStudio se rabat sur ffmpeg.
    #[cfg(target_os = "macos")]
    if target == "macos" {
        let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("configmam-video");
        let source = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("outils/aide_video.swift");
        let ok = std::process::Command::new("/usr/bin/swiftc")
            .args(["-O", "-gnone", "-o"])
            .arg(&out)
            .arg(&source)
            .status()
            .is_ok_and(|s| s.success());
        if !ok || !out.is_file() {
            let _ = std::fs::write(&out, []);
            println!("cargo:warning=L'aide video macOS n'a pas pu etre compilee (swiftc). CStudio utilisera ffmpeg pour les videos.");
        }
    }
}
