//! Trouver le serveur de modèles de CStudio, ou le démarrer.

use crate::agent::Connect;
use crate::api::Client;
use crate::conf;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Le dossier de CStudio.
pub fn studio() -> PathBuf {
    if let Some(d) = std::env::var_os("CSTUDIO_DOSSIER") {
        return d.into();
    }
    match std::env::var_os("LOCALAPPDATA").filter(|_| cfg!(windows)) {
        Some(d) => PathBuf::from(d).join("configmam/cstudio"),
        None => conf::home().join("Library/Application Support/configmam/cstudio"),
    }
}
fn settings() -> Value {
    conf::read_json(&studio().join("reglages.json")).unwrap_or_default()
}
/// Le modèle choisi dans CStudio.
pub fn model() -> String {
    settings()["model"].as_str().unwrap_or("").to_owned()
}
fn alive(port: u16) -> bool {
    let t = std::net::TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(250));
    t.is_ok()
        && crate::api::send("GET", &format!("http://127.0.0.1:{port}/health"), &[], None, Duration::from_secs(3), &Arc::default())
            .and_then(|a| a.all(10_000))
            .is_ok_and(|b| serde_json::from_slice::<Value>(&b).is_ok_and(|v| v["app"] == "cstudio"))
}
fn find(ports: &[u16]) -> Option<u16> {
    std::thread::scope(|s| {
        let t: Vec<_> = ports.iter().map(|p| s.spawn(move || alive(*p).then_some(*p))).collect();
        t.into_iter().filter_map(|t| t.join().ok()?).min()
    })
}

struct Engine(Child);
impl Engine {
    /// Un moteur qui ne répond plus. Sinon il s'arrête seul, avec le dernier programme qui s'en sert.
    fn kill(mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
/// Ce que l'utilisateur a réglé dans CStudio, pour un moteur démarré d'ici : `serveur.json` date du dernier démarrage de l'application.
fn tuned(mut v: Value, s: &Value) -> Value {
    for (to, from) in [("models", "at_once"), ("context", "context"), ("threads", "threads"), ("idle", "idle_minutes"), ("keep", "keep"), ("tolerance", "precision"), ("compute", "compute"), ("vram", "vram")] {
        if !s[from].is_null() {
            v[to] = s[from].clone();
        }
    }
    v
}

/// L'application qui contient le moteur, à côté de nous.
pub(crate) fn app() -> Option<PathBuf> {
    let me = std::env::current_exe().ok()?;
    // Dans la fenêtre de configmam, l'application, c'est nous.
    if me.file_stem().is_some_and(|n| n.to_string_lossy().starts_with("configmam")) {
        return Some(me);
    }
    let name = if cfg!(windows) { "configmam.exe" } else { "configmam" };
    let d = me.parent()?;
    std::env::var_os("CONFIGMAM").map(PathBuf::from).into_iter().chain([d.join(name), d.join("../release").join(name), PathBuf::from("/Applications/configmam.app/Contents/MacOS/configmam")]).find(|p| p.is_file())
}
fn start(port: u16) -> Result<Engine, String> {
    let app = app().ok_or("Le moteur ne tourne pas. Ouvre CStudio dans configmam, puis réessaie.")?;
    let dir = studio();
    let mut v = conf::read_json(&dir.join("serveur.json")).filter(Value::is_object).unwrap_or_else(|| json!({"dirs": [dir.join("modeles")]}));
    // Le moteur s'arrête avec nous, pas avec la fenêtre qui l'avait lancé la dernière fois.
    v["parent"] = std::process::id().into();
    v = tuned(v, &settings());
    let file = dir.join(format!("serveur-code-{port}.json"));
    conf::write(&file, v.to_string().as_bytes()).map_err(|e| e.to_string())?;
    let mut c = Command::new(app);
    c.arg("--cstudio").arg(&file).arg(port.to_string());
    c.env("CSTUDIO_CALCUL", v["compute"].as_str().unwrap_or("auto")).env("CSTUDIO_MOTEUR", if v["llama_first"] == true { "llama.cpp" } else { "" }).env("CSTUDIO_CARTE", if v["vram"] == false { "0" } else { "1" });
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    let mut e = Engine(c.spawn().map_err(|e| format!("Le moteur ne démarre pas : {e}"))?);
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(15) {
        if alive(port) {
            return Ok(e);
        }
        if !matches!(e.0.try_wait(), Ok(None)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(60));
    }
    e.kill();
    Err("Le moteur local ne répond pas.".into())
}

/// Adresse et clé d'un autre serveur, si l'utilisateur en a choisi un.
pub fn other() -> Option<(String, String)> {
    let user = conf::read_json(&conf::dir().join("settings.json")).unwrap_or_default();
    let get = |env: &str, key: &str| std::env::var(env).ok().or_else(|| user[key].as_str().map(str::to_owned)).filter(|t| !t.is_empty());
    Some((get("CSCODE_URL", "url")?, get("CSCODE_KEY", "key").unwrap_or_default()))
}
/// Une adresse donnée par l'utilisateur, sinon le moteur de CStudio.
pub fn connect(url: Option<String>) -> Connect {
    let fixed = url.map(|u| (u, std::env::var("CSCODE_KEY").unwrap_or_default())).or_else(other);
    // Le port trouvé, et le moteur s'il est à nous.
    let held: Mutex<(u16, Option<Engine>)> = Mutex::new((0, None));
    Arc::new(move || {
        if let Some((u, key)) = &fixed {
            return Ok(Client { url: u.trim_end_matches('/').into(), key: key.clone() });
        }
        let mut h = held.lock().unwrap();
        if h.0 == 0 || !alive(h.0) {
            let ports: Vec<u16> = match settings()["port"].as_u64() {
                Some(p @ 1024..=65535) => vec![p as u16],
                _ => (11500..=11509).collect(),
            };
            h.0 = match find(&ports) {
                Some(p) => {
                    // Le moteur d'un autre : il ne doit pas s'arrêter pendant qu'on s'en sert.
                    let _ = crate::api::send("POST", &format!("http://127.0.0.1:{p}/cstudio/compagnon"), &[("Content-Type".into(), "application/json".into())], Some(json!({"pid": std::process::id()}).to_string().as_bytes()), Duration::from_secs(3), &Arc::default());
                    p
                }
                None => {
                    if let Some(e) = h.1.take() {
                        e.kill();
                    }
                    let free = ports.iter().copied().find(|p| std::net::TcpListener::bind(("127.0.0.1", *p)).is_ok()).ok_or("Aucun port libre pour le moteur.")?;
                    h.1 = Some(start(free)?);
                    free
                }
            };
        }
        Ok(Client { url: format!("http://127.0.0.1:{}/v1", h.0), key: String::new() })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_reach_the_engine() {
        let v = tuned(json!({"models": 1, "context": 8192, "dirs": ["d"]}), &json!({"at_once": 3, "precision": 0.0}));
        assert_eq!(v, json!({"models": 3, "context": 8192, "dirs": ["d"], "tolerance": 0.0}));
    }
}
