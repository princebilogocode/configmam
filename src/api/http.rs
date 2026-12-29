//! Le serveur HTTP de l'accès : une demande par connexion, sur cette machine seulement.
//!
//! Une page web ouverte dans le navigateur peut viser 127.0.0.1. Trois barrières l'arrêtent : l'en-tête `Host` doit
//! désigner cette machine, un en-tête `Origin` étranger est refusé, et il faut la clé.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::AtomicUsize;

use super::*;

/// Demandes traitées en même temps, celles qui attendent un accord ou une création comprises.
const MOST: usize = 32;
const HEAD: u64 = 32 << 10;
const BODY: usize = 4 << 20;

#[derive(Default, Debug)]
pub struct Req {
    pub method: String,
    pub path: String,
    pub heads: Vec<(String, String)>,
    pub body: Vec<u8>,
}
impl Req {
    pub fn head(&self, name: &str) -> Option<&str> {
        self.heads.iter().find(|h| h.0 == name).map(|h| h.1.as_str())
    }
}

pub struct Res {
    pub code: u16,
    /// `Null` : pas de corps.
    pub body: Value,
}
pub fn res(code: u16, body: Value) -> Res {
    Res { code, body }
}
fn fail(code: u16, kind: &str, text: &str) -> Res {
    res(code, json!({"erreur": {"code": kind, "message": text}}))
}

pub fn serve(door: &Door, port: u16, turn: u64) {
    let mut l = TcpListener::bind(("127.0.0.1", port));
    for _ in 0..10 {
        if l.is_ok() || !door.current(turn) {
            break;
        }
        std::thread::sleep(Duration::from_millis(150)); // l'ancien serveur rend le port
        l = TcpListener::bind(("127.0.0.1", port));
    }
    if !door.current(turn) {
        return;
    }
    let l = match l {
        Ok(l) => l,
        Err(_) => return door.set(State::Failed(format!("Le port {port} est déjà pris, peut-être par une autre fenêtre de configmam. Ferme-la ou choisis un autre port."))),
    };
    door.set(State::On(port));
    door.0.studio.refresh(); // les modèles présents, même si CStudio n'a pas encore été ouvert
    static BUSY: AtomicUsize = AtomicUsize::new(0);
    for c in l.incoming() {
        if !door.current(turn) {
            return;
        }
        let Ok(mut c) = c else { continue };
        if BUSY.load(Relaxed) >= MOST {
            let _ = send(&mut c, &fail(503, "occupe", "Trop de demandes en même temps."));
            continue;
        }
        BUSY.fetch_add(1, Relaxed);
        let d = door.clone();
        let started = std::thread::Builder::new().name("api-demande".into()).spawn(move || {
            talk(&d, c, port);
            BUSY.fetch_sub(1, Relaxed);
        });
        if started.is_err() {
            BUSY.fetch_sub(1, Relaxed);
        }
    }
}

fn talk(door: &Door, mut c: TcpStream, port: u16) {
    let _ = c.set_read_timeout(Some(Duration::from_secs(15)));
    let _ = c.set_write_timeout(Some(Duration::from_secs(15)));
    let r = match read(&mut c) {
        Ok(Some(q)) => {
            let watch = c.try_clone().ok();
            route(door, &q, port, &|| watch.as_ref().is_some_and(closed))
        }
        Ok(None) => return,
        Err(r) => r,
    };
    let _ = send(&mut c, &r);
    // Fermer sans lire ce qui reste ferait perdre la réponse à l'autre bout.
    let _ = c.shutdown(std::net::Shutdown::Write);
    let _ = c.set_read_timeout(Some(Duration::from_millis(300)));
    let _ = std::io::copy(&mut c.take(BODY as u64), &mut std::io::sink());
}

/// L'autre bout a-t-il raccroché ?
fn closed(c: &TcpStream) -> bool {
    if c.set_nonblocking(true).is_err() {
        return true;
    }
    let r = c.peek(&mut [0]);
    let _ = c.set_nonblocking(false);
    match r {
        Ok(n) => n == 0,
        Err(e) => e.kind() != std::io::ErrorKind::WouldBlock,
    }
}

fn read(c: &mut TcpStream) -> Result<Option<Req>, Res> {
    let bad = |t: &str| fail(400, "demande", t);
    let mut out = c.try_clone().map_err(|_| bad("Connexion perdue."))?;
    let mut r = BufReader::new(c);
    let mut q = Req::default();
    let mut left = HEAD;
    let mut line = |r: &mut BufReader<&mut TcpStream>| -> Result<String, Res> {
        let mut b = vec![];
        let n = r.by_ref().take(left).read_until(b'\n', &mut b).map_err(|_| fail(408, "delai", "La demande n'est pas arrivée à temps."))?;
        left -= n as u64;
        if left == 0 {
            return Err(fail(431, "demande", "En-têtes trop longs."));
        }
        String::from_utf8(b).map(|s| s.trim_end().to_owned()).map_err(|_| bad("En-têtes illisibles."))
    };
    let first = line(&mut r)?;
    if first.is_empty() {
        return Ok(None); // connexion ouverte pour rien, comme celle qui réveille le serveur
    }
    let mut w = first.split(' ');
    (q.method, q.path) = match (w.next(), w.next(), w.next()) {
        (Some(m), Some(p), Some(v)) if v.starts_with("HTTP/1.") => (m.into(), p.split('?').next().unwrap_or_default().into()),
        _ => return Err(bad("Ce n'est pas une demande HTTP.")),
    };
    loop {
        let l = line(&mut r)?;
        if l.is_empty() {
            break;
        }
        let (k, v) = l.split_once(':').ok_or_else(|| bad("En-tête illisible."))?;
        let k = k.to_ascii_lowercase();
        // Deux fois le même en-tête sensible : on ne choisit pas lequel croire.
        if ["host", "origin", "authorization", "x-api-key", "content-length"].contains(&&k[..]) && q.head(&k).is_some() {
            return Err(bad("En-tête en double."));
        }
        q.heads.push((k, v.trim().into()));
    }
    if q.head("transfer-encoding").is_some() {
        return Err(fail(411, "demande", "Envoie le corps d'un seul bloc, avec « Content-Length »."));
    }
    let n = match q.head("content-length") {
        None => 0,
        Some(n) => n.parse::<usize>().map_err(|_| bad("Longueur illisible."))?,
    };
    if n > BODY {
        return Err(fail(413, "demande", "Demande trop grosse : 4 Mo au plus."));
    }
    if q.head("expect").is_some_and(|e| e.eq_ignore_ascii_case("100-continue")) {
        let _ = out.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
    }
    q.body = vec![0; n];
    r.read_exact(&mut q.body).map_err(|_| fail(408, "delai", "Le corps de la demande n'est pas arrivé en entier."))?;
    Ok(Some(q))
}

fn send(c: &mut TcpStream, r: &Res) -> std::io::Result<()> {
    let why = match r.code {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        429 => "Too Many Requests",
        _ => "Error",
    };
    let b = if r.body.is_null() { String::new() } else { r.body.to_string() };
    let more = match r.code {
        401 => "WWW-Authenticate: Bearer\r\n",
        429 => "Retry-After: 10\r\n",
        _ => "",
    };
    let kind = if b.is_empty() { "" } else { "Content-Type: application/json; charset=utf-8\r\n" };
    write!(c, "HTTP/1.1 {} {why}\r\n{kind}Content-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n{more}Connection: close\r\n\r\n{b}", r.code, b.len())
}

/// Refuse ce qui ne vient pas d'un programme de cette machine : une page web, ou un nom de domaine détourné vers elle.
fn stranger(q: &Req, port: u16) -> Option<Res> {
    let here = |h: &str| ["127.0.0.1", "localhost"].iter().any(|n| h.eq_ignore_ascii_case(&format!("{n}:{port}")));
    if !q.head("host").is_some_and(here) {
        return Some(fail(403, "origine", "Cette adresse ne répond qu'à cette machine."));
    }
    if q.head("origin").is_some_and(|o| !o.strip_prefix("http://").is_some_and(here)) {
        return Some(fail(403, "origine", "Les pages web n'ont pas accès à configmam."));
    }
    None
}

/// Le chemin d'une demande, sans le réseau.
pub fn route(door: &Door, q: &Req, port: u16, gone: &Gone) -> Res {
    if let Some(r) = stranger(q, port) {
        return r;
    }
    if q.path == "/sante" {
        return res(200, json!({"app": "configmam"}));
    }
    // Un client MCP y cherche une connexion par compte, que configmam n'a pas.
    if q.path.starts_with("/.well-known/") {
        return fail(404, "chemin", "Rien ici.");
    }
    let text = q.head("authorization").and_then(|a| a.split_once(' ')).filter(|a| a.0.eq_ignore_ascii_case("bearer")).map(|a| a.1.trim()).or(q.head("x-api-key")).unwrap_or_default();
    let key = match door.enter(text) {
        Ok(k) => k,
        Err(e) => return fail(401, "cle", &e),
    };
    if !door.count(&key) {
        return fail(429, "rythme", &format!("Cette clé est limitée à {} demandes par minute.", key.rate));
    }
    match (&q.method[..], &q.path[..]) {
        ("POST", "/mcp") => mcp::post(door, &key, q, gone),
        (_, "/mcp") => fail(405, "methode", "MCP n'utilise ici que POST."),
        ("GET", "/v1/moi") => res(200, Door::whoami(&key)),
        ("GET", "/v1/actions") => res(200, json!({"actions": actions::allowed(&key).map(|a| json!({
            "nom": a.name, "titre": a.title, "description": a.what, "parametres": (a.takes)(), "lecture_seule": a.read, "accord_a_l_ecran": a.asks(&key),
        })).collect::<Vec<_>>()})),
        ("POST", p) if p.starts_with("/v1/actions/") => {
            let args = if q.body.is_empty() { Ok(json!({})) } else { serde_json::from_slice(&q.body) };
            let Ok(args) = args else { return fail(400, "demande", "Le corps de la demande n'est pas du JSON.") };
            match door.call(&key, &p["/v1/actions/".len()..], &args, gone) {
                Ok(Out::Json(v)) => res(200, json!({"resultat": v})),
                Ok(Out::Image(v, b)) => res(200, json!({"resultat": v, "image_png_base64": chat::base64(&b)})),
                Err(e) => match &e {
                    Fail::Unknown(t) => fail(404, "action", t),
                    Fail::Right(t) => fail(403, "droit", t),
                    Fail::Refused(t) => fail(403, "refus", t),
                    Fail::Bad(t) => fail(400, "action", t),
                },
            }
        }
        (_, p) if p.starts_with("/v1/") => fail(404, "chemin", "Chemins connus : GET /v1/moi, GET /v1/actions, POST /v1/actions/{nom}, POST /mcp."),
        _ => fail(404, "chemin", "Rien ici."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(heads: &[(&str, &str)]) -> Req {
        Req { heads: heads.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(), ..Default::default() }
    }

    #[test]
    fn web_pages_and_hijacked_names_are_refused() {
        for good in [&[("host", "127.0.0.1:11600")][..], &[("host", "LOCALHOST:11600")], &[("host", "localhost:11600"), ("origin", "http://localhost:11600")]] {
            assert!(stranger(&req(good), 11600).is_none(), "{good:?}");
        }
        for bad in [&[][..], &[("host", "127.0.0.1")], &[("host", "127.0.0.1:80")], &[("host", "pirate.test:11600")], &[("host", "127.0.0.1:11600"), ("origin", "https://pirate.test")], &[("host", "127.0.0.1:11600"), ("origin", "null")]] {
            assert_eq!(stranger(&req(bad), 11600).map(|r| r.code), Some(403), "{bad:?}");
        }
    }

    #[test]
    fn requests_are_read_strictly() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let ask = |t: &str| {
            let mut c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
            c.write_all(t.as_bytes()).unwrap();
            c.shutdown(std::net::Shutdown::Write).unwrap();
            read(&mut l.accept().unwrap().0)
        };
        let q = ask("POST /v1/moi?x=1 HTTP/1.1\r\nHost: a\r\nX-Api-Key:  k \r\nContent-Length: 2\r\n\r\n{}").ok().flatten().unwrap();
        assert!(q.path == "/v1/moi" && q.head("x-api-key") == Some("k") && q.body == b"{}");
        assert!(matches!(ask(""), Ok(None)));
        for (t, code) in [
            ("bonjour\r\n\r\n", 400), ("GET / HTTP/1.1\r\nHost: a\r\nHost: b\r\n\r\n", 400), ("POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n", 411),
            ("POST / HTTP/1.1\r\nContent-Length: 99999999\r\n\r\n", 413), ("POST / HTTP/1.1\r\nContent-Length: -1\r\n\r\n", 400), ("POST / HTTP/1.1\r\nContent-Length: 5\r\n\r\nab", 408),
        ] {
            assert_eq!(ask(t).err().map(|r| r.code), Some(code), "{t}");
        }
        assert_eq!(ask(&format!("GET / HTTP/1.1\r\nX: {}\r\n\r\n", "a".repeat(40_000))).err().map(|r| r.code), Some(431));
    }
}
