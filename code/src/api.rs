//! Dialogue avec le modèle : un serveur de type « chat completions », local ou distant.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, mpsc};
use std::time::Duration;

pub const STOPPED: &str = "interrompu";

pub struct Answer {
    pub code: u16,
    pub head: Vec<(String, String)>,
    pub body: Box<dyn BufRead + Send>,
}
impl Answer {
    pub fn header(&self, k: &str) -> &str {
        self.head.iter().find(|h| h.0.eq_ignore_ascii_case(k)).map_or("", |h| &h.1)
    }
    pub fn all(mut self, max: u64) -> Result<Vec<u8>, String> {
        let mut b = vec![];
        (&mut self.body).take(max).read_to_end(&mut b).map_err(|e| e.to_string())?;
        Ok(b)
    }
}

/// Une demande HTTP qui se laisse interrompre à tout moment.
pub fn send(method: &str, url: &str, head: &[(String, String)], body: Option<&[u8]>, wait: Duration, stop: &Arc<AtomicBool>) -> Result<Answer, String> {
    match url.strip_prefix("http://") {
        Some(rest) => clear(method, rest, head, body, wait, stop),
        None if url.starts_with("https://") => secure(method, url, head, body, wait, stop),
        None => Err(format!("adresse invalide : {url}")),
    }
}

/// Lecture d'une prise qui rend la main cinq fois par seconde pour voir si on arrête.
struct Wire {
    s: TcpStream,
    stop: Arc<AtomicBool>,
    wait: Duration,
}
impl Read for Wire {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        use std::io::ErrorKind::*;
        let t = std::time::Instant::now();
        loop {
            if self.stop.load(Relaxed) {
                return Err(std::io::Error::other(STOPPED));
            }
            match self.s.read(b) {
                Err(e) if matches!(e.kind(), WouldBlock | TimedOut) && t.elapsed() < self.wait => {}
                Err(e) if matches!(e.kind(), WouldBlock | TimedOut) => return Err(std::io::Error::new(TimedOut, "pas de réponse")),
                r => return r,
            }
        }
    }
}
/// Corps envoyé par morceaux.
struct Chunks<R> {
    r: R,
    left: usize,
    end: bool,
}
impl<R: BufRead> Read for Chunks<R> {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        if self.end || b.is_empty() {
            return Ok(0);
        }
        if self.left == 0 {
            let mut l = String::new();
            self.r.read_line(&mut l)?;
            if l.trim().is_empty() {
                l.clear();
                self.r.read_line(&mut l)?;
            }
            self.left = usize::from_str_radix(l.split(';').next().unwrap_or("").trim(), 16).map_err(|_| std::io::Error::other("réponse coupée"))?;
            if self.left == 0 {
                self.end = true;
                return Ok(0);
            }
        }
        let n = self.left.min(b.len());
        let n = self.r.read(&mut b[..n])?;
        if n == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        self.left -= n;
        Ok(n)
    }
}
fn clear(method: &str, rest: &str, head: &[(String, String)], body: Option<&[u8]>, wait: Duration, stop: &Arc<AtomicBool>) -> Result<Answer, String> {
    let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let at = if host.rsplit(']').next().unwrap_or("").contains(':') { host.to_owned() } else { format!("{host}:80") };
    let addr = at.to_socket_addrs().map_err(|e| format!("{host} introuvable : {e}"))?.collect::<Vec<_>>();
    let s = addr.iter().find_map(|a| TcpStream::connect_timeout(a, Duration::from_secs(5)).ok()).ok_or(format!("{host} ne répond pas"))?;
    let _ = s.set_nodelay(true);
    s.set_read_timeout(Some(Duration::from_millis(150))).map_err(|e| e.to_string())?;
    let clean = |t: &str| t.replace(['\r', '\n'], " ");
    let mut q = format!("{method} {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n", if path.is_empty() { "/".into() } else { path.replace(['\r', '\n', ' '], "") }, clean(host));
    for (k, v) in head {
        q += &format!("{}: {}\r\n", clean(k), clean(v));
    }
    if let Some(b) = body {
        q += &format!("Content-Length: {}\r\n", b.len());
    }
    let mut w = &s;
    w.write_all((q + "\r\n").as_bytes()).and_then(|()| w.write_all(body.unwrap_or(&[]))).map_err(|e| e.to_string())?;
    let mut r = BufReader::new(Wire { s, stop: stop.clone(), wait });
    let mut line = String::new();
    r.read_line(&mut line).map_err(|e| e.to_string())?;
    let code = line.split(' ').nth(1).and_then(|c| c.parse().ok()).ok_or("réponse illisible")?;
    let mut head = vec![];
    loop {
        line.clear();
        if r.read_line(&mut line).map_err(|e| e.to_string())? == 0 || line.trim().is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            head.push((k.trim().to_owned(), v.trim().to_owned()));
        }
    }
    let get = |k: &str| head.iter().find(|h| h.0.eq_ignore_ascii_case(k)).map(|h| h.1.clone()).unwrap_or_default();
    let body: Box<dyn BufRead + Send> = if get("transfer-encoding").eq_ignore_ascii_case("chunked") {
        Box::new(BufReader::new(Chunks { r, left: 0, end: false }))
    } else if let Ok(n) = get("content-length").parse() {
        Box::new(r.take(n))
    } else {
        Box::new(r)
    };
    Ok(Answer { code, head, body })
}

/// Réponse reçue par un autre fil : s'arrêter, c'est cesser de l'écouter.
struct Pipe {
    rx: mpsc::Receiver<std::io::Result<Vec<u8>>>,
    buf: Vec<u8>,
    at: usize,
    stop: Arc<AtomicBool>,
}
impl Read for Pipe {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        while self.at == self.buf.len() {
            if self.stop.load(Relaxed) {
                return Err(std::io::Error::other(STOPPED));
            }
            match self.rx.recv_timeout(Duration::from_millis(100)) {
                Ok(v) => (self.buf, self.at) = (v?, 0),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(_) => return Ok(0),
            }
        }
        let n = b.len().min(self.buf.len() - self.at);
        b[..n].copy_from_slice(&self.buf[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}
fn secure(method: &str, url: &str, head: &[(String, String)], body: Option<&[u8]>, wait: Duration, stop: &Arc<AtomicBool>) -> Result<Answer, String> {
    use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
    let tls = TlsConfig::builder().provider(TlsProvider::NativeTls).root_certs(RootCerts::PlatformVerifier).build();
    let agent: ureq::Agent = ureq::Agent::config_builder().tls_config(tls).http_status_as_error(false).max_redirects(0).timeout_connect(Some(Duration::from_secs(15))).timeout_recv_response(Some(wait)).build().into();
    let mut q = ureq::http::Request::builder().method(method).uri(url);
    for (k, v) in head {
        q = q.header(k, v);
    }
    let q = q.body(body.unwrap_or(&[]).to_vec()).map_err(|e| e.to_string())?;
    let (first, got) = mpsc::channel();
    let (tx, rx) = mpsc::sync_channel(64);
    std::thread::spawn(move || {
        let r = match agent.run(q) {
            Ok(r) => r,
            Err(e) => {
                let _ = first.send(Err(e.to_string()));
                return;
            }
        };
        let head = r.headers().iter().map(|(k, v)| (k.to_string(), String::from_utf8_lossy(v.as_bytes()).into_owned())).collect::<Vec<_>>();
        if first.send(Ok((r.status().as_u16(), head))).is_err() {
            return;
        }
        let mut r = r.into_body().into_reader();
        let mut b = vec![0; 16384];
        loop {
            let v = match r.read(&mut b) {
                Ok(0) => return,
                Ok(n) => Ok(b[..n].to_vec()),
                Err(e) => Err(e),
            };
            if tx.send(v).is_err() {
                return;
            }
        }
    });
    loop {
        if stop.load(Relaxed) {
            return Err(STOPPED.into());
        }
        match got.recv_timeout(Duration::from_millis(100)) {
            Ok(r) => {
                let (code, head) = r?;
                return Ok(Answer { code, head, body: Box::new(BufReader::new(Pipe { rx, buf: vec![], at: 0, stop: stop.clone() })) });
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(_) => return Err("connexion perdue".into()),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Call {
    pub id: String,
    pub name: String,
    /// Tel qu'écrit par le modèle : du JSON, normalement.
    pub args: String,
}
impl Call {
    pub fn args(&self) -> Result<Value, String> {
        if self.args.trim().is_empty() {
            return Ok(json!({}));
        }
        match serde_json::from_str::<Value>(&self.args) {
            Ok(v) if v.is_object() => Ok(v),
            Ok(_) => Err("arguments must be a JSON object".into()),
            Err(e) => Err(format!("arguments are not valid JSON: {e}")),
        }
    }
}

pub enum Delta<'a> {
    /// Lecture de la question, en tokens : faits, total.
    Read(u64, u64),
    Think(&'a str),
    Text(&'a str),
    /// Tokens écrits jusqu'ici.
    Count(u64),
}
#[derive(Default, Debug)]
pub struct Reply {
    pub text: String,
    pub think: String,
    pub calls: Vec<Call>,
    /// Tokens lus et écrits, d'après le serveur.
    pub prompt: u64,
    pub out: u64,
    /// Coupé par la limite de longueur.
    pub cut: bool,
    /// Réponse d'un modèle en ligne : son prix en dollars, s'il est connu.
    pub paid: Option<Option<f64>>,
}

#[derive(Clone, Default, Debug)]
pub struct Client {
    /// Par exemple `http://127.0.0.1:11500/v1`.
    pub url: String,
    pub key: String,
}
#[derive(Clone, Debug)]
pub struct Model {
    pub id: String,
    pub context: u64,
    pub size: u64,
    pub vision: bool,
}
/// Un modèle en ligne de CStudio : chaque demande est payante et sort de l'ordinateur.
pub fn online(id: &str) -> bool {
    id.starts_with("api/")
}
impl Client {
    /// Notre serveur, ou un autre sur cet ordinateur.
    pub fn local(&self) -> bool {
        self.url.starts_with("http://127.0.0.1") || self.url.starts_with("http://localhost")
    }
    fn head(&self) -> Vec<(String, String)> {
        let mut h = vec![("Content-Type".into(), "application/json".into())];
        if !self.key.is_empty() {
            h.push(("Authorization".into(), format!("Bearer {}", self.key)));
        }
        h
    }
    pub fn models(&self) -> Result<Vec<Model>, String> {
        let b = send("GET", &format!("{}/models", self.url), &self.head(), None, Duration::from_secs(20), &Arc::default())?.all(4 << 20)?;
        let v: Value = serde_json::from_slice(&b).map_err(|_| "liste des modèles illisible")?;
        let n = |m: &Value, k: &[&str]| k.iter().find_map(|k| m[*k].as_u64()).unwrap_or(0);
        Ok(v["data"].as_array().into_iter().flatten().filter_map(|m| Some(Model { id: m["id"].as_str()?.into(), context: n(m, &["context", "context_length", "max_model_len"]), size: n(m, &["size"]), vision: m["vision"] == true })).collect())
    }

    /// Envoie la discussion et rend la réponse entière ; `on` en reçoit chaque morceau.
    pub fn chat(&self, body: &Value, stop: &Arc<AtomicBool>, on: &mut dyn FnMut(Delta)) -> Result<Reply, String> {
        let mut head = self.head();
        head.push(("Accept".into(), "text/event-stream".into()));
        // Une réponse peut attendre son tour derrière d'autres : c'est l'utilisateur qui décide d'arrêter.
        let mut a = send("POST", &format!("{}/chat/completions", self.url), &head, Some(body.to_string().as_bytes()), Duration::from_secs(6 * 3600), stop)?;
        if a.code != 200 {
            let code = a.code;
            let b = a.all(1 << 20)?;
            let v: Value = serde_json::from_slice(&b).unwrap_or_default();
            let m = v["error"]["message"].as_str().or(v["error"].as_str()).map_or_else(|| String::from_utf8_lossy(&b).chars().take(300).collect(), str::to_owned);
            return Err(if m.is_empty() { format!("erreur {code}") } else { m });
        }
        let mut r = Reply::default();
        let mut tags = Tags::default();
        let mut line = String::new();
        let (mut seen, mut done) = (0, false);
        loop {
            line.clear();
            let n = a.body.read_line(&mut line).map_err(|e| if stop.load(Relaxed) { STOPPED.into() } else { format!("réponse coupée : {e}") })?;
            if n == 0 {
                break;
            }
            let Some(d) = line.trim_end().strip_prefix("data:") else { continue };
            if d.trim() == "[DONE]" {
                done = true;
                break;
            }
            let Ok(v) = serde_json::from_str::<Value>(d) else { continue };
            if let Some(e) = v.get("error").filter(|e| !e.is_null()) {
                return Err(e["message"].as_str().unwrap_or("erreur du modèle").into());
            }
            if let Some(p) = v["prompt_progress"].as_object() {
                on(Delta::Read(p["processed"].as_u64().unwrap_or(0), p["total"].as_u64().unwrap_or(0)));
            }
            if let Some(n) = v["timings"]["predicted_n"].as_u64() {
                seen = seen.max(n);
                on(Delta::Count(seen));
            }
            if v["cstudio"].is_object() {
                r.paid = Some(v["cstudio"]["cost"].as_f64());
            }
            if let Some(u) = v["usage"].as_object() {
                let g = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
                (r.prompt, r.out) = (g("prompt_tokens"), g("completion_tokens"));
            }
            let c = &v["choices"][0];
            let d = &c["delta"];
            if let Some(t) = d["reasoning_content"].as_str().or(d["reasoning"].as_str()).filter(|t| !t.is_empty()) {
                r.think += t;
                seen += 1;
                on(Delta::Think(t));
            }
            if let Some(t) = d["content"].as_str().filter(|t| !t.is_empty()) {
                seen += 1;
                tags.push(t, &mut |t, think| {
                    if think {
                        r.think += t;
                        on(Delta::Think(t));
                    } else {
                        r.text += t;
                        on(Delta::Text(t));
                    }
                });
            }
            for t in d["tool_calls"].as_array().into_iter().flatten() {
                let i = t["index"].as_u64().unwrap_or(r.calls.len() as u64) as usize;
                if i > 64 {
                    continue;
                }
                while r.calls.len() <= i {
                    r.calls.push(Call { id: String::new(), name: String::new(), args: String::new() });
                }
                let c = &mut r.calls[i];
                if let Some(x) = t["id"].as_str().filter(|x| !x.is_empty()) {
                    c.id = x.into();
                }
                c.name += t["function"]["name"].as_str().unwrap_or("");
                match &t["function"]["arguments"] {
                    Value::String(s) => c.args += s,
                    Value::Null => {}
                    v => c.args = v.to_string(),
                }
            }
            if let Some(f) = c["finish_reason"].as_str() {
                done = true;
                r.cut = f == "length";
            }
        }
        if stop.load(Relaxed) {
            return Err(STOPPED.into());
        }
        if !done {
            return Err("le modèle s'est arrêté en pleine réponse".into());
        }
        tags.end(&mut |t, think| if think { r.think += t } else { r.text += t; on(Delta::Text(t)) });
        r.calls.retain(|c| !c.name.is_empty());
        for (i, c) in r.calls.iter_mut().enumerate().filter(|x| x.1.id.is_empty()) {
            c.id = format!("call_{:x}_{i}", std::time::UNIX_EPOCH.elapsed().map_or(0, |d| d.as_micros() as u64));
        }
        if r.out == 0 {
            r.out = seen;
        }
        Ok(r)
    }
}

/// Certains serveurs laissent les balises `<think>` dans le texte.
#[derive(Default)]
struct Tags {
    think: bool,
    begun: bool,
    held: String,
}
impl Tags {
    fn push(&mut self, t: &str, out: &mut dyn FnMut(&str, bool)) {
        self.held += t;
        loop {
            // Seulement en tête de réponse : ailleurs, c'est peut-être du code.
            if !self.think && self.begun {
                out(&std::mem::take(&mut self.held), false);
                return;
            }
            let mark = if self.think { "</think>" } else { "<think>" };
            let from = if self.think { 0 } else { self.held.len() - self.held.trim_start().len() };
            let h = &self.held[from..];
            if let Some(n) = if self.think { h.find(mark) } else { h.starts_with(mark).then_some(0) } {
                if self.think && n > 0 {
                    out(&h[..n], true);
                }
                self.held = h[n + mark.len()..].to_owned();
                self.begun |= self.think;
                self.think = !self.think;
                if self.begun {
                    self.held = self.held.trim_start().to_owned();
                }
                continue;
            }
            if self.think {
                // Garde ce qui pourrait être le début de la balise.
                let keep = (1..mark.len()).rev().find(|n| h.ends_with(&mark[..*n])).unwrap_or(0);
                let n = h.len() - keep;
                if n > 0 {
                    out(&h[..n], true);
                    self.held = self.held[n..].to_owned();
                }
                return;
            }
            if mark.starts_with(h) {
                return;
            }
            self.begun = true;
        }
    }
    fn end(&mut self, out: &mut dyn FnMut(&str, bool)) {
        if !self.held.trim().is_empty() {
            out(&std::mem::take(&mut self.held), self.think);
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::net::TcpListener;

    /// Un faux serveur qui rend ces réponses dans l'ordre, et garde les demandes reçues.
    pub fn fake(replies: Vec<Value>) -> (Client, Arc<std::sync::Mutex<Vec<Value>>>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", l.local_addr().unwrap());
        let log = Arc::new(std::sync::Mutex::new(vec![]));
        let keep = log.clone();
        std::thread::spawn(move || {
            let mut replies = replies.into_iter();
            for c in l.incoming().flatten() {
                let mut r = BufReader::new(c.try_clone().unwrap());
                let (mut n, mut line, mut first) = (0, String::new(), String::new());
                while r.read_line(&mut line).unwrap_or(0) > 2 {
                    if first.is_empty() {
                        first = line.clone();
                    }
                    if let Some(v) = line.to_lowercase().strip_prefix("content-length:") {
                        n = v.trim().parse().unwrap();
                    }
                    line.clear();
                }
                let mut b = vec![0; n];
                r.read_exact(&mut b).unwrap();
                let mut c = c;
                if first.contains("/models") {
                    let t = json!({"data": [{"id": "faux", "context": 8192}]}).to_string();
                    let _ = write!(c, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{t}", t.len());
                    continue;
                }
                let b: Value = serde_json::from_slice(&b).unwrap();
                // La lecture faite d'avance n'attend pas de réponse.
                let v = if b["max_tokens"] == 1 {
                    json!({})
                } else {
                    keep.lock().unwrap().push(b);
                    let Some(v) = replies.next() else { return };
                    v
                };
                let _ = write!(c, "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n");
                let mut say = |v: Value| {
                    let t = format!("data: {v}\n\n");
                    let _ = write!(c, "{:x}\r\n{t}\r\n", t.len());
                };
                for t in v["texte"].as_str().unwrap_or("").split_inclusive(' ') {
                    say(json!({"choices": [{"delta": {"content": t}}]}));
                }
                for (i, t) in v["outils"].as_array().into_iter().flatten().enumerate() {
                    say(json!({"choices": [{"delta": {"tool_calls": [{"index": i, "id": format!("c{i}"), "function": {"name": t[0], "arguments": t[1].to_string()}}]}}]}));
                }
                say(json!({"choices": [{"delta": {}, "finish_reason": "stop"}], "usage": {"prompt_tokens": 100, "completion_tokens": 7}}));
                let _ = write!(c, "0\r\n\r\n");
            }
        });
        (Client { url, key: String::new() }, log)
    }

    #[test]
    fn a_reply_is_gathered() {
        let (c, _) = fake(vec![json!({"texte": "<think>je vois </think> bonjour à toi", "outils": [["Read", {"file_path": "a"}]]})]);
        assert_eq!(c.models().unwrap()[0].context, 8192);
        let mut live = String::new();
        let r = c.chat(&json!({}), &Arc::default(), &mut |d| if let Delta::Text(t) = d { live += t }).unwrap();
        assert_eq!((r.text.as_str(), r.think.trim(), live.as_str()), ("bonjour à toi", "je vois", "bonjour à toi"));
        assert_eq!(r.calls[0].args().unwrap()["file_path"], "a");
        assert_eq!((r.prompt, r.out), (100, 7));
    }

    #[test]
    fn stopping_is_immediate() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let c = Client { url: format!("http://{}/v1", l.local_addr().unwrap()), key: String::new() };
        let stop: Arc<AtomicBool> = Arc::default();
        let s = stop.clone();
        std::thread::spawn(move || {
            let _keep = l.accept();
            std::thread::sleep(Duration::from_millis(100));
            s.store(true, Relaxed);
            std::thread::sleep(Duration::from_secs(5));
        });
        let t = std::time::Instant::now();
        assert!(c.chat(&json!({}), &stop, &mut |_| ()).unwrap_err().contains(STOPPED));
        assert!(t.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn think_tags_split_anywhere() {
        for n in 1..9 {
            let (mut a, mut b, mut t) = (String::new(), String::new(), Tags::default());
            let src: Vec<char> = "<think>ab</thin c</think>\nok <think>".chars().collect();
            for p in src.chunks(n) {
                t.push(&p.iter().collect::<String>(), &mut |x, th| if th { a += x } else { b += x });
            }
            t.end(&mut |x, th| if th { a += x } else { b += x });
            assert_eq!((a.as_str(), b.trim_start()), ("ab</thin c", "ok <think>"), "{n}");
        }
    }
}
