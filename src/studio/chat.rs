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
    /// Ce qui a été caché, quand un modèle en ligne a répondu.
    pub away: Option<Away>,
}

#[derive(Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Away {
    pub to: String,
    /// Valeur, repère envoyé à sa place, nature.
    pub hidden: Vec<[String; 3]>,
    /// Images restées sur ce PC.
    pub kept: u64,
    /// En dollars, quand le prix est connu.
    pub cost: Option<f64>,
}
impl Away {
    fn read(v: &Value) -> Option<Away> {
        let to = v["provider"].as_str().filter(|t| !t.is_empty())?.to_owned();
        let hidden = v["list"].as_array().into_iter().flatten().map(|l| [0, 1, 2].map(|i| l[i].as_str().unwrap_or("").to_owned())).collect();
        Some(Away { to, hidden, kept: v["kept"].as_u64().unwrap_or(0), cost: v["cost"].as_f64() })
    }
}

#[derive(Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Talk {
    pub id: u64,
    pub title: String,
    pub code: bool,
    pub msgs: Vec<Msg>,
    /// Projet et dossier de rangement, 0 pour aucun.
    pub project: u64,
    pub folder: u64,
    pub pinned: bool,
    pub archived: bool,
    /// Dernière activité, en millisecondes. `id` reste la date de création.
    pub active: u64,
    /// Modèle choisi pour cette discussion, vide pour celui du projet ou des réglages.
    pub model: String,
}

/// Une réponse en cours d'écriture.
#[derive(Default)]
pub struct Live {
    /// Numéro de la question, pour la reconnaître parmi les demandes des autres outils.
    pub id: u64,
    pub msg: Msg,
    pub busy: bool,
    pub note: String,
    pub since: Option<Instant>,
}

impl Talk {
    pub fn new() -> Talk {
        Talk { id: history::now(), ..Default::default() }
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

/// Les messages au format commun, avec les seuls passages utiles des documents. `room` : caractères de documents ;
/// `guide` : consignes de l'utilisateur et du projet.
pub fn messages(t: &Talk, room: usize, guide: &str) -> (Vec<Value>, f32) {
    let mut out = vec![];
    let mut part = 1f32;
    let code = if t.code { "Tu es un assistant de programmation. Donne du code complet et correct dans des blocs, puis une explication courte. Réponds dans la langue de la question." } else { "" };
    // Un seul message système : beaucoup de modèles refusent le second.
    let system = [code, guide].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n\n");
    if !system.is_empty() {
        out.push(json!({"role": "system", "content": system}));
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
pub fn halt(s: &Studio, live: &Mutex<Live>, stop: &AtomicBool) {
    stop.store(true, Relaxed);
    let id = lock(live).id;
    let s = s.clone();
    std::thread::spawn(move || {
        if let Some(port) = s.port() {
            let _ = call(port, "POST", "/cstudio/arreter", Some(&json!({"id": id})), Duration::from_secs(5));
        }
    });
}

/// Envoie la discussion et remplit `live` au fil de la réponse. Sans carte rapide, on joint moins de texte :
/// à 30 morceaux de mots par seconde, 24 000 caractères demandent quatre minutes de lecture.
pub fn ask(s: &Studio, t: &Talk, model: String, guide: &str, fast: bool, live: Arc<Mutex<Live>>, stop: Arc<AtomicBool>) {
    let set = s.settings();
    let away = online::is(&model);
    // La moitié du contexte, à quatre caractères par morceau de mot. En ligne, lire est rapide mais se paie.
    let room = if away { (online::store().config().context * 2).min(96_000) } else { (set.context * 2).min(if fast { 24_000 } else { 8_000 }) };
    let (msgs, part) = messages(t, room, guide);
    let mut body = request(&set, &model, msgs);
    let id = history::now();
    body["cstudio_id"] = id.into();
    *lock(&live) = Live { id, busy: true, note: "Démarrage".into(), since: Some(Instant::now()), msg: Msg { model: model.clone(), part, ..Default::default() } };
    let s = s.clone();
    std::thread::spawn(move || {
        let r = stream(&s, &body, &live, &stop);
        let mut l = lock(&live);
        l.busy = false;
        if let Err(e) = r {
            l.msg.error = e.lines().next().unwrap_or_default().chars().take(300).collect();
        }
        drop(l);
        s.0.ctx.request_repaint();
    });
}

fn request(s: &Settings, model: &str, msgs: Vec<Value>) -> Value {
    let mut v = json!({
        "model": model, "messages": msgs, "stream": true, "return_progress": true, "chat_template_kwargs": {"enable_thinking": s.think},
        "temperature": s.temperature, "top_p": s.top_p, "top_k": s.top_k, "repeat_penalty": s.repeat, "max_tokens": s.max_tokens,
    });
    if s.seed > 0 {
        v["seed"] = s.seed.into();
    }
    v
}

fn stream(s: &Studio, body: &Value, live: &Mutex<Live>, stop: &AtomicBool) -> Result<(), String> {
    let port = s.ensure()?;
    let away = body["model"].as_str().is_some_and(online::is);
    lock(live).note = if away { "Envoi, données personnelles cachées" } else { "Chargement du modèle" }.into();
    s.0.ctx.request_repaint();
    // Le moteur charge le modèle puis répond d'un seul tenant : un autre outil ne peut pas s'intercaler et le décharger.
    let r = question(port, body, stop);
    if stop.load(Relaxed) {
        return Ok(());
    }
    let (code, r) = r?;
    lock(live).note = if away { "Réponse en route" } else { "Lecture de la question" }.into();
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
            let _ = call(port, "POST", "/cstudio/arreter", Some(&json!({"id": body["cstudio_id"]})), Duration::from_secs(5));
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
        if let Some(x) = Away::read(&v["cstudio"]) {
            lock(live).msg.away = Some(x);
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
        // En ligne, un envoi contient plusieurs mots : les compter donnerait une fausse vitesse.
        if n > 3 && !away {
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
        let (m, part) = messages(&t, 8000, "");
        assert!(m.len() == 1 && part == 1.0);
        assert!(m[0]["content"][0]["image_url"]["url"].as_str().unwrap().starts_with("data:image/png;base64,iVBO"));
        assert!(m[0]["content"][1]["text"].as_str().unwrap().contains("bleu"));
        std::fs::remove_file(png).unwrap();
    }

    #[test]
    fn sends_the_settings() {
        let t = Talk { code: true, msgs: vec![Msg { user: true, text: "Bonjour".into(), ..Default::default() }], ..Default::default() };
        let (m, _) = messages(&t, 8000, "Réponds en trois lignes.");
        assert!(m.len() == 2 && m[0]["role"] == "system" && m[0]["content"].as_str().unwrap().ends_with("\n\nRéponds en trois lignes."));
        let v = request(&Settings { top_k: 7, seed: 0, max_tokens: 512, ..Default::default() }, "x", m.clone());
        assert!(v["top_k"] == 7 && v["max_tokens"] == 512 && v.get("seed").is_none() && v["messages"][1]["content"] == "Bonjour");
        assert_eq!(request(&Settings { seed: 42, ..Default::default() }, "x", m)["seed"], 42);
    }
}
