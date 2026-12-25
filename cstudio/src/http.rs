//! Petit serveur HTTP/1.1, pour cette machine seulement.

use serde_json::Value;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::time::Duration;

pub struct Request {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}
impl Request {
    pub fn header(&self, k: &str) -> Option<&str> {
        self.headers.iter().find(|h| h.0.eq_ignore_ascii_case(k)).map(|h| h.1.as_str())
    }
    /// Une page web ouverte dans le navigateur ne doit pas pouvoir piloter le moteur.
    pub fn is_local(&self) -> bool {
        let name = |h: &str| {
            let h = h.rsplit_once("://").map_or(h, |x| x.1);
            let h = h.rsplit_once(':').filter(|x| x.1.bytes().all(|b| b.is_ascii_digit())).map_or(h, |x| x.0);
            matches!(h, "localhost" | "127.0.0.1" | "[::1]")
        };
        self.header("host").is_some_and(name) && self.header("origin").is_none_or(name)
    }
}

const MAX_BODY: usize = 256 << 20;

pub fn read(s: &TcpStream) -> Option<Request> {
    s.set_read_timeout(Some(Duration::from_secs(30))).ok()?;
    let mut r = BufReader::new(s);
    let line = |r: &mut BufReader<&TcpStream>| {
        let mut l = String::new();
        r.by_ref().take(64 << 10).read_line(&mut l).ok().filter(|n| *n > 0)?;
        Some(l.trim_end().to_owned())
    };
    let first = line(&mut r)?;
    let mut p = first.split(' ');
    let (method, path) = (p.next()?.to_owned(), p.next()?.split('?').next()?.to_owned());
    let mut headers = vec![];
    loop {
        let l = line(&mut r)?;
        if l.is_empty() {
            break;
        }
        if headers.len() > 200 {
            return None;
        }
        let (k, v) = l.split_once(':')?;
        headers.push((k.to_owned(), v.trim().to_owned()));
    }
    let mut q = Request { method, path, headers, body: vec![] };
    if q.header("expect").is_some() {
        (&mut &*s).write_all(b"HTTP/1.1 100 Continue\r\n\r\n").ok()?;
    }
    if q.header("transfer-encoding").is_some_and(|v| v.contains("chunked")) {
        loop {
            let n = usize::from_str_radix(line(&mut r)?.split(';').next()?.trim(), 16).ok()?;
            if n == 0 {
                break;
            }
            if n > MAX_BODY - q.body.len() {
                return None;
            }
            let at = q.body.len();
            q.body.resize(at + n, 0);
            r.read_exact(&mut q.body[at..]).ok()?;
            line(&mut r);
        }
    } else if let Some(n) = q.header("content-length") {
        let n: usize = n.parse().ok().filter(|n| *n <= MAX_BODY)?;
        q.body.resize(n, 0);
        r.read_exact(&mut q.body).ok()?;
    }
    Some(q)
}

pub fn json(mut s: &TcpStream, code: u16, v: &Value) {
    let b = v.to_string();
    let _ = write!(s, "HTTP/1.1 {code} -\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len());
}

/// Flux d'événements : le texte arrive mot à mot.
pub struct Sse<'a>(pub &'a TcpStream);
impl<'a> Sse<'a> {
    pub fn start(mut s: &'a TcpStream) -> Option<Sse<'a>> {
        s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n").ok()?;
        let _ = s.set_nodelay(true);
        Some(Sse(s))
    }
    pub fn send(&mut self, event: Option<&str>, data: &str) -> bool {
        let e = event.map(|e| format!("event: {e}\n")).unwrap_or_default();
        self.0.write_all(format!("{e}data: {data}\n\n").as_bytes()).is_ok()
    }
    /// Garde la connexion ouverte pendant une longue lecture, et détecte un client parti.
    pub fn ping(&mut self) -> bool {
        self.0.write_all(b": patience\n\n").is_ok()
    }
}
