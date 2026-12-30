//! Page « Benchmark » : choisir des modèles et des épreuves, tout lancer d'un coup, comparer et noter.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use super::installed_page::{buttons, danger, modal};
use super::studio_page::small;
use super::*;
use crate::bench::check::Check;
use crate::bench::epreuves::{self, DOMAINS, Domain, Test};
use crate::bench::report::{self, cell, cent, fr, time};
use crate::bench::{self, Bench, End, Outcome, Plan, Sheet, Subject, Sum, What};
use crate::studio::{State, docs, history, media};

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Launch,
    Results,
    Beside,
}
#[derive(Clone, Copy, PartialEq)]
enum Series {
    Quick,
    Full,
    Mine,
}

pub struct BenchDesk {
    pub bench: Bench,
    started: bool,
    tab: Tab,
    /// Onglet de l'image précédente : on remonte en haut quand il change.
    last: Tab,
    models: BTreeSet<String>,
    series: Series,
    tests: BTreeSet<&'static str>,
    open: Option<Domain>,
    think: bool,
    fresh: bool,
    again: bool,
    minutes: u32,
    /// Fiches montrées et comparées.
    chosen: BTreeSet<u64>,
    known: usize,
    test: &'static str,
    drop: Option<(u64, String)>,
    error: String,
    art: BTreeMap<PathBuf, (Option<std::time::SystemTime>, Option<TextureHandle>)>,
    saving: Option<std::sync::mpsc::Receiver<PathBuf>>,
    /// Résumés gardés d'une image à l'autre : (fiches, résumés à égalité, résumés entiers).
    sums: (Vec<Arc<Sheet>>, Vec<Sum>, Vec<Sum>, String),
}
impl BenchDesk {
    pub fn new(bench: Bench) -> BenchDesk {
        BenchDesk {
            bench, started: false, tab: Tab::Launch, last: Tab::Launch, models: BTreeSet::new(), series: Series::Quick, tests: BTreeSet::new(), open: None, think: false, fresh: false, again: false, minutes: 10,
            chosen: BTreeSet::new(), known: 0, test: "m-base", drop: None, error: String::new(), art: BTreeMap::new(), saving: None, sums: Default::default(),
        }
    }
    fn picture(&mut self, ctx: &Context, f: &Path) -> Option<TextureHandle> {
        let at = f.metadata().and_then(|m| m.modified()).ok();
        let e = self.art.entry(f.to_owned()).or_default();
        if e.0 != at || at.is_none() {
            *e = (at, at.and_then(|_| media::picture(f, 900)).map(|i| ctx.load_texture(f.to_string_lossy(), i, TextureOptions::LINEAR)));
        }
        e.1.clone()
    }
    /// Les épreuves cochées par la série choisie.
    fn wanted(&self) -> BTreeSet<&'static str> {
        match self.series {
            Series::Quick => epreuves::all().iter().filter(|t| t.quick).map(|t| t.id).collect(),
            Series::Full => epreuves::all().iter().map(|t| t.id).collect(),
            Series::Mine => self.tests.clone(),
        }
    }
}

fn tint(ui: &Ui, k: usize) -> Color32 {
    let c = if ui.visuals().dark_mode { report::DARK[k] } else { report::LIGHT[k] };
    Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
}
fn head(ui: &mut Ui, t: &str) {
    ui.label(RichText::new(t).font(semi(15.0)));
}
fn s(n: usize) -> &'static str {
    if n > 1 { "s" } else { "" }
}
fn main_button(ui: &mut Ui, on: bool, t: &str) -> bool {
    let p = pal(ui);
    ui.add_enabled(on, Button::new(RichText::new(t).font(semi(14.0)).color(p.bg)).fill(p.brand)).clicked()
}
/// Le niveau, en points pleins et vides.
fn level(ui: &mut Ui, n: u8) {
    let p = pal(ui);
    let (r, resp) = ui.allocate_exact_size(vec2(46.0, 18.0), Sense::hover());
    for k in 0..5 {
        ui.painter().circle_filled(pos2(r.left() + 4.0 + k as f32 * 9.0, r.center().y), 3.0, if k < n { p.brand } else { p.line });
    }
    resp.on_hover_text(format!("Niveau {n} sur 5"));
}
fn star(g: &Painter, c: Pos2, r: f32, color: Color32) {
    let mut m = Mesh::default();
    m.colored_vertex(c, color);
    for k in 0..10 {
        let (a, l) = (k as f32 * std::f32::consts::PI / 5.0, if k % 2 == 0 { r } else { r * 0.45 });
        m.colored_vertex(c + vec2(a.sin(), -a.cos()) * l, color);
        m.add_triangle(0, k + 1, (k + 1) % 10 + 1);
    }
    g.add(m);
}
/// Cinq étoiles ; recliquer la note l'enlève.
fn stars(ui: &mut Ui, now: u8) -> Option<u8> {
    let p = pal(ui);
    let (r, _) = ui.allocate_exact_size(vec2(130.0, 26.0), Sense::hover());
    let mut new = None;
    let cells: Vec<_> = (1..=5u8).map(|k| (k, Rect::from_min_size(r.min + vec2((k - 1) as f32 * 26.0, 0.0), vec2(26.0, 26.0)))).map(|(k, c)| (k, c, ui.interact(c, ui.scope_id().with(("etoile", k)), Sense::click()))).collect();
    let over = cells.iter().find(|c| c.2.hovered()).map(|c| c.0);
    for (k, c, resp) in cells {
        resp.widget_info(|| WidgetInfo::selected(Role::RadioButton, true, now == k, format!("{k} sur 5")));
        star(ui.painter(), c.center(), 10.0, if k <= over.unwrap_or(now) { p.warn } else { p.dim.gamma_multiply(0.45) });
        if resp.has_focus() {
            ui.painter().rect_stroke(c, 4, Stroke::new(1.5, p.brand), StrokeKind::Inside);
        }
        if resp.on_hover_text(format!("{k} sur 5")).clicked() {
            new = Some(if now == k { 0 } else { k });
        }
    }
    new
}

// ---------------------------------------------------------------- graphiques

fn legend(ui: &mut Ui, names: &[String], col: &[usize]) {
    ui.horizontal_wrapped(|ui| {
        for (n, c) in names.iter().zip(col) {
            let k = tint(ui, *c);
            let (r, _) = ui.allocate_exact_size(vec2(10.0, 16.0), Sense::hover());
            ui.painter().circle_filled(r.center(), 5.0, k);
            small(ui, n, pal(ui).text);
            ui.add_space(4.0);
        }
    });
}
fn bars(ui: &mut Ui, title: &str, unit: &str, names: &[String], v: &[Option<f32>], top: Option<f32>) {
    let (p, color) = (pal(ui), tint(ui, 0));
    head(ui, title);
    let max = top.unwrap_or(v.iter().flatten().copied().fold(0.0, f32::max)).max(1e-6);
    for (n, v) in names.iter().zip(v) {
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 38.0), Sense::hover());
        clipped(ui, pos2(r.left(), r.top() + 9.0), r.width(), n, reg(13.0), p.text);
        let w = v.map_or(0.0, |v| ((r.width() - 90.0) * v / max).max(2.0));
        ui.painter().rect_filled(Rect::from_min_size(pos2(r.left(), r.top() + 20.0), vec2(w, 12.0)), 4, color);
        ui.painter().text(pos2(r.left() + w + 7.0, r.top() + 26.0), Align2::LEFT_CENTER, v.map_or("pas mesuré".into(), |v| format!("{}{unit}", if top.is_some() { fr(v, 0) } else { report::rate(Some(v)) })), semi(13.0), if v.is_some() { p.text } else { p.dim });
    }
}
fn grid_y(ui: &Ui, r: Rect) {
    let p = pal(ui);
    for g in 0..=4 {
        let y = r.bottom() - r.height() * g as f32 / 4.0;
        ui.painter().line_segment([pos2(r.left(), y), pos2(r.right(), y)], Stroke::new(1.0, p.line));
        ui.painter().text(pos2(r.left() - 8.0, y), Align2::RIGHT_CENTER, (g * 25).to_string(), reg(12.0), p.dim);
    }
}
fn dot(ui: &Ui, at: Pos2, color: Color32, id: impl std::hash::Hash + std::fmt::Debug, tip: String) {
    let p = pal(ui);
    ui.painter().circle(at, 6.0, color, Stroke::new(2.0, p.card));
    ui.interact(Rect::from_center_size(at, vec2(18.0, 18.0)), ui.scope_id().with(id), Sense::hover()).on_hover_text(tip);
}
fn levels(ui: &mut Ui, names: &[String], col: &[usize], sums: &[Sum]) {
    let p = pal(ui);
    head(ui, "Note par niveau, du plus simple au plus difficile");
    if names.len() > 1 {
        legend(ui, names, col);
    }
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 240.0), Sense::hover());
    let g = Rect::from_min_max(r.min + vec2(34.0, 10.0), r.max - vec2(14.0, 26.0));
    grid_y(ui, g);
    let x = |l: usize| g.left() + g.width() * (l as f32 + 0.5) / 5.0;
    for l in 0..5 {
        ui.painter().text(pos2(x(l), r.bottom() - 8.0), Align2::CENTER_CENTER, format!("Niveau {}", l + 1), reg(12.0), p.dim);
    }
    for (i, s) in sums.iter().enumerate() {
        let c = tint(ui, col[i]);
        let pts: Vec<(usize, f32, Pos2)> = s.levels.iter().enumerate().filter_map(|(l, v)| (*v).map(|v| (l, v, pos2(x(l), g.bottom() - g.height() * v)))).collect();
        ui.painter().add(Shape::line(pts.iter().map(|q| q.2).collect(), Stroke::new(2.0, c)));
        for (l, v, at) in pts {
            dot(ui, at, c, ("niveau", i, l), format!("{}, niveau {} : {:.0}", names[i], l + 1, v * 100.0));
        }
    }
}
fn domains(ui: &mut Ui, names: &[String], col: &[usize], sums: &[Sum]) {
    let p = pal(ui);
    head(ui, "Note par domaine, sur 100");
    if names.len() > 1 {
        legend(ui, names, col);
    }
    let rows: Vec<_> = DOMAINS.iter().filter(|d| sums.iter().any(|s| s.domains.contains_key(&d.0))).collect();
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), rows.len() as f32 * 28.0 + 22.0), Sense::hover());
    let g = Rect::from_min_max(r.min + vec2(150.0, 0.0), r.max - vec2(16.0, 22.0));
    for k in 0..=4 {
        let x = g.left() + g.width() * k as f32 / 4.0;
        ui.painter().line_segment([pos2(x, g.top()), pos2(x, g.bottom())], Stroke::new(1.0, p.line));
        ui.painter().text(pos2(x, r.bottom() - 8.0), Align2::CENTER_CENTER, (k * 25).to_string(), reg(12.0), p.dim);
    }
    for (k, d) in rows.iter().enumerate() {
        let y = r.top() + k as f32 * 28.0 + 14.0;
        ui.painter().text(pos2(r.left(), y), Align2::LEFT_CENTER, d.1, reg(13.5), p.text);
        for (i, s) in sums.iter().enumerate() {
            let Some(v) = s.domains.get(&d.0) else { continue };
            // Des notes égales se décalent un peu pour rester toutes visibles.
            let same = sums[..i].iter().filter(|q| q.domains.get(&d.0).is_some_and(|q| (q - v).abs() < 0.012)).count() as f32;
            dot(ui, pos2(g.left() + g.width() * v, y - same * 6.0 + if same > 0.0 { 2.0 } else { 0.0 }), tint(ui, col[i]), ("domaine", i, k), format!("{}, {} : {:.0}", names[i], d.1, v * 100.0));
        }
    }
}
fn trade(ui: &mut Ui, names: &[String], col: &[usize], fair: &[Sum], whole: &[Sum]) {
    let p = pal(ui);
    head(ui, "Note et vitesse d'écriture");
    small(ui, "En haut à droite : juste et rapide.", p.dim);
    // Des points proches feraient se chevaucher les noms : une légende, tant que les couleurs suffisent.
    let few = names.len() <= bench::COLORS;
    if few {
        legend(ui, names, col);
    }
    let l: Vec<_> = names.iter().zip(fair).zip(whole).zip(col).filter_map(|(((n, f), w), c)| Some((n, w.write?, f.score?, if few { *c } else { 0 }))).collect();
    let (max, digits) = report::axis(l.iter().map(|x| x.1).fold(0.0, f32::max) * 1.08);
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 216.0), Sense::hover());
    let g = Rect::from_min_max(r.min + vec2(34.0, 10.0), r.max - vec2(14.0, 42.0));
    grid_y(ui, g);
    for k in 0..=4 {
        ui.painter().text(pos2(g.left() + g.width() * k as f32 / 4.0, g.bottom() + 12.0), Align2::CENTER_CENTER, fr(max * k as f32 / 4.0, digits), reg(12.0), p.dim);
    }
    ui.painter().text(pos2(g.center().x, r.bottom() - 8.0), Align2::CENTER_CENTER, "jetons écrits par seconde", reg(12.0), p.dim);
    for (i, (n, w, s, c)) in l.iter().enumerate() {
        let at = pos2(g.left() + g.width() * w / max, g.bottom() - g.height() * s);
        let right = at.x > g.center().x;
        dot(ui, at, tint(ui, *c), ("vitesse", i), format!("{n} : note {:.0}, {} jetons par seconde", s * 100.0, report::rate(Some(*w))));
        if !few {
            ui.painter().text(at + vec2(if right { -10.0 } else { 10.0 }, 0.0), if right { Align2::RIGHT_CENTER } else { Align2::LEFT_CENTER }, report::short(n, 30), reg(12.5), p.text);
        }
    }
}
/// Un tableau : première colonne large, les autres égales. Rend la ligne cliquée.
fn table(ui: &mut Ui, id: &str, names: &[String], rows: &[(String, String, Vec<(String, Option<f32>)>)], clicks: bool) -> Option<usize> {
    let p = pal(ui);
    let mut hit = None;
    ScrollArea::horizontal().id_salt(id).show(ui, |ui| {
        const FIRST: f32 = 300.0;
        let each = ((ui.available_width() - FIRST) / names.len().max(1) as f32).max(130.0);
        let w = FIRST + each * names.len() as f32;
        let (r, _) = ui.allocate_exact_size(vec2(w, 26.0), Sense::hover());
        for (i, n) in names.iter().enumerate() {
            let mut job = text::LayoutJob::simple_singleline(n.clone(), semi(13.0), p.text);
            job.wrap = text::TextWrapping::truncate_at_width(each - 14.0);
            let g = ui.fonts_mut(|f| f.layout_job(job));
            ui.painter().galley(pos2(r.left() + FIRST + each * (i + 1) as f32 - 8.0 - g.size().x, r.center().y - g.size().y / 2.0), g, p.text);
        }
        for (k, (name, sub, cells)) in rows.iter().enumerate() {
            let (r, resp) = ui.allocate_exact_size(vec2(w, 28.0), if clicks { Sense::click() } else { Sense::hover() });
            if !ui.is_rect_visible(r) {
                continue;
            }
            if clicks {
                resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
                if resp.hovered() || resp.has_focus() {
                    ui.painter().rect_filled(r, 4, p.track);
                }
            }
            ui.painter().line_segment([r.left_top(), r.right_top()], Stroke::new(1.0, p.line));
            let end = clipped(ui, pos2(r.left() + 4.0, r.center().y), FIRST - 10.0, name, reg(13.5), p.text).right();
            if end < r.left() + FIRST - 40.0 {
                clipped(ui, pos2(end + 8.0, r.center().y), r.left() + FIRST - end - 16.0, sub, reg(12.0), p.dim);
            }
            for (i, (t, heat)) in cells.iter().enumerate() {
                let c = Rect::from_min_size(pos2(r.left() + FIRST + each * i as f32, r.top()), vec2(each, r.height()));
                if let Some(h) = heat {
                    ui.painter().rect_filled(c.shrink(2.0), 4, tint(ui, 0).gamma_multiply(h * 0.4));
                }
                ui.painter().text(c.right_center() - vec2(8.0, 0.0), Align2::RIGHT_CENTER, t, reg(13.5), if t == "—" || t.starts_with("non") { p.dim } else { p.text });
            }
            if resp.clicked() {
                hit = Some(k);
            }
        }
    });
    hit
}

impl App {
    pub fn bench_page(&mut self, ui: &mut Ui) {
        title(ui, "Benchmark", "Cent épreuves pour mesurer tes modèles sur ton PC et les comparer");
        let d = &mut self.trial;
        if !d.started {
            d.started = true;
            let s = self.desk.studio.clone();
            std::thread::spawn(move || {
                s.refresh();
                s.0.ctx.request_repaint();
            });
        }
        let sheets = d.bench.sheets();
        // Une nouvelle fiche se montre d'elle-même.
        if d.known != sheets.len() {
            let new = sheets.iter().skip(d.known).map(|s| s.id);
            if d.known > 0 || d.chosen.is_empty() {
                d.chosen.extend(new);
            }
            d.known = sheets.len();
        }
        d.chosen.retain(|c| sheets.iter().any(|s| s.id == *c));
        ui.horizontal(|ui| segmented(ui, &mut d.tab, &[(Tab::Launch, "Lancer"), (Tab::Results, "Résultats"), (Tab::Beside, "Côte à côte")]));
        if d.last != d.tab {
            d.last = d.tab;
            ui.scroll_to_rect(Rect::from_min_size(ui.min_rect().min, Vec2::ZERO), Some(Align::Min));
        }
        ui.add_space(6.0);
        if let Some(e) = d.bench.trouble() {
            ui.colored_label(pal(ui).bad, e);
        }
        if !d.error.is_empty() {
            ui.colored_label(pal(ui).bad, &d.error);
        }
        match d.tab {
            Tab::Launch => self.bench_launch(ui),
            Tab::Results => self.bench_results(ui, &sheets),
            Tab::Beside => self.bench_beside(ui, &sheets),
        }
        ui.add_space(12.0);
        self.bench_delete(ui.ctx());
        if self.trial.bench.running() {
            ui.ctx().request_repaint_after(Duration::from_millis(500));
        }
    }

    // ------------------------------------------------------------ lancer

    fn bench_launch(&mut self, ui: &mut Ui) {
        self.bench_now(ui);
        let p = pal(ui);
        let busy = self.shared.get().cpu;
        let d = &mut self.trial;
        let subjects = d.bench.subjects();
        card(ui, |ui| {
            head(ui, "1. Les modèles à tester");
            if subjects.is_empty() {
                ui.label(RichText::new("Aucun modèle installé. Ouvre CStudio, onglet Modèles, pour en installer un.").color(p.dim));
            }
            for (w, name) in [(What::Text, "Texte et code"), (What::Image, "Images"), (What::Video, "Vidéos"), (What::Voice, "Voix")] {
                let l: Vec<&Subject> = subjects.iter().filter(|s| s.what == w).collect();
                if l.is_empty() {
                    continue;
                }
                ui.add_space(4.0);
                small(ui, name, p.dim);
                ui.horizontal_wrapped(|ui| {
                    for x in l {
                        let mut on = d.models.contains(&x.id);
                        if ui.checkbox(&mut on, &x.name).changed() {
                            if on { d.models.insert(x.id.clone()) } else { d.models.remove(&x.id) };
                        }
                        ui.add_space(8.0);
                    }
                });
            }
        });
        ui.add_space(4.0);
        let chosen: Vec<Subject> = subjects.into_iter().filter(|s| d.models.contains(&s.id)).collect();
        let mut alone = None;
        card(ui, |ui| {
            ui.horizontal(|ui| {
                head(ui, "2. Les épreuves à passer");
                ui.add_space(8.0);
                let quick = epreuves::all().iter().filter(|t| t.quick).count();
                let old = d.series;
                segmented(ui, &mut d.series, &[(Series::Quick, &format!("Rapide ({quick})")), (Series::Full, &format!("Complet ({})", epreuves::all().len())), (Series::Mine, "Au choix")]);
                if old != d.series && d.series == Series::Mine && d.tests.is_empty() {
                    d.tests = epreuves::all().iter().filter(|t| t.quick).map(|t| t.id).collect();
                }
            });
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut d.think, "Laisser réfléchir").on_hover_text("Le modèle réfléchit avant de répondre s'il sait le faire. C'est beaucoup plus long.");
                ui.checkbox(&mut d.again, "Refaire ce qui est déjà fait").on_hover_text("Sinon, seules les épreuves qui manquent sont passées.");
                ui.checkbox(&mut d.fresh, "Nouvelle fiche").on_hover_text("Garde les anciens résultats du même modèle à part, pour les comparer.");
                ui.add_space(8.0);
                ui.label("Temps accordé à une question");
                ui.add(DragValue::new(&mut d.minutes).range(1..=600).suffix(" min")).on_hover_text("Trois fois plus pour un jeu ou une image, dix fois plus pour une vidéo.");
            });
            let want = d.wanted();
            let n: usize = chosen.iter().map(|s| epreuves::all().iter().filter(|t| want.contains(t.id) && s.takes(t)).count()).sum();
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if main_button(ui, n > 0, "Lancer le benchmark") {
                    alone = Some("");
                }
                let t = match (chosen.len(), n) {
                    (0, _) => "Coche au moins un modèle.".into(),
                    (_, 0) => "Aucune des épreuves cochées ne convient à ce modèle.".into(),
                    (m, n) => format!("{n} épreuve{} pour {m} modèle{}, l'une après l'autre, sans rien te demander.", s(n), s(m)),
                };
                ui.label(RichText::new(t).color(p.dim));
            });
            // Une seule ligne dans les deux cas : la page ne doit pas bouger sous la souris quand la charge varie.
            if busy > 35.0 && !d.bench.running() {
                small(ui, format!("Ton processeur est déjà occupé à {busy:.0} % : ferme ce qui tourne pour obtenir de vraies vitesses."), p.warn);
            } else {
                small(ui, "Pendant ce temps, évite d'utiliser CStudio : les vitesses mesurées seraient faussées.", p.dim);
            }
        });
        ui.add_space(4.0);
        card(ui, |ui| {
            head(ui, "Le détail des épreuves");
            small(ui, "Dans chaque domaine, les épreuves vont de la plus simple à la plus difficile. Clique sur un domaine pour les voir ou en lancer une seule.", p.dim);
            let want = d.wanted();
            for (dom, name, what) in DOMAINS {
                let tests: Vec<&'static Test> = epreuves::all().iter().filter(|t| t.domain == dom).collect();
                let on = tests.iter().filter(|t| want.contains(t.id)).count();
                let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
                resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
                if resp.hovered() || resp.has_focus() {
                    ui.painter().rect_filled(r, 4, p.track);
                }
                ui.painter().line_segment([r.left_top(), r.right_top()], Stroke::new(1.0, p.line));
                let mut u = ui.new_child(UiBuilder::new().id_salt(name).max_rect(Rect::from_min_size(r.min + vec2(4.0, 6.0), vec2(24.0, 22.0))));
                let mut all = on == tests.len();
                if u.add(Checkbox::without_text(&mut all).indeterminate(on > 0 && on < tests.len())).changed() {
                    d.tests = want.clone();
                    d.series = Series::Mine;
                    tests.iter().for_each(|t| {
                        if all { d.tests.insert(t.id) } else { d.tests.remove(t.id) };
                    });
                }
                clipped(ui, pos2(r.left() + 34.0, r.center().y), 150.0, name, semi(14.0), p.text);
                clipped(ui, pos2(r.left() + 190.0, r.center().y), r.width() - 280.0, what, reg(13.0), p.dim);
                ui.painter().text(r.right_center() - vec2(8.0, 0.0), Align2::RIGHT_CENTER, format!("{on} sur {}", tests.len()), reg(13.0), if on > 0 { p.text } else { p.dim });
                if resp.clicked() {
                    d.open = if d.open == Some(dom) { None } else { Some(dom) };
                }
                if d.open != Some(dom) {
                    continue;
                }
                for t in tests {
                    ui.horizontal(|ui| {
                        ui.add_space(26.0);
                        let mut on = want.contains(t.id);
                        level(ui, t.level);
                        if ui.checkbox(&mut on, t.name).changed() {
                            d.tests = want.clone();
                            d.series = Series::Mine;
                            if on { d.tests.insert(t.id) } else { d.tests.remove(t.id) };
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let can = chosen.iter().any(|s| s.takes(t));
                            if ui.add_enabled(can, Button::new("Lancer seule")).on_disabled_hover_text("Coche d'abord un modèle qui peut passer cette épreuve.").clicked() {
                                alone = Some(t.id);
                            }
                        });
                    });
                }
                ui.add_space(6.0);
            }
        });
        if let Some(t) = alone {
            let one = !t.is_empty();
            let plan = Plan { subjects: chosen, tests: if one { [t].into() } else { d.wanted() }, think: d.think, fresh: d.fresh && !one, again: d.again || one, minutes: d.minutes };
            let n = d.bench.launch(&plan);
            d.error = if n == 0 { "Tout est déjà fait pour ces modèles. Coche « Refaire ce qui est déjà fait » pour recommencer.".into() } else { String::new() };
            ui.scroll_to_rect(Rect::from_min_size(ui.min_rect().min, Vec2::ZERO), Some(Align::Min));
        }
    }

    /// L'épreuve en cours, ou la file en pause.
    fn bench_now(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        let b = self.trial.bench.clone();
        let (q, run) = (b.queue(), b.running());
        let job = self.desk.studio.job(bench::JOB);
        if !run && q.todo.is_empty() {
            if let Some(j) = job.filter(|j| j.state == State::Done && !j.note.is_empty()) {
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&j.note).font(semi(14.0)));
                        if ui.button("Voir les résultats").clicked() {
                            self.trial.tab = Tab::Results;
                        }
                    });
                });
                ui.add_space(4.0);
            }
            return;
        }
        card(ui, |ui| {
            let now = b.now();
            let (left, total) = (q.todo.len(), q.total.max(q.todo.len()));
            let sheets = b.sheets();
            let who = sheets.iter().find(|s| s.id == now.sheet).map_or(String::new(), |s| s.label(&sheets));
            let test = epreuves::find(&now.test);
            ui.horizontal(|ui| {
                head(ui, &match test {
                    Some(t) if run => format!("{who} : {}", t.name),
                    _ if run => "Démarrage".into(),
                    _ => "En pause".into(),
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Arrêter").on_hover_text("Oublie ce qui reste. Les résultats obtenus sont gardés.").clicked() {
                        b.stop();
                    }
                    if run {
                        if ui.button("Pause").on_hover_text("L'épreuve en cours sera refaite à la reprise.").clicked() {
                            b.pause();
                        }
                    } else if main_button(ui, true, "Reprendre") {
                        b.resume();
                    }
                });
            });
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 8.0), Sense::hover());
            bar(ui.painter(), r, (total - left) as f32 / total.max(1) as f32, p.track, p.brand);
            let mut t = format!("{} sur {total} faites, {left} restante{}", total - left, s(left));
            if let Some(x) = test.filter(|_| run) {
                t += &format!(". {}, niveau {}", x.domain.name(), x.level);
                if x.asks.len() > 1 {
                    t += &format!(", question {} sur {}", now.ask + 1, x.asks.len());
                }
                t += &format!(". {}", now.note);
                if let Some(at) = now.since {
                    t += &format!(", {}", time(at.elapsed().as_secs_f32()));
                }
            }
            small(ui, t, p.dim);
            if run && !now.text.is_empty() {
                // La fin seulement : c'est là que ça bouge.
                let n = now.text.chars().count();
                let tail: String = now.text.chars().skip(n.saturating_sub(500)).collect();
                Frame::new().fill(p.bg).corner_radius(8).inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(Label::new(RichText::new(tail).font(FontId::monospace(12.5)).color(p.dim)).wrap());
                });
            }
        });
        ui.add_space(4.0);
    }

    // ------------------------------------------------------------ résultats

    /// Les fiches à montrer. Rend celles qui sont cochées, dans l'ordre.
    fn bench_pick(&mut self, ui: &mut Ui, sheets: &[Arc<Sheet>]) -> Vec<Arc<Sheet>> {
        let p = pal(ui);
        let d = &mut self.trial;
        card(ui, |ui| {
            head(ui, "Modèles à comparer");
            if sheets.is_empty() {
                ui.label(RichText::new("Aucun résultat pour l'instant. Lance une première série dans l'onglet Lancer.").color(p.dim));
                return;
            }
            for s in sheets.iter().rev() {
                ui.horizontal(|ui| {
                    let mut on = d.chosen.contains(&s.id);
                    if ui.checkbox(&mut on, s.label(sheets)).changed() {
                        if on { d.chosen.insert(s.id) } else { d.chosen.remove(&s.id) };
                    }
                    small(ui, format!("{} épreuve{}, {}", s.results.len(), if s.results.len() > 1 { "s" } else { "" }, history::date(s.id)), p.dim);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.small_button("Supprimer").clicked() {
                            d.drop = Some((s.id, s.label(sheets)));
                        }
                    });
                });
            }
        });
        ui.add_space(4.0);
        sheets.iter().filter(|s| d.chosen.contains(&s.id)).cloned().collect()
    }

    fn bench_results(&mut self, ui: &mut Ui, sheets: &[Arc<Sheet>]) {
        let l = self.bench_pick(ui, sheets);
        if l.is_empty() {
            return;
        }
        let p = pal(ui);
        self.bench_save(ui, &l, sheets);
        let d = &mut self.trial;
        if d.sums.0.len() != l.len() || d.sums.0.iter().zip(&l).any(|(a, b)| !Arc::ptr_eq(a, b)) {
            let (fair, basis) = bench::fair(&l);
            d.sums = (l.clone(), fair, l.iter().map(|s| bench::sum(s, None)).collect(), basis);
        }
        let sums = d.sums.clone();
        let (_, fair, whole, basis) = &sums;
        let names: Vec<String> = l.iter().map(|s| s.label(sheets)).collect();
        let col = report::colors(&l);
        let many = l.len() > 1;
        card(ui, |ui| {
            head(ui, "En bref");
            let of = |name: &str, f: &dyn Fn(usize) -> String| (name.to_owned(), String::new(), (0..l.len()).map(|i| (f(i), None)).collect::<Vec<_>>());
            let mut rows = vec![];
            if many {
                rows.push(of(basis, &|i| cent(fair[i].score)));
            }
            rows.push(of("Note sur toutes ses épreuves", &|i| format!("{} ({} notée{})", cent(whole[i].score), whole[i].scored, s(whole[i].scored))));
            rows.push(of("Écriture, jetons par seconde", &|i| report::rate(whole[i].write)));
            rows.push(of("Lecture, jetons par seconde", &|i| report::rate(whole[i].read)));
            rows.push(of("Attente avant le premier mot", &|i| whole[i].first.map_or("—".into(), time)));
            rows.push(of("Chargement", &|i| if l[i].load > 0.0 { time(l[i].load) } else { "—".into() }));
            rows.push(of("Mémoire vive du modèle", &|i| if l[i].ram > 0 { mem(l[i].ram) } else { "—".into() }));
            rows.push(of("Taille du fichier", &|i| if l[i].size > 0 { mem(l[i].size) } else { "—".into() }));
            rows.push(of("À noter, non mesurées", &|i| format!("{} et {}", whole[i].to_rate, whole[i].errors)));
            rows.push(of("Durée totale", &|i| time(whole[i].secs)));
            table(ui, "bref", &names, &rows, false);
            if many {
                small(ui, "La comparaison ne porte que sur les épreuves notées pour tous les modèles cochés.", p.dim);
            }
        });
        ui.add_space(4.0);
        // Deux graphiques par ligne quand la place le permet.
        type Draw<'a> = Box<dyn Fn(&mut Ui) + 'a>;
        let mut charts: Vec<Draw> = vec![];
        let (names, col) = (&names, &col);
        if fair.iter().any(|s| s.score.is_some()) {
            charts.push(Box::new(move |ui| bars(ui, if many { "Note sur 100, épreuves communes" } else { "Note sur 100" }, "", names, &fair.iter().map(|s| s.score.map(|x| (x * 100.0).round())).collect::<Vec<_>>(), Some(100.0))));
        }
        for (t, unit, f) in [("Écriture, jetons par seconde", "", (|s| s.write) as fn(&Sum) -> Option<f32>), ("Lecture, jetons par seconde", "", |s| s.read), ("Attente avant le premier mot, le plus court est le meilleur", " s", |s| s.first)] {
            if whole.iter().any(|s| f(s).is_some()) {
                charts.push(Box::new(move |ui| bars(ui, t, unit, names, &whole.iter().map(f).collect::<Vec<_>>(), None)));
            }
        }
        // Les barres d'abord : à deux par ligne, les hauteurs se ressemblent.
        if l.len() <= bench::COLORS && fair.iter().any(|s| s.score.is_some()) {
            charts.push(Box::new(move |ui| levels(ui, names, col, fair)));
        }
        if fair.iter().zip(whole).filter(|(f, w)| f.score.is_some() && w.write.is_some()).count() > 1 {
            charts.push(Box::new(move |ui| trade(ui, names, col, fair, whole)));
        }
        let n = if ui.available_width() > 760.0 { 2 } else { 1 };
        for pair in charts.chunks(n) {
            ui.columns(n, |c| {
                for (u, f) in c.iter_mut().zip(pair) {
                    card(u, |ui| f(ui));
                }
            });
            ui.add_space(4.0);
        }
        if fair.iter().any(|s| !s.domains.is_empty()) && l.len() <= bench::COLORS {
            card(ui, |ui| domains(ui, names, col, fair));
            ui.add_space(4.0);
        }
        card(ui, |ui| {
            head(ui, "Notes par domaine");
            small(ui, "Toutes les épreuves notées de chaque modèle. Plus la case est colorée, meilleure est la note.", p.dim);
            let rows: Vec<_> = DOMAINS.iter().filter(|d| whole.iter().any(|s| s.domains.contains_key(&d.0))).map(|d| (d.1.to_owned(), String::new(), whole.iter().map(|s| (cent(s.domains.get(&d.0).copied()), s.domains.get(&d.0).copied())).collect())).collect();
            table(ui, "domaines", names, &rows, false);
        });
        ui.add_space(4.0);
        let mut go = None;
        card(ui, |ui| {
            head(ui, "Épreuve par épreuve");
            small(ui, "Clique sur une ligne pour lire les réponses côte à côte.", p.dim);
            let have: Vec<&'static Test> = epreuves::all().iter().filter(|t| l.iter().any(|s| s.results.contains_key(t.id))).collect();
            let rows: Vec<_> = have
                .iter()
                .map(|t| {
                    let cells = l.iter().map(|s| (cell(s.results.get(t.id), t), s.results.get(t.id).and_then(|o| o.score(t)))).collect();
                    (t.name.to_owned(), format!("{}, niveau {}", t.domain.name(), t.level), cells)
                })
                .collect();
            go = table(ui, "epreuves", names, &rows, true).map(|k| have[k].id);
        });
        ui.add_space(4.0);
        card(ui, |ui| {
            head(ui, "Ce que ces notes veulent dire");
            for t in report::LIMITS {
                ui.label(RichText::new(t).color(p.dim));
            }
        });
        if let Some(t) = go {
            (self.trial.test, self.trial.tab) = (t, Tab::Beside);
        }
    }

    fn bench_save(&mut self, ui: &mut Ui, l: &[Arc<Sheet>], all: &[Arc<Sheet>]) {
        const KEY: &str = "rapport-benchmark";
        let p = pal(ui);
        let studio = self.desk.studio.clone();
        if let Some(r) = &self.trial.saving {
            match r.try_recv() {
                Ok(to) => {
                    let (l, all) = (l.to_vec(), all.to_vec());
                    studio.start(KEY, "Rapport du benchmark", move |t| {
                        t.note("Création du rapport");
                        report::save(&l, &all, &to).map(|(d, why)| format!("{}\n{}", d.display(), why.unwrap_or_default()))
                    });
                    self.trial.saving = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.trial.saving = None,
                Err(_) => {}
            }
        }
        ui.horizontal(|ui| {
            let busy = studio.running(KEY) || self.trial.saving.is_some();
            if main_button(ui, !busy, "Télécharger le rapport") {
                studio.forget(KEY);
                self.trial.saving = Some(docs::pick(true, ui.ctx().clone()));
            }
            match studio.job(KEY).map(|j| (j.state, j.note)) {
                Some((State::Run, n)) => {
                    ui.spinner();
                    ui.label(RichText::new(n).color(p.dim));
                }
                Some((State::Failed(e), _)) => {
                    ui.colored_label(p.bad, e);
                }
                Some((State::Done, n)) => {
                    let (dir, why) = n.split_once('\n').unwrap_or((&n, ""));
                    let dir = Path::new(dir);
                    if ui.button("Ouvrir").clicked() {
                        let _ = crate::win::open(&dir.join("rapport.html").to_string_lossy(), "", false);
                    }
                    if ui.button("Voir le dossier").clicked() {
                        crate::win::reveal(&dir.join("rapport.html"));
                    }
                    ui.label(RichText::new(if why.is_empty() { "Rapport enregistré.".into() } else { format!("Rapport enregistré, sans le PDF : {why}") }).color(p.dim));
                }
                None => {
                    ui.label(RichText::new("Une page complète, son PDF, et les chiffres en CSV et JSON, dans le dossier de ton choix.").color(p.dim));
                }
            }
        });
        ui.add_space(6.0);
    }

    // ------------------------------------------------------------ côte à côte

    fn bench_beside(&mut self, ui: &mut Ui, sheets: &[Arc<Sheet>]) {
        let l = self.bench_pick(ui, sheets);
        let have: Vec<&'static Test> = epreuves::all().iter().filter(|t| l.iter().any(|s| s.results.contains_key(t.id))).collect();
        if have.is_empty() {
            return;
        }
        let p = pal(ui);
        let b = self.trial.bench.clone();
        let at = have.iter().position(|t| t.id == self.trial.test).unwrap_or(0);
        let mut go = at;
        ui.horizontal(|ui| {
            if ui.add_enabled(at > 0, Button::new("Précédente")).clicked() {
                go = at - 1;
            }
            ComboBox::from_id_salt("epreuve").width(340.0).height(420.0).selected_text(format!("{} : {}", have[at].domain.name(), have[at].name)).show_ui(ui, |ui| {
                for (k, t) in have.iter().enumerate() {
                    if ui.selectable_label(k == at, format!("{} : {}", t.domain.name(), t.name)).clicked() {
                        go = k;
                    }
                }
            });
            if ui.add_enabled(at + 1 < have.len(), Button::new("Suivante")).clicked() {
                go = at + 1;
            }
            let rate = |t: &Test| l.iter().any(|s| s.results.get(t.id).is_some_and(|o| o.to_rate(t)));
            let n = have.iter().filter(|t| rate(t)).count();
            if n > 0
                && ui.button(format!("À noter ({n})")).on_hover_text("Va à la prochaine épreuve qui attend ta note.").clicked()
                && let Some(k) = (1..=have.len()).map(|i| (at + i) % have.len()).find(|k| rate(have[*k]))
            {
                go = k;
            }
        });
        self.trial.test = have[go].id;
        let t = have[at];
        ui.add_space(4.0);
        card(ui, |ui| {
            ui.horizontal(|ui| {
                head(ui, t.name);
                level(ui, t.level);
                small(ui, t.domain.name(), p.dim);
            });
            for (k, a) in t.asks.iter().enumerate() {
                let q = if a.q.is_empty() { "Le résultat du premier outil est rendu au modèle." } else { &a.q };
                let n = if t.asks.len() > 1 { format!("{}. ", k + 1) } else { String::new() };
                ui.add(Label::new(format!("{n}{}", report::short(q, 700))).wrap());
            }
        });
        ui.add_space(4.0);
        let pages: Vec<(String, String)> = l.iter().filter_map(|s| Some((s.label(sheets), std::fs::read_to_string(s.dir().join(s.results.get(t.id).filter(|o| o.file.ends_with(".html"))?.file.as_str())).ok()?))).collect();
        if !pages.is_empty() {
            ui.horizontal(|ui| {
                if main_button(ui, true, if pages.len() > 1 { "Essayer côte à côte" } else { "Essayer" }) {
                    let f = bench::root().join("cote-a-cote.html");
                    let r = std::fs::write(&f, bench::browser::side_by_side(t.name, &pages)).map_err(|e| e.to_string()).and_then(|()| crate::win::open(&f.to_string_lossy(), "", false).map(|_| ()));
                    self.trial.error = r.err().unwrap_or_default();
                }
                small(ui, "S'ouvre dans ton navigateur. Chaque page est isolée : ni fichiers, ni Internet.", p.dim);
            });
            ui.add_space(4.0);
        }
        let shown: Vec<&Arc<Sheet>> = l.iter().filter(|s| s.results.contains_key(t.id)).collect();
        let most = ((ui.available_width() / 330.0) as usize).clamp(1, 3);
        let n = shown.len().clamp(1, most);
        for line in shown.chunks(n) {
            ui.columns(n, |c| {
                for (u, sh) in c.iter_mut().zip(line) {
                    card(u, |ui| self.bench_answer(ui, &b, sh, &sh.label(sheets), t));
                }
            });
            ui.add_space(4.0);
        }
    }

    fn bench_answer(&mut self, ui: &mut Ui, b: &Bench, sh: &Sheet, name: &str, t: &'static Test) {
        let p = pal(ui);
        let Some(o) = sh.results.get(t.id) else { return };
        ui.push_id((sh.id, t.id), |ui| {
            ui.add(Label::new(RichText::new(name).font(semi(14.5))).truncate());
            let c = cell(Some(o), t);
            let main = match o.score(t) {
                Some(_) => format!("Note {c} sur 100"),
                None => c,
            };
            small(ui, format!("{main}, en {}", time(o.secs)), p.dim);
            match &o.end {
                End::Error(e) => {
                    ui.add(Label::new(RichText::new(e).color(p.bad)).wrap());
                }
                End::Late => {
                    ui.colored_label(p.warn, "Le temps accordé est dépassé.");
                }
                End::Done => {}
            }
            if !o.shot.is_empty()
                && let Some(x) = self.trial.picture(ui.ctx(), &sh.dir().join(&o.shot))
            {
                ui.add(Image::new(&x).max_width(ui.available_width()).corner_radius(6));
            }
            let file = sh.dir().join(&o.file);
            if o.file.ends_with(".wav") {
                ui.horizontal(|ui| {
                    if ui.button("Écouter").clicked() {
                        media::play(&file);
                    }
                    if ui.button("Couper").clicked() {
                        media::silence();
                    }
                });
            } else if o.file.ends_with(".mp4") && ui.button("Regarder").clicked() {
                let _ = crate::win::open(&file.to_string_lossy(), "", false);
            }
            for (f, ok) in &o.facts {
                ui.add(Label::new(RichText::new(format!("{} : {f}", if *ok { "Oui" } else { "Non" })).size(12.5).color(if *ok { p.ok } else { p.bad })).wrap());
            }
            if t.rated() && !matches!(o.end, End::Error(_)) {
                self.bench_rate(ui, b, sh.id, t, o);
            }
            for (k, x) in o.parts.iter().enumerate() {
                if x.answer.is_empty() && x.ok.is_none() && x.why.is_empty() {
                    continue;
                }
                ui.add_space(2.0);
                ui.horizontal_wrapped(|ui| {
                    if t.asks.len() > 1 {
                        small(ui, format!("Réponse {}", k + 1), p.dim);
                    }
                    match x.ok {
                        Some(true) => drop(small(ui, "juste", p.ok)),
                        Some(false) => drop(small(ui, format!("faux : {}", x.why), p.bad)),
                        None if x.why.is_empty() => {}
                        None => drop(small(ui, &x.why, p.warn)),
                    }
                    let mut m = vec![time(x.secs)];
                    if x.first > 0.0 {
                        m.push(format!("premier mot en {}", time(x.first)));
                    }
                    if x.read_speed > 0.0 {
                        m.push(format!("lecture {} jetons/s", report::rate(Some(x.read_speed))));
                    }
                    if x.speed > 0.0 {
                        m.push(format!("écriture {} jetons/s", report::rate(Some(x.speed))));
                    }
                    if x.cut {
                        m.push("coupée à la longueur prévue".into());
                    }
                    small(ui, m.join(", "), p.dim);
                });
                let code = matches!(t.asks.get(k).map(|a| &a.check), Some(Check::Js(..) | Check::Page(_)));
                let show = |ui: &mut Ui, id: &str, text: &str, high: f32, code: bool| {
                    Frame::new().fill(p.bg).corner_radius(8).inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ScrollArea::vertical().id_salt((id, k)).max_height(high).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            let f = if code { FontId::monospace(12.5) } else { reg(13.5) };
                            ui.add(Label::new(RichText::new(text).font(f)).wrap().selectable(true));
                        });
                    });
                };
                show(ui, "reponse", if x.answer.is_empty() { "(aucune réponse)" } else { &x.answer }, if code { 260.0 } else { 340.0 }, code);
                if !x.thought.is_empty() {
                    CollapsingHeader::new("Sa réflexion").id_salt(("reflexion", k)).show(ui, |ui| show(ui, "pensee", &x.thought, 240.0, false));
                }
            }
        });
    }

    fn bench_rate(&mut self, ui: &mut Ui, b: &Bench, id: u64, t: &Test, o: &Outcome) {
        let p = pal(ui);
        ui.horizontal(|ui| {
            if let Some(n) = stars(ui, o.stars) {
                b.rate(id, t.id, Some(n), None);
            }
            small(ui, if o.stars == 0 { "à noter".into() } else { format!("{} sur 5", o.stars) }, p.dim);
        });
        // La remarque ne s'enregistre qu'une fois le champ quitté.
        let key = ui.scope_id().with("remarque");
        let mut text = ui.data(|d| d.get_temp::<String>(key)).unwrap_or_else(|| o.note.clone());
        let r = ui.add(TextEdit::singleline(&mut text).hint_text(RichText::new("Ta remarque").color(p.dim)).background_color(p.track).desired_width(f32::INFINITY));
        if r.changed() {
            ui.data_mut(|d| d.insert_temp(key, text.clone()));
        }
        if r.lost_focus() {
            ui.data_mut(|d| d.remove::<String>(key));
            if text != o.note {
                b.rate(id, t.id, None, Some(text));
            }
        }
    }

    fn bench_delete(&mut self, ctx: &Context) {
        let Some((id, name)) = self.trial.drop.clone() else { return };
        let mut done = false;
        let closed = modal("supprimer-fiche", ctx, |ui| {
            head(ui, "Supprimer cette fiche ?");
            ui.label(format!("Les résultats de « {name} », ses réponses, ses images et tes notes seront effacés. Le modèle reste installé."));
            buttons(ui, |ui| {
                if danger(ui, "Supprimer") {
                    self.trial.error = self.trial.bench.delete(id).err().unwrap_or_default();
                    done = true;
                }
                done |= ui.button("Annuler").clicked();
            });
        });
        if closed || done {
            self.trial.drop = None;
        }
    }
}
