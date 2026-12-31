//! Rangement des discussions : projets, dossiers, recherche, tri, corbeille et classement proposé.

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};

use super::chat::{Join, Talk};
use super::*;

/// Délai pendant lequel une suppression s'annule.
pub const REGRET: Duration = Duration::from_secs(8);
const DAY: i64 = 86_400_000;

pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

// ---------------------------------------------------------------- projets

#[derive(Clone, Serialize, Deserialize, Default, PartialEq, Debug)]
#[serde(default)]
pub struct Folder {
    pub id: u64,
    pub name: String,
    pub closed: bool,
}

#[derive(Clone, Serialize, Deserialize, Default, PartialEq, Debug)]
#[serde(default)]
pub struct Project {
    pub id: u64,
    pub name: String,
    pub color: u8,
    /// Consignes données au modèle dans toutes ses discussions.
    pub system: String,
    /// Modèle de ses discussions, vide pour celui des réglages.
    pub model: String,
    pub closed: bool,
    pub folders: Vec<Folder>,
}

#[derive(Clone, Copy, Serialize, Deserialize, Default, PartialEq, Debug)]
pub enum Sort {
    #[default]
    Active,
    Created,
    Name,
    Model,
}

/// Contenu de projets.json.
#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
#[serde(default)]
pub struct Shelf {
    pub projects: Vec<Project>,
    pub sort: Sort,
    /// Sections repliées.
    pub closed: Vec<String>,
}
impl Default for Shelf {
    fn default() -> Self {
        Shelf { projects: vec![], sort: Sort::Active, closed: vec!["archives".into()] }
    }
}

impl Shelf {
    fn read(root: &Path) -> Shelf {
        let file = root.join("projets.json");
        let Ok(b) = std::fs::read(&file) else { return Shelf::default() };
        serde_json::from_slice(&b).unwrap_or_else(|_| {
            // Illisible : gardé de côté plutôt qu'écrasé au prochain changement.
            let _ = std::fs::rename(&file, root.join("projets.abime.json"));
            Shelf::default()
        })
    }
    pub fn project(&self, id: u64) -> Option<&Project> {
        self.projects.iter().find(|p| p.id == id)
    }
    /// La place réelle d'une discussion : un projet ou un dossier disparu ne la cache jamais.
    pub fn place(&self, project: u64, folder: u64) -> (u64, u64) {
        match self.project(project) {
            Some(p) => (project, if p.folders.iter().any(|f| f.id == folder) { folder } else { 0 }),
            None => (0, 0),
        }
    }
    /// Projets par ordre alphabétique.
    pub fn sorted(&self) -> Vec<&Project> {
        let mut v: Vec<&Project> = self.projects.iter().collect();
        v.sort_by_cached_key(|p| (fold(&p.name), p.id));
        v
    }
}

// ---------------------------------------------------------------- index

/// Ce qu'on garde d'une discussion en mémoire, sans ses documents joints.
#[derive(Clone, Default)]
pub struct Entry {
    pub id: u64,
    pub title: String,
    pub project: u64,
    pub folder: u64,
    pub pinned: bool,
    pub archived: bool,
    pub active: u64,
    pub model: String,
    text: String,
    /// Titre et texte sans accents ni majuscules, caractère pour caractère.
    fold_title: String,
    fold_text: String,
    /// Début des questions, pour le classement proposé.
    asked: String,
}

/// L'extrait qui contient les mots cherchés, et leur position.
pub type Found = (String, Range<usize>);

impl Entry {
    pub fn new(t: &Talk) -> Entry {
        let text = t.msgs.iter().map(|m| m.text.as_str()).collect::<Vec<_>>().join("\n");
        let asked = t.msgs.iter().filter(|m| m.user).flat_map(|m| m.text.chars().chain(['\n'])).take(600).collect();
        Entry {
            id: t.id,
            title: t.title.clone(),
            project: t.project,
            folder: t.folder,
            pinned: t.pinned,
            archived: t.archived,
            active: t.active.max(t.id),
            model: t.msgs.iter().rev().find(|m| !m.model.is_empty()).map_or(&t.model, |m| &m.model).clone(),
            fold_title: fold(&t.title),
            fold_text: fold(&text),
            text,
            asked,
        }
    }
    pub fn name(&self) -> &str {
        if self.title.trim().is_empty() { "Sans titre" } else { &self.title }
    }
    /// `None` si un des mots manque ; sinon l'extrait, vide si tout est dans le titre.
    fn find(&self, query: &str) -> Option<Option<Found>> {
        if !query.split_whitespace().all(|w| self.fold_title.contains(w) || self.fold_text.contains(w)) {
            return None;
        }
        let at = |w: &str| self.fold_text.find(w).map(|b| (b, w.chars().count()));
        let hit = at(query).or_else(|| query.split_whitespace().filter_map(at).min());
        Some(hit.map(|(b, len)| self.excerpt(self.fold_text[..b].chars().count(), len)))
    }
    fn excerpt(&self, at: usize, len: usize) -> Found {
        let from = at.saturating_sub(16);
        let mut head: String = self.text.chars().skip(from).take(at - from).collect();
        if from > 0 {
            head = format!("…{}", head.split_once(char::is_whitespace).map_or(head.as_str(), |x| x.1));
        }
        let hit: String = self.text.chars().skip(at).take(len).collect();
        let tail: String = self.text.chars().skip(at + len).take(60).collect();
        let r = head.len()..head.len() + hit.len();
        // Un retour à la ligne et une espace occupent le même octet : la position reste juste.
        (format!("{head}{hit}{tail}").replace(['\n', '\r', '\t'], " "), r)
    }
}

/// Minuscules sans accents, un caractère pour un caractère.
pub fn fold(s: &str) -> String {
    s.chars()
        .map(|c| match c.to_lowercase().next().unwrap_or(c) {
            'à' | 'â' | 'ä' | 'á' | 'ã' | 'å' => 'a',
            'ç' => 'c',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'î' | 'ï' | 'í' | 'ì' => 'i',
            'ô' | 'ö' | 'ó' | 'ò' | 'õ' => 'o',
            'û' | 'ü' | 'ù' | 'ú' => 'u',
            'ÿ' => 'y',
            'ñ' => 'n',
            '’' => '\'',
            c => c,
        })
        .collect()
}

// ---------------------------------------------------------------- dates

/// Décalage de l'heure locale en millisecondes.
#[cfg(windows)]
fn offset() -> i64 {
    use windows::Win32::{Foundation::FILETIME, Storage::FileSystem::FileTimeToLocalFileTime};
    let t = 133_000_000_000_000_000i64 + now() as i64 % DAY * 10_000;
    let (a, mut b) = (FILETIME { dwLowDateTime: t as u32, dwHighDateTime: (t >> 32) as u32 }, FILETIME::default());
    // SAFETY: deux structures valides pendant l'appel.
    match unsafe { FileTimeToLocalFileTime(&a, &mut b) } {
        Ok(()) => (((b.dwHighDateTime as i64) << 32 | b.dwLowDateTime as i64) - t) / 10_000,
        Err(_) => 0,
    }
}

#[cfg(target_os = "macos")]
fn offset() -> i64 {
    // SAFETY: appels standard ; la structure locale est remplie par localtime_r.
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        tm.tm_gmtoff * 1000
    }
}
fn day(ms: u64) -> i64 {
    static OFF: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    (ms as i64 + OFF.get_or_init(offset)).div_euclid(DAY)
}

/// Année, mois et jour d'un nombre de jours depuis 1970.
fn civil(days: i64) -> (i64, usize, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m as usize, doy - (153 * mp + 2) / 5 + 1)
}
const MONTHS: [&str; 12] = ["janvier", "février", "mars", "avril", "mai", "juin", "juillet", "août", "septembre", "octobre", "novembre", "décembre"];

pub fn date(ms: u64) -> String {
    let (y, m, d) = civil(day(ms));
    format!("{} {} {y}", if d == 1 { "1er".into() } else { d.to_string() }, MONTHS[m - 1])
}

/// « 31 décembre 2026, 14:05 ».
pub fn moment(ms: u64) -> String {
    let min = (ms as i64 + offset()).rem_euclid(DAY) / 60_000;
    format!("{}, {:02}:{:02}", date(ms), min / 60, min % 60)
}
fn period(d: i64, today: i64) -> String {
    let ((y, m, _), (ty, tm, _)) = (civil(d), civil(today));
    match today - d {
        ..=0 => "Aujourd'hui".into(),
        1 => "Hier".into(),
        2..7 => "7 derniers jours".into(),
        _ if (y, m) == (ty, tm) => "Ce mois-ci".into(),
        _ => format!("{} {y}", capital(MONTHS[m - 1])),
    }
}
fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
}

// ---------------------------------------------------------------- liste affichée

#[derive(PartialEq, Debug)]
pub enum Row {
    /// Section repliable : clé, nom, nombre.
    Head(&'static str, &'static str, usize),
    Group(String),
    Project(u64, usize),
    Folder(u64, u64, usize),
    /// Position dans l'index, retrait, section, extrait trouvé.
    Talk { at: usize, depth: u8, part: u8, found: Option<Found> },
    Note(&'static str, u8),
}

fn build(entries: &[Entry], shelf: &Shelf, query: &str, today: i64) -> Vec<Row> {
    let mut order: Vec<usize> = (0..entries.len()).collect();
    let recent = |i: &usize| std::cmp::Reverse((entries[*i].active, entries[*i].id));
    match shelf.sort {
        Sort::Active => order.sort_by_key(recent),
        Sort::Created => order.sort_by_key(|i| std::cmp::Reverse(entries[*i].id)),
        Sort::Name => order.sort_by(|a, b| entries[*a].fold_title.cmp(&entries[*b].fold_title).then(recent(a).cmp(&recent(b)))),
        Sort::Model => order.sort_by_cached_key(|i| (entries[*i].model.is_empty(), fold(&entries[*i].model), recent(i))),
    }
    let mut out = vec![];
    let query = fold(query.trim());
    if !query.is_empty() {
        out.extend(order.iter().filter_map(|i| Some(Row::Talk { at: *i, depth: 0, part: 0, found: entries[*i].find(&query)? })));
        if out.is_empty() {
            out.push(Row::Note("Aucune discussion ne contient ces mots.", 0));
        }
        return out;
    }
    let open = |k: &str| !shelf.closed.iter().any(|c| c == k);
    let place: Vec<(u64, u64)> = entries.iter().map(|e| shelf.place(e.project, e.folder)).collect();
    let (archived, live): (Vec<usize>, Vec<usize>) = order.into_iter().partition(|i| entries[*i].archived);
    let talks = |out: &mut Vec<Row>, v: &[usize], depth, part| out.extend(v.iter().map(|i| Row::Talk { at: *i, depth, part, found: None }));

    let pinned: Vec<usize> = live.iter().copied().filter(|i| entries[*i].pinned).collect();
    if !pinned.is_empty() {
        out.push(Row::Head("epingles", "Épinglées", pinned.len()));
        if open("epingles") {
            talks(&mut out, &pinned, 0, 1);
        }
    }
    if !shelf.projects.is_empty() {
        out.push(Row::Head("projets", "Projets", shelf.projects.len()));
        for p in shelf.sorted().into_iter().filter(|_| open("projets")) {
            let of = |f: Option<u64>| live.iter().copied().filter(|i| place[*i].0 == p.id && f.is_none_or(|f| place[*i].1 == f)).collect::<Vec<_>>();
            let n = of(None).len();
            out.push(Row::Project(p.id, n));
            if p.closed {
                continue;
            }
            for f in &p.folders {
                let v = of(Some(f.id));
                out.push(Row::Folder(p.id, f.id, v.len()));
                if !f.closed {
                    talks(&mut out, &v, 2, 2);
                }
            }
            talks(&mut out, &of(Some(0)), 1, 2);
            if n == 0 && p.folders.is_empty() {
                out.push(Row::Note("Glisse une discussion ici", 1));
            }
        }
    }
    let mut last = None;
    for i in live.into_iter().filter(|i| place[*i].0 == 0 && !entries[*i].pinned) {
        let e = &entries[i];
        let g = match shelf.sort {
            Sort::Active => period(day(e.active), today),
            Sort::Created => period(day(e.id), today),
            Sort::Name => "Sans projet".into(),
            Sort::Model if e.model.is_empty() => "Sans modèle".into(),
            Sort::Model => e.model.clone(),
        };
        if last.as_ref() != Some(&g) {
            out.push(Row::Group(g.clone()));
            last = Some(g);
        }
        talks(&mut out, &[i], 0, 3);
    }
    if !archived.is_empty() {
        out.push(Row::Head("archives", "Archivées", archived.len()));
        if open("archives") {
            talks(&mut out, &archived, 0, 4);
        }
    }
    out
}

// ---------------------------------------------------------------- classement proposé

pub struct Group {
    pub name: String,
    /// Projet existant, ou 0 pour en créer un.
    pub to: u64,
    pub ids: Vec<u64>,
    pub on: bool,
}

/// Mots trop courants pour dire de quoi parle une discussion.
const DULL: &str = " avec dans pour comment quel quelle quels quelles pourquoi quand faire fais fait peux peut pouvez veux voudrais dois doit cette cela celui celle leur leurs mais nous vous sont etre etait avoir plus moins tres tout tous toute toutes sans sous entre aussi bien donne donner donnes explique expliquer ecris ecrire creer cree exemple exemples question questions reponse reponses merci bonjour salut aide aider besoin utiliser utilise chose choses simple petit petite grand grande nouveau nouvelle premier premiere deux trois quatre comme alors donc encore apres avant selon chaque autre autres quoi dont texte liste mots phrase phrases meilleur meilleure mieux difference trouver trouve mettre changer montre jour jours fois quelque quelques suis elle elles moi mon mes ton tes votre notre what when where which with this that from your have does make write explain please give create could would should about into using help need want they them there these those then than some more most like just only very also give best ";

/// Les mots parlants d'un texte : racine et forme écrite.
fn words(s: &str) -> BTreeMap<String, String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter_map(|w| {
            let f = fold(w);
            let acronym = w.len() == 3 && w.chars().all(char::is_uppercase);
            if !acronym && w.chars().count() < 4 || f.chars().all(|c| c.is_ascii_digit()) || DULL.contains(&format!(" {f} ")) {
                return None;
            }
            let root = if f.len() > 4 { f.trim_end_matches(['s', 'x']).to_owned() } else { f };
            Some((root, if acronym { w.to_owned() } else { w.to_lowercase() }))
        })
        .collect()
}

/// Regroupe les discussions sans projet qui partagent un mot : dans un projet dont le nom le contient,
/// sinon dans un nouveau, si le mot est dans deux titres ou dans trois discussions. Tout se passe ici, sans IA.
fn propose(entries: &[Entry], shelf: &Shelf) -> Vec<Group> {
    type Words = BTreeMap<String, String>;
    let mut left: Vec<(u64, Words, Words)> = entries
        .iter()
        .filter(|e| !e.archived && shelf.place(e.project, e.folder).0 == 0)
        .map(|e| {
            let title = words(&e.title);
            let mut all = words(&e.asked);
            all.extend(title.clone());
            (e.id, title, all)
        })
        .collect();
    left.sort_by_key(|x| std::cmp::Reverse(x.0));
    let mut out = vec![];
    for p in shelf.sorted() {
        let w = words(&p.name);
        let (yes, no) = left.into_iter().partition(|x| x.2.keys().any(|k| w.contains_key(k)));
        left = no;
        let ids: Vec<u64> = yes.iter().map(|x| x.0).collect();
        if !ids.is_empty() {
            out.push(Group { name: p.name.clone(), to: p.id, ids, on: true });
        }
    }
    while out.len() < 20 {
        let mut score = BTreeMap::<&str, (usize, usize)>::new();
        for (_, title, all) in &left {
            for k in all.keys() {
                let s = score.entry(k).or_default();
                *s = (s.0 + usize::from(title.contains_key(k)), s.1 + 1);
            }
        }
        // Un mot présent dans plus de la moitié des discussions ne les distingue pas.
        let most = if left.len() < 8 { usize::MAX } else { left.len() / 2 };
        // À égalité, le premier mot par ordre alphabétique : la même liste donne toujours la même proposition.
        let Some(best) = score.iter().filter(|(_, s)| (s.0 >= 2 || s.1 >= 3) && s.1 <= most).max_by_key(|(k, s)| (s.0 * 2 + s.1, std::cmp::Reverse(**k))).map(|x| x.0.to_string()) else { break };
        let (yes, no) = left.into_iter().partition::<Vec<_>, _>(|x| x.2.contains_key(&best));
        left = no;
        let mut forms = BTreeMap::<&str, usize>::new();
        for x in &yes {
            *forms.entry(&x.2[&best]).or_default() += 1;
        }
        let name = forms.iter().max_by_key(|x| x.1).map_or(String::new(), |x| capital(x.0));
        out.push(Group { name, to: 0, ids: yes.iter().map(|x| x.0).collect(), on: true });
    }
    out
}

// ---------------------------------------------------------------- disque

fn dir(root: &Path) -> PathBuf {
    root.join("discussions")
}
fn file(root: &Path, id: u64) -> PathBuf {
    dir(root).join(format!("{id}.json"))
}
fn parse(p: &Path) -> Option<Talk> {
    let mut t: Talk = serde_json::from_slice(&std::fs::read(p).ok()?).ok()?;
    if t.id == 0 {
        t.id = p.file_stem()?.to_str()?.parse().ok()?;
    }
    t.active = t.active.max(t.id); // les anciens fichiers n'ont que la date de création
    Some(t)
}
fn save(root: &Path, t: &Talk) -> Result<(), String> {
    let b = serde_json::to_vec(t).map_err(|e| e.to_string())?;
    write(&file(root, t.id), &b).map_err(|e| format!("Discussion impossible à enregistrer : {e}"))
}
/// Les fichiers d'une extension dans le dossier des discussions.
fn files(root: &Path, ext: &str) -> Vec<PathBuf> {
    std::fs::read_dir(dir(root)).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == ext)).collect()
}

pub fn markdown(t: &Talk, shelf: &Shelf) -> String {
    let mut s = format!("# {}\n\nCréée le {}, dernière activité le {}.\n", if t.title.is_empty() { "Sans titre" } else { &t.title }, date(t.id), date(t.active.max(t.id)));
    if let Some(p) = shelf.project(t.project) {
        s += &format!("Projet : {}", p.name);
        if let Some(f) = p.folders.iter().find(|f| f.id == t.folder) {
            s += &format!(", dossier {}", f.name);
        }
        s += "\n";
    }
    for m in &t.msgs {
        s += &if m.user { "\n## Question\n\n".to_owned() } else { format!("\n## Réponse{}\n\n", if m.model.is_empty() { String::new() } else { format!(" de {}", m.model) }) };
        for j in &m.joined {
            let n = match j {
                Join::Image(p) => p.file_name().unwrap_or_default().to_string_lossy().into_owned(),
                Join::Text { name, .. } => name.clone(),
            };
            s += &format!("Fichier joint : {n}\n\n");
        }
        s += m.text.trim();
        if !m.error.is_empty() {
            s += &format!("\n\nErreur : {}", m.error);
        }
        s += "\n";
    }
    s
}

/// Un nom accepté par Windows.
fn clean(s: &str) -> String {
    let t: String = s.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { ' ' } else { c }).take(80).collect();
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    let t = t.trim_matches(['.', ' ']);
    let base = t.split('.').next().unwrap_or("").to_ascii_uppercase();
    let taken = matches!(&base[..], "CON" | "PRN" | "AUX" | "NUL") || base.len() == 4 && (base.starts_with("COM") || base.starts_with("LPT"));
    if t.is_empty() { "Sans titre".into() } else if taken { format!("{t}_") } else { t.into() }
}
/// Le premier nom libre : « x », puis « x (2) ».
fn free(dir: &Path, name: &str, ext: &str) -> PathBuf {
    (1..).map(|i| dir.join(if i == 1 { format!("{name}{ext}") } else { format!("{name} ({i}){ext}") })).find(|p| !p.exists()).unwrap_or_default()
}

/// Écrit des discussions en Markdown dans `to` ; à plusieurs, rangées par projet et par dossier.
pub fn export(root: &Path, shelf: &Shelf, ids: &[u64], to: &Path) -> Result<PathBuf, String> {
    let err = |e: std::io::Error| format!("Export impossible : {e}");
    let top = if ids.len() == 1 { to.to_owned() } else { free(to, "Discussions CStudio", "") };
    let mut last = top.clone();
    for id in ids {
        let t = parse(&file(root, *id)).ok_or("Une discussion est illisible.")?;
        let mut d = top.clone();
        if let Some(p) = shelf.project(t.project).filter(|_| ids.len() > 1) {
            d.push(clean(&p.name));
            d.extend(p.folders.iter().find(|f| f.id == t.folder).map(|f| clean(&f.name)));
        }
        std::fs::create_dir_all(&d).map_err(err)?;
        last = free(&d, &clean(&t.title), ".md");
        std::fs::write(&last, markdown(&t, shelf)).map_err(err)?;
    }
    Ok(if ids.len() == 1 { last } else { top })
}

// ---------------------------------------------------------------- le tout

pub struct Trash {
    pub gone: Vec<Entry>,
    /// La discussion qui était ouverte.
    open: Option<Talk>,
    pub at: Instant,
}

type Cache = (String, u64, i64, Arc<Vec<Row>>);
type Job = Box<dyn FnOnce() -> Result<(), String> + Send>;

pub struct Book {
    root: PathBuf,
    pub entries: Vec<Entry>,
    pub shelf: Shelf,
    /// Change à chaque modification : la liste affichée n'est refaite qu'à ce moment.
    rev: u64,
    cache: Option<Cache>,
    loading: Option<Receiver<Entry>>,
    pub trash: Option<Trash>,
    /// Écritures faites dans l'ordre par un seul fil : l'interface n'attend pas le disque.
    work: Sender<Job>,
    trouble: Arc<Mutex<Option<String>>>,
}

impl Drop for Book {
    fn drop(&mut self) {
        self.empty_trash();
    }
}

impl Book {
    /// Les projets tout de suite, les discussions hors du fil d'affichage.
    pub fn open(root: PathBuf, ready: impl Fn() + Send + Clone + 'static) -> Book {
        let (tx, rx) = channel();
        let (r, repaint) = (root.clone(), ready.clone());
        std::thread::spawn(move || {
            for p in files(&r, "supprime").iter().chain(&files(&r, "tmp")) {
                let _ = std::fs::remove_file(p);
            }
            let mut all = files(&r, "json");
            all.sort_by(|a, b| b.cmp(a)); // les plus récentes d'abord
            for t in all.iter().filter_map(|p| parse(p)) {
                if tx.send(Entry::new(&t)).is_err() {
                    return;
                }
                repaint();
            }
            drop(tx);
            repaint();
        });
        let (work, jobs) = channel::<Job>();
        let trouble = Arc::<Mutex<Option<String>>>::default();
        let t = trouble.clone();
        std::thread::spawn(move || {
            for j in jobs {
                if let Err(e) = j() {
                    *lock(&t) = Some(e);
                    ready();
                }
            }
        });
        Book { shelf: Shelf::read(&root), root, entries: vec![], rev: 0, cache: None, loading: Some(rx), trash: None, work, trouble }
    }
    fn later(&self, f: impl FnOnce() -> Result<(), String> + Send + 'static) {
        let _ = self.work.send(Box::new(f));
    }
    /// Attend la fin des écritures en cours.
    pub fn flush(&self) {
        let (tx, rx) = channel();
        self.later(move || {
            let _ = tx.send(());
            Ok(())
        });
        let _ = rx.recv();
    }
    /// L'erreur d'une écriture passée, à montrer une fois.
    pub fn trouble(&self) -> Option<String> {
        lock(&self.trouble).take()
    }
    pub fn loading(&self) -> bool {
        self.loading.is_some()
    }
    /// À appeler à chaque image : reçoit la liste lue et vide la corbeille à temps.
    pub fn tick(&mut self) {
        while let Some(r) = &self.loading {
            match r.try_recv() {
                Ok(e) => {
                    if self.entry(e.id).is_none() {
                        self.entries.push(e);
                        self.rev += 1;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => self.loading = None,
            }
        }
        if self.trash.as_ref().is_some_and(|t| t.at.elapsed() > REGRET) {
            self.empty_trash();
        }
    }
    pub fn rows(&mut self, query: &str) -> Arc<Vec<Row>> {
        let today = day(now());
        if let Some((q, r, d, v)) = &self.cache
            && (q.as_str(), *r, *d) == (query, self.rev, today)
        {
            return v.clone();
        }
        let v = Arc::new(build(&self.entries, &self.shelf, query, today));
        self.cache = Some((query.into(), self.rev, today, v.clone()));
        v
    }
    pub fn propose(&self) -> Vec<Group> {
        propose(&self.entries, &self.shelf)
    }
    pub fn entry(&self, id: u64) -> Option<&Entry> {
        self.entries.iter().find(|e| e.id == id)
    }
    pub fn load(&self, id: u64) -> Option<Talk> {
        self.flush();
        parse(&file(&self.root, id))
    }
    /// Un identifiant neuf, qui donne aussi la date de création.
    fn fresh(&self) -> u64 {
        let mut id = now();
        while self.entry(id).is_some() || self.shelf.projects.iter().any(|p| p.id == id || p.folders.iter().any(|f| f.id == id)) {
            id += 1;
        }
        id
    }

    /// Enregistre une discussion entière.
    pub fn put(&mut self, t: &Talk) {
        let (root, copy) = (self.root.clone(), t.clone());
        self.later(move || save(&root, &copy));
        let e = Entry::new(t);
        match self.entries.iter_mut().find(|x| x.id == t.id) {
            Some(x) => *x = e,
            None => self.entries.push(e),
        }
        self.rev += 1;
    }
    /// Change le nom ou le rangement de plusieurs discussions, dont peut-être celle ouverte. L'index suit tout de suite ;
    /// chaque fichier est relu avant d'être réécrit, car l'index n'a pas tout.
    pub fn edit(&mut self, ids: &[u64], open: &mut Talk, f: impl Fn(&mut Talk) + Send + 'static) {
        if ids.contains(&open.id) {
            f(open);
        }
        for e in self.entries.iter_mut().filter(|e| ids.contains(&e.id)) {
            let mut t = Talk { title: std::mem::take(&mut e.title), project: e.project, folder: e.folder, pinned: e.pinned, archived: e.archived, ..Default::default() };
            f(&mut t);
            e.fold_title = fold(&t.title);
            (e.title, e.project, e.folder, e.pinned, e.archived) = (t.title, t.project, t.folder, t.pinned, t.archived);
        }
        self.rev += 1;
        let (root, ids) = (self.root.clone(), ids.to_vec());
        self.later(move || {
            let mut bad = Ok(());
            for id in ids {
                let r = parse(&file(&root, id)).ok_or_else(|| "Une discussion est illisible, elle n'a pas été modifiée.".into()).and_then(|mut t| {
                    f(&mut t);
                    save(&root, &t)
                });
                bad = bad.and(r);
            }
            bad
        });
    }
    pub fn copy(&mut self, id: u64) -> Result<(), String> {
        let mut t = self.load(id).ok_or("Discussion illisible.")?;
        t.id = self.fresh();
        (t.active, t.pinned) = (t.id, false);
        t.title += " (copie)";
        self.put(&t);
        Ok(())
    }

    /// Met de côté ; `restore` annule tant que la corbeille n'est pas vidée.
    pub fn remove(&mut self, ids: &[u64], open: &mut Talk) -> Result<(), String> {
        self.empty_trash();
        self.flush();
        let mut t = Trash { gone: vec![], open: None, at: Instant::now() };
        let mut bad = Ok(());
        for id in ids {
            let f = file(&self.root, *id);
            if let Err(e) = std::fs::rename(&f, f.with_extension("supprime")) {
                bad = Err(format!("Suppression impossible : {e}"));
                continue;
            }
            if let Some(i) = self.entries.iter().position(|e| e.id == *id) {
                t.gone.push(self.entries.remove(i));
            }
            if open.id == *id {
                t.open = Some(std::mem::replace(open, Talk::new()));
            }
        }
        if !t.gone.is_empty() {
            self.trash = Some(t);
        }
        self.rev += 1;
        bad
    }
    pub fn restore(&mut self, open: &mut Talk) {
        let Some(t) = self.trash.take() else { return };
        for e in t.gone {
            let f = file(&self.root, e.id);
            if std::fs::rename(f.with_extension("supprime"), &f).is_ok() {
                self.entries.push(e);
            }
        }
        if let Some(t) = t.open.filter(|_| open.msgs.is_empty()) {
            *open = t;
        }
        self.rev += 1;
    }
    pub fn empty_trash(&mut self) {
        self.flush();
        for e in self.trash.take().into_iter().flat_map(|t| t.gone) {
            let _ = std::fs::remove_file(file(&self.root, e.id).with_extension("supprime"));
        }
    }
    /// Efface toutes les discussions pour de bon ; les projets restent.
    pub fn erase(&mut self) -> Result<(), String> {
        (self.trash, self.loading) = (None, None);
        self.flush();
        let mut bad = Ok(());
        for p in ["json", "supprime", "tmp"].iter().flat_map(|x| files(&self.root, x)) {
            if let Err(e) = std::fs::remove_file(&p) {
                bad = Err(format!("{} : {e}", p.display()));
            }
        }
        self.entries = files(&self.root, "json").iter().filter_map(|p| parse(p)).map(|t| Entry::new(&t)).collect();
        self.rev += 1;
        bad
    }

    pub fn change(&mut self, f: impl FnOnce(&mut Shelf)) {
        f(&mut self.shelf);
        self.rev += 1;
        let (to, b) = (self.root.join("projets.json"), serde_json::to_vec_pretty(&self.shelf));
        self.later(move || write(&to, &b.map_err(|e| e.to_string())?).map_err(|e| format!("Projets impossibles à enregistrer : {e}")));
    }
    /// Ajoute ou remplace un projet. Les discussions d'un dossier retiré restent dans le projet. Rend son identifiant.
    pub fn set_project(&mut self, mut p: Project, open: &mut Talk) -> u64 {
        p.name = p.name.trim().to_owned();
        if p.id == 0 {
            p.id = self.fresh();
        }
        let next = self.fresh().max(p.id) + 1;
        for (id, f) in (next..).zip(p.folders.iter_mut().filter(|f| f.id == 0)) {
            f.id = id;
        }
        p.folders.retain(|f| !f.name.trim().is_empty());
        let id = p.id;
        let gone: Vec<u64> = self.shelf.project(id).map_or(vec![], |old| old.folders.iter().map(|f| f.id).filter(|f| !p.folders.iter().any(|x| x.id == *f)).collect());
        self.change(|s| match s.projects.iter_mut().find(|x| x.id == id) {
            Some(x) => *x = p,
            None => s.projects.push(p),
        });
        let ids: Vec<u64> = self.entries.iter().filter(|e| e.project == id && gone.contains(&e.folder)).map(|e| e.id).collect();
        self.edit(&ids, open, |t| t.folder = 0);
        id
    }
    /// Retire un projet, jamais ses discussions : elles redeviennent sans projet.
    pub fn drop_project(&mut self, id: u64, open: &mut Talk) {
        let ids: Vec<u64> = self.entries.iter().filter(|e| e.project == id).map(|e| e.id).collect();
        if open.project == id {
            (open.project, open.folder) = (0, 0); // peut-être pas encore enregistrée
        }
        self.edit(&ids, open, |t| (t.project, t.folder) = (0, 0));
        self.change(|s| s.projects.retain(|p| p.id != id));
    }
}

#[cfg(test)]
mod tests {
    use super::super::chat::Msg;
    use super::*;

    fn book(name: &str) -> Book {
        let root = std::env::temp_dir().join(format!("cstudio-histo-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(dir(&root)).unwrap();
        ready(root)
    }
    /// Comme au lancement suivant : tout est relu du disque.
    fn ready(root: PathBuf) -> Book {
        let mut b = Book::open(root, || {});
        while b.loading() {
            b.tick();
            std::thread::sleep(Duration::from_millis(1));
        }
        b
    }
    fn again(b: &Book) -> Book {
        b.flush();
        ready(b.root.clone())
    }
    fn wipe(b: Book) {
        b.flush();
        std::fs::remove_dir_all(&b.root).unwrap();
    }
    fn talk(id: u64, title: &str, text: &str) -> Talk {
        Talk { id, title: title.into(), active: id, msgs: vec![Msg { user: true, text: text.into(), ..Default::default() }], ..Default::default() }
    }
    fn titles(b: &mut Book, q: &str) -> Vec<String> {
        let rows = b.rows(q);
        rows.iter().map(|r| match r {
            Row::Talk { at, .. } => b.entries[*at].title.clone(),
            Row::Head(_, n, _) | Row::Note(n, _) => format!("[{n}]"),
            Row::Group(n) => format!("[{n}]"),
            Row::Project(..) => "[projet]".into(),
            Row::Folder(..) => "[dossier]".into(),
        }).collect()
    }

    #[test]
    fn reads_old_files() {
        let b = book("ancien");
        let old = r#"{"id":1700000000000,"title":"Ma vieille discussion","code":true,"msgs":[{"user":true,"text":"Bonjour","think":"","joined":[{"Text":{"name":"a.txt","text":"contenu"}}],"speed":0.0,"model":"","error":"","part":0.0},{"user":false,"text":"Salut","think":"hum","joined":[],"speed":12.5,"model":"qwen3-4b","error":"","part":1.0}]}"#;
        std::fs::write(file(&b.root, 1700000000000), old).unwrap();
        std::fs::write(dir(&b.root).join("abime.json"), "{").unwrap();
        let mut b = again(&b);
        assert_eq!(b.entries.len(), 1);
        let e = &b.entries[0];
        assert!(e.active == 1700000000000 && e.model == "qwen3-4b" && !e.pinned && !e.archived && e.project == 0);
        // Un simple rangement ne perd rien du contenu et ne compte pas comme une activité.
        b.edit(&[1700000000000], &mut Talk::new(), |t| t.pinned = true);
        let t = b.load(1700000000000).unwrap();
        assert!(t.pinned && t.code && t.active == t.id && t.msgs.len() == 2 && t.msgs[1].think == "hum" && t.msgs[1].speed == 12.5);
        assert_eq!(t.msgs[0].joined, [Join::Text { name: "a.txt".into(), text: "contenu".into() }]);
        wipe(b);
    }

    #[test]
    fn deleting_a_project_keeps_its_discussions() {
        let mut b = book("projet");
        let mut open = talk(2, "ouverte", "x");
        let p = b.set_project(Project { name: " Mémoire ".into(), folders: vec![Folder { name: "Notes".into(), ..Default::default() }], ..Default::default() }, &mut open);
        let f = b.shelf.project(p).unwrap().folders[0].id;
        assert!(b.shelf.project(p).unwrap().name == "Mémoire" && f != 0 && f != p);
        for (id, arch) in [(1, false), (2, false), (3, true)] {
            b.put(&Talk { project: p, folder: f, archived: arch, ..talk(id, "t", "x") });
        }
        (open.project, open.folder) = (p, f);
        b.drop_project(p, &mut open);
        assert!(b.shelf.projects.is_empty() && open.project == 0);
        let mut b = again(&b);
        assert!(b.entries.len() == 3 && b.entries.iter().all(|e| e.project == 0 && e.folder == 0));
        // Même si projets.json disparaît, une discussion rangée reste visible.
        b.edit(&[1], &mut open, |t| t.project = 99);
        assert!(titles(&mut b, "").iter().filter(|t| *t == "t").count() == 2);
        wipe(b);
    }

    #[test]
    fn removing_a_folder_keeps_the_project() {
        let mut b = book("dossier");
        let mut open = Talk::new();
        let p = b.set_project(Project { name: "P".into(), folders: vec![Folder { name: "A".into(), ..Default::default() }], ..Default::default() }, &mut open);
        let mut project = b.shelf.project(p).unwrap().clone();
        b.put(&Talk { project: p, folder: project.folders[0].id, ..talk(1, "t", "x") });
        project.folders.clear();
        b.set_project(project, &mut open);
        let t = b.load(1).unwrap();
        assert!(t.project == p && t.folder == 0);
        wipe(b);
    }

    #[test]
    fn deletes_with_regret() {
        let mut b = book("corbeille");
        for i in 1..=3 {
            b.put(&talk(i, "t", "x"));
        }
        let mut open = b.load(2).unwrap();
        b.remove(&[1, 2], &mut open).unwrap();
        assert!(b.entries.len() == 1 && open.msgs.is_empty() && b.load(1).is_none());
        b.restore(&mut open);
        assert!(b.entries.len() == 3 && open.id == 2 && b.load(1).is_some());
        b.remove(&[1], &mut open).unwrap();
        b.empty_trash();
        assert!(files(&b.root, "supprime").is_empty() && again(&b).entries.len() == 2);
        b.erase().unwrap();
        assert!(again(&b).entries.is_empty());
        wipe(b);
    }

    #[test]
    fn sorts_groups_and_searches() {
        let mut b = book("tri");
        let t = now();
        let d = DAY as u64;
        for (id, title, text) in [(t, "Zèbre", "Les élèves de Bobo"), (t - d, "abricot", "rien"), (t - 3 * d, "Mangue", "rien"), (t - 400 * d, "Vieux", "Le trésorier est Awa.\nFin")] {
            b.put(&talk(id, title, text));
        }
        let v = titles(&mut b, "");
        assert_eq!(v[..6], ["[Aujourd'hui]", "Zèbre", "[Hier]", "abricot", "[7 derniers jours]", "Mangue"]);
        assert!(v[6].starts_with('[') && v[6].len() > 8 && v[7] == "Vieux");
        // Une réponse récente remonte la discussion, sauf si on trie par création.
        let mut old = b.load(t - 400 * d).unwrap();
        old.active = t + 1;
        b.put(&old);
        assert_eq!(titles(&mut b, "")[1], "Vieux");
        b.change(|s| s.sort = Sort::Created);
        assert_eq!(titles(&mut b, "")[1], "Zèbre");
        b.change(|s| s.sort = Sort::Name);
        assert_eq!(titles(&mut b, ""), ["[Sans projet]", "abricot", "Mangue", "Vieux", "Zèbre"]);
        // Sans tenir compte des accents ni des majuscules, dans le texte comme dans le titre.
        assert_eq!(titles(&mut b, "ELEVES"), ["Zèbre"]);
        assert_eq!(titles(&mut b, "zebre bobo"), ["Zèbre"]);
        assert_eq!(titles(&mut b, "introuvable"), ["[Aucune discussion ne contient ces mots.]"]);
        let r = b.rows("tresorier est");
        let Row::Talk { found: Some((s, at)), .. } = &r[0] else { panic!() };
        assert_eq!((&s[at.clone()], s.as_str()), ("trésorier est", "Le trésorier est Awa. Fin"));
        wipe(b);
    }

    #[test]
    fn names_periods() {
        let today = 20_815; // 28 décembre 2026
        assert_eq!(civil(today), (2026, 12, 28));
        assert_eq!((civil(0), civil(11_016)), ((1970, 1, 1), (2000, 2, 29)));
        assert_eq!([-1, 0, 1, 2, 6, 7, 27, 28, 400].map(|n| period(today - n, today)), ["Aujourd'hui", "Aujourd'hui", "Hier", "7 derniers jours", "7 derniers jours", "Ce mois-ci", "Ce mois-ci", "Novembre 2026", "Novembre 2025"]);
    }

    #[test]
    fn proposes_the_same_groups_each_time() {
        let mut b = book("classement");
        for (i, (title, text)) in [("Factures de mars", ""), ("Relancer une facture", ""), ("Recette du riz gras", ""), ("Courrier", "Écris une lettre au jardin"), ("Plan", "Que planter au jardin ?"), ("Sol", "La terre du jardin est sèche"), ("Tri en SQL", "")].iter().enumerate() {
            b.put(&talk(i as u64 + 1, title, text));
        }
        let p = b.set_project(Project { name: "Bases SQL".into(), ..Default::default() }, &mut Talk::new());
        let g = b.propose();
        let v: Vec<_> = g.iter().map(|g| (g.name.as_str(), g.to, g.ids.as_slice())).collect();
        assert_eq!(v, [("Bases SQL", p, &[7][..]), ("Factures", 0, &[2, 1]), ("Jardin", 0, &[6, 5, 4])]);
        wipe(b);
    }

    #[test]
    fn exports_markdown() {
        let mut b = book("export");
        let p = b.set_project(Project { name: "A/B".into(), ..Default::default() }, &mut Talk::new());
        b.put(&Talk { project: p, ..talk(1, "Quoi : ça ?", "Dis-moi") });
        b.put(&Talk { project: p, ..talk(2, "Quoi : ça ?", "Encore") });
        let to = b.root.join("sortie");
        b.flush();
        let one = export(&b.root, &b.shelf, &[1], &to).unwrap();
        assert_eq!(one, to.join("Quoi ça.md"));
        assert!(std::fs::read_to_string(one).unwrap().contains("## Question\n\nDis-moi"));
        let all = export(&b.root, &b.shelf, &[1, 2], &to).unwrap();
        assert!(all.join("A B").join("Quoi ça (2).md").is_file());
        assert_eq!((clean("con"), clean("..")), ("con_".into(), "Sans titre".into()));
        wipe(b);
    }
}
