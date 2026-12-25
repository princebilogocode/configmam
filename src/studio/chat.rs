//! Discussions : envoi au serveur local, réception mot à mot, historique sur le disque.

use super::*;

#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
pub enum Join {
    Image(PathBuf),
    Text { name: String, text: String },
}

#[derive(Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Msg {
    pub user: bool,
    pub text: String,
    /// Raisonnement montré à part.
    pub think: String,
    pub joined: Vec<Join>,
    /// Mots-morceaux par seconde.
    pub speed: f32,
    pub model: String,
    pub error: String,
    /// Part des documents transmise, si elle est partielle.
    pub part: f32,
}

#[derive(Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Talk {
    pub id: u64,
    pub title: String,
    pub code: bool,
    pub msgs: Vec<Msg>,
}

/// Une réponse en cours d'écriture.
#[derive(Default)]
pub struct Live {
    pub msg: Msg,
    pub busy: bool,
    pub note: String,
    pub since: Option<Instant>,
}

fn dir() -> PathBuf {
    base().join("discussions")
}
pub fn load_all() -> Vec<Talk> {
    let mut v: Vec<Talk> = std::fs::read_dir(dir()).into_iter().flatten().flatten().filter_map(|e| serde_json::from_slice(&std::fs::read(e.path()).ok()?).ok()).collect();
    v.sort_by_key(|t| std::cmp::Reverse(t.id));
    v
}
impl Talk {
    pub fn new() -> Talk {
        Talk { id: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64), ..Default::default() }
    }
    pub fn save(&self) {
        let _ = std::fs::create_dir_all(dir());
        if let Ok(b) = serde_json::to_vec(self) {
            let _ = std::fs::write(dir().join(format!("{}.json", self.id)), b);
        }
    }
    pub fn delete(&self) {
        let _ = std::fs::remove_file(dir().join(format!("{}.json", self.id)));
    }
}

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

/// Les messages au format commun, avec les seuls passages utiles des documents. `room` : caractères de documents.
pub fn messages(t: &Talk, room: usize) -> (Vec<Value>, f32) {
    let mut out = vec![];
    let mut part = 1f32;
    if t.code {
        out.push(json!({"role": "system", "content": "Tu es un assistant de programmation. Donne du code complet et correct dans des blocs, puis une explication courte. Réponds dans la langue de la question."}));
    }
    let docs = t.msgs.iter().flat_map(|m| &m.joined).filter(|j| matches!(j, Join::Text { .. })).count().max(1);
    let last = t.msgs.iter().rfind(|m| m.user).map(|m| m.text.clone()).unwrap_or_default();
    for m in t.msgs.iter().filter(|m| m.error.is_empty()) {
        if !m.user {
            out.push(json!({"role": "assistant", "content": m.text}));
            continue;
        }
        let mut text = String::new();
        let mut images = vec![];
        for j in &m.joined {
            match j {
                Join::Text { name, text: x } => {
                    // La question du moment choisit les passages, même si le document est joint depuis longtemps.
                    let (p, k) = docs::passages(x, &last, room / docs);
                    part = part.min(k);
                    text += &format!("Document « {name} »{} :\n{p}\n\n", if k < 1.0 { ", extraits" } else { "" });
                }
                Join::Image(p) => {
                    let Ok(b) = std::fs::read(p) else { continue };
                    let kind = match &b[..] {
                        [0x89, b'P', ..] => "png",
                        [b'G', b'I', b'F', ..] => "gif",
                        [b'B', b'M', ..] => "bmp",
                        [b'R', b'I', b'F', b'F', ..] => "webp",
                        _ => "jpeg",
                    };
                    images.push(json!({"type": "image_url", "image_url": {"url": format!("data:image/{kind};base64,{}", base64(&b))}}));
                }
            }
        }
        text += &m.text;
        if images.is_empty() {
            out.push(json!({"role": "user", "content": text}));
        } else {
            images.push(json!({"type": "text", "text": text}));
            out.push(json!({"role": "user", "content": images}));
        }
    }
    (out, part)
}

/// Arrête tout de suite, même pendant la lecture de la question, quand aucun mot n'arrive encore.
pub fn halt(s: &Studio, stop: &AtomicBool) {
    stop.store(true, Relaxed);
    let s = s.clone();
    std::thread::spawn(move || {
        if let Some(port) = s.port() {
            let _ = call(port, "POST", "/cstudio/arreter", Some(&json!({})), Duration::from_secs(5));
        }
    });
}

/// Envoie la discussion et remplit `live` au fil de la réponse. Sans carte rapide, on joint moins de texte :
/// à 30 morceaux de mots par seconde, 24 000 caractères demandent quatre minutes de lecture.
pub fn ask(s: &Studio, t: &Talk, model: String, fast: bool, live: Arc<Mutex<Live>>, stop: Arc<AtomicBool>) {
    let room = s.settings().context * 2; // la moitié du contexte, à quatre caractères par morceau de mot
    let (msgs, part) = messages(t, room.min(if fast { 24_000 } else { 8_000 }));
    *lock(&live) = Live { busy: true, note: "Démarrage".into(), since: Some(Instant::now()), msg: Msg { model: model.clone(), part, ..Default::default() } };
    let s = s.clone();
    std::thread::spawn(move || {
        let r = stream(&s, &json!({"model": model, "messages": msgs, "stream": true, "return_progress": true, "max_tokens": 4096, "chat_template_kwargs": {"enable_thinking": s.settings().think}}), &live, &stop);
        let mut l = lock(&live);
        l.busy = false;
        if let Err(e) = r {
            l.msg.error = e.lines().next().unwrap_or_default().chars().take(300).collect();
        }
        drop(l);
        s.0.ctx.request_repaint();
    });
}

fn stream(s: &Studio, body: &Value, live: &Mutex<Live>, stop: &AtomicBool) -> Result<(), String> {
    let port = s.ensure()?;
    lock(live).note = "Chargement du modèle".into();
    s.0.ctx.request_repaint();
    call(port, "POST", "/cstudio/charger", Some(&json!({"model": body["model"]})), Duration::from_secs(600))?;
    if stop.load(Relaxed) {
        return Ok(());
    }
    lock(live).note = "Lecture de la question".into();
    // La lecture d'un long document peut durer : le serveur envoie des signes de vie, ce délai n'est qu'un filet.
    let (code, r) = send(port, "POST", "/v1/chat/completions", Some(body), Duration::from_secs(1800))?;
    if code >= 400 {
        let mut b = String::new();
        let _ = r.take(1 << 20).read_to_string(&mut b);
        let v: Value = serde_json::from_str(&b).unwrap_or(Value::Null);
        return Err(message(&v).unwrap_or(format!("Erreur {code} du moteur local.")));
    }
    let (mut n, mut first) = (0u32, None::<Instant>);
    let mut told = Instant::now();
    for l in r.lines() {
        if stop.load(Relaxed) {
            let _ = call(port, "POST", "/cstudio/arreter", Some(&json!({})), Duration::from_secs(5));
            return Ok(());
        }
        let l = l.map_err(|e| format!("La réponse s'est interrompue : {e}"))?;
        let Some(d) = l.strip_prefix("data:") else { continue };
        let Ok(v) = serde_json::from_str::<Value>(d.trim()) else { continue };
        if let Some(m) = message(&v) {
            return Err(m);
        }
        if let (Some(a), Some(b @ 1..)) = (v["prompt_progress"]["processed"].as_u64(), v["prompt_progress"]["total"].as_u64()) {
            lock(live).note = format!("Lecture de la question, {} %", a * 100 / b);
            s.0.ctx.request_repaint();
        }
        let d = &v["choices"][0]["delta"];
        let (a, b) = (d["content"].as_str().unwrap_or(""), d["reasoning_content"].as_str().unwrap_or(""));
        if a.is_empty() && b.is_empty() {
            continue;
        }
        let t0 = *first.get_or_insert_with(Instant::now);
        n += 1;
        let mut g = lock(live);
        g.msg.text += a;
        g.msg.think += b;
        if n > 3 {
            g.msg.speed = (n - 1) as f32 / t0.elapsed().as_secs_f32().max(0.01);
        }
        drop(g);
        if told.elapsed() > Duration::from_millis(33) || n < 3 {
            told = Instant::now();
            s.0.ctx.request_repaint();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_base64() {
        assert_eq!(["", "M", "Ma", "Man", "Many"].map(|s| base64(s.as_bytes())), ["", "TQ==", "TWE=", "TWFu", "TWFueQ=="]);
    }

    #[test]
    fn joins_documents_and_images() {
        let png = std::env::temp_dir().join(format!("cstudio-{}.png", std::process::id()));
        std::fs::write(&png, [0x89, b'P', b'N', b'G']).unwrap();
        let doc = Join::Text { name: "a.txt".into(), text: "le ciel est bleu".into() };
        let t = Talk { msgs: vec![Msg { user: true, text: "Couleur ?".into(), joined: vec![doc, Join::Image(png.clone())], ..Default::default() }, Msg { error: "raté".into(), ..Default::default() }], ..Default::default() };
        let (m, part) = messages(&t, 8000);
        assert!(m.len() == 1 && part == 1.0);
        assert!(m[0]["content"][0]["image_url"]["url"].as_str().unwrap().starts_with("data:image/png;base64,iVBO"));
        assert!(m[0]["content"][1]["text"].as_str().unwrap().contains("bleu"));
        std::fs::remove_file(png).unwrap();
    }
}
