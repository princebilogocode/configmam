//! Connexion par navigateur aux serveurs MCP qui la demandent : OAuth 2.1, avec PKCE et inscription automatique.
//!
//! Le jeton est gardé avec l'adresse du serveur et n'est envoyé qu'à cette adresse.

use crate::api::{self, Answer};
use crate::perm::host;
use crate::tools::{base64, percent};
use crate::{conf, style};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Ce que répond un serveur où il faut se connecter.
pub const NEEDED: &str = "ce serveur demande de se connecter";
const WAIT: Duration = Duration::from_secs(30);

/// L'en-tête `WWW-Authenticate` : adresse des informations, droits demandés.
#[derive(Clone, Default, Debug, PartialEq)]
pub struct Hint {
    pub about: String,
    pub scope: String,
}
impl Hint {
    pub fn of(head: &str) -> Hint {
        let get = |k: &str| {
            let low = head.to_ascii_lowercase();
            let i = low.match_indices(k).find(|(i, _)| *i == 0 || low[..*i].ends_with([' ', ','])).map(|(i, _)| i + k.len());
            let v = &head[i?..];
            Some(match v.strip_prefix('"') {
                Some(v) => v.split('"').next().unwrap_or(""),
                None => v.split([',', ' ']).next().unwrap_or(""),
            }.to_owned())
        };
        Hint { about: get("resource_metadata=").unwrap_or_default(), scope: get("scope=").unwrap_or_default() }
    }
}

pub fn random() -> Result<String, String> {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).map_err(|e| e.to_string())?;
    Ok(url64(&b))
}
fn url64(b: &[u8]) -> String {
    base64(b).trim_end_matches('=').replace('+', "-").replace('/', "_")
}
fn now() -> u64 {
    std::time::UNIX_EPOCH.elapsed().map_or(0, |d| d.as_secs())
}
fn form(l: &[(&str, &str)]) -> String {
    l.iter().filter(|x| !x.1.is_empty()).map(|(k, v)| format!("{k}={}", escape(v))).collect::<Vec<_>>().join("&")
}
fn escape(t: &str) -> String {
    t.bytes().map(|c| if c.is_ascii_alphanumeric() || b"-._~".contains(&c) { (c as char).to_string() } else { format!("%{c:02X}") }).collect()
}
fn plain(t: &str) -> String {
    percent(&t.replace('+', " "))
}
fn here(url: &str) -> bool {
    url.starts_with("http://") && matches!(host(url).as_str(), "localhost" | "127.0.0.1" | "[::1]")
}
/// Une adresse donnée par un serveur : chiffrée, ou sur ce PC si le serveur y est aussi. Rien d'autre ne sera ouvert.
fn safe(url: &str, server: &str) -> Result<String, String> {
    let clear = url.bytes().all(|c| c.is_ascii_graphic() && !matches!(c, b'"' | b'\'' | b'<' | b'>' | b'\\' | b'`' | b'^' | b'|'));
    let whole = !host(url).is_empty() && !url.split('/').nth(2).unwrap_or("").contains('@');
    if clear && whole && (url.starts_with("https://") || here(url) && here(server)) { Ok(url.into()) } else { Err(format!("adresse de connexion refusée : {}", style::exact(&url.chars().take(120).collect::<String>()))) }
}
/// `https://hôte:port` et le chemin, sans « / » final.
fn parts(url: &str) -> (&str, &str) {
    let i = url.find("://").map_or(0, |i| i + 3);
    let e = url[i..].find(['/', '?', '#']).map_or(url.len(), |x| i + x);
    (&url[..e], url[e..].split(['?', '#']).next().unwrap_or("").trim_end_matches('/'))
}
fn read(url: &str, server: &str, stop: &Arc<AtomicBool>) -> Result<Option<Value>, String> {
    let mut url = safe(url, server)?;
    for _ in 0..4 {
        let a: Answer = api::send("GET", &url, &[("Accept".into(), "application/json".into()), ("MCP-Protocol-Version".into(), crate::mcp::VERSION.into())], None, WAIT, stop)?;
        match a.code {
            200 => return Ok(serde_json::from_slice(&a.all(1 << 20)?).ok().filter(Value::is_object)),
            301 | 302 | 307 | 308 => {
                let to = a.header("location").to_owned();
                url = safe(&if to.starts_with('/') && !to.starts_with("//") { parts(&url).0.to_owned() + &to } else { to }, server)?;
            }
            _ => return Ok(None),
        }
    }
    Ok(None)
}

/// Où et comment se connecter à un serveur.
#[derive(Debug, Clone)]
struct Way {
    issuer: String,
    /// Le serveur l'a déclaré lui-même : il devra se nommer au retour s'il le peut.
    names: bool,
    authorize: String,
    token: String,
    register: String,
    revoke: String,
    methods: Vec<String>,
    scope: String,
    resource: String,
}
fn find(server: &str, conf: &Value, hint: &Hint, stop: &Arc<AtomicBool>) -> Result<Way, String> {
    let (root, path) = parts(server);
    let mut about = None;
    let given = (!hint.about.is_empty()).then(|| hint.about.clone());
    let known = [format!("{root}/.well-known/oauth-protected-resource{path}"), format!("{root}/.well-known/oauth-protected-resource")];
    for u in given.into_iter().chain(known) {
        about = read(&u, server, stop)?;
        if about.is_some() {
            break;
        }
    }
    let about = about.unwrap_or_default();
    let mut resource = server.split('#').next().unwrap_or(server).to_owned();
    if let Some(r) = about["resource"].as_str() {
        // Un serveur ne peut demander un jeton que pour lui-même.
        let (a, b) = (parts(r), parts(server));
        if !a.0.eq_ignore_ascii_case(b.0) || !(b.1 == a.1 || b.1.starts_with(&format!("{}/", a.1))) {
            return Err(format!("ce serveur se présente sous une autre adresse : {}", style::exact(r)));
        }
        resource = r.into();
    }
    let texts = |v: &Value| v.as_array().into_iter().flatten().filter_map(|x| x.as_str().map(str::to_owned)).collect::<Vec<_>>();
    let issuer = texts(&about["authorization_servers"]).into_iter().next().unwrap_or_else(|| root.to_owned());
    let (r, p) = parts(&issuer);
    let own = conf["oauth"]["authServerMetadataUrl"].as_str().map(str::to_owned);
    let mut meta = None;
    for u in own.into_iter().chain([format!("{r}/.well-known/oauth-authorization-server{p}"), format!("{r}/.well-known/openid-configuration{p}"), format!("{r}{p}/.well-known/openid-configuration")]) {
        meta = read(&u, server, stop)?;
        if meta.is_some() {
            break;
        }
    }
    let names = meta.is_some();
    let m = meta.unwrap_or_else(|| json!({"issuer": issuer, "authorization_endpoint": format!("{r}/authorize"), "token_endpoint": format!("{r}/token"), "registration_endpoint": format!("{r}/register")}));
    let t = |k: &str| m[k].as_str().unwrap_or("").to_owned();
    if conf["oauth"]["authServerMetadataUrl"].is_null() && t("issuer").trim_end_matches('/') != issuer.trim_end_matches('/') {
        return Err(format!("le service de connexion se présente sous un autre nom : {}", style::exact(&t("issuer"))));
    }
    if m["code_challenge_methods_supported"].is_array() && !texts(&m["code_challenge_methods_supported"]).iter().any(|x| x == "S256") {
        return Err("le service de connexion n'accepte pas la protection PKCE".into());
    }
    let mut scope = [conf["oauth"]["scopes"].as_str().unwrap_or("").to_owned(), hint.scope.clone(), texts(&about["scopes_supported"]).join(" ")].into_iter().find(|s| !s.is_empty()).unwrap_or_default();
    // Sans ce droit, certains services redemandent de se connecter toutes les heures.
    if !scope.is_empty() && !scope.split(' ').any(|s| s == "offline_access") && texts(&m["scopes_supported"]).iter().any(|s| s == "offline_access") {
        scope += " offline_access";
    }
    let opt = |k: &str| if t(k).is_empty() { Ok(String::new()) } else { safe(&t(k), server) };
    Ok(Way { issuer: t("issuer"), names: names && m["authorization_response_iss_parameter_supported"] == true, authorize: safe(&t("authorization_endpoint"), server)?, token: safe(&t("token_endpoint"), server)?, register: opt("registration_endpoint")?, revoke: opt("revocation_endpoint")?, methods: texts(&m["token_endpoint_auth_methods_supported"]), scope, resource })
}

/// Demande un jeton ; le secret du client part comme le service l'attend.
fn ask(token: &str, client: &Value, l: &[(&str, &str)], stop: &Arc<AtomicBool>) -> Result<Value, (bool, String)> {
    let t = |k: &str| client[k].as_str().unwrap_or("");
    let mut h = vec![("Content-Type".to_owned(), "application/x-www-form-urlencoded".to_owned()), ("Accept".into(), "application/json".into())];
    let mut l = l.to_vec();
    if t("method") == "client_secret_basic" && !t("secret").is_empty() {
        h.push(("Authorization".into(), format!("Basic {}", base64(format!("{}:{}", escape(t("id")), escape(t("secret"))).as_bytes()))));
    } else {
        l.extend([("client_id", t("id")), ("client_secret", t("secret"))]);
    }
    let a = api::send("POST", token, &h, Some(form(&l).as_bytes()), WAIT, stop).map_err(|e| (false, e))?;
    let code = a.code;
    let v: Value = a.all(1 << 20).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    if code == 200 && v["access_token"].as_str().is_some_and(|t| !t.is_empty() && t.bytes().all(|c| c.is_ascii_graphic())) {
        return Ok(v);
    }
    let why = v["error_description"].as_str().or(v["error"].as_str()).map_or(format!("erreur {code}"), |e| style::clean(e).chars().take(200).collect());
    Err((v["error"] == "invalid_grant" || v["error"] == "invalid_client", why))
}
fn keep(url: &str, v: &Value, old: &str) {
    let ends = v["expires_in"].as_u64().or(v["expires_in"].as_str().and_then(|x| x.parse().ok())).map(|s| now() + s);
    conf::keep_secret(|s| {
        let e = &mut s[url];
        e["token"] = v["access_token"].clone();
        e["refresh"] = v["refresh_token"].as_str().unwrap_or(old).into();
        e["ends"] = ends.into();
        if v["scope"].is_string() {
            e["scope"] = v["scope"].clone();
        }
    });
}
/// Le jeton de ce serveur, renouvelé s'il arrive à sa fin. `bad` : celui que le serveur vient de refuser.
pub fn token(url: &str, bad: Option<&str>, stop: &Arc<AtomicBool>) -> Option<String> {
    let read = || conf::secrets()[url].clone();
    let good = |e: &Value| e["token"].as_str().filter(|t| !t.is_empty() && Some(*t) != bad && e["ends"].as_u64().is_none_or(|x| x > now() + 30)).map(str::to_owned);
    let e = read();
    if let Some(t) = good(&e) {
        return Some(t);
    }
    // Un seul renouvellement à la fois : beaucoup de services n'acceptent l'ancien jeton qu'une fois.
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let e = read();
    if let Some(t) = good(&e) {
        return Some(t);
    }
    let old = e["refresh"].as_str().filter(|t| !t.is_empty())?;
    match ask(e["endpoint"].as_str()?, &e["client"], &[("grant_type", "refresh_token"), ("refresh_token", old), ("resource", e["resource"].as_str().unwrap_or(""))], stop) {
        Ok(v) => {
            keep(url, &v, old);
            v["access_token"].as_str().map(str::to_owned)
        }
        Err((over, _)) => {
            // Une autre fenêtre l'a peut-être renouvelé entre-temps.
            let e = read();
            if e["refresh"] != *old {
                return good(&e);
            }
            if over {
                conf::keep_secret(|s| (s[url]["token"], s[url]["refresh"]) = ("".into(), "".into()));
            }
            None
        }
    }
}
pub fn known(url: &str) -> bool {
    conf::secrets()[url]["token"].as_str().is_some_and(|t| !t.is_empty())
}
/// Oublie le jeton, et prévient le service s'il sait l'annuler.
pub fn logout(url: &str) -> Option<std::thread::JoinHandle<()>> {
    let e = conf::secrets()[url].clone();
    conf::keep_secret(|s| {
        // Le secret donné avec --client-secret appartient au réglage du serveur, pas à la connexion.
        let own = s[url]["client_secret"].clone();
        if let Some(o) = s.as_object_mut() {
            o.shift_remove(url);
        }
        if own.is_string() {
            s[url] = json!({"client_secret": own});
        }
    });
    e["revoke"].as_str().is_some_and(|r| !r.is_empty()).then(|| {
        std::thread::spawn(move || {
            let t = |k: &str| e[k].as_str().unwrap_or("").to_owned();
            for k in ["refresh", "token"] {
                if !t(k).is_empty() {
                    let c = |k: &str| e["client"][k].as_str().unwrap_or("").to_owned();
                    let body = form(&[("token", &t(k)), ("client_id", &c("id")), ("client_secret", &c("secret"))]);
                    let _ = api::send("POST", &t("revoke"), &[("Content-Type".into(), "application/x-www-form-urlencoded".into())], Some(body.as_bytes()), WAIT, &Arc::default());
                }
            }
        })
    })
}

/// Ouvre une adresse déjà vérifiée par `safe` dans le navigateur, sans passer par un shell.
fn browse(url: &str) {
    use std::process::{Command, Stdio};
    let mut c = if cfg!(windows) {
        let mut c = Command::new("rundll32.exe");
        c.arg("url.dll,FileProtocolHandler");
        c
    } else {
        Command::new(if cfg!(target_os = "macos") { "open" } else { "xdg-open" })
    };
    let _ = c.arg(url).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
}
fn page(title: &str, text: &str) -> String {
    let b = format!("<!doctype html><html lang=\"fr\"><meta charset=\"utf-8\"><title>{title}</title><body style=\"font:18px system-ui;max-width:32em;margin:20vh auto;padding:0 1em\"><h1 style=\"font-size:1.5em\">{title}</h1><p>{text}</p>");
    format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{b}", b.len())
}
/// Attend le retour du navigateur. Tout ce qui ne porte pas `state` est ignoré : une autre page ne peut ni répondre ni faire échouer.
/// `typed` : l'adresse de retour recopiée à la main, quand le navigateur est sur un autre appareil.
fn back(l: &[TcpListener], state: &str, way: &Way, stop: &Arc<AtomicBool>, typed: &dyn Fn() -> Option<String>) -> Result<String, String> {
    let t = Instant::now();
    let read = |q: &str| -> Option<Result<String, String>> {
        let get = |k: &str| q.split('&').filter_map(|p| p.split_once('=')).find(|p| p.0 == k).map(|p| plain(p.1)).unwrap_or_default();
        if get("state") != state {
            return None;
        }
        let iss = get("iss");
        Some(if if iss.is_empty() { way.names } else { iss != way.issuer } {
            Err("la réponse ne vient pas du service attendu".into())
        } else if !get("code").is_empty() {
            Ok(get("code"))
        } else {
            let e = [get("error_description"), get("error")].into_iter().find(|e| !e.is_empty()).unwrap_or("connexion refusée".into());
            Err(style::clean(&e).chars().take(200).collect())
        })
    };
    while t.elapsed() < Duration::from_secs(300) {
        if stop.load(Relaxed) {
            return Err(api::STOPPED.into());
        }
        if let Some(u) = typed() {
            return read(u.trim().split_once('?').map_or("", |x| x.1.split('#').next().unwrap_or(""))).unwrap_or(Err("cette adresse n'est pas celle du retour de cette connexion".into()));
        }
        let Some((mut s, _)) = l.iter().find_map(|l| l.accept().ok()) else {
            std::thread::sleep(Duration::from_millis(60));
            continue;
        };
        let _ = s.set_nonblocking(false);
        let _ = s.set_read_timeout(Some(Duration::from_millis(700)));
        let (mut b, mut n) = (vec![0u8; 16384], 0);
        while n < b.len() && !b[..n].windows(4).any(|w| w == b"\r\n\r\n") {
            match s.read(&mut b[n..]) {
                Ok(x) if x > 0 => n += x,
                _ => break,
            }
        }
        let head = String::from_utf8_lossy(&b[..n]).into_owned();
        let Some(q) = head.strip_prefix("GET /callback?").and_then(|r| r.split(' ').next()) else {
            let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            continue;
        };
        let Some(r) = read(q) else {
            let _ = s.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            continue;
        };
        let _ = s.write_all(if r.is_ok() { page("Connexion réussie", "Tu peux fermer cet onglet et revenir à CStudio Code.") } else { page("Connexion refusée", "Reviens à CStudio Code pour voir pourquoi.") }.as_bytes());
        let _ = s.flush();
        return r;
    }
    Err("personne n'a répondu dans le navigateur en 5 minutes".into())
}
fn listen(port: u16) -> Option<(Vec<TcpListener>, u16)> {
    let a = TcpListener::bind(("127.0.0.1", port)).ok()?;
    let port = a.local_addr().ok()?.port();
    // « localhost » mène parfois à la version 6 d'abord.
    let l: Vec<_> = std::iter::once(a).chain(TcpListener::bind(("::1", port)).ok()).collect();
    l.iter().all(|l| l.set_nonblocking(true).is_ok()).then_some((l, port))
}
/// Tout le parcours. `show` reçoit l'adresse à ouvrir ; `open` : ouvrir aussi le navigateur.
pub fn login(url: &str, conf: &Value, hint: &Hint, open: bool, stop: &Arc<AtomicBool>, show: &dyn Fn(&str), typed: &dyn Fn() -> Option<String>) -> Result<(), String> {
    if !url.starts_with("https://") && !here(url) {
        return Err("un jeton ne part jamais vers une adresse sans https".into());
    }
    let way = find(url, conf, hint, stop)?;
    let old = conf::secrets()[url].clone();
    let own = conf["oauth"]["clientId"].as_str().unwrap_or("");
    let fixed = conf["oauth"]["callbackPort"].as_u64().and_then(|p| u16::try_from(p).ok()).filter(|p| *p > 0);
    // Même service, même port : l'inscription d'avant sert encore.
    let same = own.is_empty() && old["issuer"] == *way.issuer && old["client"]["id"].is_string();
    let before = old["client"]["port"].as_u64().and_then(|p| u16::try_from(p).ok()).filter(|_| same);
    let (l, port) = match fixed {
        Some(p) => listen(p).ok_or(format!("le port {p} est déjà pris"))?,
        None => before.and_then(listen).or_else(|| listen(0)).ok_or("aucun port libre pour le retour du navigateur")?,
    };
    let to = format!("http://localhost:{port}/callback");
    let client = if !own.is_empty() {
        let secret = old["client_secret"].as_str().unwrap_or("");
        let post = way.methods.iter().any(|m| m == "client_secret_post") || way.methods.is_empty();
        json!({"id": own, "secret": secret, "method": if secret.is_empty() { "none" } else if post { "client_secret_post" } else { "client_secret_basic" }, "port": port})
    } else if same && before == Some(port) && old["client"]["ends"].as_u64().is_none_or(|e| e == 0 || e > now()) {
        old["client"].clone()
    } else {
        if way.register.is_empty() {
            return Err("ce service ne permet pas l'inscription automatique : ajoute le serveur avec --client-id".into());
        }
        let method = if way.methods.is_empty() || way.methods.iter().any(|m| m == "none") { "none" } else { way.methods.iter().find(|m| m.starts_with("client_secret_")).map_or("none", String::as_str) };
        let mut ask = json!({"client_name": "CStudio Code", "redirect_uris": [to], "grant_types": ["authorization_code", "refresh_token"], "response_types": ["code"], "token_endpoint_auth_method": method, "application_type": "native"});
        if !way.scope.is_empty() {
            ask["scope"] = way.scope.clone().into();
        }
        let a = api::send("POST", &way.register, &[("Content-Type".into(), "application/json".into()), ("Accept".into(), "application/json".into())], Some(ask.to_string().as_bytes()), WAIT, stop)?;
        let code = a.code;
        let v: Value = serde_json::from_slice(&a.all(1 << 20)?).unwrap_or_default();
        let id = v["client_id"].as_str().filter(|_| matches!(code, 200 | 201)).ok_or_else(|| format!("inscription refusée : {}", v["error_description"].as_str().or(v["error"].as_str()).map_or(format!("erreur {code}"), style::clean)))?;
        json!({"id": id, "secret": v["client_secret"], "method": v["token_endpoint_auth_method"].as_str().unwrap_or(method), "port": port, "ends": v["client_secret_expires_at"]})
    };
    let (state, verifier) = (random()?, random()?);
    let q = form(&[("response_type", "code"), ("client_id", client["id"].as_str().unwrap_or("")), ("redirect_uri", &to), ("scope", &way.scope), ("state", &state), ("code_challenge", &url64(&Sha256::digest(verifier.as_bytes()))), ("code_challenge_method", "S256"), ("resource", &way.resource)]);
    let at = format!("{}{}{q}", way.authorize, if way.authorize.contains('?') { "&" } else { "?" });
    show(&at);
    if open {
        browse(&at);
    }
    let code = back(&l, &state, &way, stop, typed)?;
    drop(l);
    let v = ask(&way.token, &client, &[("grant_type", "authorization_code"), ("code", &code), ("redirect_uri", &to), ("code_verifier", &verifier), ("resource", &way.resource)], stop).map_err(|e| e.1)?;
    if v["token_type"].as_str().is_some_and(|t| !t.eq_ignore_ascii_case("bearer")) {
        return Err("type de jeton inconnu".into());
    }
    conf::keep_secret(|s| {
        let e = &mut s[url];
        (e["issuer"], e["endpoint"], e["revoke"], e["resource"], e["scope"], e["client"]) = (way.issuer.clone().into(), way.token.clone().into(), way.revoke.clone().into(), way.resource.clone().into(), way.scope.clone().into(), client);
    });
    keep(url, &v, "");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::{Mcp, State};
    use std::io::{BufRead, BufReader};

    /// Un serveur MCP et son service de connexion, qui vérifient ce qu'ils reçoivent.
    fn service(log: Arc<Mutex<Vec<String>>>) -> String {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let root = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
        let r = root.clone();
        std::thread::spawn(move || {
            let (mut seen, mut turn) = (String::new(), 0);
            for s in l.incoming() {
                let mut s = s.unwrap();
                let mut b = BufReader::new(s.try_clone().unwrap());
                let (mut first, mut auth, mut n) = (String::new(), String::new(), 0);
                b.read_line(&mut first).unwrap();
                loop {
                    let mut h = String::new();
                    b.read_line(&mut h).unwrap();
                    let low = h.to_ascii_lowercase();
                    if let Some(v) = low.strip_prefix("content-length:") {
                        n = v.trim().parse().unwrap();
                    }
                    if low.starts_with("authorization:") {
                        auth = h[14..].trim().into();
                    }
                    if h.trim().is_empty() {
                        break;
                    }
                }
                let mut body = vec![0; n];
                b.read_exact(&mut body).unwrap();
                let body = String::from_utf8(body).unwrap();
                let path = first.split(' ').nth(1).unwrap().to_owned();
                let (p, q) = path.split_once('?').unwrap_or((&path, ""));
                let get = |t: &str, k: &str| t.split('&').filter_map(|x| x.split_once('=')).find(|x| x.0 == k).map(|x| plain(x.1)).unwrap_or_default();
                let mut extra = String::new();
                let (code, out) = match p {
                    "/mcp" if auth != format!("Bearer jeton{turn}") || turn == 0 => {
                        extra = format!("WWW-Authenticate: Bearer resource_metadata=\"{r}/infos\", scope=\"lire\"\r\n");
                        (401, json!({}))
                    }
                    "/mcp" => {
                        let v: Value = serde_json::from_str(&body).unwrap();
                        let res = match v["method"].as_str().unwrap() {
                            "initialize" => json!({"capabilities": {"tools": {}, "resources": {}}}),
                            "tools/list" => json!({"tools": [{"name": "dire", "inputSchema": {"type": "object"}}]}),
                            "resources/list" => json!({"resources": [{"uri": "note://un", "name": "Un"}]}),
                            "resources/read" => json!({"contents": [{"uri": "note://un", "text": "contenu"}]}),
                            "tools/call" => json!({"content": [{"type": "text", "text": "bonjour"}]}),
                            _ => json!({}),
                        };
                        if v["id"].is_null() { (202, json!({})) } else { (200, json!({"jsonrpc": "2.0", "id": v["id"], "result": res})) }
                    }
                    "/infos" => (200, json!({"resource": format!("{r}/mcp"), "authorization_servers": [format!("{r}/qui")]})),
                    "/.well-known/oauth-authorization-server/qui" => (200, json!({"issuer": format!("{r}/qui"), "authorization_endpoint": format!("{r}/a"), "token_endpoint": format!("{r}/t"), "registration_endpoint": format!("{r}/r"), "revocation_endpoint": format!("{r}/v"), "code_challenge_methods_supported": ["S256"], "scopes_supported": ["lire", "offline_access"], "authorization_response_iss_parameter_supported": true})),
                    "/r" => (201, json!({"client_id": "moi"})),
                    "/a" => {
                        seen = get(q, "code_challenge");
                        assert_eq!((get(q, "client_id").as_str(), get(q, "scope").as_str(), get(q, "resource")), ("moi", "lire offline_access", format!("{r}/mcp")));
                        extra = format!("Location: {}?code=c%2Fd&state={}&iss={}\r\n", get(q, "redirect_uri"), get(q, "state"), escape(&format!("{r}/qui")));
                        (302, json!({}))
                    }
                    "/t" if get(&body, "grant_type") == "authorization_code" => {
                        assert_eq!((get(&body, "code").as_str(), url64(&Sha256::digest(get(&body, "code_verifier")))), ("c/d", seen.clone()));
                        turn = 1;
                        (200, json!({"access_token": "jeton1", "token_type": "Bearer", "refresh_token": "suite1", "expires_in": 3600}))
                    }
                    "/t" if get(&body, "refresh_token") == format!("suite{turn}") => {
                        turn += 1;
                        (200, json!({"access_token": format!("jeton{turn}"), "refresh_token": format!("suite{turn}"), "expires_in": 3600}))
                    }
                    "/t" => (400, json!({"error": "invalid_grant"})),
                    // Le service oublie le jeton en cours : seul un renouvellement le remplace.
                    "/oublie" => {
                        turn += 1;
                        (200, json!({}))
                    }
                    _ => (404, json!({})),
                };
                log.lock().unwrap().push(format!("{p} {code}"));
                let out = out.to_string();
                let _ = write!(s, "HTTP/1.1 {code} x\r\nContent-Type: application/json\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{out}", out.len());
            }
        });
        root
    }
    /// Le navigateur : suit l'adresse, puis le retour.
    fn visit(url: &str) -> (u16, String) {
        let a = api::send("GET", url, &[], None, WAIT, &Arc::default()).unwrap();
        (a.code, a.header("location").to_owned())
    }

    #[test]
    fn a_server_is_joined_through_the_browser() {
        let log: Arc<Mutex<Vec<String>>> = Arc::default();
        let root = service(log.clone());
        let (url, stop) = (format!("{root}/mcp"), Arc::default());
        let m = Arc::new(Mcp::default());
        let conf = json!({"type": "http", "url": url});
        m.set(vec![("essai".into(), conf.clone(), "à toi", State::Starting)], &std::env::temp_dir(), Arc::new(|| ()));
        m.settle(Duration::from_secs(20), &AtomicBool::new(false));
        let state = || m.servers.lock().unwrap()[0].state();
        assert_eq!(state(), State::Login);
        // Une page qui devine l'adresse de retour ne peut ni répondre ni faire échouer.
        let go = |u: &str| {
            let u = u.to_owned();
            std::thread::spawn(move || {
                let (_, back) = visit(&u);
                assert_eq!(visit(&(back.split('?').next().unwrap().to_owned() + "?code=faux&state=faux")).0, 400);
                assert_eq!(visit(&back).0, 200);
            });
        };
        m.login("essai", false, &stop, &go, &|| None).unwrap();
        assert!(known(&url));
        let again = || {
            m.restart("essai", Arc::new(|| ()));
            m.settle(Duration::from_secs(20), &AtomicBool::new(false));
        };
        again();
        assert_eq!(state(), State::Ready);
        assert_eq!(m.call("mcp__essai__dire", &json!({}), 1000, &stop).text, "bonjour");
        assert_eq!(m.resource("essai", "note://un", &stop).unwrap().unwrap(), "contenu");
        // Le jeton arrive à sa fin : il est renouvelé avant de servir.
        conf::keep_secret(|s| s[&url]["ends"] = 1.into());
        assert_eq!(m.call("mcp__essai__dire", &json!({}), 1000, &stop).text, "bonjour");
        assert_eq!(conf::secrets()[&url]["token"], "jeton2");
        // Plus aucun jeton ne vaut : l'outil le dit, et l'état change.
        visit(&format!("{root}/oublie"));
        assert!(!m.call("mcp__essai__dire", &json!({}), 1000, &stop).ok);
        assert_eq!(state(), State::Login);
        // L'adresse de retour recopiée à la main.
        let seen: Arc<Mutex<Option<String>>> = Arc::default();
        m.login("essai", false, &stop, &|u| *seen.lock().unwrap() = Some(visit(u).1), &|| seen.lock().unwrap().take()).unwrap();
        assert_eq!(log.lock().unwrap().iter().filter(|l| l.starts_with("/r ")).count(), 1, "une seule inscription suffit");
        logout(&url).unwrap().join().unwrap();
        assert!(!known(&url) && log.lock().unwrap().iter().filter(|l| l.starts_with("/v ")).count() == 2);
        // Un autre serveur, même de ce nom, n'aurait pas eu ce jeton : il est rangé par adresse.
        assert!(token("https://ailleurs.example/mcp", None, &stop).is_none());
        conf::keep_secret(|s| drop(s.as_object_mut().unwrap().shift_remove(&url)));
    }

    #[test]
    fn addresses_from_a_server_are_checked() {
        assert!(safe("https://a.example/x?y=1", "https://b.example").is_ok());
        for bad in ["http://a.example/", "http://localhost:1/", "file:///c:/x.exe", "javascript:alert(1)", "https://a@b.example/", "https://a.example/\" & calc", "https://", "ms-settings:x"] {
            assert!(safe(bad, "https://b.example").is_err(), "{bad}");
        }
        assert!(safe("http://localhost:1/", "http://127.0.0.1:2/mcp").is_ok());
        assert_eq!(Hint::of("Bearer error=\"x\", resource_metadata=\"https://a/b\", scope=\"a b\""), Hint { about: "https://a/b".into(), scope: "a b".into() });
        assert_eq!(Hint::of("Bearer"), Hint::default());
        assert_eq!((plain("a+b%2Fé%"), escape("a b/é~")), ("a b/é%".into(), "a%20b%2F%C3%A9~".into()));
        // La clé d'essai de la norme PKCE (RFC 7636, annexe B).
        assert_eq!(url64(&Sha256::digest("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk")), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }
}
