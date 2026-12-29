//! Passerelles macOS : lancer un programme, demander une autorisation, télécharger en HTTPS.
//!
//! Le nom du module reste `win` côté code, car il est utilisé par tout le programme ; cette version
//! remplace simplement les appels Windows par leurs équivalents macOS.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use sha2::{Digest, Sha256};

/// Processus lancé, dont on peut attendre la fin (interface commune avec Windows).
#[allow(dead_code)]
pub struct Child(std::process::Child);
#[allow(dead_code)]
impl Child {
    pub fn wait(mut self) -> i32 {
        self.0.wait().ok().and_then(|s| s.code()).unwrap_or(-1)
    }
}

fn split_args(args: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote = None;
    for c in args.chars() {
        match (quote, c) {
            (Some('"'), '"') => quote = None,
            (Some('\''), '\'') => quote = None,
            (None, '"' | '\'') => quote = Some(c),
            (None, c) if c.is_whitespace() => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Ouvre un programme, une application, un document ou une adresse comme un double-clic.
pub fn open(file: &str, args: &str, _admin: bool) -> Result<Option<Child>, String> {
    let p = Path::new(file);
    // Un paquet d'application : `open -a` gère le lancement comme Finder.
    if p.is_dir() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("app")) {
        let mut c = Command::new("/usr/bin/open");
        c.arg("-a").arg(p);
        if !args.trim().is_empty() {
            c.arg("--args").args(split_args(args));
        }
        c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        c.spawn().map_err(|e| e.to_string())?;
        return Ok(None);
    }
    // Un exécutable ordinaire : on le lance directement pour pouvoir attendre sa fin.
    if p.is_file() {
        use std::os::unix::fs::PermissionsExt;
        let executable = p.metadata().is_ok_and(|m| m.permissions().mode() & 0o111 != 0);
        if executable {
            let mut c = Command::new(p);
            c.args(split_args(args));
            let child = c.spawn().map_err(|e| e.to_string())?;
            return Ok(Some(Child(child)));
        }
    }
    // Document, dossier ou adresse : le système choisit le programme.
    let mut c = Command::new("/usr/bin/open");
    if !args.trim().is_empty() {
        c.arg("-a").arg(file).arg("--args").args(split_args(args));
    } else {
        c.arg(file);
    }
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    c.spawn().map_err(|e| e.to_string())?;
    Ok(None)
}

/// Guillemets simples pour un shell POSIX.
fn sh(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Relance configmam avec les droits administrateur pour une seule tâche, et rend son code de sortie.
pub fn elevated(args: &str) -> Result<u32, String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let home = home();
    // Le code de sortie est transmis dans la sortie, car `do shell script` s'arrête sur tout code non nul.
    let cmd = format!(
        "HOME={} {} {}; rc=$?; printf 'CONFIGMAM_RC=%s' \"$rc\"",
        sh(&home.to_string_lossy()),
        sh(&me.to_string_lossy()),
        args
    );
    let escaped = cmd.replace('\\', "\\\\").replace('"', "\\\"");
    let script = format!("do shell script \"{escaped}\" with administrator privileges");
    let out = Command::new("/usr/bin/osascript").arg("-e").arg(script).output().map_err(|e| {
        format!("macOS n'a pas pu demander l'autorisation : {e}")
    })?;
    if !out.status.success() {
        let e = String::from_utf8_lossy(&out.stderr);
        let e = e.trim();
        return Err(if e.contains("User canceled") || e.contains("annulé") { "Autorisation annulée.".into() } else { format!("Demande d'autorisation refusée. {e}") });
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let code = text.rsplit("CONFIGMAM_RC=").next().and_then(|s| s.trim().parse().ok()).unwrap_or(0);
    Ok(code)
}

/// Commande sans fenêtre de console (macOS n'en ouvre pas pour un programme lancé par une application).
pub fn hidden(program: impl Into<PathBuf>) -> Command {
    Command::new(program.into())
}

/// Attend la fin d'un autre processus.
pub fn wait_exit(pid: u32) {
    let pid = pid as i32;
    while unsafe { libc::kill(pid, 0) } == 0 {
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Dossier du compte.
pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
}

/// Dossier des réglages de configmam.
pub fn app_data() -> PathBuf {
    home().join("Library/Application Support/configmam")
}

/// Montre un fichier ou un dossier dans le Finder.
pub fn reveal(p: &Path) {
    let mut c = Command::new("/usr/bin/open");
    c.arg("-R").arg(p);
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let _ = c.spawn();
}

const MAX_BODY: usize = 24 << 20;

enum FetchError {
    /// Le site a répondu, avec un code d'erreur.
    Status(u16),
    /// Pas de réponse : réseau, certificat, DNS.
    Net(String),
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(8))
        .timeout_read(Duration::from_secs(15))
        .timeout_write(Duration::from_secs(15))
        .redirects(10)
        .user_agent("configmam")
        .build()
}

/// GET en HTTPS : le client lit les certificats du système et suit les redirections.
fn request(host: &str, path: &str, range: Option<&str>) -> Result<ureq::Response, FetchError> {
    let url = format!("https://{host}{path}");
    let mut r = agent().get(&url);
    if let Some(range) = range {
        r = r.set("Range", range);
    }
    match r.call() {
        Ok(resp) => Ok(resp),
        Err(ureq::Error::Status(code, _)) => Err(FetchError::Status(code)),
        Err(ureq::Error::Transport(e)) => Err(FetchError::Net(e.to_string())),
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
    let resp = match request(host, path, None) {
        Ok(r) => r,
        Err(FetchError::Status(s)) => return Err(status_error(&s.to_string())),
        Err(FetchError::Net(_)) => return Err("Pas de connexion à Internet, ou site injoignable.".into()),
    };
    let status = resp.status().to_string();
    if status != "200" {
        return Err(status_error(&status));
    }
    let link = resp.header("Link").map(str::to_owned);
    let mut body = Vec::new();
    resp.into_reader().take(MAX_BODY as u64 + 1).read_to_end(&mut body).map_err(|_| "La connexion a été coupée.".to_owned())?;
    if body.len() > MAX_BODY {
        return Err("Réponse trop volumineuse.".into());
    }
    String::from_utf8(body).map(|b| (b, link)).map_err(|_| "Réponse illisible.".into())
}

/// Empreinte SHA-256.
pub struct Sha(Sha256);
impl Sha {
    pub fn new() -> Option<Sha> {
        Some(Sha(Sha256::new()))
    }
    pub fn add(&mut self, b: &[u8]) {
        self.0.update(b);
    }
    pub fn end(self) -> String {
        self.0.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }
}

/// Remplit `b` de hasard, tiré par macOS pour les secrets. Faux s'il refuse.
pub fn random(b: &mut [u8]) -> bool {
    use std::io::Read;
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(b)).is_ok()
}

/// Télécharge vers `to`, en reprenant un téléchargement interrompu. Le fichier n'apparaît sous son nom
/// qu'une fois complet et, si `sha` est connue, vérifié. `step` reçoit (reçu, total) et rend faux pour arrêter.
pub fn download(url: &str, to: &Path, sha: Option<&str>, step: &mut dyn FnMut(u64, u64) -> bool) -> Result<(), String> {
    use std::io::{Read, Seek, SeekFrom, Write};
    let (host, path) = url.strip_prefix("https://").and_then(|u| u.split_once('/')).ok_or("Adresse invalide.")?;
    let mut part = to.as_os_str().to_owned();
    part.push(".partiel");
    let part = PathBuf::from(part);
    let disk = |e: std::io::Error| format!("Écriture impossible : {e}");
    let mut f = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&part).map_err(disk)?;
    let mut hash = Sha::new().ok_or("Le calcul d'empreinte a échoué.")?;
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
        let range = (done > 0).then(|| format!("bytes={done}-"));
        let r = match request(host, &format!("/{path}"), range.as_deref()) {
            Ok(r) => r,
            Err(FetchError::Status(416)) => break, // déjà complet
            Err(FetchError::Status(s)) => return Err(status_error(&s.to_string())),
            Err(FetchError::Net(e)) if tries >= 8 => return Err(format!("Pas de connexion à Internet, ou site injoignable. {e}")),
            Err(FetchError::Net(_)) => {
                tries += 1;
                for _ in 0..20 {
                    std::thread::sleep(Duration::from_millis(200));
                    if !step(done, total) {
                        return Err(STOPPED.into());
                    }
                }
                continue;
            }
        };
        let len: u64 = r.header("Content-Length").and_then(|v| v.trim().parse().ok()).unwrap_or(0);
        match r.status() {
            206 => {}
            200 => {
                // le site ne reprend pas : on recommence du début
                f.set_len(0).and_then(|()| f.seek(SeekFrom::Start(0))).map_err(disk)?;
                hash = Sha::new().ok_or("Le calcul d'empreinte a échoué.")?;
                done = 0;
            }
            416 => break, // déjà complet
            s => return Err(status_error(&s.to_string())),
        }
        total = done + len;
        let mut reader = r.into_reader();
        loop {
            match reader.read(&mut buf) {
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
                Err(e) => return Err(e.to_string()),
            }
        }
        if len == 0 || done >= total {
            break;
        }
        tries += 1;
        if tries > 8 {
            return Err("La connexion a été coupée.".into());
        }
        std::thread::sleep(Duration::from_millis(200));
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
        let range = format!("bytes={at}-{}", end - 1);
        let e = match request(host, &format!("/{path}"), Some(&range)) {
            Ok(r) => match r.status() {
                206 => {
                    let mut reader = r.into_reader();
                    let err: String;
                    loop {
                        match reader.read(&mut buf) {
                            Ok(0) => {
                                err = "La connexion a été coupée.".to_owned();
                                break;
                            }
                            Ok(n) => {
                                let n = n.min((end - at) as usize);
                                sink(&buf[..n])?;
                                at += n as u64;
                                tries = 0;
                                if at == end {
                                    return Ok(());
                                }
                            }
                            Err(e) => {
                                err = e.to_string();
                                break;
                            }
                        }
                    }
                    err
                }
                429 | 500 | 502 | 503 | 504 => status_error(&r.status().to_string()),
                200 => "Ce site n'envoie pas les fichiers par morceaux.".into(),
                s => status_error(&s.to_string()),
            },
            Err(FetchError::Status(416)) => break,
            Err(FetchError::Status(s)) => status_error(&s.to_string()),
            Err(FetchError::Net(e)) => e,
        };
        tries += 1;
        if tries > 12 {
            return Err(e);
        }
        for _ in 0..tries * 5 {
            std::thread::sleep(Duration::from_millis(200));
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

    #[test]
    fn splits_quoted_arguments() {
        assert_eq!(split_args(r#"-a "deux mots" 'trois'"#), ["-a", "deux mots", "trois"]);
    }
}
