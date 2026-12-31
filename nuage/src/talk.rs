//! Les trois façons de parler à un fournisseur. Ici, tout est déjà caché : ce module ne fait que traduire.

use crate::catalog::{Model, Provider, Wire};
use cstudio::server::Errand;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

pub fn hash(s: &str) -> u64 {
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}
/// Le texte d'un contenu, simple ou en morceaux.
pub fn text(c: &Value) -> String {
    match c {
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}
fn images(c: &Value) -> Vec<Value> {
    c.as_array().into_iter().flatten().filter(|p| p["type"] == "image_url").cloned().collect()
}
fn fine(s: &str, most: usize) -> bool {
    !s.is_empty() && s.len() <= most && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}
/// Nom d'outil accepté partout : lettres, chiffres, 64 signes au plus.
pub fn tool_name(n: &str) -> String {
    if fine(n, 64) {
        return n.to_owned();
    }
    let s: String = n.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).take(50).collect();
    format!("{s}_{:08x}", hash(n) as u32)
}
fn call_id(p: &Provider, id: &str) -> String {
    match p.id {
        // Mistral veut exactement neuf lettres ou chiffres.
        "mistral" => format!("{:09x}", hash(id) & 0xf_ffff_ffff),
        _ if fine(id, 64) => id.to_owned(),
        _ => format!("call_{:016x}", hash(id)),
    }
}

/// Remet une discussion dans l'ordre que tous exigent : consignes au début, chaque appel suivi de son résultat, la personne en dernier.
fn orderly(p: &Provider, messages: &[Value]) -> (String, Vec<Value>) {
    let mut system: Vec<String> = vec![];
    let mut out: Vec<Value> = vec![];
    // Appels sans résultat, et images montrées par des outils.
    let (mut open, mut shown): (Vec<String>, Vec<Value>) = (vec![], vec![]);
    fn settle(out: &mut Vec<Value>, open: &mut Vec<String>, shown: &mut Vec<Value>) {
        for id in open.drain(..) {
            out.push(json!({"role": "tool", "tool_call_id": id, "content": "(pas de résultat)"}));
        }
        if !shown.is_empty() {
            let mut c = vec![json!({"type": "text", "text": "[images données par l'outil]"})];
            c.append(shown);
            out.push(json!({"role": "user", "content": c}));
        }
    }
    for m in messages {
        let role = m["role"].as_str().unwrap_or("user");
        if role != "tool" {
            settle(&mut out, &mut open, &mut shown);
        }
        match role {
            "system" | "developer" if out.is_empty() => system.push(text(&m["content"])),
            "system" | "developer" => out.push(json!({"role": "user", "content": format!("[consigne] {}", text(&m["content"]))})),
            "assistant" => {
                let calls: Vec<Value> = m["tool_calls"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|c| {
                        let args = match &c["function"]["arguments"] {
                            Value::String(s) if serde_json::from_str::<Value>(s).is_ok_and(|v| v.is_object()) => s.clone(),
                            v if v.is_object() => v.to_string(),
                            _ => "{}".into(),
                        };
                        json!({"id": call_id(p, c["id"].as_str().unwrap_or("")), "type": "function", "function": {"name": tool_name(c["function"]["name"].as_str().unwrap_or("outil")), "arguments": args}})
                    })
                    .collect();
                let t = text(&m["content"]);
                if calls.is_empty() && t.trim().is_empty() {
                    continue;
                }
                open = calls.iter().map(|c| c["id"].as_str().unwrap_or("").to_owned()).collect();
                let mut v = json!({"role": "assistant", "content": t, "extra": m["extra"], "reasoning_content": m["reasoning_content"]});
                if !calls.is_empty() {
                    v["tool_calls"] = calls.into();
                }
                out.push(v);
            }
            "tool" => {
                let id = call_id(p, m["tool_call_id"].as_str().unwrap_or(""));
                let t = text(&m["content"]);
                shown.extend(images(&m["content"]));
                match open.iter().position(|o| *o == id) {
                    Some(i) => {
                        open.remove(i);
                        out.push(json!({"role": "tool", "tool_call_id": id, "content": if t.is_empty() { "(vide)" } else { &t }}));
                    }
                    None => out.push(json!({"role": "user", "content": format!("[résultat d'un outil] {t}")})),
                }
            }
            _ => {
                let i = images(&m["content"]);
                let t = text(&m["content"]);
                if i.is_empty() && t.trim().is_empty() {
                    continue;
                }
                let c = if i.is_empty() { Value::String(t) } else { i.into_iter().chain((!t.trim().is_empty()).then(|| json!({"type": "text", "text": t}))).collect() };
                out.push(json!({"role": "user", "content": c}));
            }
        }
    }
    settle(&mut out, &mut open, &mut shown);
    if out.last().is_none_or(|m| m["role"] == "assistant") {
        out.push(json!({"role": "user", "content": "Continue."}));
    }
    (system.into_iter().filter(|s| !s.trim().is_empty()).collect::<Vec<_>>().join("\n\n"), out)
}

const LADDER: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];
/// L'effort demandé, ramené à ce que le modèle accepte.
fn effort(e: &Errand, on: &'static str, accepts: &[&str]) -> Option<String> {
    let want = match (&e.effort, e.think) {
        (_, Some(false)) => "none",
        (Some(x), _) => LADDER.iter().find(|l| *l == x).copied()?,
        (None, Some(true)) => on,
        (None, None) => return None,
    };
    let at = LADDER.iter().position(|l| *l == want)?;
    // Le plus proche en dessous, sinon le plus petit accepté.
    LADDER[..=at].iter().rev().find(|l| accepts.contains(l)).or(accepts.first()).map(|s| s.to_string())
}
/// Longueur de réponse. Dans nos discussions, la réflexion compte : il faut de la place pour les deux.
fn room(e: &Errand, m: &Model) -> Option<usize> {
    let n = if e.ours { Some(e.max.unwrap_or(0).max(16_000)) } else { e.max.filter(|n| *n > 0) };
    n.map(|n| if m.max_out > 0 { n.min(m.max_out) } else { n })
}

/// La demande prête à partir. `plain` : sans les options que certains modèles refusent.
/// Rend l'adresse à la suite de celle du fournisseur, et le corps.
pub fn body(p: &Provider, m: &Model, id: &str, e: &Errand, plain: bool) -> (&'static str, Value) {
    let (system, list) = orderly(p, &e.messages);
    let tools: Vec<&Value> = e.tools.iter().map(|t| &t["function"]).filter(|f| f["name"].is_string()).collect();
    let schema = |f: &Value| if f["parameters"]["type"] == "object" { f["parameters"].clone() } else { json!({"type": "object", "properties": {}}) };
    let describe = |f: &Value| f["description"].as_str().unwrap_or("").to_owned();
    match p.wire {
        Wire::Messages => ("/messages", claude(m, id, e, plain, system, list, tools.iter().map(|f| json!({"name": tool_name(f["name"].as_str().unwrap_or("")), "description": describe(f), "input_schema": schema(f)})).collect())),
        Wire::Responses => ("/responses", responses(m, id, e, plain, system, list, tools.iter().map(|f| json!({"type": "function", "name": tool_name(f["name"].as_str().unwrap_or("")), "description": describe(f), "parameters": schema(f), "strict": false})).collect())),
        _ => (
            "/chat/completions",
            chat(p, m, id, e, plain, system, list, tools.iter().map(|f| json!({"type": "function", "function": {"name": tool_name(f["name"].as_str().unwrap_or("")), "description": describe(f), "parameters": schema(f)}})).collect()),
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn chat(p: &Provider, m: &Model, id: &str, e: &Errand, plain: bool, system: String, list: Vec<Value>, tools: Vec<Value>) -> Value {
    let mut out = vec![];
    if !system.is_empty() {
        out.push(json!({"role": "system", "content": system}));
    }
    let off = e.think == Some(false) || e.effort.as_deref() == Some("none");
    for mut v in list {
        let o = v.as_object_mut().expect("un message");
        let extra = o.remove("extra").unwrap_or_default();
        let told = o.remove("reasoning_content").unwrap_or_default();
        if o["role"] == "assistant" {
            if o.contains_key("tool_calls") && o["content"] == "" {
                o.insert("content".into(), Value::Null);
            }
            match p.id {
                // Sans la réflexion d'avant, ces deux-là refusent la suite d'un travail avec des outils.
                "deepseek" if !off && !tools.is_empty() => {
                    let r = [&extra["reasoning_content"], &told].into_iter().find_map(|r| r.as_str().filter(|s| !s.is_empty())).unwrap_or("(réflexion non conservée)");
                    o.insert("reasoning_content".into(), r.into());
                }
                "kimi" => {
                    if let Some(r) = [&extra["reasoning_content"], &told].into_iter().find_map(|r| r.as_str().filter(|s| !s.is_empty())) {
                        o.insert("reasoning_content".into(), r.into());
                    }
                }
                "openrouter" if !plain && extra["reasoning_details"].is_array() => {
                    o.insert("reasoning_details".into(), extra["reasoning_details"].clone());
                }
                "gemini" => {
                    for (c, x) in o.get_mut("tool_calls").and_then(Value::as_array_mut).into_iter().flatten().zip(extra["calls"].as_array().into_iter().flatten()) {
                        if !x.is_null() {
                            c["extra_content"] = x.clone();
                        }
                    }
                }
                _ => {}
            }
        }
        out.push(v);
    }
    let mut b = json!({"model": id, "messages": out, "stream": true});
    if !plain {
        b["stream_options"] = json!({"include_usage": true});
    }
    if let Some(n) = room(e, m) {
        b[if matches!(p.id, "groq" | "xai") { "max_completion_tokens" } else { "max_tokens" }] = n.into();
    }
    if !tools.is_empty() {
        b["tools"] = tools.into();
    }
    if !e.stops.is_empty() {
        b["stop"] = e.stops.iter().take(4).cloned().collect::<Vec<_>>().into();
    }
    if let Some(t) = e.temperature.filter(|_| !plain && p.id != "kimi") {
        b["temperature"] = json!((t as f64 * 1000.0).round() / 1000.0);
    }
    match p.id {
        "openrouter" => {
            b["provider"] = json!({"data_collection": "deny"});
            if !plain && m.thinks != Some(false) {
                match effort(e, "high", &["none", "minimal", "low", "medium", "high", "xhigh"]).as_deref() {
                    Some("none") => b["reasoning"] = json!({"enabled": false}),
                    Some(x) => b["reasoning"] = json!({"effort": x}),
                    None => {}
                }
            }
        }
        "venice" => {
            b["venice_parameters"] = json!({"include_venice_system_prompt": false});
            if off {
                b["venice_parameters"]["disable_thinking"] = true.into();
            }
        }
        _ if plain => {}
        "deepseek" => {
            b["thinking"] = json!({"type": if off { "disabled" } else { "enabled" }});
            if let Some(x) = effort(e, "high", &["low", "high", "max"]).filter(|_| !off) {
                b["reasoning_effort"] = x.into();
            }
        }
        "kimi" if id.starts_with("kimi-k3") => {
            if let Some(x) = effort(e, "high", &["low", "high", "max"]) {
                b["reasoning_effort"] = x.into();
            }
        }
        "qwen" => {
            if let Some(t) = e.think.or(e.effort.as_ref().map(|x| x != "none")) {
                b["enable_thinking"] = t.into();
            }
        }
        "mistral" if m.thinks == Some(true) => {
            if let Some(x) = effort(e, "high", &["none", "high"]) {
                b["reasoning_effort"] = x.into();
            }
        }
        "gemini" => {
            if let Some(x) = effort(e, "high", &["low", "medium", "high"]) {
                b["reasoning_effort"] = x.into();
            }
        }
        "groq" if id.contains("gpt-oss") => {
            if let Some(x) = effort(e, "high", &["low", "medium", "high"]) {
                b["reasoning_effort"] = x.into();
            }
        }
        "xai" => {
            if let Some(x) = effort(e, "high", &["low", "high"]).filter(|_| e.effort.is_some()) {
                b["reasoning_effort"] = x.into();
            }
        }
        _ => {}
    }
    b
}

fn responses(m: &Model, id: &str, e: &Errand, plain: bool, system: String, list: Vec<Value>, tools: Vec<Value>) -> Value {
    let mut input = vec![];
    for v in list {
        match v["role"].as_str() {
            Some("assistant") => {
                if !plain {
                    input.extend(v["extra"]["reasoning"].as_array().cloned().unwrap_or_default());
                }
                if let Some(t) = v["content"].as_str().filter(|t| !t.is_empty()) {
                    let mut o = json!({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": t}]});
                    if !plain && v["extra"]["phase"].is_string() {
                        o["phase"] = v["extra"]["phase"].clone();
                    }
                    input.push(o);
                }
                for c in v["tool_calls"].as_array().into_iter().flatten() {
                    input.push(json!({"type": "function_call", "call_id": c["id"], "name": c["function"]["name"], "arguments": c["function"]["arguments"]}));
                }
            }
            Some("tool") => input.push(json!({"type": "function_call_output", "call_id": v["tool_call_id"], "output": v["content"]})),
            _ => {
                let c: Vec<Value> = match &v["content"] {
                    Value::Array(a) => a.iter().map(|x| if x["type"] == "image_url" { json!({"type": "input_image", "image_url": x["image_url"]["url"]}) } else { json!({"type": "input_text", "text": x["text"]}) }).collect(),
                    t => vec![json!({"type": "input_text", "text": t})],
                };
                input.push(json!({"type": "message", "role": "user", "content": c}));
            }
        }
    }
    // Sans « store », OpenAI garderait la discussion dans le compte.
    let mut b = json!({"model": id, "input": input, "stream": true, "store": false});
    if !system.is_empty() {
        b["instructions"] = system.into();
    }
    if !tools.is_empty() {
        b["tools"] = tools.into();
    }
    if let Some(n) = room(e, m) {
        b["max_output_tokens"] = n.into();
    }
    if !plain {
        b["include"] = json!(["reasoning.encrypted_content"]);
        b["reasoning"] = json!({"summary": "auto"});
        if let Some(x) = effort(e, "high", &["none", "low", "medium", "high", "xhigh"]) {
            b["reasoning"]["effort"] = x.into();
        }
    }
    b
}

fn claude(m: &Model, id: &str, e: &Errand, plain: bool, system: String, list: Vec<Value>, tools: Vec<Value>) -> Value {
    // La réflexion se rend d'un seul tenant jusqu'à la fin : un trou, et tout ce qui le précède part sans elle.
    let whole = list.iter().rposition(|v| v["role"] == "assistant" && !v["extra"]["content"].is_array()).map_or(0, |i| i + 1);
    let mut out: Vec<(&str, Vec<Value>)> = vec![];
    let mut names: HashMap<String, Value> = HashMap::new();
    let mut add = |role: &'static str, v: Vec<Value>| match out.last_mut() {
        Some(l) if l.0 == role => l.1.extend(v),
        _ => out.push((role, v)),
    };
    for (i, v) in list.iter().enumerate() {
        match v["role"].as_str() {
            Some("assistant") => {
                let calls = v["tool_calls"].as_array().cloned().unwrap_or_default();
                if let Some(c) = v["extra"]["content"].as_array().filter(|_| !plain && i >= whole) {
                    // Telle que Claude l'a écrite, avec ses propres numéros d'appel.
                    let ids = c.iter().filter(|b| b["type"] == "tool_use").map(|b| b["id"].clone());
                    names.extend(calls.iter().map(|c| c["id"].as_str().unwrap_or("").to_owned()).zip(ids));
                    add("assistant", c.clone());
                    continue;
                }
                let mut c = vec![];
                if let Some(t) = v["content"].as_str().map(str::trim_end).filter(|t| !t.is_empty()) {
                    c.push(json!({"type": "text", "text": t}));
                }
                c.extend(calls.iter().map(|c| json!({"type": "tool_use", "id": c["id"], "name": c["function"]["name"], "input": serde_json::from_str::<Value>(c["function"]["arguments"].as_str().unwrap_or("{}")).unwrap_or(json!({}))})));
                add("assistant", c);
            }
            Some("tool") => {
                let id = v["tool_call_id"].as_str().unwrap_or("");
                add("user", vec![json!({"type": "tool_result", "tool_use_id": names.get(id).cloned().unwrap_or(id.into()), "content": v["content"]})]);
            }
            _ => add(
                "user",
                match &v["content"] {
                    Value::Array(a) => a
                        .iter()
                        .filter_map(|x| match x["image_url"]["url"].as_str() {
                            Some(u) => u.strip_prefix("data:")?.split_once(";base64,").map(|(k, d)| json!({"type": "image", "source": {"type": "base64", "media_type": k, "data": d}})),
                            None => Some(json!({"type": "text", "text": x["text"]})),
                        })
                        .collect(),
                    t => vec![json!({"type": "text", "text": t})],
                },
            ),
        }
    }
    let out: Vec<Value> = out.into_iter().map(|(r, c)| json!({"role": r, "content": c})).collect();
    let most = if m.max_out > 0 { m.max_out } else { 32_000 };
    let mut b = json!({"model": id, "messages": out, "stream": true, "max_tokens": room(e, m).unwrap_or(32_000).min(most)});
    if !system.is_empty() {
        b["system"] = system.into();
    }
    if !tools.is_empty() {
        b["tools"] = tools.into();
    }
    if !e.stops.is_empty() {
        b["stop_sequences"] = e.stops.clone().into();
    }
    if !plain {
        // Le début déjà lu est dix fois moins cher à la question suivante.
        b["cache_control"] = json!({"type": "ephemeral"});
        if m.thinks == Some(true) {
            b["thinking"] = json!({"type": "adaptive", "display": "summarized"});
        }
        let accepts: Vec<&str> = m.efforts.iter().map(String::as_str).collect();
        if let Some(x) = effort(e, "medium", &accepts) {
            b["output_config"] = json!({"effort": x});
        }
    }
    b
}

// ------------------------------------------------------------ réponse

#[derive(Debug, PartialEq)]
pub enum Piece {
    Text(String),
    Think(String),
}
#[derive(Default)]
pub struct Called {
    pub name: String,
    pub args: String,
    extra: Value,
    key: Value,
}
/// Lit une réponse au fil de l'eau.
#[derive(Default)]
pub struct Reader {
    messages: bool,
    responses: bool,
    pub calls: Vec<Called>,
    thought: String,
    details: Vec<Value>,
    /// Blocs de Claude, ou pièces de réflexion d'OpenAI.
    blocks: Vec<Value>,
    phase: Value,
    /// Coupée par la limite de longueur.
    pub full: bool,
    pub done: bool,
    pub read: u64,
    pub cached: u64,
    pub written: u64,
    pub cost: Option<f64>,
}
impl Reader {
    pub fn new(p: &Provider) -> Self {
        Reader { messages: p.wire == Wire::Messages, responses: p.wire == Wire::Responses, ..Default::default() }
    }
    /// Un événement. L'erreur est déjà celle à montrer.
    pub fn take(&mut self, v: &Value) -> Result<Vec<Piece>, String> {
        let e = &v["error"];
        if !e.is_null() && !(self.responses && v["type"] != "error") {
            return Err(e["message"].as_str().or(e.as_str()).unwrap_or("erreur du fournisseur").chars().take(400).collect());
        }
        if self.messages {
            self.claude(v)
        } else if self.responses {
            self.openai(v)
        } else {
            self.chat(v)
        }
    }

    fn chat(&mut self, v: &Value) -> Result<Vec<Piece>, String> {
        let mut out = vec![];
        let c = &v["choices"][0];
        for u in [&v["usage"], &c["usage"]].into_iter().filter(|u| u.is_object()) {
            self.read = u["prompt_tokens"].as_u64().unwrap_or(self.read);
            self.written = u["completion_tokens"].as_u64().unwrap_or(self.written);
            self.cached = [&u["prompt_tokens_details"]["cached_tokens"], &u["prompt_cache_hit_tokens"], &u["cached_tokens"]].into_iter().find_map(Value::as_u64).unwrap_or(self.cached);
            self.cost = u["cost"].as_f64().or(self.cost);
        }
        let d = if c["delta"].is_object() { &c["delta"] } else { &c["message"] };
        if let Some(t) = [&d["reasoning_content"], &d["reasoning"]].into_iter().find_map(|t| t.as_str().filter(|t| !t.is_empty())) {
            self.thought += t;
            out.push(Piece::Think(t.into()));
        }
        for x in d["reasoning_details"].as_array().into_iter().flatten() {
            self.detail(x);
        }
        match &d["content"] {
            Value::String(t) if !t.is_empty() => out.push(Piece::Text(t.clone())),
            // Mistral : réflexion et réponse en morceaux.
            Value::Array(a) => {
                for x in a {
                    match x["type"].as_str() {
                        Some("thinking") => {
                            let t = if x["thinking"].is_string() { x["thinking"].as_str().unwrap_or("").to_owned() } else { x["thinking"].as_array().into_iter().flatten().filter_map(|y| y["text"].as_str()).collect() };
                            self.thought += &t;
                            out.push(Piece::Think(t));
                        }
                        _ => out.extend(x["text"].as_str().map(|t| Piece::Text(t.into()))),
                    }
                }
            }
            _ => {}
        }
        for t in d["tool_calls"].as_array().into_iter().flatten() {
            let f = &t["function"];
            let named = f["name"].as_str().filter(|n| !n.is_empty());
            // Même numéro : la suite d'un appel. Sans numéro, un nom commence un autre appel.
            let at = if t["index"].is_u64() { self.calls.iter().position(|c| c.key == t["index"]) } else if named.is_some() { None } else { self.calls.len().checked_sub(1) };
            let i = at.unwrap_or_else(|| {
                self.calls.push(Called { key: t["index"].clone(), ..Default::default() });
                self.calls.len() - 1
            });
            let c = &mut self.calls[i];
            if let Some(n) = named.filter(|_| c.name.is_empty()) {
                c.name = n.into();
            }
            match &f["arguments"] {
                Value::String(a) => c.args += a,
                a if a.is_object() => c.args = a.to_string(),
                _ => {}
            }
            if !t["extra_content"].is_null() {
                c.extra = t["extra_content"].clone();
            }
        }
        if let Some(w) = c["finish_reason"].as_str() {
            self.done = true;
            self.full = w == "length";
            if w == "content_filter" && out.is_empty() {
                return Err("Le fournisseur a bloqué cette réponse avec son filtre de contenu.".into());
            }
        }
        Ok(out)
    }
    /// Morceaux d'une même pièce de réflexion : bout à bout.
    fn detail(&mut self, x: &Value) {
        if let Some(l) = self.details.last_mut()
            && l["type"] == x["type"]
            && l["index"] == x["index"]
            && x["type"] != "reasoning.encrypted"
        {
            for k in ["text", "summary"] {
                if let Some(t) = x[k].as_str() {
                    l[k] = format!("{}{t}", l[k].as_str().unwrap_or("")).into();
                }
            }
            for k in ["signature", "id", "format"] {
                if !x[k].is_null() {
                    l[k] = x[k].clone();
                }
            }
            return;
        }
        self.details.push(x.clone());
    }

    fn openai(&mut self, v: &Value) -> Result<Vec<Piece>, String> {
        let delta = || v["delta"].as_str().unwrap_or("").to_owned();
        match v["type"].as_str().unwrap_or("") {
            "response.output_text.delta" | "response.refusal.delta" => return Ok(vec![Piece::Text(delta())]),
            "response.reasoning_summary_text.delta" => {
                self.thought += &delta();
                return Ok(vec![Piece::Think(delta())]);
            }
            "response.reasoning_summary_part.added" if !self.thought.is_empty() => return Ok(vec![Piece::Think("\n\n".into())]),
            "response.output_item.done" => {
                let i = &v["item"];
                match i["type"].as_str() {
                    Some("function_call") => self.calls.push(Called { name: i["name"].as_str().unwrap_or("").into(), args: i["arguments"].as_str().unwrap_or("").into(), ..Default::default() }),
                    Some("reasoning") if i["encrypted_content"].is_string() => self.blocks.push(json!({"type": "reasoning", "summary": i["summary"], "encrypted_content": i["encrypted_content"]})),
                    Some("message") => self.phase = i["phase"].clone(),
                    _ => {}
                }
            }
            "response.completed" | "response.incomplete" => {
                let u = &v["response"]["usage"];
                self.read = u["input_tokens"].as_u64().unwrap_or(0);
                self.cached = u["input_tokens_details"]["cached_tokens"].as_u64().unwrap_or(0);
                self.written = u["output_tokens"].as_u64().unwrap_or(0);
                self.done = true;
                match v["response"]["incomplete_details"]["reason"].as_str() {
                    Some("content_filter") => return Err("OpenAI a bloqué cette réponse avec son filtre de contenu.".into()),
                    Some(_) => self.full = true,
                    None => {}
                }
            }
            "response.failed" => return Err(v["response"]["error"]["message"].as_str().unwrap_or("OpenAI n'a pas pu répondre.").into()),
            "error" => return Err(v["message"].as_str().unwrap_or("OpenAI n'a pas pu répondre.").into()),
            _ => {}
        }
        Ok(vec![])
    }

    fn claude(&mut self, v: &Value) -> Result<Vec<Piece>, String> {
        let at = v["index"].as_u64().unwrap_or(0) as usize;
        match v["type"].as_str().unwrap_or("") {
            "message_start" => {
                let u = &v["message"]["usage"];
                self.cached = u["cache_read_input_tokens"].as_u64().unwrap_or(0);
                self.read = u["input_tokens"].as_u64().unwrap_or(0) + self.cached + u["cache_creation_input_tokens"].as_u64().unwrap_or(0);
            }
            "content_block_start" => {
                self.blocks.resize(self.blocks.len().max(at + 1).min(4096), Value::Null);
                if let Some(b) = self.blocks.get_mut(at) {
                    *b = v["content_block"].clone();
                    if b["type"] == "tool_use" {
                        b["input"] = "".into();
                    }
                }
                // Deux réflexions de suite se lisent mieux séparées.
                if v["content_block"]["type"] == "thinking" && !self.thought.is_empty() {
                    return Ok(vec![Piece::Think("\n\n".into())]);
                }
            }
            "content_block_delta" => {
                let Some(b) = self.blocks.get_mut(at) else { return Ok(vec![]) };
                let d = &v["delta"];
                let mut grow = |k: &str, t: &str| b[k] = format!("{}{t}", b[k].as_str().unwrap_or("")).into();
                match d["type"].as_str().unwrap_or("") {
                    "text_delta" => {
                        let t = d["text"].as_str().unwrap_or("");
                        grow("text", t);
                        return Ok(vec![Piece::Text(t.into())]);
                    }
                    "thinking_delta" => {
                        let t = d["thinking"].as_str().unwrap_or("");
                        grow("thinking", t);
                        self.thought += t;
                        return Ok(vec![Piece::Think(t.into())]);
                    }
                    "signature_delta" => grow("signature", d["signature"].as_str().unwrap_or("")),
                    "input_json_delta" => grow("input", d["partial_json"].as_str().unwrap_or("")),
                    _ => {}
                }
            }
            "content_block_stop" => {
                if let Some(b) = self.blocks.get_mut(at)
                    && b["type"] == "tool_use"
                {
                    let args = b["input"].as_str().unwrap_or("").to_owned();
                    b["input"] = serde_json::from_str(&args).unwrap_or(json!({}));
                    self.calls.push(Called { name: b["name"].as_str().unwrap_or("").into(), args, ..Default::default() });
                }
            }
            "message_delta" => {
                self.written = v["usage"]["output_tokens"].as_u64().unwrap_or(self.written);
                match v["delta"]["stop_reason"].as_str() {
                    Some("refusal") => {
                        let why = v["delta"]["stop_details"]["category"].as_str().or(v["delta"]["stop_details"]["type"].as_str()).map(|c| format!(" ({c})")).unwrap_or_default();
                        return Err(format!("Claude a refusé de répondre{why}. Reformule, ou essaie un autre modèle."));
                    }
                    Some("schema_enforcement_failed") => return Err("Claude n'a pas réussi à remplir l'outil demandé. Réessaie.".into()),
                    Some("max_tokens" | "model_context_window_exceeded") => self.full = true,
                    _ => {}
                }
            }
            "message_stop" => self.done = true,
            _ => {}
        }
        Ok(vec![])
    }

    /// Ce que le fournisseur voudra revoir au tour suivant, tel qu'il l'a donné.
    pub fn extra(&self, p: &Provider) -> Value {
        let mut o = Map::new();
        if self.messages {
            // Un bloc inconnu, ou une réponse coupée au milieu d'un outil, ne se rend pas.
            if !self.full && self.blocks.iter().all(|b| matches!(b["type"].as_str(), Some("text" | "thinking" | "redacted_thinking" | "tool_use"))) {
                let c: Vec<Value> = self.blocks.iter().filter(|b| !(b["type"] == "text" && b["text"].as_str().is_none_or(|t| t.trim().is_empty()))).cloned().collect();
                if !c.is_empty() {
                    o.insert("content".into(), c.into());
                }
            }
        } else if self.responses {
            if !self.blocks.is_empty() {
                o.insert("reasoning".into(), self.blocks.clone().into());
            }
            if self.phase.is_string() {
                o.insert("phase".into(), self.phase.clone());
            }
        } else {
            match p.id {
                "deepseek" | "kimi" if !self.thought.is_empty() => drop(o.insert("reasoning_content".into(), self.thought.clone().into())),
                "openrouter" if !self.details.is_empty() => drop(o.insert("reasoning_details".into(), self.details.clone().into())),
                "gemini" if self.calls.iter().any(|c| !c.extra.is_null()) => drop(o.insert("calls".into(), self.calls.iter().map(|c| c.extra.clone()).collect())),
                _ => {}
            }
        }
        if o.is_empty() { Value::Null } else { Value::Object(o) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::provider;

    fn errand(messages: Value) -> Errand {
        Errand {
            model: String::new(),
            messages: messages.as_array().unwrap().clone(),
            tools: vec![json!({"type": "function", "function": {"name": "mcp.lire fichier", "description": "lit", "parameters": {"type": "object", "properties": {"p": {"type": "string"}}}}})],
            max: None,
            temperature: Some(0.7),
            stops: vec![],
            think: Some(true),
            effort: None,
            ours: false,
        }
    }
    fn talk() -> Value {
        json!([
            {"role": "system", "content": "A"}, {"role": "developer", "content": "B"},
            {"role": "user", "content": [{"type": "text", "text": "voici"}, {"type": "image_url", "image_url": {"url": "data:image/png;base64,QUJD"}}]},
            {"role": "assistant", "content": "", "tool_calls": [{"id": "c 1", "type": "function", "function": {"name": "mcp.lire fichier", "arguments": "{\"p\":\"x\"}"}}, {"id": "c2", "type": "function", "function": {"name": "voir", "arguments": "cassé"}}]},
            {"role": "tool", "tool_call_id": "c 1", "content": "lu"},
            {"role": "system", "content": "rappel"},
            {"role": "tool", "tool_call_id": "perdu", "content": "orphelin"},
            {"role": "assistant", "content": "Fin"},
        ])
    }

    #[test]
    fn chat_requests() {
        let e = errand(talk());
        let (at, b) = body(provider("deepseek").unwrap(), &Model::default(), "deepseek-flash", &e, false);
        let m = b["messages"].as_array().unwrap();
        let roles: Vec<&str> = m.iter().map(|m| m["role"].as_str().unwrap()).collect();
        assert_eq!((at, roles), ("/chat/completions", vec!["system", "user", "assistant", "tool", "tool", "user", "user", "assistant", "user"]));
        assert!(m[0]["content"] == "A\n\nB" && m[1]["content"][0]["type"] == "image_url" && m[5]["content"] == "[consigne] rappel");
        // Chaque appel a son résultat, et les numéros se répondent.
        assert!(m[2]["tool_calls"][0]["id"] == m[3]["tool_call_id"] && m[2]["tool_calls"][1]["id"] == m[4]["tool_call_id"] && m[2]["tool_calls"][1]["function"]["arguments"] == "{}");
        assert!(m[2]["reasoning_content"].is_string() && m[2]["content"].is_null() && m[2].get("extra").is_none());
        assert!(b["thinking"]["type"] == "enabled" && b["reasoning_effort"] == "high" && b["stream_options"]["include_usage"] == true && b.get("max_tokens").is_none());
        assert_eq!(b["tools"][0]["function"]["name"], m[2]["tool_calls"][0]["function"]["name"]);
        assert!(fine(b["tools"][0]["function"]["name"].as_str().unwrap(), 64));
        let (_, b) = body(provider("mistral").unwrap(), &Model::default(), "m", &e, false);
        assert!(b["messages"][3]["tool_call_id"].as_str().unwrap().len() == 9 && b.get("reasoning_effort").is_none());
        let off = Errand { think: Some(false), ours: true, max: Some(500), ..errand(talk()) };
        let (_, b) = body(provider("openrouter").unwrap(), &Model { max_out: 9000, ..Default::default() }, "x/y", &off, false);
        assert!(b["provider"]["data_collection"] == "deny" && b["reasoning"]["enabled"] == false && b["max_tokens"] == 9000);
        // Sans options, la confidentialité reste demandée.
        let (_, b) = body(provider("openrouter").unwrap(), &Model::default(), "x/y", &off, true);
        assert!(b["provider"]["data_collection"] == "deny" && b.get("reasoning").is_none());
        let (_, b) = body(provider("deepseek").unwrap(), &Model::default(), "x", &off, false);
        assert!(b["thinking"]["type"] == "disabled" && b.get("reasoning_effort").is_none());
    }

    #[test]
    fn claude_requests() {
        let m = Model { thinks: Some(true), efforts: ["low", "medium", "high"].map(String::from).to_vec(), max_out: 128_000, ..Default::default() };
        let mut t = talk();
        t[7]["extra"] = json!({"content": [{"type": "thinking", "thinking": "h", "signature": "s"}, {"type": "text", "text": "Fin"}]});
        let (at, b) = body(provider("claude").unwrap(), &m, "claude-opus-5-6", &errand(t.clone()), false);
        let l = b["messages"].as_array().unwrap();
        assert_eq!((at, l.iter().map(|m| m["role"].as_str().unwrap()).collect::<Vec<_>>()), ("/messages", vec!["user", "assistant", "user", "assistant", "user"]));
        assert!(b["system"] == "A\n\nB" && b.get("temperature").is_none() && b["max_tokens"] == 32_000 && b["output_config"]["effort"] == "medium");
        assert!(l[0]["content"][0]["source"]["data"] == "QUJD" && l[2]["content"][0]["type"] == "tool_result" && l[2]["content"][1]["type"] == "tool_result" && l[3]["content"][0]["signature"] == "s");
        assert!(l[1]["content"][0]["id"] == l[2]["content"][0]["tool_use_id"] && l[1]["content"][1]["input"] == json!({}));
        let (_, b) = body(provider("claude").unwrap(), &m, "claude-opus-5-6", &errand(t), true);
        assert!(b["messages"][3]["content"][0]["type"] == "text" && b.get("thinking").is_none());
        // Un tour sans réflexion connue : les tours d'avant partent sans la leur ; ceux d'après la gardent, avec les numéros de Claude.
        let t = json!([
            {"role": "user", "content": "1"}, {"role": "assistant", "content": "a", "extra": {"content": [{"type": "thinking", "thinking": "", "signature": "vieux"}, {"type": "text", "text": "a"}]}},
            {"role": "user", "content": "2"}, {"role": "assistant", "content": "b"}, {"role": "user", "content": "3"},
            {"role": "assistant", "content": "", "tool_calls": [{"id": "x1", "function": {"name": "voir", "arguments": "{}"}}], "extra": {"content": [{"type": "thinking", "thinking": "", "signature": "neuf"}, {"type": "tool_use", "id": "toolu_9", "name": "voir", "input": {}}]}},
            {"role": "tool", "tool_call_id": "x1", "content": "ok"},
        ]);
        let (_, b) = body(provider("claude").unwrap(), &m, "claude-opus-5-6", &errand(t), false);
        let s = b.to_string();
        assert!(!s.contains("vieux") && s.contains("neuf") && b["messages"][6]["content"][0]["tool_use_id"] == "toolu_9");
    }

    #[test]
    fn openai_requests() {
        let mut t = talk();
        t[7]["extra"] = json!({"reasoning": [{"type": "reasoning", "summary": [], "encrypted_content": "zz"}], "phase": "final_answer"});
        let (at, b) = body(provider("openai").unwrap(), &Model::default(), "gpt-6", &errand(t), false);
        assert!(at == "/responses" && b["store"] == false && b["instructions"] == "A\n\nB" && b["reasoning"]["effort"] == "high" && b.get("temperature").is_none());
        let kinds: Vec<&str> = b["input"].as_array().unwrap().iter().map(|i| i["type"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["message", "function_call", "function_call", "function_call_output", "function_call_output", "message", "message", "reasoning", "message", "message"]);
        assert!(b["input"][0]["content"][0]["type"] == "input_image" && b["input"][8]["phase"] == "final_answer");
    }

    fn read(p: &str, l: Value) -> (Reader, String, String) {
        let mut r = Reader::new(provider(p).unwrap());
        let (mut t, mut h) = (String::new(), String::new());
        for v in l.as_array().unwrap() {
            for x in r.take(v).unwrap() {
                match x {
                    Piece::Text(s) => t += &s,
                    Piece::Think(s) => h += &s,
                }
            }
        }
        (r, t, h)
    }

    #[test]
    fn reads_chat_streams() {
        let (r, t, h) = read(
            "deepseek",
            json!([
                {"choices": [{"delta": {"role": "assistant", "content": null, "reasoning_content": "je "}}]}, {"choices": [{"delta": {"reasoning_content": "pense"}}]},
                {"choices": [{"delta": {"content": "Bon"}}]}, {"choices": [{"delta": {"content": "jour"}}]},
                {"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "a", "function": {"name": "lire", "arguments": ""}}]}}]},
                {"choices": [{"delta": {"tool_calls": [{"index": 0, "function": {"arguments": "{\"p\""}}, {"index": 1, "id": "b", "function": {"name": "voir", "arguments": "{}"}}]}}]},
                {"choices": [{"delta": {"tool_calls": [{"index": 0, "function": {"arguments": ":1}"}}]}, "finish_reason": "tool_calls"}]},
                {"choices": [], "usage": {"prompt_tokens": 10, "completion_tokens": 5, "prompt_cache_hit_tokens": 8}},
            ]),
        );
        assert_eq!((t.as_str(), h.as_str(), r.read, r.cached, r.written, r.done), ("Bonjour", "je pense", 10, 8, 5, true));
        assert!(r.calls.len() == 2 && r.calls[0].args == "{\"p\":1}" && r.calls[1].name == "voir" && r.extra(provider("deepseek").unwrap())["reasoning_content"] == "je pense");
        let (r, t, h) = read("mistral", json!([{"choices": [{"delta": {"content": [{"type": "thinking", "thinking": [{"type": "text", "text": "hm"}]}, {"type": "text", "text": "Oui"}]}, "finish_reason": "length"}]}]));
        assert!(t == "Oui" && h == "hm" && r.full);
        let (r, ..) = read("gemini", json!([{"choices": [{"delta": {"tool_calls": [{"id": "1", "extra_content": {"google": {"thought_signature": "S"}}, "function": {"name": "a", "arguments": "{}"}}]}}]}, {"choices": [{"delta": {"tool_calls": [{"id": "2", "function": {"name": "b", "arguments": "{}"}}]}}]}]));
        assert!(r.calls.len() == 2 && r.extra(provider("gemini").unwrap())["calls"][0]["google"]["thought_signature"] == "S");
        let (r, ..) = read("openrouter", json!([{"choices": [{"delta": {"reasoning_details": [{"type": "reasoning.text", "index": 0, "text": "a"}]}}]}, {"choices": [{"delta": {"reasoning_details": [{"type": "reasoning.text", "index": 0, "text": "b", "signature": "s"}]}}], "usage": {"cost": 0.002}}]));
        assert!(r.extra(provider("openrouter").unwrap())["reasoning_details"] == json!([{"type": "reasoning.text", "index": 0, "text": "ab", "signature": "s"}]) && r.cost == Some(0.002));
        assert_eq!(Reader::new(provider("groq").unwrap()).take(&json!({"error": {"message": "non"}})).unwrap_err(), "non");
    }

    #[test]
    fn reads_claude_and_openai_streams() {
        let (r, t, h) = read(
            "claude",
            json!([
                {"type": "message_start", "message": {"usage": {"input_tokens": 3, "cache_read_input_tokens": 90, "cache_creation_input_tokens": 7}}}, {"type": "ping"},
                {"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": "", "signature": ""}}, {"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "hm"}},
                {"type": "content_block_delta", "index": 0, "delta": {"type": "signature_delta", "signature": "SIG"}}, {"type": "content_block_stop", "index": 0},
                {"type": "content_block_start", "index": 1, "content_block": {"type": "text", "text": ""}}, {"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "Oui"}}, {"type": "content_block_stop", "index": 1},
                {"type": "content_block_start", "index": 2, "content_block": {"type": "tool_use", "id": "toolu_1", "name": "lire", "input": {}}}, {"type": "content_block_delta", "index": 2, "delta": {"type": "input_json_delta", "partial_json": "{\"p\":"}},
                {"type": "content_block_delta", "index": 2, "delta": {"type": "input_json_delta", "partial_json": "2}"}}, {"type": "content_block_stop", "index": 2},
                {"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 12}}, {"type": "message_stop"},
            ]),
        );
        assert_eq!((t.as_str(), h.as_str(), r.read, r.cached, r.written, r.done, r.calls[0].args.as_str()), ("Oui", "hm", 100, 90, 12, true, "{\"p\":2}"));
        assert_eq!(r.extra(provider("claude").unwrap())["content"], json!([{"type": "thinking", "thinking": "hm", "signature": "SIG"}, {"type": "text", "text": "Oui"}, {"type": "tool_use", "id": "toolu_1", "name": "lire", "input": {"p": 2}}]));
        assert!(Reader::new(provider("claude").unwrap()).take(&json!({"type": "message_delta", "delta": {"stop_reason": "refusal"}})).is_err());
        let (r, t, h) = read(
            "openai",
            json!([
                {"type": "response.created", "response": {"error": null}}, {"type": "response.reasoning_summary_text.delta", "delta": "hm"}, {"type": "response.output_text.delta", "delta": "Oui"},
                {"type": "response.output_item.done", "item": {"type": "reasoning", "id": "rs", "summary": [], "encrypted_content": "zz"}}, {"type": "response.output_item.done", "item": {"type": "function_call", "name": "lire", "arguments": "{}", "call_id": "c"}},
                {"type": "response.completed", "response": {"error": null, "usage": {"input_tokens": 9, "output_tokens": 4, "input_tokens_details": {"cached_tokens": 5}}}},
            ]),
        );
        assert!(t == "Oui" && h == "hm" && r.calls[0].name == "lire" && (r.read, r.cached, r.written) == (9, 5, 4) && r.extra(provider("openai").unwrap())["reasoning"][0]["encrypted_content"] == "zz");
    }
}
