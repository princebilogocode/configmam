//! La ligne de commande.

use crate::agent::{Core, Event, Input, Options, Reply, title};
use crate::conf::{self, Conf, Scope};
use crate::perm::Mode;
use crate::session::{self, Session};
use crate::ui::{App, NAME};
use crate::{host, skills, term};
use serde_json::{Value, json};
use std::io::{IsTerminal, Read, Write};

const HELP: &str = "CStudio Code : un outil de code qui travaille avec les modèles de ton ordinateur.

  cscode [options] [demande]     ouvrir, avec une première demande si tu veux
  cscode -p \"demande\"            répondre et quitter ; lit aussi l'entrée standard
  cscode mcp add nom -- programme arguments…   |  mcp add nom https://…  
  cscode mcp list | get nom | login nom | logout nom | add-json nom '{…}' | remove nom
  cscode skills add source       |  skills list  |  skills remove nom
  cscode plugin install source   |  plugin list | enable | disable | update | remove nom
  cscode ide                     relier VS Code, Cursor, Windsurf, VSCodium et JetBrains
  cscode acp                     servir un éditeur qui parle « Agent Client Protocol » (JetBrains, Zed…)
  cscode schedule add quand \"demande\" [--permission-mode mode] [--allowedTools …] [--model nom]
                                 lancer plus tard, fenêtre fermée : 30m, 9:00, \"lun-ven 9:00\", \"2027-01-15 9:00\"
  cscode schedule list | remove identifiant | run identifiant

Options
  -c, --continue                 reprendre la dernière discussion de ce dossier
  -r, --resume [identifiant]     choisir une discussion à reprendre
  --fork-session                 avec -c ou -r : continuer dans une copie
  --session-id identifiant       donner son identifiant à la nouvelle discussion
  -n, --name nom                 donner un nom à la discussion
  -w, --worktree [nom]           travailler dans une copie Git à part (.cstudio/worktrees)
  --model nom                    modèle à utiliser
  --fallback-model nom           modèle à prendre si le premier n'est pas installé
  --effort low|medium|high       réflexion : jamais, au début de chaque demande, avant chaque action
  --permission-mode mode         default, acceptEdits, plan, auto (le modèle juge), dontAsk (refuser sans demander), bypassPermissions
  --allowedTools \"Read,Bash(npm test *)\" permis sans demander
  --disallowedTools \"WebFetch\"           interdit
  --add-dir dossier              autre dossier accessible
  --tools \"Read,Grep\"             seuls outils donnés au modèle (\"\" : aucun)
  --system-prompt texte          remplacer les consignes de base (--system-prompt-file fichier)
  --append-system-prompt texte   consigne ajoutée (--append-system-prompt-file fichier)
  --settings fichier ou JSON     réglages de cette session
  --mcp-config fichier ou JSON   serveurs MCP de cette session ; --strict-mcp-config : aucun autre
  --agent nom                    assistant qui tient la discussion ; --agents JSON : en définir
  --plugin-dir dossier           charger une extension sans l'installer
  --max-turns n                  nombre d'étapes au plus
  --output-format text|json|stream-json   avec -p ; --include-partial-messages : texte au fil de l'eau
  --input-format text|stream-json         avec -p : plusieurs demandes, une par ligne de JSON
  --json-schema JSON             avec -p : réponse finale conforme à ce schéma
  --no-session-persistence       avec -p : ne rien garder de la discussion
  --url adresse                  autre serveur « chat completions » (clé : CSCODE_KEY)
  --dangerously-skip-permissions tout accepter : seulement dans un dossier sans risque
  -v, --version    -h, --help";

/// Point d'entrée, avec les arguments après le nom du programme. Rend le code de fin.
pub fn main(args: Vec<String>) -> i32 {
    match run(args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}
fn list(t: &str) -> Vec<String> {
    let (mut out, mut cur, mut deep) = (vec![], String::new(), 0);
    for c in t.chars() {
        match c {
            '(' => deep += 1,
            ')' => deep -= 1,
            ',' if deep == 0 => {
                out.push(std::mem::take(&mut cur).trim().to_owned());
                continue;
            }
            _ => {}
        }
        cur.push(c);
    }
    out.push(cur.trim().to_owned());
    out.retain(|x| !x.is_empty());
    out
}

fn run(args: Vec<String>) -> Result<i32, String> {
    let here = std::env::current_dir().map_err(|e| e.to_string())?;
    match args.first().map(String::as_str) {
        Some("mcp" | "skills" | "plugin") => return manage(&args, &here),
        Some("ide") => {
            let l = crate::ide::editors();
            let jet = crate::acp::has_jetbrains();
            if l.is_empty() && !jet {
                return Err("Aucun éditeur connu trouvé sur ce PC. Un éditeur qui parle « Agent Client Protocol » peut lancer : cscode acp".into());
            }
            let mut code = 0;
            if jet {
                println!("JetBrains : inscrit dans {}. Choisis {NAME} dans la liste des agents de l'AI Chat.", crate::acp::jetbrains(&conf::home())?.display());
            }
            for (p, n) in l {
                match crate::ide::install(&p, &args[1..]) {
                    Ok(()) => println!("{n} : extension installée."),
                    Err(e) => {
                        eprintln!("{n} : {e}");
                        code = 1;
                    }
                }
            }
            return Ok(code);
        }
        Some("acp") => {
            let url = args.iter().position(|a| a == "--url").and_then(|i| args.get(i + 1)).cloned();
            crate::acp::main(url);
            return Ok(0);
        }
        Some("schedule") => return schedule(&args[1..], &here),
        _ => {}
    }
    let (mut print, mut go_on, mut resume, mut model, mut mode, mut format, mut url, mut extra) = (false, false, None::<String>, None::<String>, None, "text".to_owned(), None, String::new());
    let (mut flags, mut fork, mut keep, mut quiet, mut id, mut name, mut tree, mut fallback) = (json!({}), false, true, false, None::<String>, None::<String>, None::<String>, None::<String>);
    let (mut input, mut schema, mut partial, mut more, mut servers) = ("text".to_owned(), None::<Value>, false, vec![], vec![]);
    let (mut allow, mut deny, mut dirs, mut turns, mut free, mut words, mut verbose) = (vec![], vec![], vec![], 0, false, vec![], false);
    let mut it = args.into_iter().peekable();
    while let Some(a) = it.next() {
        let (a, own) = match a.split_once('=').filter(|_| a.starts_with("--")) {
            Some((k, v)) => (k.to_owned(), Some(v.to_owned())),
            None => (a, None),
        };
        let mut val = |n: &str| own.clone().or_else(|| it.next()).ok_or(format!("{n} attend une valeur"));
        match a.as_str() {
            "-h" | "--help" => {
                println!("{HELP}");
                return Ok(0);
            }
            "-v" | "--version" => {
                println!("{} ({NAME})", env!("CARGO_PKG_VERSION"));
                return Ok(0);
            }
            "-p" | "--print" => print = true,
            "-c" | "--continue" => go_on = true,
            "-r" | "--resume" => resume = Some(own.clone().or_else(|| it.next_if(|x| !x.starts_with('-'))).unwrap_or_default()),
            "--model" => model = Some(val("--model")?),
            "--permission-mode" => {
                let m = val("--permission-mode")?;
                if m == "dontAsk" {
                    quiet = true;
                    continue;
                }
                mode = Some(Mode::parse(&m).ok_or(format!("mode inconnu : {m}"))?);
            }
            "--allowedTools" | "--allowed-tools" => allow.extend(list(&val("--allowedTools")?)),
            "--disallowedTools" | "--disallowed-tools" => deny.extend(list(&val("--disallowedTools")?)),
            "--add-dir" => dirs.push(conf::resolve(&here, &val("--add-dir")?)),
            "--append-system-prompt" => extra = val("--append-system-prompt")?,
            "--append-system-prompt-file" => extra = content(&here, &val("--append-system-prompt-file")?)?,
            "--system-prompt" => flags["systemPrompt"] = val("--system-prompt")?.into(),
            "--system-prompt-file" => flags["systemPrompt"] = content(&here, &val("--system-prompt-file")?)?.into(),
            "--tools" => flags["tools"] = list(&val("--tools")?).into(),
            "--agent" => flags["agent"] = val("--agent")?.into(),
            "--agents" => flags["agents"] = object("--agents", &here, &val("--agents")?)?,
            "--settings" => more.push(object("--settings", &here, &val("--settings")?)?),
            "--mcp-config" => {
                servers.push(object("--mcp-config", &here, &val("--mcp-config")?)?);
                while let Some(x) = it.next_if(|x| x.ends_with(".json") && here.join(x).is_file()) {
                    servers.push(object("--mcp-config", &here, &x)?);
                }
            }
            "--strict-mcp-config" => flags["onlyMcp"] = true.into(),
            "--plugin-dir" => {
                let d = conf::resolve(&here, &val("--plugin-dir")?);
                if !d.is_dir() {
                    return Err(format!("--plugin-dir : {} n'est pas un dossier", d.display()));
                }
                match flags["pluginDirs"].as_array_mut() {
                    Some(l) => l.push(d.display().to_string().into()),
                    None => flags["pluginDirs"] = json!([d.display().to_string()]),
                }
            }
            "--fork-session" => fork = true,
            "--session-id" => id = Some(val("--session-id")?),
            "-n" | "--name" => name = Some(val("--name")?),
            "-w" | "--worktree" => tree = Some(own.clone().or_else(|| it.next_if(|x| !x.starts_with('-') && !x.contains(' '))).unwrap_or_default()),
            "--fallback-model" => fallback = Some(val("--fallback-model")?),
            "--effort" => {
                flags["think"] = match val("--effort")?.as_str() {
                    "low" | "off" => "off",
                    "medium" | "auto" => "auto",
                    "high" | "xhigh" | "max" | "on" => "on",
                    x => return Err(format!("--effort attend low, medium ou high, pas {x}")),
                }
                .into()
            }
            "--input-format" => input = val("--input-format")?,
            "--json-schema" => schema = Some(object("--json-schema", &here, &val("--json-schema")?)?),
            "--include-partial-messages" => partial = true,
            "--no-session-persistence" => keep = false,
            "--max-turns" => turns = val("--max-turns")?.parse().map_err(|_| "--max-turns attend un nombre")?,
            "--output-format" => format = val("--output-format")?,
            "--url" => url = Some(val("--url")?),
            "--verbose" => verbose = true,
            "--dangerously-skip-permissions" => free = true,
            "--" => words.extend(it.by_ref()),
            x if x.starts_with('-') && x.len() > 1 => return Err(format!("option inconnue : {x}\n\n{HELP}")),
            _ => words.push(a),
        }
    }
    if free {
        mode = Some(Mode::Free);
    }
    for (v, o) in more.into_iter().filter_map(|m| m.as_object().cloned()).flatten().map(|(k, v)| (v, k)) {
        if flags[&o].is_null() {
            flags[o] = v;
        }
    }
    for s in &servers {
        let s = if s["mcpServers"].is_object() { &s["mcpServers"] } else { s };
        for (n, v) in s.as_object().into_iter().flatten() {
            flags["mcpServers"][n] = v.clone();
        }
    }
    let formats = [&format, &input];
    if !["text", "json", "stream-json"].contains(&formats[0].as_str()) || !["text", "stream-json"].contains(&formats[1].as_str()) {
        return Err("Formats connus : text, json, stream-json en sortie ; text, stream-json en entrée.".into());
    }
    let here = match tree {
        Some(n) => worktree(&here, &n)?,
        None => here,
    };
    let mut ask = words.join(" ");
    let c = Conf::load(&here);
    if let Some(e) = c.refused {
        return Err(e);
    }
    if let Some(m) = mode.filter(|m| c.closed(*m)) {
        return Err(format!("Le mode {} est fermé par les réglages de ce PC.", m.name()));
    }
    let cwd = c.cwd;
    let mut pick = false;
    let session = match resume {
        Some(id) if id.is_empty() => {
            pick = true;
            None
        }
        Some(id) => Some(Session::load(&cwd, &id)?),
        None if go_on => session::list(&cwd).first().map(|e| Session::load(&cwd, &e.id)).transpose()?,
        None => None,
    };
    let session = match (session, id) {
        (Some(s), i) if fork => Some(match i {
            Some(i) => {
                let mut n = Session::new(&cwd).named(&i, &cwd)?;
                n.compact(s.messages);
                n
            }
            None => s.fork(&cwd),
        }),
        (None, Some(i)) => Some(Session::new(&cwd).named(&i, &cwd)?),
        (Some(_), Some(_)) => return Err("--session-id ne va avec -c ou -r que si --fork-session est donné".into()),
        (s, _) => s,
    };
    let session = Some(session.unwrap_or_else(|| Session::new(&cwd))).map(|mut s| {
        s.keep = keep || !print;
        if let Some(n) = name {
            s.rename(&n);
        }
        s
    });
    let typed = ask.clone();
    if print && input == "text" && !std::io::stdin().is_terminal() {
        let t = piped(!ask.trim().is_empty());
        if !t.trim().is_empty() {
            // Un contenu versé par un autre programme ne vaut pas accord.
            ask = if ask.is_empty() { t } else { format!("{ask}\n\n{t}") };
        }
    }
    let (core, rx) = Core::new(Options { cwd: here, connect: host::connect(url), model, fallback: fallback.unwrap_or_else(host::model), mode, allow, deny, dirs, extract: None, session, extra, max_turns: turns, alone: print || quiet, flags });
    if print {
        if ask.trim().is_empty() && input == "text" {
            return Err("Donne une demande : cscode -p \"…\"".into());
        }
        return headless(core, rx, ask, How { format, verbose, partial, schema, typed, lines: input == "stream-json" });
    }
    if !std::io::stdout().is_terminal() || !std::io::stdin().is_terminal() {
        return Err("CStudio Code a besoin d'un terminal. Pour un script : cscode -p \"demande\"".into());
    }
    let mut app = App::new(core.clone(), rx, mode == Some(Mode::Free));
    app.verbose |= verbose;
    app.first = if pick { "/resume".into() } else { ask };
    let r = term::run(&mut app).map_err(|e| e.to_string());
    app.end();
    let s = core.session.lock().unwrap();
    if s.begun() {
        println!("Reprendre cette discussion : cscode --resume {}", s.id);
    }
    r.map(|()| 0)
}

/// Le texte reçu par l'entrée standard. Si la demande est déjà connue, une entrée ouverte mais muette
/// ne bloque pas : un programme qui nous lance oublie souvent de la fermer.
fn piped(known: bool) -> String {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut i = std::io::stdin().take(4 << 20);
        let mut b = [0; 1 << 16];
        while let Ok(n) = i.read(&mut b) {
            if n == 0 || tx.send(b[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let mut all = vec![];
    if known {
        match rx.recv_timeout(std::time::Duration::from_secs(3)) {
            Ok(b) => all = b,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {}
            Err(_) => {
                eprintln!("Rien reçu sur l'entrée standard en 3 s : je continue sans elle. Ajoute « < /dev/null » pour ne pas attendre.");
                return String::new();
            }
        }
    }
    rx.iter().for_each(|b| all.extend(b));
    String::from_utf8_lossy(&all).into_owned()
}
fn content(here: &std::path::Path, p: &str) -> Result<String, String> {
    std::fs::read_to_string(conf::resolve(here, p)).map_err(|e| format!("{p} : {e}"))
}
/// Du JSON écrit sur place, ou le nom d'un fichier.
fn object(what: &str, here: &std::path::Path, t: &str) -> Result<Value, String> {
    let t = if t.trim_start().starts_with('{') { t.to_owned() } else { content(here, t).map_err(|e| format!("{what} : {e}"))? };
    serde_json::from_str(t.trim_start_matches('\u{feff}')).ok().filter(Value::is_object).ok_or_else(|| format!("{what} attend un objet JSON, ou un fichier qui en contient un"))
}
/// Une copie de travail Git, sur sa propre branche : ce qui s'y fait ne touche pas au dossier d'origine.
fn worktree(here: &std::path::Path, name: &str) -> Result<std::path::PathBuf, String> {
    let c = Conf::load(here);
    if !c.root.join(".git").exists() {
        return Err("--worktree a besoin d'un dépôt Git".into());
    }
    let name = if name.is_empty() { format!("{:x}", std::time::UNIX_EPOCH.elapsed().map_or(0, |d| d.as_secs())) } else { name.to_owned() };
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c)) || name.starts_with('-') {
        return Err("nom de copie invalide : lettres, chiffres, - et _".into());
    }
    let d = c.root.join(".cstudio").join("worktrees").join(&name);
    if d.is_dir() {
        return Ok(d);
    }
    let git = |a: &[&str]| std::process::Command::new("git").arg("-C").arg(&c.root).args(a).output().map_err(|e| format!("git : {e}"));
    let path = d.to_string_lossy();
    let branch = format!("worktree-{name}");
    let mut o = git(&["worktree", "add", "-b", &branch, &path])?;
    if !o.status.success() {
        o = git(&["worktree", "add", &path, &branch])?;
    }
    if !o.status.success() {
        return Err(format!("git : {}", String::from_utf8_lossy(&o.stderr).trim()));
    }
    // Les copies ne sont pas des fichiers du projet.
    let _ = conf::write(&c.root.join(".cstudio/worktrees/.gitignore"), b"*\n");
    eprintln!("Copie de travail : {} (branche {branch})", d.display());
    Ok(d)
}
/// Ce qui manque à `v` pour suivre le schéma, s'il manque quelque chose.
fn check(v: &Value, s: &Value, at: &str) -> Option<String> {
    let is = |t: &str| match t { "object" => v.is_object(), "array" => v.is_array(), "string" => v.is_string(), "boolean" => v.is_boolean(), "null" => v.is_null(), "integer" => v.as_f64().is_some_and(|f| f.fract() == 0.0), "number" => v.is_number(), _ => true };
    let kinds: Vec<&str> = s["type"].as_str().into_iter().chain(s["type"].as_array().into_iter().flatten().filter_map(Value::as_str)).collect();
    if !kinds.is_empty() && !kinds.iter().any(|t| is(t)) {
        return Some(format!("{at} must be of type {}", kinds.join(" or ")));
    }
    if s["enum"].as_array().is_some_and(|l| !l.contains(v)) {
        return Some(format!("{at} must be one of {}", s["enum"]));
    }
    if let Some(o) = v.as_object() {
        if let Some(k) = s["required"].as_array().into_iter().flatten().filter_map(Value::as_str).find(|k| !o.contains_key(*k)) {
            return Some(format!("{at}.{k} is missing"));
        }
        for (k, x) in o {
            match &s["properties"][k] {
                Value::Null if s["additionalProperties"] == false => return Some(format!("{at}.{k} is not allowed")),
                p => if let Some(e) = check(x, p, &format!("{at}.{k}")) { return Some(e) },
            }
        }
    }
    v.as_array().into_iter().flatten().enumerate().find_map(|(i, x)| check(x, &s["items"], &format!("{at}[{i}]")))
}
/// Les tâches planifiées, au terminal.
fn schedule(args: &[String], here: &std::path::Path) -> Result<i32, String> {
    let mut a: Vec<String> = args.to_vec();
    // Le système lance la tâche sans nos variables.
    if let Some(i) = a.iter().position(|x| x == "--dossier") {
        let d = a.get(i + 1).cloned().ok_or("--dossier attend une valeur")?;
        a.drain(i..i + 2);
        // SAFETY: aucun autre fil n'est encore lancé.
        unsafe { std::env::set_var("CSCODE_DOSSIER", d) };
    }
    let one = a.get(1).cloned().unwrap_or_default();
    match a.first().map_or("list", String::as_str) {
        "list" => println!("{}", crate::plan::table()),
        "remove" | "stop" => {
            crate::plan::remove(&one)?;
            println!("Tâche retirée.");
        }
        "run" => return crate::plan::run(&one).map(|()| 0),
        "add" => {
            let (mut r, mut w, mut it) = (crate::plan::Rights::default(), vec![], a.into_iter().skip(1));
            while let Some(x) = it.next() {
                let mut val = || it.next().ok_or(format!("{x} attend une valeur"));
                match x.as_str() {
                    "--permission-mode" => {
                        r.mode = val()?;
                        Mode::parse(&r.mode).ok_or(format!("mode inconnu : {}", r.mode))?;
                    }
                    "--allowedTools" | "--allowed-tools" => r.allow.extend(list(&val()?)),
                    "--model" => r.model = val()?,
                    _ => w.push(x),
                }
            }
            let t = w.join(" ");
            let (when, ask) = crate::plan::when(&t).ok_or("Quand ? 30m, 2h, 9:00, \"lun-ven 9:00\" ou \"2027-01-15 9:00\", puis la demande")?;
            let reads = r.mode.is_empty() && r.allow.is_empty();
            let id = crate::plan::add(&when, ask, &Conf::load(here).cwd, r)?;
            println!("Tâche {id} : {}.{}", when.say(), if reads { " Sans --permission-mode ni --allowedTools, elle ne peut que lire." } else { "" });
        }
        x => return Err(format!("schedule {x} : inconnu. add, list, remove ou run")),
    }
    Ok(0)
}
struct How {
    format: String,
    verbose: bool,
    partial: bool,
    schema: Option<Value>,
    /// La demande donnée en argument, sans ce qui vient de l'entrée standard.
    typed: String,
    /// Une demande par ligne de JSON sur l'entrée standard.
    lines: bool,
}
/// Une seule demande, sans interface. Ce qui n'est pas permis d'avance est refusé.
fn headless(core: std::sync::Arc<Core>, rx: std::sync::mpsc::Receiver<Event>, ask: String, how: How) -> Result<i32, String> {
    let (format, verbose) = (how.format.as_str(), how.verbose);
    let mut t = std::time::Instant::now();
    let c = core.conf.lock().unwrap().clone();
    if let Some(p) = c.broken.first() {
        // Ses interdictions ne vaudraient plus, et personne n'est là pour le voir.
        return Err(format!("{} est illisible : corrige-le d'abord.", p.display()));
    }
    if !c.trusted && !c.brings().is_empty() {
        eprintln!("Réglages du projet ignorés : ouvre une fois ce dossier avec cscode pour les accepter.");
    }
    core.reload();
    let stream = format == "stream-json";
    let id = core.session.lock().unwrap().id.clone();
    let say = |v: Value| println!("{v}");
    let mut asks: Box<dyn Iterator<Item = String>> = if how.lines {
        // Chaque ligne : {"type":"user","message":{"role":"user","content":"…"}}
        let l = std::io::stdin().lines().map_while(Result::ok).filter_map(|l| {
            let v: Value = serde_json::from_str(&l).ok()?;
            let c = &v["message"]["content"];
            let t = c.as_str().map_or_else(|| c.as_array().into_iter().flatten().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n"), str::to_owned);
            (v["type"] == "user" && !t.trim().is_empty()).then_some(t)
        });
        Box::new(std::iter::once(ask).filter(|a| !a.trim().is_empty()).chain(l))
    } else {
        Box::new(std::iter::once(ask))
    };
    let mut code = 0;
    if stream {
        // Le modèle réellement pris. Une erreur ici reviendra, dite clairement, avec la première demande.
        let _ = core.meet();
        let (cwd, mode) = (core.conf.lock().unwrap().cwd.clone(), core.mode.lock().unwrap().name());
        say(json!({"type": "system", "subtype": "init", "session_id": id, "cwd": cwd, "permissionMode": mode, "model": *core.model.lock().unwrap()}));
    }
    while let Some(ask) = asks.next() {
    let typed = if how.lines { ask.clone() } else { how.typed.clone() };
    core.say(Input { text: ask, show: None, typed, images: vec![] });
    let (mut last, mut cur, mut steps, mut err) = (String::new(), String::new(), 0, None);
    for e in rx.iter() {
        match e {
            Event::Text(t) => {
                if format == "text" && how.schema.is_none() && cur.is_empty() && !last.is_empty() {
                    println!();
                }
                cur += &t;
                if stream && how.partial {
                    say(json!({"type": "stream_event", "session_id": id, "event": {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": t}}}));
                }
                if format == "text" && how.schema.is_none() {
                    print!("{}", t.chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t')).collect::<String>());
                    let _ = std::io::stdout().flush();
                }
            }
            Event::Said if !cur.is_empty() => {
                last = std::mem::take(&mut cur);
                if format == "text" && how.schema.is_none() {
                    println!();
                }
                if stream {
                    say(json!({"type": "assistant", "session_id": id, "message": {"role": "assistant", "content": [{"type": "text", "text": last}]}}));
                }
            }
            Event::Call { id: call, name, args } => {
                steps += 1;
                if stream {
                    say(json!({"type": "assistant", "session_id": id, "message": {"role": "assistant", "content": [{"type": "tool_use", "id": call, "name": name, "input": args}]}}));
                } else if verbose {
                    eprintln!("● {}", title(&name, &args, &core.cwd.lock().unwrap()));
                }
            }
            Event::Done { id: call, out } if stream => say(json!({"type": "user", "session_id": id, "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": call, "is_error": !out.ok, "content": out.text}]}})),
            Event::Warn(t) => eprintln!("{t}"),
            Event::Ask { reply, .. } => drop(reply.send(Reply::No(None))),
            Event::End { error, .. } => {
                err = error;
                break;
            }
            _ => {}
        }
    }
    // La réponse finale redite sous la forme demandée, corrigée jusqu'à deux fois.
    let mut made = Value::Null;
    if let (None, Some(s)) = (&err, &how.schema) {
        let mut q = format!("<note>Give your final answer now as one JSON value that follows this JSON schema. No tool call, no Markdown fence, nothing before or after it.\nSchema: {s}</note>");
        err = Some("le modèle n'a pas donné de réponse conforme au schéma".into());
        for _ in 0..3 {
            let t = match core.side(&q) {
                Ok(t) => t,
                Err(e) => {
                    err = Some(e);
                    break;
                }
            };
            let from = t.find(['{', '[']).unwrap_or(0);
            let to = t.rfind(['}', ']']).map_or(t.len(), |i| i + 1).max(from);
            let why = match serde_json::from_str::<Value>(&t[from..to]) {
                Ok(v) => match check(&v, s, "$") {
                    None => {
                        (made, err) = (v, None);
                        break;
                    }
                    Some(e) => e,
                },
                Err(e) => format!("invalid JSON: {e}"),
            };
            q = format!("<note>Your JSON is wrong: {why}. Give the whole JSON value again, corrected, and nothing else.\nSchema: {s}\nYour JSON: {t}</note>");
        }
        if err.is_none() {
            last = made.to_string();
            if format == "text" {
                println!("{last}");
            }
        }
    }
    let denied = std::mem::take(&mut *core.denied.lock().unwrap());
    if format == "json" || stream {
        let mut v = json!({"type": "result", "subtype": if err.is_none() { "success" } else { "error" }, "is_error": err.is_some(), "result": err.clone().unwrap_or(last), "session_id": id, "num_turns": steps + 1, "permission_denials": denied, "duration_ms": t.elapsed().as_millis() as u64, "usage": {"input_tokens": core.total[0].load(std::sync::atomic::Ordering::Relaxed), "output_tokens": core.total[1].load(std::sync::atomic::Ordering::Relaxed)}});
        if !made.is_null() {
            v["structured_output"] = made;
        }
        say(v);
    } else if let Some(e) = &err {
        eprintln!("{e}");
    }
    // Un petit modèle affirme parfois avoir lancé ce qui lui a été refusé : l'outil dit ce qu'il en est.
    if format == "text" && !denied.is_empty() {
        let mut l: Vec<String> = denied.iter().map(|d| title(d["tool_name"].as_str().unwrap_or(""), &d["tool_input"], &core.cwd.lock().unwrap())).collect();
        l.dedup();
        eprintln!("\nNon fait, faute d'accord (--allowedTools pour permettre) :");
        l.iter().for_each(|x| eprintln!("  {x}"));
    }
    code = err.is_some() as i32;
    t = std::time::Instant::now();
    }
    core.bye("other");
    core.desk.kill_all();
    core.mcp.close();
    core.lsp.close();
    Ok(code)
}

/// Les serveurs MCP connus ici, et d'où ils viennent.
fn servers(c: &Conf) -> Vec<(String, Value, &'static str)> {
    let mut l: Vec<(String, Value, &'static str)> = c.user["mcpServers"].as_object().into_iter().flatten().map(|(n, v)| (n.clone(), v.clone(), "à toi")).collect();
    l.extend(skills::Library::load(c).servers.into_iter().map(|(n, v)| (n, v, "extension")));
    if c.trusted {
        l.extend(conf::read_json(&c.root.join(".mcp.json")).unwrap_or_default()["mcpServers"].as_object().into_iter().flatten().map(|(n, v)| (n.clone(), v.clone(), "projet")));
    }
    l
}
fn manage(a: &[String], here: &std::path::Path) -> Result<i32, String> {
    if a.get(1).is_some_and(|x| x == "-h" || x == "--help") {
        println!("{HELP}");
        return Ok(0);
    }
    let mut c = Conf::load(here);
    let verb = a.get(1).map_or("list", String::as_str);
    let arg = a.get(2).cloned().unwrap_or_default();
    match (a[0].as_str(), verb) {
        ("mcp", "add") => {
            let (n, v) = crate::ui::add_server(&a[2..])?;
            c.change(Scope::User, |s| s["mcpServers"][&n] = v)?;
            println!("{n} ajouté.");
        }
        ("mcp", "remove") => {
            c.change(Scope::User, |s| drop(s["mcpServers"].as_object_mut().and_then(|o| o.shift_remove(&arg))))?;
            println!("{arg} retiré.");
        }
        ("mcp", "add-json") => {
            let v = crate::ui::server_json(&arg, &a.get(3..).unwrap_or_default().join(" "))?;
            c.change(Scope::User, |s| s["mcpServers"][&arg] = v)?;
            println!("{arg} ajouté.");
        }
        ("mcp", "login" | "logout" | "get") => {
            let l = servers(&c);
            let (_, v, from) = l.iter().find(|s| s.0 == arg).ok_or(format!("Aucun serveur « {arg} ». cscode mcp list les montre."))?;
            let url = crate::mcp::address(v);
            if verb == "get" {
                println!("{arg} ({from})\n{}", crate::style::clean(&skills::server_line(v)));
                if url.as_ref().is_some_and(|u| crate::oauth::known(u)) {
                    println!("Connecté.");
                }
                return Ok(0);
            }
            let url = url.ok_or("Ce serveur tourne sur cet ordinateur : aucune connexion n'est nécessaire.")?;
            if verb == "logout" {
                crate::oauth::logout(&url).map(|t| t.join());
                println!("Déconnecté de {arg}.");
                return Ok(0);
            }
            // Ce que le serveur dit de sa connexion, puis le navigateur. L'adresse de retour peut aussi être collée ici.
            let hint = crate::mcp::hint(&url);
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                for l in std::io::stdin().lines().map_while(Result::ok).filter(|l| !l.trim().is_empty()) {
                    if tx.send(l).is_err() {
                        break;
                    }
                }
            });
            crate::oauth::login(&url, v, &hint, !a.iter().any(|x| x == "--no-browser"), &Default::default(), &|u| println!("Connecte-toi dans le navigateur. S'il ne s'ouvre pas, ouvre cette adresse :\n\n{u}\n\nNavigateur sur un autre appareil : colle ici l'adresse de la page finale, même si elle affiche une erreur."), &|| rx.try_recv().ok())?;
            println!("Connecté à {arg}.");
        }
        ("mcp", _) => {
            for (n, v, from) in servers(&c) {
                println!("{n}  {}  ({from})", crate::style::clean(v["url"].as_str().or(v["command"].as_str()).unwrap_or("")));
            }
        }
        ("plugin", on @ ("enable" | "disable")) => {
            if !skills::Library::load(&c).plugins.iter().any(|p| p.name == arg) {
                return Err(format!("« {arg} » n'est pas installé"));
            }
            c.change(Scope::User, |s| s["plugins"][&arg] = (on == "enable").into())?;
            println!("{arg} : {}", if on == "enable" { "active" } else { "arrêtée" });
        }
        (k @ ("skills" | "plugin"), what @ ("add" | "install" | "update")) => {
            let arg = if what == "update" { skills::source(if k == "plugin" { "plugins" } else { "skills" }, &arg)? } else { arg };
            let (only, src) = arg.split_once('@').filter(|x| !x.0.is_empty() && !x.0.contains([':', '/'])).map_or((None, arg.as_str()), |(n, s)| (Some(n), s));
            let p = skills::open(src, here, only)?;
            for (n, w, _) in p.plugins.iter().chain(&p.skills) {
                println!("{}  {}", crate::style::clean(n), crate::style::clean(w).replace('\n', " ").chars().take(120).collect::<String>());
            }
            if !p.runs.is_empty() {
                println!("\nLancera de lui-même :");
                p.runs.iter().for_each(|r| println!("  {}", crate::style::clean(r)));
            }
            if !a.iter().any(|x| x == "-y" || x == "--yes") {
                print!("\nCes consignes et programmes viennent de quelqu'un d'autre. Installer ? [o/N] ");
                let _ = std::io::stdout().flush();
                let mut t = String::new();
                let _ = std::io::stdin().read_line(&mut t);
                if !matches!(t.trim().to_lowercase().as_str(), "o" | "oui" | "y" | "yes") {
                    return Err("Rien n'a été installé.".into());
                }
            }
            println!("Installé ({k}) : {}", p.install()?.join(", "));
        }
        (k, "remove" | "uninstall") => {
            skills::remove(if k == "plugin" { "plugins" } else { "skills" }, &arg)?;
            println!("{arg} retiré.");
        }
        (k, _) => {
            let l = skills::Library::load(&c);
            if k == "plugin" {
                l.plugins.iter().for_each(|p| println!("{}  {}  {}", p.name, if p.on { "active" } else { "arrêtée" }, p.what));
            } else {
                l.skills.iter().for_each(|s| println!("/{}  {} ({})", s.name, s.what.replace('\n', " ").chars().take(100).collect::<String>(), s.from));
            }
        }
    }
    Ok(0)
}
