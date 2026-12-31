//! Clés d'accès chiffrées par le système : lisibles par ce compte, sur cet ordinateur.

use crate::own::{base64, unbase64};

#[cfg(windows)]
mod os {
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData};
    use windows::core::PCWSTR;

    fn blob(b: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB { cbData: b.len() as u32, pbData: b.as_ptr() as *mut u8 }
    }
    /// SAFETY: `out` vient d'être rempli par Windows ; sa mémoire nous revient.
    unsafe fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
        unsafe {
            let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
            std::ptr::write_bytes(out.pbData, 0, out.cbData as usize);
            LocalFree(Some(HLOCAL(out.pbData as *mut _)));
            v
        }
    }
    pub fn seal(b: &[u8], salt: &[u8]) -> Result<Vec<u8>, String> {
        let mut out = CRYPT_INTEGER_BLOB::default();
        // SAFETY: entrées vivantes pendant l'appel, sortie allouée par Windows.
        unsafe {
            CryptProtectData(&blob(b), PCWSTR::null(), Some(&blob(salt)), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out).map_err(|e| format!("Windows n'a pas pu chiffrer la clé : {e}"))?;
            Ok(take(out))
        }
    }
    pub fn open(b: &[u8], salt: &[u8]) -> Result<Vec<u8>, String> {
        let mut out = CRYPT_INTEGER_BLOB::default();
        // SAFETY: comme ci-dessus.
        unsafe {
            CryptUnprotectData(&blob(b), None, Some(&blob(salt)), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out).map_err(|_| "Cette clé a été enregistrée par un autre compte Windows ou un autre PC. Entre-la de nouveau.".to_owned())?;
            Ok(take(out))
        }
    }
}

/// Chiffre la clé du fournisseur `id` ; rend ce qu'on peut écrire sur le disque.
#[cfg(windows)]
pub fn seal(id: &str, key: &str) -> Result<String, String> {
    Ok(base64(&os::seal(key.as_bytes(), format!("configmam/{id}").as_bytes())?))
}
#[cfg(windows)]
pub fn open(id: &str, sealed: &str) -> Result<String, String> {
    let b = unbase64(sealed).ok_or("clé illisible")?;
    String::from_utf8(os::open(&b, format!("configmam/{id}").as_bytes())?).map_err(|_| "clé illisible".into())
}
#[cfg(windows)]
pub fn forget(_id: &str) {}

#[cfg(target_os = "macos")]
const SERVICE: &str = "configmam CStudio API";
/// Sur Mac, la clé va dans le trousseau ; le fichier ne garde qu'une marque.
#[cfg(target_os = "macos")]
pub fn seal(id: &str, key: &str) -> Result<String, String> {
    security_framework::passwords::set_generic_password(SERVICE, id, key.as_bytes()).map_err(|e| format!("Le trousseau a refusé la clé : {e}"))?;
    Ok(base64(b"trousseau"))
}
#[cfg(target_os = "macos")]
pub fn open(id: &str, sealed: &str) -> Result<String, String> {
    unbase64(sealed).ok_or("clé illisible")?;
    let b = security_framework::passwords::get_generic_password(SERVICE, id).map_err(|e| format!("Le trousseau n'a pas rendu la clé : {e}"))?;
    String::from_utf8(b).map_err(|_| "clé illisible".into())
}
#[cfg(target_os = "macos")]
pub fn forget(id: &str) {
    let _ = security_framework::passwords::delete_generic_password(SERVICE, id);
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn seals_keys() {
        let s = seal("deepseek", "sk-très-secret").unwrap();
        assert!(!s.contains("secret") && open("deepseek", &s).unwrap() == "sk-très-secret");
        // Le chiffré d'un fournisseur ne sert pas à un autre, et un fichier abîmé ne donne rien.
        assert!(open("openai", &s).is_err() && open("deepseek", "AAAA").is_err() && open("deepseek", "é").is_err());
    }
}
