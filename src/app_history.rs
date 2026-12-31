//! Panneau de l'historique : projets et dossiers, recherche, sélection, glisser-déposer.

use super::super::installed_page::{buttons, danger, modal};
use super::*;
use std::collections::BTreeSet;
use studio::history::{self, Book, Entry, Folder, Group, Project, Row, Sort};

pub const WIDTH: f32 = 272.0;

pub struct Hist {
    pub book: Book,
    pub open: bool,
    query: String,
    picked: BTreeSet<u64>,
    /// Point de départ d'une sélection avec Maj.
    anchor: Option<u64>,
    /// Nom en cours de saisie ; vrai tant que le champ n'a pas reçu le clavier.
    rename: Option<(Named, String, bool)>,
    dialog: Option<Dialog>,
}

#[derive(Clone, Copy, PartialEq)]
enum Named {
    Talk(u64),
    Folder(u64, u64),
}

pub enum Dialog {
    /// Projet à créer ou à modifier, et discussions à y ranger ensuite.
    Project(Project, Vec<u64>),
    Drop(u64),
    Sort(Vec<Group>),
    Erase,
}

enum Do {
    Open(u64),
    New(u64, u64),
    Rename(Named, String),
    Named(Named, String),
    Move(Vec<u64>, u64, u64),
    Pin(Vec<u64>, bool),
    Archive(Vec<u64>, bool),
    Copy(u64),
    Export(Vec<u64>),
    Delete(Vec<u64>),
    Fold(&'static str),
    FoldProject(u64),
    FoldFolder(u64, u64),
    AddFolder(u64),
    DropFolder(u64, u64),
    Show(Dialog),
    By(Sort),
    Undo,
}

/// Ce qu'on fait glisser.
struct Moved(Vec<u64>);

impl Hist {
    pub fn new(ctx: &Context) -> Hist {
        let c = ctx.clone();
        Hist {
            book: Book::open(studio::base(), move || c.request_repaint()),
            open: true,
            query: String::new(),
            picked: BTreeSet::new(),
            anchor: None,
            rename: None,
            dialog: None,
        }
    }
}

const TINTS: [&str; 6] = ["Turquoise", "Bleu", "Orange", "Rose", "Jaune", "Rouge"];
fn tint(p: &Pal, c: u8) -> Color32 {
    [p.brand, p.ram, p.gpu, p.disk, p.warn, p.bad][c as usize % TINTS.len()]
}

fn count(n: usize) -> String {
    if n > 1 { format!("{n} discussions") } else { "une discussion".into() }
}

/// Bouton de menu précédé de la couleur d'un projet.
fn place(ui: &mut Ui, name: &str, dot: Option<Color32>, indent: f32) -> bool {
    let c = ui.visuals().text_color();
    let mut job = text::LayoutJob::default();
    if let Some(d) = dot {
        job.append("● ", indent, TextFormat::simple(reg(13.0), d));
    }
    job.append(name, if dot.is_none() { indent } else { 0.0 }, TextFormat::simple(reg(14.0), c));
    ui.button(job).clicked()
}

fn places(ui: &mut Ui, book: &Book, ids: &[u64], acts: &mut Vec<Do>) {
    let p = pal(ui);
    ui.set_min_width(210.0);
    let mut go = None;
    ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
        if place(ui, "Sans projet", None, 0.0) {
            go = Some((0, 0));
        }
        for x in book.shelf.sorted() {
            if place(ui, &x.name, Some(tint(&p, x.color)), 0.0) {
                go = Some((x.id, 0));
            }
            for f in &x.folders {
                if place(ui, &f.name, None, 22.0) {
                    go = Some((x.id, f.id));
                }
            }
        }
    });
    ui.separator();
    if ui.button("Nouveau projet").clicked() {
        acts.push(Do::Show(Dialog::Project(Project::default(), ids.to_vec())));
        ui.close();
    }
    if let Some((a, b)) = go {
        acts.push(Do::Move(ids.to_vec(), a, b));
        ui.close();
    }
}

fn talk_menu(ui: &mut Ui, book: &Book, e: &Entry, ids: &[u64], acts: &mut Vec<Do>) {
    ui.set_min_width(200.0);
    let one = ids.len() == 1;
    if !one {
        ui.label(RichText::new(count(ids.len())).font(semi(14.0)));
        ui.separator();
    }
    let mut item = |ui: &mut Ui, name: &str, act: &dyn Fn() -> Do| {
        if ui.button(name).clicked() {
            acts.push(act());
            ui.close();
        }
    };
    if one {
        item(ui, "Renommer", &|| Do::Rename(Named::Talk(e.id), e.title.clone()));
    }
    item(ui, if e.pinned { "Désépingler" } else { "Épingler" }, &|| Do::Pin(ids.to_vec(), !e.pinned));
    item(ui, if e.archived { "Désarchiver" } else { "Archiver" }, &|| Do::Archive(ids.to_vec(), !e.archived));
    if one {
        item(ui, "Dupliquer", &|| Do::Copy(e.id));
    }
    item(ui, "Exporter en Markdown", &|| Do::Export(ids.to_vec()));
    ui.menu_button("Déplacer vers…", |ui| places(ui, book, ids, acts));
    ui.separator();
    if ui.button(RichText::new("Supprimer").color(pal(ui).bad)).clicked() {
        acts.push(Do::Delete(ids.to_vec()));
        ui.close();
    }
}

fn project_menu(ui: &mut Ui, x: &Project, acts: &mut Vec<Do>) {
    ui.set_min_width(200.0);
    let mut act = None;
    if ui.button("Nouvelle discussion ici").clicked() {
        act = Some(Do::New(x.id, 0));
    }
    if ui.button("Modifier le projet").clicked() {
        act = Some(Do::Show(Dialog::Project(x.clone(), vec![])));
    }
    if ui.button("Nouveau dossier").clicked() {
        act = Some(Do::AddFolder(x.id));
    }
    ui.separator();
    if ui.button(RichText::new("Supprimer le projet").color(pal(ui).bad)).clicked() {
        act = Some(Do::Show(Dialog::Drop(x.id)));
    }
    if act.is_some() {
        ui.close();
    }
    acts.extend(act);
}

fn folder_menu(ui: &mut Ui, x: u64, f: &Folder, acts: &mut Vec<Do>) {
    ui.set_min_width(200.0);
    let mut act = None;
    if ui.button("Nouvelle discussion ici").clicked() {
        act = Some(Do::New(x, f.id));
    }
    if ui.button("Renommer").clicked() {
        act = Some(Do::Rename(Named::Folder(x, f.id), f.name.clone()));
    }
    ui.separator();
    if ui.button(RichText::new("Retirer le dossier").color(pal(ui).bad)).on_hover_text("Ses discussions restent dans le projet.").clicked() {
        act = Some(Do::DropFolder(x, f.id));
    }
    if act.is_some() {
        ui.close();
    }
    acts.extend(act);
}

/// Flèche d'une section : à droite si elle est repliée, vers le bas sinon.
fn chevron(ui: &Ui, c: Pos2, closed: bool, color: Color32) {
    let v = if closed { [vec2(-1.5, -3.5), vec2(2.0, 0.0), vec2(-1.5, 3.5)] } else { [vec2(-3.5, -1.5), vec2(0.0, 2.0), vec2(3.5, -1.5)] };
    ui.painter().add(Shape::line(v.map(|d| c + d).to_vec(), Stroke::new(1.4, color)));
}

/// Une ligne cliquable, avec son bouton « … » au survol et le même menu au clic droit. Rend aussi la place prise à droite.
fn line(ui: &mut Ui, r: Rect, id: Id, name: &str, fill: Color32, sense: Sense, mut menu: impl FnMut(&mut Ui)) -> (Response, f32) {
    let p = pal(ui);
    let resp = ui.interact(r, id, sense);
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
    let at = Rect::from_center_size(pos2(r.right() - 15.0, r.top() + 15.0), vec2(26.0, 24.0));
    let more = ui.interact(at, id.with("plus"), Sense::click());
    more.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("Actions pour {name}")));
    let open = Popup::is_id_open(ui.ctx(), Popup::default_response_id(&more)) || resp.context_menu_opened();
    let hot = ui.rect_contains_pointer(r) || open || more.has_focus() || resp.has_focus();
    ui.painter().rect_filled(r, 6, if fill != Color32::TRANSPARENT { fill } else if hot { p.track.gamma_multiply(0.6) } else { fill });
    if resp.has_focus() {
        ui.painter().rect_stroke(r, 6, Stroke::new(1.5, p.brand), StrokeKind::Inside);
    }
    if hot {
        if more.hovered() || more.has_focus() {
            ui.painter().rect_filled(at, 5, p.line);
        }
        for i in -1..=1 {
            ui.painter().circle_filled(at.center() + vec2(5.0 * i as f32, 0.0), 1.5, p.text);
        }
    }
    Popup::menu(&more).show(&mut menu);
    resp.context_menu(&mut menu);
    (resp, if hot { 32.0 } else { 8.0 })
}

impl App {
    fn say(&self, t: impl Into<String>) {
        *lock(&self.toast) = Some((t.into(), Instant::now()));
    }
    /// Montre l'erreur d'une action, s'il y en a une.
    pub fn told(&self, r: Result<(), String>) {
        if let Err(e) = r {
            self.say(e);
        }
    }

    pub fn history_panel(&mut self, ui: &mut Ui, busy: bool) {
        let p = pal(ui);
        let mut acts = vec![];
        let Desk { hist: h, talk, .. } = &mut self.desk;
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        ui.horizontal(|ui| {
            let b = Button::new(RichText::new("Nouvelle discussion").color(p.bg)).fill(p.brand).min_size(vec2(ui.available_width() - 44.0, 31.0));
            if ui.add_enabled(!busy, b).on_disabled_hover_text("Attends la fin de la réponse.").clicked() {
                acts.push(Do::New(0, 0));
            }
            ui.menu_button("…", |ui| {
                ui.set_min_width(210.0);
                if ui.button("Nouveau projet").clicked() {
                    acts.push(Do::Show(Dialog::Project(Project::default(), vec![])));
                    ui.close();
                }
                if ui.add_enabled(!h.book.loading(), Button::new("Classer automatiquement")).on_hover_text("Propose des projets d'après les mots communs. Tu valides avant tout déplacement.").clicked() {
                    acts.push(Do::Show(Dialog::Sort(h.book.propose())));
                    ui.close();
                }
                ui.separator();
                if ui.button("Masquer l'historique").clicked() {
                    h.open = false;
                    ui.close();
                }
            });
        });
        ui.add(TextEdit::singleline(&mut h.query).id_salt("recherche").hint_text(RichText::new("Rechercher").color(p.dim)).background_color(p.track).desired_width(f32::INFINITY).margin(Margin::symmetric(10, 6)));
        ui.horizontal(|ui| {
            ui.set_min_height(31.0);
            small(ui, "Trier par", p.dim);
            let names = [(Sort::Active, "activité récente"), (Sort::Created, "date de création"), (Sort::Name, "nom"), (Sort::Model, "modèle")];
            let now = h.book.shelf.sort;
            ComboBox::from_id_salt("tri").selected_text(names.iter().find(|x| x.0 == now).map_or("", |x| x.1)).width(ui.available_width() - 8.0).show_ui(ui, |ui| {
                for (s, n) in names {
                    if ui.selectable_label(s == now, n).clicked() {
                        acts.push(Do::By(s));
                    }
                }
            });
        });

        let side = ui.max_rect();
        let rows = h.book.rows(&h.query);
        let bars = h.book.trash.is_some() as u8 + (h.picked.len() > 1) as u8 * 2;
        let height = ui.available_height() - bars as f32 * 34.0;
        let salt = ("historique", h.query.is_empty());
        ScrollArea::vertical().id_salt(salt).max_height(height).auto_shrink([false, false]).show(ui, |ui| {
            ui.set_width(ui.available_width() - 4.0);
            ui.spacing_mut().item_spacing.y = 1.0;
            if h.book.loading() && h.book.entries.is_empty() {
                small(ui, "Lecture des discussions", p.dim);
            } else if h.book.entries.is_empty() && h.book.shelf.projects.is_empty() {
                small(ui, "Tes discussions s'afficheront ici.", p.dim);
            }
            // Près d'un bord, la liste défile pour atteindre un projet hors de vue.
            if DragAndDrop::has_payload_of_type::<Moved>(ui.ctx())
                && let Some(at) = ui.ctx().pointer_latest_pos().filter(|a| side.contains(*a))
            {
                let c = ui.clip_rect();
                let way = if at.y < c.top() + 26.0 { 1.0 } else if at.y > c.bottom() - 26.0 { -1.0 } else { 0.0 };
                if way != 0.0 {
                    ui.scroll_with_delta_animation(vec2(0.0, way * 500.0 * ui.input(|i| i.stable_dt).min(0.05)), style::ScrollAnimation::none());
                    ui.ctx().request_repaint();
                }
            }
            for (k, row) in rows.iter().enumerate() {
                let tall = match row {
                    Row::Talk { found: Some(_), .. } => 46.0,
                    Row::Group(_) | Row::Head(..) if k > 0 => 34.0,
                    _ => 30.0,
                };
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), tall), Sense::hover());
                if ui.is_rect_visible(r) {
                    h.row(ui, r, row, &rows, talk.id, &mut acts);
                }
            }
        });
        if let Some(m) = DragAndDrop::payload::<Moved>(ui.ctx())
            && let Some(at) = ui.ctx().pointer_latest_pos()
        {
            Area::new(Id::unique("glisse")).order(Order::Tooltip).fixed_pos(at + vec2(12.0, 8.0)).interactable(false).show(ui.ctx(), |ui| {
                Frame::new().fill(p.brand).corner_radius(6).inner_margin(Margin::symmetric(10, 5)).show(ui, |ui| {
                    ui.label(RichText::new(if m.0.len() == 1 { h.book.entry(m.0[0]).map_or("", |e| e.name()).chars().take(32).collect() } else { count(m.0.len()) }).color(p.bg));
                });
            });
        }

        let tiny = |t: &str| Button::new(RichText::new(t).size(12.5)).fill(p.track);
        if h.picked.len() > 1 {
            let ids: Vec<u64> = h.picked.iter().copied().collect();
            ui.horizontal(|ui| {
                ui.set_height(28.0);
                small(ui, format!("{} sélectionnées", ids.len()), p.text);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(tiny("Tout désélectionner")).clicked() {
                        h.picked.clear();
                    }
                });
            });
            ui.horizontal(|ui| {
                ui.set_height(28.0);
                ui.spacing_mut().button_padding.x = 9.0;
                ui.menu_button(RichText::new("Déplacer vers…").size(12.5), |ui| places(ui, &h.book, &ids, &mut acts));
                if ui.add(tiny("Archiver")).clicked() {
                    acts.push(Do::Archive(ids.clone(), true));
                }
                if ui.add(Button::new(RichText::new("Supprimer").size(12.5).color(p.bad)).fill(p.track)).clicked() {
                    acts.push(Do::Delete(ids.clone()));
                }
            });
        }
        if let Some(t) = &h.book.trash {
            ui.horizontal(|ui| {
                ui.set_height(28.0);
                small(ui, if t.gone.len() == 1 { "Discussion supprimée".to_owned() } else { format!("{} supprimées", count(t.gone.len())) }, p.text);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(tiny("Annuler")).clicked() {
                        acts.push(Do::Undo);
                    }
                });
            });
            ui.ctx().request_repaint_after(history::REGRET.saturating_sub(t.at.elapsed()));
        }
        for a in acts {
            self.history_act(a, busy);
        }
    }

    fn history_act(&mut self, a: Do, busy: bool) {
        let Desk { hist: h, talk, .. } = &mut self.desk;
        // La réponse en cours appartient à la discussion ouverte.
        if busy && match &a {
            Do::Open(id) => *id != talk.id,
            Do::New(..) => true,
            Do::Delete(ids) => ids.contains(&talk.id),
            _ => false,
        } {
            return self.say("Attends la fin de la réponse, ou arrête-la.");
        }
        let mut r = Ok(());
        match a {
            Do::Open(id) if id == talk.id => {}
            Do::Open(id) => match h.book.load(id) {
                Some(t) => *talk = t,
                None => r = Err("Cette discussion est illisible.".into()),
            },
            Do::New(project, folder) => {
                *talk = Talk { code: talk.code, project, folder, ..Talk::new() };
                h.picked.clear();
            }
            Do::Rename(what, text) => {
                h.rename = Some((what, text, true));
            }
            Do::Named(Named::Talk(id), text) => h.book.edit(&[id], talk, move |t| t.title = text.clone()),
            Do::Named(Named::Folder(id, f), text) => h.book.change(|s| s.projects.iter_mut().filter(|p| p.id == id).flat_map(|p| &mut p.folders).filter(|x| x.id == f).for_each(|x| x.name = text.clone())),
            Do::Move(ids, a, b) => {
                h.picked.clear();
                h.book.edit(&ids, talk, move |t| (t.project, t.folder) = (a, b));
            }
            Do::Pin(ids, on) => h.book.edit(&ids, talk, move |t| t.pinned = on),
            Do::Archive(ids, on) => {
                h.picked.clear();
                h.book.edit(&ids, talk, move |t| t.archived = on);
            }
            Do::Copy(id) => r = h.book.copy(id),
            Do::Export(ids) => {
                self.desk.ask(Pick::Export(ids));
            }
            Do::Delete(ids) => {
                h.picked.clear();
                r = h.book.remove(&ids, talk);
            }
            Do::Undo => {
                h.book.restore(talk);
            }
            Do::Fold(key) => h.book.change(|s| match s.closed.iter().position(|c| c == key) {
                Some(i) => drop(s.closed.remove(i)),
                None => s.closed.push(key.into()),
            }),
            Do::FoldProject(id) => h.book.change(|s| s.projects.iter_mut().filter(|p| p.id == id).for_each(|p| p.closed ^= true)),
            Do::FoldFolder(id, f) => h.book.change(|s| s.projects.iter_mut().filter(|p| p.id == id).flat_map(|p| &mut p.folders).filter(|x| x.id == f).for_each(|x| x.closed ^= true)),
            Do::AddFolder(id) => {
                if let Some(mut x) = h.book.shelf.project(id).cloned() {
                    x.closed = false;
                    x.folders.push(Folder { name: "Nouveau dossier".into(), ..Default::default() });
                    h.book.set_project(x, talk);
                    let f = h.book.shelf.project(id).and_then(|p| p.folders.last()).map_or(0, |f| f.id);
                    h.rename = Some((Named::Folder(id, f), "Nouveau dossier".into(), true));
                }
            }
            Do::DropFolder(id, f) => {
                if let Some(mut x) = h.book.shelf.project(id).cloned() {
                    x.folders.retain(|x| x.id != f);
                    h.book.set_project(x, talk);
                }
            }
            Do::Show(d) => h.dialog = Some(d),
            Do::By(s) => h.book.change(|x| x.sort = s),
        }
        self.told(r);
    }

    pub fn erase_history(&mut self) {
        self.desk.hist.dialog = Some(Dialog::Erase);
    }

    pub fn history_dialogs(&mut self, ctx: &Context) {
        let Some(mut d) = self.desk.hist.dialog.take() else { return };
        let models: Vec<String> = self.desk.studio.choices().into_iter().map(|m| m.id).collect();
        let Desk { hist: h, talk, live, .. } = &mut self.desk;
        let (mut close, mut go, mut next) = (false, false, None);
        let outside = modal("historique", ctx, |ui| {
            let p = pal(ui);
            let main = |ui: &mut Ui, ok: bool, t: &str| ui.add_enabled(ok, Button::new(RichText::new(t).color(p.bg)).fill(if ok { p.brand } else { p.dim })).clicked();
            match &mut d {
                Dialog::Project(x, ids) => {
                    let new = x.id == 0;
                    ui.label(RichText::new(if new { "Nouveau projet" } else { "Modifier le projet" }).font(semi(18.0)));
                    let name = ui.add(TextEdit::singleline(&mut x.name).hint_text(RichText::new("Nom du projet").color(p.dim)).background_color(p.track).desired_width(f32::INFINITY).char_limit(60).margin(Margin::symmetric(10, 7)));
                    if new && x.name.is_empty() && ui.memory(|m| m.focused().is_none()) {
                        name.request_focus();
                    }
                    ui.horizontal(|ui| {
                        ui.set_min_height(31.0);
                        ui.label("Couleur");
                        ui.spacing_mut().item_spacing.x = 6.0;
                        for (i, n) in TINTS.iter().enumerate() {
                            let (r, resp) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::click());
                            let on = x.color as usize % TINTS.len() == i;
                            resp.widget_info(|| WidgetInfo::selected(Role::RadioButton, true, on, *n));
                            ui.painter().circle_filled(r.center(), 8.0, tint(&p, i as u8));
                            if on || resp.has_focus() {
                                ui.painter().circle_stroke(r.center(), 11.5, Stroke::new(1.8, p.text));
                            }
                            if resp.on_hover_text(*n).clicked() {
                                x.color = i as u8;
                            }
                        }
                    });
                    ui.label("Consignes");
                    ui.add(TextEdit::multiline(&mut x.system).hint_text(RichText::new("Facultatif. Le modèle les reçoit avec chaque question de ce projet.").color(p.dim)).background_color(p.track).desired_rows(3).desired_width(f32::INFINITY).char_limit(4000).margin(Margin::symmetric(10, 7)));
                    ui.horizontal(|ui| {
                        ui.set_min_height(31.0);
                        ui.label("Modèle");
                        ComboBox::from_id_salt("modele du projet").selected_text(if x.model.is_empty() { "Celui des réglages".to_owned() } else { studio::online::label(&x.model) }).width(280.0).show_ui(ui, |ui| {
                            for m in std::iter::once(&String::new()).chain(&models) {
                                if ui.selectable_label(*m == x.model, if m.is_empty() { "Celui des réglages".to_owned() } else { studio::online::label(m) }).clicked() {
                                    x.model = m.clone();
                                }
                            }
                        });
                    });
                    ui.label("Dossiers");
                    let mut out = None;
                    let none = x.folders.is_empty();
                    let list = |ui: &mut Ui| {
                        for (i, f) in x.folders.iter_mut().enumerate() {
                            ui.horizontal(|ui| {
                                let r = ui.add(TextEdit::singleline(&mut f.name).id_salt(("dossier", i)).hint_text(RichText::new("Nom du dossier").color(p.dim)).background_color(p.track).desired_width(300.0).char_limit(60).margin(Margin::symmetric(10, 6)));
                                if f.closed && f.id == 0 {
                                    f.closed = false;
                                    r.request_focus();
                                }
                                if ui.button("Retirer").on_hover_text("Ses discussions restent dans le projet.").clicked() {
                                    out = Some(i);
                                }
                            });
                        }
                    };
                    if !none {
                        ScrollArea::vertical().max_height(130.0).show(ui, list);
                    }
                    if let Some(i) = out {
                        x.folders.remove(i);
                    }
                    if ui.button("Ajouter un dossier").clicked() {
                        x.folders.push(Folder { closed: true, ..Default::default() }); // replié : signale le champ à activer
                    }
                    if !ids.is_empty() {
                        small(ui, if ids.len() == 1 { "La discussion choisie y sera rangée.".to_owned() } else { format!("{} y seront rangées.", count(ids.len())) }, p.dim);
                    }
                    buttons(ui, |ui| {
                        go = main(ui, !x.name.trim().is_empty(), if new { "Créer le projet" } else { "Enregistrer" });
                        close |= ui.button("Annuler").clicked();
                        if !new {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.button(RichText::new("Supprimer le projet").color(p.bad)).clicked() {
                                    next = Some(Dialog::Drop(x.id));
                                }
                            });
                        }
                    });
                }
                Dialog::Drop(id) => {
                    let n = h.book.entries.iter().filter(|e| e.project == *id).count();
                    ui.label(RichText::new(format!("Supprimer le projet {}", h.book.shelf.project(*id).map_or("", |x| &x.name))).font(semi(18.0)));
                    ui.label(match n {
                        0 => "Il est vide.".to_owned(),
                        1 => "Sa discussion est gardée : elle redevient sans projet.".into(),
                        n => format!("Ses {n} discussions sont gardées : elles redeviennent sans projet."),
                    });
                    ui.label(RichText::new("Ses dossiers et ses consignes sont perdus.").color(p.warn));
                    buttons(ui, |ui| {
                        go = danger(ui, "Supprimer le projet");
                        close |= ui.button("Annuler").clicked();
                    });
                }
                Dialog::Sort(groups) => {
                    ui.label(RichText::new("Classer automatiquement").font(semi(18.0)));
                    if groups.is_empty() {
                        ui.label("Aucun mot commun entre tes discussions sans projet. Range-les à la main en les faisant glisser vers un projet.");
                        buttons(ui, |ui| close |= ui.button("Fermer").clicked());
                        return;
                    }
                    ui.label(RichText::new("Ces discussions partagent un mot dans leur titre ou leur question. Rien ne bouge avant ton accord, et tout se passe sur ce PC.").color(p.dim));
                    ScrollArea::vertical().max_height(340.0).show(ui, |ui| {
                        ui.set_width(ui.available_width() - 6.0);
                        for (i, g) in groups.iter_mut().enumerate() {
                            ui.horizontal(|ui| {
                                ui.set_min_height(31.0);
                                ui.checkbox(&mut g.on, "");
                                if g.to == 0 {
                                    ui.add_enabled(g.on, TextEdit::singleline(&mut g.name).id_salt(("groupe", i)).background_color(p.track).desired_width(210.0).char_limit(60).margin(Margin::symmetric(10, 6)));
                                } else {
                                    ui.label(RichText::new(&g.name).font(semi(14.0)));
                                }
                                small(ui, format!("{} {}", if g.to == 0 { "Nouveau projet," } else { "Projet existant," }, count(g.ids.len())), p.dim);
                            });
                            ui.scope(|ui| {
                                ui.spacing_mut().item_spacing.y = 1.0;
                                for id in g.ids.iter().take(4) {
                                    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 19.0), Sense::hover());
                                    clipped(ui, r.left_center() + vec2(34.0, 0.0), r.width() - 40.0, h.book.entry(*id).map_or("", |e| e.name()), reg(12.5), if g.on { p.text } else { p.dim });
                                }
                                if g.ids.len() > 4 {
                                    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 19.0), Sense::hover());
                                    clipped(ui, r.left_center() + vec2(34.0, 0.0), 300.0, &format!("et {} de plus", g.ids.len() - 4), reg(12.5), p.dim);
                                }
                            });
                            ui.add_space(6.0);
                        }
                    });
                    let n: usize = groups.iter().filter(|g| g.on && !g.name.trim().is_empty()).map(|g| g.ids.len()).sum();
                    buttons(ui, |ui| {
                        go = main(ui, n > 0, &if n == 0 { "Déplacer".to_owned() } else { format!("Déplacer {}", count(n)) });
                        close |= ui.button("Annuler").clicked();
                    });
                }
                Dialog::Erase => {
                    let n = h.book.entries.len();
                    ui.label(RichText::new("Effacer tout l'historique").font(semi(18.0)));
                    ui.label(format!("{} et leurs réponses disparaissent de ce PC, archives comprises. Tes projets restent, vides.", if n == 1 { "Ta discussion".to_owned() } else { format!("Tes {n} discussions") }));
                    ui.label(RichText::new("Il n'y a pas de retour en arrière. Exporte-les d'abord si tu veux en garder une copie.").color(p.warn));
                    buttons(ui, |ui| {
                        go = danger(ui, "Effacer tout");
                        close |= ui.button("Annuler").clicked();
                    });
                }
            }
        });
        if go {
            let mut r = Ok(());
            match d {
                Dialog::Project(x, ids) => {
                    let id = h.book.set_project(x, talk);
                    if !ids.is_empty() {
                        h.picked.clear();
                        h.book.edit(&ids, talk, move |t| (t.project, t.folder) = (id, 0));
                    }
                }
                Dialog::Drop(id) => h.book.drop_project(id, talk),
                Dialog::Sort(groups) => {
                    for (i, g) in groups.into_iter().filter(|g| g.on && !g.name.trim().is_empty()).enumerate() {
                        let id = if g.to != 0 { g.to } else { h.book.set_project(Project { name: g.name, color: (i % TINTS.len()) as u8, closed: true, ..Default::default() }, talk) };
                        h.book.edit(&g.ids, talk, move |t| (t.project, t.folder) = (id, 0));
                    }
                }
                Dialog::Erase => {
                    r = h.book.erase();
                    if !lock(live).busy {
                        *talk = Talk::new();
                    }
                }
            }
            return self.told(r);
        }
        // Un clic à côté ne jette pas des consignes en cours d'écriture ; Échap, si.
        let stray = outside && matches!(d, Dialog::Project(..)) && ctx.input(|i| i.pointer.any_click());
        h.dialog = next.or(if close || outside && !stray { None } else { Some(d) });
    }
}

impl Hist {
    fn row(&mut self, ui: &mut Ui, r: Rect, row: &Row, rows: &[Row], current: u64, acts: &mut Vec<Do>) {
        let p = pal(ui);
        let mid = |r: Rect, x: f32| pos2(r.left() + x, r.center().y);
        // Cible d'un glisser-déposer : la ligne prend le bord de la couleur principale.
        let target = |ui: &Ui, resp: &Response, to: (u64, u64), acts: &mut Vec<Do>| {
            if resp.dnd_hover_payload::<Moved>().is_some() {
                ui.painter().rect_stroke(r, 6, Stroke::new(1.5, p.brand), StrokeKind::Inside);
            }
            if let Some(m) = resp.dnd_release_payload::<Moved>() {
                acts.push(Do::Move(m.0.clone(), to.0, to.1));
            }
        };
        match row {
            Row::Note(t, depth) => {
                clipped(ui, mid(r, 8.0 + *depth as f32 * 16.0), r.width() - 24.0, t, reg(12.5), p.dim);
            }
            Row::Group(name) => {
                let r = Rect::from_min_max(pos2(r.left(), r.bottom() - 28.0), r.max);
                clipped(ui, mid(r, 8.0), r.width() - 16.0, name, semi(12.5), p.dim);
                target(ui, &ui.interact(r, Id::unique(("groupe", name)), Sense::hover()), (0, 0), acts);
            }
            Row::Head(key, name, n) => {
                let r = Rect::from_min_max(pos2(r.left(), r.bottom() - 28.0), r.max);
                let resp = ui.interact(r, Id::unique(("section", key)), Sense::click());
                resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, *name));
                let c = if resp.hovered() || resp.has_focus() { p.text } else { p.dim };
                let t = clipped(ui, mid(r, 8.0), 140.0, name, semi(12.5), c);
                ui.painter().text(pos2(t.right() + 6.0, r.center().y), Align2::LEFT_CENTER, n, reg(12.5), p.dim);
                chevron(ui, pos2(r.right() - 15.0, r.center().y), self.book.shelf.closed.iter().any(|c| c == key), c);
                if resp.clicked() {
                    acts.push(Do::Fold(key));
                }
            }
            Row::Project(id, n) => {
                let Some(x) = self.book.shelf.project(*id) else { return };
                let (resp, right) = line(ui, r, Id::unique(("projet", id)), &x.name, Color32::TRANSPARENT, Sense::click(), |ui| project_menu(ui, x, acts));
                chevron(ui, mid(r, 12.0), x.closed, p.dim);
                ui.painter().circle_filled(mid(r, 28.0), 4.5, tint(&p, x.color));
                let c = if right < 10.0 { ui.painter().text(r.right_center() - vec2(8.0, 0.0), Align2::RIGHT_CENTER, n, reg(12.5), p.dim).left() } else { r.right() - right };
                clipped(ui, mid(r, 39.0), c - r.left() - 47.0, &x.name, semi(13.5), p.text);
                if resp.clicked() {
                    acts.push(Do::FoldProject(*id));
                }
                target(ui, &resp, (*id, 0), acts);
            }
            Row::Folder(id, f, n) => {
                let me = Named::Folder(*id, *f);
                if self.naming(ui, r, 34.0, me, acts) {
                    return;
                }
                let Some(x) = self.book.shelf.project(*id).and_then(|x| x.folders.iter().find(|x| x.id == *f)) else { return };
                let (resp, right) = line(ui, r, Id::unique(("dossier", f)), &x.name, Color32::TRANSPARENT, Sense::click(), |ui| folder_menu(ui, *id, x, acts));
                chevron(ui, mid(r, 28.0), x.closed, p.dim);
                let c = if right < 10.0 { ui.painter().text(r.right_center() - vec2(8.0, 0.0), Align2::RIGHT_CENTER, n, reg(12.5), p.dim).left() } else { r.right() - right };
                clipped(ui, mid(r, 40.0), c - r.left() - 48.0, &x.name, reg(13.5), p.text);
                if resp.clicked() {
                    acts.push(Do::FoldFolder(*id, *f));
                }
                target(ui, &resp, (*id, *f), acts);
            }
            Row::Talk { at, depth, part, found } => {
                let Some(id) = self.book.entries.get(*at).map(|e| e.id) else { return };
                let pad = 8.0 + [0.0, 20.0, 32.0][*depth as usize];
                if self.naming(ui, r, pad - 6.0, Named::Talk(id), acts) {
                    return;
                }
                let e = &self.book.entries[*at];
                let place = self.book.shelf.place(e.project, e.folder);
                let ids: Vec<u64> = if self.picked.contains(&id) { self.picked.iter().copied().collect() } else { vec![id] };
                let picked = self.picked.contains(&id);
                let fill = if picked { p.brand.gamma_multiply(0.28) } else if id == current { p.track } else { Color32::TRANSPARENT };
                let (resp, right) = line(ui, r, Id::unique(("discussion", part, id)), e.name(), fill, Sense::click_and_drag(), |ui| talk_menu(ui, &self.book, e, &ids, acts));
                let y = r.top() + 15.0;
                let mut x = r.left() + pad;
                // Hors de son projet, une discussion en porte la couleur.
                if let Some(x0) = self.book.shelf.project(place.0).filter(|_| *part != 2) {
                    ui.painter().circle_filled(pos2(x + 3.5, y), 3.5, tint(&p, x0.color));
                    x += 14.0;
                }
                let w = r.right() - right - x;
                clipped(ui, pos2(x, y), w, e.name(), if id == current { semi(13.5) } else { reg(13.5) }, p.text);
                if let Some((s, at)) = found {
                    let mut job = text::LayoutJob::default();
                    let hit = TextFormat { background: p.brand.gamma_multiply(0.25), ..TextFormat::simple(reg(12.0), p.text) };
                    let dim = TextFormat::simple(reg(12.0), p.dim);
                    for (t, f) in [(&s[..at.start], dim.clone()), (&s[at.clone()], hit), (&s[at.end..], dim)] {
                        job.append(t, 0.0, f);
                    }
                    job.wrap = text::TextWrapping::truncate_at_width(r.width() - pad - 8.0);
                    let g = ui.fonts_mut(|f| f.layout_job(job));
                    ui.painter().galley(pos2(r.left() + pad, r.top() + 25.0), g, p.dim);
                }
                resp.dnd_set_drag_payload(Moved(ids));
                if resp.clicked() {
                    let m = ui.input(|i| i.modifiers);
                    if m.command {
                        if !self.picked.remove(&id) {
                            self.picked.insert(id);
                        }
                        self.anchor = Some(id);
                    } else if m.shift {
                        let shown: Vec<u64> = rows.iter().filter_map(|x| if let Row::Talk { at, .. } = x { Some(self.book.entries.get(*at)?.id) } else { None }).collect();
                        let pos = |i: u64| shown.iter().position(|x| *x == i);
                        let b = pos(id).unwrap_or(0);
                        let a = self.anchor.or(Some(current)).and_then(pos).unwrap_or(b);
                        self.picked = shown[a.min(b)..=a.max(b)].iter().copied().collect();
                    } else {
                        self.picked.clear();
                        self.anchor = Some(id);
                        acts.push(Do::Open(id));
                    }
                }
                if *part != 4 {
                    target(ui, &resp, if *part == 2 { place } else { (0, 0) }, acts);
                }
                if DragAndDrop::has_any_payload(ui.ctx()) {
                    return;
                }
                let mut tip = format!("{}\nCréée le {}, active le {}", e.name(), history::date(e.id), history::date(e.active));
                if !e.model.is_empty() {
                    tip += &format!("\n{}", e.model);
                }
                if e.archived {
                    tip += "\nArchivée";
                }
                resp.on_hover_text(tip);
            }
        }
    }

    /// Le champ de saisie d'un nom, à la place de sa ligne. Entrée ou un clic ailleurs valide, Échap abandonne.
    fn naming(&mut self, ui: &mut Ui, r: Rect, pad: f32, what: Named, acts: &mut Vec<Do>) -> bool {
        let Some((me, text, fresh)) = self.rename.as_mut().filter(|x| x.0 == what) else { return false };
        let at = Rect::from_min_max(r.min + vec2(pad, 1.0), pos2(r.right(), r.top() + 29.0));
        let out = ui.scope_builder(UiBuilder::new().max_rect(at), |ui| TextEdit::singleline(text).background_color(pal(ui).track).desired_width(at.width()).char_limit(120).margin(Margin::symmetric(7, 5)).show(ui)).inner;
        let resp = &out.response;
        if std::mem::take(fresh) {
            resp.request_focus();
            let mut s = out.state;
            s.cursor.set_char_range(Some(text::CCursorRange::two(text::CCursor::new(0), text::CCursor::new(text.chars().count()))));
            s.store(ui.ctx(), resp.id);
            return true;
        }
        if resp.lost_focus() {
            let (me, text) = (*me, text.trim().to_owned());
            self.rename = None;
            if !text.is_empty() && !ui.input(|i| i.key_pressed(Key::Escape)) {
                acts.push(Do::Named(me, text));
            }
        }
        true
    }
}

// ---------------------------------------------------------------- demandes venues d'une clé d'accès

const READING: &str = "L'historique se charge encore. Réessaie dans un instant.";

impl App {
    fn book_ready(&mut self) -> Result<&mut Book, String> {
        let b = &mut self.desk.hist.book;
        b.tick();
        if b.loading() { Err(READING.into()) } else { Ok(b) }
    }
    pub fn list_talks(&mut self, query: &str, project: Option<u64>, n: usize) -> Result<serde_json::Value, String> {
        let b = self.book_ready()?;
        let mut v: Vec<(usize, String)> = if query.is_empty() {
            (0..b.entries.len()).map(|i| (i, String::new())).collect()
        } else {
            b.rows(query).iter().filter_map(|r| if let Row::Talk { at, found, .. } = r { Some((*at, found.as_ref().map_or(String::new(), |f| f.0.clone()))) } else { None }).collect()
        };
        v.sort_by_key(|x| std::cmp::Reverse(b.entries[x.0].active));
        let of = |e: &history::Entry| b.shelf.place(e.project, e.folder);
        let v: Vec<_> = v.into_iter().map(|(i, t)| (&b.entries[i], t)).filter(|(e, _)| project.is_none_or(|p| of(e).0 == p)).collect();
        Ok(serde_json::json!({"total": v.len(), "discussions": v.iter().take(n).map(|(e, t)| {
            let (p, f) = of(e);
            serde_json::json!({"id": e.id, "titre": e.name(), "projet": p, "dossier": f, "epinglee": e.pinned, "archivee": e.archived, "modele": e.model, "derniere_activite": history::date(e.active), "extrait": t})
        }).collect::<Vec<_>>()}))
    }
    pub fn read_talk(&mut self, id: u64) -> Result<String, String> {
        let b = self.book_ready()?;
        b.entry(id).ok_or("Cette discussion n'existe pas.")?;
        b.load(id).map(|t| history::markdown(&t, &b.shelf)).ok_or_else(|| "Cette discussion est illisible.".into())
    }
    pub fn talk_name(&self, id: u64) -> Option<String> {
        self.desk.hist.book.entry(id).map(|e| e.name().to_owned())
    }
    pub fn shelf_projects(&self) -> Vec<history::Project> {
        self.desk.hist.book.shelf.projects.clone()
    }
    pub fn edit_talks(&mut self, ids: &[u64], f: impl Fn(&mut Talk) + Send + 'static) {
        self.desk.hist.book.edit(ids, &mut self.desk.talk, f);
    }
    /// Une discussion menée par une clé, gardée si l'utilisateur garde les siennes.
    pub fn keep_talk(&mut self, t: &Talk) {
        if self.desk.studio.settings().history {
            self.desk.hist.book.put(t);
        }
    }
    pub fn set_project(&mut self, p: history::Project) -> u64 {
        self.desk.hist.book.set_project(p, &mut self.desk.talk)
    }
    pub fn drop_project(&mut self, id: u64) {
        self.desk.hist.book.drop_project(id, &mut self.desk.talk);
    }
    pub fn drop_talks(&mut self, ids: &[u64]) -> Result<(), String> {
        self.book_ready()?;
        self.desk.hist.book.remove(ids, &mut self.desk.talk)
    }
}
