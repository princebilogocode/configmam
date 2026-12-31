//! Cache les données personnelles avant l'envoi à un fournisseur d'IA, et les remet dans sa réponse.
//!
//! Rien n'est retenu d'une demande à l'autre : les repères sont numérotés dans l'ordre du texte, donc la même
//! discussion produit les mêmes repères et le fournisseur reconnaît le début déjà lu.

use regex::{Captures, Regex};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::LazyLock;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Kind {
    Name,
    /// Nom d'utilisateur, remplacé dans les chemins seulement.
    User,
    Email,
    Phone,
    Address,
    Secret,
    Bank,
    Id,
    Date,
    Place,
    Net,
    Machine,
    Word,
}
impl Kind {
    pub fn code(self) -> &'static str {
        match self {
            Kind::Name | Kind::User => "NOM",
            Kind::Email => "EMAIL",
            Kind::Phone => "TEL",
            Kind::Address => "ADRESSE",
            Kind::Secret => "SECRET",
            Kind::Bank => "BANQUE",
            Kind::Id => "IDENTITE",
            Kind::Date => "NAISSANCE",
            Kind::Place => "LIEU",
            Kind::Net => "RESEAU",
            Kind::Machine => "PC",
            Kind::Word => "MOT",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Kind::Name | Kind::User => "nom",
            Kind::Email => "adresse e-mail",
            Kind::Phone => "téléphone",
            Kind::Address => "adresse",
            Kind::Secret => "clé ou mot de passe",
            Kind::Bank => "compte ou carte",
            Kind::Id => "numéro d'identité",
            Kind::Date => "date de naissance",
            Kind::Place => "position",
            Kind::Net => "adresse réseau",
            Kind::Machine => "nom du PC",
            Kind::Word => "mot de ta liste",
        }
    }
}

/// Ce que ce PC dit de son propriétaire.
#[derive(Clone, Default, Debug, PartialEq)]
pub struct Own {
    pub users: Vec<String>,
    pub names: Vec<String>,
    pub emails: Vec<String>,
    pub machine: String,
    /// Clés des fournisseurs enregistrées dans CStudio.
    pub keys: Vec<String>,
}

#[derive(Clone, Default, Debug)]
pub struct Rules {
    /// Cherche aussi les noms des autres personnes.
    pub strict: bool,
    pub hide: Vec<String>,
    pub show: Vec<String>,
    pub own: Own,
}

macro_rules! re {
    ($name:ident, $x:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($x).expect("expression valide"));
    };
}

re!(PEM, r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----.*?(?:-----END [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----|\z)");
re!(KEYS, r"(?x)
    sk-[A-Za-z0-9_-]{16,} | [sprk]k_(?:live|test)_[A-Za-z0-9]{12,} | whsec_[A-Za-z0-9]{16,}
  | gh[pousr]_[A-Za-z0-9]{20,} | github_pat_[A-Za-z0-9_]{20,} | glpat-[A-Za-z0-9_-]{16,}
  | xox[abeoprs]-[A-Za-z0-9-]{10,} | (?:AKIA|ASIA)[0-9A-Z]{16} | AIza[0-9A-Za-z_-]{30,} | ya29\.[0-9A-Za-z_-]{20,}
  | hf_[A-Za-z0-9]{20,} | npm_[A-Za-z0-9]{30,} | pypi-[A-Za-z0-9_-]{30,} | gsk_[A-Za-z0-9]{20,} | xai-[A-Za-z0-9]{20,}
  | r8_[A-Za-z0-9]{20,} | pplx-[A-Za-z0-9]{20,} | tvly-[A-Za-z0-9_-]{16,} | dop_v1_[a-f0-9]{40,} | SG\.[A-Za-z0-9_-]{16,}\.[A-Za-z0-9_-]{16,}
  | AGE-SECRET-KEY-1[A-Z0-9]{40,} | eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]* | \d{8,10}:AA[A-Za-z0-9_-]{30,}
  | [0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}:[0-9a-f]{20,}");
re!(ASSIGN, r#"(?i)([\w.-]*(?:pass(?:word|wd|phrase|code)?|pwd|mdp|secret|token|api[_ -]?key|apikey|access[_ -]?key|private[_ -]?key|credentials?))["'`]?\s*(=>|:=|[:=])\s*(["'`]?)([^\s"'`<>]{4,200})"#);
re!(SPOKEN, r#"(?i)\b(?:mots?\s+de\s+passe|mdp|code\s+(?:pin|secret|confidentiel|d['’]acc[eè]s|wi-?fi)|cl[ée]\s+(?:wi-?fi|api|secr[eè]te)|password|passcode|pin\s+code|identifiants?)\b[^\n:=]{0,40}?\s*(?::|=|\best\b|\bis\b|\bc['’]est\b)\s*["'«“`]?\s*([^\s"'»”`<>,;]{3,200})"#);
re!(BEARER, r"(?i)\b(?:bearer|basic)\s+([A-Za-z0-9._~+/=-]{16,})");
re!(LOGIN, r#"://([^/\s:@"'<>]{1,100}):([^/\s@"'<>]{1,200})@"#);
re!(QUERY, r#"(?i)[?&](?:[\w-]*(?:token|key|secret|password|sig|signature|auth|session|credential))=([^&\s#"'<>]{6,})"#);
re!(EMAIL, r"(?i)[a-z0-9][a-z0-9._%+-]*(?:@|%40)[a-z0-9-]+(?:\.[a-z0-9-]+)*\.[a-z]{2,}");
re!(PHONE, r"[+(]?\d[\d \u{a0}\u{202f}.()/-]{6,22}\d");
re!(PHONE_WORD, r"(?i)(?:t[ée]l[ée]?(?:phone)?|phone|mobile|portable|whats?app|cell|num[ée]ro|appel\w*|joindre|call|sms|fax|contact)\W{0,12}(?:\p{L}{1,12}\W{1,3}){0,3}$");
re!(IBAN, r"\b[A-Z]{2}\d{2}(?:[ \u{a0}]?[A-Z0-9]{4}){2,7}(?:[ \u{a0}]?[A-Z0-9]{1,3})?\b");
re!(CARD, r"\d(?:[ -]?\d){12,18}");
re!(NIR, r"[12][ .]?\d{2}[ .]?\d{2}[ .]?(?:\d{2}|2[AB])[ .]?\d{3}[ .]?\d{3}[ .]?\d{2}");
re!(SSN, r"\d{3}-\d{2}-\d{4}");
re!(PLATE, r"\b[A-HJ-NP-TV-Z]{2}-\d{3}-[A-HJ-NP-TV-Z]{2}\b");
re!(PAPER, r"(?i)(?:passeport|passport|\bcnib?\b|carte\s+(?:nationale\s+)?d['’]identit[ée]|identity\s+card|permis(?:\s+de\s+conduire)?|driver'?s?\s+licen[cs]e|matricule|immatriculation|num[ée]ro\s+(?:de\s+)?(?:client|dossier|s[ée]cu(?:rit[ée]\s+sociale)?|fiscal|allocataire|contrat)|n°\s*(?:client|dossier|fiscal|contrat))[^\n\d]{0,30}?((?:[A-Z]{1,4}[ -]?)?\d[A-Z0-9 -]{3,22}[A-Z0-9])");
re!(IP4, r"\d{1,3}(?:\.\d{1,3}){3}");
re!(IP6, r"[0-9A-Fa-f:]{6,39}");
re!(MAC, r"(?i)\b[0-9a-f]{2}(?:[:-][0-9a-f]{2}){5}\b");
re!(GPS, r"(?i)(?:gps|lat(?:itude)?|coord\w*|position|localisation|location|geo|maps?)[^\n]{0,60}?(-?\d{1,2}[.,]\d{3,}°?\s*[NS]?\s*(?:[,;/]|\blong?(?:itude)?\b\W*)\s*-?\d{1,3}[.,]\d{3,})");
re!(STREET, r"(?ix)\b\d{1,4}\s?(?:bis|ter|quater)?\s*,?\s+(?:rue|avenue|av\.?|boulevard|bd\.?|impasse|all[ée]es?|chemin|place|quai|route|square|cours|passage|r[ée]sidence|lotissement|sentier|ruelle|faubourg|esplanade|promenade)\s+
    (?:(?:de|du|des|la|le|les|aux?|en|sur|sous|saint|sainte|st|ste|g[ée]n[ée]ral|docteur|dr|mar[ée]chal|pr[ée]sident)\s+|[dl]['’]\s?)*[\p{L}\d][\p{L}\d'’-]*");
re!(ROAD, r"\b\d{1,5}\s+(?:[NSEW]\.?\s+)?(?:[A-Z0-9][\w'.-]*\s+){1,4}(?:Street|St|Avenue|Ave|Road|Rd|Boulevard|Blvd|Lane|Ln|Drive|Dr|Court|Ct|Way|Terrace|Parkway|Pkwy|Highway|Hwy)\b\.?");
re!(AFTER, r"^(?:[ \u{a0}-]+(?:(?:de|du|des|la|le|les)\s+)?\p{Lu}[\p{L}'’-]+)*(?:\s*,?\s*(?:(?:apt|appt|appartement|b[âa]t(?:iment)?|[ée]tage|porte|suite|unit)\.?\s*[\w-]+\s*,?\s*)*(?:[A-Z]{1,2}[ -])?\d{4,5}\s+\p{Lu}[\p{L}'’-]+(?:[ -]\p{Lu}[\p{L}'’-]+)*)?");
re!(BOX, r"\b(?:\d{2}[ ])?B\.?[ ]?P\.?[ ]?\d{1,6}(?:[ ]+\p{Lu}[\p{L}'’-]+)?(?:[ ]\d{2}\b)?");
re!(TOWN, r"(?i:\b(?:habite|vis|vit|demeure|domicili[ée]+e?|adresse|r[ée]side|live|lives|address)\b)[^\n.]{0,30}?(\d{5}\s+\p{Lu}[\p{L}'’-]+(?:[ -]\p{Lu}[\p{L}'’-]+)*)");
re!(BIRTH, r"(?i)(?:\bn[ée]+e?\s+(?:le|en)\b|naissance|\bborn\b|birth\w*|\bdob\b|anniversaire)[^\n\d]{0,25}(\d{1,2}[/. -]\d{1,2}[/. -]\d{2,4}|\d{4}-\d{2}-\d{2}|\d{1,2}(?:er|st|nd|rd|th)?\s+\p{L}{3,9}\.?,?\s+\d{4}|\d{4}\b)");
re!(BIRTH_EN, r"(?i)(?:\bborn\b|birth\w*|\bdob\b)[^\n\d]{0,12}?((?:jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*\.?\s+\d{1,2}(?:st|nd|rd|th)?,?\s+\d{4})");
re!(HOME, r#"(?i)(?:[\\/]+(?:users|home|utilisateurs)[\\/]+)([^\\/\s"'`<>|:*?,;()\[\]{}]+)"#);
re!(SECTOR, r"(?i)\b(?:(?:secteur|sect\.)\s*\d{1,3}\b(?:\s*,?\s*(?:rue|avenue|porte|villa|lot|section|parcelle|cit[ée]|quartier)\s+[\p{L}\d]+(?:[.-]\d+)*)*|rue\s+\d{1,3}\.\d{1,4}(?:\s*,?\s*porte\s+\d+)?|(?:parcelle|porte|villa)\s+\d+\s*,?\s*(?:lot|section|secteur)\s+[\p{L}\d]+)");
re!(CARD_MORE, r"(?i)\b(?:cvv|cvc|cryptogramme|exp(?:ire|iration)?)\b[^\d\n]{0,12}(\d{2}\s?/\s?\d{2,4}|\d{3,4})\b");
re!(PROFILE, r"(?i)\b(?:(?:facebook|fb|instagram|tiktok|twitter|x|threads|snapchat|t|wa|linkedin|pinterest)\.(?:com|net|me)/(?:in/|add/|@)?)([a-z0-9][\w.-]{2,60})");
re!(HANDLE, r"(?i)\b(?:insta(?:gram)?|tik\s?tok|twitter|facebook|telegram|snap(?:chat)?|threads|pseudo|compte|profil)\b[^\n@]{0,20}@([a-z0-9_][\w.]{1,40}\w)");
re!(FIELD, r#"(?i)\b(nom|pr[ée]noms?|nom[_ ]?(?:complet|de[_ ]famille|famille)|first[_ ]?name|last[_ ]?name|sur[_ ]?name|full[_ ]?name|family[_ ]?name|given[_ ]?name|name)(?:["']?\s*[:=]\s*\\?["']|>)(\p{Lu}[\p{L}'’-]*(?:\s\p{L}[\p{L}'’-]*){0,3})\\?["'<]"#);
re!(CELLS, r"(\p{Lu}[\p{L}'’-]+)[;,|\t](\p{Lu}[\p{L}'’-]+)");
re!(NEXT, r"^\s+(\p{Ll}[\p{L}'’-]{2,})");
re!(TITLED, r"\b(?:(?i:docteur|professeur|monsieur|madame|mademoiselle|ma[îi]tre|mme|mlle|dr)|M\.|Mr\.?|MM\.|Mrs\.?|Ms\.?|Miss|Dr\.|Doctor|Pr\.|Professor|Herr|Frau|Señora?|Oncle|Tante|Tonton|Tata|El Hadj|Imam|Pasteur)\s+(\p{Lu}[\p{L}'’-]+(?:\s+\p{Lu}[\p{L}'’-]+){0,3})");
re!(CALLED, r"(?i:\b(?:je m['’]appelle|(?:il|elle|qui) s['’]appelle|mon (?:nom|pr[ée]nom)(?: complet)? est|(?:nom|pr[ée]nom|name|first name|last name|surname|nom complet|full name)\s*[:=]|my name is|her name is|his name is|appelle[- ]moi|call me))\s+([\p{L}][\p{L}'’-]+(?:\s+\p{Lu}[\p{L}'’-]+){0,3})");
re!(CLOSE_ONES, r"(?i:\b(?:ma|mon|mes|notre|my|our)\s+(?:femme|mari|[ée]pou(?:x|se)|fils|fille|fr[èe]re|s(?:œ|oe)ur|m[èe]re|p[èe]re|ami|amie|copain|copine|cousin|cousine|oncle|tante|patronn?e?|chef|coll[èe]gue|voisin|voisine|client|cliente|m[ée]decin|wife|husband|son|daughter|brother|sister|friend|boss|colleague|neighbou?r|girlfriend|boyfriend))\s*,?\s+(\p{Lu}[\p{L}'’-]+(?:\s+\p{Lu}[\p{L}'’-]+){0,2})");
re!(SIGNED, r"(?i:\b(?:cordialement|bien [àa] (?:vous|toi)|sinc[èe]rement|amicalement|regards|sincerely|cheers|best))\s*,?\s*\n+\s*(\p{Lu}[\p{L}'’-]+(?:[ ]+\p{Lu}[\p{L}'’-]+){0,3})");
re!(CAPS, r"\p{Lu}[\p{L}'’-]+(?:[ \u{a0}](?:(?:de|du|van|von|der|el|al|ben|bin|da|di|dos)[ ])?\p{Lu}(?:\.|[\p{L}'’-]+)){1,3}");
re!(MARK, r"(?i)CACHE\\?_([A-Z]+)\\?_(\d+)");

/// Prénoms courants. Ceux qui sont aussi des mots de tous les jours ou de l'informatique (Claude, Max, Rose, Ruby…)
/// n'y sont pas : ils se reconnaissent après « Mme » ou « je m'appelle ».
const FIRST: &str = "abdel abdou abdoul abdoulaye abdullah abel achille adama adele adeline adrien agathe agnes ahmed aicha aime aissata aissatou alain alassane albert alex alexandra alexandre alexandria alexis alfred ali alice alima aline alioune alison alphonse amadou amanda amelie amina aminata amy ana anais andre andrea andrew angela angelique anita anna annabelle anne annick annie anthony antoine antonio apolline ariane arnaud arthur assane assetou astrid aubin audrey augustin aurelia aurelie aurelien awa axel aya ayoub bakary barbara baptiste bastien beatrice benedicte benjamin benoit bernadette bernard bertrand betty bilal binta blaise boris boubacar boukary brahim brandon brian brice brigitte bruno camille carine carla carlos carole caroline catherine cecile cedric celestin celia celine chantal charlene charles charlotte cheick cheikh chloe christelle christiane christine christophe christopher claire clara clarisse claudette claudia claudine clement clementine colette constance corinne cynthia cyril cyrille damien daniel daniela daniele danielle david deborah delphine denis denise desire diane didier djamila djibril dominique donald donatien dorothee drissa edith edmond edouard edward eleonore elena eliane elisa elisabeth elise elizabeth elodie eloise emeline emilie emily emma emmanuel emmanuelle enzo eric erica estelle esther etienne eugene eugenie eva evelyne fabien fabienne fabrice fadima fanny fanta fatima fatimata fatou fatoumata felicite felix ferdinand fernand fiona flavie flora florence florent florian france francine francis francisco franck francois francoise frederic frederique gabriel gabriela gabrielle gaelle gaetan genevieve geoffrey george georges georgette gerald geraldine gerard germaine ghislain ghislaine gilbert gilles ginette gisele giulia giuseppe gladys gregoire gregory guillaume gustave guy hadja halima hamid hamidou hannah harouna hassan heather hector helene helena henri henriette henry herve hippolyte honore hubert hugo hugues hussein ibrahim ibrahima idriss idrissa ines ingrid irene isaac isabelle isabel ismael issa issouf issouffou ivan jacob jacqueline jacques jamal james jamila janine jasmine javier jean jeanne jeannette jeannine jennifer jeremie jeremy jerome jessica jesus joanna joel joelle johanna john johnny jonathan jordan jorge jose joseph josephine josette joshua josiane josue juan judith jules julie julien juliette justin justine kadiatou kader kadidia karen karim karima karine katherine kathleen kelly kenneth kevin khadija khaled khalid koffi kouame kouassi lamine laetitia larissa laura laure laurence laurent laurie lea leila lena leo leon leonard leonie leopold leslie lila lilian liliane lina linda lionel lisa loic louis louisa louise luc lucas lucie lucien lucienne lucy ludovic luis lydia lydie madeleine mael maelle magali mahamadou maimouna malik mamadou manon manuel marc marcel marcelle margaret margaux marguerite maria mariam mariama marianne marie marielle marina marine mario marion marius marlene martha marthe martin martine mary maryse mathias mathieu mathilde matteo matthew matthias matthieu maurice maxime mehdi melanie melissa michael michel michele micheline michelle miguel mike mireille mohamed mohammed moctar monique morgane mouhamed moussa moustapha muriel mustapha myriam nadege nadia nadine nancy naomi natacha natalia natalie nathalie nathan nicholas nicolas nicole nina noah noel noelle noemie nora odette odile olga oliver olivia olivier omar oscar oumar oumarou oumou ousmane pablo pamela pascal pascale pascaline patricia patrick paul paula paulette pauline pedro peggy philippe pierre pierrette priscille quentin rachel rachid rahim ralph raoul raphael raphaelle rasmane raymond raymonde rebecca regine regis remi remy renaud rene renee richard rita robert roberto robin rodolphe rodrigue roger roland rokia romain romane romeo romuald ronald rosalie rosine roxane ryan sabine sabrina said salif salifou salimata salma salome samantha samira samson samuel sandra sandrine sara sarah savannah sebastian sebastien selma serge sergio severine seydou sidonie simon simone sofia solange solene sonia sophia sophie souleymane stephane stephanie stephen steve steven suzanne sylvain sylvestre sylvia sylviane sylvie tatiana thea theo theodore theophile therese thibault thibaut thierry thomas timothee timothy tiphaine tristan ulrich ursula valentin valentine valerie vanessa veronique vincent virginie viviane vladimir walter wendy wilfried william xavier yacouba yann yannick yasmine yolande youssef youssouf yves yvette yvonne zacharie zakaria zeinab zoe";
/// Personnes si connues que les cacher viderait la question de son sens.
const FAMOUS: [&str; 44] = [
    "victor hugo", "albert einstein", "marie curie", "nelson mandela", "thomas sankara", "charles de gaulle", "emmanuel macron", "donald trump", "albert camus", "jules verne", "isaac newton", "charles darwin",
    "louis pasteur", "jean moulin", "martin luther king", "jeanne d'arc", "simone veil", "simone de beauvoir", "jean paul sartre", "jean-paul sartre", "gustave eiffel", "gustave flaubert", "charles baudelaire", "arthur rimbaud",
    "paul verlaine", "alexandre dumas", "marcel proust", "george sand", "george washington", "john kennedy", "john lennon", "michael jackson", "michael jordan", "leonard de vinci", "pablo picasso", "vincent van gogh", "claude monet",
    "steve jobs", "alexandre le grand", "amadou hampate", "david bowie", "robert oppenheimer", "blaise pascal", "philippe petain",
];
/// Deuxièmes mots qui montrent que le premier n'est pas un prénom.
const NOT_NAMES: &str = "code case studio theme server model api cloud button view page test token app string error file class type mode key data client user";

/// Lettres sans accents ni majuscules, une pour une.
fn plain(s: &str) -> String {
    s.chars().map(bare).collect()
}
fn bare(c: char) -> char {
    match c {
        'à' | 'â' | 'ä' | 'á' | 'ã' | 'À' | 'Â' | 'Ä' | 'Á' | 'Ã' => 'a',
        'é' | 'è' | 'ê' | 'ë' | 'É' | 'È' | 'Ê' | 'Ë' => 'e',
        'î' | 'ï' | 'í' | 'ì' | 'Î' | 'Ï' | 'Í' => 'i',
        'ô' | 'ö' | 'ó' | 'ò' | 'õ' | 'Ô' | 'Ö' | 'Ó' => 'o',
        'û' | 'ü' | 'ù' | 'ú' | 'Û' | 'Ü' | 'Ù' | 'Ú' => 'u',
        'ç' | 'Ç' => 'c',
        'ñ' | 'Ñ' => 'n',
        '’' => '\'',
        '\u{a0}' => ' ',
        c => c.to_lowercase().next().unwrap_or(c),
    }
}
/// Un motif qui trouve `s` avec ou sans accents, quelle que soit la casse et l'espace entre les mots.
fn loose(s: &str) -> String {
    let class = |c: char| match bare(c) {
        'a' => "[aàâäáã]".into(),
        'e' => "[eéèêë]".into(),
        'i' => "[iîïíì]".into(),
        'o' => "[oôöóòõ]".into(),
        'u' => "[uûüùú]".into(),
        'c' => "[cç]".into(),
        'n' => "[nñ]".into(),
        '\'' => "['’]".into(),
        c => regex::escape(&c.to_string()),
    };
    let words: Vec<String> = s.split_whitespace().map(|w| w.chars().map(class).collect::<String>()).collect();
    format!("(?i:{})", words.join(r"[\s\u{a0}]+"))
}
fn wordy(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}
/// `r` ne coupe pas un mot en deux.
fn apart(t: &str, r: &Range<usize>) -> bool {
    let edge = |a: Option<char>, b: Option<char>| !matches!((a, b), (Some(a), Some(b)) if wordy(a) && wordy(b));
    let v = &t[r.clone()];
    edge(t[..r.start].chars().next_back(), v.chars().next()) && edge(v.chars().next_back(), t[r.end..].chars().next())
}
fn digits(s: &str) -> String {
    s.chars().filter(char::is_ascii_digit).collect()
}
fn luhn(d: &str) -> bool {
    let sum: u32 = d.bytes().rev().enumerate().map(|(i, b)| { let n = (b - b'0') as u32; if i % 2 == 1 { let n = n * 2; if n > 9 { n - 9 } else { n } } else { n } }).sum();
    sum % 10 == 0 && !d.bytes().all(|b| b == d.as_bytes()[0])
}
fn mod97(s: &str) -> u32 {
    s.chars().filter_map(|c| c.to_digit(36)).fold(0, |r, d| if d > 9 { (r * 100 + d) % 97 } else { (r * 10 + d) % 97 })
}
/// La valeur après « password= » : un vrai secret, ou du code qui en parle ?
fn secret(name: &str, quote: &str, v: &str) -> bool {
    let v = v.trim_end_matches([',', ';', ')', '}', ']']);
    let n = v.chars().count();
    let (letter, digit) = (v.chars().any(char::is_alphabetic), v.chars().any(|c| c.is_ascii_digit()));
    let code = v.contains(['(', '[', '{', '$', '<']) || v.contains("::") || v.contains("->") || v.contains("//") || v.starts_with("process.") || v.starts_with("env") || v.starts_with("os.") || v.starts_with("self.") || v.starts_with("this.");
    if n < 4 || code && !(quote.len() == 1 && letter && digit && n >= 10) || MARK.is_match(v) {
        return false;
    }
    // Compter des tokens n'est pas en donner un.
    if name.to_lowercase().ends_with("tokens") {
        return false;
    }
    let env = name.chars().any(|c| c.is_ascii_uppercase()) && !name.chars().any(|c| c.is_ascii_lowercase()) && name.contains('_');
    letter && digit && n >= 6 || env && letter && n >= 4 && !["true", "false", "null", "none"].contains(&v.to_lowercase().as_str()) || !quote.is_empty() && n >= 8 && v.contains(|c: char| !c.is_alphanumeric() && !"-_ .".contains(c))
}

struct Finder<'a> {
    rules: &'a Rules,
    own: Vec<(Kind, Regex)>,
    show: Vec<Regex>,
    first: HashSet<&'static str>,
}
impl<'a> Finder<'a> {
    fn new(rules: &'a Rules) -> Self {
        let mut own = vec![];
        let mut add = |k: Kind, s: &str, min: usize| {
            let s = s.trim();
            if s.chars().count() >= min && let Ok(r) = Regex::new(&loose(s)) {
                own.push((k, r));
            }
        };
        rules.own.keys.iter().for_each(|s| add(Kind::Secret, s, 8));
        rules.own.emails.iter().for_each(|s| add(Kind::Email, s, 5));
        rules.own.names.iter().for_each(|s| add(Kind::Name, s, 5));
        rules.hide.iter().for_each(|s| add(Kind::Word, s, 2));
        add(Kind::Machine, &rules.own.machine, 4);
        Finder { rules, own, show: rules.show.iter().filter(|s| s.trim().chars().count() > 1).filter_map(|s| Regex::new(&loose(s.trim())).ok()).collect(), first: FIRST.split(' ').collect() }
    }

    /// Ce qu'il faut cacher dans `t`, du début à la fin.
    fn find(&self, t: &str) -> Vec<(Range<usize>, Kind)> {
        let mut out: Vec<(Range<usize>, Kind)> = vec![];
        let free: Vec<Range<usize>> = self.show.iter().flat_map(|r| r.find_iter(t).map(|m| m.range()).filter(|r| apart(t, r))).collect();
        let mut put = |r: Range<usize>, k: Kind| {
            if !r.is_empty() && !free.iter().any(|f| f.start <= r.start && r.end <= f.end) {
                out.push((r, k));
            }
        };
        let group = |c: &Captures, n: usize| c.get(n).map(|m| m.range()).unwrap_or(0..0);

        for (k, r) in &self.own {
            r.find_iter(t).map(|m| m.range()).filter(|r| apart(t, r)).for_each(|r| put(r, *k));
        }
        // Chaque mot du nom du propriétaire, écrit avec une majuscule.
        for w in self.rules.own.names.iter().flat_map(|n| n.split_whitespace()).chain(self.rules.own.users.iter().map(String::as_str)).filter(|w| w.chars().count() > 2) {
            let Ok(r) = Regex::new(&loose(w)) else { continue };
            for m in r.find_iter(t).filter(|m| apart(t, &m.range())) {
                let path = t[..m.start()].ends_with(['\\', '/']);
                if m.as_str().starts_with(char::is_uppercase) {
                    put(m.range(), Kind::Name);
                } else if path {
                    put(m.range(), Kind::User);
                }
            }
        }
        for m in PEM.find_iter(t) {
            put(m.range(), Kind::Secret);
        }
        for m in KEYS.find_iter(t).filter(|m| !t[..m.start()].ends_with(wordy)) {
            put(m.range(), Kind::Secret);
        }
        for c in ASSIGN.captures_iter(t) {
            if secret(&c[1], &c[3], &c[4]) {
                let r = group(&c, 4);
                let v = t[r.clone()].trim_end_matches([',', ';', ')', '}', ']']);
                put(r.start..r.start + v.len(), Kind::Secret);
            }
        }
        for c in SPOKEN.captures_iter(t) {
            let r = group(&c, 1);
            let v = t[r.clone()].trim_end_matches(['.', '!', '?', ')']);
            // « mon mot de passe est oublié » n'en donne pas un.
            let word = v.chars().all(|c| c.is_lowercase()) && !c[0].contains([':', '=', '«', '"', '“']);
            let code = v.contains(['(', '{', '[', '$', '&', '*']) || ["string", "str", "true", "false", "null", "none", "undefined"].contains(&v.to_lowercase().as_str());
            // « password: string » décrit un champ ; « mot de passe : tournesol » en donne un.
            let english = c[0].to_lowercase().starts_with("pass") && c[0].contains([':', '=']) && !v.chars().any(|c| c.is_ascii_digit());
            if !word && !code && !english && v.chars().count() > 2 && !MARK.is_match(v) {
                // Un point d'exclamation peut finir le mot de passe : il part avec lui.
                let loud = t[r.start + v.len()..r.end].chars().take_while(|c| *c == '!').count();
                put(r.start..r.start + v.len() + loud, Kind::Secret);
            }
        }
        for c in BEARER.captures_iter(t).filter(|c| c[1].chars().any(|c| c.is_ascii_digit())) {
            put(group(&c, 1), Kind::Secret);
        }
        for c in LOGIN.captures_iter(t) {
            put(group(&c, 1), Kind::Secret);
            put(group(&c, 2), Kind::Secret);
        }
        for c in QUERY.captures_iter(t).filter(|c| c[1].chars().any(|c| c.is_ascii_digit())) {
            put(group(&c, 1), Kind::Secret);
        }
        for m in EMAIL.find_iter(t) {
            let v = m.as_str().to_lowercase();
            let host = v.rsplit(['@']).next().unwrap_or("");
            // Ces trois domaines n'appartiennent à personne, mais le nom écrit devant peut être vrai.
            let who = v.split('@').next().unwrap_or("").to_lowercase();
            let sample = ["example.com", "example.org", "example.net"].contains(&host) && ["user", "you", "me", "test", "admin", "name", "email", "contact", "info", "foo", "bar"].contains(&who.as_str());
            if !(v.starts_with("git@") || sample || v.starts_with("noreply@")) {
                put(m.range(), Kind::Email);
            }
        }
        for m in IBAN.find_iter(t) {
            let v: String = m.as_str().chars().filter(|c| c.is_ascii_alphanumeric()).collect();
            if (15..=34).contains(&v.len()) && mod97(&format!("{}{}", &v[4..], &v[..4])) == 1 {
                put(m.range(), Kind::Bank);
            }
        }
        for m in CARD.find_iter(t).filter(|m| apart(t, &m.range())) {
            let d = digits(m.as_str());
            if d.starts_with(['2', '3', '4', '5', '6']) && luhn(&d) {
                put(m.range(), Kind::Bank);
                CARD_MORE.captures_iter(t).for_each(|c| put(group(&c, 1), Kind::Bank));
            }
        }
        for m in NIR.find_iter(t).filter(|m| apart(t, &m.range())) {
            let v: String = m.as_str().chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().replace("2A", "19").replace("2B", "18");
            let month: u32 = v[3..5].parse().unwrap_or(0);
            if let (Ok(n), Ok(k)) = (v[..13].parse::<u64>(), v[13..].parse::<u64>()) && 97 - n % 97 == k && ((1..=12).contains(&month) || month >= 20) {
                put(m.range(), Kind::Id);
            }
        }
        for m in SSN.find_iter(t).filter(|m| apart(t, &m.range())) {
            if !m.as_str().starts_with("000") && !m.as_str().starts_with("666") && !m.as_str().starts_with('9') && !t[..m.start()].ends_with('-') && !t[m.end()..].starts_with('-') {
                put(m.range(), Kind::Id);
            }
        }
        PLATE.find_iter(t).for_each(|m| put(m.range(), Kind::Id));
        for c in PAPER.captures_iter(t) {
            let mut r = group(&c, 1);
            // « B12345678 délivrée » : les mots qui suivent le numéro n'en font pas partie.
            while let Some(i) = t[r.clone()].rfind([' ', '-']).filter(|i| !t[r.start + i..r.end].contains(|c: char| c.is_ascii_digit())) {
                r.end = r.start + i;
            }
            if digits(&t[r.clone()]).len() >= 4 {
                put(r, Kind::Id);
            }
        }
        for m in PHONE.find_iter(t) {
            let (v, d) = (m.as_str(), digits(m.as_str()));
            let (before, after) = (&t[..m.start()], &t[m.end()..]);
            if before.ends_with(|c: char| wordy(c) || ".-/:".contains(c)) || after.starts_with(|c: char| wordy(c) || c == '-') || after.starts_with('.') && after[1..].starts_with(|c: char| c.is_ascii_digit()) {
                continue;
            }
            let near = &before[before.char_indices().rev().nth(59).map_or(0, |x| x.0)..];
            let near = near.rsplit('\n').next().unwrap_or("");
            let abroad = (v.starts_with('+') || v.starts_with("00")) && (9..=15).contains(&d.len()) && !v.contains('/');
            let french = d.len() == 10 && d.starts_with('0') && !d.starts_with("00") && d != "0123456789" && !v.contains(['/', '(']);
            let american = d.len() == 10 && {
                let p: Vec<usize> = v.split(|c: char| !c.is_ascii_digit()).filter(|x| !x.is_empty()).map(str::len).collect();
                p == [3, 3, 4]
            };
            if abroad || french || american || (8..=15).contains(&d.len()) && !v.contains('/') && PHONE_WORD.is_match(near) {
                put(m.range(), Kind::Phone);
            }
        }
        for m in IP4.find_iter(t).filter(|m| apart(t, &m.range())) {
            let Ok(ip) = m.as_str().parse::<std::net::Ipv4Addr>() else { continue };
            let before = t[..m.start()].to_lowercase();
            if !(ip.is_loopback() || ip.is_unspecified() || ip.is_broadcast() || ip.is_documentation() || ip.octets()[0] == 255 || before.ends_with(['v', '.', '=']) && !before.ends_with("ip=") || before.trim_end().ends_with("version") || t[m.end()..].starts_with(['.', '-'])) {
                put(m.range(), Kind::Net);
            }
        }
        for m in IP6.find_iter(t).filter(|m| apart(t, &m.range())) {
            let v = m.as_str().trim_end_matches(':');
            if v.chars().any(|c| c.is_ascii_digit()) && v.matches(':').count() > 2 && v.parse::<std::net::Ipv6Addr>().is_ok_and(|a| !a.is_loopback()) {
                put(m.start()..m.start() + v.len(), Kind::Net);
            }
        }
        MAC.find_iter(t).for_each(|m| put(m.range(), Kind::Net));
        GPS.captures_iter(t).for_each(|c| put(group(&c, 1), Kind::Place));
        for m in STREET.find_iter(t).chain(ROAD.find_iter(t)) {
            let more = AFTER.find(&t[m.end()..]).map_or(0, |x| x.end());
            put(m.start()..m.end() + more, Kind::Address);
        }
        for m in BOX.find_iter(t) {
            put(m.range(), Kind::Address);
        }
        SECTOR.find_iter(t).for_each(|m| put(m.range(), Kind::Address));
        for c in PROFILE.captures_iter(t) {
            let w = c[1].to_lowercase();
            if !["groups", "pages", "watch", "share", "sharer", "sharer.php", "events", "marketplace", "login", "explore", "company", "school", "jobs", "learning", "reel", "reels", "search", "home", "hashtag", "help", "about", "settings", "intent", "tag", "tags"].contains(&w.as_str()) && !MARK.is_match(&c[1]) {
                put(group(&c, 1), Kind::Name);
            }
        }
        HANDLE.captures_iter(t).for_each(|c| put(group(&c, 1), Kind::Name));
        TOWN.captures_iter(t).for_each(|c| put(group(&c, 1), Kind::Address));
        BIRTH.captures_iter(t).chain(BIRTH_EN.captures_iter(t)).for_each(|c| put(group(&c, 1), Kind::Date));
        for c in HOME.captures_iter(t) {
            let w = c[1].to_lowercase();
            if !["public", "default", "all", "shared", "runner", "user", "users", "username", "ubuntu", "root", "node", "app", "you", "name", "nom", "utilisateur", "~", "...", "…"].contains(&w.as_str()) && !w.starts_with(['$', '%', '.']) && !MARK.is_match(&c[1]) {
                put(group(&c, 1), Kind::User);
            }
        }
        // Les noms se cachent mot par mot : « Marie Dupont » puis « Marie » gardent le même repère.
        let mut words = |r: Range<usize>| {
            let v = &t[r.clone()];
            if FAMOUS.contains(&plain(v).as_str()) {
                return;
            }
            let mut at = r.start;
            for w in v.split_inclusive([' ', '\u{a0}', '\n', '\t']) {
                let n = w.trim_end();
                if n.chars().count() > 1 && !["de", "du", "van", "von", "der", "el", "al", "ben", "bin", "da", "di", "dos", "la", "le"].contains(&n) && !n.starts_with("CACHE") {
                    put(at..at + n.len(), Kind::Name);
                }
                at += w.len();
            }
        };
        for c in CALLED.captures_iter(t) {
            let mut r = group(&c, 1);
            let first = self.first.contains(plain(&t[r.clone()]).as_str());
            if !t[r.clone()].starts_with(char::is_uppercase) {
                // « Appelle-moi demain » ne donne pas de nom.
                let head = plain(&c[0]);
                if (head.starts_with("appelle") || head.starts_with("call")) && !first {
                    continue;
                }
                // « je m'appelle aminata sawadogo » : le nom de famille suit, en minuscules lui aussi.
                if let Some(n) = NEXT.captures(&t[r.end..]) && !["mais", "suis", "j'ai", "and", "from", "but", "who", "qui", "que", "pour", "dans", "avec", "sur", "car", "donc", "comme", "the", "i'm", "depuis", "habite", "voici", "merci", "bonjour", "aussi", "ici", "comment", "with"].contains(&plain(&n[1]).as_str()) {
                    r.end += n.get(1).map_or(0, |m| m.end());
                }
            }
            // Dans du code, « name: string » ne présente personne.
            if !c[0].contains([':', '=']) || t[r.clone()].starts_with(char::is_uppercase) && self.rules.strict && (t[r.clone()].contains(' ') || self.first.contains(plain(&t[r.clone()]).as_str())) {
                words(r);
            }
        }
        if self.rules.strict {
            for r in [&TITLED, &CLOSE_ONES, &SIGNED] {
                r.captures_iter(t).for_each(|c| words(group(&c, 1)));
            }
            for c in FIELD.captures_iter(t) {
                let r = group(&c, 2);
                // « name » nomme souvent autre chose qu'une personne.
                let known = t[r.clone()].split(' ').next().is_some_and(|w| self.first.contains(plain(w).as_str()));
                if !c[1].eq_ignore_ascii_case("name") || known {
                    words(r);
                }
            }
            for c in CELLS.captures_iter(t) {
                if self.first.contains(plain(&c[1]).as_str()) || self.first.contains(plain(&c[2]).as_str()) {
                    words(group(&c, 1));
                    words(group(&c, 2));
                }
            }
            for m in CAPS.find_iter(t).filter(|m| !t[..m.start()].ends_with(wordy)) {
                let v = plain(m.as_str());
                let list: Vec<&str> = v.split([' ', '-']).collect();
                let last = v.rsplit(' ').next().unwrap_or("");
                let known = |w: &str| self.first.contains(w);
                if NOT_NAMES.split(' ').any(|x| list.contains(&x)) || FAMOUS.contains(&v.as_str()) {
                    continue;
                }
                let parts: Vec<&str> = m.as_str().split_inclusive([' ', '\u{a0}']).collect();
                let from = |i: usize| m.start() + parts[..i].iter().map(|w| w.len()).sum::<usize>()..m.end();
                let loud = |w: &str| w.trim_end().chars().all(|c| !c.is_lowercase()) && w.trim_end().chars().count() > 1;
                if known(list[0]) {
                    words(m.range());
                } else if let Some(i) = parts[..parts.len() - 1].iter().position(|w| known(plain(w.trim_end()).as_str())) {
                    words(from(i)); // « Avec Marie Dupont »
                } else if known(last) {
                    // « DUPONT Marie », mais pas « Bonjour Marie ».
                    let n = parts.len();
                    words(from(if loud(parts[n - 2]) { n - 2 } else { n - 1 }));
                }
            }
        }
        out.sort_by_key(|x| (x.0.start, std::cmp::Reverse(x.0.end)));
        // Un morceau contenu dans un autre n'a pas besoin de son propre repère.
        let mut keep: Vec<(Range<usize>, Kind)> = vec![];
        for x in out {
            if keep.last().is_none_or(|l| x.0.end > l.0.end) {
                keep.push(x);
            }
        }
        keep
    }
}

/// Les repères d'une demande.
#[derive(Default)]
pub struct Mask {
    /// Valeur, repère, nature ; dans l'ordre du texte.
    list: Vec<(String, String, Kind)>,
    by: HashMap<String, usize>,
    any: Option<Regex>,
}
impl Mask {
    /// `texts` : tout ce qui partira, dans l'ordre.
    pub fn new<'a>(rules: &Rules, texts: impl Iterator<Item = &'a str> + Clone) -> Mask {
        let f = Finder::new(rules);
        let mut m = Mask::default();
        // Un texte qui parle déjà d'un repère ne doit pas se confondre avec les nôtres.
        let taken: HashSet<String> = texts.clone().flat_map(|t| MARK.captures_iter(t).map(|c| format!("CACHE_{}_{}", c[1].to_uppercase(), &c[2])).collect::<Vec<_>>()).collect();
        let mut next: HashMap<&str, usize> = HashMap::new();
        for t in texts {
            for (r, k) in f.find(t) {
                let v = &t[r];
                if m.by.contains_key(v) {
                    // Vu d'abord dans un chemin, puis ailleurs : il se cache alors partout.
                    let i = m.by[v];
                    if m.list[i].2 == Kind::User && k != Kind::User {
                        m.list[i].2 = k;
                    }
                    continue;
                }
                let n = next.entry(k.code()).or_insert(0);
                let mark = loop {
                    *n += 1;
                    let s = format!("CACHE_{}_{n}", k.code());
                    if !taken.contains(&s) {
                        break s;
                    }
                };
                m.by.insert(v.to_owned(), m.list.len());
                m.list.push((v.to_owned(), mark, k));
            }
        }
        let mut all: Vec<&str> = m.list.iter().map(|x| x.0.as_str()).collect();
        all.sort_by_key(|v| std::cmp::Reverse(v.len()));
        if !all.is_empty() {
            let s = all.iter().map(|v| regex::escape(v)).collect::<Vec<_>>().join("|");
            m.any = regex::RegexBuilder::new(&s).size_limit(200 << 20).build().ok();
        }
        m
    }
    pub fn list(&self) -> &[(String, String, Kind)] {
        &self.list
    }
    /// Toutes les valeurs ont pu être préparées ; sinon rien ne doit partir.
    pub fn sound(&self) -> bool {
        self.list.is_empty() || self.any.is_some()
    }

    pub fn hide(&self, t: &str) -> String {
        let Some(any) = &self.any else { return t.to_owned() };
        let mut t = t.to_owned();
        // Deux valeurs qui se chevauchent demandent un second passage.
        for _ in 0..4 {
            let (mut out, mut at, mut from, mut n) = (String::with_capacity(t.len()), 0, 0, 0);
            while let Some(m) = any.find_at(&t, from) {
                let (v, k) = (&self.list[self.by[m.as_str()]].1, self.list[self.by[m.as_str()]].2);
                let path = k != Kind::User || t[..m.start()].ends_with(['\\', '/']);
                // Un secret se cache même collé à autre chose, sauf s'il est très court.
                let whole = apart(&t, &m.range()) || k == Kind::Secret && m.len() >= 8;
                if path && whole {
                    out += &t[at..m.start()];
                    out += v;
                    at = m.end();
                    from = m.end();
                    n += 1;
                } else {
                    from = m.start() + t[m.start()..].chars().next().map_or(1, char::len_utf8);
                }
            }
            if n == 0 {
                break;
            }
            out += &t[at..];
            t = out;
        }
        t
    }
    /// Remet les vraies valeurs dans un texte entier.
    pub fn show(&self, t: &str) -> String {
        if self.list.is_empty() {
            return t.to_owned();
        }
        MARK.replace_all(t, |c: &Captures| {
            let s = format!("CACHE_{}_{}", c[1].to_uppercase(), &c[2]);
            self.list.iter().find(|x| x.1 == s).map_or_else(|| c[0].to_owned(), |x| x.0.clone())
        })
        .into_owned()
    }
    pub fn hide_value(&self, v: &mut Value) {
        each(v, &mut |s| *s = self.hide(s));
    }
    pub fn show_value(&self, v: &mut Value) {
        each(v, &mut |s| *s = self.show(s));
    }
}

/// Applique `f` à tous les textes d'un JSON. Les noms des champs du premier niveau, fixés par un outil, restent ;
/// plus bas, ils peuvent être des données : « {"contacts": {"Marie Dupont": …}} ».
pub fn each(v: &mut Value, f: &mut dyn FnMut(&mut String)) {
    match v {
        Value::Object(o) => o.values_mut().for_each(|x| deep(x, f)),
        v => deep(v, f),
    }
}
fn deep(v: &mut Value, f: &mut dyn FnMut(&mut String)) {
    match v {
        Value::String(s) => f(s),
        Value::Array(a) => a.iter_mut().for_each(|x| deep(x, f)),
        Value::Object(o) => {
            *o = std::mem::take(o)
                .into_iter()
                .map(|(mut k, mut x)| {
                    f(&mut k);
                    deep(&mut x, f);
                    (k, x)
                })
                .collect()
        }
        _ => {}
    }
}
pub fn picture(s: &str) -> bool {
    s.starts_with("data:image/") && s.get(..64.min(s.len())).is_some_and(|h| h.contains(";base64,"))
}

/// Remet les vraies valeurs dans une réponse qui arrive par petits morceaux.
#[derive(Default)]
pub struct Restore {
    held: String,
}
impl Restore {
    pub fn push(&mut self, m: &Mask, t: &str) -> String {
        if m.list.is_empty() {
            return t.to_owned();
        }
        self.held += t;
        let cut = Self::unsure(&self.held);
        let rest = self.held.split_off(cut);
        m.show(&std::mem::replace(&mut self.held, rest))
    }
    pub fn end(&mut self, m: &Mask) -> String {
        m.show(&std::mem::take(&mut self.held))
    }
    /// Où commence, à la fin du texte, un repère peut-être incomplet.
    fn unsure(t: &str) -> usize {
        let b = t.as_bytes();
        (t.len().saturating_sub(40)..t.len()).find(|i| t.is_char_boundary(*i) && b[*i].eq_ignore_ascii_case(&b'C') && begins(&t[*i..])).unwrap_or(t.len())
    }
}
/// `s` peut-il devenir un repère si la suite s'y prête ?
fn begins(s: &str) -> bool {
    let s = s.replace('\\', "").to_uppercase();
    let head = "CACHE_";
    if s.len() <= head.len() {
        return head.starts_with(&s);
    }
    let Some(r) = s.strip_prefix(head) else { return false };
    match r.split_once('_') {
        None => r.bytes().all(|b| b.is_ascii_uppercase()),
        Some((k, n)) => !k.is_empty() && k.bytes().all(|b| b.is_ascii_uppercase()) && n.bytes().all(|b| b.is_ascii_digit()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules() -> Rules {
        Rules {
            strict: true,
            hide: vec!["Société Kéré".into()],
            show: vec!["Marie Poppins".into()],
            own: Own { users: vec!["Zébulon".into()], names: vec!["Zébulon Tartempion".into()], emails: vec!["zeb@exemple.bf".into()], machine: "PC-ZEB-01".into(), keys: vec!["cle-fournisseur-123".into()] },
        }
    }
    fn hidden(t: &str) -> String {
        let r = rules();
        let m = Mask::new(&r, [t].into_iter());
        let h = m.hide(t);
        assert_eq!(m.show(&h), t, "aller et retour");
        h
    }
    /// Chaque ligne : le texte, puis ce qui ne doit plus s'y lire.
    #[test]
    fn hides_personal_data() {
        for (t, gone) in [
            ("Écris à jean.dupont+pro@gmail.com stp", "gmail"),
            ("Lettre pour paul.martin@exemple.fr", "paul.martin"),
            ("Lettre pour paul.martin@example.com", "paul.martin"),
            ("lien ?u=jean%40gmail.com", "jean"),
            ("Mon numéro : 06 12 34 56 78.", "12 34"),
            ("appelle le +226 70 12 34 56 ce soir", "70 12"),
            ("(555) 123-4567 est mon bureau", "4567"),
            ("Tel 70123456", "70123456"),
            ("IBAN FR76 3000 6000 0112 3456 7890 189", "3000"),
            ("carte 4111 1111 1111 1111 exp 12/29", "1111"),
            ("sécu 1 84 12 76 451 089 46", "451"),
            ("SSN 536-90-4399", "4399"),
            ("mon passeport n° 12AB34567", "34567"),
            ("La voiture AB-123-CD", "123"),
            ("ssh admin@81.250.12.7 -p 22", "81.250"),
            ("ip fe80::1c2d:3e4f:5a6b:7c8d", "3e4f"),
            ("carte réseau 3C:52:82:AA:10:FF", "AA:10"),
            ("J'habite au 12 bis rue des Lilas, 75011 Paris", "Lilas"),
            ("J'habite au 12 bis rue des Lilas, 75011 Paris", "75011"),
            ("livrez au 221 Baker Street please", "Baker"),
            ("01 BP 1234 Ouagadougou 01", "1234"),
            ("j'habite à 21000 Dijon", "Dijon"),
            ("né le 12/03/1990 à Lyon", "1990"),
            ("née le 1er mars 1990", "mars 1990"),
            ("born on March 12, 1990", "March 12"),
            ("GPS : 12.3714, -1.5197", "1.5197"),
            ("mon mot de passe est Soleil", "Soleil"),
            ("mot de passe : tournesol", "tournesol"),
            ("DB_PASSWORD=hunter", "hunter"),
            ("password = \"s3cr3t-abc\"", "s3cr3t"),
            ("{\"api_key\": \"9f8e7d6c5b4a3f2e\"}", "9f8e7d"),
            ("OPENAI: sk-proj-abcdefghijklmnop1234", "abcdefgh"),
            ("ghp_abcdefghijklmnopqrstuvwxyz0123456789", "ghp_"),
            ("Authorization: Bearer abc123def456ghi789", "abc123"),
            ("postgres://bob:pa55w0rd@db.local/x", "pa55w0rd"),
            ("https://x.fr/a?token=abc123def&b=1", "abc123def"),
            ("-----BEGIN RSA PRIVATE KEY-----\nMIIabc\n-----END RSA PRIVATE KEY-----", "MIIabc"),
            ("clé enregistrée cle-fournisseur-123 ici", "fournisseur-123"),
            ("C:\\Users\\Zébulon\\Documents", "Zébulon"),
            ("C:\\\\Users\\\\zebulon\\\\Documents", "zebulon"),
            ("/home/karl/projet", "karl"),
            ("Bonjour, zébulon tartempion.", "tartempion"),
            ("signé TARTEMPION", "TARTEMPION"),
            ("sur pc-zeb-01 ce matin", "zeb"),
            ("chez societe  kere, on vend", "kere"),
            ("Je m'appelle abdoul et je", "abdoul"),
            ("Mme Traoré a appelé", "Traoré"),
            ("je m'appelle aminata sawadogo, peux-tu m'aider ?", "sawadogo"),
            ("Le docteur Compaoré m'a prescrit du repos", "Compaoré"),
            ("CNIB n° B12345678 délivrée à Ouagadougou", "B12345678"),
            ("J'habite secteur 15, rue 15.42, porte 118", "15.42"),
            ("J'habite secteur 15, rue 15.42, porte 118", "118"),
            ("carte 4111 1111 1111 1111 exp 12/29 cvv 345", "345"),
            ("mot de passe : Soleil2024!", "!"),
            ("https://facebook.com/zoekabore", "zoekabore"),
            ("https://www.linkedin.com/in/zoe-kabore-12", "zoe"),
            ("mon instagram @zoe_kab", "zoe_kab"),
            ("{\"nom\": \"Durand\", \"prenom\": \"Paul\"}", "Durand"),
            ("{\"nom\": \"Durand\", \"prenom\": \"Paul\"}", "Paul"),
            ("{\"name\": \"Fatou\"}", "Fatou"),
            ("<nom>Ilyasov</nom>", "Ilyasov"),
            ("Durand;Paul;0612345678;paul@durand.fr", "Durand"),
            ("avec Marie Dupont hier", "Dupont"),
            ("Dossier de OUEDRAOGO Fatimata", "OUEDRAOGO"),
            ("ma femme Rose est là", "Rose"),
            ("Cordialement,\nPaul Kaboré", "Kaboré"),
        ] {
            let h = hidden(t);
            assert!(!h.contains(gone) && h.contains("CACHE_"), "{t} -> {h}");
        }
    }

    #[test]
    fn leaves_ordinary_text_alone() {
        for t in [
            "Quel est le meilleur modèle de code en 2026 ?",
            "let password: String = read_password();",
            "const token = getToken(user);",
            "max_tokens: 4096, \"total_tokens\": 1234567",
            "fn hash(password: &str) -> Result<String>",
            "if (!password) throw new Error('missing');",
            "npm install react@18.2.0 && git clone git@github.com:rust-lang/rust.git",
            "std::net::TcpStream::connect(\"127.0.0.1:8080\")",
            "version 1.2.3.4 du 2026-12-31 10:22:33",
            "0123456789abcdef et 0123456789",
            "commit 5068d76a1b2c3d4e5f60718293a4b5c6d7e8f901",
            "3.14159265, 2.71828182",
            "Claude Code et Ruby on Rails, Visual Studio Code",
            "Qui est Victor Hugo ? Et Marie Poppins ?",
            "Appelle-moi demain, call me later",
            "{\"name\": \"React\", \"version\": \"18.2.0\"}",
            "Nom;Prénom;Ville",
            "https://facebook.com/groups et https://x.com/search",
            "Le secteur public et le docteur du village",
            "Installe @types/node et @angular/core",
            "use std::{Vec,Box}; enum E{Alpha,Beta}",
            "La rue est longue, il y a 12 avenues.",
            "mon mot de passe est oublié",
            "std::fs::read(\"/home/user/x\")",
            "Add::add(a, b); 12:34:56",
            "width: 1920, height: 1080, id: 123456789",
        ] {
            assert_eq!(hidden(t), t);
        }
    }

    #[test]
    fn same_marks_from_one_question_to_the_next() {
        let r = rules();
        let a = ["Marie Dupont, 06 12 34 56 78", "D'accord."];
        let b = ["Marie Dupont, 06 12 34 56 78", "D'accord.", "Et Paul Martin ? Marie est là, paul@x.fr aussi."];
        let (m, n) = (Mask::new(&r, a.into_iter()), Mask::new(&r, b.into_iter()));
        assert_eq!(m.hide(a[0]), "CACHE_NOM_1 CACHE_NOM_2, CACHE_TEL_1");
        assert_eq!(m.hide(a[0]), n.hide(b[0]));
        assert_eq!(n.hide(b[2]), "Et CACHE_NOM_3 CACHE_NOM_4 ? CACHE_NOM_1 est là, CACHE_EMAIL_1 aussi.");
        // Un repère écrit par la personne ne se confond pas avec les nôtres.
        let t = "CACHE_TEL_1 vaut 06 12 34 56 78";
        let m = Mask::new(&r, [t].into_iter());
        assert_eq!(m.hide(t), "CACHE_TEL_1 vaut CACHE_TEL_2");
        assert_eq!(m.show(&m.hide(t)), t);
    }

    #[test]
    fn restores_a_split_answer() {
        let r = rules();
        let t = "Marie Dupont : 06 12 34 56 78";
        let m = Mask::new(&r, [t].into_iter());
        let said = "Bonjour CACHE_NOM_1 CACHE_NOM_2, C'est CACHE\\_TEL\\_1. Le CACHE_TEL_9 et cache_nom_1 ; CACHET CACHE_NOM_1";
        let want = "Bonjour Marie Dupont, C'est 06 12 34 56 78. Le CACHE_TEL_9 et Marie ; CACHET Marie";
        for n in 1..12 {
            let mut s = Restore::default();
            let chars: Vec<char> = said.chars().collect();
            let mut out: String = chars.chunks(n).map(|c| s.push(&m, &c.iter().collect::<String>())).collect();
            out += &s.end(&m);
            assert_eq!(out, want, "par {n}");
        }
        let mut v = serde_json::json!({"path": "C:\\CACHE_NOM_1", "n": 3, "l": [{"CACHE_NOM_2": "CACHE_TEL_1"}]});
        let hidden = v.clone();
        m.show_value(&mut v);
        assert_eq!(v, serde_json::json!({"path": "C:\\Marie", "n": 3, "l": [{"Dupont": "06 12 34 56 78"}]}));
        m.hide_value(&mut v);
        assert_eq!(v, hidden);
    }

    /// Aucune valeur repérée ne survit, même quand deux valeurs se chevauchent.
    #[test]
    fn nothing_found_is_left() {
        let r = rules();
        let t = "Marie Dupont <marie.dupont@x.fr> 12 rue Marie Dupont, 75011 Paris ; mdp=Dupont12 ; C:\\Users\\Marie\\Dupont12.txt ; tel 0612345678 ; id=0612345678x";
        let m = Mask::new(&r, [t].into_iter());
        let h = m.hide(t);
        assert_eq!(m.show(&h), t);
        for w in ["Marie", "marie", "Dupont12", "75011", "0612345678 "] {
            assert!(!h.contains(w), "{w} dans {h}");
        }
    }
}
