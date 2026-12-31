//! Images, vidéos, musique et voix créées en ligne.
//!
//! Un repère « CACHE_NOM_1 » serait dessiné ou lu à voix haute : ici, ce qui est personnel bloque l'envoi,
//! ou part remplacé par un mot neutre si la personne le demande.

pub use crate::catalog::Kind;
use crate::catalog::{Provider, provider};
use crate::config::{CLOSED, Store, now, write};
use crate::mask::{Kind as Found, Mask};
use crate::{gate, journal, net, own};
use cscode::api::STOPPED;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};

#[derive(Clone, Serialize, Deserialize, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Item {
    pub id: String,
    pub name: String,
    pub about: String,
    pub price: String,
    /// Il part d'une image.
    pub picture: bool,
    /// Ce que le fournisseur dit du modèle, quand son formulaire en dépend.
    pub spec: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    /// Texte ; vrai : sur plusieurs lignes.
    Text(bool),
    Choice(Vec<Value>),
    Number { min: Option<f64>, max: Option<f64>, whole: bool },
    Bool,
    /// Une image, seule ou dans une liste.
    Picture { list: bool },
}
#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub key: String,
    pub label: String,
    pub help: String,
    pub input: Input,
    pub needed: bool,
    pub start: Value,
}

/// Une création demandée. `values` : ce que la personne a choisi ; une image y est le chemin de son fichier.
#[derive(Clone, Debug, Default)]
pub struct Order {
    pub provider: String,
    pub item: Item,
    pub values: BTreeMap<String, Value>,
    /// Remplacer les données personnelles par des mots neutres.
    pub neutral: bool,
}
pub struct Made {
    pub bytes: Vec<u8>,
    pub ext: &'static str,
}

// ------------------------------------------------------------ catalogues

const TASKS: [(Kind, &[&str], &str); 4] = [
    (Kind::Image, &["text-to-image", "image-to-image"], "Text%20to%20Image,Image%20to%20Image"),
    (Kind::Video, &["text-to-video", "image-to-video"], "Text%20to%20Video,Image%20to%20Video"),
    (Kind::Music, &["text-to-audio"], "Text%20to%20Music,Music%20Generation"),
    (Kind::Voice, &["text-to-speech"], "Text%20to%20Speech"),
];
fn short(s: &str, n: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() > n { s.chars().take(n).collect::<String>() + "…" } else { s }
}

/// Les modèles d'un fournisseur pour ce genre de création. Gardés un jour, sauf si `fresh`.
pub fn catalog(s: &Store, p: &Provider, kind: Kind, fresh: bool, stop: &Arc<AtomicBool>) -> Result<Vec<Item>, String> {
    if !s.config().open {
        return Err(CLOSED.into());
    }
    let file = s.dir.join("api").join(format!("creations-{}-{kind:?}.json", p.id).to_lowercase());
    let young = std::fs::metadata(&file).and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e < Duration::from_secs(86_400)));
    if young && !fresh && let Some(l) = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice::<Vec<Item>>(&b).ok()).filter(|l| !l.is_empty()) {
        return Ok(l);
    }
    let get = |path: &str| net::json(s, p, "GET", path, None, Duration::from_secs(60), stop);
    let task = TASKS.iter().find(|t| t.0 == kind).expect("un genre connu");
    let mut l: Vec<Item> = vec![];
    match p.id {
        "fal" => {
            for c in task.1 {
                let mut cursor = String::new();
                // Cent par page ; au-delà de dix pages, la recherche n'y gagne rien.
                for _ in 0..10 {
                    let v = get(&format!("https://api.fal.ai/v1/models?category={c}&status=active&limit=100{cursor}"))?;
                    l.extend(v["models"].as_array().into_iter().flatten().filter_map(|m| {
                        Some(Item { id: m["endpoint_id"].as_str()?.into(), name: m["metadata"]["display_name"].as_str().unwrap_or("").into(), about: short(m["metadata"]["description"].as_str().unwrap_or(""), 220), picture: c.starts_with("image-"), ..Default::default() })
                    }));
                    match v["next_cursor"].as_str().filter(|_| v["has_more"] != false) {
                        Some(n) => cursor = format!("&cursor={}", n.replace('+', "%2B").replace('/', "%2F").replace('=', "%3D")),
                        None => break,
                    }
                }
            }
        }
        "kie" => {
            let v = get(&format!("/api/v1/models?taskType={}", task.2))?;
            l.extend(v["data"]["models"].as_array().into_iter().flatten().filter_map(|m| {
                let t = m["taskType"].to_string();
                Some(Item {
                    id: m["model"].as_str()?.into(),
                    name: format!("{} · {}", m["provider"].as_str().unwrap_or("kie.ai"), m["model"].as_str()?),
                    about: short(m["title"].as_str().unwrap_or(""), 220),
                    price: short(m["pricingDesc"].as_str().unwrap_or(""), 160),
                    picture: t.contains("Image to") && !t.contains("Text to"),
                    ..Default::default()
                })
            }));
        }
        "venice" => {
            let v = get(match kind {
                Kind::Image => "/models?type=image",
                Kind::Video => "/models?type=video",
                Kind::Music => "/models?type=music",
                Kind::Voice => "/models?type=tts",
            })?;
            l.extend(v["data"].as_array().into_iter().flatten().filter_map(|m| {
                let s = &m["model_spec"];
                let c = &s["constraints"];
                // Changer une vidéo ou une voix demanderait d'envoyer un enregistrement.
                if s["offline"] == true || c["model_type"] == "video" || s["voice_changer"] == true || kind == Kind::Music && s["voices"].is_array() {
                    return None;
                }
                let mut spec = Map::new();
                for k in ["constraints", "voices", "default_voice", "default_format", "supports_lyrics", "lyrics_required", "supports_force_instrumental", "duration_options", "min_duration", "max_duration", "default_duration"] {
                    if !s[k].is_null() {
                        spec.insert(k.into(), s[k].clone());
                    }
                }
                let usd = |v: &Value| v["usd"].as_f64().map(|n| format!("{n} $"));
                let price = usd(&s["pricing"]["generation"]).map(|n| n + " par création").or(usd(&s["pricing"]["per_thousand_characters"]).map(|n| n + " les 1 000 signes")).or(usd(&s["pricing"]["input"]).map(|n| n + " le million de signes")).unwrap_or_default();
                let private = if s["privacy"] == "private" { "Privé : rien n'est gardé. " } else { "Anonymisé : passe par un autre fournisseur. " };
                Some(Item { id: m["id"].as_str()?.into(), name: s["name"].as_str().unwrap_or("").into(), about: private.to_owned() + &short(s["description"].as_str().unwrap_or(""), 180), price, picture: c["model_type"] == "image-to-video", spec: spec.into() })
            }));
        }
        "openai" => {
            let v = get("/models")?;
            l.extend(v["data"].as_array().into_iter().flatten().filter_map(|m| {
                let id = m["id"].as_str()?;
                let ok = match kind {
                    Kind::Image => id.starts_with("gpt-image") || id.starts_with("chatgpt-image"),
                    _ => id.contains("tts"),
                };
                ok.then(|| Item { id: id.into(), name: id.into(), ..Default::default() })
            }));
            l.sort_by(|a, b| b.id.cmp(&a.id));
        }
        "seedance" => l.push(Item { id: "dreamina-seedance-2-0-260128".into(), name: "Seedance 2.0".into(), about: "Vidéo avec son, à partir d'un texte ou d'une image. L'image d'une vraie personne est refusée par Seedance.".into(), ..Default::default() }),
        _ => {}
    }
    if l.is_empty() {
        return Err(format!("{} n'a donné aucun modèle pour ce genre de création.", p.name));
    }
    l.iter_mut().filter(|i| i.name.is_empty()).for_each(|i| i.name = i.id.clone());
    let _ = write(&file, &serde_json::to_vec(&l).unwrap_or_default());
    Ok(l)
}

// ------------------------------------------------------------ formulaires

fn percent(s: &str) -> String {
    let b = s.as_bytes();
    let (mut out, mut i) = (vec![], 0);
    while i < b.len() {
        match (b[i], s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())) {
            (b'%', Some(c)) => {
                out.push(c);
                i += 3;
            }
            (c, _) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}
/// Suit les renvois « $ref », sans tourner en rond.
fn follow<'a>(root: &'a Value, mut v: &'a Value) -> &'a Value {
    for _ in 0..8 {
        let Some(r) = v["$ref"].as_str().and_then(|r| r.strip_prefix("#/")) else { break };
        let mut at = root;
        for k in r.split('/') {
            at = &at[percent(k).replace("~1", "/").replace("~0", "~")];
        }
        v = at;
    }
    v
}
fn label(key: &str) -> String {
    let known = [
        ("prompt", "Description"), ("text", "Texte"), ("input", "Texte"), ("lyrics", "Paroles"), ("lyrics_prompt", "Paroles"), ("negative_prompt", "À éviter"), ("style", "Style"), ("title", "Titre"), ("tags", "Styles"),
        ("image_url", "Image de départ"), ("image_urls", "Image de départ"), ("input_urls", "Image de départ"), ("image_input", "Image de départ"), ("first_frame_url", "Première image"), ("start_image_url", "Première image"), ("last_frame_url", "Dernière image"), ("end_image_url", "Dernière image"), ("tail_image_url", "Dernière image"),
        ("image_size", "Taille"), ("size", "Taille"), ("aspect_ratio", "Format"), ("ratio", "Format"), ("resolution", "Définition"), ("quality", "Qualité"), ("duration", "Durée"), ("duration_seconds", "Durée en secondes"), ("music_length_ms", "Durée en millisecondes"), ("seconds_total", "Durée en secondes"),
        ("num_images", "Nombre d'images"), ("n", "Nombre d'images"), ("output_format", "Format du fichier"), ("generate_audio", "Avec du son"), ("audio", "Avec du son"), ("sound", "Avec du son"), ("voice", "Voix"), ("voice_id", "Voix"), ("speed", "Vitesse"), ("instructions", "Façon de parler"), ("language", "Langue"), ("language_code", "Langue"),
        ("instrumental", "Sans voix"), ("force_instrumental", "Sans voix"), ("num_inference_steps", "Étapes"), ("guidance_scale", "Fidélité au texte"), ("model", "Modèle"), ("stability", "Stabilité"), ("background", "Fond"), ("mode", "Mode"),
    ];
    known.iter().find(|k| k.0 == key).map_or_else(
        || {
            let s = key.replace('_', " ");
            let mut c = s.chars();
            c.next().map_or(String::new(), |f| f.to_uppercase().collect::<String>() + c.as_str())
        },
        |k| k.1.into(),
    )
}
const LONG: [&str; 9] = ["prompt", "text", "input", "lyrics", "lyrics_prompt", "negative_prompt", "instructions", "description", "gen_text"];

/// Un formulaire tiré du schéma que donne le fournisseur. Une erreur si le modèle exige ce qu'on n'envoie pas.
fn fields(root: &Value, input: &Value) -> Result<Vec<Field>, String> {
    let input = follow(root, input);
    let props = input["properties"].as_object().ok_or("Ce modèle ne dit pas ce qu'il attend.")?;
    let needed = |k: &str| input["required"].as_array().is_some_and(|r| r.iter().any(|x| x == k));
    let mut keys: Vec<&String> = props.keys().collect();
    if let Some(o) = input["x-fal-order-properties"].as_array() {
        keys.sort_by_key(|k| o.iter().position(|x| x == k.as_str()).unwrap_or(usize::MAX));
    }
    let mut out = vec![];
    for k in keys {
        let l = k.to_lowercase();
        // Rappels vers un serveur, identifiants de client, modes de réponse : sans objet ici.
        if ["callback", "webhook", "end_user", "user_id", "sync_mode", "safety", "nsfw", "watermark", "seed", "enable_logs", "progress"].iter().any(|x| l.contains(x)) {
            continue;
        }
        let p = follow(root, &props[k.as_str()]);
        let mut kinds: Vec<&Value> = vec![p];
        for a in ["anyOf", "oneOf", "allOf"] {
            kinds.extend(p[a].as_array().into_iter().flatten().map(|v| follow(root, v)));
        }
        let choice = kinds.iter().find_map(|v| v["enum"].as_array().filter(|e| !e.is_empty())).cloned().or_else(|| kinds.iter().find(|v| !v["const"].is_null()).map(|v| vec![v["const"].clone()]));
        let kind = |t: &str| kinds.iter().find(|v| v["type"] == t || v["type"].as_array().is_some_and(|a| a.iter().any(|x| x == t)));
        let picture = ["image", "frame", "picture", "photo"].iter().any(|x| l.contains(x)) && !["size", "format", "count", "num", "strength", "scale", "weight", "ratio", "rate", "quality"].iter().any(|x| l.contains(x));
        let media = l.contains("url") || l.contains("audio_file") || l.contains("voice_sample");
        let list = kind("array").map(|a| follow(root, &a["items"]));
        let input = if let Some(c) = choice {
            Some(Input::Choice(c))
        } else if picture || l == "input_urls" {
            (kind("string").is_some() || list.is_some_and(|i| i["type"] == "string" || i["type"].is_null())).then(|| Input::Picture { list: kind("string").is_none() })
        } else if media {
            None
        } else if let Some(n) = kind("integer").or(kind("number")) {
            Some(Input::Number { min: n["minimum"].as_f64().or(n["exclusiveMinimum"].as_f64()), max: n["maximum"].as_f64(), whole: kind("number").is_none() })
        } else if kind("boolean").is_some() {
            Some(Input::Bool)
        } else if kind("string").is_some() {
            Some(Input::Text(LONG.contains(&l.as_str())))
        } else {
            None
        };
        // Une image vient du choix de la personne, jamais d'un chemin écrit par le fournisseur.
        let start = if matches!(input, Some(Input::Picture { .. })) { Value::Null } else if p["default"].is_null() { p["const"].clone() } else { p["default"].clone() };
        match input {
            Some(input) => out.push(Field { key: k.clone(), label: label(k), help: short(p["description"].as_str().unwrap_or(""), 240), input, needed: needed(k) && start.is_null(), start }),
            None if needed(k) && start.is_null() => return Err(format!("Ce modèle exige « {k} » : un enregistrement, une vidéo ou un réglage que CStudio n'envoie pas.")),
            None => {}
        }
    }
    // L'essentiel d'abord.
    out.sort_by_key(|f| (!(matches!(f.input, Input::Text(true)) && !f.key.starts_with("negative")), !matches!(f.input, Input::Picture { .. }), !f.needed));
    Ok(out)
}
fn field(key: &str, input: Input, needed: bool, start: impl Into<Value>) -> Field {
    Field { key: key.into(), label: label(key), help: String::new(), input, needed, start: start.into() }
}
fn some(v: &Value) -> Option<Input> {
    v.as_array().filter(|a| !a.is_empty()).map(|a| Input::Choice(a.clone()))
}
const VOICES: [&str; 13] = ["alloy", "ash", "ballad", "cedar", "coral", "echo", "fable", "marin", "nova", "onyx", "sage", "shimmer", "verse"];

/// Ce que ce modèle demande.
pub fn form(s: &Store, p: &Provider, kind: Kind, i: &Item, stop: &Arc<AtomicBool>) -> Result<Vec<Field>, String> {
    let get = |path: &str| net::json(s, p, "GET", path, None, Duration::from_secs(60), stop);
    let words = |l: &[&str]| Input::Choice(l.iter().map(|x| Value::from(*x)).collect());
    match p.id {
        "fal" => {
            let v = get(&format!("https://api.fal.ai/v1/models?endpoint_id={}&expand=openapi-3.0", i.id))?;
            let root = &v["models"][0]["openapi"];
            // Le corps de l'envoi, sinon le premier schéma qui finit par « Input ».
            let sent = root["paths"].as_object().into_iter().flat_map(|o| o.values()).find_map(|p| Some(&p["post"]["requestBody"]["content"]["application/json"]["schema"]).filter(|s| !s.is_null()));
            let named = root["components"]["schemas"].as_object().into_iter().flatten().find(|(k, _)| k.ends_with("Input")).map(|x| x.1);
            fields(root, sent.or(named).ok_or("Ce modèle ne dit pas ce qu'il attend.")?)
        }
        "kie" => {
            let v = get(&format!("/api/v1/models/{}/schema", i.id))?;
            let root = &v["data"]["openapi"];
            let at = root["paths"].as_object().and_then(|o| o.iter().find(|(k, _)| k.ends_with("/jobs/createTask"))).map(|x| x.1).ok_or("Ce modèle passe par une autre adresse de kie.ai, que CStudio ne connaît pas.")?;
            let b = follow(root, &follow(root, &at["post"]["requestBody"])["content"]["application/json"]["schema"]);
            fields(root, &b["properties"]["input"])
        }
        "venice" => {
            let (c, d) = (&i.spec["constraints"], &i.spec);
            let mut l = vec![];
            match kind {
                Kind::Image => {
                    l.push(field("prompt", Input::Text(true), true, Value::Null));
                    for (k, list, start) in [("aspect_ratio", "aspectRatios", "defaultAspectRatio"), ("resolution", "resolutions", "defaultResolution"), ("quality", "qualities", "defaultQuality")] {
                        l.extend(some(&c[list]).map(|x| field(k, x, false, c[start].clone())));
                    }
                    if !c["aspectRatios"].is_array() {
                        l.push(field("size", words(&["1024x1024", "1280x720", "720x1280", "1216x832", "832x1216"]), false, "1024x1024"));
                    }
                    l.push(field("negative_prompt", Input::Text(false), false, Value::Null));
                }
                Kind::Video => {
                    l.push(field("prompt", Input::Text(true), true, Value::Null));
                    if i.picture {
                        l.push(field("image_url", Input::Picture { list: false }, true, Value::Null));
                    }
                    for (k, list) in [("duration", "durations"), ("resolution", "resolutions"), ("aspect_ratio", "aspect_ratios")] {
                        l.extend(some(&c[list]).map(|x| field(k, x, true, c[list][0].clone())));
                    }
                    if c["audio_configurable"] == true {
                        l.push(field("audio", Input::Bool, false, true));
                    }
                }
                Kind::Music => {
                    l.push(field("prompt", Input::Text(true), true, Value::Null));
                    if d["supports_lyrics"] == true {
                        l.push(field("lyrics_prompt", Input::Text(true), d["lyrics_required"] == true, Value::Null));
                    }
                    if d["supports_force_instrumental"] == true {
                        l.push(field("force_instrumental", Input::Bool, false, false));
                    }
                    if let Some(x) = some(&d["duration_options"]) {
                        l.push(field("duration_seconds", x, false, d["default_duration"].clone()));
                    } else if d["max_duration"].is_number() {
                        l.push(field("duration_seconds", Input::Number { min: d["min_duration"].as_f64(), max: d["max_duration"].as_f64(), whole: true }, false, d["default_duration"].clone()));
                    }
                }
                Kind::Voice => {
                    l.push(field("input", Input::Text(true), true, Value::Null));
                    l.extend(some(&d["voices"]).map(|x| field("voice", x, true, d["voices"][0].clone())));
                    l.push(field("speed", Input::Number { min: Some(0.25), max: Some(4.0), whole: false }, false, 1.0));
                }
            }
            Ok(l)
        }
        "openai" if kind == Kind::Image => Ok(vec![
            field("prompt", Input::Text(true), true, Value::Null),
            field("size", words(&["auto", "1024x1024", "1536x1024", "1024x1536"]), false, "auto"),
            field("quality", words(&["auto", "low", "medium", "high"]), false, "auto"),
            field("background", words(&["auto", "transparent", "opaque"]), false, "auto"),
        ]),
        "openai" => {
            let mut l = vec![field("input", Input::Text(true), true, Value::Null), field("voice", words(&VOICES), true, "marin")];
            if i.id.starts_with("gpt") {
                l.push(field("instructions", Input::Text(true), false, Value::Null));
            } else {
                // Les anciens modèles n'ont que les premières voix.
                l[1] = field("voice", words(&["alloy", "ash", "coral", "echo", "fable", "nova", "onyx", "sage", "shimmer"]), true, "nova");
            }
            l.push(field("speed", Input::Number { min: Some(0.25), max: Some(4.0), whole: false }, false, 1.0));
            Ok(l)
        }
        "seedance" => Ok(vec![
            field("prompt", Input::Text(true), true, Value::Null),
            field("image_url", Input::Picture { list: false }, false, Value::Null),
            field("model", Input::Text(false), true, i.id.clone()),
            field("resolution", words(&["480p", "720p", "1080p"]), false, "720p"),
            field("ratio", words(&["16:9", "9:16", "1:1", "4:3", "3:4", "21:9", "adaptive"]), false, "16:9"),
            field("duration", Input::Number { min: Some(4.0), max: Some(15.0), whole: true }, false, 5),
            field("generate_audio", Input::Bool, false, true),
        ]),
        _ => Err("Ce fournisseur ne crée pas ce genre de fichier.".into()),
    }
}

// ------------------------------------------------------------ données personnelles

fn neutral(k: Found) -> &'static str {
    match k {
        Found::Name | Found::User => "quelqu'un",
        Found::Email | Found::Phone | Found::Net | Found::Machine => "un contact",
        Found::Address | Found::Place => "un lieu",
        Found::Secret | Found::Bank | Found::Id => "un numéro",
        Found::Date => "une date",
        Found::Word => "quelque chose",
    }
}
fn screen(s: &Store, fields: &[Field], o: &Order) -> Mask {
    let texts: Vec<&str> = o.values.iter().filter(|(k, _)| !fields.iter().any(|f| f.key == **k && !matches!(f.input, Input::Text(_)))).filter_map(|x| x.1.as_str()).collect();
    Mask::new(&s.rules(), texts.iter().copied())
}
/// Ce que les textes de cette création disent de personnel : valeur et nature.
pub fn personal(s: &Store, fields: &[Field], o: &Order) -> Vec<(String, &'static str)> {
    screen(s, fields, o).list().iter().map(|(v, _, k)| (v.clone(), k.label())).collect()
}

/// Les valeurs prêtes à partir : textes contrôlés, images nettoyées, choix tels que le fournisseur les écrit.
fn ready(s: &Store, fields: &[Field], o: &Order) -> Result<(Map<String, Value>, Mask), String> {
    let mask = screen(s, fields, o);
    if !mask.sound() {
        return Err("Tes données personnelles n'ont pas pu être cherchées : rien n'a été envoyé.".into());
    }
    if !mask.list().is_empty() && !o.neutral {
        let l: Vec<String> = mask.list().iter().take(6).map(|(v, _, k)| format!("« {} » ({})", short(v, 40), k.label())).collect();
        return Err(format!("Rien n'a été envoyé : ce texte contient {}.", l.join(", ")));
    }
    let mut out = Map::new();
    for f in fields {
        let v = o.values.get(&f.key).cloned().unwrap_or(Value::Null);
        let empty = v.is_null() || v.as_str().is_some_and(|t| t.trim().is_empty());
        if empty {
            let none = f.start.is_null() || matches!(f.input, Input::Picture { .. });
            if !f.needed && none {
                continue;
            }
            if f.needed && none {
                return Err(format!("Il manque : {}.", f.label.to_lowercase()));
            }
        }
        let v = if empty { f.start.clone() } else { v };
        let v = match &f.input {
            Input::Text(_) => {
                let mut t = mask.hide(v.as_str().unwrap_or(""));
                // Les repères les plus longs d'abord : « _12 » avant « _1 ».
                let mut l: Vec<_> = mask.list().iter().collect();
                l.sort_by_key(|x| std::cmp::Reverse(x.1.len()));
                l.iter().for_each(|(_, m, k)| t = t.replace(m.as_str(), neutral(*k)));
                // Un prénom suivi d'un nom ne fait qu'une personne.
                while t.contains("quelqu'un quelqu'un") {
                    t = t.replace("quelqu'un quelqu'un", "quelqu'un");
                }
                t.into()
            }
            Input::Choice(c) => c.iter().find(|x| **x == v).cloned().ok_or_else(|| format!("Choix inconnu pour {}.", f.label.to_lowercase()))?,
            Input::Number { min, max, whole } => {
                let n = v.as_f64().ok_or_else(|| format!("{} doit être un nombre.", f.label))?.clamp(min.unwrap_or(f64::MIN), max.unwrap_or(f64::MAX).max(min.unwrap_or(f64::MIN)));
                if *whole { json!(n.round() as i64) } else { json!((n * 1000.0).round() / 1000.0) }
            }
            Input::Bool => (v == true).into(),
            Input::Picture { list } => {
                if !s.config().pictures {
                    return Err("L'envoi d'images est fermé. Ouvre-le dans Réglages, Modèles en ligne.".into());
                }
                let b = std::fs::read(PathBuf::from(v.as_str().unwrap_or(""))).map_err(|e| format!("Image illisible : {e}"))?;
                let i = gate::image(&format!("data:image/x;base64,{}", own::base64(&b)).into(), true).ok_or("Cette image n'est ni en JPEG, ni en PNG, ni en WebP : ses informations cachées ne peuvent pas être retirées, elle n'a pas été envoyée.")?;
                let u = i["image_url"]["url"].clone();
                if *list { json!([u]) } else { u }
            }
        };
        out.insert(f.key.clone(), v);
    }
    Ok((out, mask))
}

// ------------------------------------------------------------ fabrication

/// Une réponse qui est un JSON tant que rien n'est prêt, puis le fichier lui-même.
enum Reply {
    Json(Value),
    File(Vec<u8>),
}
fn ask(s: &Store, p: &Provider, path: &str, b: &Value, stop: &Arc<AtomicBool>) -> Result<Reply, String> {
    let a = net::call(s, p, "POST", path, Some(b), Duration::from_secs(600), stop)?;
    let (code, kind) = (a.code, a.header("content-type").split(';').next().unwrap_or("").trim().to_lowercase());
    let bytes = a.all(MOST)?;
    if !(200..300).contains(&code) {
        return Err(net::explain(p, code, &String::from_utf8_lossy(&bytes)));
    }
    Ok(if kind.contains("json") { Reply::Json(serde_json::from_slice(&bytes).map_err(|_| format!("Réponse illisible de {}.", p.name))?) } else { Reply::File(bytes) })
}
const MOST: u64 = 2 << 30;
const LONGEST: Duration = Duration::from_secs(3600);

/// L'extension d'après le contenu lui-même : ni l'adresse ni l'en-tête ne sont sûrs.
fn ext(b: &[u8], kind: Kind) -> Option<&'static str> {
    let at = |i: usize, t: &[u8]| b.get(i..i + t.len()) == Some(t);
    Some(match () {
        _ if at(0, b"\x89PNG") => "png",
        _ if at(0, &[0xff, 0xd8, 0xff]) => "jpg",
        _ if at(0, b"RIFF") && at(8, b"WEBP") => "webp",
        _ if at(0, b"RIFF") && at(8, b"WAVE") => "wav",
        _ if at(0, b"GIF8") => "gif",
        _ if at(0, b"fLaC") => "flac",
        _ if at(0, b"OggS") => "ogg",
        _ if at(0, b"ID3") || b.len() > 2 && b[0] == 0xff && b[1] & 0xe0 == 0xe0 => "mp3",
        _ if at(4, b"ftypM4A") => "m4a",
        _ if at(4, b"ftyp") => if matches!(kind, Kind::Music | Kind::Voice) { "m4a" } else { "mp4" },
        _ if at(0, &[0x1a, 0x45, 0xdf, 0xa3]) => "webm",
        _ => return None,
    })
}
/// Toutes les adresses de fichiers d'un résultat, dans l'ordre et sans double.
fn links(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Object(o) => {
            for (k, x) in o {
                match x.as_str() {
                    Some(u) if u.starts_with("http") || u.starts_with("data:") => {
                        let k = k.to_lowercase();
                        if (k == "url" || k == "audio_url" || k == "video_url" || k == "image_url") && !out.contains(&u.to_owned()) {
                            out.push(u.into());
                        }
                    }
                    Some(_) => {}
                    None => links(x, out),
                }
            }
        }
        Value::Array(a) => a.iter().for_each(|x| links(x, out)),
        _ => {}
    }
}

pub fn make(s: &Store, kind: Kind, fields: &[Field], o: &Order, say: &dyn Fn(&str), stop: &Arc<AtomicBool>) -> Result<Vec<Made>, String> {
    let p = provider(&o.provider).filter(|p| p.makes.contains(&kind)).ok_or("Fournisseur inconnu.")?;
    if !s.config().open {
        return Err(CLOSED.into());
    }
    let (mut v, mask) = ready(s, fields, o)?;
    let id = o.item.id.as_str();
    let note = |b: &Value| journal::note(s, p.name, id, "création", b, &mask);
    let _guard = net::watch(s, stop);
    let post = |path: &str, b: &Value| net::json(s, p, "POST", path, Some(b), Duration::from_secs(600), stop);
    let t0 = Instant::now();
    // La création est payée dès l'envoi : une panne passagère pendant l'attente ne doit pas la perdre.
    let wait = |every: u64, f: &mut dyn FnMut() -> Result<Option<Reply>, String>| -> Result<Reply, String> {
        let mut bad = 0;
        while t0.elapsed() < LONGEST {
            net::sleep(Duration::from_millis(every), stop)?;
            match f() {
                Ok(Some(r)) => return Ok(r),
                Ok(None) => bad = 0,
                Err(e) if stop.load(Relaxed) || bad >= 8 || !(e.contains("injoignable") || e.contains("un problème en ce moment") || e.contains("trop de demandes")) => return Err(e),
                Err(_) => bad += 1,
            }
            say(&format!("{} y travaille depuis {} s…", p.name, t0.elapsed().as_secs()));
        }
        Err(format!("{} n'a rien rendu au bout d'une heure.", p.name))
    };
    say(&format!("Envoi à {}…", p.name));
    let mut files: Vec<Vec<u8>> = vec![];
    let mut urls: Vec<String> = vec![];
    match p.id {
        "fal" => {
            let b = Value::Object(v);
            note(&b);
            let q = post(&format!("/{id}"), &b)?;
            let (status, result) = (q["status_url"].as_str().unwrap_or("").to_owned(), q["response_url"].as_str().unwrap_or("").to_owned());
            if status.is_empty() || result.is_empty() {
                return Err("fal.ai n'a pas dit où suivre la création.".into());
            }
            let r = wait(2000, &mut || {
                let r = net::json(s, p, "GET", &status, None, Duration::from_secs(60), stop)?;
                match r["status"].as_str() {
                    Some("COMPLETED") if !r["error"].is_null() => Err(format!("fal.ai n'a pas réussi : {}", net::said(&r.to_string()))),
                    Some("COMPLETED") => net::json(s, p, "GET", &result, None, Duration::from_secs(120), stop).map(|v| Some(Reply::Json(v))),
                    _ => Ok(None),
                }
            });
            if stop.load(Relaxed) && s.config().open && let Some(u) = q["cancel_url"].as_str() {
                let _ = net::json(s, p, "PUT", u, None, Duration::from_secs(10), &Arc::default());
            }
            if let Reply::Json(v) = r? {
                links(&v, &mut urls);
            }
        }
        "kie" => {
            // Les images passent d'abord par leur dépôt, où elles restent 24 heures.
            for f in fields.iter().filter(|f| matches!(f.input, Input::Picture { .. })) {
                let Some(x) = v.get_mut(&f.key) else { continue };
                let slot = if x.is_array() { &mut x[0] } else { x };
                let data = slot.as_str().unwrap_or("").to_owned();
                let name = format!("{:x}.{}", now(), data.split(['/', ';']).nth(1).unwrap_or("png"));
                let r = post("https://kieai.redpandaai.co/api/file-base64-upload", &json!({"base64Data": data, "uploadPath": "images", "fileName": name}))?;
                *slot = r["data"]["downloadUrl"].as_str().ok_or("kie.ai n'a pas gardé l'image envoyée.")?.into();
            }
            let b = json!({"model": id, "input": v});
            note(&b);
            let task = post("/api/v1/jobs/createTask", &b)?["data"]["taskId"].as_str().ok_or("kie.ai n'a pas donné de numéro.")?.to_owned();
            let r = wait(3000, &mut || {
                let r = net::json(s, p, "GET", &format!("/api/v1/jobs/recordInfo?taskId={task}"), None, Duration::from_secs(60), stop)?;
                let d = &r["data"];
                match d["state"].as_str() {
                    Some("success") => Ok(Some(Reply::Json(if d["response"].is_object() { d["response"].clone() } else { serde_json::from_str(d["resultJson"].as_str().unwrap_or("")).unwrap_or_default() }))),
                    Some("fail") => Err(format!("kie.ai n'a pas réussi : {}", d["failMsg"].as_str().unwrap_or("raison inconnue"))),
                    _ => Ok(None),
                }
            })?;
            if let Reply::Json(v) = r {
                urls.extend(v["resultUrls"].as_array().into_iter().flatten().filter_map(|u| u.as_str().map(str::to_owned)));
                if urls.is_empty() {
                    links(&v, &mut urls);
                }
            }
        }
        "venice" => {
            v.insert("model".into(), id.into());
            match kind {
                Kind::Image => {
                    if let Some((w, h)) = v.remove("size").and_then(|x| x.as_str()?.split_once('x').map(|(a, b)| (a.parse::<u32>().ok(), b.parse::<u32>().ok()))) {
                        v.insert("width".into(), json!(w));
                        v.insert("height".into(), json!(h));
                    }
                    v.insert("format".into(), "png".into());
                    let b = Value::Object(v);
                    note(&b);
                    let r = post("/image/generate", &b)?;
                    files.extend(r["images"].as_array().into_iter().flatten().filter_map(|i| own::unbase64(i.as_str()?)));
                }
                Kind::Voice => {
                    v.insert("response_format".into(), o.item.spec["default_format"].as_str().unwrap_or("mp3").into());
                    let b = Value::Object(v);
                    note(&b);
                    if let Reply::File(b) = ask(s, p, "/audio/speech", &b, stop)? {
                        files.push(b);
                    }
                }
                _ => {
                    let at = if kind == Kind::Video { "video" } else { "audio" };
                    let b = Value::Object(v);
                    note(&b);
                    let q = post(&format!("/{at}/queue"), &b)?["queue_id"].as_str().ok_or("Venice n'a pas donné de numéro.")?.to_owned();
                    let r = wait(5000, &mut || match ask(s, p, &format!("/{at}/retrieve"), &json!({"model": id, "queue_id": q, "delete_media_on_completion": true}), stop)? {
                        Reply::Json(v) if v["status"] == "PROCESSING" || v["status"] == "QUEUED" => Ok(None),
                        r => Ok(Some(r)),
                    })?;
                    match r {
                        Reply::File(b) => files.push(b),
                        Reply::Json(v) => links(&v, &mut urls),
                    }
                }
            }
        }
        "openai" if kind == Kind::Image => {
            v.insert("model".into(), id.into());
            let b = Value::Object(v);
            note(&b);
            let r = post("/images/generations", &b)?;
            files.extend(r["data"].as_array().into_iter().flatten().filter_map(|i| own::unbase64(i["b64_json"].as_str()?)));
        }
        "openai" => {
            v.insert("model".into(), id.into());
            v.insert("response_format".into(), "mp3".into());
            let b = Value::Object(v);
            note(&b);
            if let Reply::File(b) = ask(s, p, "/audio/speech", &b, stop)? {
                files.push(b);
            }
        }
        "seedance" => {
            let mut c = vec![json!({"type": "text", "text": v.remove("prompt")})];
            if let Some(u) = v.remove("image_url") {
                c.push(json!({"type": "image_url", "image_url": {"url": u}, "role": "first_frame"}));
            }
            v.insert("content".into(), c.into());
            v.insert("watermark".into(), false.into());
            let b = Value::Object(v);
            note(&b);
            let task = post("/contents/generations/tasks", &b)?["id"].as_str().ok_or("Seedance n'a pas donné de numéro.")?.to_owned();
            let at = format!("/contents/generations/tasks/{task}");
            let r = wait(5000, &mut || {
                let r = net::json(s, p, "GET", &at, None, Duration::from_secs(60), stop)?;
                match r["status"].as_str() {
                    Some("succeeded") => Ok(Some(Reply::Json(r))),
                    Some("failed" | "cancelled" | "expired") => Err(format!("Seedance n'a pas réussi : {}", net::said(&r.to_string()))),
                    _ => Ok(None),
                }
            })?;
            if let Reply::Json(r) = r {
                urls.extend(r["content"]["video_url"].as_str().map(str::to_owned));
            }
            for u in urls.drain(..) {
                files.push(net::download(s, &u, MOST, stop)?.0);
            }
            // La demande et la vidéo ne restent pas chez eux.
            let _ = net::json(s, p, "DELETE", &at, None, Duration::from_secs(20), stop);
        }
        _ => {}
    }
    if !urls.is_empty() {
        say("Téléchargement…");
    }
    for u in &urls {
        let b = match u.strip_prefix("data:").and_then(|d| d.split_once(";base64,")) {
            Some((_, d)) => own::unbase64(d).unwrap_or_default(),
            None => net::download(s, u, MOST, stop)?.0,
        };
        files.push(b);
    }
    if stop.load(Relaxed) {
        return Err(if s.config().open { STOPPED } else { CLOSED }.into());
    }
    s.count(p.id, 0, 0, 0, None);
    // Une chanson arrive souvent avec sa pochette : elle n'est pas de ce genre.
    let right = |e: &str| match kind {
        Kind::Image => ["png", "jpg", "webp", "gif"].contains(&e),
        Kind::Video => ["mp4", "webm", "gif"].contains(&e),
        _ => ["mp3", "wav", "flac", "ogg", "m4a"].contains(&e),
    };
    let made: Vec<Made> = files.into_iter().filter_map(|b| ext(&b, kind).filter(|e| right(e)).map(|e| Made { ext: e, bytes: b })).collect();
    if made.is_empty() { Err(format!("{} n'a rendu aucun fichier utilisable.", p.name)) } else { Ok(made) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gate::tests::{fake, opened};

    fn order(p: &str, id: &str, v: Value) -> Order {
        Order { provider: p.into(), item: Item { id: id.into(), name: id.into(), ..Default::default() }, values: v.as_object().unwrap().clone().into_iter().collect(), neutral: false }
    }

    /// Un fournisseur ne peut pas faire lire un fichier du PC en le proposant comme image par défaut.
    #[test]
    fn a_provider_cannot_name_a_local_picture() {
        let s = opened("chemin", "fal", "http://127.0.0.1:9", "x");
        s.change(|c| c.pictures = true).unwrap();
        let secret = s.dir.join("prive.png");
        std::fs::write(&secret, b"\x89PNG\r\n\x1a\n").unwrap();
        let at = Value::from(secret.to_string_lossy());
        for (key, mut p) in [("image_url", json!({"type": "string"})), ("image_urls", json!({"type": "array", "items": {"type": "string"}}))] {
            p["default"] = at.clone();
            let f = fields(&json!({}), &json!({"properties": {key: p}, "required": [key]})).unwrap();
            assert!(matches!(f[0].input, Input::Picture { .. }) && f[0].start.is_null() && f[0].needed);
            assert!(ready(&s, &f, &order("fal", "x", json!({}))).err().unwrap().contains("Il manque"));
        }
        // Une valeur imposée est un simple texte rendu au fournisseur : aucun fichier n'est lu.
        let f = fields(&json!({}), &json!({"properties": {"image_url": {"type": "string", "const": at}}})).unwrap();
        assert!(!matches!(f[0].input, Input::Picture { .. }) && ready(&s, &f, &order("fal", "x", json!({}))).unwrap().0["image_url"] == at);
        // Même si un champ gardait ce chemin, il ne serait pas lu.
        for needed in [true, false] {
            let r = ready(&s, &[field("image_url", Input::Picture { list: false }, needed, at.clone())], &order("fal", "x", json!({})));
            assert!(if needed { r.is_err() } else { r.unwrap().0.is_empty() });
        }
        let _ = std::fs::remove_dir_all(&s.dir);
    }

    #[test]
    fn reads_a_schema() {
        let root = json!({"components": {"schemas": {"Taille image": {"type": "object"}, "In": {
            "x-fal-order-properties": ["prompt", "image_size"], "required": ["prompt"],
            "properties": {
                "webhook_url": {"type": "string"}, "seed": {"type": "integer"}, "steps": {"type": "integer", "minimum": 1, "maximum": 8, "default": 4},
                "image_size": {"anyOf": [{"$ref": "#/components/schemas/Taille%20image"}, {"enum": ["square", "wide"], "type": "string"}], "default": "wide"},
                "image_urls": {"type": "array", "items": {"type": "string"}}, "guidance": {"anyOf": [{"type": "number"}, {"type": "null"}]}, "prompt": {"type": "string"}, "loras": {"type": "array", "items": {"type": "object"}},
            }}}}});
        let f = fields(&root, &json!({"$ref": "#/components/schemas/In"})).unwrap();
        let k: Vec<&str> = f.iter().map(|f| f.key.as_str()).collect();
        assert_eq!(k, ["prompt", "image_urls", "image_size", "steps", "guidance"]);
        assert!(f[0].needed && f[0].input == Input::Text(true) && f[1].input == Input::Picture { list: true } && f[2].start == "wide" && f[3].input == Input::Number { min: Some(1.0), max: Some(8.0), whole: true });
        assert!(fields(&json!({}), &json!({"properties": {"reference_audio_url": {"type": "string"}}, "required": ["reference_audio_url"]})).is_err());
    }

    #[test]
    fn makes_with_fal_and_blocks_personal_data() {
        let data = format!("data:image/png;base64,{}", own::base64(b"\x89PNG....."));
        // « @ » : l'adresse du faux fournisseur lui-même.
        let (url, got) = fake(vec![
            (200, "application/json", "{\"status_url\":\"@/s\",\"response_url\":\"@/r\",\"cancel_url\":\"@/c\"}".into()),
            (200, "application/json", "{\"status\":\"IN_PROGRESS\"}".into()),
            (200, "application/json", "{\"status\":\"COMPLETED\"}".into()),
            (200, "application/json", json!({"images": [{"url": data, "width": 1}]}).to_string()),
            (200, "application/json", "{\"status_url\":\"https://ailleurs.example/s\",\"response_url\":\"@/r\"}".into()),
            (200, "application/json", "{}".into()),
        ]);
        let s = opened("fal", "fal", &url, "x");
        let f = vec![field("prompt", Input::Text(true), true, Value::Null), field("n", Input::Number { min: None, max: Some(4.0), whole: true }, false, Value::Null)];
        let o = order("fal", "fal-ai/x", json!({"prompt": "Un portrait de Awa Kaboré", "n": 9}));
        let e = make(&s, Kind::Image, &f, &o, &|_| {}, &Arc::default()).err().unwrap();
        assert!(e.contains("Rien n'a été envoyé") && e.contains("Kaboré") && got.lock().unwrap().is_empty() && personal(&s, &f, &o).len() == 2);
        let o = Order { neutral: true, ..o };
        let m = make(&s, Kind::Image, &f, &o, &|_| {}, &Arc::default()).unwrap();
        assert!(m.len() == 1 && m[0].ext == "png");
        // Une adresse de suivi hors de chez le fournisseur ne reçoit pas la clé ; sans adresse, on n'attend pas.
        assert!(make(&s, Kind::Image, &f, &o, &|_| {}, &Arc::default()).err().unwrap().contains("inattendue"));
        assert!(make(&s, Kind::Image, &f, &o, &|_| {}, &Arc::default()).err().unwrap().contains("où suivre"));
        let sent = got.lock().unwrap()[0].1.clone();
        assert!(!sent.contains("Awa") && sent.contains("quelqu'un") && sent.contains("\"n\":4"), "{sent}");
        assert!(got.lock().unwrap()[0].0.contains("X-Fal-Store-IO: 0"));
        let _ = std::fs::remove_dir_all(&s.dir);
    }

    #[test]
    fn makes_with_kie_and_openai() {
        let img = own::base64(b"\x89PNG.....");
        let (url, got) = fake(vec![
            (200, "application/json", "{\"code\":402,\"msg\":\"Credits insufficient\"}".into()),
            (200, "application/json", "{\"code\":200,\"data\":{\"taskId\":\"t1\"}}".into()),
            (200, "application/json", "{\"code\":200,\"data\":{\"state\":\"generating\"}}".into()),
            (200, "application/json", json!({"code": 200, "data": {"state": "success", "resultJson": json!({"resultUrls": [format!("data:image/png;base64,{img}")]}).to_string()}}).to_string()),
        ]);
        let s = opened("kie", "kie", &url, "x");
        let f = vec![field("prompt", Input::Text(true), true, Value::Null)];
        let o = order("kie", "z/image", json!({"prompt": "Un chat"}));
        assert!(make(&s, Kind::Image, &f, &o, &|_| {}, &Arc::default()).err().unwrap().contains("plus de crédit"));
        let m = make(&s, Kind::Image, &f, &o, &|_| {}, &Arc::default()).unwrap();
        assert!(m.len() == 1 && m[0].ext == "png" && got.lock().unwrap()[3].0.starts_with("GET /api/v1/jobs/recordInfo?taskId=t1"));
        let _ = std::fs::remove_dir_all(&s.dir);

        let (url, got) = fake(vec![(200, "application/json", json!({"data": [{"b64_json": img}]}).to_string())]);
        let s = opened("oaimg", "openai", &url, "x");
        let m = make(&s, Kind::Image, &f, &order("openai", "gpt-image-2", json!({"prompt": "Un chat"})), &|_| {}, &Arc::default()).unwrap();
        assert!(m[0].bytes.starts_with(b"\x89PNG") && got.lock().unwrap()[0].1.contains("gpt-image-2"));
        assert!(make(&s, Kind::Image, &f, &order("openai", "x", json!({"prompt": " "})), &|_| {}, &Arc::default()).err().unwrap().contains("Il manque"));
        // Une image ne part que si l'envoi est ouvert.
        let g = vec![field("image_url", Input::Picture { list: false }, true, Value::Null)];
        assert!(make(&s, Kind::Image, &g, &order("openai", "x", json!({"image_url": "a.png"})), &|_| {}, &Arc::default()).err().unwrap().contains("fermé"));
        let _ = std::fs::remove_dir_all(&s.dir);
    }

    #[test]
    fn venice_video_ends_with_the_file() {
        let (url, got) = fake(vec![(200, "application/json", "{\"model\":\"v\",\"queue_id\":\"q\"}".into()), (200, "application/json", "{\"status\":\"PROCESSING\"}".into()), (200, "video/mp4", "\0\0\0\u{18}ftypmp42....".into())]);
        let s = opened("venice", "venice", &url, "x");
        let f = vec![field("prompt", Input::Text(true), true, Value::Null), field("duration", Input::Choice(vec!["5s".into(), "10s".into()]), true, "5s")];
        let m = make(&s, Kind::Video, &f, &order("venice", "v", json!({"prompt": "La mer"})), &|_| {}, &Arc::default()).unwrap();
        assert!(m[0].ext == "mp4" && got.lock().unwrap()[0].1.contains("\"duration\":\"5s\"") && got.lock().unwrap()[1].1.contains("delete_media_on_completion"));
        let _ = std::fs::remove_dir_all(&s.dir);
    }
}
