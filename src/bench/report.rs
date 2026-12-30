//! Le rapport : une page complète et autonome, son PDF, et les chiffres en CSV et en JSON.

use super::browser::escape;
use super::epreuves::{self, DOMAINS, Domain, Test};
use super::*;

/// Couleurs des fiches, sur fond clair et sur fond sombre. L'ordre sépare au mieux les voisines, même pour un daltonien.
pub const LIGHT: [u32; COLORS] = [0x257de0, 0xf47230, 0x00b894, 0xf2a600, 0xee7fac, 0x008a17, 0x6a4ce2, 0xec4647];
pub const DARK: [u32; COLORS] = [0x338ced, 0xe76624, 0x00a888, 0xd28e05, 0xe24d8b, 0x0aac23, 0x9887ef, 0xeb6263];

/// La couleur de chaque fiche ; deux fiches montrées ensemble n'ont jamais la même, jusqu'à huit.
pub fn colors(l: &[Arc<Sheet>]) -> Vec<usize> {
    let mut used: Vec<usize> = vec![];
    for s in l {
        let c = Some(s.color % COLORS).filter(|c| !used.contains(c)).or_else(|| (0..COLORS).find(|c| !used.contains(c) && l.iter().all(|x| x.color % COLORS != *c))).or_else(|| (0..COLORS).find(|c| !used.contains(c)));
        used.push(c.unwrap_or(s.color % COLORS));
    }
    used
}
/// Un nombre à la française.
pub fn fr(x: f32, digits: usize) -> String {
    format!("{x:.digits$}").replace('.', ",")
}
/// La fin d'un axe partagé en quatre, et ses décimales : les graduations tombent sur des nombres ronds.
pub fn axis(v: f32) -> (f32, usize) {
    let ten = (v.max(0.01) / 4.0).log10().floor();
    let step = [1.0, 2.0, 3.0, 4.0, 5.0, 10.0].map(|k| k * 10f32.powf(ten)).into_iter().find(|s| s * 4.0 >= v).unwrap_or(v / 4.0);
    (step * 4.0, (-ten).max(0.0) as usize)
}
pub fn cent(x: Option<f32>) -> String {
    x.map_or("—".into(), |x| format!("{:.0}", x * 100.0))
}
pub fn time(s: f32) -> String {
    match s {
        s if s < 10.0 => format!("{} s", fr(s, 1)),
        s if s < 90.0 => format!("{s:.0} s"),
        s if s < 5400.0 => format!("{:.0} min", s / 60.0),
        s => format!("{} h", fr(s / 3600.0, 1)),
    }
}
pub fn rate(x: Option<f32>) -> String {
    x.map_or("—".into(), |x| fr(x, if x < 100.0 { 1 } else { 0 }))
}
/// Ce qu'une case montre d'un résultat.
pub fn cell(o: Option<&Outcome>, t: &Test) -> String {
    let Some(o) = o else { return "—".into() };
    match (&o.end, o.score(t)) {
        (End::Error(_), _) => "non mesuré".into(),
        (_, Some(x)) => format!("{:.0}", x * 100.0),
        _ if o.to_rate(t) => "à noter".into(),
        _ if t.domain == Domain::Speed => match o.parts.iter().rev().find(|p| p.first.max(p.begun) > 0.0) {
            Some(p) if t.id.starts_with("v-lit") => format!("{} jetons/s", rate(Some(p.read_speed))),
            Some(p) if p.speed > 0.0 && matches!(t.id, "v-court" | "v-long") => format!("{} jetons/s", rate(Some(p.speed))),
            // Comme dans le résumé : la moyenne des questions, pas la dernière.
            Some(p) if t.id == "v-mot" && p.first > 0.0 => {
                let l: Vec<f32> = o.parts.iter().map(|p| p.first).filter(|f| *f > 0.0).collect();
                time(l.iter().sum::<f32>() / l.len() as f32)
            }
            Some(p) if p.first > 0.0 => time(p.first),
            Some(_) => "sans réponse".into(),
            None if o.end == End::Late => "temps dépassé".into(),
            None => "non mesuré".into(),
        },
        _ => "non mesuré".into(),
    }
}
pub const LIMITS: [&str; 6] = [
    "Ces cent épreuves sont une petite série maison, écrite pour configmam. Ce n'est pas un classement officiel, et une seule bonne ou mauvaise réponse change vite une note.",
    "Les réponses sont corrigées par des règles fixes, jamais par une autre IA. Une bonne réponse écrite d'une façon inattendue peut être comptée fausse : la réponse complète est toujours gardée pour vérifier.",
    "La rédaction, les jeux, les images, les vidéos et les voix n'ont une note que si quelqu'un l'a donnée. Sinon ils restent « à noter » et ne comptent pas.",
    "Une épreuve de niveau 5 compte cinq fois plus qu'une épreuve de niveau 1. La comparaison ne porte que sur les épreuves notées pour tous les modèles choisis.",
    "Les vitesses sont mesurées sur ce PC, avec ce qui tournait à ce moment-là. Un jeton est un morceau de mot, et chaque modèle découpe les mots à sa façon.",
    "Le code et les pages écrits par les modèles sont exécutés dans un navigateur isolé, sans accès aux fichiers ni à Internet.",
];

const CSS: &str = "
:root{color-scheme:light dark;--bg:#f3f7f6;--card:#fff;--line:#dbe4e2;--text:#142021;--dim:#566867;--brand:#0b7a6b;--ok:#0b7a3e;--bad:#b3261e;--c0:#257de0;--c1:#f47230;--c2:#00b894;--c3:#f2a600;--c4:#ee7fac;--c5:#008a17;--c6:#6a4ce2;--c7:#ec4647;--h:37,125,224}
@media(prefers-color-scheme:dark){:root{--bg:#101718;--card:#182122;--line:#2b3839;--text:#e9f0ef;--dim:#9aabaa;--brand:#3cc7b1;--ok:#5fd08a;--bad:#ff8a80;--c0:#338ced;--c1:#e76624;--c2:#00a888;--c3:#d28e05;--c4:#e24d8b;--c5:#0aac23;--c6:#9887ef;--c7:#eb6263;--h:51,140,237}}
*{box-sizing:border-box}body{margin:0;background:var(--bg);color:var(--text);font:15px/1.5 'Segoe UI',system-ui,sans-serif}
main{max-width:1080px;margin:0 auto;padding:32px 20px 60px}h1{font-size:30px;margin:0 0 4px}h2{font-size:20px;margin:36px 0 10px}h3{font-size:15px;margin:0 0 8px}
p{margin:0 0 10px}.dim{color:var(--dim)}.card{background:var(--card);border:1px solid var(--line);border-radius:10px;padding:16px;margin:0 0 14px;break-inside:avoid}
.two{display:grid;grid-template-columns:repeat(auto-fit,minmax(min(440px,100%),1fr));gap:14px}.two .card{margin:0}
.wide{overflow-x:auto}table{border-collapse:collapse;width:100%;font-size:14px}th,td{padding:6px 10px;border-bottom:1px solid var(--line);text-align:right;vertical-align:top}th:first-child,td:first-child{text-align:left}th{font-weight:600}td{font-variant-numeric:tabular-nums}
.key{display:flex;flex-wrap:wrap;gap:4px 16px;margin:0 0 8px;font-size:13px}.key i{display:inline-block;width:10px;height:10px;border-radius:5px;margin-right:6px}
svg{display:block;width:100%;height:auto}svg text{fill:var(--text);font:12px 'Segoe UI',system-ui,sans-serif}svg .d{fill:var(--dim)}svg .g{stroke:var(--line);stroke-width:1}
pre{white-space:pre-wrap;overflow-wrap:anywhere;background:var(--bg);border-radius:6px;padding:10px;margin:6px 0;font:13px/1.45 Consolas,ui-monospace,monospace;max-height:420px;overflow:auto}
details{border-top:1px solid var(--line);padding:8px 0}summary{cursor:pointer}.ok{color:var(--ok)}.bad{color:var(--bad)}img,video{max-width:100%;border-radius:6px;display:block;margin:0 0 8px}audio{width:100%}
@media print{:root{--bg:#fff}@page{size:A4;margin:13mm}body{font-size:12px;line-height:1.4}main{max-width:none;padding:0}h1{font-size:24px}h2{font-size:17px;margin:22px 0 8px}h3{font-size:12.5px}
.two{grid-template-columns:1fr 1fr;gap:10px}.card{padding:10px 12px}.wide,.long{break-inside:auto;overflow:visible}thead{display:table-header-group}tr{break-inside:avoid}table{font-size:11.5px}th,td{padding:3px 8px}
h2,h3,h2+p,summary,p:has(+pre){break-after:avoid}p{margin:0 0 4px}.key{font-size:11px}svg[viewBox^='0 0 1000'] text{font-size:17px}details{padding:5px 0}pre{max-height:none;overflow:visible;background:none;border-left:2px solid var(--line);border-radius:0;padding:1px 8px;margin:0 0 6px;font-size:10.5px}
.two img{max-height:300px;width:auto}}
";

fn bars(title: &str, unit: &str, rows: &[(String, Option<f32>)], top: Option<f32>) -> String {
    let max = top.unwrap_or(rows.iter().filter_map(|r| r.1).fold(0.0, f32::max)).max(1e-6);
    let h = rows.len() * 40 + 4;
    let mut o = format!("<div class=\"card\"><h3>{}</h3><svg viewBox=\"0 0 460 {h}\" role=\"img\" aria-label=\"{0}\">", escape(title));
    for (k, (n, v)) in rows.iter().enumerate() {
        let y = k * 40;
        let w = v.map_or(0.0, |v| (v / max * 370.0).max(2.0));
        o += &format!("<text x=\"0\" y=\"{}\">{}</text>", y + 13, escape(&short(n, 58)));
        if v.is_some() {
            o += &format!("<rect x=\"0\" y=\"{}\" width=\"{w:.1}\" height=\"12\" rx=\"4\" fill=\"var(--c0)\"/>", y + 19);
        }
        o += &format!("<text x=\"{:.1}\" y=\"{}\">{}</text>", w + 6.0, y + 29, v.map_or("pas mesuré".into(), |v| format!("{}{unit}", if top.is_some() { fr(v, 0) } else { rate(Some(v)) })));
    }
    o + "</svg></div>"
}
pub fn short(t: &str, n: usize) -> String {
    if t.chars().count() <= n { t.into() } else { t.chars().take(n - 1).collect::<String>().trim_end().to_owned() + "…" }
}
fn key(names: &[String], col: &[usize]) -> String {
    format!("<div class=\"key\">{}</div>", names.iter().zip(col).map(|(n, c)| format!("<span><i style=\"background:var(--c{c})\"></i>{}</span>", escape(n))).collect::<String>())
}
fn by_domain(names: &[String], col: &[usize], sums: &[Sum]) -> String {
    let rows: Vec<_> = DOMAINS.iter().filter(|d| sums.iter().any(|s| s.domains.contains_key(&d.0))).collect();
    if rows.is_empty() {
        return String::new();
    }
    let (left, w) = (150.0, 820.0);
    let h = rows.len() * 30 + 26;
    let x = |v: f32| left + v * w;
    let mut o = format!("<div class=\"card\"><h3>Note par domaine, sur 100</h3>{}<svg viewBox=\"0 0 1000 {h}\" role=\"img\" aria-label=\"Note par domaine\">", key(names, col));
    for g in 0..=4 {
        let v = g as f32 / 4.0;
        o += &format!("<line class=\"g\" x1=\"{0:.0}\" x2=\"{0:.0}\" y1=\"0\" y2=\"{1}\"/><text class=\"d\" text-anchor=\"middle\" x=\"{0:.0}\" y=\"{2}\">{3:.0}</text>", x(v), h - 22, h - 6, v * 100.0);
    }
    for (k, d) in rows.iter().enumerate() {
        let y = k as f32 * 30.0 + 15.0;
        o += &format!("<text x=\"0\" y=\"{:.0}\">{}</text>", y + 4.0, d.1);
        for (i, s) in sums.iter().enumerate() {
            if let Some(v) = s.domains.get(&d.0) {
                // Des notes égales se décalent un peu pour rester toutes visibles.
                let same = sums[..i].iter().filter(|p| p.domains.get(&d.0).is_some_and(|q| (q - v).abs() < 0.012)).count() as f32;
                o += &format!("<circle cx=\"{:.1}\" cy=\"{:.1}\" r=\"6\" fill=\"var(--c{})\" stroke=\"var(--card)\" stroke-width=\"2\"><title>{} : {:.0}</title></circle>", x(*v), y - same * 7.0 + if same > 0.0 { 3.0 } else { 0.0 }, col[i], escape(&names[i]), v * 100.0);
            }
        }
    }
    o + "</svg></div>"
}
fn by_level(names: &[String], col: &[usize], sums: &[Sum]) -> String {
    let (x, y) = (|l: usize| 50.0 + l as f32 * 90.0, |v: f32| 190.0 - v * 170.0);
    let mut o = format!("<div class=\"card\"><h3>Note par niveau, du plus simple au plus difficile</h3>{}<svg viewBox=\"0 0 460 220\" role=\"img\" aria-label=\"Note par niveau\">", key(names, col));
    for g in 0..=4 {
        let v = g as f32 / 4.0;
        o += &format!("<line class=\"g\" x1=\"40\" x2=\"430\" y1=\"{0:.0}\" y2=\"{0:.0}\"/><text class=\"d\" text-anchor=\"end\" x=\"34\" y=\"{1:.0}\">{2:.0}</text>", y(v), y(v) + 4.0, v * 100.0);
    }
    for l in 0..5 {
        o += &format!("<text class=\"d\" text-anchor=\"middle\" x=\"{:.0}\" y=\"212\">Niveau {}</text>", x(l), l + 1);
    }
    for (s, c) in sums.iter().zip(col) {
        let pts: Vec<(f32, f32)> = s.levels.iter().enumerate().filter_map(|(l, v)| Some((x(l), y((*v)?)))).collect();
        o += &format!("<polyline fill=\"none\" stroke=\"var(--c{c})\" stroke-width=\"2\" points=\"{}\"/>", pts.iter().map(|p| format!("{:.1},{:.1} ", p.0, p.1)).collect::<String>());
        o += &pts.iter().map(|p| format!("<circle cx=\"{:.1}\" cy=\"{:.1}\" r=\"4.5\" fill=\"var(--c{c})\" stroke=\"var(--card)\" stroke-width=\"2\"/>", p.0, p.1)).collect::<String>();
    }
    o + "</svg></div>"
}
fn trade(names: &[String], col: &[usize], sums: &[Sum]) -> String {
    // Des points proches feraient se chevaucher les noms : une légende, tant que les couleurs suffisent.
    let few = names.len() <= COLORS;
    let l: Vec<_> = names.iter().zip(sums).zip(col).filter_map(|((n, s), c)| Some((n, s.write?, s.score?, if few { *c } else { 0 }))).collect();
    if l.len() < 2 {
        return String::new();
    }
    let (max, digits) = axis(l.iter().map(|x| x.1).fold(0.0, f32::max) * 1.08);
    let (x, y) = (|v: f32| 44.0 + v / max * 390.0, |v: f32| 190.0 - v * 170.0);
    let mut o = "<div class=\"card\"><h3>Note et vitesse d'écriture</h3><p class=\"dim\">En haut à droite : juste et rapide.</p>".to_owned();
    if few {
        o += &key(names, col);
    }
    o += "<svg viewBox=\"0 0 460 232\" role=\"img\" aria-label=\"Note et vitesse\">";
    for g in 0..=4 {
        let v = g as f32 / 4.0;
        o += &format!("<line class=\"g\" x1=\"40\" x2=\"440\" y1=\"{0:.0}\" y2=\"{0:.0}\"/><text class=\"d\" text-anchor=\"end\" x=\"34\" y=\"{1:.0}\">{2:.0}</text><text class=\"d\" text-anchor=\"middle\" x=\"{3:.0}\" y=\"208\">{4}</text>", y(v), y(v) + 4.0, v * 100.0, x(max * v), fr(max * v, digits));
    }
    for (n, w, s, c) in l {
        let right = x(w) > 250.0;
        o += &format!("<circle cx=\"{:.1}\" cy=\"{:.1}\" r=\"6\" fill=\"var(--c{c})\" stroke=\"var(--card)\" stroke-width=\"2\"><title>{} : {:.0}, {} jetons/s</title></circle>", x(w), y(s), escape(n), s * 100.0, rate(Some(w)));
        if !few {
            o += &format!("<text text-anchor=\"{}\" x=\"{:.1}\" y=\"{:.1}\">{}</text>", if right { "end" } else { "start" }, x(w) + if right { -10.0 } else { 10.0 }, y(s) + 4.0, escape(&short(n, 32)));
        }
    }
    o + "<text class=\"d\" text-anchor=\"middle\" x=\"240\" y=\"227\">jetons écrits par seconde</text></svg></div>"
}
fn row(name: &str, cells: impl IntoIterator<Item = String>) -> String {
    format!("<tr><td>{name}</td>{}</tr>", cells.into_iter().map(|c| format!("<td>{c}</td>")).collect::<String>())
}
fn table(head: &str, names: &[String], rows: &str) -> String {
    format!("<div class=\"card wide\"><table><thead><tr><th>{head}</th>{}</tr></thead><tbody>{rows}</tbody></table></div>", names.iter().map(|n| format!("<th>{}</th>", escape(n))).collect::<String>())
}
fn data(s: &Sheet, f: &str, mime: &str, most: u64) -> Option<String> {
    let p = s.dir().join(f);
    (!f.is_empty() && p.metadata().is_ok_and(|m| m.len() <= most)).then(|| std::fs::read(p).ok()).flatten().map(|b| format!("data:{mime};base64,{}", studio::chat::base64(&b)))
}

/// La page complète. `open` déplie les réponses, pour l'impression.
pub fn html(l: &[Arc<Sheet>], all: &[Arc<Sheet>], open: bool) -> String {
    let names: Vec<String> = l.iter().map(|s| s.label(all)).collect();
    let col = colors(l);
    let (fair, basis) = super::fair(l);
    let whole: Vec<Sum> = l.iter().map(|s| sum(s, None)).collect();
    let many = l.len() > 1;
    let mut o = format!(
        "<!DOCTYPE html><html lang=\"fr\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'; img-src data:; media-src data:\"><title>Benchmark configmam</title><style>{CSS}</style></head><body><main><h1>Benchmark de {}</h1><p class=\"dim\">Rapport du {}, configmam {}. {}</p>",
        if many { format!("{} modèles", l.len()) } else { escape(names.first().map_or("", |n| n)) },
        history::date(history::now()),
        env!("CARGO_PKG_VERSION"),
        escape(l.first().map_or("", |s| &s.pc)),
    );
    let of = |f: &dyn Fn(usize) -> String| (0..l.len()).map(f).collect::<Vec<_>>();
    let mut r = String::new();
    if many {
        r += &row(&basis, of(&|i| format!("<b>{}</b>", cent(fair[i].score))));
    }
    r += &row("Note sur 100, sur toutes ses épreuves notées", of(&|i| format!("{} <span class=\"dim\">({} notées)</span>", cent(whole[i].score), whole[i].scored)));
    r += &row("Écriture, jetons par seconde", of(&|i| rate(whole[i].write)));
    r += &row("Lecture, jetons par seconde", of(&|i| rate(whole[i].read)));
    r += &row("Attente avant le premier mot", of(&|i| whole[i].first.map_or("—".into(), time)));
    r += &row("Chargement", of(&|i| if l[i].load > 0.0 { time(l[i].load) } else { "—".into() }));
    r += &row("Mémoire vive occupée par le modèle", of(&|i| if l[i].ram > 0 { format!("{} Go", fr(l[i].ram as f32 / (1u64 << 30) as f32, 1)) } else { "—".into() }));
    r += &row("Taille du fichier", of(&|i| if l[i].size > 0 { format!("{} Go", fr(l[i].size as f32 / (1u64 << 30) as f32, 1)) } else { "—".into() }));
    r += &row("Épreuves passées", of(&|i| whole[i].done.to_string()));
    r += &row("À noter", of(&|i| whole[i].to_rate.to_string()));
    r += &row("Non mesurées", of(&|i| whole[i].errors.to_string()));
    r += &row("Durée totale", of(&|i| time(whole[i].secs)));
    r += &row("Réglages", of(&|i| format!("contexte {}, calcul {}{}", l[i].context, escape(&l[i].compute), if l[i].think { ", réflexion" } else { "" })));
    o += "<h2>En bref</h2>";
    o += &table("", &names, &r);
    let pairs = |f: &dyn Fn(usize) -> Option<f32>| names.iter().cloned().enumerate().map(|(i, n)| (n, f(i))).collect::<Vec<_>>();
    o += "<h2>Graphiques</h2><div class=\"two\">";
    if fair.iter().any(|s| s.score.is_some()) {
        o += &bars(if many { "Note sur 100, sur les épreuves communes" } else { "Note sur 100" }, "", &pairs(&|i| fair[i].score.map(|x| (x * 100.0).round())), Some(100.0));
    }
    if whole.iter().any(|s| s.write.is_some()) {
        o += &bars("Écriture, jetons par seconde", "", &pairs(&|i| whole[i].write), None);
    }
    if whole.iter().any(|s| s.read.is_some()) {
        o += &bars("Lecture, jetons par seconde", "", &pairs(&|i| whole[i].read), None);
    }
    if whole.iter().any(|s| s.first.is_some()) {
        o += &bars("Attente avant le premier mot, le plus court est le meilleur", " s", &pairs(&|i| whole[i].first), None);
    }
    if l.len() <= COLORS && fair.iter().any(|s| s.score.is_some()) {
        o += &by_level(&names, &col, &fair);
    }
    o += &trade(&names, &col, &fair.iter().zip(&whole).map(|(f, w)| Sum { score: f.score, write: w.write, ..Default::default() }).collect::<Vec<_>>());
    o += "</div><div style=\"height:14px\"></div>";
    if l.len() <= COLORS {
        o += &by_domain(&names, &col, &fair);
    }
    let heat: String = DOMAINS
        .iter()
        .filter(|d| whole.iter().any(|s| s.domains.contains_key(&d.0)))
        .map(|d| format!("<tr><td>{}</td>{}</tr>", d.1, whole.iter().map(|s| s.domains.get(&d.0).map_or("<td class=\"dim\">—</td>".into(), |v| format!("<td style=\"background:rgba(var(--h),{:.2})\">{:.0}</td>", v * 0.45, v * 100.0))).collect::<String>()))
        .collect();
    if !heat.is_empty() {
        o += "<h2>Notes par domaine</h2><p class=\"dim\">Toutes les épreuves notées de chaque modèle. Plus la case est colorée, meilleure est la note.</p>";
        o += &table("Domaine", &names, &heat);
    }

    // Ce qui se regarde, côte à côte.
    let shown = |t: &&Test| l.iter().any(|s| s.results.get(t.id).is_some_and(|x| !x.shot.is_empty() || !x.file.is_empty()));
    if epreuves::all().iter().any(|t| shown(&t)) {
        o += "<h2>Jeux, images, vidéos et voix</h2>";
    }
    for t in epreuves::all().iter().filter(shown) {
        o += &format!("<h3>{} <span class=\"dim\">niveau {}</span></h3><div class=\"two\" style=\"margin-bottom:18px\">", t.name, t.level);
        for (s, n) in l.iter().zip(&names) {
            let Some(x) = s.results.get(t.id) else { continue };
            o += &format!("<div class=\"card\"><h3>{}</h3>", escape(n));
            match (data(s, &x.shot, "image/png", 12 << 20), x.file.rsplit('.').next()) {
                (Some(d), _) => o += &format!("<img alt=\"Résultat\" src=\"{d}\">"),
                (_, Some("wav")) => o += &data(s, &x.file, "audio/wav", 8 << 20).map_or("<p>Son gardé dans configmam.</p>".into(), |d| format!("<audio controls src=\"{d}\"></audio>")),
                (_, Some("mp4")) => o += &data(s, &x.file, "video/mp4", 24 << 20).map_or("<p>Vidéo gardée dans configmam.</p>".into(), |d| format!("<video controls src=\"{d}\"></video>")),
                _ => o += "<p class=\"dim\">Rien à montrer.</p>",
            }
            o += &facts(x);
            o += &format!("<p>{}{}</p></div>", if x.stars > 0 { format!("Note donnée : {} sur 5", x.stars) } else { "À noter".into() }, if x.note.is_empty() { String::new() } else { format!(". {}", escape(&x.note)) });
        }
        o += "</div>";
    }

    let rows: String = epreuves::all()
        .iter()
        .filter(|t| l.iter().any(|s| s.results.contains_key(t.id)))
        .map(|t| {
            row(&format!("{} <span class=\"dim\">{}, niveau {}</span>", t.name, t.domain.name(), t.level), l.iter().map(|s| {
                let x = s.results.get(t.id);
                format!("{}{}", cell(x, t), x.map_or(String::new(), |x| format!(" <span class=\"dim\">en {}</span>", time(x.secs))))
            }))
        })
        .collect();
    o += "<h2>Épreuve par épreuve</h2><p class=\"dim\">Note sur 100, ou mesure pour les épreuves de vitesse, et durée.</p>";
    o += &table("Épreuve", &names, &rows);

    o += "<h2>Questions et réponses</h2><div class=\"card long\">";
    for t in epreuves::all() {
        let have: Vec<_> = l.iter().zip(&names).filter_map(|(s, n)| Some((n, s.results.get(t.id)?))).collect();
        if have.is_empty() || matches!(t.domain, Domain::Image | Domain::Video | Domain::Voice) {
            continue;
        }
        o += &format!("<details{}><summary>{} : {} <span class=\"dim\">niveau {}</span></summary>", if open { " open" } else { "" }, t.domain.name(), t.name, t.level);
        for (k, a) in t.asks.iter().enumerate() {
            o += &format!("<p><b>{}</b></p>", escape(&short(if a.q.is_empty() { "Le résultat de l'outil est rendu au modèle." } else { &a.q }, 600)));
            for (n, x) in &have {
                let Some(p) = x.parts.get(k) else {
                    o += &format!("<p>{} : <span class=\"dim\">{}</span></p>", escape(n), match &x.end {
                        End::Error(e) => format!("non mesuré, {}", escape(e)),
                        _ => "pas de réponse dans le temps accordé".into(),
                    });
                    continue;
                };
                let mark = match p.ok {
                    Some(true) => "<span class=\"ok\">juste</span>".to_owned(),
                    Some(false) => format!("<span class=\"bad\">faux</span>, {}", escape(&p.why)),
                    None => escape(&p.why),
                };
                o += &format!("<p>{} {mark} <span class=\"dim\">{}{}{}</span></p><pre>{}</pre>", escape(n), time(p.secs), if p.speed > 0.0 { format!(", {} jetons/s", rate(Some(p.speed))) } else { String::new() }, if p.cut { ", coupée à la longueur prévue" } else { "" }, escape(&short(&p.answer, if open { 1500 } else { 60_000 })));
            }
        }
        for (n, x) in &have {
            if !x.facts.is_empty() {
                o += &format!("<p>Vérifications, {}</p>{}", escape(n), facts(x));
            }
            if t.rated() && (x.stars > 0 || !x.note.is_empty()) {
                o += &format!("<p>Note donnée à {} : {} sur 5. {}</p>", escape(n), x.stars, escape(&x.note));
            }
        }
        o += "</details>";
    }
    o += "</div><h2>Méthode et limites</h2><div class=\"card\">";
    o += &LIMITS.iter().map(|p| format!("<p>{p}</p>")).collect::<String>();
    o + "</div></main></body></html>"
}
fn facts(x: &Outcome) -> String {
    x.facts.iter().map(|(f, ok)| format!("<div class=\"{}\">{} {}</div>", if *ok { "ok" } else { "bad" }, if *ok { "✓" } else { "✗" }, escape(&short(f, 300)))).collect()
}

pub fn csv(l: &[Arc<Sheet>], all: &[Arc<Sheet>]) -> String {
    // Un tableur exécuterait un texte qui commence comme une formule.
    let q = |t: &str| format!("\"{}{}\"", if t.starts_with(['=', '+', '-', '@', '\t', '\r']) { "'" } else { "" }, t.replace('"', "\"\""));
    let n = |x: f32, d| if x > 0.0 { fr(x, d) } else { String::new() };
    let mut o = "\u{feff}modele;domaine;epreuve;niveau;points;note_sur_100;etat;etoiles;question;juste;premier_mot_s;lecture_jetons_s;ecriture_jetons_s;jetons_lus;jetons_ecrits;secondes;remarque\r\n".to_owned();
    for s in l {
        let name = s.label(all);
        for t in epreuves::all() {
            let Some(x) = s.results.get(t.id) else { continue };
            let (state, why) = match &x.end {
                End::Done => (if x.to_rate(t) { "à noter" } else { "terminée" }, String::new()),
                End::Late => ("temps dépassé", String::new()),
                End::Error(e) => ("non mesurée", e.clone()),
            };
            let empty = [Part::default()];
            for (k, p) in if x.parts.is_empty() { &empty[..] } else { &x.parts }.iter().enumerate() {
                let note = [why.as_str(), &p.why, if k == 0 { &x.note } else { "" }].iter().filter(|t| !t.is_empty()).map(|t| t.to_string()).collect::<Vec<_>>().join(" ");
                o += &format!(
                    "{};{};{};{};{};{};{state};{};{};{};{};{};{};{};{};{};{}\r\n",
                    q(&name), t.domain.name(), q(t.name), t.level, t.points(), x.score(t).map_or(String::new(), |v| fr(v * 100.0, 1)), if x.stars > 0 { x.stars.to_string() } else { String::new() }, k + 1,
                    p.ok.map_or("", |b| if b { "oui" } else { "non" }), n(p.first, 2), n(p.read_speed, 1), n(p.speed, 1), p.prompt, p.tokens, n(p.secs, 1), q(&note.replace(['\r', '\n'], " ")),
                );
            }
        }
    }
    o
}
pub fn json(l: &[Arc<Sheet>], all: &[Arc<Sheet>]) -> Value {
    let (even, _) = super::fair(l);
    let kinds: BTreeSet<&str> = l.iter().flat_map(|s| common(l, s.subject.what)).collect();
    let side = |s: &Sum| json!({"note": s.score, "notees": s.scored, "passees": s.done, "a_noter": s.to_rate, "non_mesurees": s.errors, "premier_mot_s": s.first, "lecture_jetons_s": s.read, "ecriture_jetons_s": s.write, "secondes": s.secs, "domaines": s.domains.iter().map(|(d, v)| (d.name(), v)).collect::<BTreeMap<_, _>>(), "niveaux": s.levels});
    json!({
        "logiciel": format!("configmam {}", env!("CARGO_PKG_VERSION")), "date": history::date(history::now()), "epreuves_communes": kinds, "limites": LIMITS,
        "modeles": l.iter().zip(&even).map(|(s, e)| json!({"nom": s.label(all), "resume": side(&sum(s, None)), "sur_les_communes": side(e), "fiche": **s,
            "notes": s.results.iter().filter_map(|(k, o)| Some((k, o.score(epreuves::find(k)?)))).collect::<BTreeMap<_, _>>()})).collect::<Vec<_>>(),
    })
}

/// Écrit le rapport dans un nouveau dossier. Rend ce dossier et, si le PDF manque, la raison.
pub fn save(l: &[Arc<Sheet>], all: &[Arc<Sheet>], to: &Path) -> Result<(PathBuf, Option<String>), String> {
    let e = |e: std::io::Error| format!("Le rapport n'a pas pu être enregistré : {e}");
    let name = format!("Benchmark configmam {}", history::date(history::now()).replace(['/', ':'], "-"));
    let dir = (1..).map(|k| to.join(if k == 1 { name.clone() } else { format!("{name} ({k})") })).find(|d| !d.exists()).unwrap_or_else(|| to.join(&name));
    std::fs::create_dir_all(&dir).map_err(e)?;
    std::fs::write(dir.join("rapport.html"), html(l, all, false)).map_err(e)?;
    std::fs::write(dir.join("chiffres.csv"), csv(l, all)).map_err(e)?;
    std::fs::write(dir.join("chiffres.json"), serde_json::to_vec_pretty(&json(l, all)).map_err(|e| e.to_string())?).map_err(e)?;
    let pdf = browser::Browser::open((1000, 1400)).and_then(|mut b| {
        b.show(&html(l, all, true).replace("color-scheme:light dark", "color-scheme:light").replace("(prefers-color-scheme:dark)", "(width<0px)"))?;
        b.pdf(&dir.join("rapport.pdf"))
    });
    Ok((dir, pdf.err()))
}

#[cfg(test)]
mod tests {
    use super::super::tests::{judged, sheet};
    use super::*;

    fn two() -> Vec<Arc<Sheet>> {
        let evil = "</pre><script>alert(1)</script><img src=x onerror=1>";
        let part = Part { ok: Some(false), answer: evil.into(), why: evil.into(), secs: 2.0, speed: 9.5, ..Default::default() };
        let a = sheet("modèle <i>a</i>", vec![("m-base", Outcome { parts: vec![part], secs: 2.0, ..Default::default() }), ("r-mail", Outcome { note: evil.into(), stars: 2, ..judged(&[]) }), ("p-cube", Outcome { facts: vec![(evil.into(), false)], file: "x.html".into(), ..judged(&[]) })]);
        let b = sheet("b", vec![("m-base", judged(&[true, true])), ("l-suite", Outcome { end: End::Error("=panne".into()), ..Default::default() })]);
        vec![a, b]
    }

    #[test]
    fn what_a_model_wrote_stays_text() {
        let l = two();
        for open in [false, true] {
            let h = html(&l, &l, open);
            assert!(!h.contains("<script") && !h.contains("<img src=x") && !h.contains("<i>a</i>"));
            assert!(h.contains("&lt;script&gt;alert(1)") && h.contains("à noter") && h.contains("non mesuré") && h.contains("À noter"));
            assert!(!h.contains("NaN") && !h.contains("inf"));
        }
        // Rien à comparer ne fait rien tomber.
        html(&[], &[], false);
        html(&[sheet("vide", vec![])], &[], true);
    }

    #[test]
    fn figures_come_out_whole() {
        let l = two();
        let c = csv(&l, &l);
        let lines: Vec<&str> = c.lines().collect();
        assert_eq!(lines.len(), 1 + 1 + 1 + 1 + 2 + 1);
        assert!(lines.iter().skip(1).all(|l| l.matches(';').count() >= 16), "{c}");
        assert!(c.contains("\"'=panne\"") && c.contains(";non;") && c.starts_with('\u{feff}'));
        let j = json(&l, &l);
        assert_eq!((j["modeles"][1]["resume"]["note"].as_f64(), j["epreuves_communes"][0].as_str()), (Some(1.0), Some("m-base")));
        assert_eq!((fr(1.25, 1), cent(None), cent(Some(0.5)), time(75.0), time(600.0)), ("1,2".into(), "—".into(), "50".into(), "75 s".into(), "10 min".into()));
    }

    #[test]
    fn colors_never_repeat_side_by_side() {
        let l: Vec<_> = ["a", "bbbbbbbbb", "cc"].iter().map(|n| sheet(n, vec![])).collect();
        assert_eq!(l[0].color, l[1].color);
        let c = colors(&l);
        assert!(c[0] != c[1] && c[1] != c[2] && c[0] != c[2] && c[2] == l[2].color);
    }

    #[test]
    fn axes_fall_on_round_numbers() {
        for (v, max, digits) in [(9.7, 12.0, 0), (6.4, 8.0, 0), (25.0, 40.0, 0), (0.9, 1.2, 1), (4.0, 4.0, 0), (130.0, 160.0, 0)] {
            let (m, d) = axis(v);
            assert!((m - max).abs() < 0.001 && d == digits, "{v} : {m} {d}");
        }
    }

    #[test]
    fn a_report_is_written() {
        let to = std::env::temp_dir().join(format!("configmam-rapport-{}", std::process::id()));
        let l = two();
        let (d, why) = save(&l, &l, &to).unwrap();
        assert!(d.join("rapport.html").is_file() && d.join("chiffres.csv").is_file() && d.join("chiffres.json").is_file());
        assert_eq!(why.is_none(), browser::find().is_some(), "{why:?}");
        assert!(why.is_some() || std::fs::read(d.join("rapport.pdf")).unwrap().starts_with(b"%PDF"));
        assert_ne!(save(&l, &l, &to).unwrap().0, d);
        std::fs::remove_dir_all(to).unwrap();
    }
}
