//! Vraies icônes des logiciels, extraites hors du fil d'affichage.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use eframe::egui::{ColorImage, Context, TextureHandle, TextureOptions};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Shell::ExtractIconExW;
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};
use windows::core::HSTRING;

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

fn load(path: &std::path::Path) -> Option<ColorImage> {
    // SAFETY: chaque objet GDI obtenu est libéré avant de sortir ; le tampon a la taille du bitmap.
    unsafe {
        let mut icon = HICON::default();
        let n = ExtractIconExW(&HSTRING::from(path), 0, Some(&mut icon), None, 1);
        if n == 0 || n == u32::MAX || icon.is_invalid() {
            return None;
        }
        let mut info = ICONINFO::default();
        let ok = GetIconInfo(icon, &mut info).is_ok();
        let _ = DestroyIcon(icon);
        if !ok {
            return None;
        }
        let img = pixels(info.hbmColor);
        let _ = DeleteObject(info.hbmColor.into());
        let _ = DeleteObject(info.hbmMask.into());
        img
    }
}

unsafe fn pixels(bmp: HBITMAP) -> Option<ColorImage> {
    // SAFETY: `bmp` est valide pour la durée de l'appel, `buf` contient w*h pixels de 4 octets.
    unsafe {
        let mut b = BITMAP::default();
        if GetObjectW(bmp.into(), size_of::<BITMAP>() as i32, Some((&raw mut b).cast())) == 0 {
            return None;
        }
        let (w, h) = (b.bmWidth, b.bmHeight);
        if !(1..=256).contains(&w) || !(1..=256).contains(&h) {
            return None;
        }
        let mut bi = BITMAPINFO::default();
        bi.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        };
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let dc = GetDC(None);
        let lines = GetDIBits(dc, bmp, 0, h as u32, Some(buf.as_mut_ptr().cast()), &mut bi, DIB_RGB_COLORS);
        ReleaseDC(None, dc);
        if lines == 0 {
            return None;
        }
        // Les très vieilles icônes n'ont pas de transparence : tout l'alpha vaut zéro.
        let opaque = buf.chunks_exact(4).all(|p| p[3] == 0);
        for p in buf.chunks_exact_mut(4) {
            p.swap(0, 2);
            if opaque {
                p[3] = 255;
            }
        }
        Some(ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &buf))
    }
}
