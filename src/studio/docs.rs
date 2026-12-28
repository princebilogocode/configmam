//! Lire un document et n'en garder que les passages utiles à la question.

use super::*;

const TEXT: &[&str] = &[
    "txt", "md", "csv", "tsv", "json", "xml", "html", "htm", "css", "js", "ts", "tsx", "jsx", "py", "rs", "c", "h", "cpp", "hpp", "cs", "java", "kt", "go", "rb", "php", "sql", "sh", "ps1", "bat", "toml", "yaml", "yml", "ini", "log", "tex", "srt",
];
pub const IMAGES: &[&str] = &["png", "jpg", "jpeg", "webp", "bmp", "gif"];

fn ext(p: &Path) -> String {
    p.extension().unwrap_or_default().to_string_lossy().to_lowercase()
}
pub fn is_image(p: &Path) -> bool {
    IMAGES.contains(&ext(p).as_str())
}

/// Le texte d'un document, sans rien envoyer nulle part.
pub fn read(p: &Path) -> Result<String, String> {
    let e = ext(p);
    if p.metadata().is_ok_and(|m| m.len() > 200 << 20) {
        return Err("Document trop volumineux (200 Mo au plus).".into());
    }
    let t = match e.as_str() {
        "docx" => paragraphs(&engines::member(p, "word/document.xml").ok_or("Document Word illisible.")?, &["</w:p>", "<w:br"]),
        "odt" => paragraphs(&engines::member(p, "content.xml").ok_or("Document illisible.")?, &["</text:p>", "</text:h>"]),
        "pptx" => (1..200).map_while(|i| engines::member(p, &format!("ppt/slides/slide{i}.xml"))).map(|x| paragraphs(&x, &["</a:p>"])).collect::<Vec<_>>().join("\n\n"),
        x if TEXT.contains(&x) => decode(&std::fs::read(p).map_err(|e| e.to_string())?),
        // PDF, Excel et le reste : le lecteur du système.
        _ => filter(p).ok_or_else(|| if e == "pdf" { "Ce PDF ne contient pas de texte lisible : c'est sans doute un scan. Joins plutôt une image de la page.".to_owned() } else { format!("{} ne sait pas lire le texte d'un fichier .{e}.", if cfg!(windows) { "Windows" } else { "macOS" }) })?,
    };
    let t = t.trim().to_owned();
    if t.is_empty() { Err("Ce document ne contient pas de texte.".into()) } else { Ok(t) }
}

fn decode(b: &[u8]) -> String {
    match b {
        [0xFF, 0xFE, r @ ..] => String::from_utf16_lossy(&r.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>()),
        [0xEF, 0xBB, 0xBF, r @ ..] => String::from_utf8_lossy(r).into_owned(),
        // Ni UTF-8 : un ancien fichier Windows, où chaque octet est un caractère latin.
        _ => std::str::from_utf8(b).map_or_else(|_| b.iter().map(|&c| c as char).collect(), str::to_owned),
    }
}

fn paragraphs(xml: &[u8], ends: &[&str]) -> String {
    let mut s = String::from_utf8_lossy(xml).into_owned();
    for e in ends {
        s = s.replace(e, &format!("\n{e}"));
    }
    s = s.replace("<w:tab/>", "\t");
    let mut out = String::new();
    let mut tag = false;
    for c in s.chars() {
        match c {
            '<' => tag = true,
            '>' => tag = false,
            c if !tag => out.push(c),
            _ => {}
        }
    }
    for (a, b) in [("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&apos;", "'"), ("&amp;", "&")] {
        out = out.replace(a, b);
    }
    out
}

/// Le lecteur que Windows associe à une extension.
#[cfg(windows)]
fn reader(ext: &str) -> Option<windows::core::GUID> {
    let root = windows_registry::CLASSES_ROOT;
    let get = |k: String| root.open(k).ok()?.get_string("").ok();
    let h = get(format!(".{ext}\\PersistentHandler"))?;
    let c = get(format!("CLSID\\{h}\\PersistentAddinsRegistered\\{{89BCB740-6119-101A-BCB7-00DD010655AF}}"))?;
    let hex: String = c.chars().filter(char::is_ascii_hexdigit).collect();
    u128::from_str_radix(&hex, 16).ok().filter(|_| hex.len() == 32).map(windows::core::GUID::from_u128)
}

#[cfg(windows)]
fn filter(p: &Path) -> Option<String> {
    use windows::Win32::Storage::IndexServer::*;
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, IPersistStream};
    use windows::Win32::UI::Shell::SHCreateStreamOnFileEx;
    use windows::core::{HSTRING, Interface};
    let p = p.to_owned();
    // Les lecteurs de documents attendent un fil à eux.
    std::thread::spawn(move || {
        // SAFETY: l'objet rendu est un IFilter que `from_raw` prend en charge ; tampons dimensionnés.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let mut raw = std::ptr::null_mut();
            let path = HSTRING::from(p.as_path());
            let f = match LoadIFilter(&path, None, &mut raw) {
                Ok(()) if !raw.is_null() => IFilter::from_raw(raw),
                // Le lecteur PDF de Windows ne s'ouvre que par un flux.
                _ => {
                    let f: IFilter = CoCreateInstance(&reader(&ext(&p))?, None, CLSCTX_INPROC_SERVER).ok()?;
                    f.cast::<IPersistStream>().ok()?.Load(&SHCreateStreamOnFileEx(&path, 0, 0, false, None).ok()?).ok()?;
                    f
                }
            };
            let mut flags = 0;
            let init = IFILTER_INIT_CANON_PARAGRAPHS.0 | IFILTER_INIT_HARD_LINE_BREAKS.0 | IFILTER_INIT_CANON_SPACES.0 | IFILTER_INIT_APPLY_INDEX_ATTRIBUTES.0;
            if f.Init(init as u32, &[], &mut flags) < 0 {
                return None;
            }
            let mut out = String::new();
            let mut st = STAT_CHUNK::default();
            let mut bad = 0;
            while out.len() < 8 << 20 {
                let r = f.GetChunk(&mut st);
                if r < 0 {
                    // fin du document, ou morceau protégé que l'on saute
                    bad += 1;
                    if r == FILTER_E_END_OF_CHUNKS.0 || bad > 50 {
                        break;
                    }
                    continue;
                }
                if st.flags.0 & CHUNK_TEXT.0 == 0 {
                    continue;
                }
                if st.breakType != CHUNK_NO_BREAK && !out.is_empty() {
                    out.push(if st.breakType == CHUNK_EOW { ' ' } else { '\n' });
                }
                loop {
                    let mut b = [0u16; 4096];
                    let mut n = b.len() as u32;
                    if f.GetText(&mut n, windows::core::PWSTR(b.as_mut_ptr())) < 0 {
                        break;
                    }
                    out.push_str(&String::from_utf16_lossy(&b[..(n as usize).min(b.len())]));
                }
            }
            (!out.trim().is_empty()).then_some(out)
        }
    })
    .join()
    .ok()?
}

/// macOS lit les PDF avec PDFKit (via pdf-extract) et les documents bureautiques avec `textutil`.
#[cfg(target_os = "macos")]
fn filter(p: &Path) -> Option<String> {
    match ext(p).as_str() {
        "pdf" => pdf_extract::extract_text(p).ok().filter(|s| !s.trim().is_empty()),
        "doc" | "docx" | "rtf" | "rtfd" | "html" | "htm" | "odt" | "wordml" => {
            let out = std::process::Command::new("/usr/bin/textutil").args(["-convert", "txt", "-stdout"]).arg(p).output().ok()?;
            out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned()).filter(|s| !s.trim().is_empty())
        }
        _ => None,
    }
}

fn words(s: &str) -> Vec<String> {
    s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() > 2).map(|w| w.chars().take(7).collect()).collect()
}

/// Les passages les plus proches de la question, dans l'ordre du texte, en `max` caractères au plus.
/// Rend aussi la part du document retenue.
pub fn passages(text: &str, question: &str, max: usize) -> (String, f32) {
    if text.len() <= max {
        return (text.to_owned(), 1.0);
    }
    // Découpe en morceaux d'environ 900 octets, aux fins de ligne ou de phrase.
    let mut chunks: Vec<&str> = vec![];
    let mut rest = text;
    while !rest.is_empty() {
        let mut end = rest.len().min(900);
        while !rest.is_char_boundary(end) {
            end += 1;
        }
        if end < rest.len() {
            end = rest[..end].rfind('\n').or_else(|| rest[..end].rfind(". ")).filter(|&i| i > 300).map_or(end, |i| i + 1);
        }
        chunks.push(&rest[..end]);
        rest = &rest[end..];
    }
    let bags: Vec<Vec<String>> = chunks.iter().map(|c| words(c)).collect();
    let mean = bags.iter().map(Vec::len).sum::<usize>() as f32 / bags.len() as f32;
    let mut q = words(question);
    q.sort();
    q.dedup();
    let idf: Vec<f32> = q
        .iter()
        .map(|w| {
            let n = bags.iter().filter(|b| b.contains(w)).count() as f32;
            ((bags.len() as f32 - n + 0.5) / (n + 0.5) + 1.0).ln()
        })
        .collect();
    let mut order: Vec<(usize, f32)> = bags
        .iter()
        .enumerate()
        .map(|(i, b)| {
            let s: f32 = q
                .iter()
                .zip(&idf)
                .map(|(w, idf)| {
                    let n = b.iter().filter(|x| *x == w).count() as f32;
                    idf * n * 2.2 / (n + 1.2 * (0.25 + 0.75 * b.len() as f32 / mean.max(1.0)))
                })
                .sum();
            // Le début présente souvent le document.
            (i, s + if i == 0 { 0.5 } else { 0.0 })
        })
        .collect();
    order.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    let (mut keep, mut size) = (vec![], 0);
    for (i, _) in order {
        if size + chunks[i].len() > max {
            break;
        }
        size += chunks[i].len();
        keep.push(i);
    }
    keep.sort_unstable();
    let mut out = String::new();
    for (k, &i) in keep.iter().enumerate() {
        if k > 0 && keep[k - 1] + 1 != i {
            out += "\n[…]\n";
        }
        out += chunks[i];
    }
    (out, size as f32 / text.len() as f32)
}

/// Fenêtre « Ouvrir » de Windows.
///
/// La boîte vit dans son propre fil et la fenêtre ne l'attend jamais : la boîte lui envoie des messages
/// en s'ouvrant, et les deux se bloqueraient. Le choix arrive par le canal, qui se ferme si on annule.
#[cfg(windows)]
pub fn pick(folder: bool, ctx: eframe::egui::Context) -> std::sync::mpsc::Receiver<PathBuf> {
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree};
    use windows::Win32::UI::Shell::{FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH};
    let (tx, rx) = std::sync::mpsc::channel();
    // SAFETY: simple lecture de la fenêtre active de ce fil, passée comme nombre à l'autre.
    let owner = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow() }.0 as usize;
    std::thread::spawn(move || {
        // SAFETY: interfaces COM comptées ; la chaîne est copiée puis libérée.
        let choose = || unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
            let o = d.GetOptions().ok()?;
            d.SetOptions(o | FOS_FORCEFILESYSTEM | if folder { FOS_PICKFOLDERS } else { Default::default() }).ok()?;
            d.Show(Some(windows::Win32::Foundation::HWND(owner as *mut _))).ok()?;
            let p = d.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
            let s = p.to_string().ok();
            CoTaskMemFree(Some(p.0.cast()));
            s.map(PathBuf::from)
        };
        if let Some(p) = choose() {
            let _ = tx.send(p);
        }
        drop(tx);
        ctx.request_repaint();
    });
    rx
}

/// Fenêtre « Ouvrir » de macOS, dans son propre fil comme sous Windows.
#[cfg(target_os = "macos")]
pub fn pick(folder: bool, ctx: eframe::egui::Context) -> std::sync::mpsc::Receiver<PathBuf> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let script = if folder {
            "POSIX path of (choose folder with prompt \"Choisis un dossier pour configmam\")"
        } else {
            "POSIX path of (choose file with prompt \"Choisis un fichier pour configmam\")"
        };
        let out = std::process::Command::new("/usr/bin/osascript")
            .args(["-e", script])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output();
        if let Ok(o) = out
            && o.status.success()
        {
            let s = String::from_utf8_lossy(&o.stdout).trim().to_owned();
            if !s.is_empty() {
                let _ = tx.send(PathBuf::from(s));
            }
        }
        drop(tx);
        ctx.request_repaint();
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_useful_passages() {
        let mut t = String::from("Rapport annuel de la coopérative.\n");
        for i in 0..200 {
            t += &format!("Paragraphe {i} sur la météo et les champs de mil, sans rapport avec le reste du document.\n");
            if i == 120 {
                t += "Le trésorier de la coopérative est Awa Ouédraogo, élue en mars.\n";
            }
        }
        let (p, part) = passages(&t, "Qui est le trésorier ?", 3000);
        assert!(p.contains("Awa Ouédraogo") && p.starts_with("Rapport") && p.contains("[…]") && part < 0.25 && p.len() < 3200);
        assert_eq!(passages("court", "x", 3000), ("court".into(), 1.0));
    }

    #[cfg(windows)]
    #[test]
    fn reads_documents() {
        let d = std::env::temp_dir().join(format!("cstudio-doc-{}", std::process::id()));
        std::fs::create_dir_all(d.join("word")).unwrap();
        std::fs::write(d.join("word").join("document.xml"), "<w:p><w:t>Été &amp; hiver</w:t></w:p><w:p><w:t>Deux</w:t></w:p>").unwrap();
        let z = d.join("a.zip");
        let tar = PathBuf::from(std::env::var("SystemRoot").unwrap()).join("System32\\tar.exe");
        assert!(win::hidden(tar).arg("-a").arg("-cf").arg(&z).arg("-C").arg(&d).arg("word").status().unwrap().success());
        std::fs::rename(&z, d.join("a.docx")).unwrap();
        assert_eq!(read(&d.join("a.docx")).unwrap(), "Été & hiver\nDeux");
        std::fs::write(d.join("latin.txt"), b"\xe9t\xe9").unwrap();
        assert_eq!(read(&d.join("latin.txt")).unwrap(), "été");
        // un PDF minimal, lu par Windows
        std::fs::write(d.join("b.pdf"), pdf("Bonjour le monde")).unwrap();
        assert!(read(&d.join("b.pdf")).unwrap().contains("Bonjour le monde"));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn reads_documents_on_mac() {
        let d = std::env::temp_dir().join(format!("cstudio-doc-{}", std::process::id()));
        std::fs::create_dir_all(d.join("word")).unwrap();
        std::fs::write(d.join("word").join("document.xml"), "<w:p><w:t>Été &amp; hiver</w:t></w:p><w:p><w:t>Deux</w:t></w:p>").unwrap();
        let z = d.join("a.docx");
        let ok = std::process::Command::new("/usr/bin/zip").args(["-q", "-r"]).arg(&z).arg("word").current_dir(&d).status().unwrap().success();
        assert!(ok);
        assert_eq!(read(&z).unwrap(), "Été & hiver\nDeux");
        std::fs::write(d.join("latin.txt"), b"\xe9t\xe9").unwrap();
        assert_eq!(read(&d.join("latin.txt")).unwrap(), "été");
        std::fs::write(d.join("b.pdf"), pdf("Bonjour le monde")).unwrap();
        assert!(read(&d.join("b.pdf")).unwrap().contains("Bonjour le monde"));
        std::fs::remove_dir_all(&d).unwrap();
    }

    fn pdf(t: &str) -> Vec<u8> {
        let s = format!("BT /F1 24 Tf 72 700 Td ({t}) Tj ET");
        let objs = [
            "<</Type/Catalog/Pages 2 0 R>>".to_owned(),
            "<</Type/Pages/Kids[3 0 R]/Count 1>>".into(),
            "<</Type/Page/Parent 2 0 R/MediaBox[0 0 612 792]/Contents 4 0 R/Resources<</Font<</F1 5 0 R>>>>>>".into(),
            format!("<</Length {}>>stream\n{s}\nendstream", s.len()),
            "<</Type/Font/Subtype/Type1/BaseFont/Helvetica/Encoding/WinAnsiEncoding>>".into(),
        ];
        let mut o = String::from("%PDF-1.4\n");
        let mut at = vec![];
        for (i, b) in objs.iter().enumerate() {
            at.push(o.len());
            o += &format!("{} 0 obj{b}endobj\n", i + 1);
        }
        let x = o.len();
        o += "xref\n0 6\n0000000000 65535 f \n";
        for a in at {
            o += &format!("{a:010} 00000 n \n");
        }
        o += &format!("trailer<</Size 6/Root 1 0 R>>\nstartxref\n{x}\n%%EOF");
        o.into_bytes()
    }
}
