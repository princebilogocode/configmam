//! Outils venus d'ailleurs : les serveurs MCP, lancés sur ce PC ou joints par HTTP.

use crate::api;
use crate::oauth::{self, Hint};
use crate::tools::{Outcome, Show, trim};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

pub const VERSION: &str = "2025-06-18";
const LONG: Duration = Duration::from_secs(90);

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Off,
    /// Demandé par le projet : attend l'accord de l'utilisateur.
    Waiting,
    Starting,
    Ready,
    /// Attend que l'utilisateur se connecte dans son navigateur.
    Login,
    Failed(String),
}
#[derive(Clone, Debug)]
pub struct Tool {
    /// `mcp__serveur__outil`.
    pub full: String,
    pub name: String,
    pub what: String,
    pub schema: Value,
}
#[derive(Clone, Debug)]
pub struct Prompt {
    pub full: String,
    pub name: String,
    pub what: String,
    pub args: Vec<String>,
}
type Pending = Arc<Mutex<HashMap<u64, mpsc::Sender<Value>>>>;
/// Répond à une question posée par un serveur : son nom, puis les champs qu'il demande.
pub type Asker = Arc<dyn Fn(&str, &Value) -> Value + Send + Sync>;

/// Ce qu'un serveur peut nous dire de lui-même.
struct Ears {
    name: String,
    roots: Vec<PathBuf>,
    asker: Option<Asker>,
    /// Ses outils, demandes ou ressources ont changé.
    changed: Box<dyn Fn() + Send + Sync>,
}
impl Ears {
    fn hear(self: &Arc<Self>, v: Value, say: impl FnOnce(Value) + Send + 'static) {
        let method = v["method"].as_str().unwrap_or("").to_owned();
        if method.ends_with("/list_changed") {
            (self.changed)();
        } else if let (true, Some(_), Some(id)) = (method == "elicitation/create", &self.asker, v.get("id").cloned()) {
            // L'utilisateur prend son temps : les autres réponses n'attendent pas.
            let me = self.clone();
            std::thread::spawn(move || {
                let a = me.asker.as_ref().map(|f| f(&me.name, &v["params"])).unwrap_or_default();
                say(json!({"jsonrpc": "2.0", "id": id, "result": a}));
            });
        } else if let Some(r) = reply(&v, &self.roots) {
            say(r);
        }
    }
}
/// Un serveur joint par une adresse.
struct Http {
    url: String,
    head: Vec<(String, String)>,
    session: Mutex<String>,
    ears: Arc<Ears>,
}
enum Link {
    Pipe { child: Child, stdin: Arc<Mutex<ChildStdin>>, pending: Pending, errors: Arc<Mutex<String>> },
    Http(Arc<Http>),
    /// L'ancienne façon : un flux ouvert pour les réponses, une autre adresse pour les demandes.
    Sse { http: Arc<Http>, to: String, pending: Pending, over: Arc<AtomicBool> },
}
pub struct Server {
    pub name: String,
    pub conf: Value,
    pub from: &'static str,
    state: Mutex<State>,
    tools: Mutex<Vec<Tool>>,
    prompts: Mutex<Vec<Prompt>>,
    resources: Mutex<Vec<(String, String)>>,
    link: Mutex<Option<Arc<Link>>>,
    next: AtomicU64,
    cwd: PathBuf,
    /// Ce qu'il dit savoir faire.
    can: Mutex<Value>,
    hint: Mutex<Hint>,
    stale: AtomicBool,
}
#[derive(Default)]
pub struct Mcp {
    pub servers: Mutex<Vec<Arc<Server>>>,
    /// Dossiers annoncés aux serveurs.
    pub roots: Mutex<Vec<PathBuf>>,
    pub asker: Mutex<Option<Asker>>,
}

/// `${NOM}` et `${NOM:-défaut}` prennent leur valeur dans l'environnement.
pub(crate) fn fill(t: &str) -> String {
    let (mut out, mut rest) = (String::new(), t);
    while let Some(i) = rest.find("${") {
        let Some(e) = rest[i..].find('}') else { break };
        let (name, or) = rest[i + 2..i + e].split_once(":-").unwrap_or((&rest[i + 2..i + e], ""));
        out += &rest[..i];
        out += &std::env::var(name).unwrap_or_else(|_| or.into());
        rest = &rest[i + e + 1..];
    }
    out + rest
}
/// Trouve un programme : sous Windows, `npx` est en réalité `npx.cmd`.
pub(crate) fn which(name: &str) -> PathBuf {
    if !cfg!(windows) || Path::new(name).extension().is_some() || name.contains(['/', '\\']) && Path::new(name).is_file() {
        return name.into();
    }
    let dirs = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect::<Vec<_>>()).unwrap_or_default();
    let base: Vec<PathBuf> = if name.contains(['/', '\\']) { vec![name.into()] } else { dirs.iter().map(|d| d.join(name)).collect() };
    base.iter().flat_map(|b| ["exe", "cmd", "bat"].map(|e| PathBuf::from(format!("{}.{e}", b.display())))).find(|p| p.is_file()).unwrap_or_else(|| name.into())
}
fn tidy(n: &str) -> String {
    n.chars().map(|c| if c.is_ascii_alphanumeric() || "-_".contains(c) { c } else { '_' }).collect()
}

/// Fermer l'entrée d'un serveur suffit à la plupart ; les autres n'ont pas à nous survivre.
pub(crate) fn end(child: &mut Child) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = Command::new("taskkill").args(["/T", "/F", "/PID", &child.id().to_string()]).creation_flags(0x0800_0000).stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

impl Drop for Link {
    fn drop(&mut self) {
        if let Link::Pipe { child, .. } = self {
            end(child);
        } else if let Link::Sse { over, .. } = self {
            over.store(true, Relaxed);
        }
    }
}
impl Link {
    fn open(conf: &Value, cwd: &Path, ears: Arc<Ears>, hint: &Mutex<Hint>) -> Result<Link, String> {
        if let Some(url) = address(conf) {
            let mut head: Vec<(String, String)> = conf["headers"].as_object().into_iter().flatten().map(|(k, v)| (k.clone(), fill(v.as_str().unwrap_or("")))).collect();
            // Un programme peut fabriquer les en-têtes, par exemple un jeton de courte durée.
            if let Some(cmd) = conf["headersHelper"].as_str() {
                let env = [("CSTUDIO_MCP_SERVER_NAME".to_owned(), ears.name.clone()), ("CLAUDE_CODE_MCP_SERVER_NAME".to_owned(), ears.name.clone()), ("CLAUDE_CODE_MCP_SERVER_URL".to_owned(), url.clone())];
                let (code, out, err) = crate::tools::quick(cmd, cwd, &env, "", Duration::from_secs(10), &AtomicBool::new(false))?;
                let v: Value = serde_json::from_str(out.trim()).unwrap_or_default();
                let Some(o) = v.as_object().filter(|_| code == 0) else { return Err(format!("headersHelper n'a pas rendu d'en-têtes : {}", err.lines().next().unwrap_or(""))) };
                head.retain(|h| !o.keys().any(|k| k.eq_ignore_ascii_case(&h.0)));
                head.extend(o.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned()))));
            }
            let http = Arc::new(Http { url, head, session: Mutex::default(), ears });
            return if conf["type"] == "sse" { Http::stream(http, hint) } else { Ok(Link::Http(http)) };
        }
        let cmd = fill(conf["command"].as_str().ok_or("ni commande ni adresse")?);
        let mut c = Command::new(which(&cmd));
        c.args(conf["args"].as_array().into_iter().flatten().filter_map(Value::as_str).map(fill));
        c.envs(conf["env"].as_object().into_iter().flatten().map(|(k, v)| (k.clone(), fill(v.as_str().unwrap_or("")))));
        c.current_dir(cwd).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x0800_0000);
        }
        let mut child = c.spawn().map_err(|e| format!("{cmd} ne démarre pas : {e}"))?;
        let stdin = Arc::new(Mutex::new(child.stdin.take().unwrap()));
        let (pending, errors): (Pending, Arc<Mutex<String>>) = Default::default();
        let (out, err) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
        let e = errors.clone();
        std::thread::spawn(move || {
            for l in BufReader::new(err).split(b'\n').map_while(Result::ok) {
                let mut e = e.lock().unwrap();
                *e += &String::from_utf8_lossy(&l);
                e.push('\n');
                if e.len() > 8000 {
                    let cut = (e.len() - 4000..e.len()).find(|i| e.is_char_boundary(*i)).unwrap_or(0);
                    e.drain(..cut);
                }
            }
        });
        let (p, w) = (pending.clone(), stdin.clone());
        std::thread::spawn(move || {
            for l in BufReader::new(out).split(b'\n').map_while(Result::ok) {
                let Ok(v) = serde_json::from_slice::<Value>(&l) else { continue };
                if v["method"].is_string() {
                    let w = w.clone();
                    ears.hear(v, move |r| drop(writeln!(w.lock().unwrap(), "{r}")));
                } else if let Some(tx) = v["id"].as_u64().and_then(|i| p.lock().unwrap().remove(&i)) {
                    let _ = tx.send(v);
                }
            }
            p.lock().unwrap().clear(); // serveur parti : personne n'attend pour rien
        });
        Ok(Link::Pipe { child, stdin, pending, errors })
    }
    fn why(&self) -> String {
        match self {
            Link::Pipe { errors, .. } => {
                std::thread::sleep(Duration::from_millis(100));
                let e = errors.lock().unwrap();
                e.lines().rev().find(|l| !l.trim().is_empty()).map_or("le serveur s'est arrêté".into(), |l| crate::style::clean(l).chars().take(200).collect())
            }
            _ => GONE.into(),
        }
    }
}
/// L'adresse d'un serveur, telle qu'elle sera appelée.
pub fn address(conf: &Value) -> Option<String> {
    conf["url"].as_str().map(fill)
}
/// Ce qu'un serveur répond à qui n'est pas connecté : où se connecter, et avec quels droits.
pub fn hint(url: &str) -> Hint {
    let b = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}).to_string();
    let h = [("Content-Type".into(), "application/json".into()), ("Accept".into(), "application/json, text/event-stream".into())];
    api::send("POST", url, &h, Some(b.as_bytes()), Duration::from_secs(30), &Arc::default()).map(|a| Hint::of(a.header("www-authenticate"))).unwrap_or_default()
}
/// La session du serveur est finie : il faut se présenter de nouveau.
const LOST: &str = "session terminée";
const GONE: &str = "la connexion s'est arrêtée";

/// Lit un flux d'évènements jusqu'à ce que `f` rende une réponse.
fn events<T>(body: &mut dyn BufRead, mut f: impl FnMut(&str, String) -> Option<T>) -> Result<Option<T>, String> {
    let (mut line, mut kind, mut data) = (String::new(), String::new(), String::new());
    loop {
        line.clear();
        let n = body.read_line(&mut line).map_err(|e| e.to_string())?;
        let l = line.trim_end_matches(['\r', '\n']);
        if let Some(d) = l.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data += d.strip_prefix(' ').unwrap_or(d);
        } else if let Some(e) = l.strip_prefix("event:") {
            kind = e.trim().into();
        } else if l.is_empty() && !data.is_empty() {
            if let Some(r) = f(&std::mem::take(&mut kind), std::mem::take(&mut data)) {
                return Ok(Some(r));
            }
        }
        if n == 0 {
            return Ok(None);
        }
    }
}
impl Http {
    /// Une demande, avec le jeton de ce serveur s'il en a un. Refusé, il est renouvelé une fois.
    fn send(&self, method: &str, url: &str, accept: &str, body: Option<&Value>, wait: Duration, stop: &Arc<AtomicBool>, hint: &Mutex<Hint>) -> Result<api::Answer, String> {
        let own = self.head.iter().any(|h| h.0.eq_ignore_ascii_case("authorization"));
        let text = body.map(Value::to_string);
        let mut bad: Option<String> = None;
        loop {
            let mut h: Vec<(String, String)> = vec![("Accept".into(), accept.into()), ("MCP-Protocol-Version".into(), VERSION.into())];
            h.extend(text.iter().map(|_| ("Content-Type".into(), "application/json".into())));
            h.extend(self.head.iter().cloned());
            let s = self.session.lock().unwrap().clone();
            if !s.is_empty() {
                h.push(("Mcp-Session-Id".into(), s.clone()));
            }
            let key = if own { None } else { oauth::token(&self.url, bad.as_deref(), stop) };
            h.extend(key.iter().map(|t| ("Authorization".into(), format!("Bearer {t}"))));
            let a = api::send(method, url, &h, text.as_deref().map(str::as_bytes), wait, stop)?;
            match a.code {
                200..=299 => return Ok(a),
                401 | 403 if own => return Err("ce serveur refuse le jeton donné dans « headers »".into()),
                401 if key.is_some() && bad.is_none() => bad = key,
                c @ (401 | 403) => {
                    let h = Hint::of(a.header("www-authenticate"));
                    if c == 403 && h.scope.is_empty() {
                        return Err("accès refusé par ce serveur".into());
                    }
                    *hint.lock().unwrap() = h;
                    return Err(oauth::NEEDED.into());
                }
                404 if !s.is_empty() => return Err(LOST.into()),
                c => return Err(format!("erreur {c}")),
            }
        }
    }
    fn post(self: &Arc<Self>, body: &Value, wait: Duration, stop: &Arc<AtomicBool>, hint: &Mutex<Hint>) -> Result<Option<Value>, String> {
        let mut a = self.send("POST", &self.url, "application/json, text/event-stream", Some(body), wait, stop, hint)?;
        if !a.header("mcp-session-id").is_empty() {
            *self.session.lock().unwrap() = a.header("mcp-session-id").into();
        }
        if matches!(a.code, 202 | 204) || body["id"].is_null() {
            return Ok(None);
        }
        if !a.header("content-type").contains("event-stream") {
            return serde_json::from_slice(&a.all(20 << 20)?).map(Some).map_err(|_| "réponse illisible".into());
        }
        let r = events(&mut a.body, |_, d| {
            let v: Value = serde_json::from_str(&d).unwrap_or_default();
            if v["method"].is_string() {
                self.hear(v, &self.url);
                return None;
            }
            (v["id"] == body["id"]).then_some(v)
        })?;
        r.map(Some).ok_or("réponse coupée".into())
    }
    /// Une demande du serveur : notre réponse repart par une demande à nous.
    fn hear(self: &Arc<Self>, v: Value, to: &str) {
        let (me, to) = (self.clone(), to.to_owned());
        self.ears.hear(v, move |r| {
            std::thread::spawn(move || drop(me.send("POST", &to, "application/json, text/event-stream", Some(&r), Duration::from_secs(30), &Arc::default(), &Mutex::default())));
        });
    }
    fn stream(http: Arc<Http>, hint: &Mutex<Hint>) -> Result<Link, String> {
        let over: Arc<AtomicBool> = Arc::default();
        // Le flux reste ouvert aussi longtemps que le serveur sert.
        let mut a = http.send("GET", &http.url, "text/event-stream", None, Duration::from_secs(86_400), &over, hint)?;
        let pending = Pending::default();
        let (first, got) = mpsc::channel();
        let (p, h) = (pending.clone(), http.clone());
        std::thread::spawn(move || {
            let mut to = String::new();
            let _ = events(&mut a.body, |kind, d| {
                if kind == "endpoint" {
                    to = d.trim().to_owned();
                    let _ = first.send(to.clone());
                } else if let Ok(v) = serde_json::from_str::<Value>(&d) {
                    if v["method"].is_string() {
                        if let Ok(to) = near(&h.url, &to) {
                            h.hear(v, &to);
                        }
                    } else if let Some(tx) = v["id"].as_u64().and_then(|i| p.lock().unwrap().remove(&i)) {
                        let _ = tx.send(v);
                    }
                }
                None::<()>
            });
            p.lock().unwrap().clear();
        });
        let to = got.recv_timeout(Duration::from_secs(30)).map_err(|_| over.store(true, Relaxed)).map_err(|()| "ce serveur ne donne pas son adresse de réponse")?;
        let to = near(&http.url, &to).inspect_err(|_| over.store(true, Relaxed))?;
        Ok(Link::Sse { http, to, pending, over })
    }
}
/// L'adresse donnée par un ancien serveur : la même machine, sinon le jeton partirait ailleurs.
fn near(url: &str, to: &str) -> Result<String, String> {
    let i = url.find("://").map_or(0, |i| i + 3);
    let e = url[i..].find(['/', '?', '#']).map_or(url.len(), |x| i + x);
    let root = &url[..e];
    let at = if to.starts_with("http://") || to.starts_with("https://") {
        to.to_owned()
    } else if to.starts_with('/') && !to.starts_with("//") {
        format!("{root}{to}")
    } else {
        let dir = url[e..].split(['?', '#']).next().unwrap_or("").rsplit_once('/').map_or("", |x| x.0);
        format!("{root}{dir}/{to}")
    };
    let same = at.strip_prefix(root).is_some_and(|r| r.starts_with(['/', '?']));
    if same && at.bytes().all(|c| c.is_ascii_graphic() && c != b'\\') { Ok(at) } else { Err("ce serveur donne une adresse de réponse sur une autre machine".into()) }
}
/// Ce qu'un serveur peut nous demander.
fn reply(v: &Value, roots: &[PathBuf]) -> Option<Value> {
    let id = v.get("id")?;
    Some(match v["method"].as_str()? {
        "ping" => json!({"jsonrpc": "2.0", "id": id, "result": {}}),
        "roots/list" => json!({"jsonrpc": "2.0", "id": id, "result": {"roots": roots.iter().map(|r| json!({"uri": format!("file:///{}", r.to_string_lossy().replace('\\', "/").trim_start_matches('/')), "name": r.file_name().unwrap_or_default().to_string_lossy()})).collect::<Vec<_>>()}}),
        _ => json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "not supported"}}),
    })
}

impl Server {
    pub fn state(&self) -> State {
        self.state.lock().unwrap().clone()
    }
    pub fn tools(&self) -> Vec<Tool> {
        self.tools.lock().unwrap().clone()
    }
    pub fn resources(&self) -> Vec<(String, String)> {
        self.resources.lock().unwrap().clone()
    }
    /// Envoie sans attendre de réponse.
    fn push(&self, link: &Link, v: &Value, stop: &Arc<AtomicBool>) -> Result<(), String> {
        match link {
            Link::Pipe { stdin, .. } => writeln!(stdin.lock().unwrap(), "{v}").map_err(|_| link.why()),
            Link::Http(h) => h.post(v, Duration::from_secs(90), stop, &self.hint).map(drop),
            Link::Sse { http, to, .. } => http.send("POST", to, "application/json", Some(v), Duration::from_secs(90), stop, &self.hint).map(drop),
        }
    }
    fn ask(&self, link: &Link, method: &str, params: Value, wait: Duration, stop: &Arc<AtomicBool>) -> Result<Value, String> {
        let id = self.next.fetch_add(1, Relaxed) + 1;
        let body = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let v = match link {
            Link::Http(h) => h.post(&body, wait, stop, &self.hint)?.ok_or("réponse vide")?,
            Link::Pipe { pending, .. } | Link::Sse { pending, .. } => {
                let (tx, rx) = mpsc::channel();
                pending.lock().unwrap().insert(id, tx);
                if let Err(e) = self.push(link, &body, stop) {
                    pending.lock().unwrap().remove(&id);
                    return Err(e);
                }
                let t = Instant::now();
                loop {
                    match rx.recv_timeout(Duration::from_millis(50)) {
                        Ok(v) => break v,
                        Err(mpsc::RecvTimeoutError::Disconnected) => return Err(link.why()),
                        Err(_) if stop.load(Relaxed) || t.elapsed() > wait => {
                            pending.lock().unwrap().remove(&id);
                            let _ = self.push(link, &json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": id}}), &Arc::default());
                            return Err(if stop.load(Relaxed) { api::STOPPED.into() } else { format!("pas de réponse après {} s", wait.as_secs()) });
                        }
                        Err(_) => {}
                    }
                }
            }
        };
        match v.get("error").filter(|e| !e.is_null()) {
            Some(e) => Err(e["message"].as_str().unwrap_or("erreur").into()),
            None => Ok(v["result"].clone()),
        }
    }
    fn begin(self: &Arc<Self>, roots: Vec<PathBuf>, asker: Option<Asker>, told: Arc<dyn Fn() + Send + Sync>) -> Result<(), String> {
        let stop = Arc::default();
        let me = Arc::downgrade(self);
        let changed = Box::new(move || {
            // Plusieurs annonces de suite : une seule relecture.
            let Some(s) = me.upgrade().filter(|s| !s.stale.swap(true, Relaxed)) else { return };
            let told = told.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                s.stale.store(false, Relaxed);
                let link = s.link.lock().unwrap().clone();
                if let Some(l) = link
                    && s.learn(&l).is_ok()
                {
                    told();
                }
            });
        });
        let can_ask = asker.is_some();
        let link = Link::open(&self.conf, &self.cwd, Arc::new(Ears { name: self.name.clone(), roots, asker, changed }), &self.hint)?;
        // Le premier lancement par npx télécharge le serveur.
        let mut able = json!({"roots": {}});
        if can_ask {
            able["elicitation"] = json!({});
        }
        let hello = self.ask(&link, "initialize", json!({"protocolVersion": VERSION, "capabilities": able, "clientInfo": {"name": "cstudio-code", "version": env!("CARGO_PKG_VERSION")}}), LONG, &stop)?;
        self.push(&link, &json!({"jsonrpc": "2.0", "method": "notifications/initialized"}), &stop)?;
        *self.can.lock().unwrap() = hello["capabilities"].clone();
        self.learn(&link)?;
        *self.link.lock().unwrap() = Some(Arc::new(link));
        Ok(())
    }
    /// Relève les outils, les ressources et les demandes toutes faites.
    fn learn(&self, link: &Link) -> Result<(), String> {
        let stop = Arc::default();
        let can = self.can.lock().unwrap().clone();
        let mut tools = vec![];
        let all = |method: &str, key: &str| -> Result<Vec<Value>, String> {
            let (mut v, mut at) = (vec![], Value::Null);
            for _ in 0..50 {
                let r = self.ask(link, method, if at.is_null() { json!({}) } else { json!({"cursor": at}) }, LONG, &stop)?;
                v.extend(r[key].as_array().cloned().unwrap_or_default());
                at = r["nextCursor"].clone();
                if at.is_null() {
                    break;
                }
            }
            Ok(v)
        };
        let me = tidy(&self.name);
        let text = |v: &Value| crate::style::clean(v.as_str().unwrap_or(""));
        if can["tools"].is_object() {
            for t in all("tools/list", "tools")? {
                let name = text(&t["name"]);
                tools.push(Tool { full: format!("mcp__{me}__{}", tidy(&name)), name, what: text(&t["description"]), schema: if t["inputSchema"].is_object() { t["inputSchema"].clone() } else { json!({"type": "object", "properties": {}}) } });
            }
        }
        if can["resources"].is_object() {
            let l = all("resources/list", "resources").unwrap_or_default();
            *self.resources.lock().unwrap() = l.iter().map(|r| (text(&r["uri"]), text(&r["name"]))).collect();
            if !l.is_empty() {
                let list: Vec<String> = l.iter().take(40).map(|r| format!("{} ({})", text(&r["uri"]), text(&r["name"]))).collect();
                tools.push(Tool { full: format!("mcp__{me}__read_resource"), name: String::new(), what: format!("Read a resource of {}: {}", self.name, list.join(", ")), schema: json!({"type": "object", "properties": {"uri": {"type": "string"}}, "required": ["uri"]}) });
            }
        }
        if can["prompts"].is_object() {
            *self.prompts.lock().unwrap() = all("prompts/list", "prompts").unwrap_or_default().iter().map(|p| Prompt { full: format!("mcp__{me}__{}", tidy(&text(&p["name"]))), name: text(&p["name"]), what: text(&p["description"]), args: p["arguments"].as_array().into_iter().flatten().map(|a| text(&a["name"])).collect() }).collect();
        }
        *self.tools.lock().unwrap() = tools;
        Ok(())
    }
}

/// Le contenu d'une réponse, texte et première image.
fn content(v: &Value) -> (String, Option<String>) {
    let (mut t, mut img) = (vec![], None);
    for c in v.as_array().into_iter().flatten() {
        match c["type"].as_str() {
            Some("text") => t.push(c["text"].as_str().unwrap_or("").to_owned()),
            Some("image") if img.is_none() => {
                img = Some(format!("data:{};base64,{}", c["mimeType"].as_str().unwrap_or("image/png"), c["data"].as_str().unwrap_or("")));
                t.push("[image]".into());
            }
            Some("resource") => t.push(c["resource"]["text"].as_str().unwrap_or("[fichier]").to_owned()),
            Some("resource_link") => t.push(c["uri"].as_str().unwrap_or("").to_owned()),
            Some(k) => t.push(format!("[{k}]")),
            None => t.extend(c["text"].as_str().map(str::to_owned)),
        }
    }
    (crate::style::clean(&t.join("\n")), img)
}

impl Mcp {
    /// Remplace la liste des serveurs et démarre les nouveaux en arrière-plan. `ok` : l'utilisateur les a acceptés.
    pub fn set(self: &Arc<Self>, list: Vec<(String, Value, &'static str, State)>, cwd: &Path, told: Arc<dyn Fn() + Send + Sync>) {
        let mut l = self.servers.lock().unwrap();
        let old = std::mem::take(&mut *l);
        for (name, conf, from, st) in list {
            if let Some(s) = old.iter().find(|s| s.name == name && s.conf == conf && matches!(s.state(), State::Ready | State::Starting) && st == State::Starting) {
                l.push(s.clone());
                continue;
            }
            let s = Arc::new(Server { name, conf, from, state: Mutex::new(st.clone()), tools: Mutex::default(), prompts: Mutex::default(), resources: Mutex::default(), link: Mutex::default(), next: AtomicU64::new(0), cwd: cwd.into(), can: Mutex::default(), hint: Mutex::default(), stale: AtomicBool::new(false) });
            l.push(s.clone());
            if st == State::Starting {
                self.launch(s, told.clone());
            }
        }
    }
    fn launch(&self, s: Arc<Server>, told: Arc<dyn Fn() + Send + Sync>) {
        let (roots, asker) = (self.roots.lock().unwrap().clone(), self.asker.lock().unwrap().clone());
        std::thread::spawn(move || {
            for n in 0..5 {
                let r = s.begin(roots.clone(), asker.clone(), told.clone());
                let again = r.as_ref().is_err_and(|e| e != oauth::NEEDED && !e.starts_with("erreur 4") && address(&s.conf).is_some());
                *s.state.lock().unwrap() = match r {
                    Ok(()) => State::Ready,
                    Err(e) if e == oauth::NEEDED => State::Login,
                    Err(e) => State::Failed(e),
                };
                told();
                // Un serveur distant peut revenir : on réessaie de moins en moins souvent, tant qu'il est dans la liste.
                if !again {
                    break;
                }
                std::thread::sleep(Duration::from_secs(2 << n));
                if Arc::strong_count(&s) == 1 || !matches!(s.state(), State::Failed(_)) {
                    break;
                }
            }
        });
    }
    /// Se connecte par le navigateur, puis relance le serveur.
    pub fn login(&self, name: &str, open: bool, stop: &Arc<AtomicBool>, show: &dyn Fn(&str), typed: &dyn Fn() -> Option<String>) -> Result<(), String> {
        let s = self.servers.lock().unwrap().iter().find(|s| s.name == name).cloned().ok_or("serveur inconnu")?;
        let url = address(&s.conf).ok_or("ce serveur tourne sur ce PC : aucune connexion n'est nécessaire")?;
        let hint = s.hint.lock().unwrap().clone();
        oauth::login(&url, &s.conf, &hint, open, stop, show, typed)
    }
    /// Le contenu d'une ressource citée par « @serveur:adresse ».
    pub fn resource(&self, server: &str, uri: &str, stop: &Arc<AtomicBool>) -> Option<Result<String, String>> {
        let s = self.servers.lock().unwrap().iter().find(|s| s.name == server && s.state() == State::Ready).cloned()?;
        let link = s.link.lock().unwrap().clone()?;
        Some(s.ask(&link, "resources/read", json!({"uri": uri}), Duration::from_secs(60), stop).map(|r| content(&r["contents"]).0))
    }
    /// Serveur, adresse et nom de chaque ressource proposée.
    pub fn resources(&self) -> Vec<(String, String, String)> {
        self.servers.lock().unwrap().iter().filter(|s| s.state() == State::Ready).flat_map(|s| s.resources().into_iter().map(|(u, n)| (s.name.clone(), u, n))).collect()
    }
    pub fn restart(&self, name: &str, told: Arc<dyn Fn() + Send + Sync>) {
        if let Some(s) = self.servers.lock().unwrap().iter().find(|s| s.name == name).cloned() {
            *s.link.lock().unwrap() = None;
            *s.state.lock().unwrap() = State::Starting;
            self.launch(s, told);
        }
    }
    pub fn close(&self) {
        self.servers.lock().unwrap().clear();
    }
    /// Laisse aux serveurs le temps de se présenter.
    pub fn settle(&self, max: Duration, stop: &AtomicBool) {
        let t = Instant::now();
        while t.elapsed() < max && !stop.load(Relaxed) && self.servers.lock().unwrap().iter().any(|s| s.state() == State::Starting) {
            std::thread::sleep(Duration::from_millis(30));
        }
    }
    pub fn tools(&self) -> Vec<Tool> {
        self.servers.lock().unwrap().iter().filter(|s| s.state() == State::Ready).flat_map(|s| s.tools()).collect()
    }
    pub fn prompts(&self) -> Vec<Prompt> {
        self.servers.lock().unwrap().iter().flat_map(|s| s.prompts.lock().unwrap().clone()).collect()
    }
    pub fn call(&self, full: &str, args: &Value, limit: usize, stop: &Arc<AtomicBool>) -> Outcome {
        let hit = self.servers.lock().unwrap().iter().find_map(|s| Some((s.clone(), s.tools().into_iter().find(|t| t.full == full)?)));
        let Some((s, t)) = hit else { return Outcome::err(format!("no tool named {full}")) };
        let wait = Duration::from_secs(s.conf["timeout"].as_u64().map_or(600, |ms| (ms / 1000).clamp(1, 3600)));
        let go = || {
            let link = s.link.lock().unwrap().clone().ok_or(format!("{} is not connected", s.name))?;
            if t.name.is_empty() { s.ask(&link, "resources/read", args.clone(), wait, stop).map(|r| json!({"content": r["contents"]})) } else { s.ask(&link, "tools/call", json!({"name": t.name, "arguments": args}), wait, stop) }
        };
        let mut r = go();
        let lost = r.as_ref().err().filter(|e| *e == LOST || *e == GONE && address(&s.conf).is_some()).cloned();
        if let Some(e) = lost {
            // Le serveur a redémarré : se présenter de nouveau, une fois.
            let (roots, asker) = (self.roots.lock().unwrap().clone(), self.asker.lock().unwrap().clone());
            let back = s.begin(roots, asker, Arc::new(|| ()));
            // Un appel dont on ignore s'il a abouti n'est pas refait : il a peut-être déjà agi.
            r = if e == LOST { back.and_then(|()| go()) } else { Err("the connection was cut during the call: check whether it took effect before calling again".into()) };
        }
        if r.as_ref().is_err_and(|e| e == oauth::NEEDED) {
            *s.state.lock().unwrap() = State::Login;
            return Outcome::err(format!("{} asks the user to sign in again: they can do it with /mcp {}. Go on without it or stop there.", s.name, s.name));
        }
        match r {
            Err(e) => Outcome::err(e),
            Ok(r) => {
                let (mut text, image) = content(&r["content"]);
                if text.is_empty() && r["structuredContent"].is_object() {
                    text = r["structuredContent"].to_string();
                }
                Outcome { ok: r["isError"] != true, text: if text.is_empty() { "(empty result)".into() } else { trim(&text, limit) }, show: Show::Plain, image }
            }
        }
    }
    /// Le texte d'une demande toute faite proposée par un serveur.
    pub fn prompt(&self, full: &str, args: &[String]) -> Result<String, String> {
        let hit = self.servers.lock().unwrap().iter().find_map(|s| { let p = s.prompts.lock().unwrap().iter().find(|p| p.full == full).cloned()?; Some((s.clone(), p)) });
        let (s, p) = hit.ok_or("demande inconnue")?;
        let link = s.link.lock().unwrap().clone().ok_or("serveur arrêté")?;
        let a: serde_json::Map<String, Value> = p.args.iter().cloned().zip(args.iter().map(|a| a.clone().into())).collect();
        let r = s.ask(&link, "prompts/get", json!({"name": p.name, "arguments": a}), Duration::from_secs(60), &Arc::default())?;
        Ok(r["messages"].as_array().into_iter().flatten().map(|m| content(&if m["content"].is_array() { m["content"].clone() } else { json!([m["content"]]) }).0).collect::<Vec<_>>().join("\n\n"))
    }
    /// Les outils qui répondent le mieux à ces mots.
    pub fn search(&self, q: &str, n: usize) -> Vec<Tool> {
        let words: Vec<String> = q.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() > 1).map(str::to_owned).collect();
        let mut l: Vec<(usize, Tool)> = self.tools().into_iter().map(|t| { let (a, b) = (t.full.to_lowercase(), t.what.to_lowercase()); (words.iter().map(|w| 3 * a.contains(w.as_str()) as usize + b.contains(w.as_str()) as usize).sum(), t) }).filter(|x| x.0 > 0 || words.is_empty()).collect();
        l.sort_by(|a, b| b.0.cmp(&a.0));
        l.into_iter().take(n).map(|x| x.1).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_answers() {
        if crate::tools::shell_name() != "Bash" {
            return;
        }
        // Un serveur minimal, en shell : une réponse par ligne reçue.
        let script = r#"while read -r l; do id=$(echo "$l" | sed 's/.*"id":\([0-9]*\).*/\1/'); case "$l" in
*'"initialize"'*) echo '{"jsonrpc":"2.0","id":99,"method":"ping"}'; echo '{"jsonrpc":"2.0","id":'$id',"result":{"capabilities":{"tools":{}}}}';;
*tools/list*) echo '{"jsonrpc":"2.0","id":'$id',"result":{"tools":[{"name":"dire bonjour","description":"Salue","inputSchema":{"type":"object"}}]}}';;
*tools/call*) echo '{"jsonrpc":"2.0","id":'$id',"result":{"content":[{"type":"text","text":"bonjour"}]}}';;
esac; done"#;
        let m = Arc::new(Mcp::default());
        let conf = json!({"command": crate::tools::bash().unwrap(), "args": ["-c", script]});
        let bad = json!({"command": "programme-inexistant"});
        m.set(vec![("essai".into(), conf, "projet", State::Starting), ("absent".into(), bad.clone(), "projet", State::Starting), ("neuf".into(), bad, "projet", State::Waiting)], &std::env::temp_dir(), Arc::new(|| ()));
        m.settle(Duration::from_secs(20), &AtomicBool::new(false));
        let st: Vec<State> = m.servers.lock().unwrap().iter().map(|s| s.state()).collect();
        assert!(st[0] == State::Ready && matches!(st[1], State::Failed(_)) && st[2] == State::Waiting, "{st:?}");
        let r = m.call("mcp__essai__dire_bonjour", &json!({}), 1000, &Arc::default());
        assert_eq!((r.ok, r.text.as_str()), (true, "bonjour"));
        assert_eq!(m.search("saluer bonjour", 5).len(), 1);
    }

    /// L'ancien transport : les réponses reviennent par un flux ouvert au départ.
    #[test]
    fn an_old_server_answers_through_its_stream() {
        use std::io::{BufRead, BufReader, Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/sse", l.local_addr().unwrap());
        std::thread::spawn(move || {
            let mut flow: Option<std::net::TcpStream> = None;
            for mut c in l.incoming().flatten() {
                let mut r = BufReader::new(c.try_clone().unwrap());
                let (mut first, mut line, mut n) = (String::new(), String::new(), 0);
                while r.read_line(&mut line).unwrap_or(0) > 2 {
                    if first.is_empty() {
                        first = line.clone();
                    }
                    if let Some(v) = line.to_lowercase().strip_prefix("content-length:") {
                        n = v.trim().parse().unwrap();
                    }
                    line.clear();
                }
                if first.starts_with("GET /sse") {
                    let _ = write!(c, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nevent: endpoint\ndata: /poste?s=1\n\n");
                    flow = Some(c);
                    continue;
                }
                let mut b = vec![0; n];
                r.read_exact(&mut b).unwrap();
                let v: Value = serde_json::from_slice(&b).unwrap_or_default();
                let ok = first.starts_with("POST /poste?s=1");
                let _ = write!(c, "HTTP/1.1 {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", if ok { "202 Accepted" } else { "405 Method Not Allowed" });
                let out = match v["method"].as_str().unwrap_or("") {
                    "initialize" => json!({"capabilities": {"tools": {}}}),
                    "tools/list" => json!({"tools": [{"name": "dire", "inputSchema": {"type": "object"}}]}),
                    "tools/call" => json!({"content": [{"type": "text", "text": "par le flux"}]}),
                    _ => continue,
                };
                if let (true, Some(f)) = (ok, &mut flow) {
                    let _ = write!(f, "event: message\ndata: {}\n\n", json!({"jsonrpc": "2.0", "id": v["id"], "result": out}));
                }
            }
        });
        let m = Arc::new(Mcp::default());
        m.set(vec![("vieux".into(), json!({"type": "sse", "url": url}), "projet", State::Starting)], &std::env::temp_dir(), Arc::new(|| ()));
        m.settle(Duration::from_secs(20), &AtomicBool::new(false));
        let st = m.servers.lock().unwrap()[0].state();
        assert!(st == State::Ready, "{st:?}");
        assert_eq!(m.call("mcp__vieux__dire", &json!({}), 1000, &Arc::default()).text, "par le flux");
    }

    #[test]
    fn variables_have_defaults() {
        assert_eq!(fill("a${CSCODE_RIEN:-b}c${CSCODE_RIEN}d${"), "abcd${");
    }
}
