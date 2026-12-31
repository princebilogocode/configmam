//! Modèles en ligne côté application : la même liste pour tous les écrans, et l'accès à leurs réglages.
//! L'envoi lui-même se fait dans le serveur local, à travers `csnuage`.

use super::*;
use cstudio::server::{ONLINE, Online};
use csnuage::{Config, Store, catalog, gate, make};
use std::sync::OnceLock;

pub fn store() -> &'static Store {
    static S: OnceLock<Store> = OnceLock::new();
    S.get_or_init(|| Store::new(base()))
}
pub fn is(id: &str) -> bool {
    id.starts_with(ONLINE)
}
/// « DeepSeek · deepseek-chat » pour un modèle en ligne, son nom tel quel sinon.
pub fn label(id: &str) -> String {
    gate::split(id).map_or_else(|| id.to_owned(), |(p, m)| format!("{} · {m}", p.name))
}
pub fn host(id: &str) -> &'static str {
    gate::split(id).map_or("", |x| x.0.name)
}

/// Un modèle de texte à choisir, de ce PC ou en ligne.
#[derive(Clone, Debug, Default)]
pub struct Choice {
    pub id: String,
    pub name: String,
    pub size: u64,
    pub sees: bool,
    pub prepared: bool,
    pub online: bool,
    /// Longueur de discussion d'un modèle en ligne ; pour les autres, celle des réglages.
    pub context: usize,
}

type Seen = (Arc<Config>, u64, Vec<Choice>);
static SEEN: Mutex<Option<Seen>> = Mutex::new(None);
static TURN: AtomicU64 = AtomicU64::new(0);
/// Une liste de modèles vient d'être reçue.
pub fn fresh() {
    TURN.fetch_add(1, Relaxed);
}
fn away() -> Vec<Choice> {
    let c = store().config();
    let turn = TURN.load(Relaxed);
    let mut g = lock(&SEEN);
    if let Some(s) = g.as_ref()
        && Arc::ptr_eq(&s.0, &c)
        && s.1 == turn
    {
        return s.2.clone();
    }
    let l: Vec<Choice> = gate::Gate::new(store().clone())
        .models()
        .iter()
        .map(|m| {
            let id = m["id"].as_str().unwrap_or("").to_owned();
            Choice { name: m["display_name"].as_str().unwrap_or(&id).into(), sees: m["vision"] == true, online: true, context: m["context"].as_u64().unwrap_or(0) as usize, id, ..Default::default() }
        })
        .collect();
    *g = Some((c, turn, l.clone()));
    l
}

impl Studio {
    /// Tous les modèles de texte utilisables, ceux de ce PC d'abord.
    pub fn choices(&self) -> Vec<Choice> {
        let mut l: Vec<Choice> = lock(&self.0.models).iter().map(|m| Choice { id: m.id.clone(), name: m.id.clone(), size: m.size, sees: m.mmproj.is_some(), prepared: m.prepared, ..Default::default() }).collect();
        l.extend(away());
        l
    }
}
/// Le premier souhait encore disponible, sinon un modèle de ce PC : un modèle en ligne ne se choisit jamais tout seul.
pub fn usual(l: &[Choice], wants: &[&str]) -> String {
    wants.iter().find_map(|w| l.iter().find(|m| m.id == *w)).or(l.iter().find(|m| !m.online)).map(|m| m.id.clone()).unwrap_or_default()
}

/// Enregistre une clé, puis demande la liste des modèles : c'est ce qui prouve qu'elle marche.
pub fn join(s: &Studio, p: &'static catalog::Provider, url: String, key: String) {
    s.start(&job(p.id), p.name, move |t| {
        t.note("Vérification de la clé");
        let st = store();
        if p.id == "perso" {
            csnuage::net::allowed(url.trim())?;
            st.change(|c| c.accounts.entry(p.id.into()).or_default().url = url.trim().trim_end_matches('/').into())?;
        }
        st.set_key(p, &key)?;
        let r = refresh_list(t, p);
        if r.is_err() {
            let _ = st.drop_key(p.id);
        }
        r
    });
}
pub fn job(id: &str) -> String {
    format!("api-{id}")
}
pub fn update(s: &Studio, p: &'static catalog::Provider) {
    s.start(&job(p.id), p.name, move |t| {
        t.note("Lecture de la liste des modèles");
        refresh_list(t, p)
    });
}
fn refresh_list(t: &Ticket, p: &'static catalog::Provider) -> Result<String, String> {
    let l = catalog::fetch(store(), p, t.halt())?;
    let picks = catalog::first_picks(p, &l);
    store().change(|c| {
        if let Some(a) = c.accounts.get_mut(p.id).filter(|a| a.models.is_empty()) {
            a.models = picks;
        }
    })?;
    fresh();
    Ok(if l.is_empty() { "La clé marche.".into() } else { format!("La clé marche : {} modèles.", l.len()) })
}

// ---------------------------------------------------------------- créations

/// Les fournisseurs prêts pour ce genre de création.
pub fn makers(kind: make::Kind) -> Vec<&'static catalog::Provider> {
    let c = store().config();
    if !c.open {
        return vec![];
    }
    catalog::PROVIDERS.iter().filter(|p| p.makes.contains(&kind) && c.account(p.id).is_some()).collect()
}
pub fn create_key(kind: make::Kind) -> &'static str {
    match kind {
        make::Kind::Image => "api image",
        make::Kind::Video => "api video",
        make::Kind::Music => "api musique",
        make::Kind::Voice => "api voix",
    }
}
fn took(s: f64) -> String {
    if s < 90.0 { format!("{s:.0} s") } else { video::duration(s) }
}
/// Crée puis range les fichiers. La tâche rend un chemin par ligne, puis la durée.
pub fn create(s: &Studio, kind: make::Kind, fields: Vec<make::Field>, o: make::Order) {
    s.start(create_key(kind), "Création en ligne", move |t| {
        let since = Instant::now();
        let made = make::make(store(), kind, &fields, &o, &|n| t.note(n), t.halt())?;
        let (to, name) = match kind {
            make::Kind::Image => (media::Kind::Image, "image"),
            make::Kind::Video => (media::Kind::Video, "video"),
            make::Kind::Music => (media::Kind::Music, "musique"),
            make::Kind::Voice => (media::Kind::Voice, "voix"),
        };
        let (dir, stamp) = (t.studio.out(to), media::stamp());
        let mut out = String::new();
        for (i, m) in made.iter().enumerate() {
            let f = dir.join(if i == 0 { format!("{name}-{stamp}.{}", m.ext) } else { format!("{name}-{stamp}-{}.{}", i + 1, m.ext) });
            csnuage::config::write(&f, &m.bytes)?;
            out += &format!("{}\n", f.display());
        }
        Ok(out + &took(since.elapsed().as_secs_f64()))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_goes_online_alone() {
        let far = Choice { id: "api/deepseek/x".into(), online: true, ..Default::default() };
        let near = Choice { id: "qwen".into(), ..Default::default() };
        assert_eq!(usual(&[far.clone()], &["", "parti"]), "");
        assert_eq!(usual(&[far.clone(), near.clone()], &["parti"]), "qwen");
        assert_eq!(usual(&[near, far], &["api/deepseek/x"]), "api/deepseek/x");
        assert!(label("api/deepseek/x") == "DeepSeek · x" && label("qwen") == "qwen" && host("api/claude/y") == "Claude");
    }
}
