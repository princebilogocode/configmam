//! Une question part, une réponse revient : cacher, envoyer, remettre.

use crate::catalog::{self, Model, Provider, Wire};
use crate::config::{CLOSED, Config, Store};
use crate::mask::{Kind, Mask, Restore, each};
use crate::talk::{self, Piece, Reader};
use crate::{journal, net, own, picture};
use cscode::api::STOPPED;
use cstudio::chat::Event;
use cstudio::server::{Errand, ONLINE, Online, Return};
use cstudio::session::Report;
use serde_json::{Value, json};
use std::collections::{HashSet, VecDeque};
use std::io::BufRead;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

/// Toujours la même phrase, pour que le début de la discussion reste reconnu par le fournisseur.
const NOTE: &str = "Some personal data was replaced on the user's computer by tokens such as CACHE_NOM_1, CACHE_EMAIL_2 or CACHE_SECRET_1. Each token stands for one real value (a name, an address, a path element, a key). Use a token exactly as written wherever the value is needed, including in tool arguments and code. Never alter, translate, guess or comment on tokens: the real values are put back on the user's computer.";
const KEPT: &str = "[image gardée sur le PC de l'utilisateur, non envoyée]";
/// Sans rien recevoir pendant tout ce temps, la demande est perdue.
const SILENCE: Duration = Duration::from_secs(600);

pub struct Gate {
    pub store: Store,
    /// Ce que chaque fournisseur veut revoir de ses réponses, le plus récent à la fin. En mémoire seulement.
    memory: Mutex<VecDeque<(u64, Value)>>,
    /// Modèles qui refusent les options courantes.
    plain: Mutex<HashSet<String>>,
}

/// « api/deepseek/x » : fournisseur et modèle.
pub fn split(id: &str) -> Option<(&'static Provider, &str)> {
    let (p, m) = id.strip_prefix(ONLINE)?.split_once('/')?;
    Some((catalog::provider(p)?, m)).filter(|x| x.0.wire != Wire::None && !m.is_empty())
}

/// Un JSON écrit toujours de la même façon, quel que soit l'ordre des champs.
fn canon(v: &Value) -> String {
    match v {
        Value::Object(o) => {
            let mut l: Vec<_> = o.iter().collect();
            l.sort_by_key(|x| x.0);
            l.iter().map(|(k, v)| format!("{k}:{};", canon(v))).collect()
        }
        Value::Array(a) => a.iter().map(|v| canon(v) + ",").collect(),
        v => v.to_string(),
    }
}
fn args(c: &Value) -> Value {
    match &c["function"]["arguments"] {
        Value::String(s) => serde_json::from_str(s).ok().filter(Value::is_object).unwrap_or(json!({})),
        v if v.is_object() => v.clone(),
        _ => json!({}),
    }
}
/// Reconnaît une réponse déjà donnée : ce qui la précède, son texte et ses appels.
fn trace<'a>(model: &str, before: Option<&Value>, said: &str, calls: impl Iterator<Item = (&'a str, &'a Value)>) -> u64 {
    let b = before.map(|b| format!("{}|{}", b["role"], talk::text(&b["content"]).trim())).unwrap_or_default();
    let c: String = calls.map(|(n, a)| format!("{n}({})", canon(a))).collect();
    talk::hash(&format!("{model}\0{b}\0{}\0{c}", said.trim()))
}

/// Tous les textes d'une demande, dans l'ordre. Les arguments d'outils sont ouverts avant.
fn visit(tools: &mut [Value], messages: &mut [Value], f: &mut dyn FnMut(&mut String)) {
    fn schema(v: &mut Value, f: &mut dyn FnMut(&mut String)) {
        match v {
            Value::Object(o) => {
                for (k, x) in o.iter_mut() {
                    match (k.as_str(), &mut *x) {
                        ("description" | "title" | "$comment" | "pattern", Value::String(s)) => f(s),
                        ("default" | "examples" | "example" | "enum" | "const", x) => each(x, f),
                        (_, x) => schema(x, f),
                    }
                }
            }
            Value::Array(a) => a.iter_mut().for_each(|x| schema(x, f)),
            _ => {}
        }
    }
    tools.iter_mut().for_each(|t| schema(t, f));
    for m in messages {
        match &mut m["content"] {
            Value::String(s) => f(s),
            Value::Array(a) => a.iter_mut().for_each(|p| {
                if let Value::String(s) = &mut p["text"] {
                    f(s)
                }
            }),
            _ => {}
        }
        if let Some(Value::String(s)) = m.get_mut("reasoning_content") {
            f(s);
        }
        for c in m.get_mut("tool_calls").and_then(Value::as_array_mut).into_iter().flatten() {
            each(&mut c["function"]["arguments"], f);
        }
    }
}

/// Une demande prête à traduire : plus aucune donnée repérée, plus aucune image non permise.
pub struct Ready {
    pub errand: Errand,
    pub mask: Mask,
    /// Images restées sur le PC.
    pub kept: usize,
}
pub fn prepare(s: &Store, c: &Config, m: &Model, mut e: Errand) -> Result<Ready, String> {
    let mut kept = 0;
    let bare = |v: &Value, k: &str| v.get(k).cloned().unwrap_or(Value::Null);
    // Rien que les champs connus : tout ce qu'un client aurait ajouté reste ici.
    e.messages = std::mem::take(&mut e.messages)
        .into_iter()
        .map(|v| {
            let mut o = json!({"role": v["role"].as_str().unwrap_or("user"), "content": match &v["content"] {
                Value::Array(a) => a.iter().filter_map(|p| match p["type"].as_str() {
                    Some("image_url") => Some(image(&p["image_url"]["url"], c.pictures && m.vision).unwrap_or_else(|| { kept += 1; json!({"type": "text", "text": KEPT}) })),
                    _ => Some(json!({"type": "text", "text": p["text"].as_str()?})),
                }).collect(),
                Value::String(t) => t.clone().into(),
                _ => Value::from(""),
            }});
            for k in ["tool_call_id", "reasoning_content", "extra"] {
                if !bare(&v, k).is_null() {
                    o[k] = bare(&v, k);
                }
            }
            if let Some(l) = v["tool_calls"].as_array().filter(|l| !l.is_empty()) {
                o["tool_calls"] = l.iter().map(|c| json!({"id": c["id"], "type": "function", "function": {"name": c["function"]["name"], "arguments": args(c)}})).collect();
            }
            o
        })
        .collect();
    e.tools = e.tools.iter().map(|t| json!({"type": "function", "function": {"name": t["function"]["name"], "description": t["function"]["description"], "parameters": t["function"]["parameters"]}})).collect();
    let mut texts = vec![];
    visit(&mut e.tools, &mut e.messages, &mut |s| texts.push(s.clone()));
    texts.extend(e.stops.iter().cloned());
    let mask = Mask::new(&s.rules(), texts.iter().map(String::as_str));
    if !mask.sound() {
        return Err("Tes données personnelles n'ont pas pu être cachées : rien n'a été envoyé.".into());
    }
    visit(&mut e.tools, &mut e.messages, &mut |s| *s = mask.hide(s));
    e.stops.iter_mut().for_each(|s| *s = mask.hide(s));
    // La phrase sur les repères ferme les consignes du début.
    let at = e.messages.iter().take_while(|m| m["role"] == "system" || m["role"] == "developer").count();
    e.messages.insert(at, json!({"role": "system", "content": NOTE}));
    Ok(Ready { errand: e, mask, kept })
}
/// L'image nettoyée, si elle peut partir.
pub fn image(url: &Value, allowed: bool) -> Option<Value> {
    let (_, b) = url.as_str().filter(|_| allowed)?.strip_prefix("data:")?.split_once(";base64,")?;
    let (b, kind) = picture::clean(&own::unbase64(b)?)?;
    Some(json!({"type": "image_url", "image_url": {"url": format!("data:image/{kind};base64,{}", own::base64(&b))}}))
}

impl Gate {
    pub fn new(store: Store) -> Gate {
        Gate { store, memory: Mutex::default(), plain: Mutex::default() }
    }
    fn find(&self, id: &str) -> Result<(&'static Provider, Model), String> {
        let c = self.store.config();
        if !c.open {
            return Err(CLOSED.into());
        }
        let (p, m) = split(id).ok_or_else(|| format!("« {id} » ne désigne aucun modèle en ligne."))?;
        let a = c.account(p.id).ok_or_else(|| format!("Aucune clé enregistrée pour {}.", p.name))?;
        if !a.models.iter().any(|x| x == m) {
            return Err(format!("Le modèle « {m} » n'est pas coché pour {}, dans Réglages, Modèles en ligne.", p.name));
        }
        Ok((p, catalog::known(&self.store, p.id).into_iter().find(|x| x.id == m).unwrap_or(Model { id: m.into(), name: m.into(), ..Default::default() })))
    }

    /// Envoie, et redemande si le service est débordé ou refuse une option.
    fn send(&self, p: &Provider, m: &Model, r: &Ready, id: &str, stop: &Arc<AtomicBool>, tick: &mut dyn FnMut() -> bool) -> Result<cscode::api::Answer, String> {
        let mut plain = self.plain.lock().unwrap().contains(id);
        let started_plain = plain;
        let mut n = 0;
        loop {
            let (path, mut b) = talk::body(p, m, &m.id, &r.errand, plain);
            if p.id == "openrouter" && self.store.config().account(p.id).is_none_or(|a| a.no_keep) {
                b["provider"]["zdr"] = true.into();
            }
            journal::note(&self.store, p.name, &m.id, "discussion", &b, &r.mask);
            // L'attente du premier mot peut durer : le client doit savoir qu'on est là.
            let a = std::thread::scope(|s| {
                let h = s.spawn(|| net::call(&self.store, p, "POST", path, Some(&b), SILENCE, stop));
                while !h.is_finished() {
                    if !tick() {
                        stop.store(true, Relaxed);
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                h.join().unwrap_or(Err("la demande a échoué".into()))
            })?;
            if a.code == 200 {
                if plain && !started_plain {
                    self.plain.lock().unwrap().insert(id.into());
                }
                return Ok(a);
            }
            if let Some(t) = net::again(&a, n) {
                n += 1;
                net::sleep(t, stop)?;
                continue;
            }
            let code = a.code;
            let said = String::from_utf8_lossy(&a.all(1 << 20)?).into_owned();
            let long = ["context length", "maximum context", "too long", "too many tokens", "credit balance"].iter().any(|k| said.to_lowercase().contains(k));
            if matches!(code, 400 | 422) && !plain && !long {
                plain = true;
                continue;
            }
            return Err(r.mask.show(&net::explain(p, code, &said)));
        }
    }

    fn talk(&self, e: Errand, stop: &Arc<AtomicBool>, out: &mut dyn FnMut(Option<Event>) -> bool) -> Result<Return, String> {
        let id = e.model.clone();
        let (p, m) = self.find(&id)?;
        let ours = e.ours;
        let last = e.messages.last().cloned();
        let mut e = e;
        {
            // Rend à chaque réponse passée ce que son fournisseur y avait joint.
            let mem = self.memory.lock().unwrap();
            for i in 0..e.messages.len() {
                let v = &e.messages[i];
                if v["role"] == "assistant" {
                    let calls: Vec<(String, Value)> = v["tool_calls"].as_array().into_iter().flatten().map(|c| (c["function"]["name"].as_str().unwrap_or("").to_owned(), args(c))).collect();
                    let k = trace(&id, i.checked_sub(1).map(|i| &e.messages[i]), &talk::text(&v["content"]), calls.iter().map(|c| (c.0.as_str(), &c.1)));
                    let x = mem.iter().rev().find(|x| x.0 == k).map(|x| x.1.clone());
                    // Un client n'a pas à fournir ce champ lui-même.
                    e.messages[i]["extra"] = x.unwrap_or_default();
                }
            }
        }
        let names: Vec<String> = e.tools.iter().filter_map(|t| t["function"]["name"].as_str().map(str::to_owned)).collect();
        let r = prepare(&self.store, &self.store.config(), &m, e)?;
        let t0 = Instant::now();
        let mut beat = Instant::now();
        // Rien n'est écrit pendant les premières secondes : une clé refusée garde ainsi son vrai code d'erreur.
        let mut tick = |quiet: u64, out: &mut dyn FnMut(Option<Event>) -> bool| {
            if beat.elapsed() < Duration::from_secs(quiet) {
                return true;
            }
            beat = Instant::now();
            out(None)
        };
        let _guard = net::watch(&self.store, stop);
        let a = self.send(p, &m, &r, &id, stop, &mut || tick(5, out))?;

        let (tx, rx) = mpsc::sync_channel::<Result<String, String>>(256);
        let mut body = a.body;
        std::thread::spawn(move || {
            loop {
                let mut l = String::new();
                match body.read_line(&mut l) {
                    Ok(0) => return,
                    Ok(_) => {
                        if tx.send(Ok(l)).is_err() {
                            return;
                        }
                    }
                    Err(e) => return drop(tx.send(Err(e.to_string()))),
                }
            }
        });
        let mut rd = Reader::new(p);
        let (mut text, mut think) = (Restore::default(), Restore::default());
        let (mut said, mut first, mut heard) = (String::new(), None, Instant::now());
        let mut gone = false;
        let mut say = |e: Event, first: &mut Option<Duration>| {
            first.get_or_insert_with(|| t0.elapsed());
            out(Some(e))
        };
        while !rd.done || p.wire == Wire::Chat {
            let l = match rx.recv_timeout(Duration::from_secs(2)) {
                Ok(Ok(l)) => l,
                Ok(Err(x)) if x.contains(STOPPED) => break,
                Ok(Err(x)) => return Err(format!("La réponse de {} a été coupée : {x}", p.name)),
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(_) if stop.load(Relaxed) => break,
                // Tout est dit, mais la connexion reste ouverte.
                Err(_) if rd.done => break,
                Err(_) if heard.elapsed() > SILENCE => return Err(format!("{} ne répond plus.", p.name)),
                Err(_) => {
                    // Une réflexion vide entretient la connexion sans rien montrer.
                    if !say(Event::Think(String::new()), &mut Some(Duration::ZERO)) {
                        gone = true;
                        break;
                    }
                    continue;
                }
            };
            heard = Instant::now();
            let l = l.trim();
            let d = match l.strip_prefix("data:") {
                Some("[DONE]" | " [DONE]") => break,
                Some(d) => d.trim(),
                // Une erreur arrive parfois en JSON nu.
                None if l.starts_with('{') => l,
                None => continue,
            };
            let Ok(v) = serde_json::from_str::<Value>(d) else { continue };
            for x in rd.take(&v).map_err(|x| format!("{} : {}", p.name, r.mask.show(&x)))? {
                let e = match x {
                    Piece::Text(t) => {
                        // La réflexion est finie : rien ne doit y rester retenu.
                        let h = think.end(&r.mask);
                        if !h.is_empty() && !say(Event::Think(h), &mut first) {
                            gone = true;
                        }
                        let t = text.push(&r.mask, &t);
                        said += &t;
                        Event::Text(t)
                    }
                    Piece::Think(t) => Event::Think(think.push(&r.mask, &t)),
                };
                let empty = matches!(&e, Event::Text(t) | Event::Think(t) if t.is_empty());
                if !empty && !say(e, &mut first) {
                    gone = true;
                }
            }
            if gone {
                break;
            }
        }
        let cut = stop.load(Relaxed);
        if !self.store.config().open {
            return Err(CLOSED.into());
        }
        if gone || cut {
            stop.store(true, Relaxed);
        } else if !rd.done && said.is_empty() && rd.calls.is_empty() {
            return Err(format!("{} a coupé la connexion avant de répondre.", p.name));
        }
        for (h, think) in [(think.end(&r.mask), true), (text.end(&r.mask), false)] {
            if !h.is_empty() && !gone {
                if !think {
                    said += &h;
                }
                say(if think { Event::Think(h) } else { Event::Text(h) }, &mut first);
            }
        }
        // Une réponse coupée ne lance aucun outil : ses arguments peuvent être tronqués.
        let mut calls: Vec<(String, Value)> = vec![];
        if !cut && !gone && !rd.full && (rd.done || p.wire == Wire::Chat) {
            for c in &rd.calls {
                let name = names.iter().find(|n| talk::tool_name(n) == c.name).cloned().unwrap_or_else(|| c.name.clone());
                let raw = if c.args.trim().is_empty() { "{}" } else { &c.args };
                let mut a = serde_json::from_str::<Value>(raw).ok().filter(Value::is_object).ok_or_else(|| format!("{} a appelé l'outil « {name} » avec des arguments illisibles. Relance la demande.", p.name))?;
                r.mask.show_value(&mut a);
                calls.push((name, a));
            }
        }
        for (n, a) in &calls {
            say(Event::Call(n.clone(), a.clone()), &mut first);
        }
        let x = rd.extra(p);
        if !x.is_null() && !cut && !gone {
            let mut mem = self.memory.lock().unwrap();
            mem.push_back((trace(&id, last.as_ref(), &said, calls.iter().map(|c| (c.0.as_str(), &c.1))), x));
            while mem.len() > 600 {
                mem.pop_front();
            }
        }
        let cost = rd.cost.or(m.price.map(|(i, o)| (rd.read as f64 * i + rd.written as f64 * o) / 1e6));
        self.store.count(p.id, rd.read, rd.cached, rd.written, cost);
        let first = first.unwrap_or_else(|| t0.elapsed());
        let mut note = json!({"provider": p.name, "model": m.name, "hidden": r.mask.list().len(), "kept": r.kept, "cost": cost, "cached": rd.cached});
        if ours {
            // Seule notre propre fenêtre voit la correspondance.
            note["list"] = r.mask.list().iter().map(|(v, k, w): &(String, String, Kind)| json!([v, k, w.label()])).collect();
        }
        Ok(Return {
            report: Report { prompt: rd.read as usize, reused: rd.cached as usize, read: rd.read as usize, prompt_time: first, tokens: rd.written as usize, time: t0.elapsed().saturating_sub(first), ..Default::default() },
            full: rd.full,
            note,
        })
    }
}

impl Online for Gate {
    fn models(&self) -> Vec<Value> {
        let c = self.store.config();
        if !c.open {
            return vec![];
        }
        let mut out = vec![];
        for p in catalog::PROVIDERS.iter().filter(|p| p.wire != Wire::None) {
            let Some(a) = c.account(p.id) else { continue };
            let known = catalog::known(&self.store, p.id);
            for id in &a.models {
                let m = known.iter().find(|m| m.id == *id).cloned().unwrap_or_default();
                let context = if m.context > 0 { m.context } else { 131_072 }.min(c.context);
                let name = if m.name.is_empty() { id } else { &m.name };
                out.push(json!({
                    "id": format!("{ONLINE}{}/{id}", p.id), "object": "model", "type": "model", "display_name": format!("{} · {name}", p.name),
                    "created": if m.created < 1 << 33 { m.created } else { 0 }, "owned_by": p.id, "size": 0, "context": context, "vision": m.vision && c.pictures, "online": true,
                }));
            }
        }
        out
    }
    fn refuse(&self, model: &str) -> Option<String> {
        if let Err(e) = self.find(model) {
            return Some(e);
        }
        let most = self.store.config().daily;
        (most > 0 && self.store.spent_today() >= most).then(|| format!("Ta limite de {most} tokens par jour en ligne est atteinte. Change-la dans Réglages, Modèles en ligne, ou prends un modèle de ce PC."))
    }
    fn answer(&self, e: Errand, stop: &Arc<AtomicBool>, out: &mut dyn FnMut(Option<Event>) -> bool) -> Result<Return, String> {
        let r = self.talk(e, stop, out);
        if stop.load(Relaxed) && self.store.config().open && r.is_err() {
            // Arrêtée par l'utilisateur avant le premier mot.
            return Ok(Return { report: Report::default(), full: false, note: json!({"provider": "", "hidden": 0, "kept": 0}) });
        }
        r
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::config::tests::temp;
    use std::io::{BufReader, Read, Write};
    use std::net::TcpListener;

    /// Un faux fournisseur : répond à son tour chaque réponse donnée, et garde ce qu'il a reçu.
    pub fn fake(answers: Vec<(u16, &'static str, String)>) -> (String, Arc<Mutex<Vec<(String, String)>>>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = format!("http://{}", l.local_addr().unwrap());
        let got: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
        let (g, own) = (got.clone(), at.clone());
        std::thread::spawn(move || {
            for (n, c) in l.incoming().flatten().enumerate() {
                let mut r = BufReader::new(c.try_clone().unwrap());
                let (mut head, mut len) = (String::new(), 0);
                loop {
                    let mut s = String::new();
                    r.read_line(&mut s).unwrap();
                    if s.trim().is_empty() {
                        break;
                    }
                    if let Some(x) = s.to_lowercase().strip_prefix("content-length:") {
                        len = x.trim().parse().unwrap();
                    }
                    head += &s;
                }
                let mut b = vec![0; len];
                r.read_exact(&mut b).unwrap();
                g.lock().unwrap().push((head, String::from_utf8(b).unwrap()));
                let (code, kind, body) = answers.get(n).or(answers.last()).unwrap().clone();
                let mut c = c;
                // « … » : la réponse commence, puis plus rien.
                let hang = body.ends_with('…');
                let body = body.trim_end_matches('…').replace("\"@/", &format!("\"{own}/"));
                let _ = write!(c, "HTTP/1.1 {code} X\r\nContent-Type: {kind}\r\nRetry-After: 0\r\nConnection: close\r\n\r\n{body}");
                if hang {
                    std::thread::sleep(Duration::from_secs(20));
                }
            }
        });
        (at, got)
    }
    pub fn sse(l: &[Value]) -> (u16, &'static str, String) {
        (200, "text/event-stream", l.iter().map(|v| format!("data: {v}\n\n")).collect::<String>() + "data: [DONE]\n\n")
    }
    pub fn opened(name: &str, id: &str, url: &str, model: &str) -> Store {
        let s = temp(name);
        s.set_key(catalog::provider(id).unwrap(), "cle-du-fournisseur").unwrap();
        s.change(|c| {
            c.open = true;
            let a = c.accounts.get_mut(id).unwrap();
            a.url = url.into();
            a.models = vec![model.into()];
        })
        .unwrap();
        s
    }
    pub fn errand(model: &str, messages: Value) -> Errand {
        Errand { model: model.into(), messages: messages.as_array().unwrap().clone(), tools: vec![], max: None, temperature: None, stops: vec![], think: None, effort: None, ours: true }
    }
    fn run(g: &Gate, e: Errand) -> (Result<Return, String>, String, Vec<(String, Value)>) {
        let (mut t, mut c) = (String::new(), vec![]);
        let r = g.answer(e, &Arc::default(), &mut |x| {
            match x {
                Some(Event::Text(s)) => t += &s,
                Some(Event::Call(n, a)) => c.push((n, a)),
                _ => {}
            }
            true
        });
        (r, t, c)
    }

    #[test]
    fn personal_data_stays_home() {
        let say = |t: &str| json!({"choices": [{"delta": {"content": t}}]});
        let (url, got) = fake(vec![
            (429, "application/json", "{}".into()),
            sse(&[say("Bonjour CACHE_N"), say("OM_1 ! J'écris à CACHE_EMAIL"), say("_1."), json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "z", "function": {"name": "ecrire", "arguments": "{\"chemin\":\"C:\\\\Users\\\\CACHE_NOM_3\\\\a.txt\"}"}}]}, "finish_reason": "tool_calls"}], "usage": {"prompt_tokens": 100, "completion_tokens": 9}})]),
        ]);
        let s = opened("gate", "deepseek", &url, "v");
        let g = Gate::new(s.clone());
        assert!(g.models()[0]["id"] == "api/deepseek/v" && g.refuse("api/deepseek/autre").is_some() && g.refuse("api/deepseek/v").is_none());
        let img = json!({"type": "image_url", "image_url": {"url": "data:image/png;base64,QUJD"}});
        let mut e = errand(
            "api/deepseek/v",
            json!([
                {"role": "system", "content": "Aide."},
                {"role": "user", "content": [img, {"type": "text", "text": "Je m'appelle Awa Kaboré, awa@kabore.bf, C:\\Users\\karlz\\a.txt"}], "metadata": {"device": "PC-DE-AWA"}},
                {"role": "assistant", "content": "", "tool_calls": [{"id": "1", "function": {"name": "ecrire", "arguments": "{\"chemin\":\"C:\\\\Users\\\\karlz\\\\b.txt\",\"a\":{\"awa@kabore.bf\":1}}"}}]},
                {"role": "tool", "tool_call_id": "1", "content": "écrit pour Kaboré"},
            ]),
        );
        e.tools = vec![json!({"type": "function", "function": {"name": "ecrire", "description": "Écrit pour awa@kabore.bf", "parameters": {"type": "object", "properties": {"chemin": {"type": "string"}}}}})];
        let (r, t, c) = run(&g, e);
        let r = r.unwrap();
        assert_eq!(t, "Bonjour Awa ! J'écris à awa@kabore.bf.");
        assert_eq!(c, [("ecrire".to_owned(), json!({"chemin": "C:\\Users\\karlz\\a.txt"}))]);
        assert!(r.note["kept"] == 1 && r.note["hidden"] == 4 && r.report.prompt == 100 && s.spent_today() == 109);
        let got = got.lock().unwrap();
        assert_eq!(got.len(), 2, "le refus passager a été redemandé");
        let (head, body) = &got[1];
        for w in ["Awa", "awa", "Kabor", "kabore", "karlz", "PC-DE-AWA", "QUJD", "metadata"] {
            assert!(!body.contains(w), "{w} est parti : {body}");
        }
        assert!(head.contains("Authorization: Bearer cle-du-fournisseur") && head.contains("Mozilla") && body.contains("CACHE_EMAIL_1") && body.contains("non envoyée"));
        // Le journal montre ce qui est parti, jamais la clé.
        let j = journal::read(&s);
        assert!(j.len() == 2 && !j[0].to_string().contains("Kabor") && !j[0].to_string().contains("cle-du-fournisseur"));
        let _ = std::fs::remove_dir_all(&s.dir);
    }

    #[test]
    fn closed_means_nothing_leaves() {
        let (url, got) = fake(vec![(200, "text/event-stream", "data: {\"choices\":[{\"delta\":{\"content\":\"Deb\"}}]}\n\n…".into())]);
        let s = opened("ferme2", "deepseek", &url, "v");
        let g = Gate::new(s.clone());
        s.change(|c| c.open = false).unwrap();
        let ask = || errand("api/deepseek/v", json!([{"role": "user", "content": "x"}]));
        assert!(g.models().is_empty() && g.refuse("api/deepseek/v").unwrap() == CLOSED && run(&g, ask()).0.err().unwrap() == CLOSED);
        assert!(net::call(&s, catalog::provider("deepseek").unwrap(), "GET", "/models", None, SILENCE, &Arc::default()).is_err());
        assert!(net::download(&s, &url, 10, &Arc::default()).is_err() && got.lock().unwrap().is_empty());
        // Fermer pendant une réponse la coupe aussitôt.
        s.change(|c| c.open = true).unwrap();
        let s2 = s.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(700));
            s2.change(|c| c.open = false).unwrap();
        });
        let t = Instant::now();
        let (r, said, _) = run(&g, ask());
        assert!(r.err().unwrap() == CLOSED && said == "Deb" && t.elapsed() < Duration::from_secs(5));
        // Limite du jour.
        s.change(|c| (c.open, c.daily) = (true, 50)).unwrap();
        s.count("deepseek", 60, 0, 0, None);
        assert!(g.refuse("api/deepseek/v").unwrap().contains("limite"));
        let _ = std::fs::remove_dir_all(&s.dir);
    }

    #[test]
    fn retries_without_refused_options_and_gives_back_reasoning() {
        let ok = |t: &str| sse(&[json!({"choices": [{"delta": {"reasoning_content": "secret du modèle"}}]}), json!({"choices": [{"delta": {"content": t}, "finish_reason": "stop"}]})]);
        let (url, got) = fake(vec![(400, "application/json", "{\"error\":{\"message\":\"unknown stream_options\"}}".into()), ok("Un"), ok("Deux"), (401, "application/json", "{\"error\":{\"message\":\"bad\"}}".into())]);
        let s = opened("options", "deepseek", &url, "v");
        let g = Gate::new(s.clone());
        let tool = json!({"type": "function", "function": {"name": "a", "parameters": {"type": "object"}}});
        let ask = |m: Value| Errand { tools: vec![tool.clone()], ..errand("api/deepseek/v", m) };
        let (r, t, _) = run(&g, ask(json!([{"role": "user", "content": "x"}])));
        assert!(r.is_ok() && t == "Un");
        let (r, t, _) = run(&g, ask(json!([{"role": "user", "content": "x"}, {"role": "assistant", "content": "Un"}, {"role": "user", "content": "y"}])));
        assert!(r.is_ok() && t == "Deux");
        assert!(run(&g, ask(json!([{"role": "user", "content": "x"}]))).0.err().unwrap().contains("refuse la clé"));
        let got = got.lock().unwrap();
        assert!(got[0].1.contains("stream_options") && !got[1].1.contains("stream_options") && !got[2].1.contains("stream_options"));
        let b: Value = serde_json::from_str(&got[2].1).unwrap();
        assert_eq!(b["messages"][2]["reasoning_content"], "secret du modèle");
        let _ = std::fs::remove_dir_all(&s.dir);
    }

    /// OpenRouter choisit l'hébergeur : on exige qu'il ne garde rien, sauf si la personne l'a levé.
    #[test]
    fn openrouter_must_not_keep() {
        let ok = || sse(&[json!({"choices": [{"delta": {"content": "Oui"}, "finish_reason": "stop"}]})]);
        let (url, got) = fake(vec![ok(), ok()]);
        let s = opened("zdr", "openrouter", &url, "a/b");
        let g = Gate::new(s.clone());
        let ask = || errand("api/openrouter/a/b", json!([{"role": "user", "content": "x"}]));
        assert!(run(&g, ask()).0.is_ok());
        s.change(|c| c.accounts.get_mut("openrouter").unwrap().no_keep = false).unwrap();
        assert!(run(&g, ask()).0.is_ok());
        let sent: Vec<Value> = got.lock().unwrap().iter().map(|x| serde_json::from_str(&x.1).unwrap()).collect();
        assert!(sent[0]["provider"]["zdr"] == true && sent[1]["provider"]["zdr"].is_null());
        assert!(sent.iter().all(|b| b["provider"]["data_collection"] == "deny"));
        let _ = std::fs::remove_dir_all(&s.dir);
    }

    #[test]
    fn images_leave_only_when_allowed_and_cleaned() {
        let chunk = |k: &[u8], d: &[u8]| [&(d.len() as u32).to_be_bytes()[..], k, d, &[0; 4]].concat();
        let b = [&b"\x89PNG\r\n\x1a\n"[..], &chunk(b"tEXt", b"GPS 12.37"), &chunk(b"IDAT", b"xx"), &chunk(b"IEND", b"")].concat();
        let u = Value::from(format!("data:image/png;base64,{}", own::base64(&b)));
        assert!(image(&u, false).is_none() && image(&"https://x.fr/a.png".into(), true).is_none());
        let i = image(&u, true).unwrap();
        let sent = own::unbase64(i["image_url"]["url"].as_str().unwrap().split(',').nth(1).unwrap()).unwrap();
        assert!(!sent.windows(3).any(|w| w == b"GPS") && sent.len() == b.len() - 21);
    }

    /// Le temps pris pour cacher une longue discussion d'agent.
    #[test]
    fn hides_fast_enough() {
        let t: String = (0..6000).map(|i| format!("let valeur_{i} = calcule({i}, \"texte {i}\"); // Marie Dupont, C:\\Users\\karlz\\f{i}.rs\n")).collect();
        let s = temp("vite");
        let m: Vec<Value> = t.as_bytes().chunks(20_000).map(|c| json!({"role": "user", "content": String::from_utf8_lossy(c)})).collect();
        let e = errand("api/deepseek/v", Value::Array(m));
        let t0 = Instant::now();
        let r = prepare(&s, &Config::default(), &Model::default(), e).unwrap();
        println!("{} Ko cachés en {:?}", t.len() / 1024, t0.elapsed());
        assert!(!r.errand.messages[0]["content"].as_str().unwrap().contains("Dupont"));
    }
}
