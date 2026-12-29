//! Les modèles conseillés sur un téléphone, et ce qu'un téléphone peut en faire.

use serde::{Deserialize, Serialize};

pub const TEXT: &str = "texte";
pub const VOICE: &str = "voix";
pub const IMAGE: &str = "image";

/// Un fichier à recevoir : son nom sur le téléphone, son adresse, sa taille et son empreinte.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Part {
    pub nom: String,
    pub adresse: String,
    pub taille: u64,
    pub sha256: String,
}

/// La fiche d'un modèle. Celles des modèles trouvés sur Hugging Face sont gardées à côté de leurs fichiers.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Card {
    pub id: String,
    pub nom: String,
    pub description: String,
    pub genre: String,
    pub depot: String,
    pub fichiers: Vec<Part>,
    /// Pour dessiner : nombre d'étapes, fidélité à la description, méthode LCM.
    pub etapes: usize,
    pub guide: f32,
    pub lcm: bool,
    /// Texte sans censure : conseillé à part, jamais à la place d'un autre.
    pub libre: bool,
}
impl Card {
    pub fn size(&self) -> u64 {
        self.fichiers.iter().map(|p| p.taille).sum()
    }
}

/// Du plus au moins conseillé, le sans censure en dernier : nom, ce qu'on en attend, taille, empreinte, dépôt, version, fichier. Chaque adresse
/// désigne une version précise : l'empreinte ne changera pas sous nos pieds. Tous sous licence Apache 2.0.
type Row = (&'static str, &'static str, &'static str, u64, &'static str, &'static str, &'static str, &'static str);
const TEXTS: &[Row] = &[
    (
        "bonsai-2-4b", "Bonsai 2 4B", "Le meilleur équilibre : des réponses claires pour sa taille.", 1_274_642_176, "0acf517de1dc3d85c403a60df6b8b07a4878ac174f368d4390be98406a4d6c0d",
        "prism-ml/Ternary-Bonsai-2-4B-gguf", "50ebba61be85e5be07e8083db468ace0fc1bac43", "Ternary-Bonsai-2-4B-PQ2_0-MTP-Q8_0.gguf",
    ),
    (
        "qwen3.5-2b", "Qwen 3.5 2B", "Des réponses courtes, à l'aise en plusieurs langues.", 1_280_835_840, "aaf42c8b7c3cab2bf3d69c355048d4a0ee9973d48f16c731c0520ee914699223",
        "unsloth/Qwen3.5-2B-GGUF", "f6d5376be1edb4d416d56da11e5397a961aca8ae", "Qwen3.5-2B-Q4_K_M.gguf",
    ),
    (
        "bonsai-2-2b", "Bonsai 2 2B", "Le plus rapide et le plus léger. Son français est approximatif.", 517_312_992, "d5f01a4ecaf49239653308ee732ad1a0c5f802c0ddb997549fc7b694c8b45928",
        "prism-ml/Ternary-Bonsai-2-2B-gguf", "a6032a5089ac27e96be3a80c7b42d1ad0bd89887", "Ternary-Bonsai-2-2B-PQ2_0.gguf",
    ),
    (
        "qwen3.5-4b", "Qwen 3.5 4B", "Le plus lourd de la liste, et le plus lent.", 2_740_937_888, "00fe7986ff5f6b463e62455821146049db6f9313603938a70800d1fb69ef11a4",
        "unsloth/Qwen3.5-4B-GGUF", "e87f176479d0855a907a41277aca2f8ee7a09523", "Qwen3.5-4B-Q4_K_M.gguf",
    ),
    (
        "qwen3.5-2b-abliterated", "Qwen 3.5 2B sans censure", "Le Qwen 3.5 2B dont les refus ont été retirés (« abliterated »).", 1_270_809_024, "aa25eea787afe56a097268f7ed3460cb623e1901d2e89cd2b654cabb42f80636",
        "mradermacher/Huihui-Qwen3.5-2B-abliterated-GGUF", "7f5aee7d2dc4df18bd67eab85ea81e0bc2e98a2c", "Huihui-Qwen3.5-2B-abliterated.Q4_K_M.gguf",
    ),
];

const ZONOS: (&str, &str) = ("Zyphra/ZONOS3-Mini", "8843977b1f3340c2bd8d7082692809ad5189e33c");
/// Les empreintes de voix, dans l'ordre que suit `cstudio::reader::STOCKS`.
const PRINTS: [(&str, &str); 10] = [
    ("French/Gaspard_fr_M_1", "6e19a9a545af6a263c00b997368d8396ff8abc761b53dce2a6d4df735f0766e9"),
    ("Italian/Ginevra_it_F_1", "950ecf44f57fd053effd83c65f7f35059df0dcd1bb99dbc197b6649507171621"),
    ("Spanish/Ximena_es_F_1", "b9cc1284c52003705619b37f2c25c59e170d2c70650af39e5692b2fe91782bd6"),
    ("Spanish/Rodrigo_es_M_1", "0305b7ab40d5d4a1df07ed7aa1c164f64ede1ac4b6250fa56383b4c3ae03e1e1"),
    ("Portuguese/Thiago_pt_M_1", "fd1eee487091ef60636fe08cbafc15133c34a3f697629e1057e749c5b9893dc0"),
    ("German/Liesel_de_F_1", "2d44e40f8c1f43fcabaabf301e14bfc48325bf4596cb04e076d662d8b2724c5d"),
    ("English/Savannah_en-American_F_1", "dd81587e66f96fb62da47ef13d5d867de464ca386a83f01b4403cdd19629ca6c"),
    ("English/Imogen_en-British_F_1", "683424b91faeade48c8a92e05e1c3679366abbba443ef62eccba8dc40de48e9e"),
    ("English/Thaddeus_en-announcervoice_M_1", "fc8e21356730988aa20da70123991404345e0bdbfe3afe31e6371d8d93095461"),
    ("English/Rupert_en-British_M_1", "0c68e699376dbafdc1ab0fadc133f48e7df9cb33b3a7b80b05f42c5c0aad8fa7"),
];

pub fn address(repo: &str, rev: &str, file: &str) -> String {
    let safe: String = file.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_./~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
    format!("https://huggingface.co/{repo}/resolve/{rev}/{safe}")
}

/// Une voix ZONOS3 : son cerveau, sa bouche, ses nuances, puis les empreintes, les mêmes pour toutes.
pub fn voice(id: &str, nom: &str, what: &str, repo: &str, rev: &str, own: [(&str, u64, &str); 3]) -> Card {
    let mut f: Vec<Part> = ["modele", "decodeur", "nuances"]
        .iter()
        .zip(own)
        .map(|(n, (file, size, sha))| Part { nom: format!("{id}-{n}.gguf"), adresse: address(repo, rev, file), taille: size, sha256: sha.into() })
        .collect();
    f.extend(PRINTS.iter().enumerate().map(|(i, (file, sha))| Part {
        nom: format!("{id}-voix{i}.npy"),
        adresse: address(ZONOS.0, ZONOS.1, &format!("gguf/voices/{file}.embedding.npy")),
        taille: 896,
        sha256: (*sha).into(),
    }));
    Card { id: id.into(), nom: nom.into(), description: what.into(), genre: VOICE.into(), depot: repo.into(), fichiers: f, ..Default::default() }
}

pub fn cards() -> Vec<Card> {
    let mut v: Vec<Card> = TEXTS
        .iter()
        .map(|(id, nom, what, size, sha, repo, rev, file)| Card {
            id: (*id).into(),
            nom: (*nom).into(),
            description: (*what).into(),
            genre: TEXT.into(),
            depot: (*repo).into(),
            fichiers: vec![Part { nom: format!("{id}.gguf"), adresse: address(repo, rev, file), taille: *size, sha256: (*sha).into() }],
            libre: id.ends_with("abliterated"),
            ..Default::default()
        })
        .collect();
    v.push(voice(
        "zonos3-mini", "ZONOS3 Mini", "Lit tes textes avec douze voix, en six langues. Émotions et vitesse au choix.", ZONOS.0, ZONOS.1,
        [
            ("gguf/backbone-ptq.gguf", 663_150_624, "66fceb6d73a8c30bde80249e4112bb308380ab7f3384fa11c8e4048115e4ceec"),
            ("gguf/zac-keep2.gguf", 452_325_440, "834e5b70b88294afc3c702a478487e0664dcc6b574c16fc6167d72444aabeafd"),
            ("gguf/steer.gguf", 204_960, "6e8e3f86e89a09801ce083b9286f43263ec696acfaff72e25aca537aa9efa90c"),
        ],
    ));
    v.push(Card {
        id: "dreamshaper-8-lcm".into(),
        nom: "DreamShaper 8 LCM".into(),
        description: "Des images en quelques étapes : illustrations, paysages, portraits.".into(),
        genre: IMAGE.into(),
        depot: "haven-ai-companion/dreamshaper8-lcm-gguf".into(),
        fichiers: vec![Part {
            nom: "dreamshaper-8-lcm.gguf".into(),
            adresse: address("haven-ai-companion/dreamshaper8-lcm-gguf", "56ac67e016b599c1eaf5be04e68980ff6bbdfa32", "DreamShaper8_LCM_q8_0.gguf"),
            taille: 1_802_206_336,
            sha256: "dd06826d1eca711efa38190395a5ee949d0427fc6422c39433358a815e5b066c".into(),
        }],
        etapes: 4,
        guide: 1.5,
        lcm: true,
        ..Default::default()
    });
    v
}

/// La mémoire qu'un modèle occupe en travaillant. Une image relit ses poids par étapes, jamais tous ensemble.
pub fn need(kind: &str, size: u64) -> u64 {
    match kind {
        IMAGE => size / 20 * 17 + 400_000_000,
        VOICE => size + 500_000_000,
        _ => size + size / 12 + 350_000_000,
    }
}

#[derive(Clone, Copy, PartialEq, PartialOrd, Debug)]
pub enum Fit {
    Good,
    /// Le système fermera sans doute d'autres applications.
    Tight,
    TooBig,
}
impl Fit {
    pub fn id(self) -> &'static str {
        match self {
            Fit::Good => "bien",
            Fit::Tight => "juste",
            Fit::TooBig => "trop",
        }
    }
}

/// Parts de la mémoire du téléphone, en centièmes : à l'aise jusqu'à la première, impossible après la seconde.
const EASY: u64 = 35;
const MOST: u64 = 55;

/// Le système et les autres applications occupent déjà une bonne part de la mémoire d'un téléphone.
pub fn fit(kind: &str, size: u64, total: u64) -> Fit {
    let n = need(kind, size) * 100;
    if n <= total * EASY {
        Fit::Good
    } else if n <= total * MOST {
        Fit::Tight
    } else {
        Fit::TooBig
    }
}

/// Le plus gros fichier de texte que ce téléphone peut utiliser.
pub fn largest(total: u64) -> u64 {
    (total / 100 * MOST).saturating_sub(350_000_000) / 13 * 12
}

/// Le premier de son genre qui tient à l'aise, sinon le plus léger qui tient.
pub fn advised<'a>(cards: &'a [Card], kind: &str, free: bool, total: u64) -> Option<&'a str> {
    let of = || cards.iter().filter(|c| c.genre == kind && c.libre == free);
    let fits = |c: &&Card| fit(kind, c.size(), total);
    of().find(|c| fits(c) == Fit::Good).or(of().filter(|c| fits(c) != Fit::TooBig).min_by_key(|c| c.size())).map(|c| c.id.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_verdict_follows_the_memory() {
        let all = cards();
        let of = |id: &str, go: u64| all.iter().find(|m| m.id == id).map(|m| fit(&m.genre, m.size(), go << 30)).unwrap();
        assert_eq!([of("bonsai-2-2b", 3), of("bonsai-2-2b", 2), of("bonsai-2-2b", 1)], [Fit::Good, Fit::Tight, Fit::TooBig]);
        assert_eq!([of("qwen3.5-4b", 12), of("qwen3.5-4b", 8), of("qwen3.5-4b", 4)], [Fit::Good, Fit::Tight, Fit::TooBig]);
        assert_eq!([of("dreamshaper-8-lcm", 8), of("dreamshaper-8-lcm", 4), of("dreamshaper-8-lcm", 3)], [Fit::Good, Fit::Tight, Fit::TooBig]);
        assert_eq!([of("zonos3-mini", 6), of("zonos3-mini", 3), of("zonos3-mini", 2)], [Fit::Good, Fit::Tight, Fit::TooBig]);
        for go in [2u64, 4, 8, 12] {
            assert!(fit(TEXT, largest(go << 30), go << 30) == Fit::Tight && fit(TEXT, largest(go << 30) + 60_000_000, go << 30) == Fit::TooBig);
        }
    }

    #[test]
    fn the_advice_fits_the_phone() {
        let all = cards();
        assert_eq!([12u64, 8, 6, 4, 2].map(|go| advised(&all, TEXT, false, go << 30).unwrap()), ["bonsai-2-4b", "bonsai-2-4b", "bonsai-2-4b", "bonsai-2-2b", "bonsai-2-2b"]);
        assert_eq!(advised(&all, IMAGE, false, 2 << 30), None);
    }

    #[test]
    fn every_address_is_pinned() {
        let all = cards();
        let mut names = std::collections::HashSet::new();
        for (m, p) in all.iter().flat_map(|m| m.fichiers.iter().map(move |p| (m, p))) {
            let rev = p.adresse.split("/resolve/").nth(1).unwrap().split('/').next().unwrap();
            assert!(rev.len() == 40 && p.sha256.len() == 64 && p.adresse.starts_with("https://huggingface.co/") && p.taille > 0, "{}", m.id);
            assert!(names.insert(&p.nom) && crate::plain(&p.nom).is_ok(), "{}", p.nom);
        }
        let most = cstudio::reader::STOCKS.iter().map(|s| s.print).max().unwrap();
        assert_eq!(most + 1, PRINTS.len());
    }
}
