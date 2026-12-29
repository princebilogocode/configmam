//! Petites passerelles Windows partagées : lancer un programme, une commande cachée, une requête HTTPS.

use std::ffi::c_void;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Networking::WinHttp::*;
use windows::Win32::Security::Cryptography::{
    BCRYPT_HASH_HANDLE, BCRYPT_SHA256_ALG_HANDLE, BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptCreateHash, BCryptDestroyHash, BCryptFinishHash, BCryptGenRandom, BCryptHashData,
};
use windows::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
use windows::Win32::UI::Shell::{SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PCWSTR, w};

/// Processus lancé, dont on peut attendre la fin.
pub struct Child(HANDLE);
// SAFETY: un HANDLE de processus s'utilise depuis n'importe quel fil.
unsafe impl Send for Child {}
impl Child {
    pub fn wait(&self) -> u32 {
        let mut code = 0;
        // SAFETY: le descripteur reste ouvert jusqu'au Drop.
        unsafe {
            WaitForSingleObject(self.0, INFINITE);
            let _ = GetExitCodeProcess(self.0, &mut code);
        }
        code
    }
}
impl Drop for Child {
    fn drop(&mut self) {
        // SAFETY: descripteur possédé par cette structure.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Ouvre un programme ou un raccourci comme un double-clic. `admin` affiche la demande de Windows.
pub fn open(file: &str, args: &str, admin: bool) -> Result<Option<Child>, String> {
    let (f, a) = (HSTRING::from(file), HSTRING::from(args));
    let mut i = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: if admin { w!("runas") } else { PCWSTR::null() },
        lpFile: PCWSTR(f.as_ptr()),
        lpParameters: PCWSTR(a.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: les chaînes vivent jusqu'au retour de l'appel synchrone.
    unsafe { ShellExecuteExW(&mut i) }.map_err(|e| e.message())?;
    Ok((!i.hProcess.is_invalid()).then_some(Child(i.hProcess)))
}

/// Relance configmam en administrateur pour une seule tâche, et rend son code de sortie.
pub fn elevated(args: &str) -> Result<u32, String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    match open(&me.to_string_lossy(), args, true)? {
        Some(c) => Ok(c.wait()),
        None => Err("aucun processus lancé".into()),
    }
}

/// Commande sans fenêtre de console.
pub fn hidden(program: impl Into<PathBuf>) -> Command {
    let mut c = Command::new(program.into());
    c.creation_flags(0x0800_0000);
    c
}

/// Attend la fin d'un autre processus.
pub fn wait_exit(pid: u32) {
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE};
    // SAFETY: descripteur rendu à Child, qui le ferme.
    if let Ok(h) = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) } {
        Child(h).wait();
    }
}

/// Dossier du compte.
pub fn home() -> PathBuf {
    std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_default()
}

/// Dossier des réglages de configmam.
pub fn app_data() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_default().join("configmam")
}

/// Montre un fichier ou un dossier dans l'Explorateur.
pub fn reveal(p: &std::path::Path) {
    use std::os::windows::process::CommandExt;
    // Sans échappement : l'Explorateur ne comprend pas les guillemets protégés par `arg`.
    let _ = Command::new("explorer.exe").raw_arg(format!("/select,\"{}\"", p.display())).spawn();
}

struct Net(*mut c_void);
impl Drop for Net {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: descripteur WinHTTP possédé par cette structure.
            let _ = unsafe { WinHttpCloseHandle(self.0) };
        }
    }
}

const MAX_BODY: usize = 24 << 20;

/// Réponse HTTPS ouverte, lue par morceaux.
struct Reply {
    r: Net,
    _c: Net,
    _s: Net,
}
impl Reply {
    fn header(&self, what: u32) -> Option<String> {
        let mut b = vec![0u16; 4096];
        let mut n = (b.len() * 2) as u32;
        // SAFETY: la taille annoncée est celle du tampon.
        unsafe { WinHttpQueryHeaders(self.r.0, what, PCWSTR::null(), Some(b.as_mut_ptr().cast()), &mut n, std::ptr::null_mut()) }.ok()?;
        Some(String::from_utf16_lossy(&b[..n as usize / 2]))
    }
    fn read(&self, chunk: &mut [u8]) -> Result<usize, String> {
        let mut n = 0;
        // SAFETY: idem.
        unsafe { WinHttpReadData(self.r.0, chunk.as_mut_ptr().cast(), chunk.len() as u32, &mut n) }.map_err(|_| "La connexion a été coupée.".to_owned())?;
        Ok(n as usize)
    }
}

/// GET en HTTPS avec le client de Windows : certificats et proxy du système, rien à embarquer.
fn get(host: &str, path: &str, headers: &str) -> Result<Reply, String> {
    let fail = |_| "Pas de connexion à Internet, ou site injoignable.".to_owned();
    // SAFETY: chaque descripteur est vérifié puis fermé par Net.
    unsafe {
        let s = Net(WinHttpOpen(w!("configmam"), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0));
        if s.0.is_null() {
            return Err("Le client réseau de Windows ne répond pas.".into());
        }
        let _ = WinHttpSetTimeouts(s.0, 8000, 8000, 15000, 20000);
        let c = Net(WinHttpConnect(s.0, &HSTRING::from(host), 443, 0));
        if c.0.is_null() {
            return Err("Adresse invalide.".into());
        }
        let r = Net(WinHttpOpenRequest(c.0, w!("GET"), &HSTRING::from(path), PCWSTR::null(), PCWSTR::null(), std::ptr::null(), WINHTTP_FLAG_SECURE));
        if r.0.is_null() {
            return Err("Requête invalide.".into());
        }
        let h: Vec<u16> = headers.encode_utf16().collect();
        WinHttpSendRequest(r.0, (!h.is_empty()).then_some(&h[..]), None, 0, 0, 0).map_err(fail)?;
        WinHttpReceiveResponse(r.0, std::ptr::null_mut()).map_err(fail)?;
        Ok(Reply { r, _c: c, _s: s })
    }
}

fn status_error(status: &str) -> String {
    match status {
        "429" => "Trop de demandes d'affilée. Attends une minute, puis réessaie.".into(),
        "401" | "403" => "L'auteur demande un compte Hugging Face pour voir ces fichiers.".into(),
        _ => format!("Le site a répondu par une erreur ({status})."),
    }
}

/// Rend le corps et l'en-tête « Link » (pagination).
pub fn https_get(host: &str, path: &str) -> Result<(String, Option<String>), String> {
    let r = get(host, path, "")?;
    let status = r.header(WINHTTP_QUERY_STATUS_CODE).unwrap_or_default();
    if status != "200" {
        return Err(status_error(&status));
    }
    let link = r.header(WINHTTP_QUERY_LINK);
    let mut body = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let n = r.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
        if body.len() > MAX_BODY {
            return Err("Réponse trop volumineuse.".into());
        }
    }
    String::from_utf8(body).map(|b| (b, link)).map_err(|_| "Réponse illisible.".into())
}

/// Empreinte SHA-256 calculée par Windows.
pub struct Sha(BCRYPT_HASH_HANDLE);
impl Sha {
    pub fn new() -> Option<Sha> {
        let mut h = BCRYPT_HASH_HANDLE::default();
        // SAFETY: pseudo-descripteur documenté de Windows 10 ; le résultat appartient à Sha.
        unsafe { BCryptCreateHash(BCRYPT_SHA256_ALG_HANDLE, &mut h, None, None, 0) }.ok().ok()?;
        Some(Sha(h))
    }
    pub fn add(&mut self, b: &[u8]) {
        // SAFETY: tranche valide.
        let _ = unsafe { BCryptHashData(self.0, b, 0) };
    }
    pub fn end(self) -> String {
        let mut o = [0u8; 32];
        // SAFETY: 32 octets, la taille d'un SHA-256.
        let _ = unsafe { BCryptFinishHash(self.0, &mut o, 0) };
        o.iter().map(|b| format!("{b:02x}")).collect()
    }
}
impl Drop for Sha {
    fn drop(&mut self) {
        // SAFETY: descripteur créé par `new`.
        let _ = unsafe { BCryptDestroyHash(self.0) };
    }
}

/// Remplit `b` de hasard, tiré par Windows pour les secrets. Faux s'il refuse.
pub fn random(b: &mut [u8]) -> bool {
    // SAFETY: tranche valide ; sans descripteur, Windows prend son propre générateur.
    unsafe { BCryptGenRandom(None, b, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }.is_ok()
}

/// Télécharge vers `to`, en reprenant un téléchargement interrompu. Le fichier n'apparaît sous son nom
/// qu'une fois complet et, si `sha` est connue, vérifié. `step` reçoit (reçu, total) et rend faux pour arrêter.
pub fn download(url: &str, to: &std::path::Path, sha: Option<&str>, step: &mut dyn FnMut(u64, u64) -> bool) -> Result<(), String> {
    use std::io::{Read, Seek, SeekFrom, Write};
    let (host, path) = url.strip_prefix("https://").and_then(|u| u.split_once('/')).ok_or("Adresse invalide.")?;
    let mut part = to.as_os_str().to_owned();
    part.push(".partiel");
    let part = PathBuf::from(part);
    let disk = |e: std::io::Error| format!("Écriture impossible : {e}");
    let mut f = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&part).map_err(disk)?;
    let mut hash = Sha::new().ok_or("Windows ne peut pas calculer d'empreinte.")?;
    let mut done = 0u64;
    let mut buf = vec![0u8; 1 << 20];
    // Ce qui est déjà là compte aussi dans l'empreinte.
    loop {
        let n = f.read(&mut buf).map_err(disk)?;
        if n == 0 {
            break;
        }
        hash.add(&buf[..n]);
        done += n as u64;
        if !step(done, 0) {
            return Err(STOPPED.into());
        }
    }
    let mut tries = 0;
    let mut total = 0u64;
    'connect: loop {
        let r = get(host, &format!("/{path}"), &if done > 0 { format!("Range: bytes={done}-") } else { String::new() });
        let r = match r {
            Ok(r) => r,
            Err(e) if tries >= 8 => return Err(e),
            Err(_) => {
                tries += 1;
                for _ in 0..20 {
                    std::thread::sleep(std::time::Duration::from_millis(200));
                    if !step(done, total) {
                        return Err(STOPPED.into());
                    }
                }
                continue;
            }
        };
        let len: u64 = r.header(WINHTTP_QUERY_CONTENT_LENGTH).and_then(|v| v.trim().parse().ok()).unwrap_or(0);
        match r.header(WINHTTP_QUERY_STATUS_CODE).as_deref() {
            Some("206") => {}
            Some("200") => {
                // le site ne reprend pas : on recommence du début
                f.set_len(0).and_then(|()| f.seek(SeekFrom::Start(0))).map_err(disk)?;
                hash = Sha::new().ok_or("Windows ne peut pas calculer d'empreinte.")?;
                done = 0;
            }
            Some("416") => break, // déjà complet
            Some(s) => return Err(status_error(s)),
            None => return Err("Réponse illisible.".into()),
        }
        total = done + len;
        loop {
            match r.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    f.write_all(&buf[..n]).map_err(disk)?;
                    hash.add(&buf[..n]);
                    done += n as u64;
                    tries = 0;
                    if !step(done, total) {
                        return Err(STOPPED.into());
                    }
                }
                Err(_) if tries < 8 => {
                    tries += 1;
                    continue 'connect;
                }
                Err(e) => return Err(e),
            }
        }
        if len == 0 || done >= total {
            break;
        }
        tries += 1;
        if tries > 8 {
            return Err("La connexion a été coupée.".into());
        }
    }
    f.sync_all().map_err(disk)?;
    drop(f);
    if let Some(want) = sha
        && !hash.end().eq_ignore_ascii_case(want)
    {
        let _ = std::fs::remove_file(&part);
        return Err("Le fichier reçu ne correspond pas à son empreinte : il a été refusé par sécurité.".into());
    }
    std::fs::rename(&part, to).map_err(disk)
}

/// Les octets `from..to` d'un fichier distant.
pub fn piece(url: &str, from: u64, to: u64) -> Result<Vec<u8>, String> {
    let mut v = Vec::with_capacity((to - from) as usize);
    stream(url, from, to, &mut |b| {
        v.extend_from_slice(b);
        Ok(())
    })?;
    Ok(v)
}

/// Fait passer les octets `at..end` d'un fichier distant dans `sink`, sans les écrire. Reprend après une coupure.
pub fn stream(url: &str, mut at: u64, end: u64, sink: &mut dyn FnMut(&[u8]) -> Result<(), String>) -> Result<(), String> {
    let (host, path) = url.strip_prefix("https://").and_then(|u| u.split_once('/')).ok_or("Adresse invalide.")?;
    let mut buf = vec![0u8; 1 << 20];
    let mut tries = 0u64;
    while at < end {
        let e = match get(host, &format!("/{path}"), &format!("Range: bytes={at}-{}", end - 1)) {
            Ok(r) => match r.header(WINHTTP_QUERY_STATUS_CODE).as_deref() {
                Some("206") => loop {
                    match r.read(&mut buf) {
                        Ok(0) => break "La connexion a été coupée.".to_owned(),
                        Ok(n) => {
                            let n = n.min((end - at) as usize);
                            sink(&buf[..n])?;
                            at += n as u64;
                            tries = 0;
                            if at == end {
                                return Ok(());
                            }
                        }
                        Err(e) => break e,
                    }
                },
                Some(s @ ("429" | "500" | "502" | "503" | "504")) => status_error(s),
                Some("200") => return Err("Ce site n'envoie pas les fichiers par morceaux.".into()),
                s => return Err(status_error(s.unwrap_or("sans réponse"))),
            },
            Err(e) => e,
        };
        tries += 1;
        if tries > 12 {
            return Err(e);
        }
        for _ in 0..tries * 5 {
            std::thread::sleep(std::time::Duration::from_millis(200));
            sink(&[])?; // laisse une chance d'arrêter
        }
    }
    Ok(())
}

pub const STOPPED: &str = "Téléchargement en pause.";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_the_standard() {
        let mut h = Sha::new().unwrap();
        h.add(b"a");
        h.add(b"bc");
        assert_eq!(h.end(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    /// Demande Internet : coupe un téléchargement, le reprend, vérifie l'empreinte, refuse une mauvaise.
    #[test]
    fn live_download_resumes_and_verifies() {
        let url = "https://huggingface.co/ggml-org/models/resolve/main/tinyllamas/stories260K.gguf";
        let to = std::env::temp_dir().join(format!("configmam-dl-{}.gguf", std::process::id()));
        let mut n = 0;
        let mut cut = |_, _| {
            n += 1;
            n < 2
        };
        assert_eq!(download(url, &to, None, &mut cut), Err(STOPPED.into()));
        assert!(!to.exists());
        download(url, &to, None, &mut |_, _| true).unwrap();
        let mut h = Sha::new().unwrap();
        let b = std::fs::read(&to).unwrap();
        assert_eq!(&b[..4], b"GGUF");
        h.add(&b);
        let sha = h.end();
        std::fs::remove_file(&to).unwrap();
        download(url, &to, Some(&sha), &mut |_, _| true).unwrap();
        std::fs::remove_file(&to).unwrap();
        assert!(download(url, &to, Some(&"0".repeat(64)), &mut |_, _| true).unwrap_err().contains("empreinte"));
        assert!(!to.exists());
    }
}
