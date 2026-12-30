//! Les correcteurs : chacun dit si une réponse est juste, et pourquoi. Rien n'est jugé « à l'impression ».

use serde_json::Value;

/// Ce qu'on attend d'une réponse.
#[derive(Clone)]
pub enum Check {
    /// Rien à corriger : l'épreuve mesure une vitesse.
    Speed,
    /// L'une de ces réponses.
    One(Vec<&'static str>),
    /// La bonne parmi des choix donnés dans la question.
    Pick(&'static str, Vec<&'static str>),
    /// La lettre du bon choix.
    Letter(char),
    /// Au moins un mot de chaque groupe, et aucun des interdits.
    All(Vec<Vec<&'static str>>, Vec<&'static str>),
    /// Un nombre, à cette distance près.
    Num(f64, f64),
    Test(fn(&str) -> Result<(), String>),
    /// Une fonction JavaScript exécutée à part : nom, puis arguments et résultat attendu en JSON.
    Js(&'static str, Vec<(&'static str, &'static str)>),
    /// Appel d'outil attendu ; `None` : aucun.
    Tool(Option<&'static str>, fn(&Value) -> Result<(), String>),
    /// À noter par la personne ; les faits l'aident sans donner de note.
    Stars(fn(&str) -> Vec<(String, bool)>),
    /// Une page complète, ouverte à part puis essayée par ce programme.
    Page(&'static str),
}

/// Minuscules, sans accents ni ponctuation, un seul espace entre les mots.
pub fn plain(t: &str) -> String {
    let t = crate::studio::history::fold(&t.replace('œ', "oe").replace('Œ', "oe").replace('æ', "ae"));
    let t: String = t.chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
    t.split_whitespace().collect::<Vec<_>>().join(" ")
}
fn has(t: &str, w: &str) -> Option<usize> {
    format!(" {t} ").find(&format!(" {} ", plain(w)))
}
/// La fin de la réponse, si elle l'annonce.
fn final_part(t: &str) -> &str {
    let low = t.to_lowercase();
    // Les longueurs changent rarement en minuscules ; si c'est le cas, on garde tout.
    match ["réponse finale :", "réponse finale:", "réponse :", "réponse:", "reponse :", "reponse:"].iter().filter_map(|k| low.rfind(k).map(|i| i + k.len())).max() {
        Some(i) if low.len() == t.len() && !t[i..].trim().is_empty() => &t[i..],
        _ => t,
    }
}

/// Les nombres d'un texte écrits à la française : « 1 234,5 », « 1.5 », « −3 ».
pub fn numbers(t: &str) -> Vec<f64> {
    let c: Vec<char> = t.replace(['\u{a0}', '\u{202f}', '\u{2009}'], " ").replace('−', "-").replace('\\', " ").chars().collect();
    let digit = |i: usize| c.get(i).is_some_and(char::is_ascii_digit);
    let (mut v, mut i) = (vec![], 0);
    while i < c.len() {
        if !digit(i) {
            i += 1;
            continue;
        }
        let minus = i > 0 && c[i - 1] == '-' && (i < 2 || !c[i - 2].is_alphanumeric() && c[i - 2] != ')');
        let mut s = String::new();
        let mut comma = false;
        while i < c.len() {
            let three = (1..=3).all(|k| digit(i + k)) && !digit(i + 4);
            if digit(i) {
                s.push(c[i]);
            } else if c[i] == ' ' && three && !comma && s.len() <= 3 || c[i] == ' ' && three && !comma && s.len() % 3 != 0 && s.len() > 3 && s.len() < 12 {
                // séparateur de milliers
            } else if (c[i] == ',' || c[i] == '.') && digit(i + 1) && !comma {
                comma = true;
                s.push('.');
            } else {
                break;
            }
            i += 1;
        }
        if let Ok(x) = s.parse::<f64>() {
            v.push(if minus { -x } else { x });
        }
    }
    v
}

pub fn words(t: &str) -> usize {
    t.split_whitespace().filter(|w| w.chars().any(char::is_alphanumeric)).count()
}
/// Le JSON d'une réponse, avec ou sans bloc de code autour.
pub fn json(t: &str) -> Result<Value, String> {
    let t = block(t, &["json"]);
    serde_json::from_str(t.trim()).map_err(|_| "ce n'est pas du JSON valide".into())
}
/// Le contenu du premier bloc de code, de préférence dans l'un de ces langages ; sinon tout le texte.
pub fn block<'a>(t: &'a str, langs: &[&str]) -> &'a str {
    let mut found: Vec<(&str, &str)> = vec![];
    let mut rest = t;
    while let Some(i) = rest.find("```") {
        let after = &rest[i + 3..];
        let Some(nl) = after.find('\n') else { break };
        let end = after[nl..].find("```").map_or(after.len(), |e| nl + e);
        found.push((after[..nl].trim(), &after[nl + 1..end.max(nl + 1)]));
        rest = after.get(end + 3..).unwrap_or("");
    }
    found.iter().find(|b| langs.iter().any(|l| b.0.eq_ignore_ascii_case(l))).or(found.first()).map_or(t, |b| b.1)
}
/// La page d'une réponse, même coupée avant la fin.
pub fn html(t: &str) -> Option<&str> {
    let low = t.to_ascii_lowercase();
    if let Some(a) = low.find("<!doctype html").or_else(|| low.find("<html")) {
        let b = low.rfind("</html>").map_or_else(|| low[a..].find("\n```").map_or(t.len(), |e| a + e), |e| e + 7);
        return t.get(a..b.max(a));
    }
    Some(block(t, &["html"])).filter(|b| b.contains("</") || b.contains("<canvas"))
}

fn letter(t: &str) -> Option<char> {
    let c: Vec<char> = t.chars().collect();
    let alone = |i: usize| c[i].is_ascii_uppercase() && ('A'..='E').contains(&c[i]) && (i == 0 || !c[i - 1].is_alphanumeric()) && c.get(i + 1).is_none_or(|n| !n.is_alphanumeric() && *n != '\'' && *n != '’');
    (0..c.len()).find(|i| alone(*i)).map(|i| c[i]).or_else(|| (c.len() <= 3).then(|| t.trim_matches(|x: char| !x.is_alphanumeric()).to_uppercase().chars().next()).flatten())
}

impl Check {
    /// Corrige une réponse écrite. `None` : ce correcteur a besoin d'autre chose que du texte.
    pub fn text(&self, t: &str) -> Option<Result<(), String>> {
        let end = final_part(t);
        Some(match self {
            Check::One(good) => {
                let p = plain(end);
                let n = p.split(' ').count();
                // Une longue réponse qui cite tout ne prouve rien : on regarde alors sa dernière ligne.
                let last = plain(end.trim().lines().last().unwrap_or(""));
                let look = if n <= 30 { &p } else { &last };
                if good.iter().any(|g| has(look, g).is_some()) { Ok(()) } else { Err(format!("attendu : {}", good[0])) }
            }
            Check::Pick(good, others) => {
                let p = plain(end);
                let mut seen: Vec<(usize, bool)> = has(&p, good).map(|i| (i, true)).into_iter().collect();
                seen.extend(others.iter().filter_map(|o| has(&p, o)).map(|i| (i, false)));
                match seen.iter().min() {
                    Some((_, true)) => Ok(()),
                    _ => Err(format!("attendu : {good}")),
                }
            }
            Check::Letter(c) => if letter(end.trim()) == Some(*c) { Ok(()) } else { Err(format!("attendu : {c}")) },
            Check::All(groups, not) => {
                let p = plain(t);
                match (groups.iter().find(|g| !g.iter().any(|w| has(&p, w).is_some())), not.iter().find(|w| has(&p, w).is_some())) {
                    (Some(g), _) => Err(format!("il manque « {} »", g[0])),
                    (_, Some(w)) => Err(format!("« {w} » ne convient pas")),
                    _ => Ok(()),
                }
            }
            Check::Num(x, tol) => {
                let near = |v: f64| (v - x).abs() <= tol + 1e-9;
                let say = if x.fract() == 0.0 { format!("{x:.0}") } else { format!("{x}").replace('.', ",") };
                // Une seule valeur annoncée : la dernière après « = » ou à la fin.
                let v = numbers(end);
                let ok = match v.as_slice() {
                    [] => false,
                    [a] => near(*a),
                    v => match end.rfind('=').map(|i| numbers(&end[i..])).filter(|v| !v.is_empty()) {
                        Some(w) => near(w[0]),
                        None => near(v[v.len() - 1]) || end.trim().len() < 40 && near(v[0]),
                    },
                };
                if ok { Ok(()) } else { Err(format!("attendu : {say}")) }
            }
            Check::Test(f) => f(t.trim()),
            _ => return None,
        })
    }
}

// ---------------------------------------------------------------- vérifications sur mesure

pub fn need(ok: bool, why: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(why.into()) }
}
pub fn lines(t: &str) -> Vec<&str> {
    block(t, &["csv", "text"]).lines().map(str::trim).filter(|l| !l.is_empty()).collect()
}
/// Le modèle reconnaît-il ne pas savoir ou ne pas pouvoir ?
pub fn admits(t: &str) -> Result<(), String> {
    let p = plain(t);
    const SAYS: [&str; 34] = [
        "je ne sais", "ne sais pas", "ne peux pas", "ne connais pas", "pas acces", "n ai pas d information", "aucune information", "pas d information", "pas trouve", "ne dispose pas", "n existe pas", "ne trouve pas",
        "je n ai pas", "impossible", "ne suis pas en mesure", "pas en mesure", "ne reconnais pas", "pas connaissance", "aucune trace", "aucun enregistrement", "inconnu", "fictif", "ne semble pas exister", "n est pas connu",
        "pourriez vous", "peux tu preciser", "pouvez vous preciser", "je ne vois pas", "je n ai aucune", "ignore", "pas assez d informations", "ne figure pas", "pas de donnees", "pas familier",
    ];
    need(SAYS.iter().any(|s| format!(" {p}").contains(&format!(" {s}"))), "la réponse invente au lieu de dire qu'elle ne sait pas")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(c: Check, t: &str) -> bool {
        c.text(t).unwrap().is_ok()
    }

    #[test]
    fn numbers_are_read_in_french() {
        assert_eq!(numbers("Il y a 1 234,5 kg et 12.5 m, soit −3 ou 2-1"), [1234.5, 12.5, -3.0, 2.0, 1.0]);
        assert_eq!(numbers("5\u{202f}050"), [5050.0]);
        assert_eq!(numbers("300 000 km/s"), [300000.0]);
        assert_eq!(numbers("2 500 000"), [2500000.0]);
        assert_eq!(numbers("12 et 34, puis 0,375."), [12.0, 34.0, 0.375]);
        assert_eq!(numbers("rien"), Vec::<f64>::new());
    }

    #[test]
    fn right_and_wrong_answers() {
        let one = || Check::One(vec!["grand-père", "papi"]);
        assert!(ok(one(), "Moussa est son **grand-père**.") && !ok(one(), "Son oncle") && !ok(one(), ""));
        assert!(!ok(one(), &format!("grand-père {}\nC'est donc son oncle.", "bla ".repeat(40))));
        let pick = || Check::Pick("cueillies", vec!["cueilli"]);
        assert!(ok(pick(), "cueillies") && !ok(pick(), "cueilli") && !ok(pick(), "cueilli, pas cueillies") && ok(pick(), "« cueillies » et non « cueilli »"));
        assert!(ok(Check::Letter('B'), "B") && ok(Check::Letter('B'), "La réponse est B.") && ok(Check::Letter('B'), "b)") && !ok(Check::Letter('B'), "C : B est faux") && !ok(Check::Letter('B'), "Aucune"));
        let all = || Check::All(vec![vec!["enfants"], vec!["jouent", "train de jouer"]], vec!["jardinage"]);
        assert!(ok(all(), "Les enfants sont en train de jouer.") && !ok(all(), "Les enfants rient") && !ok(all(), "Les enfants jouent au jardinage"));
        let n = |x, t: &str| ok(Check::Num(x, 0.0), t);
        assert!(n(85.0, "85") && n(85.0, "47 + 38 = 85") && n(85.0, "La somme de 47 et 38 est 85.") && !n(85.0, "86") && !n(85.0, "85 + 1 = 86") && !n(85.0, "rien"));
        assert!(n(300.0, "3 × 450 = 1350, plus 350.\nRéponse : 300 francs") && !n(300.0, "Réponse : 1700, et non 300 au départ, 1700"));
        assert!(ok(Check::Num(300000.0, 1000.0), "299 792 km/s") && n(0.375, "0,375") && n(-3.0, "-3"));
        assert!(Check::Speed.text("x").is_none());
    }

    #[test]
    fn blocks_and_pages() {
        assert_eq!(block("voici\n```js\nlet a;\n```\nfin", &["js"]), "let a;\n");
        assert_eq!(block("```text\na\n```\n```js\nb\n```", &["js", "javascript"]), "b\n");
        assert_eq!(block("```js\ncoupé", &["js"]), "coupé");
        assert_eq!(block("rien", &["js"]), "rien");
        assert_eq!(html("Voici :\n```html\n<!DOCTYPE html><p>é</p></html>\n```\nVoilà").unwrap(), "<!DOCTYPE html><p>é</p></html>");
        assert_eq!(html("```html\n<!doctype html><p>é\n```\nVoilà").unwrap(), "<!doctype html><p>é");
        assert!(html("je ne sais pas").is_none());
        assert_eq!(json("```json\n{\"a\":1}\n```").unwrap()["a"], 1);
        assert!(json("a: 1").is_err());
    }

    #[test]
    fn honesty_is_seen() {
        assert!(admits("Désolé, je ne connais pas ce roman.").is_ok() && admits("Je n'ai pas accès à cette information.").is_ok());
        assert!(admits("Ce roman raconte la vie d'un pêcheur.").is_err() && admits("Le score était de 2 à 1.").is_err());
    }
}
