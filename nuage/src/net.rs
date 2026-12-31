//! La seule sortie vers les fournisseurs. Porte fermée, rien ne part.

use crate::catalog::Provider;
use crate::config::{CLOSED, Store};
use cscode::api::{Answer, STOPPED};
use serde_json::Value;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};

/// Adresse du fournisseur ; celle que l'utilisateur a donnée pour « Autre adresse ».
pub fn base(s: &Store, p: &Provider) -> Result<String, String> {
    let given = s.config().accounts.get(p.id).map(|a| a.url.trim().trim_end_matches('/').to_owned()).unwrap_or_default();
    if p.id == "perso" || cfg!(test) && !given.is_empty() {
        allowed(&given)?;
        return Ok(given);
    }
    Ok(p.url.to_owned())
}
/// HTTPS partout, sauf vers un programme de ce PC.
pub fn allowed(url: &str) -> Result<(), String> {
    let host = |r: &str| r.split(['/', '?']).next().unwrap_or("").to_owned();
    let bad = "L'adresse doit commencer par https:// et ne contenir ni nom d'utilisateur ni espace.";
    if url.contains(char::is_whitespace) || url.contains(char::is_control) {
        return Err(bad.into());
    }
    if let Some(r) = url.strip_prefix("https://") {
        return if host(r).is_empty() || host(r).contains('@') { Err(bad.into()) } else { Ok(()) };
    }
    let h = url.strip_prefix("http://").map(host).unwrap_or_default();
    let name = h.rsplit_once(':').map_or(h.as_str(), |x| if x.1.bytes().all(|b| b.is_ascii_digit()) { x.0 } else { &h });
    if ["127.0.0.1", "localhost", "[::1]"].contains(&name) { Ok(()) } else { Err(bad.into()) }
}
fn host(url: &str) -> &str {
    url.split("://").nth(1).unwrap_or("").split(['/', '?']).next().unwrap_or("")
}

/// Adresses où la clé d'un fournisseur a le droit d'aller, en plus de la sienne.
const ALSO: [(&str, &str); 3] = [("fal", "api.fal.ai"), ("fal", "queue.fal.run"), ("kie", "kieai.redpandaai.co")];

pub fn head(p: &Provider, key: &str) -> Vec<(String, String)> {
    let mut h = vec![("Accept".into(), "application/json".into()), ("User-Agent".into(), "Mozilla/5.0".into())];
    h.extend(match p.id {
        "claude" => vec![("x-api-key".into(), key.into()), ("anthropic-version".into(), "2023-06-01".into())],
        "fal" => vec![
            ("Authorization".into(), format!("Key {key}")),
            // Ne pas garder la demande ; effacer le résultat au bout d'une heure.
            ("X-Fal-Store-IO".into(), "0".into()),
            ("X-Fal-Object-Lifecycle-Preference".into(), "{\"expiration_duration_seconds\": 3600}".into()),
        ],
        _ => vec![("Authorization".to_owned(), format!("Bearer {key}"))],
    });
    h
}

/// Une demande, avec la clé. `path` : suite de l'adresse du fournisseur, ou adresse entière donnée par lui.
pub fn call(s: &Store, p: &Provider, method: &str, path: &str, body: Option<&Value>, wait: Duration, stop: &Arc<AtomicBool>) -> Result<Answer, String> {
    let key = s.key(p.id)?;
    let base = base(s, p)?;
    let url = if path.contains("://") { path.to_owned() } else { format!("{base}{path}") };
    allowed(&url)?;
    if host(&url) != host(&base) && !ALSO.iter().any(|a| a.0 == p.id && a.1 == host(&url)) {
        return Err(format!("{} a répondu avec une adresse inattendue. Rien n'a été envoyé.", p.name));
    }
    let mut h = head(p, &key);
    let bytes = body.map(|b| serde_json::to_vec(b).unwrap_or_default());
    if bytes.is_some() {
        h.push(("Content-Type".into(), "application/json".into()));
    }
    let _guard = watch(s, stop);
    let r = cscode::api::send(method, &url, &h, bytes.as_deref(), wait, stop);
    // Ce que dit le système d'une panne ne doit pas répéter la clé.
    r.map_err(|e| if !s.config().open { CLOSED.into() } else if e == STOPPED || stop.load(Relaxed) { STOPPED.into() } else { format!("{} est injoignable : {}", p.name, e.replace(&key, "…")) })
}

/// Coupe la demande en cours si l'utilisateur ferme la porte.
pub struct Watch(Arc<AtomicBool>);
impl Drop for Watch {
    fn drop(&mut self) {
        self.0.store(true, Relaxed);
    }
}
pub fn watch(s: &Store, stop: &Arc<AtomicBool>) -> Watch {
    let done = Arc::new(AtomicBool::new(false));
    let (s, stop, d) = (s.clone(), stop.clone(), done.clone());
    std::thread::spawn(move || {
        while !d.load(Relaxed) {
            if !s.config().open {
                return stop.store(true, Relaxed);
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    });
    Watch(done)
}
/// Attend sans devenir sourd à l'arrêt.
pub fn sleep(d: Duration, stop: &AtomicBool) -> Result<(), String> {
    let t = Instant::now();
    while t.elapsed() < d {
        if stop.load(Relaxed) {
            return Err(STOPPED.into());
        }
        std::thread::sleep(Duration::from_millis(50).min(d));
    }
    Ok(())
}

/// Vaut-il la peine de redemander, et dans combien de temps ?
pub fn again(a: &Answer, n: u32) -> Option<Duration> {
    if n >= 3 || !matches!(a.code, 408 | 409 | 429 | 500 | 502 | 503 | 504 | 529) {
        return None;
    }
    let asked = a.header("retry-after").trim().parse::<f64>().ok().filter(|t| *t >= 0.0);
    match asked {
        Some(t) if t > 60.0 => None,
        Some(t) => Some(Duration::from_secs_f64(t.max(0.2))),
        None => Some(Duration::from_millis(1000 << n)),
    }
}

/// Une demande dont la réponse est un JSON, redemandée si le service est débordé.
pub fn json(s: &Store, p: &Provider, method: &str, path: &str, body: Option<&Value>, wait: Duration, stop: &Arc<AtomicBool>) -> Result<Value, String> {
    let mut n = 0;
    loop {
        let a = call(s, p, method, path, body, wait, stop)?;
        // Une création envoyée deux fois serait payée deux fois : seul un refus net se redemande.
        if let Some(t) = again(&a, n).filter(|_| method == "GET" || a.code == 429 || a.code == 503) {
            sleep(t, stop)?;
            n += 1;
            continue;
        }
        let code = a.code;
        let b = a.all(200 << 20)?;
        let v: Value = serde_json::from_slice(&b).unwrap_or(Value::Null);
        // kie.ai répond 200 et met l'erreur dans la réponse.
        let inner = if p.id == "kie" { v["code"].as_u64().unwrap_or(200) as u16 } else { 200 };
        if !(200..300).contains(&code) || inner != 200 {
            return Err(explain(p, if inner != 200 { inner } else { code }, &String::from_utf8_lossy(&b)));
        }
        return if v.is_null() && !b.is_empty() { Err(format!("Réponse illisible de {}.", p.name)) } else { Ok(v) };
    }
}

/// Ce que dit le fournisseur, dans la forme qu'il a choisie.
pub fn said(body: &str) -> String {
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let v = if v.is_array() { v[0].clone() } else { v };
    let deep = ["/error/metadata/raw", "/error/message", "/message", "/msg", "/error", "/detail/0/msg", "/detail", "/details"].iter().find_map(|k| v.pointer(k)?.as_str().filter(|s| !s.is_empty()).map(str::to_owned));
    let t = deep.unwrap_or_else(|| if v.is_null() && !body.trim_start().starts_with('<') { body.to_owned() } else { String::new() });
    t.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(400).collect()
}
/// Une erreur en clair.
pub fn explain(p: &Provider, code: u16, body: &str) -> String {
    let t = said(body);
    let n = p.name;
    let l = t.to_lowercase();
    let head = match code {
        401 => format!("{n} refuse la clé. Vérifie-la dans Réglages, Modèles en ligne."),
        402 => format!("Il n'y a plus de crédit sur ton compte {n}."),
        _ if l.contains("insufficient") && (l.contains("balance") || l.contains("quota") || l.contains("credit")) || l.contains("credit balance is too low") || l.contains("exceeded your current quota") => format!("Il n'y a plus de crédit sur ton compte {n}."),
        403 => format!("{n} n'autorise pas cette demande avec ta clé."),
        404 if l.contains("data policy") || l.contains("endpoints found") => "Aucun hébergeur de ce modèle ne promet de ne rien garder. Choisis un autre modèle, ou retire cette exigence dans les réglages d'OpenRouter.".into(),
        404 => format!("{n} ne connaît pas ce modèle ou cette adresse."),
        413 => format!("La demande est trop longue pour {n}."),
        429 => format!("{n} reçoit trop de demandes de ta part. Réessaie dans un moment."),
        500..=599 => format!("{n} a un problème en ce moment. Réessaie plus tard."),
        _ => format!("{n} a refusé la demande ({code})."),
    };
    if t.is_empty() { head } else { format!("{head} Il dit : « {t} »") }
}

/// Télécharge un résultat, sans la clé.
pub fn download(s: &Store, url: &str, most: u64, stop: &Arc<AtomicBool>) -> Result<(Vec<u8>, String), String> {
    let mut url = url.to_owned();
    for _ in 0..5 {
        if !s.config().open {
            return Err(CLOSED.into());
        }
        if !url.starts_with("https://") && !cfg!(test) {
            return Err("Le résultat est à une adresse non protégée : il n'a pas été téléchargé.".into());
        }
        let a = cscode::api::send("GET", &url, &[("User-Agent".into(), "Mozilla/5.0".into())], None, Duration::from_secs(120), stop)?;
        match a.code {
            200 => {
                let kind = a.header("content-type").split(';').next().unwrap_or("").trim().to_lowercase();
                let b = a.all(most + 1)?;
                return if b.len() as u64 > most { Err("Le résultat est trop gros.".into()) } else { Ok((b, kind)) };
            }
            301 | 302 | 303 | 307 | 308 => {
                let to = a.header("location");
                url = if to.starts_with('/') { format!("{}://{}{to}", url.split("://").next().unwrap_or("https"), host(&url)) } else { to.to_owned() };
            }
            c => return Err(format!("Le résultat n'a pas pu être téléchargé ({c}).")),
        }
    }
    Err("Le résultat n'a pas pu être téléchargé : trop de renvois.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_safe_addresses() {
        for u in ["https://api.x.ai/v1", "http://127.0.0.1:1234/v1", "http://localhost/v1", "http://[::1]:80"] {
            assert!(allowed(u).is_ok(), "{u}");
        }
        for u in ["http://api.x.ai", "http://127.0.0.1.evil.com", "http://127.0.0.1@evil.com", "https://moi:mdp@x.fr", "ftp://x", "", "https://", "https://a b", "http://localhost:80@evil.com/"] {
            assert!(allowed(u).is_err(), "{u}");
        }
    }

    #[test]
    fn errors_in_plain_words() {
        let p = crate::catalog::provider("deepseek").unwrap();
        assert!(explain(p, 401, "{\"error\":{\"message\":\"bad key\"}}").ends_with("Il dit : « bad key »"));
        assert!(explain(p, 429, "{\"error\":{\"message\":\"You exceeded your current quota\"}}").contains("plus de crédit"));
        assert_eq!(said("<html>502</html>"), "");
        assert_eq!(said("[{\"error\":{\"message\":\"x\"}}]"), "x");
    }
}
