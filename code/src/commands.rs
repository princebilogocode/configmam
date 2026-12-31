//! Les commandes « /… » et leurs listes.

use super::*;
use crate::conf::Scope;
use crate::mcp::State;
use crate::session;
use crate::skills;
use serde_json::json;

/// Nom, ce qu'elle fait, attend-elle une suite.
pub const COMMANDS: [(&str, &str, bool); 52] = [
    ("add-dir", "Autoriser un autre dossier", true),
    ("agents", "Voir les assistants disponibles", false),
    ("clear", "Repartir d'une discussion vide", false),
    ("compact", "Résumer la discussion pour libérer de la place", false),
    ("config", "Réglages", false),
    ("context", "Voir ce qui remplit la mémoire du modèle", false),
    ("copy", "Copier la dernière réponse", false),
    ("doctor", "Vérifier que tout fonctionne", false),
    ("exit", "Quitter", false),
    ("export", "Enregistrer la discussion dans un fichier", false),
    ("files", "Voir les fichiers lus et changés dans cette discussion", false),
    ("help", "Aide", false),
    ("hooks", "Voir les crochets, lancés à chaque étape", false),
    ("chrome", "Piloter Chrome : ouvrir, lire et essayer des pages", false),
    ("ide", "Relier VS Code, JetBrains et leurs semblables", false),
    ("login", "Comptes et clés : ce qu'il faut, ou pas", false),
    ("lsp", "Serveurs de langage : erreurs après chaque modification", false),
    ("mcp", "Serveurs MCP : outils venus d'ailleurs", false),
    ("memory", "Consignes que l'outil garde en tête", false),
    ("mode", "Changer la façon de demander l'accord", false),
    ("model", "Choisir le modèle", false),
    ("permissions", "Voir et retirer les autorisations", false),
    ("plan", "Préparer un plan avant de toucher au code", false),
    ("plugin", "Installer et gérer les extensions", false),
    ("privacy", "Ce qui reste sur ton ordinateur, ce qui en sort", false),
    ("recap", "Rappeler en quelques lignes où on en est", false),
    ("release-notes", "Version installée et nouveautés", false),
    ("rename", "Donner un nom à cette discussion", true),
    ("reload", "Relire réglages, skills et serveurs", false),
    ("resume", "Reprendre une ancienne discussion", false),
    ("rewind", "Revenir en arrière, discussion et fichiers", false),
    ("shortcuts", "Raccourcis clavier", false),
    ("skills", "Voir, installer et retirer des skills", false),
    ("status", "Modèle, dossier, serveurs", false),
    ("tasks", "Voir et arrêter les commandes en arrière-plan", false),
    ("theme", "Couleurs", false),
    ("think", "Régler la réflexion : auto, on, off", false),
    ("todos", "Voir les étapes en cours", false),
    ("terminal-setup", "Aller à la ligne et coller une image, dans ce terminal", false),
    ("usage", "Durée, tokens et dépense de cette session", false),
    ("verbose", "Tout afficher, ou l'essentiel", false),
    ("diff", "Voir les fichiers changés dans cette session", false),
    ("bug", "Où signaler un problème", false),
    ("btw", "Poser une question à part, sans toucher à la discussion", true),
    ("fork", "Continuer dans une copie de cette discussion", false),
    ("goal", "Fixer un but : il travaille jusqu'à l'atteindre", true),
    ("loop", "Répéter une demande : /loop 5m vérifie les tests", true),
    ("schedule", "Planifier une demande, même fenêtre fermée : /schedule lun-ven 9:00 …", false),
    ("output-style", "Façon de répondre : concis, explicatif, apprentissage…", false),
    ("keybindings", "Changer les raccourcis clavier", false),
    ("voice", "Dicter ta demande au micro (alt+m)", false),
    ("vim", "Écrire avec les touches de vim, ou normalement", false),
];
/// D'autres noms répandus pour les mêmes commandes.
const ALIASES: [(&str, &str); 25] = [
    ("quit", "exit"), ("cost", "usage"), ("stats", "usage"), ("bashes", "tasks"), ("extensions", "plugin"), ("plugins", "plugin"), ("reset", "clear"), ("new", "clear"), ("continue", "resume"), ("branch", "fork"), ("checkpoint", "rewind"), ("undo", "rewind"),
    ("settings", "config"), ("allowed-tools", "permissions"), ("checkup", "doctor"), ("feedback", "bug"), ("effort", "think"), ("reload-plugins", "reload"), ("reload-skills", "reload"), ("commands", "help"), ("models", "model"), ("version", "release-notes"),
    ("privacy-settings", "privacy"), ("logout", "login"), ("skill", "skills"),
];
const MODES: [(Mode, &str, &str); 5] = [
    (Mode::Normal, "Demander", "Chaque modification et chaque commande"),
    (Mode::Edits, "Accepter les modifications", "Dans ce projet ; les commandes demandent, sauf pour lire ou créer un dossier"),
    (Mode::Plan, "Plan", "Rien n'est modifié avant ton accord"),
    (Mode::Auto, "Automatique", "Le modèle juge les commandes ordinaires ; effacer, publier, installer ou sortir du projet reste demandé"),
    (Mode::Free, "Tout accepter", "Sans aucune question : seulement dans un dossier sans risque"),
];

impl App {
    fn out(&mut self, cmd: &str, l: Vec<Line>) {
        self.blocks.push(Block::Output(cmd.into(), l));
    }
    fn tell(&mut self, cmd: &str, t: impl AsRef<str>) {
        let l = t.as_ref().lines().map(|l| Line::of(clean(l), PLAIN)).collect();
        self.out(cmd, l);
    }
    /// Exécute `f` à l'écart, puis `done` avec son résultat.
    pub(super) fn aside<T: Send + 'static>(&mut self, note: &str, f: impl FnOnce() -> T + Send + 'static, done: impl FnOnce(&mut App, T) + Send + 'static) {
        self.say_hint(note);
        let tx = self.later.0.clone();
        std::thread::spawn(move || {
            let r = f();
            let _ = tx.send(Box::new(move |a: &mut App| done(a, r)));
        });
    }
    /// Toutes les commandes proposées, les nôtres et celles des skills.
    pub(super) fn commands(&self) -> Vec<(String, String)> {
        let mut v: Vec<(String, String)> = COMMANDS.iter().map(|c| (c.0.into(), c.1.into())).collect();
        v.extend(self.core.lib.lock().unwrap().skills.iter().filter(|s| s.menu).map(|s| (s.name.clone(), if s.from == "intégré" { s.what.clone() } else { format!("{} ({})", s.what, s.from) })));
        v.extend(self.core.mcp.prompts().into_iter().map(|p| (p.full, p.what + " (MCP)")));
        v
    }
    /// Le nom principal d'une commande ; un skill de la personne garde le sien.
    fn main_name<'a>(&self, n: &'a str) -> &'a str {
        ALIASES.iter().find(|a| a.0 == n && self.core.lib.lock().unwrap().find(n).is_none()).map_or(n, |a| a.1)
    }
    /// Les autres noms qui commencent par `q`, pour la liste.
    pub(super) fn aliases(&self, q: &str) -> Vec<(String, String)> {
        ALIASES.iter().filter(|a| !q.is_empty() && a.0.starts_with(q) && !a.1.starts_with(q) && self.main_name(a.0) == a.1).map(|a| (a.0.into(), format!("{} (/{})", COMMANDS.iter().find(|c| c.0 == a.1).map_or("", |c| c.1), a.1))).collect()
    }
    /// Après le choix dans le menu, faut-il laisser écrire la suite ?
    pub(super) fn wants_more(&self, c: &str) -> bool {
        let n = self.main_name(c.trim_start_matches('/'));
        COMMANDS.iter().any(|c| c.0 == n && c.2) || self.core.lib.lock().unwrap().skills.iter().any(|s| s.name == n && !s.hint.is_empty())
    }

    pub(super) fn command(&mut self, line: &str) {
        let line = line.trim();
        let (name, rest) = line[1..].split_once(char::is_whitespace).unwrap_or((&line[1..], ""));
        let rest = rest.trim();
        let dim = Style::fg(self.th.dim);
        let name = self.main_name(name);
        let busy = self.busy();
        if busy && matches!(name, "clear" | "compact" | "resume" | "rewind" | "model" | "reload") {
            self.input.set(line);
            return self.say_hint("Attends la fin du travail en cours, ou échap pour l'interrompre");
        }
        match name {
            "btw" => {
                if rest.is_empty() {
                    return self.tell(line, "Écris ta question après : /btw que fait ce fichier ?");
                }
                let (c, q, l) = (self.core.clone(), rest.to_owned(), line.to_owned());
                self.aside("Question à part…", move || c.side(&format!("<note>A question aside: answer it briefly from what you already know of this conversation, without any tool. It will not be kept.</note>\n{q}")), move |a, r| {
                    let l2 = match r {
                        Ok(t) => markdown::render(&clean(&t), &a.th, a.size.0.saturating_sub(7).max(20)),
                        Err(e) => vec![Line::of(e, PLAIN)],
                    };
                    a.out(&l, l2);
                });
            }
            "fork" => {
                let cwd = self.core.conf.lock().unwrap().cwd.clone();
                let mut s = self.core.session.lock().unwrap();
                if s.messages.is_empty() {
                    drop(s);
                    return self.tell(line, "La discussion est vide : rien à copier.");
                }
                let old = s.id.clone();
                let mut new = s.fork(&cwd);
                if !rest.is_empty() {
                    new.rename(rest);
                }
                *s = new;
                drop(s);
                self.tell(line, format!("Tu es dans une copie. L'originale reste telle quelle : /resume {old}"));
            }
            "goal" => match rest {
                "" => {
                    let g = self.core.goal.lock().unwrap().clone();
                    self.tell(line, g.map_or("Aucun but. Exemple : /goal tous les tests passent".into(), |g| format!("But en cours : {g}\n/goal clear pour l'abandonner")));
                }
                "clear" | "stop" | "off" => {
                    *self.core.goal.lock().unwrap() = None;
                    self.tell(line, "But abandonné.");
                }
                g => {
                    *self.core.goal.lock().unwrap() = Some(g.into());
                    self.send(format!("<note>The user sets this goal. Work until it is completely reached.</note>\n{g}"), line.into(), vec![]);
                }
            },
            "loop" => {
                if matches!(rest, "" | "stop" | "clear" | "off") {
                    let had = self.again.take_if(|_| !rest.is_empty()).is_some();
                    let now = self.again.as_ref().map(|a| format!("Toutes les {} : {}\n/loop stop pour l'arrêter", time(a.0.as_secs()), a.1));
                    return self.tell(line, if had { "Répétition arrêtée.".into() } else { now.unwrap_or("Exemple : /loop 5m vérifie que les tests passent. Sans durée : toutes les 10 minutes.".into()) });
                }
                let (first, tail) = rest.split_once(' ').unwrap_or((rest, ""));
                let unit = |u: char| match u { 's' => Some(1), 'm' => Some(60), 'h' => Some(3600), 'd' => Some(86_400), _ => None };
                let given = first.chars().last().and_then(unit).and_then(|u| Some(first[..first.len() - 1].parse::<u64>().ok()?.saturating_mul(u))).filter(|_| !tail.trim().is_empty());
                let (secs, what) = given.map_or((600, rest), |s| (s.clamp(10, 7 * 86_400), tail.trim()));
                self.again = Some((Duration::from_secs(secs), what.into(), Instant::now()));
                self.tell(line, format!("Répété toutes les {}, tant que cette fenêtre est ouverte. /loop stop pour l'arrêter.", time(secs)));
                let t = what.to_owned();
                if t.starts_with('/') && !t.starts_with("/loop") { self.command(&t) } else { self.send(t.clone(), t, vec![]) }
            }
            "schedule" => {
                if let Some(id) = rest.strip_prefix("stop ").or(rest.strip_prefix("off ")) {
                    return self.tell(line, crate::plan::remove(id.trim()).map_or_else(|e| e, |()| "Tâche retirée.".into()));
                }
                if rest.is_empty() || rest == "list" {
                    return self.tell(line, format!("{}\n\nAjouter : /schedule 9:00 relis les changements d'hier (aussi : 30m, 2h, lun-ven 9:00, 2027-01-15 9:00)\nRetirer : /schedule stop identifiant", crate::plan::table()));
                }
                let Some((w, ask)) = crate::plan::when(rest) else {
                    return self.tell(line, "Quand ? Exemples : /schedule 9:00 …, /schedule 30m …, /schedule lun-ven 9:00 …, /schedule 2027-01-15 9:00 …");
                };
                // Le mode d'ici vaut pour la tâche, sauf « tout accepter » : personne ne serait là pour l'arrêter.
                let mode = *self.core.mode.lock().unwrap();
                let mode = if matches!(mode, Mode::Edits | Mode::Auto) { mode.name() } else { "" };
                let can = match mode { "acceptEdits" => "modifier les fichiers du projet", "auto" => "modifier les fichiers du projet et lancer des commandes ordinaires", _ => "lire seulement ; passe en modifications acceptées ou en automatique (shift+tab) avant /schedule pour lui en permettre plus" };
                let cwd = self.core.conf.lock().unwrap().cwd.clone();
                let r = crate::plan::add(&w, ask, &cwd, crate::plan::Rights { mode: mode.into(), ..Default::default() });
                self.tell(line, r.map_or_else(|e| e, |id| format!("Planifié {}, tant que ta session est ouverte, même sans cette fenêtre. Elle pourra {can}.\nPour l'enlever : /schedule stop {id}", w.say())));
            }
            "output-style" => {
                let l = self.core.lib.lock().unwrap().manners.clone();
                if let Some(m) = l.iter().find(|m| m.name.eq_ignore_ascii_case(rest)) {
                    return self.chosen(Kind::Manner, &m.name);
                }
                let now = self.core.conf.lock().unwrap().text("outputStyle");
                let mut d = Dialog::new(Kind::Manner, "Façon de répondre", l.iter().map(|m| choice(m.name.clone(), m.what.clone(), m.name.clone())).collect());
                d.at = l.iter().position(|m| m.name.eq_ignore_ascii_case(&now)).or(l.iter().position(|m| m.name == "Normal")).unwrap_or(0);
                d.sub = "Pour en créer une : ~/.cstudio/output-styles/nom.md".into();
                self.open(d);
            }
            "keybindings" => {
                let p = conf::dir().join("keybindings.json");
                if !p.exists() {
                    let _ = conf::write(&p, b"{\n  \"bindings\": [\n    { \"context\": \"Chat\", \"bindings\": { \"ctrl+g\": \"chat:externalEditor\" } }\n  ]\n}\n");
                }
                self.keys = Keys::load();
                let mut t = format!("{}\nUne touche ou deux de suite (« ctrl+x ctrl+e »), puis une action ; null pour la retirer. /keybindings relit le fichier.\nActions : {}, command:nom", conf::tilde(&p), Keys::actions().join(", "));
                if !self.keys.wrong.is_empty() {
                    t += &format!("\nÀ corriger : {}", self.keys.wrong.join(" · "));
                }
                self.tell(line, t);
            }
            "vim" => {
                let on = self.vim.is_none();
                self.vim = on.then(Vim::default);
                self.save(|v| v["editorMode"] = if on { "vim" } else { "normal" }.into());
                self.say_hint(if on { "Touches de vim : échap pour NORMAL, i pour écrire" } else { "Saisie normale" });
            }
            "exit" => self.quit = true,
            "clear" => {
                self.core.bye("clear");
                self.core.fresh();
                self.again = None;
                let cwd = self.core.conf.lock().unwrap().cwd.clone();
                *self.core.session.lock().unwrap() = session::Session::new(&cwd);
                self.core.used.store(0, Relaxed);
                self.core.todos.lock().unwrap().clear();
                self.core.desk.seen.lock().unwrap().clear();
                *self.core.cwd.lock().unwrap() = cwd;
                self.core.forget_head();
                self.todos.clear();
                self.blocks = vec![Block::Header];
                self.redo();
            }
            "compact" => {
                if self.core.session.lock().unwrap().messages.len() < 2 {
                    return self.tell(line, "Rien à résumer pour l'instant.");
                }
                self.start();
                self.core.compact(rest.into());
            }
            "help" => self.help(line),
            "shortcuts" => self.shortcuts(line),
            "verbose" => {
                self.verbose = !self.verbose;
                self.redo();
            }
            "plan" => {
                *self.core.mode.lock().unwrap() = Mode::Plan;
                if !rest.is_empty() { self.send(rest.into(), rest.into(), vec![]) } else { self.say_hint("Mode plan : décris ce que tu veux préparer") }
            }
            "mode" => {
                let now = *self.core.mode.lock().unwrap();
                let c = self.core.conf.lock().unwrap().clone();
                let l: Vec<_> = MODES.iter().filter(|m| (m.0 != Mode::Free || self.free_ok) && !c.closed(m.0)).map(|m| choice(m.1, m.2, m.0.name())).collect();
                let mut d = Dialog::new(Kind::Config, "Quand demander ton accord", l);
                d.at = d.list.iter().position(|x| x.id == now.name()).unwrap_or(0);
                self.open(d);
            }
            "model" if !rest.is_empty() => self.set_model(rest.into()),
            "model" => {
                let c = self.core.clone();
                self.aside("Recherche des modèles…", move || c.client().and_then(|c| c.models()), |a, r| match r {
                    Err(e) => a.blocks.push(Block::Error(e)),
                    Ok(l) => {
                        let now = a.core.model.lock().unwrap().clone();
                        let at = l.iter().position(|m| m.id == now).unwrap_or(0);
                        let size = |n: u64| if n > 0 { format!("{:.1} Go", n as f64 / 1e9).replace('.', ",") } else { String::new() };
                        let mut d = Dialog::new(Kind::Model, "Choisir le modèle", l.iter().map(|m| choice(m.id.clone(), format!("{}{}{}", if crate::api::online(&m.id) { "en ligne, payant".into() } else { size(m.size) }, if m.vision { " · voit les images" } else { "" }, if m.id == now { " · en cours" } else { "" }), m.id.clone())).collect());
                        d.sub = "Il sera gardé pour les prochaines fois.".into();
                        d.at = at;
                        a.open(d);
                    }
                });
            }
            "theme" => {
                let l: Vec<_> = crate::style::THEMES.iter().map(|t| choice(t.name, "", t.name)).collect();
                let mut d = Dialog::new(Kind::Theme, "Couleurs", l);
                d.at = crate::style::THEMES.iter().position(|t| t.name == self.th.name).unwrap_or(0);
                d.body = Body::Diff(diff::diff("fn salut() {\n    println!(\"Bonjour\");\n}", "fn salut() {\n    println!(\"Bonjour {nom}\");\n}"), "essai.rs".into());
                self.open(d);
            }
            "think" => {
                let t = match rest {
                    "" => {
                        self.key(Press { alt: true, ..Press::of(Key::Char('t')) });
                        return;
                    }
                    t => crate::agent::parse_think(t),
                };
                *self.core.think.lock().unwrap() = t;
                self.save(|v| v["think"] = rest.into());
                self.say_hint("Réflexion réglée");
            }
            "config" => self.config(),
            "resume" => {
                let cwd = self.core.conf.lock().unwrap().cwd.clone();
                if !rest.is_empty() {
                    return self.resume(rest);
                }
                self.aside("Recherche…", move || session::list(&cwd), |a, l| {
                    if l.is_empty() {
                        return a.tell("/resume", "Aucune discussion gardée pour ce dossier.");
                    }
                    let now = a.core.session.lock().unwrap().id.clone();
                    let mut d = Dialog::new(Kind::Resume, "Reprendre une discussion", l.into_iter().filter(|e| e.id != now).map(|e| choice(e.title, ago(e.when), e.id)).collect());
                    d.filter = Some(String::new());
                    a.open(d);
                });
            }
            "rewind" => {
                let s = self.core.session.lock().unwrap();
                let mut l: Vec<Choice> = s.messages.iter().enumerate().filter(|(_, m)| m["role"] == "user").filter_map(|(i, m)| {
                    let t = m["_show"].as_str().map_or_else(|| session::text(m), str::to_owned);
                    let files = s.before.iter().filter(|b| b.0 > i).map(|b| &b.1).collect::<std::collections::HashSet<_>>().len();
                    (!t.trim().is_empty()).then(|| choice(t.lines().next().unwrap_or("").chars().take(80).collect::<String>(), if files > 0 { plural(files, "fichier changé depuis", "fichiers changés depuis") } else { String::new() }, i.to_string()))
                }).collect();
                drop(s);
                if l.is_empty() {
                    return self.say_hint("Rien à annuler");
                }
                l.reverse();
                let mut d = Dialog::new(Kind::Rewind, "Revenir avant quel message ?", l);
                d.sub = "Les fichiers changés par une commande ou à la main ne sont pas remis en état.".into();
                self.open(d);
            }
            "add-dir" => {
                let p = conf::resolve(&self.core.cwd.lock().unwrap(), rest);
                if rest.is_empty() || !p.is_dir() {
                    return self.tell(line, "Donne un dossier qui existe : /add-dir ../autre-projet");
                }
                self.core.dirs.lock().unwrap().push(p.clone());
                self.core.forget_head();
                self.tell(line, format!("{} est maintenant accessible pour cette session.", conf::tilde(&p)));
            }
            "rename" => {
                if rest.is_empty() {
                    return self.tell(line, "Donne le nom : /rename correction du panier");
                }
                self.core.session.lock().unwrap().rename(rest);
                self.tell(line, "Nom enregistré.");
            }
            "reload" => {
                self.core.reload();
                self.keys = Keys::load();
                self.ask_servers();
                self.list_files();
                self.tell(line, "Réglages, skills, extensions et serveurs relus.");
            }
            "copy" => {
                let s = self.core.session.lock().unwrap();
                let t = s.messages.iter().rev().filter(|m| m["role"] == "assistant").map(session::text).find(|t| !t.trim().is_empty());
                drop(s);
                match t {
                    Some(t) => {
                        self.clip = Some(t);
                        self.say_hint("Réponse copiée");
                    }
                    None => self.say_hint("Rien à copier"),
                }
            }
            "export" => {
                let s = self.core.session.lock().unwrap();
                let mut t = format!("# {}\n", if s.title.is_empty() { "Discussion" } else { &s.title });
                for m in &s.messages {
                    let x = m["_show"].as_str().map_or_else(|| session::text(m), str::to_owned);
                    match m["role"].as_str() {
                        Some("user") if !x.is_empty() => t += &format!("\n## Toi\n\n{x}\n"),
                        Some("assistant") if !x.trim().is_empty() => t += &format!("\n## {NAME}\n\n{x}\n"),
                        _ => {}
                    }
                    for c in m["tool_calls"].as_array().into_iter().flatten() {
                        let a: Value = c["function"]["arguments"].as_str().and_then(|a| serde_json::from_str(a).ok()).unwrap_or_default();
                        t += &format!("\n- `{}`\n", title(c["function"]["name"].as_str().unwrap_or(""), &a, &self.core.cwd.lock().unwrap()));
                    }
                }
                let id = s.id.clone();
                drop(s);
                let cwd = self.core.conf.lock().unwrap().cwd.clone();
                let p = conf::resolve(&cwd, if rest.is_empty() { format!("discussion-{}.md", id.split('-').next().unwrap_or("")) } else { rest.into() }.as_str());
                if p.exists() {
                    return self.tell(line, format!("{} existe déjà : donne un autre nom.", short(&p, &cwd)));
                }
                let r = conf::write(&p, t.as_bytes());
                self.tell(line, r.map_or_else(|e| format!("Non enregistré : {e}"), |()| format!("Enregistré dans {}", conf::tilde(&p))));
            }
            "usage" => self.usage(line),
            "files" => self.files_seen(line),
            "login" => self.tell(line, "Aucun compte n'est nécessaire : les modèles installés tournent sur ton ordinateur.\nPour un modèle en ligne, enregistre ta clé dans configmam : CStudio, Réglages, Modèles en ligne. Le modèle apparaît ensuite dans /model.\nPour un serveur MCP qui demande un compte : /mcp login nom."),
            "privacy" => {
                let m = self.core.model.lock().unwrap().clone();
                let now = if crate::api::online(&m) {
                    format!("Modèle en ligne : {m}\nCe que l'outil lit de ton projet part chez ce fournisseur. Noms, e-mails, téléphones, adresses, mots de passe et clés sont remplacés par des repères avant l'envoi, puis remis dans la réponse. Relis chaque envoi dans configmam : CStudio, Réglages, Modèles en ligne, Relire.\n/model pour revenir à un modèle de cet ordinateur.")
                } else {
                    "Le modèle tourne sur cet ordinateur : tes demandes et ton projet n'en sortent pas.".into()
                };
                self.tell(line, format!("{now}\nSortent aussi, après ton accord : les recherches sur Internet, les pages ouvertes et ce que tu confies à un serveur MCP."));
            }
            "release-notes" => self.tell(line, concat!("CStudio Code ", env!("CARGO_PKG_VERSION"), "\nNouveautés : https://github.com/princebilogocode/configmam/releases")),
            "terminal-setup" => self.tell(line, format!("Aller à la ligne : shift+entrée, ou \\ puis entrée si ton terminal ne transmet pas shift+entrée.\nJoindre une image : {}, ou glisse le fichier dans la fenêtre.\nRien d'autre à installer. /keybindings pour changer les touches.", if cfg!(windows) { "alt+v" } else { "ctrl+v" })),
            "recap" => {
                if self.core.session.lock().unwrap().messages.is_empty() {
                    return self.tell(line, "La discussion est vide.");
                }
                let (c, l) = (self.core.clone(), line.to_owned());
                self.aside("Rappel…", move || c.side("<note>In at most 5 short lines, in the user's language: what the user wants, what is done, what remains. No tool. This will not be kept.</note>"), move |a, r| {
                    let v = match r {
                        Ok(t) => markdown::render(&clean(&t), &a.th, a.size.0.saturating_sub(7).max(20)),
                        Err(e) => vec![Line::of(e, PLAIN)],
                    };
                    a.out(&l, v);
                });
            }
            "context" => self.context(line),
            "status" | "doctor" => self.doctor(line),
            "todos" => {
                let l = self.core.todos.lock().unwrap().iter().map(|t| format!("{} {}", if t.state == 2 { "☒" } else { "☐" }, t.text)).collect::<Vec<_>>();
                self.tell(line, if l.is_empty() { "Aucune étape en cours.".into() } else { l.join("\n") });
            }
            "tasks" => {
                if let Some(id) = rest.strip_prefix("stop ").or(rest.strip_prefix("kill ")) {
                    let j = self.core.desk.jobs.lock().unwrap().iter().find(|j| j.id == id.trim()).cloned();
                    return match j {
                        Some(j) => {
                            j.kill();
                            self.tell(line, "Arrêtée.")
                        }
                        None => self.tell(line, "Aucune commande de ce nom."),
                    };
                }
                let l: Vec<String> = self.core.desk.jobs.lock().unwrap().iter().map(|j| format!("{}  {}  {}", j.id, j.code().map_or_else(|| format!("tourne depuis {}", time(j.since.elapsed().as_secs())), |c| format!("finie (code {c})")), j.cmd.lines().next().unwrap_or(""))).collect();
                self.tell(line, if l.is_empty() { "Aucune commande en arrière-plan.".into() } else { l.join("\n") + "\n/tasks stop <nom> pour en arrêter une" });
            }
            "memory" => {
                let c = self.core.conf.lock().unwrap().clone();
                let l = c.notes();
                let mut v: Vec<Line> = l.iter().map(|(p, t)| Line::of(conf::tilde(p), PLAIN).add(format!("  {} lignes", t.lines().count()), dim)).collect();
                if v.is_empty() {
                    v.push(Line::of("Aucune consigne pour ce projet.", PLAIN));
                }
                if let Some(d) = c.memory() {
                    let n = std::fs::read_dir(&d).map_or(0, |l| l.count());
                    v.push(Line::of(conf::tilde(&d), PLAIN).add(format!("  ce que l'outil a retenu : {}", plural(n, "fichier", "fichiers")), dim));
                }
                v.push(Line::of("Commence un message par # pour en ajouter une, ou lance /init pour étudier le projet.", dim));
                self.out(line, v);
            }
            "agents" => {
                let l = self.core.lib.lock().unwrap().helpers.iter().map(|h| Line::of(h.name.clone(), PLAIN.bold()).add(format!("  {} ({}{})", h.what.lines().next().unwrap_or(""), h.from, if h.model.is_empty() { String::new() } else { format!(", {}", h.model) }), dim)).chain([Line::of("Pour en créer un : un fichier .cstudio/agents/nom.md, avec « name », « description », « tools » en tête, puis ses consignes.", dim)]).collect();
                self.out(line, l);
            }
            "hooks" => {
                let c = self.core.conf.lock().unwrap().clone();
                let mut l = vec![];
                for h in c.layers().iter().map(|l| &l["hooks"]).chain(self.core.lib.lock().unwrap().hooks.iter()) {
                    for (e, g) in h.as_object().into_iter().flatten() {
                        for g in g.as_array().into_iter().flatten() {
                            for h in g["hooks"].as_array().into_iter().flatten() {
                                l.push(format!("{e}  {}  {}", g["matcher"].as_str().unwrap_or("*"), skills::hook_line(h)));
                            }
                        }
                    }
                }
                self.tell(line, if l.is_empty() { format!("Aucun crochet. Ils se déclarent sous « hooks » dans {}.", conf::tilde(&conf::dir().join("settings.json"))) } else { l.join("\n") });
            }
            "permissions" => {
                let c = self.core.conf.lock().unwrap().clone();
                let mut l = vec![];
                for (s, v, n) in [(Scope::Local, &c.local, "ce projet"), (Scope::Project, &c.project, "projet partagé"), (Scope::User, &c.user, "partout")] {
                    for (k, w) in [("allow", "permis"), ("ask", "toujours demander"), ("deny", "interdit")] {
                        l.extend(v["permissions"][k].as_array().into_iter().flatten().filter_map(Value::as_str).map(|r| choice(r, format!("{w} · {n}"), format!("{s:?}|{k}|{r}"))));
                    }
                }
                if let Some((k, r)) = rest.split_once(' ').filter(|x| ["allow", "ask", "deny"].contains(&x.0)) {
                    let (k, r) = (k.to_owned(), r.trim().to_owned());
                    let e = self.core.conf.lock().unwrap().change(Scope::Local, |v| {
                        if !v["permissions"][&k].is_array() {
                            v["permissions"][&k] = json!([]);
                        }
                        v["permissions"][&k].as_array_mut().unwrap().push(r.into());
                    });
                    return self.tell(line, e.map_or_else(|e| e, |()| "Règle ajoutée pour ce projet.".into()));
                }
                if l.is_empty() {
                    return self.tell(line, "Aucune règle. Pour en ajouter une : /permissions allow Bash(npm test *) · ask … · deny …");
                }
                let mut d = Dialog::new(Kind::Rules, "Autorisations", l);
                d.sub = "Choisis une règle pour la retirer.".into();
                d.filter = Some(String::new());
                d.foot = "entrée pour retirer · échap pour fermer";
                self.open(d);
            }
            "mcp" => self.mcp(line, rest),
            "lsp" => self.lsp(line, rest),
            "voice" => self.dictate(),
            "ide" => {
                let l = crate::ide::editors();
                let jet = crate::acp::has_jetbrains().then(|| crate::acp::jetbrains(&conf::home()));
                if l.is_empty() && jet.is_none() {
                    return self.tell(line, "Aucun éditeur connu trouvé sur ce PC. Un éditeur qui parle « Agent Client Protocol » (Zed par exemple) peut lancer : cscode acp. Sinon, ouvre cscode dans son terminal.");
                }
                let line = line.to_owned();
                self.aside("Installation dans l'éditeur…", move || jet.map(|r| r.map_or_else(|e| format!("JetBrains : {e}"), |_| "JetBrains : choisis CStudio Code dans la liste des agents de l'AI Chat.".into())).into_iter().chain(l.into_iter().map(|(p, n)| match crate::ide::install(&p, &[]) {
                    Ok(()) => format!("{n} : extension installée. Recharge sa fenêtre, puis ctrl+échap ouvre l'outil à côté de ton code."),
                    Err(e) => format!("{n} : {e}"),
                })).collect::<Vec<_>>().join("\n"), move |a, t| a.tell(&line, t));
            }
            "chrome" => {
                if crate::lsp::installed("npx").is_none() {
                    return self.tell(line, "Il faut Node.js, 20.19 ou plus : https://nodejs.org");
                }
                let had = self.core.conf.lock().unwrap().user["mcpServers"]["chrome"].is_object();
                if rest == "off" {
                    self.save(|v| { if let Some(m) = v["mcpServers"].as_object_mut() { m.remove("chrome"); } });
                    self.core.reload();
                    return self.tell(line, "Chrome n'est plus relié.");
                }
                if !had {
                    // Un profil à part : le modèle ne voit ni les comptes ni l'historique de l'utilisateur.
                    self.save(|v| v["mcpServers"]["chrome"] = json!({"command": "npx", "args": ["-y", "chrome-devtools-mcp@latest", "--isolated", "--no-usage-statistics"]}));
                    self.core.reload();
                }
                self.tell(line, "Chrome est relié, par le serveur MCP de l'équipe de Chrome. Il s'ouvre au premier besoin, dans un profil vide : tes comptes n'y sont pas.\nDemande par exemple : ouvre http://localhost:3000 et dis-moi les erreurs de la console.\n/chrome off pour arrêter.");
            }
            "skills" => self.skill_command(line, rest),
            "plugin" => self.plugin_command(line, rest),
            "diff" => {
                let s = self.core.session.lock().unwrap();
                let mut seen = std::collections::BTreeMap::new();
                for (_, p, c) in &s.before {
                    seen.entry(p.clone()).or_insert(c.clone());
                }
                drop(s);
                let cwd = self.core.conf.lock().unwrap().cwd.clone();
                let mut v = vec![];
                for (p, c) in seen {
                    let get = |p: &std::path::Path| std::fs::read(p).map(|b| String::from_utf8_lossy(&b).replace("\r\n", "\n")).unwrap_or_default();
                    let d = diff::diff(&c.map(|c| get(&c)).unwrap_or_default(), &get(&p));
                    if !d.hunks.is_empty() {
                        v.push(Line::of(short(&p, &cwd), PLAIN.bold()).add(format!("  +{} -{}", d.added, d.removed), dim));
                        v.extend(diff::show(&d, &short(&p, &cwd), &self.th, self.size.0.saturating_sub(7), 0, 80));
                    }
                }
                if v.is_empty() { self.tell(line, "Aucun fichier changé dans cette session.") } else { self.out(line, v) }
            }
            "bug" => self.tell(line, "https://github.com/princebilogocode/configmam/issues"),
            _ => self.run_skill(line, name, rest),
        }
    }
    fn lsp(&mut self, line: &str, rest: &str) {
        if matches!(rest, "on" | "off") {
            self.save(|v| v["lsp"] = if rest == "on" { true.into() } else { Value::Null });
            self.core.reload();
        }
        let on = self.core.conf.lock().unwrap().user["lsp"] == true;
        let l: Vec<String> = self.core.lsp.servers.lock().unwrap().iter().map(|s| {
            let st = match s.state() {
                crate::lsp::State::Idle => "démarrera au premier fichier de ce langage".into(),
                crate::lsp::State::Starting => "démarre…".into(),
                crate::lsp::State::Ready => "en marche".into(),
                crate::lsp::State::Failed(e) => format!("en panne : {e}"),
            };
            format!("{} ({}) : {st}", s.def.name, s.def.from)
        }).collect();
        let mut t = if l.is_empty() { "Aucun serveur de langage.\n".to_owned() } else { l.join("\n") + "\n" };
        t += if on { "/lsp off pour ne plus employer ceux de ce PC. Chacun prend de la mémoire, en plus du modèle." } else if l.is_empty() { "/lsp on pour employer ceux déjà installés sur ce PC, comme rust-analyzer, pyright ou typescript-language-server. Une extension peut aussi en apporter." } else { "/lsp on pour employer aussi ceux déjà installés sur ce PC." };
        self.tell(line, t);
    }
    fn run_skill(&mut self, line: &str, name: &str, rest: &str) {
        if name.starts_with("mcp__") {
            let (c, n, a, l) = (self.core.clone(), name.to_owned(), skills::words(rest), line.to_owned());
            return self.aside("Lecture…", move || c.mcp.prompt(&n, &a), move |a, r| match r {
                Ok(t) => a.send(t, l, vec![]),
                Err(e) => a.tell(&l, e),
            });
        }
        let s = self.core.lib.lock().unwrap().find(name).cloned();
        let Some(s) = s else {
            let near: Vec<String> = { let mut l: Vec<_> = self.commands().into_iter().filter_map(|c| Some((rank(&c.0, name)?, c.0))).collect(); l.sort(); l.into_iter().take(3).map(|x| format!("/{}", x.1)).collect() };
            return self.tell(line, if near.is_empty() { format!("Commande inconnue : /{name}") } else { format!("Commande inconnue : /{name}. Peut-être {} ?", near.join(", ")) });
        };
        let (c, a, l, fork) = (self.core.clone(), rest.to_owned(), line.to_owned(), s.fork.clone());
        self.aside("Préparation…", move || c.expand(&s, &a), move |a, r| match r {
            Ok(t) if fork.is_some() => a.send(format!("Use the Task tool with subagent_type \"{}\" and exactly the prompt below, then give the user its report.\n\n{t}", fork.unwrap()), l, vec![]),
            Ok(t) => a.send(t, l, vec![]),
            Err(e) => a.tell(&l, e),
        });
    }
    fn save(&mut self, f: impl FnOnce(&mut Value)) {
        let r = self.core.conf.lock().unwrap().change(Scope::User, f);
        if let Err(e) = r {
            self.blocks.push(Block::Error(e));
        }
    }
    fn set_model(&mut self, id: String) {
        self.core.use_model(&id);
        self.save(|v| v["model"] = id.clone().into());
        let c = self.core.clone();
        self.aside("Changement de modèle…", move || c.meet().map(|_| c.warm()), move |a, r| {
            let t = r.map_or_else(|e| e, |()| format!("Modèle : {} · contexte {}", a.core.model.lock().unwrap(), count(a.core.context.load(Relaxed))));
            a.tell("/model", t);
        });
    }
    fn resume(&mut self, id: &str) {
        let cwd = self.core.conf.lock().unwrap().cwd.clone();
        match session::Session::load(&cwd, id) {
            Err(e) => self.tell("/resume", e),
            Ok(s) => {
                *self.core.session.lock().unwrap() = s;
                self.core.fresh();
                self.core.used.store(0, Relaxed);
                self.todos.clear();
                self.blocks = vec![Block::Header];
                self.redo();
                self.replay();
            }
        }
    }
    fn config(&mut self) {
        let c = self.core.conf.lock().unwrap().user.clone();
        let on = |b: bool| if b { "oui" } else { "non" };
        let think = match *self.core.think.lock().unwrap() { Think::Auto => "au début de chaque demande", Think::On => "avant chaque action", Think::Off => "jamais" };
        let l = vec![
            choice("Modèle", self.core.model.lock().unwrap().clone(), "model"),
            choice("Réflexion", think, "think"),
            choice("Couleurs", self.th.name, "theme"),
            choice("Tout afficher", on(self.verbose), "verbose"),
            choice("Accord demandé", MODES.iter().find(|m| m.0.name() == c["permissions"]["defaultMode"].as_str().unwrap_or("default")).map_or("Demander", |m| m.1), "start-mode"),
            choice("Lire aussi le dossier ~/.claude", on(c["claudeFolder"] != false), "claude"),
            choice("Façon de répondre", c["outputStyle"].as_str().unwrap_or("Normal"), "manner"),
            choice("Touches de vim", on(self.vim.is_some()), "vim"),
            choice("Se souvenir du projet d'une fois sur l'autre", on(c["autoMemory"] != false), "memory"),
            choice("Serveurs de langage installés sur ce PC", on(c["lsp"] == true), "lsp"),
        ];
        let mut d = Dialog::new(Kind::Config, "Réglages", l);
        d.sub = conf::tilde(&conf::dir().join("settings.json"));
        d.foot = "entrée pour changer · échap pour fermer";
        self.open(d);
    }

    pub(super) fn judge_server(&mut self, name: &str, ok: bool) {
        let root = self.core.conf.lock().unwrap().root.clone();
        let conf_ = self.core.mcp.servers.lock().unwrap().iter().find(|s| s.name == name).map(|s| s.conf.clone()).unwrap_or_default();
        // L'accord porte sur ce programme précis : s'il change, la question revient.
        conf::remember(|v| v["mcp"][root.display().to_string()][name] = if ok { conf_ } else { false.into() });
        self.core.reload();
    }

    /// Suite d'un choix fait dans une liste.
    pub(super) fn chosen(&mut self, kind: Kind, id: &str) {
        match kind {
            Kind::Trust if id == "yes" => {
                self.core.conf.lock().unwrap().trust();
                self.ready();
                self.redo();
            }
            Kind::Trust => self.quit = true,
            Kind::Model => self.set_model(id.into()),
            Kind::Theme => {
                self.th = theme(id);
                self.save(|v| v["theme"] = id.into());
                self.redo();
            }
            Kind::Resume => self.resume(id),
            Kind::Login => {}
            Kind::Manner => {
                self.save(|v| v["outputStyle"] = id.into());
                self.core.forget_head();
                self.tell("/output-style", format!("Façon de répondre : {id}"));
            }
            Kind::History => self.input.set(id),
            Kind::Rewind => {
                let n: usize = id.parse().unwrap_or(0);
                let changed = self.core.session.lock().unwrap().before.iter().any(|b| b.0 > n);
                if !changed {
                    return self.rewind(n, true, false);
                }
                let d = Dialog::new(Kind::RewindHow(n), "Que remettre comme avant ?", vec![choice("La discussion et les fichiers", "", "both"), choice("La discussion seulement", "", "chat"), choice("Les fichiers seulement", "", "files"), choice("Rien", "", "none")]);
                self.open(d);
            }
            Kind::RewindHow(n) => {
                if id != "none" {
                    self.rewind(n, id != "files", id != "chat");
                }
            }
            Kind::Config => match id {
                "model" | "theme" => self.command(&format!("/{id}")),
                "think" => {
                    let next = match *self.core.think.lock().unwrap() { Think::Auto => "on", Think::On => "off", Think::Off => "auto" };
                    *self.core.think.lock().unwrap() = crate::agent::parse_think(next);
                    self.save(|v| v["think"] = next.into());
                    self.config();
                    self.keep_at(1);
                }
                "verbose" => {
                    self.verbose = !self.verbose;
                    let v2 = self.verbose;
                    self.save(|v| v["verbose"] = v2.into());
                    self.redo();
                    self.config();
                    self.keep_at(3);
                }
                "start-mode" => {
                    let now = self.core.conf.lock().unwrap().user["permissions"]["defaultMode"].as_str().unwrap_or("default").to_owned();
                    let next = match now.as_str() { "default" => "acceptEdits", "acceptEdits" => "plan", "plan" => "auto", _ => "default" };
                    self.save(|v| v["permissions"]["defaultMode"] = next.into());
                    self.config();
                    self.keep_at(4);
                }
                "manner" => self.command("/output-style"),
                "vim" => {
                    self.command("/vim");
                    self.config();
                    self.keep_at(7);
                }
                "memory" => {
                    self.save(|v| v["autoMemory"] = (v["autoMemory"] == false).into());
                    self.core.forget_head();
                    self.config();
                    self.keep_at(8);
                }
                "lsp" => {
                    let next = if self.core.conf.lock().unwrap().user["lsp"] == true { "off" } else { "on" };
                    self.command(&format!("/lsp {next}"));
                    self.config();
                    self.keep_at(9);
                }
                "claude" => {
                    self.save(|v| v["claudeFolder"] = (v["claudeFolder"] == false).into());
                    self.core.reload();
                    self.config();
                    self.keep_at(5);
                }
                m => {
                    if let Some(m) = Mode::parse(m) {
                        *self.core.mode.lock().unwrap() = m;
                    }
                }
            },
            Kind::Memory(t) => {
                let root = self.core.conf.lock().unwrap().root.clone();
                let p = match id { "user" => conf::dir().join("AGENTS.md"), "local" => root.join("AGENTS.local.md"), _ if !root.join("AGENTS.md").is_file() && root.join("CLAUDE.md").is_file() => root.join("CLAUDE.md"), _ => root.join("AGENTS.md") };
                let old = match std::fs::read_to_string(&p) {
                    Ok(t) => t,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
                    Err(_) => return self.tell(&format!("# {t}"), format!("Non enregistré : {} n'est pas un texte en UTF-8. Convertis-le d'abord.", conf::tilde(&p))),
                };
                let r = conf::write(&p, format!("{}{}- {t}\n", old.trim_end(), if old.trim().is_empty() { "" } else { "\n" }).as_bytes());
                self.core.forget_head();
                self.tell(&format!("# {t}"), r.map_or_else(|e| format!("Non enregistré : {e}"), |()| format!("Noté dans {}", conf::tilde(&p))));
            }
            Kind::McpNew(n) => self.judge_server(&n, id == "yes"),
            Kind::Mcp => {
                if !id.is_empty() {
                    self.server(id);
                }
            }
            Kind::McpOne(n) => match id {
                "login" => self.login(&n, true),
                "logout" => {
                    self.logout(&n);
                    self.tell("/mcp", format!("{n} : déconnecté, son jeton est effacé de cet ordinateur."));
                }
                "restart" => {
                    self.core.mcp.restart(&n, self.core.told());
                    self.say_hint("Redémarrage…");
                }
                "ok" => self.judge_server(&n, true),
                "toggle" => {
                    self.save(|v| {
                        let l: Vec<Value> = v["mcpDisabled"].as_array().cloned().unwrap_or_default();
                        let was = l.iter().any(|x| *x == *n);
                        v["mcpDisabled"] = if was { l.into_iter().filter(|x| *x != *n).collect() } else { l.into_iter().chain([n.clone().into()]).collect() };
                    });
                    self.core.reload();
                }
                "remove" => {
                    self.save(|v| {
                        if let Some(o) = v["mcpServers"].as_object_mut() {
                            o.shift_remove(&n);
                        }
                    });
                    self.core.reload();
                    self.tell("/mcp", format!("{n} retiré."));
                }
                _ => {
                    let l = self.core.mcp.servers.lock().unwrap().iter().find(|s| s.name == n).map(|s| s.tools()).unwrap_or_default();
                    let t = l.iter().map(|t| format!("{}  {}", if t.name.is_empty() { "ressources" } else { &t.name }, t.what.lines().next().unwrap_or("").chars().take(100).collect::<String>())).collect::<Vec<_>>().join("\n");
                    self.tell(&format!("/mcp {n}"), if t.is_empty() { "Aucun outil.".into() } else { t });
                }
            },
            Kind::Rules => {
                let mut p = id.splitn(3, '|');
                let (s, k, r) = (p.next().unwrap_or(""), p.next().unwrap_or("").to_owned(), p.next().unwrap_or("").to_owned());
                let s = match s { "User" => Scope::User, "Project" => Scope::Project, _ => Scope::Local };
                let e = self.core.conf.lock().unwrap().change(s, |v| {
                    if let Some(l) = v["permissions"][&k].as_array_mut() {
                        l.retain(|x| *x != *r);
                    }
                });
                self.core.allow.lock().unwrap().retain(|x| *x != r);
                self.tell("/permissions", e.map_or_else(|e| e, |()| format!("Règle retirée : {r}")));
            }
            Kind::Install(p, plugin) => {
                if id != "yes" {
                    return self.say_hint("Rien n'a été installé");
                }
                let r = p.install();
                self.core.reload();
                self.complete();
                let kind = if plugin { "Extension" } else { "Skill" };
                self.tell(if plugin { "/plugin" } else { "/skills" }, r.map_or_else(|e| format!("Installation impossible : {e}"), |l| format!("{kind}{} : {}", if l.len() > 1 { "s installées" } else { " installée" }, l.join(", "))));
            }
            Kind::Plugins => {
                let on = self.core.lib.lock().unwrap().plugins.iter().any(|p| p.name == id && p.on);
                self.save(|v| v["plugins"][id] = (!on).into());
                self.core.reload();
                self.command("/plugin");
            }
            Kind::Permit | Kind::Plan | Kind::Question => {}
        }
    }
    fn keep_at(&mut self, n: usize) {
        if let Some(d) = &mut self.dialog {
            d.at = n;
        }
    }
    fn rewind(&mut self, n: usize, chat: bool, files: bool) {
        let mut s = self.core.session.lock().unwrap();
        let text = s.messages.get(n).map(|m| m["_show"].as_str().map_or_else(|| session::text(m), str::to_owned)).unwrap_or_default();
        let (back, kept) = s.rewind(n, chat, files);
        drop(s);
        self.core.desk.seen.lock().unwrap().clear();
        if chat {
            self.core.used.store(0, Relaxed);
            self.blocks = vec![Block::Header];
            self.redo();
            self.replay();
            self.input.set(&text);
        }
        if files {
            let cwd = self.core.conf.lock().unwrap().cwd.clone();
            let names = |l: &[std::path::PathBuf]| l.iter().map(|p| short(p, &cwd)).collect::<Vec<_>>().join(", ");
            let mut t = if back.is_empty() { "Aucun fichier remis en état.".to_owned() } else { format!("Remis comme avant : {}", names(&back)) };
            if !kept.is_empty() {
                t += &format!("\nLaissés tels quels, car changés depuis par autre chose : {}", names(&kept));
            }
            self.tell("/rewind", t);
        }
    }
    pub(super) fn memory(&mut self, t: &str) {
        let mut d = Dialog::new(Kind::Memory(t.into()), "Où retenir cette consigne ?", vec![choice("Ce projet", "AGENTS.md, partagé avec l'équipe", "project"), choice("Ce projet, pour moi seulement", "AGENTS.local.md", "local"), choice("Tous mes projets", conf::tilde(&conf::dir().join("AGENTS.md")), "user")]);
        d.sub = t.into();
        self.open(d);
    }

    // ------------------------------------------------------------ pages de texte

    fn help(&mut self, line: &str) {
        let dim = Style::fg(self.th.dim);
        let mut l = vec![Line::of("Décris ce que tu veux : l'outil lit le projet, modifie les fichiers et lance les commandes, en te demandant ton accord.", PLAIN), Line::new()];
        for (a, b) in [("@fichier", "joindre un fichier ou une image"), ("!commande", "lancer une commande soi-même"), ("#consigne", "retenir une consigne"), ("/commande", "voir toutes les commandes"), ("?", "raccourcis clavier")] {
            l.push(Line::of(format!("{a:<14}"), Style::fg(self.th.pick)).add(b, PLAIN));
        }
        l.push(Line::new());
        l.extend(self.commands().iter().filter(|c| COMMANDS.iter().any(|k| k.0 == c.0)).map(|(n, w)| Line::of(format!("/{n:<13}"), Style::fg(self.th.pick)).add(w.clone(), dim)));
        self.out(line, l);
    }
    fn shortcuts(&mut self, line: &str) {
        let dim = Style::fg(self.th.dim);
        const L: [(&str, &str); 27] = [
            ("entrée", "envoyer"), ("shift+entrée, \\ puis entrée", "nouvelle ligne"), ("échap", "interrompre"), ("échap deux fois", "effacer, ou revenir en arrière"), ("shift+tab", "changer de mode"), ("ctrl+o", "tout afficher"), ("ctrl+t", "montrer les étapes"), ("ctrl+r", "chercher dans l'historique"), ("alt+t", "régler la réflexion"), ("alt+m", "dicter au micro"),
            ("haut, bas", "messages précédents"), ("ctrl+a, ctrl+e", "début, fin de ligne"), ("ctrl+w, ctrl+u, ctrl+k", "couper mot, début, fin"), ("ctrl+y", "coller ce qui a été coupé"), ("ctrl+z", "annuler la saisie"), ("ctrl+l", "redessiner"), ("ctrl+c deux fois", "quitter"), ("tab", "compléter"), (if cfg!(windows) { "alt+v, ou glisser une image" } else { "ctrl+v, ou glisser une image" }, "la joindre"),
            ("ctrl+g", "écrire dans ton éditeur de texte"), ("ctrl+s", "mettre le brouillon de côté"), ("ctrl+b", "laisser tourner la commande à côté"), ("alt+p", "choisir le modèle"), ("shift+haut, shift+bas", "réfléchir plus, ou moins"), ("ctrl+p, ctrl+n", "messages précédents"), ("@fichier, @agent-nom, @serveur:adresse", "citer"), ("/vim, /keybindings", "changer les touches"),
        ];
        let v = L.iter().map(|(a, b)| Line::of(format!("{a:<40}"), PLAIN).add(*b, dim)).collect();
        self.out(if line == "/shortcuts" { "?" } else { line }, v);
    }
    /// Durée, tokens et dépense, avec la place prise dans la mémoire du modèle.
    fn usage(&mut self, line: &str) {
        let th = self.th;
        let [read, wrote, used, ctx] = [&self.core.total[0], &self.core.total[1], &self.core.used, &self.core.context].map(|x| x.load(Relaxed));
        let model = self.core.model.lock().unwrap().clone();
        let spent = *self.core.spent.lock().unwrap();
        let price = match spent {
            None if crate::api::online(&model) => "rien pour l'instant ; ce modèle est payant".into(),
            None => "rien, le modèle tourne sur ton ordinateur".into(),
            Some((0.0, true)) => "à voir sur ton compte chez le fournisseur".into(),
            Some((d, some)) => format!("{} ${}", format!("{d:.4}").replace('.', ","), if some { " au moins" } else { "" }),
        };
        let row = |a: &str, b: String| Line::of(format!("{a:<20}"), Style::fg(th.dim)).add(b, PLAIN);
        let mut l = vec![
            row("Modèle", if model.is_empty() { "aucun, choisis-en un avec /model".into() } else { model }),
            row("Session ouverte", format!("depuis {}", time(self.begun.elapsed().as_secs()))),
            row("Tokens lus", count(read)),
            row("Tokens écrits", count(wrote)),
            row("Prix", price),
        ];
        if ctx > 0 {
            let n = (used * 30).div_ceil(ctx).min(30) as usize;
            l.push(Line::of(format!("{:<20}", "Mémoire du modèle"), Style::fg(th.dim)).add("█".repeat(n), Style::fg(th.accent)).add("░".repeat(30 - n), Style::fg(th.faint)).add(format!("  {} %", used * 100 / ctx), PLAIN));
        }
        l.push(Line::of("/context montre ce qui remplit cette mémoire.", Style::fg(th.dim)));
        self.out(line, l);
    }
    fn files_seen(&mut self, line: &str) {
        let cwd = self.core.conf.lock().unwrap().cwd.clone();
        let mut l: Vec<(String, bool)> = vec![];
        for c in self.core.session.lock().unwrap().messages.iter().filter_map(|m| m["tool_calls"].as_array()).flatten() {
            let a: Value = c["function"]["arguments"].as_str().and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default();
            let Some(p) = a["file_path"].as_str().or(a["notebook_path"].as_str()) else { continue };
            let (p, wrote) = (short(&cwd.join(p), &cwd), c["function"]["name"] != "Read");
            match l.iter_mut().find(|x| x.0 == p) {
                Some(x) => x.1 |= wrote,
                None => l.push((p, wrote)),
            }
        }
        if l.is_empty() {
            return self.tell(line, "Aucun fichier lu ni changé dans cette discussion.");
        }
        let (dim, on) = (Style::fg(self.th.dim), Style::fg(self.th.accept));
        let v = l.into_iter().map(|(p, w)| Line::of(clean(&p), PLAIN).add(if w { "  modification demandée" } else { "  lu" }, if w { on } else { dim })).collect();
        self.out(line, v);
    }
    fn context(&mut self, line: &str) {
        let th = self.th;
        let ctx = self.core.context.load(Relaxed).max(1);
        let s = self.core.session.lock().unwrap();
        let w = |f: &dyn Fn(&Value) -> bool| s.messages.iter().filter(|m| f(m)).map(|m| m.to_string().len()).sum::<usize>() as u64 * 32 / 100;
        let (tools, said) = (w(&|m| m["role"] == "tool"), w(&|m| m["role"] != "tool"));
        drop(s);
        let used = self.core.used.load(Relaxed).max(tools + said);
        let base = used.saturating_sub(tools + said);
        let mut l = vec![];
        let cells = 40u64;
        let parts = [("Consignes et outils", base, th.pick), ("Échanges", said, th.accent), ("Résultats des outils", tools, th.accept)];
        let mut bar = Line::new();
        let mut left = cells;
        for p in &parts {
            let n = (p.1 * cells).div_ceil(ctx).min(left) * (p.1 > 0) as u64;
            bar.push("█".repeat(n as usize), Style::fg(p.2));
            left -= n;
        }
        bar.push("░".repeat(left as usize), Style::fg(th.faint));
        l.push(bar.add(format!("  {} sur {} tokens ({} %)", count(used), count(ctx), used * 100 / ctx), PLAIN));
        l.push(Line::new());
        for p in parts {
            l.push(Line::of("█ ", Style::fg(p.2)).add(format!("{:<22}{:>7}", p.0, count(p.1)), PLAIN));
        }
        l.push(Line::of("░ ", Style::fg(th.faint)).add(format!("{:<22}{:>7}", "Libre", count(ctx.saturating_sub(used))), PLAIN));
        l.push(Line::of("Mesures approchées. La discussion est résumée d'elle-même vers 85 %.", Style::fg(th.dim)));
        self.out(line, l);
    }
    fn doctor(&mut self, line: &str) {
        let (c, l) = (self.core.clone(), line.to_owned());
        self.aside("Vérification…", move || {
            let conf = c.conf.lock().unwrap().clone();
            let mut v: Vec<(bool, String)> = vec![];
            match c.client().and_then(|x| Ok((x.url.clone(), x.models()?))) {
                Ok((u, m)) => {
                    v.push((true, format!("Serveur de modèles : {u}")));
                    v.push((!m.is_empty(), format!("Modèles installés : {}", m.iter().map(|m| m.id.as_str()).collect::<Vec<_>>().join(", "))));
                }
                Err(e) => v.push((false, format!("Serveur de modèles : {e}"))),
            }
            v.push((true, format!("Modèle utilisé : {} · contexte {}", c.model.lock().unwrap(), count(c.context.load(Relaxed)))));
            v.push((true, format!("Dossier : {}{}", conf.cwd.display(), if conf.root.join(".git").exists() { " · dépôt Git" } else { "" })));
            v.push((true, format!("Discussion : {}", c.session.lock().unwrap().id)));
            v.push((true, match tools::bash() { Some(b) => format!("Commandes : {}", b.display()), None => "Commandes : PowerShell (installe Git pour avoir Bash)".into() }));
            if conf.refused.is_some() || conf.managed.as_object().is_some_and(|m| !m.is_empty()) {
                v.push(conf.refused.clone().map_or_else(|| (true, format!("Réglages imposés : {}", conf::managed_file().display())), |e| (false, e)));
            }
            for s in [Scope::User, Scope::Project, Scope::Local] {
                let p = conf.file(s);
                if p.is_file() && conf::read_json(&p).is_none() {
                    v.push((false, format!("{} n'est pas du JSON valide : il est ignoré", conf::tilde(&p))));
                }
            }
            let lib = c.lib.lock().unwrap();
            v.push((true, format!("{} skills et commandes, {} assistants, {} extensions", lib.skills.len(), lib.helpers.len(), lib.plugins.len())));
            for s in c.mcp.servers.lock().unwrap().iter() {
                v.push((!matches!(s.state(), State::Failed(_)), format!("Serveur MCP {} : {}", s.name, say(&s.state(), s.tools().len()))));
            }
            v
        }, move |a, v| {
            let (ok, bad) = (Style::fg(a.th.ok), Style::fg(a.th.bad));
            let l2 = v.into_iter().map(|(g, t)| Line::of(if g { "✔ " } else { "✘ " }, if g { ok } else { bad }).add(clean(&t), PLAIN)).collect();
            a.out(&l, l2);
        });
    }

    // ------------------------------------------------------------ serveurs, skills, extensions

    fn mcp(&mut self, line: &str, rest: &str) {
        let w = skills::words(rest);
        match w.first().map(String::as_str) {
            Some("add") => {
                let r = add_server(&w[1..]);
                match r {
                    Err(e) => self.tell(line, e),
                    Ok((n, v)) => {
                        self.save(|s| s["mcpServers"][&n] = v);
                        self.core.reload();
                        self.tell(line, format!("{n} ajouté, il démarre. /mcp montre son état."));
                    }
                }
            }
            Some("login") if w.len() > 1 => self.login(&w[1], !w.iter().any(|x| x == "--no-browser")),
            Some("logout") if w.len() > 1 => self.chosen(Kind::McpOne(w[1].clone()), "logout"),
            Some("add-json") if w.len() > 2 => {
                // Le JSON tel qu'il est écrit, guillemets compris.
                let json = rest.trim_start_matches("add-json").trim_start().trim_start_matches(&w[1]).trim();
                match server_json(&w[1], json) {
                    Err(e) => self.tell(line, e),
                    Ok(v) => {
                        let n = w[1].clone();
                        self.save(|s| s["mcpServers"][&n] = v);
                        self.core.reload();
                        self.tell(line, format!("{n} ajouté, il démarre. /mcp montre son état."));
                    }
                }
            }
            Some(k @ ("enable" | "disable")) if w.len() > 1 => {
                let (n, on) = (w[1].clone(), k == "enable");
                self.save(|v| {
                    let l = v["mcpDisabled"].as_array().cloned().unwrap_or_default().into_iter().filter(|x| *x != *n);
                    v["mcpDisabled"] = l.chain((!on).then(|| n.clone().into())).collect();
                });
                self.core.reload();
                self.tell(line, if on { "Activé." } else { "Désactivé." });
            }
            Some("reconnect") if w.len() > 1 => self.chosen(Kind::McpOne(w[1].clone()), "restart"),
            Some("remove") if w.len() > 1 => self.chosen(Kind::McpOne(w[1].clone()), "remove"),
            Some(n) if self.core.mcp.servers.lock().unwrap().iter().any(|s| s.name == n) => self.server(&n.to_owned()),
            _ => {
                let l: Vec<Choice> = self.core.mcp.servers.lock().unwrap().iter().map(|s| choice(s.name.clone(), format!("{} · {}", say(&s.state(), s.tools().len()), s.from), s.name.clone())).collect();
                if l.is_empty() {
                    return self.tell(line, "Aucun serveur MCP.\nPour en ajouter un sur ce PC : /mcp add nom -- npx -y paquet\nOu à une adresse : /mcp add nom https://adresse/mcp\nLe fichier .mcp.json d'un projet est lu aussi.");
                }
                self.open(Dialog::new(Kind::Mcp, "Serveurs MCP", l));
            }
        }
    }
    fn server(&mut self, name: &str) {
        let Some(s) = self.core.mcp.servers.lock().unwrap().iter().find(|s| s.name == name).cloned() else { return };
        let st = s.state();
        let mut l = vec![];
        if st == State::Waiting {
            l.push(choice("L'accepter dans ce projet", "", "ok"));
        }
        if st == State::Ready {
            l.push(choice("Voir ses outils", "", "tools"));
        }
        let url = crate::mcp::address(&s.conf);
        let own = s.conf["headers"].as_object().is_some_and(|h| h.keys().any(|k| k.eq_ignore_ascii_case("authorization")));
        if st == State::Login || url.is_some() && !own && matches!(st, State::Ready | State::Failed(_)) {
            l.push(choice(if st == State::Login { "Se connecter dans le navigateur" } else { "Se connecter de nouveau" }, "", "login"));
        }
        if url.as_ref().is_some_and(|u| crate::oauth::known(u)) {
            l.push(choice("Se déconnecter", "", "logout"));
        }
        if matches!(st, State::Ready | State::Failed(_) | State::Login) {
            l.push(choice("Redémarrer", "", "restart"));
        }
        if st == State::Login {
            l.sort_by_key(|c| c.id != "login");
        }
        l.push(choice(if st == State::Off { "Activer" } else { "Désactiver" }, "", "toggle"));
        if s.from == "à toi" {
            l.push(choice("Retirer", "", "remove"));
        }
        let mut d = Dialog::new(Kind::McpOne(name.into()), name, l);
        d.sub = say(&st, s.tools().len());
        self.open(d);
    }
    /// Se connecte à un serveur : tout se passe dans le navigateur, l'interface attend sans se figer.
    fn login(&mut self, name: &str, open: bool) {
        let (c, tx, n) = (self.core.clone(), self.later.0.clone(), name.to_owned());
        std::thread::spawn(move || {
            let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let (reply, rx) = std::sync::mpsc::channel();
            let r = c.mcp.login(&n, open, &stop, &|url| {
                let (reply, url, n) = (reply.clone(), url.to_owned(), n.clone());
                let _ = tx.send(Box::new(move |a: &mut App| {
                    let mut d = Dialog::new(Kind::Login, format!("Connexion à {n}"), vec![choice("Annuler", "", "no"), choice("Coller l'adresse de retour…", "si le navigateur est sur un autre appareil", "other")]);
                    d.sub = format!("Termine dans le navigateur, sur {}.", crate::perm::host(&url));
                    d.body = Body::Code(url, "");
                    d.ask = "S'il ne s'est pas ouvert, ouvre cette adresse toi-même.".into();
                    d.foot = "échap pour annuler";
                    d.reply = Some(reply);
                    a.open(d);
                }));
            }, &|| match rx.try_recv() {
                Ok(Reply::Text(t)) => Some(t),
                Ok(_) => {
                    stop.store(true, Relaxed);
                    None
                }
                Err(_) => None,
            });
            let _ = tx.send(Box::new(move |a: &mut App| {
                a.waiting.retain(|d| !matches!(d.kind, Kind::Login));
                if a.dialog.take_if(|d| matches!(d.kind, Kind::Login)).is_some() {
                    a.close();
                }
                match r {
                    Ok(()) => {
                        a.core.mcp.restart(&n, a.core.told());
                        a.tell("/mcp", format!("Connecté à {n}."));
                    }
                    Err(e) if e == crate::api::STOPPED => a.tell("/mcp", "Connexion annulée."),
                    Err(e) => a.tell("/mcp", format!("Connexion à {n} impossible : {e}")),
                }
            }));
        });
        self.say_hint("Recherche de la page de connexion…");
    }
    fn logout(&mut self, name: &str) {
        let url = self.core.mcp.servers.lock().unwrap().iter().find(|s| s.name == name).and_then(|s| crate::mcp::address(&s.conf));
        if let Some(u) = url {
            crate::oauth::logout(&u);
            self.core.mcp.restart(name, self.core.told());
        }
    }
    fn skill_command(&mut self, line: &str, rest: &str) {
        let dim = Style::fg(self.th.dim);
        let (verb, what) = rest.split_once(' ').unwrap_or((rest, ""));
        match verb {
            "add" | "install" if !what.is_empty() => self.fetch(what.into(), false),
            "update" if !what.is_empty() => match skills::source("skills", what) {
                Ok(s) => self.fetch(s, false),
                Err(e) => self.tell(line, e),
            },
            "remove" | "uninstall" if !what.is_empty() => {
                let r = skills::remove("skills", what);
                self.core.reload();
                self.tell(line, r.map_or_else(|e| e, |()| format!("{what} retirée.")));
            }
            _ => {
                let mut l: Vec<Line> = self.core.lib.lock().unwrap().skills.iter().filter(|s| s.from != "intégré").map(|s| Line::of(format!("/{}", s.name), PLAIN.bold()).add(format!("  {} ({})", s.what.replace('\n', " "), s.from), dim).cut(self.size.0.saturating_sub(7))).collect();
                let n = l.len();
                if n > 40 && !self.verbose {
                    l.truncate(40);
                    l.push(Line::of(format!("… +{} : tape / puis le début d'un nom", n - 40), dim));
                }
                if n == 0 {
                    l.push(Line::of("Aucune skill installée.", PLAIN));
                }
                l.push(Line::of("Installer : /skills add propriétaire/dépôt, une adresse Git ou un dossier · Retirer : /skills remove nom", dim));
                self.out(line, l);
            }
        }
    }
    fn plugin_command(&mut self, line: &str, rest: &str) {
        let w = skills::words(rest);
        let arg = |i: usize| w.get(i).cloned().unwrap_or_default();
        match arg(0).as_str() {
            "marketplace" if matches!(arg(1).as_str(), "add" | "remove") && w.len() > 2 => {
                let (src, add) = (arg(2), arg(1) == "add");
                conf::remember(|v| {
                    let l: Vec<Value> = v["markets"].as_array().into_iter().flatten().filter(|m| **m != *src).cloned().collect();
                    v["markets"] = l.into_iter().chain(add.then(|| src.clone().into())).collect();
                });
                if add { self.fetch(src, true) } else { self.tell(line, "Catalogue retiré.") }
            }
            "add" | "install" if w.len() > 1 => self.fetch(arg(1), true),
            "remove" | "uninstall" if w.len() > 1 => {
                let r = skills::remove("plugins", &arg(1));
                self.core.reload();
                self.tell(line, r.map_or_else(|e| e, |()| format!("{} retirée.", arg(1))));
            }
            "update" if w.len() > 1 => match skills::source("plugins", &arg(1)) {
                Ok(s) => self.fetch(s, true),
                Err(e) => self.tell(line, e),
            },
            k @ ("enable" | "disable") if w.len() > 1 => {
                let (n, on) = (arg(1), k == "enable");
                self.save(|v| v["plugins"][&n] = on.into());
                self.core.reload();
                self.tell(line, if on { "Extension active." } else { "Extension arrêtée." });
            }
            _ => {
                let l: Vec<Choice> = self.core.lib.lock().unwrap().plugins.iter().map(|p| choice(p.name.clone(), format!("{} · {}", if p.on { "active" } else { "arrêtée" }, p.what), p.name.clone())).collect();
                if l.is_empty() {
                    return self.tell(line, "Aucune extension.\nInstaller : /plugin install propriétaire/dépôt, une adresse Git ou un dossier\nDepuis un catalogue : /plugin marketplace add propriétaire/dépôt, puis /plugin install nom@propriétaire/dépôt");
                }
                let mut d = Dialog::new(Kind::Plugins, "Extensions", l);
                d.foot = "entrée pour activer ou arrêter · échap pour fermer";
                d.sub = "/plugin install … · /plugin update nom · /plugin remove nom".into();
                self.open(d);
            }
        }
    }
    /// Télécharge, montre ce que c'est, et n'installe qu'après accord.
    fn fetch(&mut self, src: String, plugin: bool) {
        // « nom@propriétaire/dépôt », ou « nom@catalogue » pour un catalogue déjà ajouté.
        let (only, src) = match src.split_once('@').filter(|x| !x.0.is_empty() && !x.0.contains([':', '/'])) {
            Some((n, m)) => {
                let known = conf::state()["markets"].as_array().into_iter().flatten().filter_map(Value::as_str).find(|k| *k == m || k.trim_end_matches(".git").ends_with(&format!("/{m}"))).map(str::to_owned);
                (Some(n.to_owned()), known.unwrap_or_else(|| m.to_owned()))
            }
            None => (None, src),
        };
        let cwd = self.core.conf.lock().unwrap().cwd.clone();
        self.say_hint("Téléchargement…");
        let o = only.clone();
        self.aside("Téléchargement…", move || skills::open(&src, &cwd, o.as_deref()), move |a, r| {
            let cmd = if plugin { "/plugin" } else { "/skills" };
            let p = match r {
                Err(e) => return a.tell(cmd, e),
                Ok(p) => p,
            };
            let all: Vec<&(String, String, std::path::PathBuf)> = p.plugins.iter().chain(&p.skills).collect();
            // Un catalogue à plusieurs entrées : on choisit par son nom.
            if only.is_none() && p.plugins.len() > 1 {
                let from = p.from.clone();
                let l = all.iter().map(|x| Line::of(x.0.clone(), PLAIN.bold()).add(format!("  {}", clean(&x.1).replace('\n', " ")), Style::fg(a.th.dim)).cut(a.size.0.saturating_sub(7))).chain([Line::of(format!("Pour en installer une : /plugin install nom@{from}"), Style::fg(a.th.dim))]).collect();
                return a.out(cmd, l);
            }
            let mut l: Vec<Line> = all.iter().take(20).map(|x| Line::of(clean(&x.0), PLAIN.bold()).add(format!("  {}", clean(&x.1).replace('\n', " ").chars().take(160).collect::<String>()), Style::fg(a.th.dim))).collect();
            if all.len() > 20 {
                l.push(Line::of(format!("… +{}", all.len() - 20), Style::fg(a.th.dim)));
            }
            if !p.runs.is_empty() {
                l.push(Line::new());
                l.push(Line::of("Programmes et droits qu'elle apporte :", Style::fg(a.th.warn)));
                l.extend(p.runs.iter().map(|r| Line::of(format!("  {}", exact(r)), PLAIN)));
            }
            let old = p.replaces();
            if !old.is_empty() {
                l.push(Line::new());
                l.push(Line::of(format!("Remplacera ce que tu as déjà sous ce nom : {}", old.join(", ")), Style::fg(a.th.warn)));
            }
            let n = all.len();
            let mut d = Dialog::new(Kind::Trust, if plugin { "Installer cette extension ?".to_owned() } else { format!("Installer {} ?", plural(n, "cette skill", "skills")) }, vec![choice("Oui, installer", "", "yes"), choice("Non", "", "no")]);
            d.sub = format!("Source : {}", p.from);
            d.body = Body::Lines(l);
            d.ask = "Ses consignes et ses programmes viennent de quelqu'un d'autre. N'installe que ce dont tu connais l'auteur.".into();
            let plugin = !p.plugins.is_empty();
            d.kind = Kind::Install(Box::new(p), plugin);
            a.open(d);
        });
    }
}
fn say(s: &State, n: usize) -> String {
    match s {
        State::Off => "désactivé".into(),
        State::Waiting => "attend ton accord".into(),
        State::Starting => "démarre…".into(),
        State::Login => "attend que tu te connectes".into(),
        State::Ready => format!("prêt, {}", plural(n, "outil", "outils")),
        State::Failed(e) => format!("en panne : {e}"),
    }
}
/// `nom -- programme arguments`, `nom https://…`, avec `-e CLE=valeur` et `-H "Nom: valeur"`.
/// Le client déjà inscrit d'un service : `--client-id`, `--client-secret`, `--callback-port`, `--oauth-scopes`.
pub fn add_server(w: &[String]) -> Result<(String, Value), String> {
    let (mut oauth, mut secret, mut kind) = (serde_json::Map::new(), None, "http".to_owned());
    let (mut env, mut head, mut rest, mut raw) = (serde_json::Map::new(), serde_json::Map::new(), vec![], false);
    let mut it = w.iter().peekable();
    while let Some(x) = it.next() {
        match x.as_str() {
            "--" if !raw => raw = true,
            "-e" | "--env" if !raw && rest.len() < 2 => {
                let (k, v) = it.next().and_then(|x| x.split_once('=')).ok_or("-e attend CLE=valeur")?;
                env.insert(k.into(), v.into());
            }
            "-H" | "--header" if !raw => {
                let (k, v) = it.next().and_then(|x| x.split_once(':')).ok_or("-H attend « Nom: valeur »")?;
                head.insert(k.trim().into(), v.trim().into());
            }
            "--transport" | "-t" if !raw && rest.len() < 2 => {
                kind = it.next().cloned().filter(|k| ["http", "streamable-http", "sse", "stdio"].contains(&k.as_str())).ok_or("--transport attend http, sse ou stdio")?;
            }
            "--scope" | "-s" if !raw && rest.len() < 2 => drop(it.next()),
            "--client-id" if !raw => drop(oauth.insert("clientId".into(), it.next().ok_or("--client-id attend un identifiant")?.clone().into())),
            "--callback-port" if !raw => drop(oauth.insert("callbackPort".into(), it.next().and_then(|p| p.parse::<u16>().ok()).ok_or("--callback-port attend un numéro de port")?.into())),
            "--oauth-scopes" if !raw => drop(oauth.insert("scopes".into(), it.next().ok_or("--oauth-scopes attend des droits")?.clone().into())),
            "--client-secret" if !raw => secret = Some(it.next_if(|x| !x.starts_with('-') && !x.contains("://")).cloned().or_else(|| std::env::var("MCP_CLIENT_SECRET").ok()).ok_or("Donne le secret après --client-secret, ou dans la variable MCP_CLIENT_SECRET")?),
            _ => rest.push(x.clone()),
        }
    }
    let mut r = rest.into_iter();
    let name = r.next().filter(|n| n.chars().all(|c| c.is_alphanumeric() || "-_.".contains(c))).ok_or("Donne un nom, puis un programme ou une adresse : /mcp add nom -- npx -y paquet")?;
    let first = r.next().ok_or("Il manque le programme ou l'adresse du serveur.")?;
    let v = if first.starts_with("http://") || first.starts_with("https://") {
        let mut v = json!({"type": if kind == "sse" { "sse" } else { "http" }, "url": first, "headers": head});
        if !oauth.is_empty() {
            v["oauth"] = oauth.into();
        }
        // Le secret va avec les jetons, pas dans les réglages que l'on montre ou que l'on partage.
        if let Some(s) = secret {
            conf::keep_secret(|k| k[&first]["client_secret"] = s.into());
        }
        v
    } else {
        json!({"command": first, "args": r.collect::<Vec<_>>(), "env": env})
    };
    Ok((name, v))
}
/// Un serveur donné tel quel, en JSON.
pub fn server_json(name: &str, t: &str) -> Result<Value, String> {
    if !name.chars().all(|c| c.is_alphanumeric() || "-_.".contains(c)) {
        return Err("Nom invalide : lettres, chiffres, - _ . seulement.".into());
    }
    let t = t.trim();
    let t = t.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')).unwrap_or(t);
    let v: Value = serde_json::from_str(t).map_err(|e| format!("JSON invalide : {e}"))?;
    if v["url"].is_string() || v["command"].is_string() { Ok(v) } else { Err("Il manque « url » ou « command ».".into()) }
}
fn ago(t: std::time::SystemTime) -> String {
    match t.elapsed().map_or(0, |d| d.as_secs()) {
        0..60 => "à l'instant".into(),
        s @ 60..3600 => format!("il y a {} min", s / 60),
        s @ 3600..86_400 => format!("il y a {} h", s / 3600),
        s => format!("il y a {} j", s / 86_400),
    }
}
