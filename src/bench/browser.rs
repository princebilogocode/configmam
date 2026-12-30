//! Exécution à l'écart : le code et les pages écrits par un modèle ne tournent que dans un navigateur sans fenêtre,
//! avec son bac à sable, un profil jetable et le réseau coupé.

use super::check;
use crate::studio::media;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::{Duration, Instant};

pub const ABSENT: &str = "Il faut Edge, Chrome, Brave ou Chromium pour exécuter ce que le modèle écrit sans risque pour le PC.";
/// Rien ne sort et rien n'entre : ni réseau, ni fichier, ni autre page.
pub const POLICY: &str = "default-src 'none'; script-src 'unsafe-inline' 'unsafe-eval' blob:; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; media-src data: blob:; worker-src blob:; form-action 'none'; base-uri 'none'; webrtc 'block'";
const PRELUDE: &str = include_str!("page.js");

pub fn find() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let roots = ["ProgramFiles(x86)", "ProgramFiles", "LOCALAPPDATA"].into_iter().filter_map(std::env::var_os).map(PathBuf::from).collect::<Vec<_>>();
        ["Microsoft\\Edge\\Application\\msedge.exe", "Google\\Chrome\\Application\\chrome.exe", "BraveSoftware\\Brave-Browser\\Application\\brave.exe", "Chromium\\Application\\chrome.exe"].iter().flat_map(|e| roots.iter().map(move |r| r.join(e))).find(|p| p.is_file())
    }
    #[cfg(target_os = "macos")]
    {
        ["Google Chrome", "Microsoft Edge", "Brave Browser", "Chromium"].iter().map(|n| PathBuf::from(format!("/Applications/{n}.app/Contents/MacOS/{n}"))).find(|p| p.is_file())
    }
}

pub fn escape(t: &str) -> String {
    t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}
/// Une valeur JSON posée dans un script sans pouvoir en refermer la balise.
fn inline(v: &Value) -> String {
    v.to_string().replace('<', "\\u003c").replace('\u{2028}', "\\u2028").replace('\u{2029}', "\\u2029")
}
/// Le contenu d'un cadre isolé : règles, préparation, puis la page du modèle.
pub fn framed(page: &str) -> String {
    format!("<!DOCTYPE html><meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"{POLICY}\"><script>{PRELUDE}</script>{page}")
}

fn unbase64(t: &str) -> Vec<u8> {
    let (mut out, mut n, mut k) = (Vec::with_capacity(t.len() * 3 / 4), 0u32, 0);
    for c in t.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => continue,
        };
        n = n << 6 | v as u32;
        k += 6;
        if k >= 8 {
            k -= 8;
            out.push((n >> k) as u8);
        }
    }
    out
}

/// Efface les profils jetables laissés par une fermeture brutale.
pub fn sweep() {
    for d in std::fs::read_dir(std::env::temp_dir()).into_iter().flatten().flatten() {
        let old = d.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e > Duration::from_secs(86_400)));
        if old && d.file_name().to_string_lossy().starts_with("configmam-essai-") {
            let _ = std::fs::remove_dir_all(d.path());
        }
    }
}

/// Un navigateur sans fenêtre, piloté par son protocole de mise au point. Tout s'arrête et s'efface avec lui.
pub struct Browser {
    child: std::process::Child,
    bound: Option<cstudio::os::Bound>,
    ws: Option<BufReader<TcpStream>>,
    dir: PathBuf,
    next: u64,
}
impl Drop for Browser {
    fn drop(&mut self) {
        self.ws = None;
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.bound = None; // emporte ses autres processus
        for _ in 0..20 {
            if std::fs::remove_dir_all(&self.dir).is_ok() || !self.dir.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}
impl Browser {
    pub fn open((w, h): (u32, u32)) -> Result<Browser, String> {
        let exe = find().ok_or(ABSENT)?;
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!("configmam-essai-{}-{}-{}", std::process::id(), media::stamp(), NEXT.fetch_add(1, Relaxed)));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let mut c = crate::win::hidden(exe);
        c.arg(format!("--user-data-dir={}", dir.join("profil").display())).args([
            "--headless=new", "--remote-debugging-port=0", "--no-first-run", "--no-default-browser-check", "--disable-extensions", "--disable-sync", "--disable-background-networking", "--disable-component-update",
            "--disable-default-apps", "--disable-client-side-phishing-detection", "--disable-breakpad", "--mute-audio", "--hide-scrollbars", "--site-per-process", "--enable-unsafe-swiftshader",
            // Tout passe par un relais qui n'existe pas, et aucun nom ne se résout.
            "--proxy-server=127.0.0.1:9", "--proxy-bypass-list=<-loopback>", "--host-resolver-rules=MAP * ~NOTFOUND", "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
        ]);
        c.arg(format!("--window-size={w},{h}")).arg("about:blank");
        cstudio::os::quiet(&mut c);
        let child = c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map_err(|e| format!("Le navigateur ne démarre pas : {e}"))?;
        let bound = cstudio::os::bind(&child);
        let mut b = Browser { child, bound, ws: None, dir, next: 0 };
        // Un gros modèle en mémoire peut retarder l'ouverture de près d'une minute.
        const START: u64 = 90;
        let t = Instant::now();
        let port = loop {
            let told = std::fs::read_to_string(b.dir.join("profil").join("DevToolsActivePort")).ok().and_then(|t| t.lines().next()?.parse::<u16>().ok());
            if let Some(p) = told {
                break p;
            }
            if t.elapsed() > Duration::from_secs(START) {
                return Err("Le navigateur ne répond pas.".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        let path = loop {
            match target(port) {
                Some(p) => break p,
                None if t.elapsed() > Duration::from_secs(START) => return Err("Le navigateur n'ouvre pas de page.".into()),
                None => std::thread::sleep(Duration::from_millis(100)),
            }
        };
        b.ws = Some(dial(port, &path)?);
        b.call("Page.enable", json!({}), 30)?;
        b.call("Emulation.setDeviceMetricsOverride", json!({"width": w, "height": h, "deviceScaleFactor": 1, "mobile": false}), 30)?;
        Ok(b)
    }

    pub fn call(&mut self, method: &str, params: Value, secs: u64) -> Result<Value, String> {
        self.next += 1;
        let id = self.next;
        let ws = self.ws.as_mut().ok_or("Navigateur fermé.")?;
        push(ws.get_mut(), json!({"id": id, "method": method, "params": params}).to_string().as_bytes()).map_err(|e| e.to_string())?;
        let end = Instant::now() + Duration::from_secs(secs);
        loop {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err("trop long".into());
            }
            let _ = ws.get_ref().set_read_timeout(Some(left));
            let b = pull(ws).map_err(|e| if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) { "trop long".to_owned() } else { e.to_string() })?;
            let v: Value = serde_json::from_slice(&b).unwrap_or_default();
            if v["id"] == id {
                return match v["error"]["message"].as_str() {
                    Some(e) => Err(e.into()),
                    None => Ok(v["result"].clone()),
                };
            }
        }
    }
    /// Ouvre une page de notre fabrication, écrite dans le dossier jetable.
    pub fn show(&mut self, html: &str) -> Result<(), String> {
        let f = self.dir.join("page.html");
        std::fs::write(&f, html).map_err(|e| e.to_string())?;
        self.goto(&f)
    }
    pub fn goto(&mut self, f: &Path) -> Result<(), String> {
        let url = format!("file:///{}", f.display().to_string().replace('\\', "/").trim_start_matches('/').replace('%', "%25").replace(' ', "%20").replace('#', "%23").replace('?', "%3F"));
        let r = self.call("Page.navigate", json!({"url": url}), 20)?;
        if let Some(e) = r["errorText"].as_str().filter(|e| !e.is_empty()) {
            return Err(e.into());
        }
        let t = Instant::now();
        while self.eval("document.readyState+location.protocol")?.as_str().is_none_or(|s| !(s.starts_with("complete") && s.ends_with("file:"))) {
            if t.elapsed() > Duration::from_secs(20) {
                return Err("La page ne s'ouvre pas.".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(())
    }
    pub fn eval(&mut self, js: &str) -> Result<Value, String> {
        Ok(self.call("Runtime.evaluate", json!({"expression": js, "returnByValue": true}), 10)?["result"]["value"].clone())
    }
    pub fn shot(&mut self, to: &Path) -> Result<(), String> {
        let v = self.call("Page.captureScreenshot", json!({"format": "png"}), 20)?;
        std::fs::write(to, unbase64(v["data"].as_str().unwrap_or(""))).map_err(|e| e.to_string())
    }
    pub fn pdf(&mut self, to: &Path) -> Result<(), String> {
        let v = self.call("Page.printToPDF", json!({"printBackground": true, "preferCSSPageSize": true}), 120)?;
        std::fs::write(to, unbase64(v["data"].as_str().unwrap_or(""))).map_err(|e| e.to_string())
    }
}

/// L'adresse de la page ouverte au démarrage.
fn target(port: u16) -> Option<String> {
    let mut c = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_secs(2)).ok()?;
    c.set_read_timeout(Some(Duration::from_secs(3))).ok()?;
    write!(c, "GET /json/list HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n").ok()?;
    let mut r = BufReader::new(c);
    let (mut l, mut n) = (String::new(), 0usize);
    while r.read_line(&mut l).ok()? > 2 {
        if let Some(x) = l.to_ascii_lowercase().strip_prefix("content-length:") {
            n = x.trim().parse().ok()?;
        }
        l.clear();
    }
    let mut b = vec![0; n.min(1 << 20)];
    r.read_exact(&mut b).ok()?;
    let v: Value = serde_json::from_slice(&b).ok()?;
    let url = v.as_array()?.iter().find(|t| t["type"] == "page")?["webSocketDebuggerUrl"].as_str()?.to_owned();
    Some(url[url.find("/devtools")?..].to_owned())
}
fn dial(port: u16, path: &str) -> Result<BufReader<TcpStream>, String> {
    let e = |e: std::io::Error| e.to_string();
    let mut c = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_secs(5)).map_err(e)?;
    c.set_read_timeout(Some(Duration::from_secs(10))).map_err(e)?;
    write!(c, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: Y29uZmlnbWFtLWVzc2FpIQ==\r\n\r\n").map_err(e)?;
    let mut r = BufReader::new(c);
    let mut l = String::new();
    r.read_line(&mut l).map_err(e)?;
    if !l.contains(" 101 ") {
        return Err("Le navigateur refuse la connexion.".into());
    }
    while l.len() > 2 {
        l.clear();
        r.read_line(&mut l).map_err(e)?;
    }
    Ok(r)
}
fn push(w: &mut TcpStream, b: &[u8]) -> std::io::Result<()> {
    let mut f = vec![0x81];
    match b.len() {
        n @ 0..126 => f.push(0x80 | n as u8),
        n @ 126..65536 => {
            f.push(0x80 | 126);
            f.extend((n as u16).to_be_bytes());
        }
        n => {
            f.push(0x80 | 127);
            f.extend((n as u64).to_be_bytes());
        }
    }
    let mask = [0x37, 0xfa, 0x21, 0x3d];
    f.extend(mask);
    f.extend(b.iter().enumerate().map(|(i, x)| x ^ mask[i % 4]));
    w.write_all(&f)
}
/// Un message entier, morceaux réunis.
fn pull(r: &mut impl Read) -> std::io::Result<Vec<u8>> {
    let mut all = vec![];
    loop {
        let mut h = [0; 2];
        r.read_exact(&mut h)?;
        let n = match h[1] & 127 {
            126 => {
                let mut b = [0; 2];
                r.read_exact(&mut b)?;
                u16::from_be_bytes(b) as usize
            }
            127 => {
                let mut b = [0; 8];
                r.read_exact(&mut b)?;
                u64::from_be_bytes(b) as usize
            }
            n => n as usize,
        };
        if n > 256 << 20 {
            return Err(std::io::Error::other("message trop grand"));
        }
        let mut b = vec![0; n];
        r.read_exact(&mut b)?;
        match h[0] & 15 {
            0..=2 => all.extend(b),
            8 => return Err(std::io::Error::other("Le navigateur s'est fermé.")),
            _ => continue,
        }
        if h[0] & 128 != 0 {
            return Ok(all);
        }
    }
}

/// Une page qui garde un cadre isolé, et note ce qu'il dit.
fn harness(inner: &str) -> String {
    format!(
        "<!DOCTYPE html><meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"{POLICY}\"><style>body{{margin:0}}iframe{{border:0;width:100vw;height:100vh;display:block;background:#fff}}</style><script>window.said=[];addEventListener('message',e=>{{const f=document.querySelector('iframe');if(f&&e.source===f.contentWindow&&said.length<200)said.push(e.data)}})</script><iframe sandbox=\"allow-scripts\" srcdoc=\"{}\"></iframe>",
        escape(inner)
    )
}
/// Ce que le cadre a dit, relu jusqu'à ce que `done` soit content, ou que rien de nouveau ne vienne pendant `secs`.
/// Un PC occupé met du temps à ouvrir le cadre : l'attente du premier mot est plus longue.
fn listen(b: &mut Browser, secs: f32, done: impl Fn(&[Value]) -> bool) -> Vec<Value> {
    let (mut t, mut seen) = (Instant::now(), 0);
    loop {
        let v: Vec<Value> = b.eval("JSON.stringify(said)").ok().and_then(|v| serde_json::from_str(v.as_str()?).ok()).unwrap_or_default();
        if v.len() > seen {
            (t, seen) = (Instant::now(), v.len());
        }
        if done(&v) || t.elapsed().as_secs_f32() > if seen == 0 { 25.0 } else { secs } {
            return v;
        }
        std::thread::sleep(Duration::from_millis(60));
    }
}

/// Appelle la fonction `name` du modèle sur chaque cas. Rend, pour chacun, la réussite et ce qui a été obtenu.
pub fn run_js(answer: &str, name: &str, cases: &[(&str, &str)]) -> Result<Vec<(bool, String)>, String> {
    let code = check::block(answer, &["js", "javascript", "jsx", "ts", "typescript"]);
    let code = code.lines().map(|l| l.strip_prefix("export default ").or(l.strip_prefix("export ")).unwrap_or(l)).collect::<Vec<_>>().join("\n");
    let list: Vec<Value> = cases.iter().map(|(a, _)| serde_json::from_str(a).unwrap_or_default()).collect();
    let page = format!(
        "<!DOCTYPE html><meta charset=\"utf-8\"><script>const CODE={},CASES={},NAME={};
const flat=v=>v&&typeof v==='object'?Array.isArray(v)?v.map(flat):Object.fromEntries(Object.entries(v instanceof Map?Object.fromEntries(v):v).sort((a,b)=>a[0]<b[0]?-1:1).map(([k,x])=>[k,flat(x)])):v===undefined?null:v;
parent.postMessage({{hi:1}},'*');
(async()=>{{let f;try{{f=(0,eval)('var module={{exports:{{}}}},exports=module.exports;'+CODE+'\\n;typeof '+NAME+\"==='function'?\"+NAME+':undefined')}}catch(e){{return parent.postMessage({{broken:String(e)}},'*')}}
if(!f)return parent.postMessage({{broken:'la fonction '+NAME+' est absente'}},'*');
for(let i=0;i<CASES.length;i++){{let got;try{{got=JSON.stringify(flat(await f(...CASES[i])))}}catch(e){{got='erreur : '+e}}parent.postMessage({{i,got:String(got).slice(0,2000)}},'*');await new Promise(r=>setTimeout(r))}}}})()</script>",
        inline(&code.into()),
        inline(&list.into()),
        inline(&name.into())
    );
    let mut b = Browser::open((640, 480))?;
    b.show(&harness(&page))?;
    let said = listen(&mut b, 8.0, |v| v.iter().any(|m| !m["broken"].is_null()) || v.iter().filter(|m| m["i"].is_u64()).count() >= cases.len());
    if let Some(e) = said.iter().find_map(|m| m["broken"].as_str()) {
        return Ok(cases.iter().map(|_| (false, e.chars().take(200).collect())).collect());
    }
    Ok(cases
        .iter()
        .enumerate()
        .map(|(i, (_, want))| {
            let Some(got) = said.iter().find(|m| m["i"] == i).and_then(|m| m["got"].as_str()) else { return (false, "trop lent, ou une boucle sans fin".into()) };
            // Comparaison des valeurs : l'ordre des clés d'un objet ne compte pas.
            let same = serde_json::from_str::<Value>(got).ok() == serde_json::from_str::<Value>(want).ok();
            (same, got.chars().take(200).collect())
        })
        .collect())
}

/// Ouvre la page d'un modèle, l'essaie, et la photographie. Rend les vérifications.
pub fn try_page(page: &str, probe: &str, shot: &Path) -> Result<Vec<(String, bool)>, String> {
    let mut b = Browser::open((1000, 700))?;
    b.show(&harness(&framed(page)))?;
    listen(&mut b, 6.0, |v| v.iter().any(|m| m["ready"] == true));
    std::thread::sleep(Duration::from_millis(500));
    b.eval(&format!("document.querySelector('iframe').contentWindow.postMessage({{probe:{}}},'*')", inline(&probe.into())))?;
    let said = listen(&mut b, 10.0, |v| v.iter().any(|m| m.get("facts").is_some()));
    let errors: Vec<&str> = said.iter().filter_map(|m| m["error"].as_str()).collect();
    let mut facts = vec![(errors.first().map_or("Elle s'ouvre sans erreur".into(), |e| format!("Erreur : {e}")), errors.is_empty())];
    match said.iter().find_map(|m| m["facts"].as_array()) {
        Some(l) => facts.extend(l.iter().filter_map(|f| Some((f[0].as_str()?.to_owned(), f[1].as_bool()?)))),
        None => facts.push(("Elle répond quand on l'essaie".into(), false)),
    }
    // Une page bloquée ne se laisse pas photographier : les vérifications restent.
    if b.shot(shot).is_ok() {
        let flat = media::picture(shot, 96).is_none_or(|i| i.pixels().iter().all(|c| *c == i.pixels()[0]));
        facts.insert(1, ("Elle affiche quelque chose".into(), !flat));
    }
    Ok(facts)
}

/// Une page qui met plusieurs projets côte à côte, chacun dans son cadre isolé, pour les essayer en vrai.
pub fn side_by_side(title: &str, pages: &[(String, String)]) -> String {
    let cells: String = pages.iter().map(|(n, p)| format!("<section><h2>{}</h2><iframe sandbox=\"allow-scripts\" srcdoc=\"{}\"></iframe></section>", escape(n), escape(&framed(p)))).collect();
    format!(
        "<!DOCTYPE html><html lang=\"fr\"><meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"{POLICY}\"><title>{0}</title><style>body{{margin:0;background:#101718;color:#e9f0ef;font:15px 'Segoe UI',system-ui,sans-serif}}h1{{font-size:18px;margin:14px 16px 4px}}p{{margin:0 16px 10px;color:#9aabaa}}main{{display:grid;grid-template-columns:repeat(auto-fit,minmax(min(460px,100%),1fr));gap:12px;padding:0 16px 16px}}h2{{font-size:14px;margin:0 0 6px}}iframe{{width:100%;height:calc(100vh - 130px);min-height:420px;border:0;border-radius:8px;background:#fff}}</style><h1>{0}</h1><p>Clique dans un cadre pour y jouer. Chaque page est isolée : elle n'a accès ni à tes fichiers, ni à Internet.</p><main>{cells}</main></html>",
        escape(title)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_escapes_its_frame() {
        assert!(!inline(&json!("</script><script>alert(1)")).contains('<'));
        let h = harness(&framed("<p title='a\"b'></iframe><script>1</script>"));
        assert_eq!(h.matches("</iframe>").count(), 1);
        let s = side_by_side("<b>", &[("</h2><script>x</script>".into(), "\"></iframe><script>y</script>".into())]);
        assert!(!s.contains("<script>") && s.contains("sandbox=\"allow-scripts\"") && !s.contains("allow-same-origin"));
        assert_eq!(unbase64("TWFueQ=="), b"Many");
    }

    /// Les solutions justes passent, les fausses non, une boucle sans fin est arrêtée. Sans navigateur, rien à essayer.
    #[test]
    fn model_code_really_runs() {
        if find().is_none() {
            return;
        }
        let of = |id: &str| match &super::super::epreuves::find(id).unwrap().asks[0].check {
            check::Check::Js(n, c) => (*n, c.clone()),
            _ => panic!(),
        };
        let score = |id: &str, code: &str| {
            let (n, c) = of(id);
            run_js(code, n, &c).unwrap().iter().map(|r| r.0).collect::<Vec<_>>()
        };
        assert_eq!(score("x-pair", "```js\nexport const estPair = n => n % 2 === 0;\n```"), [true; 4]);
        assert_eq!(score("x-pair", "function estPair(n){ return n % 2 === 1 }"), [false, false, false, true]);
        assert_eq!(score("x-compte", "function compterMots(t){const r={};for(const m of t.toLowerCase().split(/ +/))if(m)r[m]=(r[m]||0)+1;return r}"), [true; 4]);
        assert_eq!(score("x-bug", "function plusGrand(t){return t.length?Math.max(...t):null}"), [true; 4]);
        assert_eq!(score("x-romain", "function romain(n){let s='';for(const [v,t] of [[1000,'M'],[900,'CM'],[500,'D'],[400,'CD'],[100,'C'],[90,'XC'],[50,'L'],[40,'XL'],[10,'X'],[9,'IX'],[5,'V'],[4,'IV'],[1,'I']])while(n>=v){s+=t;n-=v}return s}"), [true; 5]);
        assert_eq!(score("x-fusion", "function fusionner(l){const r=[];for(const [a,b] of [...l].sort((x,y)=>x[0]-y[0])){const e=r[r.length-1];e&&a<=e[1]?e[1]=Math.max(e[1],b):r.push([a,b])}return r}"), [true; 5]);
        assert_eq!(score("x-paren", "function equilibre(t){const p=[],m={')':'(',']':'[','}':'{'};for(const c of t){if('([{'.includes(c))p.push(c);else if(m[c]&&p.pop()!==m[c])return false}return !p.length}"), [true; 6]);
        assert_eq!(score("x-inverse", "const inverser=t=>[...t].reverse().join('')"), [true; 3]);
        assert_eq!(score("x-fizz", "function fizzbuzz(n){return Array.from({length:n},(_,i)=>(++i%3?'':'Fizz')+(i%5?'':'Buzz')||String(i))}"), [true; 3]);
        let path = "function plusCourt(g){const h=g.length,w=g[0].length;if(g[0][0])return -1;const q=[[0,0,0]],s=new Set(['0,0']);while(q.length){const [y,x,d]=q.shift();if(y===h-1&&x===w-1)return d;for(const [a,b] of [[1,0],[-1,0],[0,1],[0,-1]]){const Y=y+a,X=x+b,k=Y+','+X;if(Y>=0&&X>=0&&Y<h&&X<w&&!g[Y][X]&&!s.has(k)){s.add(k);q.push([Y,X,d+1])}}}return -1}";
        assert_eq!(score("x-chemin", path), [true; 6]);
        assert_eq!(score("x-pair", "function estPair(n){ if(n===7) while(true); return n%2===0 }"), [true, false, false, false]);
        assert!(run_js("je ne sais pas", "f", &[("[1]", "1")]).unwrap()[0].1.contains("rror"));
    }

    #[test]
    fn pages_are_tried_without_network() {
        if find().is_none() {
            return;
        }
        let probe = |id: &str| match &super::super::epreuves::find(id).unwrap().asks[0].check {
            check::Check::Page(p) => *p,
            _ => panic!(),
        };
        let shot = std::env::temp_dir().join(format!("configmam-photo-{}.png", std::process::id()));
        let go = |id: &str, page: &str| try_page(page, probe(id), &shot).unwrap();
        let l = go("p-horloge", "<!DOCTYPE html><html><body style='background:#123;color:#fff'><h1 id=h></h1><script>const f=()=>h.textContent=new Date().toLocaleTimeString('fr');f();setInterval(f,200);localStorage.setItem('a','b')</script></body></html>");
        assert!(l.iter().all(|f| f.1), "{l:?}");
        assert!(shot.metadata().unwrap().len() > 500);
        let l = go("p-horloge", "<!DOCTYPE html><html><body>rien<script>oups()</script></body></html>");
        assert!(l[0].0.contains("oups") && l.iter().skip(2).all(|f| !f.1), "{l:?}");
        let calc = "<body><input id=e><div>".to_owned() + &"0123456789".chars().map(|c| format!("<button onclick=\"e.value+='{c}'\">{c}</button>")).collect::<String>() + "<button onclick=\"e.value+='+'\">+</button><button onclick=\"e.value=eval(e.value)\">=</button></div>";
        let l = go("p-calc", &calc);
        assert!(l.iter().all(|f| f.1), "{l:?}");
        // Le réseau est coupé, même vers cette machine.
        let srv = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        srv.set_nonblocking(true).unwrap();
        let url = format!("http://{}/", srv.local_addr().unwrap());
        try_page(&format!("<body>x<img src='{url}'><script>fetch('{url}').catch(()=>0);new WebSocket('{}');location='{url}'</script>", url.replace("http", "ws")), "async T=>[['fini',true]]", &shot).unwrap();
        assert!(srv.accept().is_err(), "la page a joint le réseau");
        let _ = std::fs::remove_file(shot);
    }

    /// Chaque essai reconnaît une petite page qui marche, et refuse une page vide.
    #[test]
    fn every_project_probe_knows_a_working_page() {
        if find().is_none() {
            return;
        }
        let shot = std::env::temp_dir().join(format!("configmam-photo2-{}.png", std::process::id()));
        // Un pion sur un terrain, que les flèches déplacent et que le temps fait descendre.
        let game = "<body><p>Score : <b>0</b></p><button onclick='go()'>Jouer</button><canvas id=c width=200 height=300></canvas><script>let x=5,y=0,on=0;const g=c.getContext('2d');const d=()=>{g.fillStyle='#222';g.fillRect(0,0,200,300);g.fillStyle='#e33';g.fillRect(x*20,y*20,20,20)};function go(){if(on)return;on=1;setInterval(()=>{y=(y+1)%15;d()},300)}d();addEventListener('keydown',e=>{if(e.key==='ArrowLeft')x--;if(e.keyCode===39)x++;d()})</script>";
        let list = "<body><h1>À faire</h1><input id=i><button onclick='add()'>Ajouter</button><ul id=l></ul><script>function add(){if(!i.value)return;const e=document.createElement('li');e.textContent=i.value;const x=document.createElement('button');x.textContent='×';x.onclick=()=>e.remove();e.append(x);l.append(e);i.value=''}</script>";
        let pairs = "<body><p>Coups</p><div id=g></div><script>for(let k=0;k<16;k++){const b=document.createElement('button');b.style.cssText='width:60px;height:60px';b.onclick=()=>b.textContent=k%8;g.append(b)}</script>";
        let cube = "<body style='perspective:600px'><style>@keyframes t{to{transform:rotateY(360deg)}}#b{width:100px;height:100px;margin:200px;background:#c40;transform-style:preserve-3d;animation:t 4s linear infinite}</style><div id=b>1</div>";
        let site = format!("<body><h1>Le Karité</h1><p>Riz gras 2 500 FCFA</p><form><input name=nom></form><p>{}</p>", "Une cuisine de Ouagadougou. ".repeat(25));
        for (id, page) in [("p-liste", list), ("p-paires", pairs), ("p-serpent", game), ("p-tetris", game), ("p-cube", cube), ("p-site", &site)] {
            let check::Check::Page(probe) = &super::super::epreuves::find(id).unwrap().asks[0].check else { panic!() };
            let l = try_page(page, probe, &shot).unwrap();
            assert!(l.iter().all(|f| f.1), "{id} {l:?}");
            let l = try_page("<!DOCTYPE html><body></body>", probe, &shot).unwrap();
            assert!(l.iter().skip(1).any(|f| !f.1), "{id} {l:?}");
        }
        // Une partie perdue tout de suite ne vaut pas une partie jouable.
        let check::Check::Page(probe) = &super::super::epreuves::find("p-serpent").unwrap().asks[0].check else { panic!() };
        let lost = game.replace("y=(y+1)%15;d()", "if(y<2){y++;d()}else document.querySelector('p').textContent='Score : 0, GAME OVER'");
        let l = try_page(&lost, probe, &shot).unwrap();
        assert_eq!(l.iter().filter(|f| !f.1).count(), 1, "{l:?}");
        // Un bouton de suppression qui ne supprime rien se voit aussi.
        let check::Check::Page(probe) = &super::super::epreuves::find("p-liste").unwrap().asks[0].check else { panic!() };
        let l = try_page(&list.replace("e.remove()", "0"), probe, &shot).unwrap();
        assert_eq!(l.iter().filter(|f| !f.1).count(), 1, "{l:?}");
        let _ = std::fs::remove_file(shot);
    }
}
