//! Petites passerelles Windows partagées : lancer un programme, une commande cachée, une requête HTTPS.

use std::ffi::c_void;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Networking::WinHttp::*;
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

/// GET en HTTPS avec le client de Windows : certificats et proxy du système, rien à embarquer.
/// Rend le corps et l'en-tête « Link » (pagination).
pub fn https_get(host: &str, path: &str) -> Result<(String, Option<String>), String> {
    let fail = |_| "Pas de connexion à Internet, ou site injoignable.".to_owned();
    // SAFETY: chaque descripteur est vérifié puis fermé par Net ; les tampons ont la taille annoncée.
    unsafe {
        let s = Net(WinHttpOpen(
            w!("configmam"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ));
        if s.0.is_null() {
            return Err("Le client réseau de Windows ne répond pas.".into());
        }
        let _ = WinHttpSetTimeouts(s.0, 8000, 8000, 15000, 20000);
        let c = Net(WinHttpConnect(s.0, &HSTRING::from(host), 443, 0));
        if c.0.is_null() {
            return Err("Adresse invalide.".into());
        }
        let r = Net(WinHttpOpenRequest(
            c.0,
            w!("GET"),
            &HSTRING::from(path),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ));
        if r.0.is_null() {
            return Err("Requête invalide.".into());
        }
        WinHttpSendRequest(r.0, None, None, 0, 0, 0).map_err(fail)?;
        WinHttpReceiveResponse(r.0, std::ptr::null_mut()).map_err(fail)?;

        let header = |what: u32| {
            let mut b = vec![0u16; 4096];
            let mut n = (b.len() * 2) as u32;
            WinHttpQueryHeaders(r.0, what, PCWSTR::null(), Some(b.as_mut_ptr().cast()), &mut n, std::ptr::null_mut())
                .ok()
                .map(|()| String::from_utf16_lossy(&b[..n as usize / 2]))
        };
        let status = header(WINHTTP_QUERY_STATUS_CODE).unwrap_or_default();
        if status != "200" {
            return Err(match status.as_str() {
                "429" => "Trop de recherches d'affilée. Attends une minute, puis réessaie.".into(),
                "401" | "403" => "L'auteur demande un compte Hugging Face pour voir ces fichiers.".into(),
                _ => format!("Le site a répondu par une erreur ({status})."),
            });
        }
        let link = header(WINHTTP_QUERY_LINK);
        let mut body = Vec::new();
        let mut chunk = vec![0u8; 64 * 1024];
        loop {
            let mut n = 0;
            WinHttpReadData(r.0, chunk.as_mut_ptr().cast(), chunk.len() as u32, &mut n).map_err(fail)?;
            if n == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..n as usize]);
            if body.len() > MAX_BODY {
                return Err("Réponse trop volumineuse.".into());
            }
        }
        String::from_utf8(body).map(|b| (b, link)).map_err(|_| "Réponse illisible.".into())
    }
}
