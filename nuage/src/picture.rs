//! Retire d'une image ce qu'elle dit sans le montrer : lieu, date, appareil, auteur, miniature.

/// L'image sans ses informations, ou `None` si le format n'est pas de ceux qu'on sait nettoyer.
pub fn clean(b: &[u8]) -> Option<(Vec<u8>, &'static str)> {
    if b.starts_with(&[0xff, 0xd8, 0xff]) {
        jpeg(b).map(|v| (v, "jpeg"))
    } else if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        png(b).map(|v| (v, "png"))
    } else if b.len() > 12 && b.starts_with(b"RIFF") && &b[8..12] == b"WEBP" {
        webp(b).map(|v| (v, "webp"))
    } else {
        None
    }
}

/// Sens de la photo, seul renseignement gardé : sans lui, elle arriverait couchée.
fn turned(app1: &[u8]) -> Option<u8> {
    let t = app1.strip_prefix(b"Exif\0\0")?;
    let little = t.starts_with(b"II");
    let u16_ = |i: usize| t.get(i..i + 2).map(|x| if little { u16::from_le_bytes([x[0], x[1]]) } else { u16::from_be_bytes([x[0], x[1]]) });
    let u32_ = |i: usize| t.get(i..i + 4).map(|x| if little { u32::from_le_bytes(x.try_into().unwrap()) } else { u32::from_be_bytes(x.try_into().unwrap()) });
    let at = u32_(4)? as usize;
    (0..u16_(at)? as usize).map(|n| at + 2 + n * 12).find(|i| u16_(*i) == Some(0x112)).and_then(|i| u16_(i + 8)).filter(|n| (2..=8).contains(n)).map(|n| n as u8)
}
fn jpeg(b: &[u8]) -> Option<Vec<u8>> {
    let mut out = vec![0xff, 0xd8];
    let mut i = 2;
    let mut way = None;
    let mut body: Vec<u8> = vec![];
    loop {
        // Un marqueur peut être précédé de remplissage.
        while b.get(i) == Some(&0xff) && b.get(i + 1) == Some(&0xff) {
            i += 1;
        }
        if *b.get(i)? != 0xff {
            return None;
        }
        let m = *b.get(i + 1)?;
        if m == 0xda {
            // Les données, jusqu'à la vraie fin : ce qui suit (autre image, texte) ne part pas.
            let mut j = i + 2;
            loop {
                if *b.get(j)? == 0xff && *b.get(j + 1)? == 0xd9 {
                    break;
                }
                // Une image progressive a d'autres segments entre ses passes.
                j = if b[j] == 0xff && b[j + 1] >= 0xe0 && b[j + 1] != 0xff { return None } else { j + 1 };
            }
            body.extend(&b[i..j + 2]);
            break;
        }
        let n = u16::from_be_bytes([*b.get(i + 2)?, *b.get(i + 3)?]) as usize;
        let seg = b.get(i..i + 2 + n)?;
        match m {
            0xe1 => way = way.or(turned(&seg[4..])),
            // JFIF et Adobe décrivent les couleurs ; tout autre bloc d'application ou commentaire s'en va.
            0xe0 if seg[4..].starts_with(b"JFIF") => body.extend(&[0xff, 0xe0, 0, 16, b'J', b'F', b'I', b'F', 0, 1, 1, 0, 0, 1, 0, 1, 0, 0]),
            0xee if seg[4..].starts_with(b"Adobe") => body.extend(seg),
            0xe0..=0xef | 0xfe => {}
            _ => body.extend(seg),
        }
        i += 2 + n;
    }
    if let Some(w) = way {
        out.extend(&[0xff, 0xe1, 0, 34]);
        out.extend(b"Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0");
        out.extend(&[w, 0, 0, 0, 0, 0, 0]);
    }
    out.extend(body);
    Some(out)
}
fn png(b: &[u8]) -> Option<Vec<u8>> {
    let mut out = b[..8].to_vec();
    let mut i = 8;
    loop {
        let n = u32::from_be_bytes(b.get(i..i + 4)?.try_into().ok()?) as usize;
        let kind = b.get(i + 4..i + 8)?;
        let all = b.get(i..i.checked_add(n)?.checked_add(12)?)?;
        if [&b"IHDR"[..], b"PLTE", b"IDAT", b"IEND", b"tRNS", b"gAMA", b"cHRM", b"sRGB", b"sBIT", b"acTL", b"fcTL", b"fdAT"].contains(&kind) {
            out.extend(all);
        }
        if kind == b"IEND" {
            return Some(out);
        }
        i += n + 12;
    }
}
fn webp(b: &[u8]) -> Option<Vec<u8>> {
    let mut out = b[..12].to_vec();
    let mut i = 12;
    while i + 8 <= b.len() {
        let n = u32::from_le_bytes(b[i + 4..i + 8].try_into().ok()?) as usize;
        let end = i.checked_add(8)?.checked_add(n)?.checked_add(n & 1)?.min(b.len());
        if [&b"VP8 "[..], b"VP8L", b"VP8X", b"ALPH", b"ANIM", b"ANMF"].contains(&&b[i..i + 4]) {
            let at = out.len();
            out.extend(&b[i..end]);
            if &b[i..i + 4] == b"VP8X" {
                *out.get_mut(at + 8)? &= !0b0010_1100; // plus de profil, d'Exif ni de XMP annoncés
            }
        }
        i = end;
    }
    let n = (out.len() - 8) as u32;
    out[4..8].copy_from_slice(&n.to_le_bytes());
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_a_jpeg() {
        let exif = b"Exif\0\0II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0GPS 12.37 -1.51";
        let mut b = vec![0xff, 0xd8, 0xff, 0xe1];
        b.extend((exif.len() as u16 + 2).to_be_bytes());
        b.extend(exif);
        b.extend([0xff, 0xfe, 0, 8]);
        b.extend(b"auteur");
        b.extend([0xff, 0xdb, 0, 4, 1, 2]);
        b.extend([0xff, 0xda, 0, 4, 9, 9, 1, 2, 3, 0xff, 0, 4, 0xff, 0xd9]);
        b.extend(b"cache apres la fin");
        let (c, k) = clean(&b).unwrap();
        let has = |t: &[u8]| c.windows(t.len()).any(|w| w == t);
        assert!(k == "jpeg" && !has(b"GPS") && !has(b"auteur") && !has(b"cache") && has(&[0xff, 0xdb, 0, 4, 1, 2]) && c.ends_with(&[0xff, 0xd9]));
        // Le sens de la photo est gardé, et lui seul.
        let n = u16::from_be_bytes([c[4], c[5]]) as usize;
        assert_eq!(turned(&c[6..4 + n]), Some(6));
        assert!(clean(&b[..30]).is_none() && clean(b"GIF89a").is_none());
    }

    #[test]
    fn strips_png_and_webp() {
        let chunk = |k: &[u8], d: &[u8]| [&(d.len() as u32).to_be_bytes()[..], k, d, &[0; 4]].concat();
        let b = [&b"\x89PNG\r\n\x1a\n"[..], &chunk(b"IHDR", &[1; 13]), &chunk(b"tEXt", b"Author Moi"), &chunk(b"eXIf", b"GPS"), &chunk(b"IDAT", b"xx"), &chunk(b"IEND", b""), b"suite"].concat();
        let c = clean(&b).unwrap().0;
        assert_eq!(c, [&b"\x89PNG\r\n\x1a\n"[..], &chunk(b"IHDR", &[1; 13]), &chunk(b"IDAT", b"xx"), &chunk(b"IEND", b"")].concat());
        let part = |k: &[u8], d: &[u8]| [k, &(d.len() as u32).to_le_bytes()[..], d].concat();
        let b = [&b"RIFF\0\0\0\0WEBP"[..], &part(b"VP8X", &[0xff; 10]), &part(b"VP8 ", b"abcd"), &part(b"EXIF", b"GPS!")].concat();
        let c = clean(&b).unwrap().0;
        assert!(!c.windows(4).any(|w| w == b"GPS!") && c[20] == 0xff & !0b10_1100 && u32::from_le_bytes(c[4..8].try_into().unwrap()) as usize == c.len() - 8);
    }
}
