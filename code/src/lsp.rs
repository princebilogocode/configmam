//! Serveurs de langage (LSP) : les erreurs d'un fichier dès qu'il est modifié, et la recherche exacte dans le code.

use crate::conf;
use crate::tools::{Outcome, Show, trim};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant, SystemTime};

/// Serveurs répandus : nom, programme, arguments, extensions et langages. Employés s'ils sont déjà installés sur ce PC.
const KNOWN: [(&str, &str, &[&str], &[(&str, &str)]); 12] = [
    ("rust", "rust-analyzer", &[], &[("rs", "rust")]),
    ("typescript", "typescript-language-server", &["--stdio"], &[("ts", "typescript"), ("tsx", "typescriptreact"), ("js", "javascript"), ("jsx", "javascriptreact"), ("mjs", "javascript"), ("cjs", "javascript"), ("mts", "typescript"), ("cts", "typescript")]),
    ("python", "pyright-langserver", &["--stdio"], &[("py", "python"), ("pyi", "python")]),
    ("go", "gopls", &["serve"], &[("go", "go")]),
    ("c", "clangd", &[], &[("c", "c"), ("h", "c"), ("cc", "cpp"), ("cpp", "cpp"), ("cxx", "cpp"), ("hpp", "cpp")]),
    ("php", "intelephense", &["--stdio"], &[("php", "php")]),
    ("ruby", "ruby-lsp", &[], &[("rb", "ruby")]),
    ("csharp", "csharp-ls", &[], &[("cs", "csharp")]),
    ("lua", "lua-language-server", &[], &[("lua", "lua")]),
    ("swift", "sourcekit-lsp", &[], &[("swift", "swift")]),
    ("kotlin", "kotlin-lsp", &["--stdio"], &[("kt", "kotlin"), ("kts", "kotlin")]),
    ("zig", "zls", &[], &[("zig", "zig")]),
];
const BIG: usize = 4 << 20;

/// Un serveur, tel qu'une extension ou les réglages le décrivent.
#[derive(Clone, PartialEq, Debug)]
pub struct Def {
    pub name: String,
    pub from: &'static str,
    command: String,
    args: Vec<String>,
    env: Vec<(String, String)>,
    /// Extension sans le point, langage.
    ext: Vec<(String, String)>,
    init: Value,
    settings: Value,
    start: Duration,
}
impl Def {
    /// Même format que les extensions de Claude Code : `command`, `args`, `extensionToLanguage`…
    pub fn read(name: &str, v: &Value, from: &'static str) -> Option<Def> {
        let ext: Vec<(String, String)> = v["extensionToLanguage"].as_object()?.iter().filter_map(|(k, l)| Some((k.trim_start_matches('.').to_lowercase(), l.as_str()?.to_owned()))).collect();
        Some(Def {
            name: name.into(),
            from,
            command: crate::mcp::fill(v["command"].as_str().filter(|c| !c.trim().is_empty())?),
            args: v["args"].as_array().into_iter().flatten().filter_map(Value::as_str).map(crate::mcp::fill).collect(),
            env: v["env"].as_object().into_iter().flatten().filter_map(|(k, v)| Some((k.clone(), crate::mcp::fill(v.as_str()?)))).collect(),
            ext: Some(ext).filter(|e| !e.is_empty())?,
            init: v["initializationOptions"].clone(),
            settings: v["settings"].clone(),
            start: Duration::from_millis(v["startupTimeout"].as_u64().unwrap_or(60_000).clamp(1000, 600_000)),
        })
    }
    /// Les serveurs répandus présents sur ce PC.
    pub fn known() -> Vec<Def> {
        KNOWN.iter().filter(|k| installed(k.1).is_some()).filter_map(|(n, c, a, e)| Def::read(n, &json!({"command": c, "args": a, "extensionToLanguage": e.iter().map(|(x, l)| (x.to_string(), json!(l))).collect::<serde_json::Map<_, _>>()}), "installé sur ce PC")).collect()
    }
}
/// Où se trouve un programme, s'il est sur ce PC.
pub(crate) fn installed(name: &str) -> Option<PathBuf> {
    if cfg!(windows) {
        return Some(crate::mcp::which(name)).filter(|p| p.is_absolute());
    }
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(name)).find(|p| p.is_file())
}

#[derive(Clone, PartialEq, Debug)]
pub enum State {
    /// Démarrera au premier fichier de son langage.
    Idle,
    Starting,
    Ready,
    Failed(String),
}
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Diag {
    /// 1 : erreur, 2 : avertissement.
    level: u64,
    text: String,
    code: String,
    line: u64,
    col: u64,
}
impl Diag {
    /// La ligne bouge à chaque modification : elle ne dit pas si un problème est nouveau.
    fn key(&self) -> (u64, String, String) {
        (self.level, self.text.clone(), self.code.clone())
    }
}
#[derive(Default)]
struct File {
    path: PathBuf,
    list: Vec<Diag>,
    /// Problèmes déjà là avant nos modifications, ou déjà signalés.
    known: HashSet<(u64, String, String)>,
    /// Nombre d'envois reçus du serveur.
    turn: u64,
    ours: bool,
}
#[derive(Default)]
struct Found {
    files: Mutex<HashMap<String, File>>,
    news: Condvar,
}

struct Wire {
    child: Mutex<Child>,
    stdin: Mutex<ChildStdin>,
    pending: Mutex<HashMap<u64, mpsc::Sender<Value>>>,
    next: AtomicU64,
    gone: AtomicBool,
    /// Travaux annoncés par le serveur, comme la lecture du projet.
    busy: Mutex<HashSet<String>>,
    settings: Value,
    root: PathBuf,
}
impl Drop for Wire {
    fn drop(&mut self) {
        crate::mcp::end(&mut self.child.lock().unwrap());
    }
}
struct Doc {
    path: PathBuf,
    version: i64,
    stamp: Option<(SystemTime, u64)>,
    text: String,
}
pub struct Server {
    pub def: Def,
    root: PathBuf,
    state: Mutex<State>,
    change: Condvar,
    wire: Mutex<Option<Arc<Wire>>>,
    docs: Mutex<HashMap<String, Doc>>,
    found: Arc<Found>,
    falls: AtomicU64,
}

/// `file:///D:/un%20dossier/a.rs`.
fn uri(p: &Path) -> String {
    let t = p.to_string_lossy().replace('\\', "/");
    let t: String = t.bytes().map(|c| if c.is_ascii_alphanumeric() || b"-._~/:".contains(&c) { (c as char).to_string() } else { format!("%{c:02X}") }).collect();
    if t.starts_with('/') { format!("file://{t}") } else { format!("file:///{t}") }
}
fn path(uri: &str) -> Option<PathBuf> {
    let t = crate::tools::percent(uri.strip_prefix("file://")?);
    let drive = t.as_bytes().get(2) == Some(&b':');
    // `file://serveur/x` est une autre machine.
    t.starts_with('/').then(|| if drive { conf::tidy(Path::new(&format!("{}{}", t[1..2].to_uppercase(), &t[2..]))) } else { conf::tidy(Path::new(&t)) })
}
fn key(p: &Path) -> String {
    let t = p.to_string_lossy().replace('\\', "/");
    if cfg!(windows) { t.to_lowercase() } else { t }
}
fn stamp(p: &Path) -> Option<(SystemTime, u64)> {
    p.metadata().ok().and_then(|m| Some((m.modified().ok()?, m.len())))
}
fn text(p: &Path) -> Option<String> {
    if conf::remote(p) || p.metadata().ok()?.len() as usize > BIG {
        return None;
    }
    String::from_utf8(std::fs::read(p).ok()?).ok()
}

/// Un message : en-têtes, ligne vide, corps.
fn receive(r: &mut impl BufRead) -> Option<Value> {
    let mut size = 0usize;
    loop {
        let mut l = String::new();
        if r.by_ref().take(8192).read_line(&mut l).ok()? == 0 {
            return None;
        }
        let l = l.trim();
        if l.is_empty() {
            if size > 0 {
                break;
            }
            continue;
        }
        if let Some((k, v)) = l.split_once(':')
            && k.eq_ignore_ascii_case("content-length")
        {
            size = v.trim().parse().ok().filter(|n| *n <= 64 << 20)?;
        }
    }
    let mut b = vec![0; size];
    r.read_exact(&mut b).ok()?;
    Some(serde_json::from_slice(&b).unwrap_or(Value::Null))
}

impl Wire {
    fn write(&self, v: &Value) -> Result<(), String> {
        let b = v.to_string();
        let mut w = self.stdin.lock().unwrap();
        write!(w, "Content-Length: {}\r\n\r\n{b}", b.len()).and_then(|()| w.flush()).map_err(|_| "the language server has stopped".into())
    }
    fn tell(&self, method: &str, params: Value) -> Result<(), String> {
        self.write(&json!({"jsonrpc": "2.0", "method": method, "params": params}))
    }
    fn ask(&self, method: &str, params: Value, max: Duration, stop: &AtomicBool) -> Result<Value, String> {
        let id = self.next.fetch_add(1, Relaxed) + 1;
        let (tx, rx) = mpsc::channel();
        self.pending.lock().unwrap().insert(id, tx);
        let r = self.write(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let t = Instant::now();
        let r = r.and_then(|()| {
            loop {
                match rx.recv_timeout(Duration::from_millis(50)) {
                    Ok(v) if v["error"].is_object() => return Err(v["error"]["message"].as_str().unwrap_or("refused").chars().take(300).collect()),
                    Ok(mut v) => return Ok(v["result"].take()),
                    Err(mpsc::RecvTimeoutError::Disconnected) => return Err("the language server has stopped".into()),
                    Err(_) if self.gone.load(Relaxed) => return Err("the language server has stopped".into()),
                    Err(_) if stop.load(Relaxed) => return Err("interrupted".into()),
                    Err(_) if t.elapsed() > max => return Err("the language server does not answer".into()),
                    Err(_) => {}
                }
            }
        });
        if self.pending.lock().unwrap().remove(&id).is_some() {
            let _ = self.tell("$/cancelRequest", json!({"id": id}));
        }
        r
    }
    /// Ce que le serveur envoie sans qu'on l'ait demandé.
    fn hear(&self, v: &Value, found: &Found) {
        let p = &v["params"];
        if v["id"].is_null() {
            match v["method"].as_str() {
                Some("textDocument/publishDiagnostics") => found.publish(p),
                Some("$/progress") => {
                    let t = p["token"].to_string();
                    match p["value"]["kind"].as_str() {
                        Some("begin") => drop(self.busy.lock().unwrap().insert(t)),
                        Some("end") => drop(self.busy.lock().unwrap().remove(&t)),
                        _ => {}
                    }
                }
                _ => {}
            }
            return;
        }
        let mut out = json!({"jsonrpc": "2.0", "id": v["id"], "result": null});
        match v["method"].as_str().unwrap_or("") {
            "workspace/configuration" => {
                out["result"] = p["items"].as_array().into_iter().flatten().map(|i| i["section"].as_str().unwrap_or("").split('.').filter(|s| !s.is_empty()).fold(&self.settings, |v, k| &v[k]).clone()).collect();
            }
            "workspace/workspaceFolders" => out["result"] = json!([{"uri": uri(&self.root), "name": "projet"}]),
            // Un serveur ne modifie pas les fichiers : seul l'outil le fait, avec accord.
            "workspace/applyEdit" => out["result"] = json!({"applied": false}),
            "client/registerCapability" | "client/unregisterCapability" | "window/workDoneProgress/create" | "window/showMessageRequest" => {}
            m if m.ends_with("/refresh") => {}
            m => {
                out = json!({"jsonrpc": "2.0", "id": v["id"], "error": {"code": -32601, "message": format!("{m} is not supported")}});
            }
        }
        let _ = self.write(&out);
    }
}
impl Found {
    fn publish(&self, p: &Value) {
        let Some(at) = p["uri"].as_str().and_then(path) else { return };
        let list: Vec<Diag> = p["diagnostics"]
            .as_array()
            .into_iter()
            .flatten()
            .take(500)
            .map(|d| Diag {
                level: d["severity"].as_u64().unwrap_or(1),
                text: d["message"].as_str().unwrap_or("").chars().take(500).collect(),
                code: d["code"].as_str().map_or_else(|| d["code"].as_i64().map_or(String::new(), |n| n.to_string()), str::to_owned),
                line: d["range"]["start"]["line"].as_u64().unwrap_or(0) + 1,
                col: d["range"]["start"]["character"].as_u64().unwrap_or(0) + 1,
            })
            .collect();
        let mut g = self.files.lock().unwrap();
        // Rien de modifié encore : ces problèmes ne viennent pas de nous.
        let fresh = !g.values().any(|f| f.ours);
        let f = g.entry(key(&at)).or_insert_with(|| File { path: at, ..Default::default() });
        // Un problème corrigé, s'il revient, est de nouveau à signaler.
        f.known.retain(|k| list.iter().any(|d| d.key() == *k));
        if fresh {
            f.known.extend(list.iter().map(Diag::key));
        }
        f.list = list;
        f.turn += 1;
        drop(g);
        self.news.notify_all();
    }
    fn turn(&self, k: &str) -> u64 {
        self.files.lock().unwrap().get(k).map_or(0, |f| f.turn)
    }
    /// Attend un envoi plus récent que `turn` pour ce fichier, puis un court silence : certains serveurs en envoient plusieurs.
    fn wait(&self, k: &str, turn: u64, max: Duration, stop: &AtomicBool) {
        let (t, mut last) = (Instant::now(), None);
        let mut g = self.files.lock().unwrap();
        while t.elapsed() < max && !stop.load(Relaxed) {
            let now = g.get(k).map_or(0, |f| f.turn);
            // Un premier envoi vide précède souvent le vrai : TypeScript vérifie la forme, puis les types.
            let quiet = if g.get(k).is_some_and(|f| f.list.iter().any(|d| !f.known.contains(&d.key()))) { 200 } else { 900 };
            match last {
                Some((n, at)) if n == now => {
                    if Instant::elapsed(&at) > Duration::from_millis(quiet) {
                        return;
                    }
                }
                _ if now > turn => last = Some((now, Instant::now())),
                _ => {}
            }
            g = self.news.wait_timeout(g, Duration::from_millis(40)).unwrap().0;
        }
    }
}

impl Server {
    pub fn state(&self) -> State {
        self.state.lock().unwrap().clone()
    }
    fn set(&self, s: State) {
        *self.state.lock().unwrap() = s;
        self.change.notify_all();
    }
    /// Le serveur, démarré si besoin. `max` : le temps qu'on accepte d'attendre.
    fn ready(self: &Arc<Self>, max: Duration, stop: &AtomicBool) -> Option<Arc<Wire>> {
        let t = Instant::now();
        let mut g = self.state.lock().unwrap();
        loop {
            match &*g {
                State::Ready => {
                    let w = self.wire.lock().unwrap().clone();
                    if w.as_ref().is_some_and(|w| !w.gone.load(Relaxed)) {
                        return w;
                    }
                    // Tombé : relancé trois fois au plus.
                    self.docs.lock().unwrap().clear();
                    *self.wire.lock().unwrap() = None;
                    *g = if self.falls.fetch_add(1, Relaxed) < 3 { State::Idle } else { State::Failed("il s'arrête sans cesse".into()) };
                }
                State::Failed(_) => return None,
                State::Idle => {
                    *g = State::Starting;
                    let s = self.clone();
                    std::thread::spawn(move || match s.open() {
                        Ok(w) => {
                            *s.wire.lock().unwrap() = Some(w);
                            s.set(State::Ready);
                        }
                        Err(e) => s.set(State::Failed(e)),
                    });
                }
                State::Starting => {
                    if t.elapsed() >= max || stop.load(Relaxed) {
                        return None;
                    }
                    g = self.change.wait_timeout(g, Duration::from_millis(50)).unwrap().0;
                }
            }
        }
    }
    fn open(&self) -> Result<Arc<Wire>, String> {
        let d = &self.def;
        let mut c = Command::new(crate::mcp::which(&d.command));
        c.args(&d.args).envs(d.env.iter().cloned()).current_dir(&self.root).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x0800_0000);
        }
        let mut child = c.spawn().map_err(|e| format!("{} ne démarre pas : {e}", d.command))?;
        let (stdin, out, err) = (child.stdin.take().unwrap(), child.stdout.take().unwrap(), child.stderr.take().unwrap());
        let wire = Arc::new(Wire { child: Mutex::new(child), stdin: Mutex::new(stdin), pending: Mutex::default(), next: AtomicU64::new(0), gone: AtomicBool::new(false), busy: Mutex::default(), settings: d.settings.clone(), root: self.root.clone() });
        let last = Arc::new(Mutex::new(String::new()));
        let l = last.clone();
        std::thread::spawn(move || {
            for x in BufReader::new(err).split(b'\n').map_while(Result::ok) {
                let t = crate::style::clean(&String::from_utf8_lossy(&x));
                if !t.trim().is_empty() {
                    *l.lock().unwrap() = t.trim().chars().take(200).collect();
                }
            }
        });
        let (w, found) = (Arc::downgrade(&wire), self.found.clone());
        std::thread::spawn(move || {
            let mut r = BufReader::new(out);
            while let Some(v) = receive(&mut r) {
                let Some(w) = w.upgrade() else { return };
                if v["method"].is_string() {
                    w.hear(&v, &found);
                } else if let Some(tx) = v["id"].as_u64().and_then(|i| w.pending.lock().unwrap().remove(&i)) {
                    let _ = tx.send(v);
                }
            }
            if let Some(w) = w.upgrade() {
                w.gone.store(true, Relaxed);
                w.pending.lock().unwrap().clear();
            }
        });
        let kinds: Vec<u64> = (1..=26).collect();
        let hello = json!({
            "processId": std::process::id(), "clientInfo": {"name": "cstudio-code", "version": env!("CARGO_PKG_VERSION")},
            "rootUri": uri(&self.root), "rootPath": self.root, "workspaceFolders": [{"uri": uri(&self.root), "name": "projet"}],
            "initializationOptions": d.init,
            "capabilities": {
                "general": {"positionEncodings": ["utf-16"]},
                "window": {"workDoneProgress": true},
                "workspace": {"configuration": true, "workspaceFolders": true, "didChangeConfiguration": {}, "symbol": {"symbolKind": {"valueSet": kinds}}},
                "textDocument": {
                    "synchronization": {"didSave": true}, "publishDiagnostics": {"versionSupport": true}, "hover": {"contentFormat": ["markdown", "plaintext"]},
                    "definition": {"linkSupport": true}, "implementation": {"linkSupport": true}, "references": {}, "callHierarchy": {},
                    "documentSymbol": {"hierarchicalDocumentSymbolSupport": true, "symbolKind": {"valueSet": kinds}}
                }
            }
        });
        wire.ask("initialize", hello, d.start, &AtomicBool::new(false)).map_err(|e| {
            std::thread::sleep(Duration::from_millis(100));
            let l = last.lock().unwrap();
            if l.is_empty() { e } else { l.clone() }
        })?;
        wire.tell("initialized", json!({}))?;
        if !d.settings.is_null() {
            wire.tell("workspace/didChangeConfiguration", json!({"settings": d.settings}))?;
        }
        Ok(wire)
    }
    /// Donne au serveur le contenu actuel du fichier. Vrai si quelque chose est parti.
    fn sync(&self, w: &Wire, p: &Path) -> bool {
        let k = key(p);
        let Some(t) = text(p) else { return false };
        let mut docs = self.docs.lock().unwrap();
        let now = stamp(p);
        let doc = json!({"uri": uri(p)});
        if let Some(d) = docs.get_mut(&k) {
            d.stamp = now;
            if d.text == t {
                return false;
            }
            d.version += 1;
            let _ = w.tell("textDocument/didChange", json!({"textDocument": {"uri": uri(p), "version": d.version}, "contentChanges": [{"text": t}]}));
            let _ = w.tell("textDocument/didSave", json!({"textDocument": doc, "text": t}));
            d.text = t;
            return true;
        }
        if docs.len() >= 60
            && let Some(old) = docs.iter().min_by_key(|d| d.1.stamp.map(|s| s.0)).map(|d| d.0.clone())
            && let Some(d) = docs.remove(&old)
        {
            let _ = w.tell("textDocument/didClose", json!({"textDocument": {"uri": uri(&d.path)}}));
        }
        let lang = self.language(p).unwrap_or("plaintext");
        let _ = w.tell("textDocument/didOpen", json!({"textDocument": {"uri": uri(p), "languageId": lang, "version": 1, "text": t}}));
        docs.insert(k, Doc { path: p.into(), version: 1, stamp: now, text: t });
        true
    }
    /// Les fichiers ouverts, changés depuis par une commande ou par l'utilisateur.
    fn refresh(&self, w: &Wire) {
        let l: Vec<PathBuf> = self.docs.lock().unwrap().values().filter(|d| stamp(&d.path) != d.stamp).map(|d| d.path.clone()).collect();
        for p in l {
            if p.is_file() {
                self.sync(w, &p);
            } else if self.docs.lock().unwrap().remove(&key(&p)).is_some() {
                let _ = w.tell("textDocument/didClose", json!({"textDocument": {"uri": uri(&p)}}));
            }
        }
    }
    fn language(&self, p: &Path) -> Option<&str> {
        let e = p.extension()?.to_str()?.to_lowercase();
        self.def.ext.iter().find(|x| x.0 == e).map(|x| x.1.as_str())
    }
}

/// Les serveurs de cette session.
#[derive(Default)]
pub struct Lsp {
    pub servers: Mutex<Vec<Arc<Server>>>,
}
impl Lsp {
    /// Un serveur inchangé continue de tourner.
    pub fn set(&self, defs: Vec<Def>, root: &Path) {
        let mut g = self.servers.lock().unwrap();
        let old = std::mem::take(&mut *g);
        for d in defs {
            if g.iter().any(|s| s.def.name == d.name) {
                continue;
            }
            g.push(match old.iter().find(|s| s.def == d && s.root == root && !matches!(s.state(), State::Failed(_))) {
                Some(s) => s.clone(),
                None => Arc::new(Server { def: d, root: root.into(), state: Mutex::new(State::Idle), change: Condvar::new(), wire: Mutex::default(), docs: Mutex::default(), found: Arc::default(), falls: AtomicU64::new(0) }),
            });
        }
    }
    pub fn any(&self) -> bool {
        !self.servers.lock().unwrap().is_empty()
    }
    pub fn close(&self) {
        self.servers.lock().unwrap().clear();
    }
    fn of(&self, p: &Path) -> Option<Arc<Server>> {
        self.servers.lock().unwrap().iter().find(|s| s.language(p).is_some()).cloned()
    }
    /// Un fichier vient d'être lu : son serveur se prépare, sans faire attendre.
    pub fn seen(&self, p: &Path) {
        let Some(s) = self.of(p) else { return };
        let p = p.to_path_buf();
        std::thread::spawn(move || {
            if let Some(w) = s.ready(s.def.start, &AtomicBool::new(false)) {
                s.sync(&w, &p);
            }
        });
    }
    /// Avant une modification : les problèmes déjà là ne seront pas mis sur son compte.
    pub fn before(&self, p: &Path, stop: &AtomicBool) {
        let Some(s) = self.of(p).filter(|_| p.is_file()) else { return };
        let Some(w) = s.ready(Duration::from_secs(8), stop) else { return };
        let k = key(p);
        let turn = s.found.turn(&k);
        s.sync(&w, p);
        if turn == 0 {
            s.found.wait(&k, 0, Duration::from_secs(4), stop);
        }
        let mut g = s.found.files.lock().unwrap();
        if let Some(f) = g.get_mut(&k).filter(|f| !f.ours) {
            f.known = f.list.iter().map(Diag::key).collect();
        }
    }
    /// Après une modification : ce que le serveur trouve de nouveau, dans ce fichier et dans les autres.
    pub fn after(&self, p: &Path, stop: &AtomicBool) {
        let Some(s) = self.of(p) else { return };
        let k = key(p);
        s.found.files.lock().unwrap().entry(k.clone()).or_insert_with(|| File { path: p.into(), ..Default::default() }).ours = true;
        let Some(w) = s.ready(Duration::from_secs(8), stop) else { return };
        let turn = s.found.turn(&k);
        if s.sync(&w, p) {
            s.found.wait(&k, turn, Duration::from_secs(4), stop);
        }
    }
    /// Les problèmes pas encore signalés. Un serveur lent les donne plus tard : ils partent avec le résultat suivant.
    pub fn news(&self, hide: &dyn Fn(&Path) -> bool) -> Vec<(PathBuf, Diag)> {
        let mut out = vec![];
        for s in self.servers.lock().unwrap().iter() {
            for f in s.found.files.lock().unwrap().values_mut() {
                // Ailleurs que dans les fichiers modifiés, seules les erreurs comptent.
                let worst = if f.ours { 2 } else { 1 };
                for d in &f.list {
                    if d.level <= worst && f.known.insert(d.key()) && !hide(&f.path) {
                        out.push((f.path.clone(), d.clone()));
                    }
                }
            }
        }
        out.sort_by(|a, b| (a.1.level, &a.0, a.1.line).cmp(&(b.1.level, &b.0, b.1.line)));
        out
    }

    /// L'outil `LSP`.
    pub fn call(&self, a: &Value, cwd: &Path, limit: usize, hide: &dyn Fn(&Path) -> bool, stop: &AtomicBool) -> Outcome {
        self.look(a, cwd, limit, hide, stop).unwrap_or_else(Outcome::err)
    }
    fn look(&self, a: &Value, cwd: &Path, limit: usize, hide: &dyn Fn(&Path) -> bool, stop: &AtomicBool) -> Result<Outcome, String> {
        let t = |k: &str| a[k].as_str().unwrap_or("");
        let n = |k: &str| a[k].as_u64().or_else(|| a[k].as_str()?.trim().parse().ok()).filter(|n| *n > 0);
        let op = t("operation");
        let p = conf::resolve(cwd, t("file_path"));
        if !p.is_file() {
            return Err(format!("{} does not exist", conf::short(&p, cwd)));
        }
        let s = self.of(&p).ok_or_else(|| format!("no language server for {}; use Grep", p.extension().map_or("this file".into(), |e| format!(".{} files", e.to_string_lossy()))))?;
        let w = s.ready(s.def.start, stop).ok_or_else(|| match s.state() {
            State::Failed(e) => format!("the language server {} does not work ({e}); use Grep", s.def.name),
            _ => "the language server is still starting; use Grep for now".to_owned(),
        })?;
        s.sync(&w, &p);
        s.refresh(&w);
        let body = text(&p).ok_or("not a text file")?;
        let doc = json!({"uri": uri(&p)});
        let at = |need: bool| -> Result<Value, String> {
            let (line, col) = match place(&body, n("line"), n("character"), t("symbol")) {
                Some(x) => x,
                None if need && t("symbol").is_empty() => return Err("give symbol (its name), or line and character".into()),
                None => return Err(format!("{} is not in {}", t("symbol"), conf::short(&p, cwd))),
            };
            Ok(json!({"textDocument": doc, "position": {"line": line, "character": col}}))
        };
        let (method, params) = match op {
            "goToDefinition" => ("textDocument/definition", at(true)?),
            "goToImplementation" => ("textDocument/implementation", at(true)?),
            "findReferences" => ("textDocument/references", { let mut p = at(true)?; p["context"] = json!({"includeDeclaration": true}); p }),
            "hover" => ("textDocument/hover", at(true)?),
            "documentSymbol" => ("textDocument/documentSymbol", json!({"textDocument": doc})),
            "workspaceSymbol" => ("workspace/symbol", json!({"query": if t("query").is_empty() { t("symbol") } else { t("query") }})),
            "incomingCalls" | "outgoingCalls" | "prepareCallHierarchy" => ("textDocument/prepareCallHierarchy", at(true)?),
            o => return Err(format!("unknown operation {o}: use goToDefinition, findReferences, hover, documentSymbol, workspaceSymbol, goToImplementation, incomingCalls or outgoingCalls")),
        };
        // Un serveur qui lit encore le projet répond « rien » : on lui en laisse le temps.
        let start = Instant::now();
        let ask = |m: &str, p: Value| -> Result<Value, String> {
            loop {
                let r = w.ask(m, p.clone(), Duration::from_secs(60), stop);
                let empty = match &r {
                    Ok(v) => v.is_null() || v.as_array().is_some_and(Vec::is_empty),
                    Err(e) => e.contains("modified") || e.contains("cancel"),
                };
                let young = start.elapsed() < Duration::from_millis(1500) || !w.busy.lock().unwrap().is_empty();
                if !empty || !young || start.elapsed() > Duration::from_secs(45) || stop.load(Relaxed) || w.gone.load(Relaxed) {
                    return r;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        };
        let v = ask(method, params)?;
        let mut files: HashMap<PathBuf, Vec<String>> = HashMap::new();
        let mut source = |p: &Path, line: u64| -> String {
            let l = files.entry(p.into()).or_insert_with(|| text(p).unwrap_or_default().lines().map(str::to_owned).collect());
            l.get(line as usize).map(|l| l.trim().chars().take(160).collect()).unwrap_or_default()
        };
        let (mut out, mut outside) = (vec![], 0);
        // Une bibliothèque hors du projet : sa place est donnée, pas son contenu.
        let mut spot = |u: &Value, r: &Value, name: &str| {
            let Some(f) = u.as_str().and_then(path) else { return };
            if hide(&f) {
                outside += 1;
                return;
            }
            let (l, c) = (r["start"]["line"].as_u64().unwrap_or(0), r["start"]["character"].as_u64().unwrap_or(0));
            let src = if conf::within(&f, &s.root) { source(&f, l) } else { String::new() };
            out.push(format!("{}:{}:{}{}  {src}", conf::short(&f, cwd), l + 1, c + 1, if name.is_empty() { String::new() } else { format!("  {name}") }).trim_end().to_owned());
        };
        match op {
            "hover" => {
                let c = &v["contents"];
                let one = |c: &Value| c.as_str().or(c["value"].as_str()).unwrap_or("").trim().to_owned();
                let t = c.as_array().map_or_else(|| one(c), |l| l.iter().map(one).collect::<Vec<_>>().join("\n"));
                return Ok(Outcome::ok(if t.is_empty() { "Nothing known here.".into() } else { trim(&t, limit) }, Show::Found(!t.is_empty() as usize, "résultats")));
            }
            "documentSymbol" => {
                for x in v.as_array().into_iter().flatten() {
                    symbols(x, 0, &mut out);
                }
            }
            "workspaceSymbol" => {
                for x in v.as_array().into_iter().flatten().take(200) {
                    spot(&x["location"]["uri"], &x["location"]["range"], &format!("{} {}", kind(&x["kind"]), x["name"].as_str().unwrap_or("")));
                }
            }
            "incomingCalls" | "outgoingCalls" | "prepareCallHierarchy" => {
                for i in v.as_array().into_iter().flatten().take(5) {
                    if op == "prepareCallHierarchy" {
                        spot(&i["uri"], &i["selectionRange"], &format!("{} {}", kind(&i["kind"]), i["name"].as_str().unwrap_or("")));
                        continue;
                    }
                    let (m, side) = if op == "incomingCalls" { ("callHierarchy/incomingCalls", "from") } else { ("callHierarchy/outgoingCalls", "to") };
                    for c in w.ask(m, json!({"item": i}), Duration::from_secs(60), stop)?.as_array().into_iter().flatten() {
                        let x = &c[side];
                        spot(&x["uri"], &x["selectionRange"], &format!("{} {}", kind(&x["kind"]), x["name"].as_str().unwrap_or("")));
                    }
                }
            }
            _ => {
                let one = [v.clone()];
                for x in v.as_array().map_or(if v.is_object() { &one[..] } else { &[] }, |l| l) {
                    if x["targetUri"].is_string() { spot(&x["targetUri"], &x["targetSelectionRange"], "") } else { spot(&x["uri"], &x["range"], "") }
                }
            }
        }
        out.dedup();
        let n = out.len();
        let mut t = if n == 0 { "Nothing found.".into() } else { trim(&out.join("\n"), limit) };
        if outside > 0 {
            t += &format!("\n[{outside} more in files that may not be read]");
        }
        Ok(Outcome::ok(t, Show::Found(n, "résultats")))
    }
}

/// Où se trouve ce qu'on cherche, comptées comme le veut le protocole : ligne depuis 0, colonne en unités UTF-16.
fn place(t: &str, line: Option<u64>, col: Option<u64>, name: &str) -> Option<(usize, usize)> {
    // `Classe.méthode` ou `module::fonction` : c'est le dernier nom qui compte.
    let name = name.trim().trim_end_matches("()").rsplit(['.', ':']).next().unwrap_or("");
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let find = |l: &str| l.match_indices(name).find(|(i, _)| !l[..*i].ends_with(word) && !l[i + name.len()..].starts_with(word)).map(|(i, _)| l[..i].encode_utf16().count());
    let lines: Vec<&str> = t.lines().collect();
    let at = line.map(|n| n as usize - 1).filter(|n| *n < lines.len());
    if !name.is_empty() {
        // Le numéro donné peut être un peu faux : la ligne la plus proche où le nom apparaît.
        let mut l: Vec<(usize, usize)> = lines.iter().enumerate().filter_map(|(i, l)| Some((i, find(l)?))).collect();
        if let Some(a) = at {
            l.sort_by_key(|x| x.0.abs_diff(a));
        }
        return l.first().copied();
    }
    let l = lines[at?];
    let c = col? as usize - 1;
    Some((at?, l.chars().take(c).map(char::len_utf16).sum()))
}
fn kind(v: &Value) -> &'static str {
    ["file", "module", "namespace", "package", "class", "method", "property", "field", "constructor", "enum", "interface", "function", "variable", "constant", "string", "number", "boolean", "array", "object", "key", "null", "enum member", "struct", "event", "operator", "type parameter"].get((v.as_u64().unwrap_or(13) as usize).wrapping_sub(1)).copied().unwrap_or("symbol")
}
fn symbols(x: &Value, deep: usize, out: &mut Vec<String>) {
    if deep > 8 || out.len() > 2000 {
        return;
    }
    let r = if x["range"].is_object() { &x["range"] } else { &x["location"]["range"] };
    let line = |k: &str| r[k]["line"].as_u64().unwrap_or(0) + 1;
    out.push(format!("{}{} {}  lines {}-{}", "  ".repeat(deep), kind(&x["kind"]), x["name"].as_str().unwrap_or(""), line("start"), line("end")));
    for c in x["children"].as_array().into_iter().flatten() {
        symbols(c, deep + 1, out);
    }
}
/// Les problèmes, pour le modèle et pour l'écran.
pub fn tell(l: &[(PathBuf, Diag)], cwd: &Path) -> Vec<String> {
    l.iter().map(|(p, d)| format!("{}:{}:{} {}: {}{}", conf::short(p, cwd), d.line, d.col, if d.level == 1 { "error" } else { "warning" }, d.text.split_whitespace().collect::<Vec<_>>().join(" "), if d.code.is_empty() { String::new() } else { format!(" [{}]", d.code) })).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_and_places() {
        let p = if cfg!(windows) { PathBuf::from(r"D:\un dossier\é.rs") } else { PathBuf::from("/un dossier/é.rs") };
        assert_eq!(path(&uri(&p)).unwrap(), p);
        if cfg!(windows) {
            assert_eq!(path("file:///d%3A/x/a.py").unwrap(), PathBuf::from(r"D:\x\a.py"));
        }
        assert!(path("file://ailleurs/x").is_none() && path("https://x").is_none());
        let t = "fn aide() {}\nlet 𝒳 = aide(); // aides\n";
        assert_eq!(place(t, None, None, "aide"), Some((0, 3)));
        assert_eq!(place(t, Some(2), None, "aide()"), Some((1, 9)));
        assert_eq!(place(t, Some(2), Some(9), ""), Some((1, 9)));
        assert_eq!((place(t, None, None, "absent"), place(t, Some(1), None, "")), (None, None));
    }
    #[test]
    fn only_new_problems_are_told() {
        let f = Found::default();
        let send = |l: &[(&str, u64)]| f.publish(&json!({"uri": "file:///p/a.py", "diagnostics": l.iter().map(|(m, n)| json!({"message": m, "severity": 1, "range": {"start": {"line": n, "character": 0}}})).collect::<Vec<_>>()}));
        send(&[("vieux", 3)]);
        f.files.lock().unwrap().values_mut().for_each(|f| f.ours = true);
        send(&[("vieux", 5), ("neuf", 1)]);
        let l = Lsp::default();
        let d = Def::read("x", &json!({"command": "x", "extensionToLanguage": {".py": "python"}}), "essai").unwrap();
        l.set(vec![d], Path::new("/p"));
        let s = l.servers.lock().unwrap()[0].clone();
        *s.found.files.lock().unwrap() = std::mem::take(&mut *f.files.lock().unwrap());
        let texts = |l: Vec<(PathBuf, Diag)>| l.into_iter().map(|d| d.1.text).collect::<Vec<_>>();
        assert_eq!(texts(l.news(&|_| false)), ["neuf"]);
        assert!(l.news(&|_| false).is_empty());
    }
    #[test]
    fn messages_are_framed() {
        let mut r = BufReader::new(&b"Content-Length: 7\r\nX: y\r\n\r\n{\"a\":1}Content-Length: 2\r\n\r\n{}"[..]);
        assert_eq!(receive(&mut r), Some(json!({"a": 1})));
        assert_eq!((receive(&mut r), receive(&mut r)), (Some(json!({})), None));
        assert!(Def::read("x", &json!({"command": "x"}), "").is_none());
    }
    /// Avec les vrais serveurs présents sur ce PC : `cargo test -p cscode real_servers -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn real_servers() {
        let d = std::env::temp_dir().join(format!("cscode-lsp é {}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let d = conf::real(&d);
        std::fs::write(d.join("calc.py"), "def aide(x: int) -> int:\n    return x + 1\n\nvieux: int = 'a'\n").unwrap();
        std::fs::write(d.join("main.py"), "from calc import aide\n\nprint(aide(2))\n").unwrap();
        std::fs::write(d.join("a.ts"), "export function salut(n: number): string { return 'a' + n }\nsalut(1)\n").unwrap();
        std::fs::write(d.join("tsconfig.json"), "{\"compilerOptions\":{\"strict\":true},\"include\":[\"*.ts\"]}").unwrap();
        let (l, no, stop) = (Lsp::default(), |_: &Path| false, AtomicBool::new(false));
        l.set(Def::known(), &d);
        println!("trouvés : {:?}", l.servers.lock().unwrap().iter().map(|s| s.def.name.clone()).collect::<Vec<_>>());
        let edit = |f: &str, from: &str, to: &str| {
            let p = d.join(f);
            let t = Instant::now();
            l.before(&p, &stop);
            std::fs::write(&p, std::fs::read_to_string(&p).unwrap().replace(from, to)).unwrap();
            l.after(&p, &stop);
            let n = tell(&l.news(&no), &d);
            println!("{f} après {:.1} s : {n:#?}", t.elapsed().as_secs_f32());
            n
        };
        let ask = |v: Value| {
            let t = Instant::now();
            let o = l.call(&v, &d, 5000, &no, &stop);
            println!("{v} en {:.1} s :\n{}\n", t.elapsed().as_secs_f32(), o.text);
            assert!(o.ok);
            o.text
        };
        if l.of(Path::new("a.py")).is_some() {
            assert!(edit("calc.py", "return x + 1", "return x + 1  # suite").is_empty());
            let n = edit("calc.py", "return x + 1", "return str(x)");
            assert!(n.len() == 1 && n[0].starts_with("calc.py:2:"));
            assert!(edit("calc.py", "return str(x)", "return x").is_empty());
            assert!(ask(json!({"operation": "goToDefinition", "file_path": "main.py", "symbol": "aide"})).starts_with("calc.py:1:5  def aide"));
            assert_eq!(ask(json!({"operation": "findReferences", "file_path": "calc.py", "symbol": "aide"})).lines().count(), 3);
            assert!(ask(json!({"operation": "hover", "file_path": "main.py", "line": 3, "character": 7})).contains("(x: int) -> int"));
            assert!(ask(json!({"operation": "documentSymbol", "file_path": "calc.py"})).contains("function aide"));
            ask(json!({"operation": "workspaceSymbol", "file_path": "calc.py", "query": "aide"}));
            ask(json!({"operation": "incomingCalls", "file_path": "calc.py", "symbol": "aide"}));
        }
        if l.of(Path::new("a.ts")).is_some() {
            let n = edit("a.ts", "salut(1)", "salut('b')").len();
            println!("{:?}", l.of(Path::new("a.ts")).unwrap().state());
            assert_eq!(n, 1);
            assert!(ask(json!({"operation": "goToDefinition", "file_path": "a.ts", "symbol": "salut", "line": 2})).starts_with("a.ts:1:17"));
        }
        l.close();
        let _ = std::fs::remove_dir_all(&d);
    }
}
