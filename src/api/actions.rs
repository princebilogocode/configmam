//! La table des actions, commune à l'API et à MCP : nom, droit demandé, paramètres, et ce qu'elle fait.
//! Une action vérifie d'abord tout et rend un [`Plan`] ; rien ne change avant que l'accord soit donné.

use super::*;

mod ia;
mod ordi;

pub struct Action {
    pub name: &'static str,
    pub title: &'static str,
    /// Ce que l'agent doit savoir pour bien l'employer.
    pub what: &'static str,
    /// Un seul de ces droits suffit. Vide : toute clé valable.
    pub rights: &'static [&'static str],
    /// Ne change rien : jamais d'accord à demander.
    pub read: bool,
    /// Supprime, arrête ou désinstalle.
    pub harsh: bool,
    pub takes: fn() -> Value,
    pub run: fn(&Cx, &Value) -> Result<Plan, Fail>,
}

impl Action {
    /// Ce que la clé peut faire de cette action ; `None` si rien.
    pub fn level(&self, k: &Key) -> Option<u8> {
        if self.rights.is_empty() {
            return Some(keys::YES);
        }
        self.rights.iter().map(|r| k.level(r)).max().filter(|l| *l != NO)
    }
    /// Faut-il l'accord de l'utilisateur ? Regarder n'en demande pas, sauf ses discussions.
    pub fn asks(&self, k: &Key) -> bool {
        self.level(k) == Some(ASK) && (!self.read || self.rights == ["historique"])
    }
}

pub fn all() -> impl Iterator<Item = &'static Action> {
    ordi::ACTIONS.iter().chain(ia::ACTIONS)
}
pub fn find(name: &str) -> Option<&'static Action> {
    all().find(|a| a.name == name)
}
pub fn allowed(k: &Key) -> impl Iterator<Item = &'static Action> {
    all().filter(|a| a.level(k).is_some())
}

// ---------------------------------------------------------------- paramètres

type Prop = (&'static str, Value);

/// Le schéma d'une action. Un `*` devant un nom le rend obligatoire.
fn takes(props: Vec<Prop>) -> Value {
    let need: Vec<&str> = props.iter().filter_map(|p| p.0.strip_prefix('*')).collect();
    let all: serde_json::Map<String, Value> = props.iter().map(|(n, v)| (n.trim_start_matches('*').to_owned(), v.clone())).collect();
    json!({"type": "object", "properties": all, "required": need, "additionalProperties": false})
}
fn nothing() -> Value {
    takes(vec![])
}
fn text(what: &str) -> Value {
    json!({"type": "string", "description": what})
}
fn one(what: &str, of: &[&str]) -> Value {
    json!({"type": "string", "enum": of, "description": what})
}
fn int(what: &str, min: i64, max: i64) -> Value {
    json!({"type": "integer", "minimum": min, "maximum": max, "description": what})
}
fn num(what: &str, min: f64, max: f64) -> Value {
    json!({"type": "number", "minimum": min, "maximum": max, "description": what})
}
fn flag(what: &str) -> Value {
    json!({"type": "boolean", "description": what})
}
fn many(what: &str, of: Value) -> Value {
    json!({"type": "array", "items": of, "minItems": 1, "maxItems": 200, "description": what})
}

/// Compare les paramètres reçus au schéma. Le message dit à l'agent quoi corriger.
pub fn check(schema: &Value, args: &Value) -> Result<(), Fail> {
    let Some(o) = args.as_object() else { return Err("Les paramètres doivent être un objet JSON.".into()) };
    let props = &schema["properties"];
    for n in schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        if o.get(n).is_none_or(Value::is_null) {
            return Err(format!("Il manque le paramètre « {n} ».").into());
        }
    }
    for (n, v) in o.iter().filter(|x| !x.1.is_null()) {
        let Some(p) = props.get(n) else {
            let known: Vec<&str> = props.as_object().into_iter().flatten().map(|x| x.0.as_str()).collect();
            return Err(format!("Paramètre inconnu : « {n} ». Connus : {}.", if known.is_empty() { "aucun".into() } else { known.join(", ") }).into());
        };
        fits(n, p, v)?;
    }
    Ok(())
}
fn fits(n: &str, p: &Value, v: &Value) -> Result<(), Fail> {
    let bad = |t: String| Err(Fail::Bad(format!("« {n} » {t}")));
    let range = |x: f64| p["minimum"].as_f64().is_none_or(|m| x >= m) && p["maximum"].as_f64().is_none_or(|m| x <= m);
    match p["type"].as_str().unwrap_or_default() {
        "string" => match v.as_str() {
            None => bad("doit être un texte.".into()),
            Some(s) if s.len() > 2 << 20 || s.contains('\0') => bad("est trop long ou illisible.".into()),
            Some(s) => match p["enum"].as_array() {
                Some(e) if !e.iter().any(|x| x == s) => bad(format!("doit valoir : {}.", e.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "))),
                _ => Ok(()),
            },
        },
        "boolean" if !v.is_boolean() => bad("doit valoir true ou false.".into()),
        t @ ("integer" | "number") => match v.as_f64() {
            Some(x) if (t == "number" || v.is_i64() || v.is_u64()) && range(x) => Ok(()),
            _ => bad(format!("doit être un nombre{} de {} à {}.", if t == "integer" { " entier" } else { "" }, p["minimum"], p["maximum"])),
        },
        "array" => match v.as_array() {
            Some(a) if !a.is_empty() && a.len() <= 200 => a.iter().try_for_each(|x| fits(n, &p["items"], x)),
            _ => bad("doit être une liste non vide, de 200 éléments au plus.".into()),
        },
        _ => Ok(()),
    }
}

fn s<'a>(a: &'a Value, n: &str) -> &'a str {
    a[n].as_str().unwrap_or_default().trim()
}
fn f(a: &Value, n: &str, or: f32) -> f32 {
    a[n].as_f64().map_or(or, |x| x as f32)
}
fn u(a: &Value, n: &str, or: u64) -> u64 {
    a[n].as_u64().unwrap_or(or)
}
fn b(a: &Value, n: &str) -> bool {
    a[n].as_bool().unwrap_or(false)
}
fn ids(a: &Value, n: &str) -> Vec<u64> {
    a[n].as_array().into_iter().flatten().filter_map(Value::as_u64).collect()
}

/// Une lecture : rien à montrer ni à confirmer.
fn read(go: impl FnOnce() -> Result<Value, String> + 'static) -> Result<Plan, Fail> {
    Plan::new("", move |_| go().map(Out::Json))
}
/// Une action qui se termine tout de suite.
fn act(say: impl Into<String>, go: impl FnOnce() -> Result<Value, String> + 'static) -> Result<Plan, Fail> {
    Plan::new(say, move |_| go().map(Out::Json))
}
/// Début d'un texte, pour une phrase montrée à l'utilisateur. Une seule ligne : un texte reçu ne doit pas imiter la fenêtre.
fn brief(t: &str, n: usize) -> String {
    let flat = t.split_whitespace().collect::<Vec<_>>().join(" ");
    let cut: String = flat.chars().filter(|c| !c.is_control()).take(n).collect();
    if flat.chars().count() > n { format!("{cut}…") } else { cut }
}
fn gb(b: u64) -> f64 {
    (b as f64 / 1e8).round() / 10.0
}
fn round(x: impl Into<f64>) -> f64 {
    (x.into() * 10.0).round() / 10.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_is_sound() {
        let mut names = std::collections::HashSet::new();
        for a in all() {
            assert!(names.insert(a.name) && a.name.chars().all(|c| c.is_ascii_lowercase() || c == '_'), "{}", a.name);
            assert!(a.rights.iter().all(|r| keys::right(r).is_some()), "{}", a.name);
            assert!(!(a.read && a.harsh), "{}", a.name);
            // Ce qui supprime ou arrête doit pouvoir demander un accord.
            assert!(!a.harsh || a.rights.iter().all(|r| keys::right(r).is_some_and(|r| r.risky)), "{}", a.name);
            let t = (a.takes)();
            assert!(t["properties"].as_object().unwrap().values().all(|p| p["description"].is_string() && p["type"].is_string()), "{}", a.name);
        }
        // Chaque droit sert à quelque chose ; « fichiers » et « en_ligne » s'ajoutent aux autres.
        assert!(keys::RIGHTS.iter().all(|r| ["fichiers", "en_ligne"].contains(&r.id) || all().any(|a| a.rights.contains(&r.id))));
        // Rien ne touche aux clés ni au serveur.
        assert!(!all().any(|a| ["cle", "acces", "droit"].iter().any(|w| a.name.contains(w)) && a.name != "mes_droits"));
    }

    #[test]
    fn looking_never_asks_except_at_talks() {
        let mut k = Key::default();
        k.rights = keys::profile(2);
        let asks = |n: &str| find(n).unwrap().asks(&k);
        assert!(asks("lire_discussion") && asks("arreter_logiciel") && asks("supprimer_modele") && asks("changer_reglages"));
        assert!(!asks("etat_ordinateur") && !asks("restes_logiciel") && !asks("reglages") && !asks("creer_image") && !asks("taches"));
    }

    #[test]
    fn parameters_are_checked() {
        let t = takes(vec![("*nom", text("x")), ("n", int("x", 1, 5)), ("mode", one("x", &["a", "b"])), ("ids", many("x", int("x", 0, 9)))]);
        assert!(check(&t, &json!({"nom": "a", "n": 5, "mode": "b", "ids": [1, 2]})).is_ok() && check(&t, &json!({"nom": "a", "n": null})).is_ok());
        for (v, why) in [
            (json!([]), "objet"), (json!({}), "manque"), (json!({"nom": null}), "manque"), (json!({"nom": 3}), "texte"), (json!({"nom": "a", "n": 6}), "de 1 à 5"),
            (json!({"nom": "a", "n": 2.5}), "entier"), (json!({"nom": "a", "mode": "c"}), "a, b"), (json!({"nom": "a", "ids": []}), "liste"), (json!({"nom": "a", "ids": [10]}), "de 0 à 9"),
            (json!({"nom": "a", "chemin": "x"}), "inconnu"),
        ] {
            assert!(check(&t, &v).unwrap_err().text().contains(why), "{v}");
        }
    }

    #[test]
    fn a_shown_text_stays_on_one_line() {
        assert_eq!(brief("a\n\n  b\tc", 9), "a b c");
        assert_eq!(brief("abcdef", 3), "abc…");
    }

    #[test]
    fn the_guide_names_every_action() {
        let doc = include_str!("../../API.md");
        let missing: Vec<&str> = all().map(|a| a.name).filter(|n| !doc.contains(&format!("`{n}`"))).collect();
        assert!(missing.is_empty(), "absentes d'API.md : {missing:?}");
    }
}
