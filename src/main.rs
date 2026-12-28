#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ai;
mod app;
mod hw;
mod catalogue;
#[cfg(debug_assertions)]
mod essai;
mod hf;
mod icons;
mod installed;
mod memory;
mod procs;
mod setup;
mod studio;
mod sys;
mod theme;
mod win;

use eframe::egui::{ColorImage, IconData, ViewportBuilder};

/// Logo en pixels bruts (128 × 128) : pas de décodeur PNG dans le programme.
static ICON: &[u8] = include_bytes!("../assets/icon-128.rgba");

pub fn logo() -> ColorImage {
    ColorImage::from_rgba_unmultiplied([128, 128], ICON)
}

/// Sur un PC à deux GPU, demande à Windows d'afficher la fenêtre avec le circuit intégré :
/// ouverture plus rapide, et la mémoire vidéo reste libre pour les IA.
/// C'est le réglage de Paramètres > Affichage > Graphiques ; un choix déjà fait est respecté.
fn prefer_integrated_gpu() {
    let gpus = sys::list_gpus();
    if !(gpus.iter().any(sys::Gpu::is_discrete) && gpus.iter().any(|g| !g.is_discrete())) {
        return;
    }
    let (Ok(exe), Ok(key)) = (
        std::env::current_exe(),
        windows_registry::CURRENT_USER.create("Software\\Microsoft\\DirectX\\UserGpuPreferences"),
    ) else {
        return;
    };
    let exe = exe.to_string_lossy();
    if key.get_string(&*exe).is_err() {
        let _ = key.set_string(&*exe, "GpuPreference=1;");
    }
}

fn main() {
    // Tâche unique demandée par l'instance normale, après accord de l'utilisateur dans la fenêtre Windows.
    let raw: Vec<String> = std::env::args().skip(1).collect();
    match raw.as_slice() {
        [a, x] if a == "--arreter" => std::process::exit(procs::run_elevated(x)),
        [a, x] if a == "--nettoyer" => std::process::exit(installed::run_elevated(x)),
        [a, x] if a == "--memoire" => std::process::exit(memory::run_elevated(x)),
        [a, file] if a == "--cstudio-voix" => std::process::exit(studio::media::speak_process(file)),
        #[cfg(debug_assertions)]
        [a, from, dir, second] if a == "--cstudio-repartir" => std::process::exit(studio::flux::spread_by_hand(from, dir, second)),
        #[cfg(debug_assertions)]
        [a, list, to] if a == "--cstudio-flux" => std::process::exit(studio::flux::by_hand(list, to)),
        [a, file, port] if a == "--cstudio" => std::process::exit(studio::serve(file, port)),
        _ => {}
    }
    prefer_integrated_gpu();
    // « --page ia » ouvre directement une page.
    let args: Vec<String> = std::env::args().collect();
    let page = args.iter().position(|a| a == "--page").and_then(|i| args.get(i + 1)).cloned();

    let opts = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_title("configmam")
            .with_app_id("configmam")
            .with_inner_size([1180.0, 760.0])
            .with_min_inner_size([940.0, 600.0])
            .with_icon(IconData { rgba: ICON.to_vec(), width: 128, height: 128 }),
        centered: true,
        ..Default::default()
    };
    if let Err(e) = eframe::run_native("configmam", opts, Box::new(|cc| Ok(Box::new(app::App::new(cc, page.as_deref()))))) {
        use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MessageBoxW};
        use windows::core::{HSTRING, w};
        let t = HSTRING::from(format!(
            "configmam n'a pas pu ouvrir sa fenêtre. Mets à jour le pilote de ta carte graphique, puis réessaie.\n\nDétail : {e}"
        ));
        // SAFETY: chaînes valides pendant l'appel.
        unsafe { MessageBoxW(None, &t, w!("configmam"), MB_ICONERROR) };
    }
}
