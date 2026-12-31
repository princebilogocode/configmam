//! Ce que ce PC sait de son propriétaire, pour le cacher. Rien de tout cela ne sort d'ici.

use crate::mask::Own;
use std::process::Command;
use std::sync::OnceLock;

pub fn base64(b: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            s.push(if i <= c.len() { T[(n >> (18 - 6 * i)) as usize & 63] as char } else { '=' });
        }
    }
    s
}
pub fn unbase64(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut n, mut bits) = (0u32, 0);
    for c in s.bytes().filter(|c| !c.is_ascii_whitespace() && *c != b'=') {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        };
        n = n << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((n >> bits) as u8);
            n &= (1 << bits) - 1;
        }
    }
    Some(out)
}

fn said(program: &str, args: &[&str]) -> String {
    let mut c = Command::new(program);
    c.args(args).stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000); // sans fenêtre
    c.output().ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned()).unwrap_or_default()
}

#[cfg(windows)]
fn system(o: &mut Own) {
    use windows_registry::{CURRENT_USER, LOCAL_MACHINE};
    o.machine = std::env::var("COMPUTERNAME").unwrap_or_default();
    if let Ok(k) = LOCAL_MACHINE.open("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion")
        && let Ok(v) = k.get_string("RegisteredOwner")
    {
        o.names.push(v);
    }
    if let Ok(k) = LOCAL_MACHINE.open("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Authentication\\LogonUI")
        && let Ok(v) = k.get_string("LastLoggedOnDisplayName")
    {
        o.names.push(v);
    }
    // Compte Microsoft : ses clés portent l'adresse e-mail.
    if let Ok(k) = CURRENT_USER.open("Software\\Microsoft\\IdentityCRL\\UserExtendedProperties")
        && let Ok(list) = k.keys()
    {
        o.emails.extend(list);
    }
}
#[cfg(target_os = "macos")]
fn system(o: &mut Own) {
    o.machine = said("scutil", &["--get", "ComputerName"]);
    o.names.push(said("id", &["-F"]));
}
#[cfg(not(any(windows, target_os = "macos")))]
fn system(_: &mut Own) {}

/// Noms de comptes qui ne désignent personne.
const COMMON: [&str; 16] = ["user", "users", "admin", "administrator", "administrateur", "utilisateur", "owner", "propriétaire", "pc", "windows", "windows user", "utilisateur windows", "test", "guest", "root", "home"];

fn tidy(mut o: Own) -> Own {
    let fine = |v: &mut Vec<String>| {
        v.iter_mut().for_each(|s| *s = s.trim().to_owned());
        v.retain(|s| s.chars().count() > 2 && !COMMON.contains(&s.to_lowercase().as_str()));
        v.sort();
        v.dedup();
    };
    // Une adresse donnée à la place d'un nom en est une.
    let (mails, names): (Vec<_>, Vec<_>) = o.names.drain(..).partition(|n| n.contains('@'));
    o.names = names;
    o.emails.extend(mails);
    o.emails.retain(|e| e.contains('@') && e.contains('.'));
    fine(&mut o.names);
    fine(&mut o.emails);
    fine(&mut o.users);
    o
}

/// Lu une fois : ces valeurs ne changent pas pendant une session.
pub fn own() -> &'static Own {
    static OWN: OnceLock<Own> = OnceLock::new();
    OWN.get_or_init(|| {
        let mut o = Own::default();
        o.users.extend(["USERNAME", "USER"].iter().filter_map(|k| std::env::var(k).ok()));
        // Le dossier personnel garde souvent un ancien nom.
        if let Some(h) = std::env::var_os("USERPROFILE").or(std::env::var_os("HOME")) {
            o.users.extend(std::path::Path::new(&h).file_name().map(|n| n.to_string_lossy().into_owned()));
        }
        system(&mut o);
        o.names.push(said("git", &["config", "--global", "user.name"]));
        o.emails.push(said("git", &["config", "--global", "user.email"]));
        tidy(o)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_both_ways() {
        for s in ["", "a", "ab", "abc", "abcd", "é\0\u{ff}"] {
            assert_eq!(unbase64(&base64(s.as_bytes())).unwrap(), s.as_bytes());
        }
        assert!(unbase64("a$b").is_none());
    }

    #[test]
    fn sorts_what_it_finds() {
        let o = tidy(Own { users: vec!["User".into(), "karl".into(), "karl".into()], names: vec!["karl@x.fr".into(), " Karl Marx ".into(), "Utilisateur Windows".into(), "".into()], emails: vec!["pas une adresse".into()], ..Default::default() });
        assert_eq!((o.users, o.names, o.emails), (vec!["karl".to_owned()], vec!["Karl Marx".to_owned()], vec!["karl@x.fr".to_owned()]));
    }
}
