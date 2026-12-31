//! Clés d'accès : ce que chacune peut faire, jusqu'à quand, et à quel rythme.
//! Une clé n'est montrée qu'à sa création. Seule son empreinte est gardée : le fichier ne permet pas de la retrouver.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::studio::{self, history};

/// Ce qu'une clé peut faire d'un droit : rien, avec l'accord de l'utilisateur à l'écran, ou librement.
pub const NO: u8 = 0;
pub const ASK: u8 = 1;
pub const YES: u8 = 2;

pub struct Right {
    pub id: &'static str,
    pub name: &'static str,
    pub what: &'static str,
    /// Change ou montre quelque chose de sensible : « Avec mon accord » est alors proposé.
    pub risky: bool,
}
const fn r(id: &'static str, name: &'static str, what: &'static str, risky: bool) -> Right {
    Right { id, name, what, risky }
}
pub static RIGHTS: &[Right] = &[
    r("etat", "Voir l'ordinateur", "Matériel, mémoire, logiciels ouverts et installés, démarrage automatique.", false),
    r("fenetre", "Ouvrir configmam", "L'ouvrir s'il est fermé, changer de page, le fermer.", false),
    r("discuter", "Discuter avec tes modèles", "Poser des questions aux modèles installés dans CStudio.", false),
    r("en_ligne", "Se servir de tes modèles en ligne", "Payants, et la demande sort de l'ordinateur, données personnelles cachées. Sans effet si l'option est fermée dans CStudio.", true),
    r("creer", "Créer", "Images, vidéos, musiques, chansons, voix et transcriptions.", false),
    r("historique", "Lire tes discussions", "Tout ce que tu as écrit à tes modèles, et leurs réponses.", true),
    r("fichiers", "Lire tes fichiers", "Joindre à une demande un document, une image ou un son de l'ordinateur.", true),
    r("ranger", "Ranger tes discussions", "Projets, dossiers, noms, archives et suppression.", true),
    r("reglages", "Changer les réglages de CStudio", "Modèle habituel, mémoire, calcul, réponses. Jamais les dossiers.", true),
    r("installer", "Installer des modèles et des logiciels d'IA", "Télécharge plusieurs gigaoctets et occupe le disque.", true),
    r("supprimer", "Supprimer des modèles", "Efface leurs fichiers du disque.", true),
    r("ouvrir", "Ouvrir d'autres logiciels", "Ollama, LM Studio, ou un agent de code branché sur CStudio.", true),
    r("memoire", "Libérer la mémoire", "Machines virtuelles, WSL et démarrage automatique.", true),
    r("arreter", "Fermer et arrêter des logiciels", "Le travail non enregistré dans ces logiciels peut être perdu.", true),
    r("desinstaller", "Désinstaller des logiciels", "Et mettre leurs restes à la Corbeille.", true),
];
pub fn right(id: &str) -> Option<&'static Right> {
    RIGHTS.iter().find(|r| r.id == id)
}

/// Points de départ proposés à la création.
pub const PROFILES: [(&str, &str); 4] = [
    ("Observer", "Regarde l'ordinateur, ne change rien."),
    ("Créer", "Discute et crée avec tes modèles, sans toucher au reste."),
    ("Tout, avec mon accord", "Peut tout demander. Une fenêtre te consulte avant ce qui modifie ton ordinateur."),
    ("Tout, sans demander", "Agit seul, suppressions et désinstallations comprises."),
];
pub fn profile(i: usize) -> BTreeMap<String, u8> {
    let level = |r: &Right| match i {
        0 => if r.id == "etat" { YES } else { NO },
        1 => if ["etat", "fenetre", "discuter", "creer"].contains(&r.id) { YES } else { NO },
        2 => if r.risky { ASK } else { YES },
        _ => YES,
    };
    RIGHTS.iter().map(|r| (r.id.to_owned(), level(r))).collect()
}

#[derive(Clone, Serialize, Deserialize, Default, Debug)]
#[serde(default)]
pub struct Key {
    pub id: String,
    pub name: String,
    hash: String,
    /// Les derniers caractères, pour la reconnaître dans la liste.
    pub hint: String,
    pub rights: BTreeMap<String, u8>,
    pub created: u64,
    /// En millisecondes depuis 1970 ; 0 : jamais.
    pub expires: u64,
    pub paused: bool,
    /// Demandes par minute.
    pub rate: u32,
    pub last: u64,
    pub uses: u64,
}

impl Key {
    /// Un droit absent, inconnu ou illisible vaut « non ». « Avec accord » n'existe pas partout : il devient alors « non » aussi.
    pub fn level(&self, id: &str) -> u8 {
        match (right(id), self.rights.get(id).copied()) {
            (Some(_), Some(YES)) => YES,
            (Some(r), Some(ASK)) if r.risky => ASK,
            _ => NO,
        }
    }
    pub fn expired(&self, now: u64) -> bool {
        self.expires > 0 && now >= self.expires
    }
    /// Pourquoi elle est refusée, si elle l'est.
    pub fn trouble(&self, now: u64) -> Option<&'static str> {
        if self.paused {
            Some("Cette clé est en pause. L'utilisateur peut la réactiver dans configmam, page « API et agents ».")
        } else if self.expired(now) {
            Some("Cette clé a expiré. L'utilisateur peut la prolonger ou en créer une autre dans configmam, page « API et agents ».")
        } else {
            None
        }
    }
}

pub fn sha(b: &[u8]) -> Option<String> {
    let mut h = crate::win::Sha::new()?;
    h.add(b);
    Some(h.end()).filter(|h| h.len() == 64)
}

/// Même durée quel que soit l'endroit où les deux textes diffèrent.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

pub const PORT: u16 = 11600;

/// Ce qui est écrit sur le disque.
#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(default)]
pub struct Store {
    pub on: bool,
    pub port: u16,
    pub keys: Vec<Key>,
}
impl Default for Store {
    fn default() -> Self {
        Store { on: false, port: PORT, keys: vec![] }
    }
}

fn file() -> PathBuf {
    studio::base().join("acces.json")
}

impl Store {
    /// Un fichier absent ou abîmé ferme l'accès au lieu de l'ouvrir.
    pub fn read() -> Store {
        let mut s: Store = std::fs::read(file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        if s.port < 1024 {
            s.port = PORT;
        }
        s.keys.retain(|k| k.hash.len() == 64);
        s
    }
    pub fn write(&self) -> Result<(), String> {
        let b = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        studio::write(&file(), &b).map_err(|e| format!("Les clés n'ont pas pu être enregistrées : {e}"))
    }
    /// Crée une clé et la rend en clair, une seule fois.
    pub fn create(&mut self, mut k: Key) -> Result<String, String> {
        let mut b = [0u8; 32];
        if !crate::win::random(&mut b) {
            return Err("Le système n'a pas donné de hasard : aucune clé n'a été créée.".into());
        }
        let text = format!("cfm_{}", studio::chat::base64(&b).trim_end_matches('=').replace('+', "-").replace('/', "_"));
        k.hash = sha(text.as_bytes()).ok_or("L'empreinte de la clé n'a pas pu être calculée.")?;
        k.id = k.hash[..12].to_owned();
        k.hint = text[text.len() - 4..].to_owned();
        k.created = history::now();
        k.rate = k.rate.clamp(1, 6000);
        self.keys.push(k);
        Ok(text)
    }
    pub fn find(&self, text: &str) -> Option<&Key> {
        if !text.starts_with("cfm_") || text.len() > 100 {
            return None;
        }
        let h = sha(text.as_bytes())?;
        self.keys.iter().find(|k| same(&k.hash, &h))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_opens_only_what_was_ticked() {
        let mut s = Store::default();
        let text = s.create(Key { name: "essai".into(), rights: [("etat", YES), ("arreter", ASK), ("creer", ASK), ("tout", YES), ("ranger", 9)].map(|(a, b)| (a.to_owned(), b)).into(), ..Default::default() }).unwrap();
        assert!(text.len() == 47 && !serde_json::to_string(&s).unwrap().contains(&text[4..]));
        let k = s.find(&text).unwrap();
        assert_eq!(["etat", "arreter", "creer", "tout", "ranger", "discuter"].map(|r| k.level(r)), [YES, ASK, NO, NO, NO, NO]);
        for bad in ["", "cfm_", &text[..46], &format!("{text}x"), &text.to_uppercase()] {
            assert!(s.find(bad).is_none(), "{bad}");
        }
        assert_ne!(s.create(Key::default()).unwrap(), text);
    }

    #[test]
    fn expiry_and_pause_close_the_key() {
        let k = Key { expires: 1000, ..Default::default() };
        assert!(k.trouble(999).is_none() && k.trouble(1000).unwrap().contains("expiré"));
        assert!(Key { paused: true, ..k }.trouble(1).unwrap().contains("pause"));
        assert!(Key::default().trouble(u64::MAX).is_none());
    }

    #[test]
    fn profiles_give_no_more_than_they_say() {
        let of = |i| Key { rights: profile(i), ..Default::default() };
        assert_eq!(RIGHTS.iter().filter(|r| of(0).level(r.id) != NO).count(), 1);
        assert!(RIGHTS.iter().filter(|r| r.risky).all(|r| of(1).level(r.id) == NO && of(2).level(r.id) == ASK && of(3).level(r.id) == YES));
    }
}
