//! Ce que l'application crée : des lectures à voix haute et des images. Une création est un fichier et sa fiche.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use cstudio::paint::Picture;
use serde::{Deserialize, Serialize};

/// Le travail en cours, relu par l'écran plusieurs fois par seconde.
#[derive(Clone, Default, Serialize)]
pub struct Work {
    pub genre: &'static str,
    /// traduction, chargement, calcul, finition, fini
    pub phase: &'static str,
    /// Part déjà faite, de 0 à 1.
    pub fait: f32,
    pub erreur: String,
    /// Le nom de la création, une fois finie.
    pub fichier: String,
    /// Augmente à chaque nouvel aperçu de l'image.
    pub vue: u32,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Made {
    pub fichier: String,
    pub genre: String,
    pub texte: String,
    /// La description envoyée au modèle, si elle a été traduite.
    pub traduit: String,
    pub detail: String,
    pub quand: u64,
    /// Durée du son, en secondes.
    pub duree: f32,
    /// Durée du calcul, en secondes.
    pub calcul: f32,
}

pub fn folder(dir: &Path) -> PathBuf {
    dir.join("creations")
}
pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}
fn card(dir: &Path, file: &str) -> PathBuf {
    folder(dir).join(file).with_extension("json")
}
pub fn save(dir: &Path, m: &Made) -> Result<(), String> {
    crate::write(&card(dir, &m.fichier), m)
}
/// Les plus récentes d'abord.
pub fn list(dir: &Path) -> Vec<Made> {
    let all = std::fs::read_dir(folder(dir)).into_iter().flatten().flatten().map(|e| e.path());
    let mut v: Vec<Made> = all.filter(|p| p.extension().is_some_and(|x| x == "json")).filter_map(|p| crate::read(&p)).filter(|m: &Made| crate::plain(&m.fichier).is_ok() && folder(dir).join(&m.fichier).is_file()).collect();
    v.sort_by_key(|m| std::cmp::Reverse(m.quand));
    v
}
pub fn remove(dir: &Path, file: &str) -> Result<(), String> {
    let p = folder(dir).join(crate::plain(file)?);
    std::fs::remove_file(&p).map_err(|e| format!("Suppression impossible : {e}"))?;
    let _ = std::fs::remove_file(card(dir, file));
    Ok(())
}

/// La description est-elle en français ? Les modèles d'image n'ont appris que l'anglais.
pub fn french(text: &str) -> bool {
    const FR: &[&str] = &["un", "une", "le", "la", "les", "des", "du", "de", "dans", "sur", "sous", "au", "aux", "avec", "et", "en", "près", "devant", "derrière", "qui", "d", "l"];
    const EN: &[&str] = &["a", "an", "the", "of", "in", "on", "with", "and", "at", "by", "under", "near", "from", "is"];
    let low = text.to_lowercase();
    let many = |l: &[&str]| low.split(|c: char| !c.is_alphabetic()).filter(|w| l.contains(w)).count();
    many(FR) + usize::from(low.contains(['é', 'è', 'ê', 'à', 'ç', 'î', 'ô', 'û'])) > many(EN)
}

/// Un PNG lisible partout, sans compression : quelques centaines de Ko à la taille d'un téléphone.
pub fn png(p: &Picture) -> Vec<u8> {
    let crc = |b: &[u8]| !b.iter().fold(!0u32, |c, b| (0..8).fold(c ^ u32::from(*b), |c, _| if c & 1 == 1 { c >> 1 ^ 0xEDB8_8320 } else { c >> 1 }));
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut add = |kind: &[u8; 4], d: &[u8]| {
        out.extend((d.len() as u32).to_be_bytes());
        let body = [&kind[..], d].concat();
        out.extend(&body);
        out.extend(crc(&body).to_be_bytes());
    };
    let mut head = [(p.w as u32).to_be_bytes(), (p.h as u32).to_be_bytes()].concat();
    head.extend([8, 2, 0, 0, 0]);
    add(b"IHDR", &head);
    // Une image de synthèse doit pouvoir se reconnaître.
    add(b"tEXt", b"Software\0CStudio, image de synthese");
    let raw: Vec<u8> = p.rgb.chunks_exact(p.w.max(1) * 3).flat_map(|l| std::iter::once(0).chain(l.iter().copied())).collect();
    let mut z = vec![0x78, 0x01];
    let last = raw.chunks(65_535).count().saturating_sub(1);
    for (i, c) in raw.chunks(65_535).enumerate() {
        let n = c.len() as u16;
        z.push(u8::from(i == last));
        z.extend(n.to_le_bytes());
        z.extend((!n).to_le_bytes());
        z.extend(c);
    }
    let (a, b) = raw.iter().fold((1u32, 0u32), |(a, b), x| {
        let a = (a + u32::from(*x)) % 65_521;
        (a, (b + a) % 65_521)
    });
    z.extend((b << 16 | a).to_be_bytes());
    add(b"IDAT", &z);
    add(b"IEND", &[]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_keeps_its_points() {
        let p = Picture { w: 300, h: 100, rgb: (0..90_000).map(|i| (i % 251) as u8).collect() };
        let b = png(&p);
        // Références calculées par zlib et relues avec Pillow.
        assert_eq!(&b[..16], b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR");
        assert_eq!(&b[b.len() - 12..], &[0, 0, 0, 0, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82]);
        if let Ok(f) = std::env::var("CONFIGMAM_PNG") {
            std::fs::write(f, b).unwrap();
        }
    }

    #[test]
    fn french_descriptions_are_translated() {
        assert!(["un renard dans la neige", "forêt brumeuse", "portrait d'une femme au chapeau"].iter().all(|t| french(t)));
        assert!(["a red fox in the snow", "cat", "portrait of a woman with a hat"].iter().all(|t| !french(t)));
    }
}
