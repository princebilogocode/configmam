//! Vraies icônes des applications, extraites hors du fil d'affichage.
//! Les icônes .icns sont converties par `sips`, livré avec macOS.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use eframe::egui::{ColorImage, Context, TextureHandle, TextureOptions};

pub struct Icons {
    map: HashMap<String, Option<TextureHandle>>,
    ask: Sender<(String, Arc<PathBuf>)>,
    got: Receiver<(String, ColorImage)>,
}

impl Icons {
    pub fn new(ctx: Context) -> Self {
        let (ask, rx) = channel::<(String, Arc<PathBuf>)>();
        let (tx, got) = channel();
        let _ = std::thread::Builder::new().name("icones".into()).spawn(move || {
            for (k, p) in rx {
                if let Some(i) = load(&p) {
                    if tx.send((k, i)).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                }
            }
        });
        Self { map: HashMap::new(), ask, got }
    }
    pub fn poll(&mut self, ctx: &Context) {
        while let Ok((k, i)) = self.got.try_recv() {
            let t = ctx.load_texture(&k, i, TextureOptions::LINEAR);
            self.map.insert(k, Some(t));
        }
    }
    pub fn get(&mut self, key: &str, path: Option<&Arc<PathBuf>>) -> Option<&TextureHandle> {
        if !self.map.contains_key(key) {
            self.map.insert(key.to_owned(), None);
            if let Some(p) = path {
                let _ = self.ask.send((key.to_owned(), p.clone()));
            }
        }
        self.map.get(key)?.as_ref()
    }
}

/// Paquet .app qui contient ce chemin.
fn bundle(exe: &std::path::Path) -> Option<PathBuf> {
    let s = exe.to_string_lossy();
    if s.ends_with(".app") && exe.is_dir() {
        return Some(exe.to_owned());
    }
    let i = s.find(".app/")?;
    Some(PathBuf::from(&s[..i + 4]))
}

fn icns_of(bundle: &std::path::Path) -> Option<PathBuf> {
    let info = bundle.join("Contents/Info.plist");
    let v = plist::Value::from_file(info).ok()?.into_dictionary()?;
    let name = v.get("CFBundleIconFile").and_then(|x| x.as_string()).unwrap_or("");
    let mut p = bundle.join("Contents/Resources").join(name.trim());
    if !name.trim().is_empty() {
        if p.extension().is_none() {
            p.set_extension("icns");
        }
        if p.is_file() {
            return Some(p);
        }
    }
    std::fs::read_dir(bundle.join("Contents/Resources"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("icns")))
}

fn read_rgba(path: &std::path::Path) -> Option<ColorImage> {
    let img = image::open(path).ok()?.to_rgba8();
    let (w, h) = (img.width() as usize, img.height() as usize);
    (w > 0 && h > 0).then(|| ColorImage::from_rgba_unmultiplied([w, h], img.as_raw()))
}

fn load(path: &std::path::Path) -> Option<ColorImage> {
    // Chemin direct vers une icône (paquet installé).
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("icns")) && path.is_file() {
        return icns_to_image(path);
    }
    if path.extension().is_some_and(|e| ["png", "jpg", "jpeg", "webp"].iter().any(|x| e.eq_ignore_ascii_case(x))) {
        return read_rgba(path);
    }
    // Exécutable d'un logiciel : on remonte au paquet .app.
    let b = bundle(path)?;
    let icns = icns_of(&b)?;
    icns_to_image(&icns)
}

fn icns_to_image(icns: &std::path::Path) -> Option<ColorImage> {
    let tmp = std::env::temp_dir().join(format!("configmam-icone-{}-{}.png", std::process::id(), icns.file_stem().unwrap_or_default().to_string_lossy().replace(' ', "_")));
    let out = std::process::Command::new("/usr/bin/sips")
        .args(["-s", "format", "png", "--out"])
        .arg(&tmp)
        .arg(icns)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    let r = out.is_ok_and(|s| s.success()).then(|| read_rgba(&tmp)).flatten();
    let _ = std::fs::remove_file(&tmp);
    r
}
