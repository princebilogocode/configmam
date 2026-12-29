//! Accès de l'extérieur : un autre programme ou un agent IA pilote configmam avec une clé.
//!
//! Toute demande passe par [`Door::call`], qu'elle arrive par l'API HTTP ou par MCP : droits, accord de l'utilisateur
//! et journal y sont traités une seule fois. Aucune action ne crée de clé ni ne change les droits d'une clé.

pub mod actions;
pub mod http;
pub mod keys;
pub mod mcp;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use eframe::egui::{UserAttentionType, ViewportCommand};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::app::App;
use crate::hw::Hw;
use crate::studio::{Studio, base, chat, history, lock, song, write};
use keys::{ASK, Key, NO, Store};

/// Vrai quand celui qui a fait la demande est parti.
pub type Gone<'a> = dyn Fn() -> bool + 'a;
type Task = Box<dyn FnOnce(&mut App) + Send>;

/// Une ligne du journal.
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Line {
    pub at: u64,
    pub key: String,
    pub text: String,
    /// Vide si tout s'est bien passé.
    pub trouble: String,
    /// La même demande, faite plusieurs fois de suite.
    pub times: u32,
}
const LINES: usize = 300;

/// Une action qui attend l'accord de l'utilisateur.
#[derive(Clone)]
pub struct Ask {
    pub id: u64,
    pub key: String,
    pub say: String,
    pub since: Instant,
    answer: Arc<Mutex<Option<bool>>>,
}
/// Au-delà, personne n'est devant l'écran : la demande est refusée.
pub const PATIENCE: Duration = Duration::from_secs(120);

#[derive(Clone, PartialEq, Debug)]
pub enum State {
    Off,
    On(u16),
    Failed(String),
}

/// Pourquoi une demande n'a pas abouti.
#[derive(Debug, PartialEq)]
pub enum Fail {
    /// L'action n'existe pas.
    Unknown(String),
    /// La clé n'a pas ce droit.
    Right(String),
    /// L'utilisateur a refusé, ou n'a pas répondu.
    Refused(String),
    Bad(String),
}
impl From<String> for Fail {
    fn from(s: String) -> Self {
        Fail::Bad(s)
    }
}
impl From<&str> for Fail {
    fn from(s: &str) -> Self {
        Fail::Bad(s.into())
    }
}
impl Fail {
    pub fn text(&self) -> &str {
        let (Fail::Unknown(t) | Fail::Right(t) | Fail::Refused(t) | Fail::Bad(t)) = self;
        t
    }
}

/// Ce qu'une action rend.
pub enum Out {
    Json(Value),
    Image(Value, Vec<u8>),
}

/// Une demande vérifiée, prête à être faite. Rien n'a encore changé : `say` est la phrase montrée à l'utilisateur.
pub struct Plan {
    pub say: String,
    pub go: Box<dyn FnOnce(&Gone) -> Result<Out, String>>,
}
impl Plan {
    pub fn new(say: impl Into<String>, go: impl FnOnce(&Gone) -> Result<Out, String> + 'static) -> Result<Plan, Fail> {
        Ok(Plan { say: say.into(), go: Box::new(go) })
    }
}

/// Qui demande, pendant la vérification d'une action.
pub struct Cx<'a> {
    pub door: &'a Door,
    pub key: &'a Key,
    ask: Cell<bool>,
    /// Les fichiers vérifiés, à leur place réelle.
    files: RefCell<Vec<PathBuf>>,
}
impl Cx<'_> {
    /// Un droit de plus, selon ce qui est demandé.
    pub fn need(&self, right: &str) -> Result<(), Fail> {
        match self.key.level(right) {
            NO => Err(denied(&[right])),
            l => {
                self.ask.set(self.ask.get() || l == ASK);
                Ok(())
            }
        }
    }
    /// Demande l'accord à l'écran, même pour une clé qui a ce droit sans demander.
    pub fn confirm(&self) {
        self.ask.set(true);
    }
    pub fn hw(&self) -> Result<Hw, Fail> {
        Ok(self.door.0.hw.get().cloned().ok_or("configmam lit encore la configuration de l'ordinateur. Réessaie dans quelques secondes.")?)
    }
}

/// La place réelle d'un fichier, liens suivis, écrite comme l'utilisateur la connaît.
fn real(p: &Path) -> Option<PathBuf> {
    let r = p.canonicalize().ok()?;
    let t = r.to_string_lossy();
    // Windows n'ouvre un chemin très long que sous sa forme « \\?\ ».
    Some(match t.strip_prefix(r"\\?\") {
        Some(t) if t.len() < 248 && !t.starts_with("UNC") => t.into(),
        _ => r,
    })
}
/// Ce chemin, déjà réel, mène toujours au même endroit.
fn same(p: &Path) -> bool {
    real(p).as_deref() == Some(p)
}

fn denied(rights: &[&str]) -> Fail {
    let names: Vec<String> = rights.iter().filter_map(|r| keys::right(r)).map(|r| format!("« {} »", r.name)).collect();
    Fail::Right(format!("Cette clé n'a pas le droit {}. Seul l'utilisateur peut l'accorder, dans configmam, page « API et agents ».", names.join(" ou ")))
}

/// Une conversation menée par une clé. Elle ne vit qu'en mémoire, sauf si on demande de l'enregistrer.
pub struct Reply {
    pub key: String,
    pub talk: chat::Talk,
    pub guide: String,
    pub save: bool,
    pub live: Arc<Mutex<chat::Live>>,
    pub stop: Arc<AtomicBool>,
    pub since: Instant,
}

impl Reply {
    /// La dernière question attend encore sa réponse.
    pub fn busy(&self) -> bool {
        self.talk.msgs.last().is_some_and(|m| m.user)
    }
}

/// Un logiciel désinstallé par une clé, et ses restes montrés.
pub struct Removed {
    pub soft: crate::installed::Soft,
    pub all: Vec<crate::installed::Soft>,
    pub shown: Vec<crate::installed::Item>,
}

pub struct Inner {
    store: Mutex<(Store, Option<SystemTime>)>,
    log: Mutex<VecDeque<Line>>,
    asks: Mutex<Vec<Ask>>,
    state: Mutex<State>,
    /// Change à chaque arrêt : l'ancien serveur se retire.
    turn: AtomicU64,
    next: AtomicU64,
    hits: Mutex<HashMap<String, VecDeque<Instant>>>,
    saved: Mutex<Instant>,
    tx: Sender<Task>,
    rx: Mutex<Receiver<Task>>,
    pub studio: Studio,
    pub hw: Arc<OnceLock<Hw>>,
    pub shared: Arc<crate::sys::Shared>,
    pub local: Arc<Mutex<Option<crate::ai::Local>>>,
    pub setup: crate::setup::Setup,
    pub replies: Mutex<HashMap<u64, Reply>>,
    pub removed: Mutex<HashMap<String, Removed>>,
    pub words: Mutex<Option<song::Draft>>,
}

#[derive(Clone)]
pub struct Door(pub Arc<Inner>);

fn log_file() -> PathBuf {
    base().join("acces-journal.json")
}
fn stamp() -> Option<SystemTime> {
    std::fs::metadata(base().join("acces.json")).and_then(|m| m.modified()).ok()
}

impl Door {
    pub fn new(studio: Studio, hw: Arc<OnceLock<Hw>>, shared: Arc<crate::sys::Shared>, local: Arc<Mutex<Option<crate::ai::Local>>>, setup: crate::setup::Setup) -> Door {
        let (tx, rx) = channel();
        Door(Arc::new(Inner {
            store: Mutex::new((Store::read(), stamp())),
            log: Mutex::new(std::fs::read(log_file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()),
            asks: Mutex::default(),
            state: Mutex::new(State::Off),
            turn: AtomicU64::new(0),
            next: AtomicU64::new(1),
            hits: Mutex::default(),
            saved: Mutex::new(Instant::now()),
            tx,
            rx: Mutex::new(rx),
            studio,
            hw,
            shared,
            local,
            setup,
            replies: Mutex::default(),
            removed: Mutex::default(),
            words: Mutex::default(),
        }))
    }

    // ------------------------------------------------------------ clés

    /// Les clés telles qu'elles sont sur le disque : une autre fenêtre de configmam a pu en retirer une.
    pub fn store(&self) -> Store {
        let mut g = lock(&self.0.store);
        let now = stamp();
        if g.1 != now {
            *g = (Store::read(), now);
        }
        g.0.clone()
    }
    pub fn change<T>(&self, f: impl FnOnce(&mut Store) -> Result<T, String>) -> Result<T, String> {
        self.store();
        let mut g = lock(&self.0.store);
        let mut s = g.0.clone();
        let r = f(&mut s)?;
        s.write()?;
        *g = (s, stamp());
        Ok(r)
    }
    /// La clé de ce texte, si elle est valable.
    pub fn enter(&self, text: &str) -> Result<Key, String> {
        let s = self.store();
        let k = s.find(text).ok_or("Clé inconnue. Crée une clé dans configmam, page « API et agents », et envoie-la dans l'en-tête « Authorization: Bearer cfm_… ».")?;
        match k.trouble(history::now()) {
            Some(t) => Err(t.into()),
            None => Ok(k.clone()),
        }
    }
    /// Compte une demande. Faux si la clé en fait trop.
    pub fn count(&self, k: &Key) -> bool {
        {
            let mut g = lock(&self.0.hits);
            let v = g.entry(k.id.clone()).or_default();
            while v.front().is_some_and(|t| t.elapsed() > Duration::from_secs(60)) {
                v.pop_front();
            }
            if v.len() >= k.rate as usize {
                return false;
            }
            v.push_back(Instant::now());
        }
        let mut g = lock(&self.0.store);
        if let Some(x) = g.0.keys.iter_mut().find(|x| x.id == k.id) {
            x.uses += 1;
            x.last = history::now();
        }
        // La date de dernière utilisation ne vaut pas une écriture à chaque demande.
        let mut at = lock(&self.0.saved);
        if at.elapsed() > Duration::from_secs(30) && g.1 == stamp() {
            *at = Instant::now();
            if g.0.write().is_ok() {
                g.1 = stamp();
            }
        }
        true
    }

    // ------------------------------------------------------------ serveur

    pub fn state(&self) -> State {
        lock(&self.0.state).clone()
    }
    /// Met le serveur en accord avec les réglages : allumé, éteint, ou sur un autre port.
    pub fn apply(&self) {
        let s = self.store();
        let turn = self.0.turn.fetch_add(1, Relaxed) + 1;
        let old = std::mem::replace(&mut *lock(&self.0.state), State::Off);
        if let State::On(p) = old {
            // L'ancien attend une connexion : celle-ci le réveille, et il se retire.
            let _ = TcpStream::connect_timeout(&([127, 0, 0, 1], p).into(), Duration::from_millis(200));
        }
        if s.on {
            let me = self.clone();
            let _ = std::thread::Builder::new().name("api".into()).spawn(move || http::serve(&me, s.port, turn));
        }
    }
    fn current(&self, turn: u64) -> bool {
        self.0.turn.load(Relaxed) == turn
    }
    fn set(&self, s: State) {
        *lock(&self.0.state) = s;
        self.0.studio.0.ctx.request_repaint();
    }

    // ------------------------------------------------------------ fenêtre

    /// Fait quelque chose dans le fil de l'interface, qui possède l'historique et les pages.
    pub fn on_ui<T: Send + 'static>(&self, f: impl FnOnce(&mut App) -> T + Send + 'static) -> Result<T, String> {
        let (tx, rx) = channel();
        // Une demande abandonnée ne doit pas se faire plus tard, sans personne pour le savoir.
        let late = Arc::new(Mutex::new(false));
        let l = late.clone();
        let _ = self.0.tx.send(Box::new(move |a| {
            let g = lock(&l);
            if !*g {
                let _ = tx.send(f(a));
            }
        }));
        self.0.studio.0.ctx.request_repaint();
        rx.recv_timeout(Duration::from_secs(10)).or_else(|_| {
            *lock(&late) = true;
            rx.try_recv().map_err(|_| "La fenêtre de configmam ne répond pas.".to_owned())
        })
    }
    /// Une demande destinée à l'interface, s'il y en a une.
    pub fn task(&self) -> Option<Task> {
        lock(&self.0.rx).try_recv().ok()
    }
    pub fn asks(&self) -> Vec<Ask> {
        lock(&self.0.asks).clone()
    }
    pub fn answer(&self, a: &Ask, yes: bool) {
        lock(&a.answer).get_or_insert(yes);
        lock(&self.0.asks).retain(|x| x.id != a.id);
    }

    /// Montre l'action à l'utilisateur et attend sa réponse.
    fn approve(&self, k: &Key, say: &str, gone: &Gone) -> Result<(), Fail> {
        let a = Ask { id: self.0.next.fetch_add(1, Relaxed), key: k.name.clone(), say: say.into(), since: Instant::now(), answer: Arc::default() };
        {
            let mut g = lock(&self.0.asks);
            if g.len() >= 5 {
                return Err(Fail::Refused("Trop de demandes attendent déjà la réponse de l'utilisateur.".into()));
            }
            g.push(a.clone());
        }
        let ctx = &self.0.studio.0.ctx;
        ctx.send_viewport_cmd(ViewportCommand::RequestUserAttention(UserAttentionType::Critical));
        ctx.request_repaint();
        let refuse = |t: &str| {
            self.answer(&a, false);
            Err(Fail::Refused(t.into()))
        };
        loop {
            match *lock(&a.answer) {
                Some(true) => return Ok(()),
                Some(false) => return Err(Fail::Refused("L'utilisateur a refusé cette action. Ne la redemande pas sans qu'il le dise.".into())),
                None => {}
            }
            if gone() {
                return refuse("Demande abandonnée avant la réponse de l'utilisateur.");
            }
            if a.since.elapsed() > PATIENCE {
                return refuse("Personne n'a répondu à l'écran en deux minutes : rien n'a été fait.");
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    // ------------------------------------------------------------ journal

    pub fn lines(&self) -> Vec<Line> {
        lock(&self.0.log).iter().rev().cloned().collect()
    }
    pub fn clear_log(&self) {
        lock(&self.0.log).clear();
        let _ = std::fs::remove_file(log_file());
    }
    fn note(&self, k: &Key, text: &str, trouble: &str, keep: bool) {
        let mut g = lock(&self.0.log);
        // Un agent qui suit une tâche redemande la même chose : une seule ligne suffit.
        match g.back_mut().filter(|l| l.key == k.name && l.text == text && l.trouble == trouble) {
            Some(l) => (l.at, l.times) = (history::now(), l.times + 1),
            None => g.push_back(Line { at: history::now(), key: k.name.clone(), text: text.chars().take(300).collect(), trouble: trouble.chars().take(300).collect(), times: 1 }),
        }
        while g.len() > LINES {
            g.pop_front();
        }
        if keep && let Ok(b) = serde_json::to_vec(&*g) {
            let _ = write(&log_file(), &b);
        }
        drop(g);
        self.0.studio.0.ctx.request_repaint();
    }

    // ------------------------------------------------------------ actions

    /// Vérifie les droits, prépare, demande l'accord s'il le faut, puis fait.
    pub fn call(&self, k: &Key, name: &str, args: &Value, gone: &Gone) -> Result<Out, Fail> {
        let a = actions::find(name).ok_or_else(|| Fail::Unknown(format!("L'action « {name} » n'existe pas.")))?;
        let mut say = a.title.to_owned();
        let r = (|| {
            a.level(k).ok_or_else(|| denied(a.rights))?;
            actions::check(&(a.takes)(), args)?;
            let cx = Cx { door: self, key: k, ask: Cell::new(a.asks(k)), files: RefCell::default() };
            let p = (a.run)(&cx, args)?;
            if !p.say.is_empty() {
                say.clone_from(&p.say);
            }
            if cx.ask.get() {
                self.approve(k, &say, gone)?;
                // Pendant l'attente, la clé a pu être retirée, mise en pause, ou perdre ce droit.
                let now = self.store().keys.into_iter().find(|x| x.id == k.id).filter(|x| x.trouble(history::now()).is_none() && a.level(x).is_some());
                now.ok_or_else(|| Fail::Right("Cette clé n'est plus valable.".into()))?;
            }
            // Un lien posé entre-temps ouvrirait un autre fichier que celui qui a été vérifié et montré.
            if !cx.files.borrow().iter().all(|f| same(f)) {
                return Err("Un de ces fichiers a changé de place depuis la demande : rien n'a été fait.".into());
            }
            Ok((p.go)(gone)?)
        })();
        self.note(k, &say, r.as_ref().err().map_or("", |e: &Fail| e.text()), !a.read || r.is_err());
        r
    }

    /// Ce qu'une clé peut faire, pour l'agent qui la reçoit.
    pub fn whoami(k: &Key) -> Value {
        let of = |l: u8| keys::RIGHTS.iter().filter(|r| k.level(r.id) == l).map(|r| r.name).collect::<Vec<_>>();
        json!({
            "cle": k.name,
            "autorise": of(keys::YES),
            "avec_accord_a_l_ecran": of(ASK),
            "refuse": of(NO),
            "expire": if k.expires == 0 { "jamais".into() } else { history::date(k.expires) },
            "demandes_par_minute": k.rate,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_swapped_file_is_noticed() {
        let d = std::env::temp_dir().join(format!("configmam-lien-{}", std::process::id()));
        std::fs::create_dir_all(d.join("vrai")).unwrap();
        std::fs::write(d.join("vrai/a.txt"), "a").unwrap();
        let r = real(&d.join("vrai/../vrai/a.txt")).unwrap();
        assert!(r.ends_with("vrai/a.txt") && !r.to_string_lossy().contains("..") && !r.to_string_lossy().starts_with(r"\\?") && same(&r));
        assert!(!same(&d.join("vrai/../vrai/a.txt")));
        std::fs::remove_file(&r).unwrap();
        assert!(!same(&r));
        std::fs::remove_dir_all(&d).unwrap();
    }
}
