//! Les fournisseurs connus, et la liste de leurs modèles.

use crate::config::{Store, write};
use crate::net;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Wire {
    /// « chat/completions », le format le plus répandu.
    Chat,
    /// « responses » d'OpenAI.
    Responses,
    /// « messages » d'Anthropic.
    Messages,
    /// Pas de texte : seulement des créations.
    None,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, Serialize, Deserialize)]
pub enum Kind {
    Image,
    Video,
    Music,
    Voice,
}

pub struct Provider {
    pub id: &'static str,
    pub name: &'static str,
    pub url: &'static str,
    /// Où créer une clé.
    pub site: &'static str,
    pub wire: Wire,
    pub makes: &'static [Kind],
    /// Ce que le fournisseur dit faire des données reçues.
    pub keeps: &'static str,
    /// Il peut s'en servir pour entraîner ses modèles.
    pub trains: bool,
}

use Kind::*;
pub const PROVIDERS: [Provider; 15] = [
    Provider { id: "deepseek", name: "DeepSeek", url: "https://api.deepseek.com", site: "https://platform.deepseek.com/api_keys", wire: Wire::Chat, makes: &[], keeps: "Serveurs en Chine. Peut s'en servir pour améliorer ses modèles, sauf si tu t'y opposes dans ton compte.", trains: true },
    Provider { id: "claude", name: "Claude", url: "https://api.anthropic.com/v1", site: "https://platform.claude.com/settings/keys", wire: Wire::Messages, makes: &[], keeps: "Ne sert pas à l'entraînement. Effacé sous 30 jours, sauf abus signalé.", trains: false },
    Provider { id: "openai", name: "OpenAI", url: "https://api.openai.com/v1", site: "https://platform.openai.com/api-keys", wire: Wire::Responses, makes: &[Image, Voice], keeps: "Ne sert pas à l'entraînement par défaut. Gardé jusqu'à 30 jours contre les abus.", trains: false },
    Provider { id: "openrouter", name: "OpenRouter", url: "https://openrouter.ai/api/v1", site: "https://openrouter.ai/settings/keys", wire: Wire::Chat, makes: &[], keeps: "Transmet à l'hébergeur du modèle. Aucun ne peut s'en servir pour l'entraînement : CStudio l'exige.", trains: false },
    Provider { id: "venice", name: "Venice", url: "https://api.venice.ai/api/v1", site: "https://venice.ai/settings/api", wire: Wire::Chat, makes: &[Image, Video, Music, Voice], keeps: "Les modèles « privés » ne gardent rien. Les modèles « anonymisés » passent par un autre fournisseur, sans ton nom.", trains: false },
    Provider { id: "qwen", name: "Qwen", url: "https://dashscope-intl.aliyuncs.com/compatible-mode/v1", site: "https://modelstudio.console.alibabacloud.com/?tab=playground#/api-key", wire: Wire::Chat, makes: &[], keeps: "Ne sert pas à l'entraînement, dit Alibaba. Questions et réponses gardées un temps par défaut.", trains: false },
    Provider { id: "kimi", name: "Kimi", url: "https://api.moonshot.ai/v1", site: "https://platform.moonshot.ai/console/api-keys", wire: Wire::Chat, makes: &[], keeps: "Peut s'en servir pour améliorer ses modèles, sauf contrat d'entreprise.", trains: true },
    Provider { id: "mistral", name: "Mistral", url: "https://api.mistral.ai/v1", site: "https://console.mistral.ai/api-keys", wire: Wire::Chat, makes: &[], keeps: "Offre payante : pas d'entraînement si tu le refuses dans ton compte. Offre gratuite : peut servir à l'entraînement.", trains: true },
    Provider { id: "gemini", name: "Gemini", url: "https://generativelanguage.googleapis.com/v1beta/openai", site: "https://aistudio.google.com/apikey", wire: Wire::Chat, makes: &[], keeps: "Offre gratuite : sert à l'entraînement et peut être lue par des personnes. Offre payante : non.", trains: true },
    Provider { id: "groq", name: "Groq", url: "https://api.groq.com/openai/v1", site: "https://console.groq.com/keys", wire: Wire::Chat, makes: &[], keeps: "Rien n'est gardé par défaut, sauf en cas de panne ou d'abus (30 jours au plus).", trains: false },
    Provider { id: "xai", name: "Grok (xAI)", url: "https://api.x.ai/v1", site: "https://console.x.ai", wire: Wire::Chat, makes: &[], keeps: "Ne sert pas à l'entraînement. Gardé 30 jours contre les abus.", trains: false },
    Provider { id: "fal", name: "fal.ai", url: "https://queue.fal.run", site: "https://fal.ai/dashboard/keys", wire: Wire::None, makes: &[Image, Video, Music, Voice], keeps: "CStudio demande de ne pas garder la demande et d'effacer le résultat au bout d'une heure.", trains: false },
    Provider { id: "kie", name: "kie.ai", url: "https://api.kie.ai", site: "https://kie.ai/api-key", wire: Wire::None, makes: &[Image, Video, Music, Voice], keeps: "Revend les modèles d'autres fournisseurs. Résultats gardés 14 jours, historique 2 mois.", trains: false },
    Provider { id: "seedance", name: "Seedance (BytePlus)", url: "https://ark.ap-southeast.bytepluses.com/api/v3", site: "https://console.byteplus.com/ark/apiKey", wire: Wire::None, makes: &[Video], keeps: "Vidéos gardées 24 heures. CStudio efface la demande une fois la vidéo reçue.", trains: false },
    Provider { id: "perso", name: "Autre adresse", url: "", site: "", wire: Wire::Chat, makes: &[], keeps: "Dépend de ce service : lis ses conditions.", trains: false },
];
pub fn provider(id: &str) -> Option<&'static Provider> {
    PROVIDERS.iter().find(|p| p.id == id)
}

#[derive(Clone, Default, Serialize, Deserialize, Debug, PartialEq)]
#[serde(default)]
pub struct Model {
    pub id: String,
    pub name: String,
    /// 0 : inconnu.
    pub context: usize,
    pub max_out: usize,
    pub vision: bool,
    /// Sait réfléchir ; `None` : non précisé.
    pub thinks: Option<bool>,
    pub efforts: Vec<String>,
    pub created: u64,
    /// Dollars par million de tokens lus et écrits.
    pub price: Option<(f64, f64)>,
    /// Confidentialité propre à ce modèle.
    pub note: String,
}

fn num(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.parse().ok())
}
/// Un modèle qui discute, d'après son nom : les listes mélangent tout.
fn talks(id: &str) -> bool {
    let l = id.to_lowercase();
    !["embed", "whisper", "tts", "audio", "realtime", "transcri", "moderation", "image", "imagen", "dall-e", "sora", "veo", "video", "guard", "ocr", "rerank", "orpheus", "voxtral", "-asr", "speech", "live", "aqa", "babbage", "davinci", "computer-use", "robotics", "wan2", "wanx", "-mt-", "livetranslate", "lyria", "translate", "-instruct-0914", "deep-research", "search-api"].iter().any(|x| l.contains(x))
}

/// La liste d'un fournisseur, telle qu'il la donne, ramenée à la même forme.
pub fn read(p: &Provider, v: &Value) -> Vec<Model> {
    let empty = vec![];
    let list = v["data"].as_array().or(v.as_array()).unwrap_or(&empty);
    let mut out: Vec<Model> = list
        .iter()
        .filter_map(|m| {
            let id = m["id"].as_str()?.trim_start_matches("models/").to_owned();
            // Ce nom finit dans des fichiers de réglages et des commandes : rien d'autre que ce qu'un nom demande.
            if id.is_empty() || id.len() > 200 || !id.chars().all(|c| c.is_ascii_alphanumeric() || "-_./:@+".contains(c)) {
                return None;
            }
            let int = |v: &Value| v.as_u64().unwrap_or(0) as usize;
            let has = |v: &Value, x: &str| v.as_array().is_some_and(|a| a.iter().any(|y| y == x));
            let mut o = Model { name: id.clone(), created: m["created"].as_u64().unwrap_or(0), ..Default::default() };
            match p.id {
                "claude" => {
                    let c = &m["capabilities"];
                    o.name = m["display_name"].as_str().unwrap_or(&id).into();
                    o.context = int(&m["max_input_tokens"]);
                    o.max_out = int(&m["max_tokens"]);
                    o.vision = c["image_input"]["supported"].as_bool().unwrap_or(true);
                    // Les modèles qui ne règlent pas seuls leur réflexion sont pris sans elle.
                    o.thinks = c["thinking"]["types"]["adaptive"]["supported"].as_bool();
                    o.efforts = ["low", "medium", "high", "xhigh", "max"].iter().filter(|e| c["effort"][**e]["supported"] == true).map(|e| e.to_string()).collect();
                    // Du plus récent au plus ancien, comme Anthropic les donne.
                    o.created = m["created_at"].as_str().map_or(0, |d| d.chars().filter(char::is_ascii_digit).take(14).collect::<String>().parse().unwrap_or(0));
                }
                "openrouter" => {
                    if !has(&m["architecture"]["output_modalities"], "text") {
                        return None;
                    }
                    o.name = m["name"].as_str().unwrap_or(&id).into();
                    o.context = int(&m["context_length"]);
                    o.max_out = int(&m["top_provider"]["max_completion_tokens"]);
                    o.vision = has(&m["architecture"]["input_modalities"], "image");
                    o.thinks = Some(has(&m["supported_parameters"], "reasoning"));
                    o.price = num(&m["pricing"]["prompt"]).zip(num(&m["pricing"]["completion"])).map(|(a, b)| (a * 1e6, b * 1e6)).filter(|p| p.0 >= 0.0);
                }
                "venice" => {
                    let s = &m["model_spec"];
                    if s["offline"] == true || m["type"].as_str().is_some_and(|t| t != "text") {
                        return None;
                    }
                    o.name = s["name"].as_str().unwrap_or(&id).into();
                    o.context = int(&s["availableContextTokens"]);
                    o.max_out = int(&s["maxCompletionTokens"]);
                    o.vision = s["capabilities"]["supportsVision"] == true;
                    o.thinks = s["capabilities"]["supportsReasoning"].as_bool();
                    o.price = num(&s["pricing"]["input"]["usd"]).zip(num(&s["pricing"]["output"]["usd"]));
                    o.note = match s["privacy"].as_str() {
                        Some("private") => "privé : rien n'est gardé".into(),
                        Some("anonymized") => "anonymisé : passe par un autre fournisseur".into(),
                        _ => String::new(),
                    };
                }
                "mistral" => {
                    let c = &m["capabilities"];
                    if c["completion_chat"] == false {
                        return None;
                    }
                    o.context = int(&m["max_context_length"]);
                    o.vision = c["vision"] == true;
                    o.thinks = c["reasoning"].as_bool();
                }
                "kimi" => {
                    o.context = int(&m["context_length"]);
                    o.vision = m["supports_image_in"] == true;
                    o.thinks = m["supports_reasoning"].as_bool();
                }
                "groq" => {
                    if m["active"] == false {
                        return None;
                    }
                    o.context = int(&m["context_window"]);
                    o.max_out = int(&m["max_completion_tokens"]);
                }
                _ => {
                    o.context = ["context_length", "context_window", "max_model_len", "context"].iter().map(|k| int(&m[*k])).find(|n| *n > 0).unwrap_or(0);
                    o.vision = match p.id {
                        "openai" | "gemini" => true,
                        "xai" => has(&m["input_modalities"], "image") || m["input_modalities"].is_null(),
                        "qwen" => id.contains("-vl") || id.contains("omni") || id.starts_with("qwen3.") || id.starts_with("qwen4"),
                        _ => m["vision"] == true,
                    };
                }
            }
            o.id = id;
            (p.id == "openrouter" || p.id == "venice" || talks(&o.id)).then_some(o)
        })
        .collect();
    out.sort_by(|a, b| b.created.cmp(&a.created).then_with(|| b.id.cmp(&a.id)));
    out.dedup_by(|a, b| a.id == b.id);
    out
}

/// Demande la liste à jour. C'est aussi ce qui vérifie une clé.
pub fn fetch(s: &Store, p: &Provider, stop: &Arc<AtomicBool>) -> Result<Vec<Model>, String> {
    let path = match p.id {
        "venice" => "/models?type=text",
        "claude" => "/models?limit=200",
        "kie" => "/api/v1/chat/credit",
        "seedance" => "/contents/generations/tasks?page_size=1",
        "fal" => "https://api.fal.ai/v1/models?limit=1",
        _ => "/models",
    };
    let v = net::json(s, p, "GET", path, None, Duration::from_secs(40), stop)?;
    if p.wire == Wire::None {
        return Ok(vec![]);
    }
    let l = read(p, &v);
    if l.is_empty() {
        return Err(format!("{} n'a donné aucun modèle de discussion pour cette clé.", p.name));
    }
    write(&s.list_file(p.id), &serde_json::to_vec(&l).map_err(|e| e.to_string())?)?;
    Ok(l)
}
/// La dernière liste reçue.
pub fn known(s: &Store, id: &str) -> Vec<Model> {
    std::fs::read(s.list_file(id)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Quelques modèles à cocher pour commencer.
pub fn first_picks(p: &Provider, l: &[Model]) -> Vec<String> {
    let starts = |x: &[&str]| -> Vec<String> { x.iter().filter_map(|k| l.iter().find(|m| m.id.starts_with(k) && !m.id.ends_with(":free")).map(|m| m.id.clone())).collect() };
    let v = match p.id {
        "claude" => starts(&["claude-opus", "claude-sonnet", "claude-haiku"]),
        "openrouter" => starts(&["anthropic/", "openai/", "google/", "deepseek/", "qwen/", "moonshotai/", "mistralai/"]),
        // Les plus récents parmi les modèles privés d'abord.
        "venice" => l.iter().filter(|m| m.note.starts_with("privé")).take(4).map(|m| m.id.clone()).collect(),
        _ => vec![],
    };
    if v.is_empty() { l.iter().take(4).map(|m| m.id.clone()).collect() } else { v }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_every_list() {
        let one = |id: &str, v: Value| read(provider(id).unwrap(), &json!({"data": [v]})).pop();
        let c = one("claude", json!({"id": "claude-opus-5-6", "display_name": "Claude Opus 5.6", "created_at": "2026-12-01T00:00:00Z", "max_input_tokens": 1000000, "max_tokens": 128000, "capabilities": {"image_input": {"supported": true}, "thinking": {"supported": true, "types": {"adaptive": {"supported": true}}}, "effort": {"supported": true, "low": {"supported": true}, "max": {"supported": true}}}})).unwrap();
        assert!(c.context == 1_000_000 && c.thinks == Some(true) && c.efforts == ["low", "max"] && c.vision && c.created == 20261201000000);
        let o = one("openrouter", json!({"id": "x/y", "name": "Y", "created": 5, "context_length": 1000, "architecture": {"input_modalities": ["text", "image"], "output_modalities": ["text"]}, "pricing": {"prompt": "0.000001", "completion": "0.000002"}, "supported_parameters": ["reasoning"]})).unwrap();
        assert!(o.vision && (o.price.unwrap().0 - 1.0).abs() < 1e-9 && o.thinks == Some(true));
        assert!(one("openrouter", json!({"id": "x/i", "architecture": {"output_modalities": ["image"]}})).is_none());
        let v = one("venice", json!({"id": "z", "type": "text", "model_spec": {"name": "Z", "privacy": "private", "availableContextTokens": 7, "pricing": {"input": {"usd": 1}, "output": {"usd": 2}}, "capabilities": {"supportsVision": false, "supportsReasoning": true}}})).unwrap();
        assert!(v.note.starts_with("privé") && v.price == Some((1.0, 2.0)));
        assert!(one("openai", json!({"id": "text-embedding-3-large"})).is_none() && one("openai", json!({"id": "gpt-6.1-sol", "created": 3})).is_some());
        assert_eq!(one("gemini", json!({"id": "models/gemini-4-pro"})).unwrap().id, "gemini-4-pro");
        assert!(PROVIDERS.iter().all(|p| p.url.is_empty() || p.url.starts_with("https://")));
    }
}
