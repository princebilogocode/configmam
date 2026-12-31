//! L'interface, sans savoir où elle s'affiche : un terminal ou la fenêtre de configmam.
//!
//! Elle rend deux sortes de lignes : celles qui ne changeront plus, données une seule fois, et celles du bas, redessinées
//! à chaque image.

use crate::agent::{Ask, Core, Event, Input, Reply, Think, Todo, title};
use crate::conf::{self, short};
use crate::diff::{self, Diff};
use crate::editor::{Editor, Key, Press};
use crate::ide::Ide;
use crate::keys::{Hit, Keys};
use crate::vim::{State as V, Vim};
use crate::voice::{Heard, Voice};
use crate::markdown;
use crate::perm::Mode;
use crate::skills::Parcel;
use crate::style::{Line, PLAIN, Rgb, Style, Theme, clean, clip, exact, theme, width};
use crate::tools::{self, Outcome, Show};
use serde_json::Value;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

#[path = "commands.rs"]
mod commands;
pub use commands::{COMMANDS, add_server, server_json};

pub const NAME: &str = "CStudio Code";
const GLYPHS: [&str; 6] = ["·", "✢", "✳", "✶", "✻", "✽"];
const WORDS: [&str; 72] = [
    "Mijotage", "Bricolage", "Réflexion", "Jonglage", "Pétrissage", "Tricotage", "Tissage", "Infusion", "Peaufinage", "Gribouillage", "Griffonnage", "Ciselage", "Sculpture", "Rêverie", "Cogitation", "Méditation", "Rumination", "Exploration",
    "Fouille", "Navigation", "Pagayage", "Flânerie", "Zigzag", "Galopade", "Valse", "Improvisation", "Orchestration", "Composition", "Fredonnement", "Couture", "Broderie", "Rapiéçage", "Démêlage", "Dépliage", "Origami", "Poterie",
    "Germination", "Éclosion", "Fermentation", "Macération", "Marinade", "Assaisonnement", "Dégustation", "Touillage", "Fouettage", "Distillation", "Percolation", "Butinage", "Cueillette", "Jardinage", "Semis", "Récolte", "Arpentage", "Cartographie",
    "Excavation", "Spéléologie", "Astronomie", "Alchimie", "Acrobatie", "Équilibrisme", "Funambulisme", "Cabriole", "Farfouille", "Remue-méninges", "Casse-tête", "Palabre", "Djembé", "Balafon", "Kora", "Harmattan", "Baobab", "Savane",
];
const DONE: [&str; 12] = ["Mijoté", "Bricolé", "Ciselé", "Pétri", "Cousu", "Tissé", "Sculpté", "Tricoté", "Infusé", "Peaufiné", "Démêlé", "Concocté"];

fn random(n: usize) -> usize {
    use std::hash::{BuildHasher, Hasher};
    std::collections::hash_map::RandomState::new().build_hasher().finish() as usize % n
}
pub fn count(n: u64) -> String {
    match n {
        0..1000 => n.to_string(),
        1000..100_000 => format!("{:.1}k", n as f64 / 1e3),
        100_000..1_000_000 => format!("{}k", n / 1000),
        _ => format!("{:.1}m", n as f64 / 1e6),
    }
}
pub fn time(s: u64) -> String {
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m {}s", s / 60, s % 60),
        _ => format!("{}h {}m", s / 3600, s % 3600 / 60),
    }
}
pub(crate) fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n < 2 { one } else { many })
}
fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let f = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t.clamp(0.0, 1.0)) as u8;
    Rgb(f(a.0, b.0), f(a.1, b.1), f(a.2, b.2))
}

struct Tool {
    id: String,
    name: String,
    args: Value,
    out: Option<Outcome>,
    live: String,
    since: Instant,
    took: f32,
    /// Assistant : dernière action, outils utilisés, tokens.
    sub: (String, usize, u64),
}
enum Block {
    Header,
    User(String),
    Text { md: String, first: bool },
    Thought { text: String, secs: u64 },
    Tool(Tool),
    /// Lectures et recherches à la suite, résumées en une ligne.
    Group(Vec<Tool>),
    Note(String),
    Warn(String),
    Found(String),
    Error(String),
    /// Commande et sa réponse.
    Output(String, Vec<Line>),
    End(String),
    Summary(String),
}

pub struct Choice {
    pub label: String,
    pub note: String,
    pub id: String,
}
fn choice(label: impl Into<String>, note: impl Into<String>, id: impl Into<String>) -> Choice {
    Choice { label: label.into(), note: note.into(), id: id.into() }
}
/// Les « @fichier » d'un texte.
fn cites(t: &str) -> impl Iterator<Item = &str> {
    t.split_whitespace().filter_map(|w| w.strip_prefix('@')).map(|w| w.trim_end_matches(['.', ',', ';', ':', ')', '?', '!']))
}
/// Les fichiers cités par « @ » : leur contenu pour le modèle, et une ligne chacun pour l'utilisateur.
/// `typed` : ce que l'utilisateur a écrit lui-même. Un fichier cité ailleurs, dans une skill ou par un serveur, n'est lu que si le modèle y a droit sans demander.
pub fn attach(core: &Core, text: &str, typed: &str, images: &mut Vec<String>) -> (String, Vec<String>) {
    let cwd = core.conf.lock().unwrap().cwd.clone();
    let max = (core.context.load(Relaxed) as usize).max(8192) / 2;
    let mut add = String::new();
    let mut lines = vec![];
    let (rules, mode) = (core.rules(), *core.mode.lock().unwrap());
    let own: std::collections::HashSet<&str> = cites(typed).collect();
    for w in cites(text) {
        // `@a.py#L3-8` : ces lignes seulement.
        let (name, part) = w.rsplit_once("#L").and_then(|(n, r)| {
            let (a, b) = r.split_once('-').unwrap_or((r, r));
            let (a, b): (usize, usize) = (a.parse().ok()?, b.trim_start_matches('L').parse().ok()?);
            Some((n, Some((a.max(1), b.max(a)))))
        }).unwrap_or((w, None));
        let p = conf::resolve(&cwd, name.trim_matches('"'));
        if w.is_empty() || conf::remote(&p) || rules.hidden(&p) || !p.exists() {
            continue;
        }
        if !own.contains(w) && rules.judge(mode, "Read", &crate::perm::Touch::Read(p.clone()), &cwd) != crate::perm::Verdict::Yes {
            continue;
        }
        if tools::image_kind(&p).is_some() {
            if let Ok(u) = tools::data_url(&p) {
                images.push(u);
                lines.push(format!("Image {w} jointe"));
            }
            continue;
        }
        let stop = Arc::default();
        let mut a = serde_json::json!({"file_path": p});
        if let Some((from, to)) = part {
            (a["offset"], a["limit"]) = (from.into(), (to - from + 1).into());
        }
        let o = tools::run("Read", &a, &tools::Ctx { desk: &core.desk, cwd: &cwd, stop: &stop, limit: max, hide: &|p| rules.hidden(p), vision: false, env: &[], live: &|_| () });
        if o.ok {
            add += &format!("\n\n<note>Content of {w}:\n{}</note>", crate::agent::quote(&o.text));
            lines.push(match o.show {
                Show::Read(n) => format!("Lu {w} ({})", plural(n, "ligne", "lignes")),
                _ => format!("Lu {w}"),
            });
        }
    }
    (add, lines)
}
enum Body {
    None,
    Diff(Diff, String),
    Code(String, &'static str),
    Md(String),
    Lines(Vec<Line>),
}
pub enum Kind {
    Trust,
    Permit,
    Plan,
    Question,
    Model,
    Resume,
    Rewind,
    RewindHow(usize),
    Theme,
    Config,
    Mcp,
    McpNew(String),
    McpOne(String),
    Login,
    Manner,
    Memory(String),
    Install(Box<Parcel>, bool),
    Rules,
    History,
    Plugins,
}
struct Dialog {
    kind: Kind,
    title: String,
    sub: String,
    body: Body,
    ask: String,
    list: Vec<Choice>,
    at: usize,
    marks: Option<Vec<bool>>,
    /// Réponse libre en cours de saisie.
    typing: Option<Editor>,
    /// Recherche dans une longue liste.
    filter: Option<String>,
    reply: Option<mpsc::Sender<Reply>>,
    foot: &'static str,
    /// Première ligne montrée d'un long contenu.
    scroll: std::cell::Cell<usize>,
    /// Fichier et contenu proposés, à montrer aussi dans l'éditeur.
    offer: Option<(std::path::PathBuf, String)>,
    /// Moment où elle est apparue d'elle-même : une touche déjà partie ne doit pas y répondre.
    born: Option<Instant>,
}
impl Dialog {
    fn new(kind: Kind, title: impl Into<String>, list: Vec<Choice>) -> Dialog {
        Dialog { kind, title: title.into(), sub: String::new(), body: Body::None, ask: String::new(), list, at: 0, marks: None, typing: None, filter: None, reply: None, foot: "entrée pour choisir · échap pour fermer", scroll: Default::default(), offer: None, born: None }
    }
    fn shown(&self) -> Vec<usize> {
        let f = self.filter.as_deref().unwrap_or("").to_lowercase();
        (0..self.list.len()).filter(|i| f.split_whitespace().all(|w| self.list[*i].label.to_lowercase().contains(w) || self.list[*i].note.to_lowercase().contains(w))).collect()
    }
}

/// Ce que l'hôte doit afficher.
pub struct View {
    /// Change quand tout ce qui a été donné est à oublier.
    pub epoch: u64,
    pub fixed: Vec<Line>,
    pub live: Vec<Line>,
    /// Ligne et colonne du curseur dans `live`.
    pub cursor: Option<(usize, usize)>,
}

type Later = Box<dyn FnOnce(&mut App) + Send>;
struct Menu {
    /// Début du mot complété dans la saisie.
    from: usize,
    list: Vec<(String, String)>,
    at: usize,
}

pub struct App {
    pub core: Arc<Core>,
    rx: mpsc::Receiver<Event>,
    later: (mpsc::Sender<Later>, mpsc::Receiver<Later>),
    th: Theme,
    blocks: Vec<Block>,
    sent: usize,
    epoch: u64,
    size: (usize, usize),
    pub verbose: bool,
    pub input: Editor,
    keys: Keys,
    /// Le mode vim, si l'utilisateur l'a choisi.
    vim: Option<Vim>,
    /// L'éditeur d'où l'on a été lancé.
    ide: Option<Ide>,
    /// La dictée en cours, micro ouvert.
    voice: Option<Voice>,
    /// Un brouillon mis de côté le temps d'une autre demande.
    stash: Option<String>,
    /// Texte à ouvrir dans l'éditeur de l'utilisateur, par l'hôte.
    pub outside: Option<String>,
    /// L'hôte est un terminal : un éditeur peut y prendre toute la place.
    pub terminal: bool,
    /// Demande répétée : intervalle, texte, dernière fois.
    again: Option<(Duration, String, Instant)>,
    menu: Option<Menu>,
    menu_off: String,
    dialog: Option<Dialog>,
    waiting: std::collections::VecDeque<Dialog>,
    // travail en cours
    stream: String,
    stream_open: bool,
    think: String,
    think_since: Option<Instant>,
    since: Instant,
    word: &'static str,
    tokens: u64,
    reading: Option<(u64, u64)>,
    compacting: bool,
    todos: Vec<Todo>,
    todos_off: bool,
    // divers
    files: Arc<Mutex<Vec<String>>>,
    hint: Option<(String, Instant)>,
    esc: Option<Instant>,
    ctrl_c: Option<Instant>,
    pub quit: bool,
    /// Texte à mettre dans le presse-papiers par l'hôte.
    pub clip: Option<String>,
    pub free_ok: bool,
    status: Arc<Mutex<String>>,
    tip: &'static str,
    warm: Option<u64>,
    /// Le modèle n'a encore rien dit de cette demande.
    mute: Option<Instant>,
    begun: Instant,
    /// Première demande, envoyée dès que le dossier est accepté.
    pub first: String,
}

impl App {
    pub fn new(core: Arc<Core>, rx: mpsc::Receiver<Event>, free_ok: bool) -> App {
        let conf = core.conf.lock().unwrap().clone();
        let mut input = Editor::default();
        input.load_history(&conf.cwd);
        const TIPS: [&str; 6] = ["explique-moi ce projet", "corrige les tests qui échouent", "ajoute un test pour @", "où est gérée la connexion ?", "écris un script qui renomme mes photos", "relis mes changements"];
        let mut a = App {
            rx,
            later: mpsc::channel(),
            th: theme(conf.user["theme"].as_str().unwrap_or("sombre")),
            blocks: vec![Block::Header],
            sent: 0,
            epoch: 1,
            size: (0, 0),
            verbose: conf.user["verbose"] == true,
            input,
            keys: Keys::load(),
            ide: Ide::from_env(),
            voice: None,
            vim: (conf.text("editorMode") == "vim").then(Vim::default),
            stash: None,
            outside: None,
            terminal: false,
            again: None,
            menu: None,
            menu_off: String::new(),
            dialog: None,
            waiting: Default::default(),
            stream: String::new(),
            stream_open: false,
            think: String::new(),
            think_since: None,
            since: Instant::now(),
            word: WORDS[random(WORDS.len())],
            tokens: 0,
            reading: None,
            compacting: false,
            todos: vec![],
            todos_off: false,
            files: Arc::default(),
            hint: None,
            esc: None,
            ctrl_c: None,
            quit: false,
            clip: None,
            free_ok,
            status: Arc::default(),
            tip: TIPS[random(TIPS.len())],
            warm: None,
            mute: None,
            begun: Instant::now(),
            first: String::new(),
            core,
        };
        if conf.trusted {
            a.ready();
        } else {
            let mut d = Dialog::new(Kind::Trust, "Ce dossier est-il sûr ?", vec![choice("Oui, je fais confiance à ce dossier", "", "yes"), choice("Non, quitter", "", "no")]);
            d.sub = conf.cwd.display().to_string();
            let mut l = vec![Line::of("CStudio Code pourra lire, modifier et lancer les fichiers de ce dossier, avec ton accord. Les réglages, consignes et outils qu'il contient seront pris en compte.", PLAIN), Line::new(), Line::of("Si tu ne sais pas d'où il vient, regarde d'abord ce qu'il contient.", PLAIN)];
            let asks = conf.brings();
            if !asks.is_empty() {
                let from = if conf.root == conf.cwd { String::new() } else { format!(" de {}", conf.root.display()) };
                l.extend([Line::new(), Line::of(format!("Les réglages{from} demandent :"), Style::fg(a.th.warn))]);
                l.extend(asks.iter().map(|x| Line::of(format!("  {}", exact(x).replace('\n', " ")), PLAIN)));
            }
            d.body = Body::Lines(l);
            d.foot = "entrée pour choisir · échap pour quitter";
            a.dialog = Some(d);
        }
        for p in &conf.broken {
            a.blocks.push(Block::Error(format!("{} est illisible : ses réglages et ses interdictions ne s'appliquent pas. Corrige-le.", conf::tilde(p))));
        }
        if !a.keys.wrong.is_empty() {
            a.blocks.push(Block::Warn(format!("keybindings.json : {}", a.keys.wrong.join(" · "))));
        }
        a.replay();
        for t in crate::plan::news(&conf.cwd) {
            a.blocks.push(Block::Note(t));
        }
        a
    }
    /// Une fois le dossier accepté : skills, serveurs, liste des fichiers.
    fn ready(&mut self) {
        self.core.reload();
        self.list_files();
        self.ask_servers();
        self.refresh_status();
        // Le modèle et son contexte sont connus avant la première question.
        let (c, tx) = (self.core.clone(), self.later.0.clone());
        std::thread::spawn(move || {
            let r = c.meet().map(|_| c.warm());
            let _ = tx.send(Box::new(move |a: &mut App| {
                if let Err(e) = r {
                    a.blocks.push(Block::Error(e));
                }
                a.redo();
            }));
        });
    }
    fn list_files(&self) {
        let (f, cwd) = (self.files.clone(), self.core.conf.lock().unwrap().cwd.clone());
        std::thread::spawn(move || {
            let l = tools::files(&cwd, 30_000, &std::sync::atomic::AtomicBool::new(false));
            *f.lock().unwrap() = l.iter().map(|p| short(p, &cwd)).collect();
        });
    }
    fn ask_servers(&mut self) {
        let l: Vec<_> = self.core.mcp.servers.lock().unwrap().iter().filter(|s| s.state() == crate::mcp::State::Waiting).cloned().collect();
        for s in l {
            let mut d = Dialog::new(Kind::McpNew(s.name.clone()), "Nouveau serveur MCP dans ce projet", vec![choice("Oui, l'utiliser dans ce projet", "", "yes"), choice("Non", "", "no")]);
            d.sub = s.name.clone();
            let c = &s.conf;
            let what = crate::skills::server_line(c);
            d.body = Body::Code(exact(&what), "bash");
            d.ask = "Ce programme choisi par le projet tournera sur ton ordinateur. L'accepter ?".into();
            self.open(d);
        }
    }
    /// Remet à l'écran une discussion reprise.
    fn replay(&mut self) {
        let msgs = self.core.session.lock().unwrap().messages.clone();
        for m in &msgs {
            let t = crate::session::text(m);
            match m["role"].as_str() {
                Some("user") => {
                    let t = m["_show"].as_str().map_or(t, str::to_owned);
                    if !t.is_empty() {
                        self.blocks.push(Block::User(t));
                    }
                }
                Some("assistant") => {
                    if !t.trim().is_empty() {
                        self.blocks.push(Block::Text { md: t, first: true });
                    }
                    for c in m["tool_calls"].as_array().into_iter().flatten() {
                        let args = c["function"]["arguments"].as_str().and_then(|a| serde_json::from_str(a).ok()).unwrap_or_default();
                        self.begin_tool(c["id"].as_str().unwrap_or("").into(), c["function"]["name"].as_str().unwrap_or("").into(), args);
                    }
                }
                Some("tool") => {
                    let show = match m["name"].as_str() {
                        Some("Read") => Show::Read(t.lines().count()),
                        Some("Bash" | "PowerShell") => Show::Shell(0),
                        Some("Glob" | "Grep") => Show::Found(t.lines().count(), "lignes"),
                        _ => Show::Plain,
                    };
                    self.end_tool(m["tool_call_id"].as_str().unwrap_or(""), Outcome { ok: m["_ok"] != false, text: t, show, image: None });
                }
                _ => {}
            }
        }
    }
    fn redo(&mut self) {
        self.epoch += 1;
        self.sent = 0;
    }
    pub fn paste_error(&mut self, t: &str) {
        self.say_hint(t);
        self.redo();
    }
    fn say_hint(&mut self, t: &str) {
        self.hint = Some((t.into(), Instant::now()));
    }
    fn open(&mut self, d: Dialog) {
        self.waiting.push_back(d);
        if self.dialog.is_none() {
            self.close();
        }
    }
    fn close(&mut self) {
        self.dialog = self.waiting.pop_front();
        if let Some(d) = &mut self.dialog
            && matches!(d.kind, Kind::Permit | Kind::Plan | Kind::Question | Kind::McpNew(_) | Kind::Install(..))
        {
            d.born = Some(Instant::now());
        }
    }
    pub fn busy(&self) -> bool {
        self.core.is_busy()
    }
    /// Une question attend l'utilisateur.
    pub fn asks(&self) -> bool {
        self.dialog.as_ref().is_some_and(|d| d.reply.is_some())
    }
    /// Une liste numérotée est ouverte.
    pub fn choosing(&self) -> bool {
        self.dialog.as_ref().is_some_and(|d| d.filter.is_none() && d.typing.is_none())
    }
    /// Suit le fond clair ou sombre de la fenêtre, sauf si l'utilisateur a choisi ses couleurs.
    pub fn shade(&mut self, light: bool) {
        let name = if light { "clair" } else { "sombre" };
        if self.th.name != name && self.core.conf.lock().unwrap().user["theme"].is_null() {
            self.th = theme(name);
            self.redo();
        }
    }
    /// Délai conseillé avant la prochaine image.
    pub fn pace(&self) -> Duration {
        Duration::from_millis(if self.busy() { 60 } else if self.hint.is_some() { 200 } else { 400 })
    }

    // ------------------------------------------------------------ évènements

    fn begin_tool(&mut self, id: String, name: String, args: Value) {
        let quiet = matches!(name.as_str(), "Read" | "Glob" | "Grep" | "ToolSearch");
        let t = Tool { id, name, args, out: None, live: String::new(), since: Instant::now(), took: 0.0, sub: Default::default() };
        if !quiet {
            self.blocks.push(Block::Tool(t));
        } else if let Some(Block::Group(g)) = self.blocks[self.sent..].last_mut() {
            g.push(t);
        } else {
            self.blocks.push(Block::Group(vec![t]));
        }
    }
    fn tool(&mut self, id: &str) -> Option<&mut Tool> {
        self.blocks.iter_mut().rev().take(40).find_map(|b| match b {
            Block::Tool(t) if t.id == id && t.out.is_none() => Some(t),
            Block::Group(g) => g.iter_mut().find(|t| t.id == id && t.out.is_none()),
            _ => None,
        })
    }
    fn end_tool(&mut self, id: &str, out: Outcome) {
        if let Some(t) = self.tool(id) {
            t.took = t.since.elapsed().as_secs_f32();
            t.out = Some(out);
        }
    }
    fn end_thought(&mut self) {
        if let Some(t) = self.think_since.take() {
            let text = std::mem::take(&mut self.think);
            if !text.trim().is_empty() {
                self.blocks.push(Block::Thought { text, secs: t.elapsed().as_secs() });
            }
        }
    }
    fn end_text(&mut self) {
        let t = std::mem::take(&mut self.stream);
        if !t.trim().is_empty() {
            self.blocks.push(Block::Text { md: t, first: !self.stream_open });
        }
        self.stream_open = false;
    }
    /// Reçoit ce qui s'est passé depuis la dernière image. Vrai s'il faut redessiner.
    pub fn tick(&mut self) -> bool {
        let w = self.core.warmth();
        if !self.terminal && let Some(t) = self.outside.take() {
            self.open_editor(t);
        }
        let mut any = self.busy() || std::mem::replace(&mut self.warm, w) != w;
        if !self.first.is_empty() && self.dialog.is_none() {
            let t = std::mem::take(&mut self.first);
            self.input.set(&t);
            self.submit();
        }
        // Une demande répétée attend que tout soit calme.
        let due = self.again.as_ref().is_some_and(|l| l.2.elapsed() >= l.0) && !self.busy() && self.dialog.is_none() && self.input.text.is_empty();
        if due && let Some(l) = &mut self.again {
            l.2 = Instant::now();
            let t = l.1.clone();
            if t.starts_with('/') { self.command(&t) } else { self.send(t.clone(), t, vec![]) }
            any = true;
        }
        while let Ok(f) = self.later.1.try_recv() {
            f(self);
            any = true;
        }
        while let Ok(e) = self.rx.try_recv() {
            any = true;
            self.event(e);
        }
        any |= self.listen();
        if let Some(i) = &mut self.ide {
            i.show(self.dialog.as_ref().and_then(|d| d.offer.as_ref()));
            any |= i.tick();
        }
        if self.hint.as_ref().is_some_and(|h| h.1.elapsed() > Duration::from_secs(4)) {
            self.hint = None;
            any = true;
        }
        any
    }
    /// Ouvre ou ferme le micro.
    pub(super) fn dictate(&mut self) {
        if self.voice.take().is_some() {
            return self.say_hint("Micro fermé");
        }
        let lang = self.core.conf.lock().unwrap().text("voiceLanguage");
        match Voice::start(if lang.is_empty() { "auto" } else { &lang }) {
            Ok(v) => self.voice = Some(v),
            Err(e) => self.blocks.push(Block::Error(e)),
        }
    }
    /// Ce que la dictée vient d'apporter : le texte va dans la saisie, l'utilisateur le relit et l'envoie.
    fn listen(&mut self) -> bool {
        let mut any = false;
        while let Some(h) = self.voice.as_mut().and_then(Voice::next) {
            any = true;
            match h {
                Heard::Text(t) if !t.is_empty() => {
                    let glued = self.input.text[..self.input.at].chars().next_back().is_some_and(|c| !c.is_whitespace());
                    self.input.insert(&if glued { format!(" {t}") } else { t });
                }
                Heard::Over(e) => {
                    self.voice = None;
                    if let Some(e) = e {
                        self.blocks.push(Block::Error(e));
                    }
                }
                _ => {}
            }
        }
        any
    }
    fn event(&mut self, e: Event) {
        self.mute = matches!(e, Event::Begin).then(Instant::now);
        match e {
            Event::Begin => self.reading = None,
            Event::Read(a, b) => self.reading = (a < b).then_some((a, b)),
            Event::Think(t) => {
                self.reading = None;
                self.think_since.get_or_insert_with(Instant::now);
                self.think += &t;
            }
            Event::Text(t) => {
                self.reading = None;
                self.end_thought();
                self.stream += &t;
                if !self.stream_open {
                    self.stream = self.stream.trim_start().to_owned();
                }
                let n = markdown::settled(&self.stream);
                if n > 0 {
                    let rest = self.stream.split_off(n);
                    let md = std::mem::replace(&mut self.stream, rest);
                    if !md.trim().is_empty() {
                        self.blocks.push(Block::Text { md, first: !self.stream_open });
                        self.stream_open = true;
                    }
                }
            }
            Event::Said => {
                self.end_thought();
                self.end_text();
            }
            Event::Count(n) => {
                self.reading = None;
                self.tokens = n;
            }
            Event::Call { id, name, args } => {
                self.end_thought();
                self.end_text();
                // La liste des étapes s'affiche en bas, pas dans le fil.
                if !matches!(name.as_str(), "TodoWrite" | "ExitPlanMode" | "AskUserQuestion") {
                    self.begin_tool(id, name, args);
                }
            }
            Event::Args { id, args } => {
                if let Some(t) = self.tool(&id) {
                    t.args = args;
                }
            }
            Event::Live { id, text } => {
                if let Some(t) = self.tool(&id) {
                    t.live = text;
                }
            }
            Event::Sub { id, line, tools, tokens } => {
                if let Some(t) = self.tool(&id) {
                    t.sub = (if line.is_empty() { std::mem::take(&mut t.sub.0) } else { line }, tools, tokens);
                }
            }
            Event::Done { id, out } => self.end_tool(&id, out),
            Event::Todo(l) => self.todos = l,
            Event::Taken(t) => self.blocks.push(Block::User(t)),
            Event::Note(t) => self.blocks.push(Block::Note(t)),
            Event::Found(t) => self.blocks.push(Block::Found(t)),
            Event::Warn(t) => self.blocks.push(Block::Warn(t)),
            Event::Mode(_) => {}
            Event::Compacting => self.compacting = true,
            Event::Compacted(t) => {
                self.compacting = false;
                self.blocks.push(Block::Summary(t));
            }
            Event::Mcp => {
                self.core.forget_head();
                if !self.busy() && self.core.context.load(Relaxed) > 0 {
                    self.core.warm();
                }
            }
            Event::Ask { ask, reply } => self.asked(ask, reply),
            Event::End { secs, stopped, error } => {
                self.end_thought();
                self.end_text();
                self.compacting = false;
                self.reading = None;
                // Ce qui n'a pas répondu ne répondra plus.
                for b in &mut self.blocks[self.sent..] {
                    let l: &mut [Tool] = match b {
                        Block::Tool(t) => std::slice::from_mut(t),
                        Block::Group(g) => g,
                        _ => continue,
                    };
                    for t in l.iter_mut().filter(|t| t.out.is_none()) {
                        t.out = Some(Outcome::err("Interrompu"));
                    }
                }
                self.dialog.take_if(|d| d.reply.is_some());
                self.waiting.retain(|d| d.reply.is_none());
                if self.dialog.is_none() {
                    self.close();
                }
                if stopped {
                    self.blocks.push(Block::Error("Interrompu. Que faire à la place ?".into()));
                } else if let Some(e) = error {
                    self.blocks.push(Block::Error(e));
                } else if secs >= 1.0 {
                    let now = now_text();
                    self.blocks.push(Block::End(format!("{} en {}{now}", DONE[random(DONE.len())], time(secs as u64))));
                }
                if self.todos.iter().all(|t| t.state == 2) {
                    self.todos.clear();
                }
                self.list_files();
                self.refresh_status();
                self.core.mcp.servers.lock().unwrap().iter().for_each(drop);
            }
        }
    }
    fn asked(&mut self, ask: Ask, reply: mpsc::Sender<Reply>) {
        let cwd = self.core.cwd.lock().unwrap().clone();
        let mut d = match ask {
            Ask::Permit { tool, args, rule, diff, who } => {
                // Montré tel qu'il sera lancé, caractères invisibles compris.
                let t = |k: &str| exact(args[k].as_str().unwrap_or(""));
                let at = conf::resolve(&cwd, args[if tool == "NotebookEdit" { "notebook_path" } else { "file_path" }].as_str().unwrap_or(""));
                let file = exact(&short(&at, &cwd));
                let (title_, sub, body, ask) = match tool.as_str() {
                    "Edit" | "NotebookEdit" => ("Modifier un fichier", file.clone(), diff.map_or(Body::None, |d| Body::Diff(d, file.clone())), format!("Faire cette modification dans {file} ?")),
                    "Write" => {
                        let new = conf::remote(&at) || !at.exists();
                        (if new { "Créer un fichier" } else { "Remplacer un fichier" }, file.clone(), diff.map_or(Body::None, |d| Body::Diff(d, file.clone())), format!("{} {file} ?", if new { "Créer" } else { "Remplacer" }))
                    }
                    "Bash" | "PowerShell" => ("Lancer une commande", t("description"), Body::Code(t("command"), "bash"), "Lancer cette commande ?".into()),
                    "WebFetch" => ("Lire une page web", String::new(), Body::Code(t("url"), ""), format!("Autoriser {} ?", crate::perm::host(&t("url")))),
                    "WebSearch" => ("Chercher sur Internet", String::new(), Body::Code(t("query"), ""), "Envoyer cette recherche à DuckDuckGo ?".into()),
                    "Read" | "Glob" | "Grep" => ("Lire hors du projet", conf::tilde(&conf::resolve(&cwd, &t(if tool == "Read" { "file_path" } else { "path" }))), Body::None, "Autoriser cette lecture ?".into()),
                    n => ("Utiliser un outil externe", n.to_owned(), Body::Code(exact(&serde_json::to_string_pretty(&args).unwrap_or_default()), "json"), "Lancer cet outil ?".into()),
                };
                let mut l = vec![choice("Oui", "", "yes")];
                if let Some(r) = &rule {
                    let what = match r.as_str() {
                        "edits" => "Oui, et accepter toutes les modifications de cette session (shift+tab)".into(),
                        r if r.starts_with("Read(") => format!("Oui, et ne plus demander pour {}", r[5..].trim_end_matches(')').trim_end_matches("/**")),
                        r => format!("Oui, et ne plus demander pour {} dans ce projet", r.split_once('(').map_or(r, |x| x.1.trim_end_matches(')'))),
                    };
                    l.push(choice(what, "", "always"));
                }
                l.push(choice("Non, et dire quoi faire à la place (échap)", "", "no"));
                let mut d = Dialog::new(Kind::Permit, if who.is_empty() { title_.to_owned() } else { format!("{title_} · assistant {who}") }, l);
                if self.ide.is_some() && !conf::remote(&at) {
                    let old = || tools::text_of(&at).unwrap_or_default();
                    let new = match tool.as_str() {
                        "Edit" => tools::edited(&if at.is_file() { old() } else { String::new() }, &args).ok(),
                        "Write" => args["content"].as_str().map(str::to_owned),
                        _ => None,
                    };
                    d.offer = new.map(|n| (at.clone(), n));
                }
                (d.sub, d.body, d.ask) = (sub, body, ask);
                d.foot = "échap pour refuser · tab pour ajouter une précision";
                d
            }
            Ask::Plan(p) => {
                let mut d = Dialog::new(Kind::Plan, "Le plan est prêt", vec![choice("Oui, et accepter les modifications sans demander", "", "always"), choice("Oui, en validant chaque modification", "", "yes"), choice("Non, continuer à préparer", "", "no")]);
                d.body = Body::Md(p);
                d.ask = "Commencer ?".into();
                d.foot = "échap pour rester en mode plan · tab pour demander un changement";
                d
            }
            Ask::Question { text, options, multiple } => {
                let n = options.len() + 1;
                let mut l: Vec<Choice> = options.into_iter().map(|o| choice(clean(&o), "", "option")).collect();
                l.push(choice("Autre réponse…", "", "other"));
                let mut d = Dialog::new(Kind::Question, clean(&text), l);
                if multiple {
                    d.marks = Some(vec![false; n]);
                    d.foot = "espace pour cocher · entrée pour valider · échap pour annuler";
                }
                d
            }
        };
        d.reply = Some(reply);
        self.open(d);
    }
    fn refresh_status(&self) {
        let conf = self.core.conf.lock().unwrap().clone();
        let v = conf.get("statusLine");
        let Some(cmd) = v["command"].as_str().or(v.as_str()).map(str::to_owned) else { return };
        let used = self.core.used.load(Relaxed);
        let ctx = self.core.context.load(Relaxed).max(1);
        let model = self.core.model.lock().unwrap().clone();
        let now = self.core.cwd.lock().unwrap().clone();
        let id = self.core.session.lock().unwrap().id.clone();
        let data = serde_json::json!({"cwd": conf.cwd, "model": {"id": model, "display_name": model}, "workspace": {"current_dir": now, "project_dir": conf.root}, "context_window": {"used_percentage": used * 100 / ctx, "context_window_size": ctx}, "session_id": id});
        let s = self.status.clone();
        std::thread::spawn(move || {
            if let Ok((0, out, _)) = tools::quick(&cmd, &conf.cwd, &[], &data.to_string(), Duration::from_secs(5), &std::sync::atomic::AtomicBool::new(false)) {
                *s.lock().unwrap() = clean(out.lines().next().unwrap_or(""));
            }
        });
    }

    // ------------------------------------------------------------ clavier

    pub fn paste(&mut self, t: &str) {
        let one = t.trim().trim_matches('"');
        let field = match &mut self.dialog {
            Some(d) => match (&mut d.typing, &mut d.filter) {
                (Some(e), _) => e,
                (_, Some(f)) => {
                    f.extend(t.chars().filter(|c| !c.is_control()));
                    d.at = 0;
                    return;
                }
                _ => return,
            },
            None => &mut self.input,
        };
        // Un fichier image déposé dans la fenêtre arrive comme un chemin.
        if !one.contains('\n') && tools::image_kind(std::path::Path::new(one)).is_some() && std::path::Path::new(one).is_file() {
            match tools::data_url(std::path::Path::new(one)) {
                Ok(u) => return self.input.picture(u),
                Err(e) => return self.say_hint(&e),
            }
        }
        field.paste(t);
        self.complete();
    }
    pub fn picture(&mut self, url: String) {
        self.input.picture(url);
    }
    pub fn key(&mut self, p: Press) {
        if !matches!(p.key, Key::Esc) {
            self.esc = None;
        }
        if p.ctrl && !p.alt && p.key == Key::Char('c') {
            return self.stop_or_quit();
        }
        self.ctrl_c = None;
        if p.key == Key::Esc && self.voice.take().is_some() {
            return self.say_hint("Micro fermé");
        }
        if self.dialog.is_some() {
            if p.ctrl != p.alt
                && let Hit::Do(a) = self.keys.hit(p)
                && a.starts_with("app:")
            {
                self.act(&a, p);
                return;
            }
            return self.dialog_key(p);
        }
        if let Some(m) = &mut self.menu {
            let n = m.list.len();
            match p.key {
                Key::Up => {
                    m.at = (m.at + n - 1) % n;
                    return;
                }
                Key::Down => {
                    m.at = (m.at + 1) % n;
                    return;
                }
                Key::Tab => return self.take_menu(false),
                Key::Enter if !p.shift && !p.alt => return self.take_menu(true),
                Key::Esc => {
                    self.menu_off = self.input.text.clone();
                    self.menu = None;
                    return;
                }
                _ => {}
            }
        }
        // Vide et au travail : Échap interrompt, même en mode vim.
        if self.vim.is_some() && !(p.key == Key::Esc && self.input.text.is_empty() && self.busy()) && self.vim_key(p) {
            return;
        }
        match self.keys.hit(p) {
            Hit::Wait => return self.say_hint("ctrl+x…"),
            Hit::Do(a) if a.is_empty() => {
                self.input.press(p);
                return self.complete();
            }
            Hit::Do(a) if self.act(&a, p) => return,
            _ => {}
        }
        match p.key {
            Key::Esc => {
                let again = self.esc.replace(Instant::now()).is_some_and(|t| t.elapsed() < Duration::from_millis(900));
                if self.busy() {
                    // Un message en attente revient d'abord dans la saisie.
                    let back = self.core.queue.lock().unwrap().pop_back();
                    if let Some(i) = back {
                        self.input.set(&i.show.unwrap_or(i.text));
                    } else {
                        self.core.interrupt();
                    }
                    self.esc = None;
                } else if again {
                    self.esc = None;
                    if self.input.text.is_empty() { self.command("/rewind") } else { self.input.clear() }
                } else if !self.input.text.is_empty() {
                    self.say_hint("Échap encore pour effacer");
                }
            }
            Key::Enter => {}
            Key::Char('d') if p.ctrl && !p.alt && self.input.text.is_empty() => self.quit = true,
            Key::Char('?') if self.input.text.is_empty() && !p.ctrl => {
                self.command("/shortcuts");
            }
            _ => {
                self.input.press(p);
                self.complete();
            }
        }
    }
    /// Fait une action de la table des raccourcis. Faux si elle n'a pas de sens ici : la touche garde alors son rôle.
    pub(crate) fn act(&mut self, a: &str, p: Press) -> bool {
        match a {
            "app:toggleTranscript" => {
                self.verbose = !self.verbose;
                self.redo();
            }
            "app:toggleTodos" => self.todos_off = !self.todos_off,
            "app:redraw" => self.redo(),
            "history:search" => {
                let l = self.input.history.iter().rev().map(|h| choice(h.replace('\n', " "), "", h)).collect();
                let mut d = Dialog::new(Kind::History, "Chercher dans l'historique", l);
                d.filter = Some(String::new());
                self.open(d);
            }
            "history:previous" | "history:next" => {
                self.input.press(Press::of(if a.ends_with("next") { Key::Down } else { Key::Up }));
                self.complete();
            }
            "chat:externalEditor" => self.outside = Some(self.input.full()),
            "chat:stash" => match (self.input.text.is_empty(), self.stash.take()) {
                (true, Some(t)) => self.input.set(&t),
                (true, None) => self.say_hint("Rien à mettre de côté"),
                _ => {
                    self.stash = Some(self.input.full());
                    self.input.clear();
                    self.say_hint("Brouillon mis de côté, il reviendra après l'envoi");
                }
            },
            // Sans commande en cours, cette touche recule d'un caractère.
            "task:background" => {
                if !self.core.desk.front.load(Relaxed) {
                    return false;
                }
                self.core.desk.aside.store(true, Relaxed);
            }
            "chat:killAgents" => self.core.interrupt(),
            "chat:newline" => self.input.insert("\n"),
            "chat:submit" if self.input.text[..self.input.at].ends_with('\\') => {
                self.input.press(Press::of(Key::Back));
                self.input.insert("\n");
            }
            "chat:submit" => self.submit(),
            "chat:cycleMode" => self.next_mode(),
            "chat:modelPicker" => self.command("/model"),
            "chat:imagePaste" => self.pasted_image(),
            "voice:toggle" | "voice:pushToTalk" => self.dictate(),
            "chat:thinkingToggle" | "chat:thinkingUp" | "chat:thinkingDown" => {
                let mut t = self.core.think.lock().unwrap();
                *t = match (a, *t) {
                    ("chat:thinkingUp", Think::Off) | ("chat:thinkingToggle", Think::Off) => Think::Auto,
                    ("chat:thinkingUp", _) | ("chat:thinkingToggle", Think::Auto) => Think::On,
                    ("chat:thinkingDown", Think::On) => Think::Auto,
                    _ => Think::Off,
                };
                let m = match *t {
                    Think::Auto => "Réflexion au début de chaque demande",
                    Think::On => "Réflexion avant chaque action",
                    Think::Off => "Sans réflexion",
                };
                drop(t);
                self.say_hint(m);
            }
            a => match a.strip_prefix("command:") {
                Some(c) => self.command(&format!("/{}", c.trim_start_matches('/'))),
                None => return self.input.press(p),
            },
        }
        true
    }
    fn vim_key(&mut self, p: Press) -> bool {
        let Some(v) = &mut self.vim else { return false };
        if v.state == V::Normal && v.idle() && p.ctrl == p.alt {
            match p.key {
                // Au bord du texte, on passe aux messages précédents ou suivants.
                Key::Char(c @ ('j' | 'k')) if !self.input.has_line(c == 'k') => {
                    self.input.press(Press::of(if c == 'k' { Key::Up } else { Key::Down }));
                    return true;
                }
                Key::Char('/') => return self.act("history:search", p),
                Key::Char('?') => {
                    self.command("/shortcuts");
                    return true;
                }
                _ => {}
            }
        }
        let done = v.press(&mut self.input, p);
        if done {
            self.menu = None;
        }
        done
    }
    /// L'image du presse-papiers, quand l'hôte ne sait pas la donner lui-même.
    fn pasted_image(&mut self) {
        self.aside("Lecture du presse-papiers…", || {
            let d = crate::skills::Temp::new().map_err(|e| e.to_string())?;
            let f = d.0.join("image.png");
            let path = f.to_string_lossy().into_owned();
            let (cmd, args): (&str, Vec<String>) = if cfg!(windows) {
                ("powershell.exe", vec!["-NoProfile".into(), "-STA".into(), "-Command".into(), format!("Add-Type -AssemblyName System.Windows.Forms,System.Drawing; $i = [System.Windows.Forms.Clipboard]::GetImage(); if ($i) {{ $i.Save('{}', [System.Drawing.Imaging.ImageFormat]::Png) }}", path.replace('\'', "''"))])
            } else if cfg!(target_os = "macos") {
                ("osascript", vec!["-e".into(), "on run a\nset d to the clipboard as «class PNGf»\nset f to open for access POSIX file (item 1 of a) with write permission\nwrite d to f\nclose access f\nend run".into(), path])
            } else {
                ("sh", vec!["-c".into(), "wl-paste -t image/png > \"$0\" 2>/dev/null || xclip -selection clipboard -t image/png -o > \"$0\"".into(), path])
            };
            let mut c = std::process::Command::new(cmd);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                c.creation_flags(0x0800_0000);
            }
            let _ = c.args(args).stdin(std::process::Stdio::null()).output();
            if f.metadata().is_ok_and(|m| m.len() > 0) { tools::data_url(&f) } else { Err("Pas d'image dans le presse-papiers".into()) }
        }, |a, r| match r {
            Ok(u) => a.input.picture(u),
            Err(e) => a.say_hint(&e),
        });
    }
    /// Ouvre `t` dans l'éditeur de texte du système, et reprend ce qui y est enregistré. Rien ne se fige pendant ce temps.
    pub fn open_editor(&mut self, t: String) {
        self.aside("Enregistre et ferme l'éditeur pour reprendre ton texte ici", move || -> Result<Option<String>, String> {
            let d = crate::skills::Temp::new().map_err(|e| e.to_string())?;
            let f = d.0.join("demande.txt");
            std::fs::write(&f, &t).map_err(|e| e.to_string())?;
            let when = |f: &std::path::Path| f.metadata().and_then(|m| m.modified()).ok();
            let was = when(&f);
            let (cmd, args): (&str, &[&str]) = if cfg!(windows) { ("notepad.exe", &[]) } else if cfg!(target_os = "macos") { ("open", &["-W", "-n", "-t"]) } else { ("xdg-open", &[]) };
            let (since, mut end) = (Instant::now(), None);
            let mut c = std::process::Command::new(cmd).args(args).arg(&f).spawn().map_err(|e| format!("{cmd} : {e}"))?;
            loop {
                std::thread::sleep(Duration::from_millis(200));
                let changed = when(&f) != was;
                if end.is_none() && c.try_wait().map_err(|e| e.to_string())?.is_some() {
                    end = Some(since.elapsed());
                }
                // Le Bloc-notes récent rend la main aussitôt : c'est alors l'enregistrement qui compte.
                if end.is_some_and(|e| changed || e > Duration::from_secs(3) || since.elapsed() > Duration::from_secs(3600)) {
                    let new = std::fs::read(&f).map_err(|e| e.to_string())?;
                    return Ok(changed.then(|| String::from_utf8_lossy(&new).trim_start_matches('\u{feff}').replace("\r\n", "\n").trim_end().to_owned()));
                }
            }
        }, |a, r| match r {
            Ok(Some(t)) => a.input.set(&t),
            Ok(None) => {}
            Err(e) => a.say_hint(&e),
        });
    }
    fn stop_or_quit(&mut self) {
        if self.ctrl_c.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
            self.quit = true;
            return;
        }
        if self.busy() {
            self.core.interrupt();
        } else if self.dialog.is_some() {
            self.dialog_key(Press::of(Key::Esc));
        } else if !self.input.text.is_empty() {
            self.input.clear();
            self.menu = None;
        }
        self.ctrl_c = Some(Instant::now());
        self.say_hint("Ctrl+C encore pour quitter");
    }
    fn next_mode(&mut self) {
        let auto = !self.core.conf.lock().unwrap().closed(Mode::Auto);
        let mut m = self.core.mode.lock().unwrap();
        *m = match *m {
            Mode::Normal => Mode::Edits,
            Mode::Edits => Mode::Plan,
            Mode::Plan if auto => Mode::Auto,
            Mode::Plan | Mode::Auto if self.free_ok => Mode::Free,
            _ => Mode::Normal,
        };
    }
    fn submit(&mut self) {
        let t = self.input.full();
        let (show, images) = (self.input.text.trim().to_owned(), self.input.images.clone());
        if show.is_empty() {
            return;
        }
        self.voice = None; // envoyé : le micro n'a plus à écouter
        let cwd = self.core.conf.lock().unwrap().cwd.clone();
        self.input.remember(&t, &cwd);
        self.input.clear();
        if let Some(v) = &mut self.vim {
            v.reset();
        }
        if let Some(t) = self.stash.take() {
            self.input.set(&t);
        }
        self.menu = None;
        if show == "?" {
            return self.command("/shortcuts");
        }
        if let Some(c) = show.strip_prefix('!').map(str::trim).filter(|c| !c.is_empty()) {
            if self.busy() {
                self.input.set(&show);
                return self.say_hint("Une commande « ! » attend la fin du travail en cours");
            }
            self.start();
            return self.core.shell(c.into());
        }
        if let Some(n) = show.strip_prefix('#').map(str::trim).filter(|n| !n.is_empty() && !show.starts_with("##")) {
            return self.memory(n);
        }
        // « /usr/bin existe ? » n'est pas une commande.
        if t.starts_with('/') && !t[1..].split_whitespace().next().unwrap_or("/").contains('/') {
            return self.command(&t);
        }
        self.send(t, show, images);
    }
    fn start(&mut self) {
        self.since = Instant::now();
        self.word = WORDS[random(WORDS.len())];
        self.tokens = 0;
        self.todos.retain(|_| false);
    }
    /// Envoie une demande, avec le contenu des fichiers cités par @.
    fn send(&mut self, text: String, show: String, mut images: Vec<String>) {
        let cwd = self.core.conf.lock().unwrap().cwd.clone();
        let (mut add, mut lines) = attach(&self.core, &text, &show, &mut images);
        if let Some(l) = self.seen_in_editor()
            && !show.starts_with('/')
        {
            add += &format!("\n\n<note>{}</note>", crate::ide::note(l, &cwd));
            if !l.text.trim().is_empty() {
                lines.push(format!("{} de {}", plural((l.lines.1 - l.lines.0.min(l.lines.1) + 1) as usize, "ligne sélectionnée", "lignes sélectionnées"), short(&l.file, &cwd)));
            }
        }
        let busy = self.busy();
        if !busy {
            self.blocks.push(Block::User(show.clone()));
            if !lines.is_empty() {
                self.blocks.push(Block::Output(String::new(), lines.into_iter().map(|l| Line::of(l, PLAIN)).collect()));
            }
            self.start();
        }
        self.core.say(Input { text: text + &add, typed: show.clone(), show: Some(show), images });
    }

    /// Le fichier ouvert dans l'éditeur, si le modèle a le droit de le lire.
    fn seen_in_editor(&self) -> Option<&crate::ide::Look> {
        let l = self.ide.as_ref()?.look.as_ref()?;
        (!self.core.rules().hidden(&l.file)).then_some(l)
    }
    fn complete(&mut self) {
        self.menu = None;
        let t = &self.input.text[..self.input.at];
        if self.input.text == self.menu_off && !t.is_empty() {
            return;
        }
        if let Some(q) = self.input.text.strip_prefix('/').filter(|q| !q.contains([' ', '\n', '/'])) {
            let q = q.to_lowercase();
            let mut l: Vec<(usize, String, String)> = self.commands().into_iter().chain(self.aliases(&q)).filter_map(|(n, w)| { let r = rank(&n, &q)?; Some((if n == "model" && !q.is_empty() && q.len() < 4 { 0 } else { r }, format!("/{n}"), w)) }).collect();
            l.sort_by_key(|x| x.0);
            near(&mut l);
            let list: Vec<_> = l.into_iter().map(|x| (x.1, x.2)).collect();
            self.menu = (!list.is_empty()).then_some(Menu { from: 0, list, at: 0 });
            return;
        }
        let from = t.rfind(char::is_whitespace).map_or(0, |i| i + t[i..].chars().next().map_or(1, char::len_utf8));
        if let Some(q) = t[from..].strip_prefix('@') {
            let q = q.to_lowercase().replace('\\', "/");
            let f = self.files.lock().unwrap();
            let mut l: Vec<(usize, &String)> = f.iter().filter_map(|p| Some((rank(p, &q)?, p))).collect();
            l.sort();
            near(&mut l);
            let mut list: Vec<_> = l.into_iter().take(30).map(|x| (format!("@{}", x.1), String::new())).collect();
            drop(f);
            // Ressources des serveurs et assistants : après les fichiers, sauf si l'on a commencé à les nommer.
            let mut more: Vec<(usize, (String, String))> = self.core.mcp.resources().into_iter().filter_map(|(s, uri, name)| { let n = format!("{s}:{uri}"); Some((rank(&n, &q).or(rank(&name, &q))?, (format!("@{n}"), name))) }).collect();
            more.extend(self.core.lib.lock().unwrap().helpers.iter().filter_map(|h| { let n = format!("agent-{}", h.name); Some((rank(&n, &q)?, (format!("@{n}"), h.what.lines().next().unwrap_or("").to_owned()))) }));
            more.sort();
            let at = if more.first().is_some_and(|m| m.0 == 0) && !q.is_empty() { 0 } else { list.len().min(6) };
            list.splice(at..at, more.into_iter().take(12).map(|m| m.1));
            self.menu = (!list.is_empty()).then_some(Menu { from, list, at: 0 });
        }
    }
    fn take_menu(&mut self, go: bool) {
        let Some(m) = self.menu.take() else { return };
        let pick = m.list[m.at].0.clone();
        let slash = pick.starts_with('/');
        if slash && go && !self.wants_more(&pick) {
            self.input.set(&pick);
            return self.submit();
        }
        let end = self.input.at;
        self.input.text.replace_range(m.from..end, &format!("{pick} "));
        self.input.at = m.from + pick.len() + 1;
        self.menu_off.clear();
    }

    fn dialog_key(&mut self, p: Press) {
        let Some(d) = &mut self.dialog else { return };
        if d.born.is_some_and(|t| t.elapsed() < Duration::from_millis(400)) {
            return;
        }
        if let Some(e) = &mut d.typing {
            match p.key {
                Key::Enter if !p.shift && !p.alt => {
                    let t = e.full().trim().to_owned();
                    return self.answer(if t.is_empty() { None } else { Some(t) });
                }
                Key::Esc => d.typing = None,
                _ => {
                    e.press(p);
                }
            }
            return;
        }
        let shown = d.shown();
        let n = shown.len().max(1);
        match p.key {
            Key::Up => d.at = (d.at + n - 1) % n,
            Key::Down => d.at = (d.at + 1) % n,
            // Sans longue liste, ces touches font défiler ce qu'il faut approuver.
            Key::PageUp if n < 9 => d.scroll.set(d.scroll.get().saturating_sub(8)),
            Key::PageDown if n < 9 => d.scroll.set(d.scroll.get() + 8),
            Key::PageUp => d.at = d.at.saturating_sub(8),
            Key::PageDown => d.at = (d.at + 8).min(n - 1),
            Key::Tab if matches!(d.kind, Kind::Permit | Kind::Plan) => {
                d.at = d.list.len() - 1;
                d.typing = Some(Editor::default());
            }
            Key::BackTab if matches!(d.kind, Kind::Permit) && d.list.iter().any(|c| c.id == "always") => {
                d.at = 1;
                self.answer(None);
            }
            Key::Char(' ') if d.marks.is_some() => {
                let at = d.at;
                if let Some(m) = d.marks.as_mut().and_then(|m| m.get_mut(at)) {
                    *m = !*m;
                }
            }
            Key::Char(c) if d.filter.is_none() && c.is_ascii_digit() && !p.ctrl => {
                let i = c as usize - '1' as usize;
                if c != '0' && i < shown.len() {
                    d.at = i;
                    match &mut d.marks {
                        Some(m) => m[i] = !m[i],
                        None => self.answer(None),
                    }
                }
            }
            Key::Char(c) if p.ctrl == p.alt => {
                if let Some(f) = &mut d.filter {
                    f.push(c);
                    d.at = 0;
                }
            }
            Key::Back => {
                if let Some(f) = &mut d.filter {
                    f.pop();
                    d.at = 0;
                }
            }
            Key::Enter => self.answer(None),
            Key::Esc => {
                let d = self.dialog.take().unwrap();
                if let Some(r) = d.reply {
                    let _ = r.send(Reply::No(None));
                }
                if matches!(d.kind, Kind::Trust) {
                    self.quit = true;
                }
                if let Kind::McpNew(n) = d.kind {
                    self.judge_server(&n, false);
                }
                self.close();
            }
            _ => {}
        }
    }
    fn answer(&mut self, typed: Option<String>) {
        let Some(d) = &mut self.dialog else { return };
        let Some(i) = d.shown().get(d.at).copied() else { return };
        let id = d.list[i].id.clone();
        if d.reply.is_some() {
            let marked: Vec<String> = d.marks.iter().flatten().zip(&d.list).filter(|(m, c)| **m && c.id == "option").map(|(_, c)| c.label.clone()).collect();
            let other = d.marks.as_ref().map_or(id == "other", |m| m[d.list.len() - 1] || id == "other" && marked.is_empty());
            let r = match (&d.kind, id.as_str(), typed) {
                (Kind::Login, _, Some(t)) => Reply::Text(t),
                (Kind::Question, _, Some(t)) => Reply::Text(marked.into_iter().chain([t]).collect::<Vec<_>>().join(", ")),
                (Kind::Question | Kind::Login, _, None) if other => {
                    d.typing = Some(Editor::default());
                    return;
                }
                (Kind::Question, _, None) => Reply::Text(if marked.is_empty() { d.list[i].label.clone() } else { marked.join(", ") }),
                (_, "yes", _) => Reply::Yes,
                (_, "always", _) => Reply::Always,
                (_, _, Some(t)) => Reply::No(Some(t)),
                _ => Reply::No(None),
            };
            let d = self.dialog.take().unwrap();
            if let (Kind::Question, Reply::Text(t)) = (&d.kind, &r) {
                self.blocks.push(Block::Output(String::new(), vec![Line::of(format!("{} → {t}", d.title), PLAIN)]));
            }
            if let (Kind::Plan, Body::Md(p), Reply::Yes | Reply::Always) = (&d.kind, d.body, &r) {
                self.blocks.push(Block::Text { md: format!("## Plan accepté\n\n{p}"), first: true });
            }
            let _ = d.reply.unwrap().send(r);
            return self.close();
        }
        let d = self.dialog.take().unwrap();
        self.close();
        self.chosen(d.kind, &id);
    }

    // ------------------------------------------------------------ dessin

    fn dot(&self, t: &Tool) -> (&'static str, Style) {
        match &t.out {
            None => ("● ", Style::fg(if t.since.elapsed().as_millis() / 500 % 2 == 0 { self.th.dim } else { self.th.faint })),
            Some(o) => ("● ", Style::fg(if o.ok { self.th.ok } else { self.th.bad })),
        }
    }
    /// Une réponse sous un appel : `  ⎿  ` puis un retrait.
    fn under(&self, l: Vec<Line>, cols: usize, out: &mut Vec<Line>) {
        let mut first = true;
        for l in l {
            for l in l.wrap(cols.saturating_sub(5)) {
                out.push(l.after(if std::mem::take(&mut first) { "  ⎿  " } else { "     " }, Style::fg(self.th.dim)));
            }
        }
    }
    fn tool_lines(&self, t: &Tool, cols: usize) -> Vec<Line> {
        let th = &self.th;
        let cwd = self.core.conf.lock().unwrap().cwd.clone();
        let mut out = vec![];
        let full = if self.verbose && matches!(t.name.as_str(), "Bash" | "PowerShell" | "!") { format!("{}({})", t.name, clean(t.args["command"].as_str().unwrap_or(""))) } else { title(&t.name, &t.args, &cwd) };
        let shell = t.name == "!";
        let (dot, st) = if shell { ("! ", Style::fg(th.shell)) } else { self.dot(t) };
        let full = if shell { full[2..full.len() - 1].to_owned() } else { full };
        let cut = if shell { 0 } else { full.find('(').unwrap_or(full.len()) };
        for (i, part) in full.split('\n').enumerate() {
            let l = if i == 0 { Line::of(&part[..cut.min(part.len())], PLAIN.bold()).add(&part[cut.min(part.len())..], PLAIN) } else { Line::of(part, PLAIN) };
            for l in l.wrap(cols.saturating_sub(2)) {
                out.push(if out.is_empty() { l.after(dot, st) } else { l.after("  ", PLAIN) });
            }
        }
        if out.len() > 3 && !self.verbose {
            out.truncate(3);
            out[2].push(" …", Style::fg(th.dim));
        }
        let dim = Style::fg(th.dim);
        let mut l = vec![];
        let Some(o) = &t.out else {
            if t.name == "Task" {
                if !t.sub.0.is_empty() {
                    l.push(Line::of(clip(&t.sub.0, cols.saturating_sub(8)), dim));
                    l.push(Line::of(format!("{} · {} tokens · {}", plural(t.sub.1, "outil", "outils"), count(t.sub.2), time(t.since.elapsed().as_secs())), dim));
                } else {
                    l.push(Line::of("Démarrage…", dim));
                }
            } else if !t.live.is_empty() {
                let v: Vec<&str> = t.live.trim_end().lines().collect();
                l.extend(v[v.len().saturating_sub(5)..].iter().map(|x| Line::of(*x, dim).cut(cols.saturating_sub(6))));
                l.push(Line::of(format!("({})", time(t.since.elapsed().as_secs())), dim));
            } else if self.dialog.as_ref().is_some_and(|d| d.reply.is_some()) {
                // Rien ne tourne tant que l'accord n'est pas donné.
            } else if t.since.elapsed().as_secs() > 1 {
                l.push(Line::of(format!("En cours… ({})", time(t.since.elapsed().as_secs())), dim));
            }
            self.under(l, cols, &mut out);
            return out;
        };
        let max = if self.verbose { usize::MAX } else { 4 };
        let text = |t: &str, st: Style, max: usize| -> Vec<Line> {
            let v: Vec<&str> = t.trim_end().lines().collect();
            let mut l: Vec<Line> = v.iter().take(max).map(|x| Line::of(*x, st)).map(|l| if self.verbose { l } else { l.cut(cols.saturating_sub(6)) }).collect();
            if v.len() > max {
                l.push(Line::of(format!("… +{} (ctrl+o pour tout voir)", plural(v.len() - max, "ligne", "lignes")), dim));
            }
            l
        };
        match &o.show {
            Show::Edit { path, diff, new } => {
                let name = short(path, &cwd);
                let what = match (new, diff.added, diff.removed) {
                    (true, n, _) => format!("{} dans {name}", plural(n, "ligne écrite", "lignes écrites")),
                    (_, a, 0) => plural(a, "ligne ajoutée", "lignes ajoutées"),
                    (_, 0, r) => plural(r, "ligne retirée", "lignes retirées"),
                    (_, a, r) => format!("{}, {}", plural(a, "ligne ajoutée", "lignes ajoutées"), plural(r, "retirée", "retirées")),
                };
                self.under(vec![Line::of(what, PLAIN)], cols, &mut out);
                if *new {
                    let src: Vec<&str> = diff.hunks.iter().flatten().map(|r| r.text.as_str()).collect();
                    let n = src.len();
                    let keep = if self.verbose { n } else { n.min(10) };
                    let mut p = crate::syntax::Painter::new(crate::syntax::of_file(&name));
                    let w = keep.to_string().len();
                    for (i, s) in src.iter().take(keep).enumerate() {
                        for (k, l) in p.line(&s.replace('\t', "    "), th, PLAIN).wrap(cols.saturating_sub(w + 7).max(10)).into_iter().enumerate() {
                            out.push(l.after(&if k == 0 { format!("     {:>w$} ", i + 1) } else { " ".repeat(w + 6) }, dim));
                        }
                    }
                    if n > keep {
                        out.push(Line::of(format!("     … +{} (ctrl+o pour tout voir)", plural(n - keep, "ligne", "lignes")), dim));
                    }
                } else {
                    out.extend(diff::show(diff, &name, th, cols, 6, if self.verbose { usize::MAX } else { 60 }));
                }
                return out;
            }
            _ if !o.ok => {
                let msg = match o.text.as_str() {
                    x if x.starts_with("The user refused this action and") => format!("Refusé : {}", x.split_once("says: ").map_or("", |s| s.1)),
                    x if x.starts_with("The user refused") => "Refusé".into(),
                    x if x.starts_with("Not done") => "Pas lancé".into(),
                    x if x.starts_with("Not allowed: ") => format!("Refusé : {}", &x[13..]),
                    x => format!("Erreur : {}", x.trim_start_matches("Exit code ").to_owned().replacen('\n', if x.starts_with("Exit code") { " (code de fin)\n" } else { "\n" }, 1)),
                };
                l = text(&msg, Style::fg(th.bad), max.max(6));
            }
            Show::Shell(_) => l = if o.text == "(no output)" { vec![Line::of("(rien à afficher)", dim)] } else { text(&o.text, if shell { PLAIN } else { dim }, max) },
            Show::Read(n) => l.push(Line::of(format!("{} ", plural(*n, "ligne lue", "lignes lues")), PLAIN)),
            Show::Found(n, what) => {
                l.push(Line::of(format!("{n} {what}"), PLAIN));
                if self.verbose {
                    l.extend(text(&o.text, dim, 200));
                }
            }
            Show::Image => l.push(Line::of("Image lue", PLAIN)),
            Show::Aside(id) => l.push(Line::of(format!("Tourne en arrière-plan ({id}) · /tasks pour la suivre"), dim)),
            Show::Fetch(code, n) => l.push(Line::of(format!("Reçu {} ({code})", if *n < 10_000 { format!("{n} octets") } else { format!("{} Ko", n / 1024) }), PLAIN)),
            Show::Plain if t.name == "Task" => {
                l.push(Line::of(format!("Terminé ({} · {} tokens · {})", plural(t.sub.1, "outil", "outils"), count(t.sub.2), time(t.took as u64)), PLAIN));
                if self.verbose {
                    l.extend(text(&o.text, dim, usize::MAX));
                }
            }
            Show::Plain if t.name == "Skill" => l.push(Line::of("Skill chargée", PLAIN)),
            Show::Plain => l = text(&o.text, dim, max),
        }
        self.under(l, cols, &mut out);
        out
    }

    fn block(&self, b: &Block, cols: usize) -> Vec<Line> {
        let th = &self.th;
        let dim = Style::fg(th.dim);
        let mut out = vec![Line::new()];
        match b {
            Block::Header => return self.header(cols),
            Block::User(t) => {
                let shell = t.starts_with("! ");
                for (i, l) in t.lines().flat_map(|l| Line::of(clean(l), PLAIN.on(th.said)).wrap(cols.saturating_sub(3)).into_iter()).enumerate() {
                    let mut l = l.after(if i == 0 && !shell { "❯ " } else { "  " }, Style::fg(if shell { th.shell } else { th.dim }).on(th.said));
                    l.push(" ".repeat(cols.saturating_sub(l.width())), PLAIN.on(th.said));
                    l.fill = Some(th.said);
                    out.push(l);
                }
            }
            Block::Text { md, first } => {
                for (i, l) in markdown::render(&clean(md), th, cols.saturating_sub(2)).into_iter().enumerate() {
                    out.push(if l.spans.is_empty() { l } else if i == 0 && *first { l.after("● ", PLAIN) } else { l.after("  ", PLAIN) });
                }
            }
            Block::Thought { text, secs } => {
                out.push(Line::of(format!("  Réflexion de {}", time((*secs).max(1))), dim));
                if self.verbose {
                    let l = clean(text.trim()).lines().map(|l| Line::of(l, dim.italic())).collect();
                    self.under(l, cols, &mut out);
                } else {
                    out[1].push(" (ctrl+o pour la lire)", Style::fg(th.faint));
                }
            }
            Block::Tool(t) => out.extend(self.tool_lines(t, cols)),
            Block::Group(g) => {
                if self.verbose || g.iter().any(|t| t.out.as_ref().is_some_and(|o| !o.ok)) && g.len() == 1 {
                    for (i, t) in g.iter().enumerate() {
                        if i > 0 {
                            out.push(Line::new());
                        }
                        out.extend(self.tool_lines(t, cols));
                    }
                    return out;
                }
                let run = g.iter().find(|t| t.out.is_none());
                let failed = |t: &&Tool| t.out.as_ref().is_some_and(|o| !o.ok);
                let reads = g.iter().filter(|t| t.name == "Read" && !failed(t)).count();
                let looks = g.iter().filter(|t| t.name != "Read" && !failed(t)).count();
                let bad = g.iter().filter(|t| failed(t)).count();
                let mut p = vec![];
                if reads > 0 {
                    p.push(plural(reads, "fichier lu", "fichiers lus"));
                }
                if looks > 0 {
                    p.push(plural(looks, "recherche", "recherches"));
                }
                if bad > 0 {
                    p.push(plural(bad, "échec", "échecs"));
                }
                let t = p.join(", ");
                match run {
                    Some(t2) => {
                        let (d, st) = self.dot(t2);
                        out.push(Line::of(d, st).add(format!("{t}…"), PLAIN));
                        let cwd = self.core.conf.lock().unwrap().cwd.clone();
                        let name = title(&t2.name, &t2.args, &cwd);
                        self.under(vec![Line::of(clip(&name, cols.saturating_sub(6)), dim)], cols, &mut out);
                    }
                    None => out.push(Line::of(format!("  {t}"), dim).add(" (ctrl+o pour le détail)", Style::fg(th.faint))),
                }
            }
            Block::Note(t) => out.extend(Line::of(clean(t), dim).wrap(cols.saturating_sub(2)).into_iter().map(|l| l.after("  ", PLAIN))),
            Block::Found(t) => {
                out.pop(); // sous l'action qui les a fait apparaître
                self.under(clean(t).lines().enumerate().map(|(i, l)| Line::of(l, if i == 0 { Style::fg(th.warn) } else { dim })).collect(), cols, &mut out);
            }
            Block::Warn(t) => out.extend(Line::of(clean(t), Style::fg(th.warn)).wrap(cols.saturating_sub(2)).into_iter().enumerate().map(|(i, l)| l.after(if i == 0 { "⚠ " } else { "  " }, Style::fg(th.warn)))),
            Block::Error(t) => {
                out.pop(); // collé à ce qu'il explique
                self.under(clean(t).lines().map(|l| Line::of(l, Style::fg(th.bad))).collect(), cols, &mut out);
            }
            Block::Output(cmd, l) => {
                if cmd.is_empty() {
                    out.pop();
                } else {
                    out.extend(self.block(&Block::User(cmd.clone()), cols).split_off(1));
                }
                self.under(l.clone(), cols, &mut out);
            }
            Block::End(t) => out.push(Line::of(format!("✻ {t}"), dim)),
            Block::Summary(t) => {
                out.push(Line::of("✻ Discussion résumée", dim).add(if self.verbose { "" } else { " (ctrl+o pour lire le résumé)" }, Style::fg(th.faint)));
                if self.verbose {
                    self.under(markdown::render(&clean(t), th, cols.saturating_sub(5)), cols, &mut out);
                }
            }
        }
        out
    }
    fn header(&self, cols: usize) -> Vec<Line> {
        let th = &self.th;
        let (a, g, dim) = (Style::fg(th.accent), Style::fg(th.glow).bold(), Style::fg(th.dim));
        let cwd = self.core.conf.lock().unwrap().cwd.clone();
        let model = self.core.model.lock().unwrap().clone();
        let ctx = self.core.context.load(Relaxed);
        let m = if model.is_empty() { "modèle : recherche…".into() } else if ctx > 0 { format!("{model} · contexte {}", count(ctx)) } else { model };
        [
            Line::of(" ▟▀▀▀▘ ", a).add(NAME, PLAIN.bold()).add(format!(" v{}", env!("CARGO_PKG_VERSION")), dim),
            Line::of(" █ ", a).add("❯", g).add("   ", a).add(m, dim),
            Line::of(" ▜▄▄▄▖ ", a).add(conf::tilde(&cwd), dim),
        ]
        .into_iter()
        .map(|l| l.cut(cols))
        .collect()
    }

    fn spinner(&self, cols: usize) -> Line {
        let th = &self.th;
        let ms = self.since.elapsed().as_millis() as usize;
        // Aller et retour, un peu plus lent aux extrémités.
        const PATH: [usize; 12] = [0, 1, 2, 3, 4, 5, 5, 4, 3, 2, 1, 0];
        let g = GLYPHS[PATH[ms / 120 % PATH.len()]];
        let step = self.todos.iter().find(|t| t.state == 1).map(|t| t.text.clone());
        let word = if self.compacting { "Résumé de la discussion".to_owned() } else { step.unwrap_or_else(|| self.word.to_owned()) } + "…";
        let mut l = Line::of(format!("{g} "), Style::fg(th.accent));
        // Un reflet traverse le mot, puis une pause.
        let n = word.chars().count();
        let at = (ms / 70 % (n + 20)) as f32 - 4.0;
        for (i, c) in word.chars().enumerate() {
            let near = 1.0 - (i as f32 - at).abs() / 2.5;
            l.push(c, Style::fg(mix(th.accent, th.glow, near)));
        }
        let mut p = vec![time(self.since.elapsed().as_secs())];
        let live = self.stream.len() / 4;
        if let Some((a, b)) = self.reading {
            p.push(format!("↑ {}/{} tokens", count(a), count(b)));
        } else if self.mute.is_some_and(|t| t.elapsed().as_millis() > 1500) {
            p.push("attend le modèle".into());
        } else if self.tokens as usize + live > 0 {
            p.push(format!("↓ {} tokens", count(self.tokens.max(live as u64))));
        }
        if self.think_since.is_some() {
            p.push("réfléchit".into());
        }
        l.push(format!(" ({})", p.join(" · ")), Style::fg(th.dim));
        l.cut(cols)
    }
    fn todo_lines(&self, cols: usize) -> Vec<Line> {
        let th = &self.th;
        let mut v = vec![];
        for t in self.todos.iter().take(12) {
            let (b, st) = match t.state {
                2 => ("☒ ", Style { strike: true, ..Style::fg(th.dim) }),
                1 => ("☐ ", Style::fg(th.accent).bold()),
                _ => ("☐ ", PLAIN),
            };
            v.push(Line::of(b, Style { strike: false, ..st }).add(clean(&t.text).replace('\n', " "), st).cut(cols.saturating_sub(5)));
        }
        if self.todos.len() > 12 {
            v.push(Line::of(format!("… +{}", self.todos.len() - 12), Style::fg(th.dim)));
        }
        let mut out = vec![];
        self.under(v, cols, &mut out);
        out
    }

    /// Une liste à choix, limitée à `rows` lignes autour du choix en cours.
    fn choices(&self, d: &Dialog, cols: usize, rows: usize) -> (Vec<Line>, Option<(usize, usize)>) {
        let th = &self.th;
        let shown = d.shown();
        let (mut out, mut cur) = (vec![], None);
        let w = shown.iter().map(|i| width(&d.list[*i].label)).max().unwrap_or(0).min(cols / 2);
        let long = shown.len() > rows;
        let n = if long { rows.saturating_sub(1).max(1) } else { shown.len() };
        let from = d.at.saturating_sub(n / 2).min(shown.len().saturating_sub(n));
        for (k, i) in shown.iter().enumerate().skip(from).take(n) {
            let c = &d.list[*i];
            let on = k == d.at;
            let st = if on { Style::fg(th.pick) } else { PLAIN };
            let mut l = Line::of(if on { " ❯ " } else { "   " }, st);
            if let Some(m) = &d.marks {
                l.push(if m[*i] { "☒ " } else { "☐ " }, st);
            }
            if d.filter.is_none() && d.list.len() < 10 {
                l.push(format!("{}. ", k + 1), if on { st } else { Style::fg(th.dim) });
            }
            let field = d.typing.as_ref().filter(|_| on);
            if let Some(e) = field {
                let t = if e.text.is_empty() { "Écris ta réponse".to_owned() } else { e.text.replace('\n', " ") };
                let head = l.width();
                cur = Some((out.len(), head + width(&e.text[..e.at])));
                l.push(t, if e.text.is_empty() { Style::fg(th.dim) } else { PLAIN });
            } else {
                l.push(clean(&c.label), st);
                if !c.note.is_empty() {
                    l.push(" ".repeat((w + 2).saturating_sub(width(&c.label)).max(2)), PLAIN);
                    l.push(clean(&c.note).replace('\n', " "), Style::fg(th.dim));
                }
            }
            if field.is_some() || !c.note.is_empty() || d.filter.is_some() {
                out.push(l.cut(cols));
            } else {
                out.extend(l.wrap(cols));
            }
        }
        if shown.is_empty() {
            out.push(Line::of("   Rien ne correspond", Style::fg(th.dim)));
        }
        if long {
            out.push(Line::of(format!("   {} sur {}", d.at + 1, shown.len()), Style::fg(th.dim)));
        }
        (out, cur)
    }
    fn dialog_lines(&self, d: &Dialog, cols: usize, rows: usize) -> (Vec<Line>, Option<(usize, usize)>) {
        let th = &self.th;
        let dim = Style::fg(th.dim);
        let tint = if matches!(d.kind, Kind::Plan) { th.plan } else { th.pick };
        let mut out = vec![Line::of("─".repeat(cols), Style::fg(tint))];
        out.extend(Line::of(d.title.clone(), Style::fg(tint).bold()).wrap(cols.saturating_sub(2)).into_iter().map(|l| l.after(" ", PLAIN)));
        if !d.sub.is_empty() {
            out.push(Line::of(format!(" {}", clean(&d.sub).replace('\n', " ")), dim).cut(cols));
        }
        let room = rows.saturating_sub(out.len() + d.list.len().min(8) + 7).max(4);
        let inner = cols.saturating_sub(2);
        let mut body = match &d.body {
            Body::None => vec![],
            Body::Diff(x, f) => diff::show(x, f, th, inner, 0, usize::MAX),
            Body::Code(t, lang) => t.lines().flat_map(|l| crate::syntax::paint(l, lang, th)).flat_map(|l| l.wrap(inner.saturating_sub(2))).map(|l| l.after("  ", PLAIN)).collect(),
            Body::Md(t) => markdown::render(&clean(t), th, inner),
            Body::Lines(l) => l.iter().flat_map(|l| l.wrap(inner)).collect(),
        };
        if !body.is_empty() {
            let framed = matches!(d.body, Body::Diff(..) | Body::Md(_));
            if body.len() > room {
                let all = body.len();
                let from = d.scroll.get().min(all - (room - 1));
                d.scroll.set(from);
                body = body.split_off(from);
                body.truncate(room - 1);
                body.push(Line::of(format!("lignes {} à {} sur {all} · pg préc et pg suiv pour tout lire", from + 1, from + room - 1), Style::fg(th.warn)));
            }
            out.push(if framed { Line::of("╌".repeat(cols), Style::fg(th.faint)) } else { Line::new() });
            out.extend(body.into_iter().map(|l| if l.spans.is_empty() { l } else { l.after(" ", PLAIN) }));
            out.push(if framed { Line::of("╌".repeat(cols), Style::fg(th.faint)) } else { Line::new() });
        }
        if let Some(f) = &d.filter {
            out.push(Line::of(" ⌕ ", dim).add(if f.is_empty() { "Tape pour chercher" } else { f }, if f.is_empty() { dim } else { PLAIN }));
        }
        if !d.ask.is_empty() {
            out.extend(Line::of(d.ask.clone(), PLAIN).wrap(inner).into_iter().map(|l| l.after(" ", PLAIN)));
        }
        let left = rows.saturating_sub(out.len() + 3).clamp(3, 14);
        let (l, cur) = self.choices(d, cols, left);
        let cur = cur.map(|(y, x)| (y + out.len(), x)).or(d.filter.as_ref().map(|f| (out.len() - 1 - !d.ask.is_empty() as usize, 3 + width(f))));
        out.extend(l);
        out.push(Line::new());
        out.push(Line::of(format!(" {}", if d.typing.is_some() { "entrée pour envoyer · échap pour revenir" } else { d.foot }), dim).cut(cols));
        (out, cur)
    }

    fn footer(&self, cols: usize) -> Vec<Line> {
        let th = &self.th;
        let dim = Style::fg(th.dim);
        let mut out = vec![];
        let st = self.status.lock().unwrap().clone();
        if !st.is_empty() {
            out.push(Line::of(format!("  {st}"), dim).cut(cols));
        }
        let mode = *self.core.mode.lock().unwrap();
        let busy = self.busy();
        let mut l = Line::of("  ", PLAIN);
        let name = self.vim.as_ref().map_or("", Vim::name);
        if !name.is_empty() {
            l.push(format!("{name} "), dim);
        }
        if let Some(v) = &self.voice {
            let bars: String = (0..8).map(|i| if v.level.sqrt() * 8.0 > i as f32 { '▮' } else { '▯' }).collect();
            l.push("● ", Style::fg(th.bad));
            l.push(if !v.open { "Le micro s'ouvre…".into() } else if v.writing { "Je transcris…".into() } else { format!("Je t'écoute {bars}") }, PLAIN);
            l.push(" · entrée pour envoyer · échap pour fermer le micro", dim);
        } else if let Some((h, _)) = &self.hint {
            l.push(h.clone(), dim);
        } else if self.input.text.starts_with('!') {
            l.push("! commande du système", Style::fg(th.shell));
        } else if self.input.text.starts_with('#') {
            l.push("# à retenir", Style::fg(th.pick));
        } else {
            match mode {
                Mode::Normal => l.push(if busy && self.core.desk.front.load(Relaxed) { "échap pour interrompre · ctrl+b pour laisser tourner à côté" } else if busy { "échap pour interrompre" } else { "? pour les raccourcis" }, dim),
                Mode::Edits => l.push("⏵⏵ modifications acceptées", Style::fg(th.accept)),
                Mode::Plan => l.push("⏸ mode plan", Style::fg(th.plan)),
                Mode::Auto => l.push("⏵⏵ mode automatique", Style::fg(th.warn)),
                Mode::Free => l.push("⏵⏵ tout est accepté", Style::fg(th.bad)),
            }
            if mode != Mode::Normal {
                l.push(" (shift+tab pour changer)", dim);
                if busy {
                    l.push(" · échap pour interrompre", dim);
                }
            }
            let jobs = self.core.desk.jobs.lock().unwrap().iter().filter(|j| j.code().is_none()).count();
            if self.core.goal.lock().unwrap().is_some() {
                l.push(" · ◎ but en cours", Style::fg(th.pick));
            }
            if let Some(a) = &self.again {
                l.push(format!(" · ⟳ toutes les {}", time(a.0.as_secs())), dim);
            }
            if self.stash.is_some() {
                l.push(" · brouillon de côté (ctrl+s)", dim);
            }
            if jobs > 0 {
                l.push(format!(" · {}", plural(jobs, "commande en arrière-plan", "commandes en arrière-plan")), dim);
            }
        }
        let (used, ctx) = (self.core.used.load(Relaxed), self.core.context.load(Relaxed));
        if let Some(p) = self.core.warmth().filter(|_| !busy) {
            let t = if p == 0 { "Le modèle se prépare… ".to_owned() } else { format!("Le modèle se prépare : {p} % ") };
            let free = cols.saturating_sub(l.width() + width(&t));
            if free > 1 {
                l.push(" ".repeat(free), PLAIN);
                l.push(t, dim);
            }
        } else if let Some(k) = self.seen_in_editor().filter(|_| ctx == 0 || used * 100 / ctx < 50) {
            let n = short(&k.file, &self.core.cwd.lock().unwrap());
            let t = if k.text.is_empty() { format!("⧉ Dans {n} ") } else { format!("⧉ {} dans {n} ", plural((k.lines.1 - k.lines.0.min(k.lines.1) + 1) as usize, "ligne sélectionnée", "lignes sélectionnées")) };
            let free = cols.saturating_sub(l.width() + width(&t));
            if free > 1 {
                l.push(" ".repeat(free), PLAIN);
                l.push(t, Style::fg(th.pick));
            }
        } else if ctx > 0 && used * 100 / ctx >= 50 {
            let p = 100 - (used * 100 / ctx).min(100);
            let t = format!("Contexte libre : {p} % ");
            let free = cols.saturating_sub(l.width() + width(&t));
            if free > 1 {
                l.push(" ".repeat(free), PLAIN);
                l.push(t, Style::fg(if p < 25 { th.warn } else { th.dim }));
            }
        }
        out.push(l.cut(cols));
        out
    }

    /// Ce qu'il y a à afficher pour une fenêtre de `cols` sur `rows`.
    pub fn view(&mut self, cols: usize, rows: usize) -> View {
        let cols = cols.max(20);
        if self.size.0 != cols {
            self.redo();
        }
        self.size = (cols, rows);
        let busy = self.busy();
        let mut fixed = vec![];
        while let Some(b) = self.blocks.get(self.sent) {
            let last = self.sent + 1 == self.blocks.len();
            let done = match b {
                Block::Tool(t) => t.out.is_some(),
                // D'autres lectures peuvent encore rejoindre le groupe.
                Block::Group(g) => g.iter().all(|t| t.out.is_some()) && (!last || !busy),
                _ => true,
            };
            if !done {
                break;
            }
            fixed.extend(self.block(b, cols));
            self.sent += 1;
        }
        let th = self.th;
        let dim = Style::fg(th.dim);
        let mut top: Vec<Line> = self.blocks[self.sent..].iter().flat_map(|b| self.block(b, cols)).collect();
        if let Some(t) = self.think_since {
            top.push(Line::new());
            top.push(Line::of(format!("  Réfléchit depuis {}…", time(t.elapsed().as_secs().max(1))), dim));
            let l: Vec<Line> = clean(self.think.trim()).lines().map(|l| Line::of(l, Style::fg(th.faint).italic())).flat_map(|l| l.wrap(cols.saturating_sub(5))).collect();
            let n = l.len().saturating_sub(if self.verbose { 30 } else { 6 });
            self.under(l[n..].to_vec(), cols, &mut top);
        }
        if !self.stream.trim().is_empty() {
            top.extend(self.block(&Block::Text { md: self.stream.clone(), first: !self.stream_open }, cols));
        }
        let mut low = vec![];
        let asking = self.dialog.as_ref().is_some_and(|d| d.reply.is_some());
        if busy && !asking {
            low.push(Line::new());
            low.push(self.spinner(cols));
        }
        if !self.todos.is_empty() && !self.todos_off && !asking {
            if !busy {
                low.push(Line::new());
                low.push(Line::of("  Étapes", dim));
            }
            low.extend(self.todo_lines(cols));
        }
        for q in self.core.queue.lock().unwrap().iter() {
            low.push(Line::of(format!("  ❯ {}", clean(q.show.as_ref().unwrap_or(&q.text)).replace('\n', " ")), dim).cut(cols));
        }
        low.push(Line::new());
        let cursor;
        if let Some(d) = &self.dialog {
            let (l, c) = self.dialog_lines(d, cols, rows);
            cursor = c.map(|(y, x)| (low.len() + y, x));
            low.extend(l);
        } else {
            let shell = self.input.text.starts_with('!');
            let rule = Style::fg(if shell { th.shell } else { match *self.core.mode.lock().unwrap() { Mode::Plan => th.plan, _ => th.faint } });
            low.push(Line::of("─".repeat(cols), rule));
            let (r, (mut y, x)) = self.input.rows(cols.saturating_sub(3));
            // Début de chaque ligne dans le texte, pour y montrer la sélection.
            let mut off = 0;
            let mut r: Vec<(usize, String)> = r.into_iter().map(|l| {
                let at = off;
                off += l.len();
                off += self.input.text[off.min(self.input.text.len())..].starts_with('\n') as usize;
                (at, l)
            }).collect();
            let span = self.vim.as_ref().and_then(|v| v.span(&self.input));
            let max = (rows / 2).max(3);
            if r.len() > max {
                let from = y.saturating_sub(max - 1).min(r.len() - max);
                r = r[from..from + max].to_vec();
                y -= from;
            }
            cursor = Some((low.len() + y, x + 2));
            for (i, (at, t)) in r.iter().enumerate() {
                let mark = Line::of(if i == 0 { if shell { "! " } else { "❯ " } } else { "  " }, if shell { Style::fg(th.shell) } else { PLAIN });
                low.push(if self.input.text.is_empty() { mark.add(if busy { "" } else { self.tip }, Style::fg(th.faint)) } else if let Some((a, b)) = span {
                    let cut = |x: usize| x.saturating_sub(*at).min(t.len());
                    let (a, b) = (cut(a), cut(b));
                    mark.add(&t[..a], PLAIN).add(&t[a..b], Style { invert: true, ..PLAIN }).add(&t[b..], PLAIN)
                } else { mark.add(t.clone(), PLAIN) });
            }
            low.push(Line::of("─".repeat(cols), rule));
            if let Some(m) = &self.menu {
                let n = m.list.len().min((rows / 3).clamp(4, 9));
                let from = m.at.saturating_sub(n - 1);
                let w = m.list[from..from + n].iter().map(|x| width(&x.0)).max().unwrap_or(0).max(18) + 2;
                for (i, (a, b)) in m.list.iter().enumerate().skip(from).take(n) {
                    let st = if i == m.at { Style::fg(th.pick) } else { dim };
                    low.push(Line::of(format!("  {a}{}{}", " ".repeat(w.saturating_sub(width(a))), clean(b).replace('\n', " ")), st).cut(cols));
                }
            } else {
                low.extend(self.footer(cols));
            }
        }
        // Le bas compte plus que le haut : c'est là qu'on écrit.
        let room = rows.saturating_sub(low.len() + 1);
        if top.len() > room {
            top.drain(..top.len() - room);
        }
        let cut = low.len().saturating_sub(rows.max(4));
        low.drain(..cut);
        let cursor = cursor.map(|(y, x)| ((y + top.len()).saturating_sub(cut), x.min(cols - 1)));
        top.extend(low);
        View { epoch: self.epoch, fixed, live: top.into_iter().map(|l| l.cut(cols)).collect(), cursor }
    }
    pub fn theme(&self) -> &Theme {
        &self.th
    }
    /// À la fermeture : plus rien ne tourne.
    pub fn end(&self) {
        self.core.interrupt();
        for _ in 0..20 {
            if self.busy() {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        self.core.bye("exit");
        self.core.desk.kill_all();
        self.core.mcp.close();
        self.core.lsp.close();
    }
}
/// Garde les ressemblances lointaines seulement s'il n'y a rien de mieux.
trait Rank {
    fn rank(&self) -> usize;
}
impl<A> Rank for (usize, A) {
    fn rank(&self) -> usize {
        self.0
    }
}
impl<A, B> Rank for (usize, A, B) {
    fn rank(&self) -> usize {
        self.0
    }
}
fn near<T: Rank>(l: &mut Vec<T>) {
    if l.first().is_some_and(|x| x.rank() < FAR) {
        l.retain(|x| x.rank() < FAR);
    }
}
const FAR: usize = 5000;
/// Proximité d'un nom et de ce qui est tapé ; `None` si rien à voir.
fn rank(name: &str, q: &str) -> Option<usize> {
    let n = name.to_lowercase();
    let base = n.rsplit(['/', ':']).next().unwrap_or(&n);
    if q.is_empty() {
        return Some(n.matches('/').count());
    }
    if n.starts_with(q) {
        return Some(n.len());
    }
    if base.starts_with(q) {
        return Some(1000 + n.len());
    }
    if n.contains(q) {
        return Some(2000 + n.len());
    }
    let mut it = n.chars();
    q.chars().all(|c| it.any(|x| x == c)).then(|| FAR + n.len())
}
/// « · 19:25 », à l'heure de l'ordinateur.
fn now_text() -> String {
    match local_minutes() {
        Some(m) => format!(" · {:02}:{:02}", m / 60, m % 60),
        None => String::new(),
    }
}
#[cfg(windows)]
fn local_minutes() -> Option<u32> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetLocalTime(t: *mut [u16; 8]);
    }
    let mut t = [0; 8];
    // SAFETY: SYSTEMTIME fait huit mots de 16 bits.
    unsafe { GetLocalTime(&mut t) };
    Some(t[4] as u32 * 60 + t[5] as u32)
}
#[cfg(not(windows))]
fn local_minutes() -> Option<u32> {
    // SAFETY: structures nulles valides, remplies par le système.
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        (!libc::localtime_r(&t, &mut tm).is_null()).then_some(tm.tm_hour as u32 * 60 + tm.tm_min as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::tests::{place, start};
    use serde_json::json;

    fn all(v: &[Line]) -> String {
        v.iter().map(|l| l.text()).collect::<Vec<_>>().join("\n")
    }
    /// Fait vivre l'interface jusqu'à ce que `f` soit vrai ; rend tout ce qui a été affiché.
    fn until(a: &mut App, fixed: &mut String, f: impl Fn(&App, &str) -> bool) -> String {
        let t = Instant::now();
        loop {
            a.tick();
            let v = a.view(90, 30);
            for l in v.fixed.iter().chain(&v.live) {
                assert!(l.width() <= 90, "trop large : {}", l.text());
            }
            assert!(v.live.len() <= 30 && v.cursor.is_none_or(|c| c.0 < v.live.len()));
            *fixed += &all(&v.fixed);
            let live = all(&v.live);
            if f(a, &live) {
                // Les essais répondent plus vite que quelqu'un.
                if let Some(d) = &mut a.dialog {
                    d.born = None;
                }
                return live;
            }
            assert!(t.elapsed() < Duration::from_secs(20), "rien ne vient :\n{fixed}\n---\n{live}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    fn typed(a: &mut App, t: &str) {
        t.chars().for_each(|c| a.key(Press::of(Key::Char(c))));
        a.menu = None;
        a.key(Press::of(Key::Enter));
    }
    fn open(n: &str, replies: Vec<Value>) -> (App, std::path::PathBuf) {
        let d = place(n);
        std::fs::write(d.join("a.txt"), "un\n").unwrap();
        let (c, rx, _) = start(&d, replies, Mode::Normal);
        c.conf.lock().unwrap().trust();
        (App::new(c, rx, false), d)
    }

    #[test]
    fn only_the_user_cites_files_freely() {
        let (a, d) = open("cites", vec![json!({"texte": "ok"})]);
        let out = d.with_file_name(format!("dehors-{}.txt", std::process::id()));
        std::fs::write(&out, "dehors").unwrap();
        std::fs::write(d.join(".env"), "CLE").unwrap();
        std::fs::write(d.join("dedans.txt"), "dedans").unwrap();
        a.core.conf.lock().unwrap().flags = json!({"permissions": {"deny": ["Read(.env)"]}});
        let far = format!("@{}", out.display().to_string().replace('\\', "/"));
        let read = |text: &str, typed: &str| attach(&a.core, text, typed, &mut vec![]).0;
        assert!(!read("@.env", "@.env").contains("CLE"));
        assert!(read(&far, &far).contains("dehors\n") || read(&far, &far).contains("dehors</note>") || read(&far, &far).contains("\tdehors"));
        // Cité par une skill ou un serveur, pas par l'utilisateur.
        assert_eq!(read(&far, "/skill"), "");
        assert!(read("@dedans.txt", "/skill").contains("dedans"));
        let _ = std::fs::remove_file(&out);
    }
    #[test]
    fn a_whole_exchange_on_screen() {
        let (mut a, d) = open("ecran", vec![
            json!({"texte": "Je **lis**.", "outils": [["Read", {"file_path": "a.txt"}]]}),
            json!({"outils": [["Edit", {"file_path": "a.txt", "old_string": "un", "new_string": "deux"}]]}),
            json!({"outils": [["AskUserQuestion", {"questions": [{"question": "Laquelle ?", "options": [{"label": "La rouge"}, {"label": "La bleue"}]}]}]]}),
            json!({"texte": "Fini."}),
        ]);
        a.core.session.lock().unwrap().keep = true;
        let mut f = String::new();
        until(&mut a, &mut f, |a, _| !a.core.model.lock().unwrap().is_empty());
        typed(&mut a, "change");
        let l = until(&mut a, &mut f, |a, _| a.dialog.is_some());
        assert!(l.contains("Modifier un fichier") && l.contains("-un") && l.contains("+deux") && l.contains("1. Oui"), "{l}");
        assert_eq!(std::fs::read_to_string(d.join("a.txt")).unwrap(), "un\n");
        a.key(Press::of(Key::Char('1')));
        let l = until(&mut a, &mut f, |a, _| a.dialog.is_some());
        assert!(l.contains("Laquelle ?") && l.contains("2. La bleue"), "{l}");
        a.key(Press::of(Key::Down));
        a.key(Press::of(Key::Enter));
        until(&mut a, &mut f, |a, _| !a.busy());
        assert!(f.contains("❯ change") && f.contains("● Je lis.") && f.contains("1 fichier lu") && f.contains("● Update(a.txt)") && f.contains("1 ligne ajoutée, 1 retirée") && f.contains("→ La bleue") && f.contains("● Fini."), "{f}");
        assert_eq!(std::fs::read_to_string(d.join("a.txt")).unwrap(), "deux\n");
        // Retour en arrière : discussion et fichier.
        a.key(Press::of(Key::Esc));
        a.key(Press::of(Key::Esc));
        let l = until(&mut a, &mut f, |a, _| a.dialog.is_some());
        assert!(l.contains("1 fichier changé depuis"), "{l}");
        a.key(Press::of(Key::Enter));
        a.key(Press::of(Key::Enter));
        assert_eq!(std::fs::read_to_string(d.join("a.txt")).unwrap(), "un\n");
        assert_eq!(a.input.text, "change");
    }

    #[test]
    fn every_command_answers() {
        let (mut a, _) = open("commandes", vec![]);
        let mut f = String::new();
        until(&mut a, &mut f, |a, _| !a.core.model.lock().unwrap().is_empty());
        for (n, _, _) in COMMANDS.iter().filter(|c| !matches!(c.0, "exit" | "quit" | "clear" | "copy")) {
            a.command(&format!("/{n}"));
            let before = (a.blocks.len(), a.verbose);
            for _ in 0..8 {
                a.tick();
                a.view(60, 20);
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(before.0 > 1 || a.dialog.is_some() || a.hint.is_some() || *n == "verbose", "/{n} ne fait rien");
            a.dialog = None;
            a.waiting.clear();
            a.hint = None;
            a.blocks.truncate(1);
            a.redo();
            a.input.clear();
        }
        a.command("/inconnue");
        a.command("/theme");
        a.key(Press::of(Key::Down));
        a.key(Press::of(Key::Enter));
        assert_eq!(a.theme().name, "clair");
        a.input.insert("/comp");
        a.complete();
        assert_eq!(a.menu.as_ref().unwrap().list[0].0, "/compact");
        a.key(Press::of(Key::Esc));
        a.input.set("voir @a.");
        until(&mut a, &mut f, |a, _| !a.files.lock().unwrap().is_empty());
        a.complete();
        a.key(Press::of(Key::Tab));
        assert_eq!(a.input.text, "voir @a.txt ");
    }

    #[test]
    fn an_unknown_folder_waits_for_trust() {
        let d = place("confiance");
        std::fs::write(d.join(".mcp.json"), r#"{"mcpServers": {"x": {"command": "programme-du-projet"}}}"#).unwrap();
        let (c, rx, log) = start(&d, vec![json!({"texte": "ok"})], Mode::Normal);
        let mut a = App::new(c, rx, false);
        a.first = "bonjour".into();
        let mut f = String::new();
        let l = until(&mut a, &mut f, |a, _| a.dialog.is_some());
        assert!(l.contains("Ce dossier est-il sûr ?") && a.core.mcp.servers.lock().unwrap().is_empty() && log.lock().unwrap().is_empty());
        a.key(Press::of(Key::Enter));
        let l = until(&mut a, &mut f, |a, _| a.dialog.is_some());
        assert!(l.contains("Nouveau serveur MCP") && l.contains("programme-du-projet"), "{l}");
        a.key(Press::of(Key::Esc));
        until(&mut a, &mut f, |_, l| l.contains("✻") || f_done(l));
        fn f_done(l: &str) -> bool {
            l.contains("raccourcis")
        }
    }

    /// Les noms connus de Claude Code se trouvent dans la liste ouverte par « / », et répondent.
    #[test]
    fn slash_commands_are_listed_and_answer() {
        let (mut a, d) = open("barre", vec![]);
        let mut f = String::new();
        until(&mut a, &mut f, |a, _| !a.core.model.lock().unwrap().is_empty());
        let listed = |a: &mut App, t: &str| {
            a.input.set(t);
            a.complete();
            a.menu.take().map(|m| m.list.into_iter().map(|x| x.0).collect::<Vec<_>>()).unwrap_or_default()
        };
        let all = listed(&mut a, "/");
        for n in ["usage", "model", "exit", "skills", "clear", "compact", "config", "context", "help", "init", "review", "resume", "mcp", "memory", "permissions", "tasks", "files", "agents", "pr-comments"] {
            assert!(all.contains(&format!("/{n}")), "{n}");
        }
        assert!(!all.contains(&"/quit".to_owned()), "les synonymes n'alourdissent pas la liste entière");
        for (t, n) in [("/usa", "/usage"), ("/qui", "/quit"), ("/cos", "/cost"), ("/sett", "/settings"), ("/mod", "/model")] {
            assert_eq!(listed(&mut a, t).first().map(String::as_str), Some(n));
        }
        *a.core.spent.lock().unwrap() = Some((0.0123, true));
        for (c, want) in [("/usage", "0,0123 $ au moins"), ("/cost", "Tokens écrits"), ("/files", "Aucun fichier"), ("/privacy", "n'en sortent pas"), ("/login", "Aucun compte"), ("/version", env!("CARGO_PKG_VERSION")), ("/terminal-setup", "shift+entrée"), ("/tasks", "Aucune commande"), ("/recap", "vide")] {
            a.command(c);
            assert!(until(&mut a, &mut f, |_, _| true).contains(want) || f.contains(want), "{c} : {f}");
        }
        assert!(!f.contains("Commande inconnue"), "{f}");
        a.command("/quit");
        assert!(a.quit);
        let _ = std::fs::remove_dir_all(d);
    }
    #[test]
    fn keys_vim_and_new_commands() {
        let (mut a, d) = open("touches", vec![json!({"texte": "réponse à part"}), json!({"texte": "un"}), json!({"texte": "deux"})]);
        let mut f = String::new();
        until(&mut a, &mut f, |a, _| !a.core.model.lock().unwrap().is_empty());
        let ctrl = |c| Press { ctrl: true, ..Press::of(Key::Char(c)) };
        // Un brouillon mis de côté revient.
        a.input.insert("brouillon");
        a.key(ctrl('s'));
        a.hint = None;
        assert!(a.input.text.is_empty() && a.view(90, 30).live.iter().any(|l| l.text().contains("brouillon de côté")));
        a.key(ctrl('s'));
        assert_eq!(a.input.text, "brouillon");
        a.key(ctrl('g'));
        assert_eq!(a.outside.take().as_deref(), Some("brouillon"));
        a.key(ctrl('x'));
        a.key(ctrl('e'));
        assert_eq!(a.outside.take().as_deref(), Some("brouillon"));
        // Sans commande en cours, ctrl+b garde son sens d'édition.
        a.key(ctrl('b'));
        assert_eq!(a.input.at, 8);
        a.command("/vim");
        a.key(Press::of(Key::Esc));
        "0dw".chars().for_each(|c| a.key(Press::of(Key::Char(c))));
        assert_eq!(a.input.text, "");
        a.key(Press::of(Key::Char('i')));
        a.input.insert("a b");
        a.key(Press::of(Key::Esc));
        "0v".chars().for_each(|c| a.key(Press::of(Key::Char(c))));
        assert!(a.view(90, 30).live.iter().any(|l| l.text().contains("-- VISUAL --")));
        a.key(Press::of(Key::Char('d')));
        assert_eq!(a.input.text, " b");
        a.command("/vim");
        a.input.clear();
        // Une question à part, puis une demande répétée.
        typed(&mut a, "/btw quoi ?");
        let t = std::time::Instant::now();
        while !f.contains("réponse à part") {
            until(&mut a, &mut f, |_, _| true);
            assert!(t.elapsed() < Duration::from_secs(20), "{f}");
        }
        assert!(a.core.session.lock().unwrap().messages.is_empty());
        a.command("/loop 30s regarde");
        until(&mut a, &mut f, |a, _| !a.busy() && a.core.session.lock().unwrap().messages.len() == 2);
        a.again.as_mut().unwrap().2 -= Duration::from_secs(31);
        until(&mut a, &mut f, |a, _| !a.busy() && a.core.session.lock().unwrap().messages.len() == 4);
        a.command("/loop stop");
        assert!(a.again.is_none());
        let old = a.core.session.lock().unwrap().id.clone();
        a.command("/fork essai");
        assert!(a.core.session.lock().unwrap().id != old && a.core.session.lock().unwrap().messages.len() == 4);
        a.command("/output-style concis");
        assert_eq!(a.core.conf.lock().unwrap().text("outputStyle"), "Concis");
        a.command("/output-style normal");
        a.command("/new");
        assert!(a.core.session.lock().unwrap().messages.is_empty());
        let _ = d;
    }

    #[test]
    fn a_running_command_can_be_left_aside() {
        if tools::shell_name() != "Bash" {
            return;
        }
        let (mut a, _) = open("a-cote", vec![json!({"outils": [["Bash", {"command": "echo debut; sleep 30"}]]}), json!({"texte": "je continue"})]);
        let mut f = String::new();
        until(&mut a, &mut f, |a, _| !a.core.model.lock().unwrap().is_empty());
        a.core.allow.lock().unwrap().push("Bash".into());
        typed(&mut a, "lance");
        until(&mut a, &mut f, |a, l| a.core.desk.front.load(Relaxed) && l.contains("debut"));
        a.key(Press { ctrl: true, ..Press::of(Key::Char('b')) });
        until(&mut a, &mut f, |a, _| !a.busy());
        assert!(f.contains("je continue"), "{f}");
        assert_eq!(a.core.desk.jobs.lock().unwrap().len(), 1);
        a.core.desk.kill_all();
    }
}
