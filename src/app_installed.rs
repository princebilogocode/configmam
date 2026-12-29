//! Onglet « Installer » et arrêt des logiciels : listes, menus et boîtes de dialogue.

use super::*;
use crate::installed::{self as inst, Item, Kind, Soft as Prog};
use crate::procs::{self, Target};
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq)]
pub enum By {
    Name,
    Size,
    Date,
}

#[derive(Default)]
pub struct Shelf {
    pub list: Arc<Vec<Prog>>,
    pub sizes: HashMap<String, (u64, u64)>,
    pub loaded: bool,
    pub measuring: bool,
    generation: u32,
}

pub enum Step {
    Ask,
    Running,
    Stuck(String),
    Scanning,
    Pick(Vec<(Item, bool)>),
    Cleaning,
    Done(String, Option<std::path::PathBuf>),
}

pub struct Removal {
    prog: Prog,
    deep: bool,
    bin: bool,
    step: Step,
}

pub struct Stop {
    key: String,
    name: String,
    state: StopState,
}
enum StopState {
    Loading,
    Ask(Vec<Target>),
    Working,
    Denied(Vec<Target>),
    Done(String),
}

pub enum Act {
    Close(String),
    Stop(String, String),
    Show(std::path::PathBuf),
    Remove(String),
}

pub fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn background(ctx: &Context, f: impl FnOnce() + Send + 'static) {
    let c = ctx.clone();
    let _ = std::thread::Builder::new().name("tache".into()).spawn(move || {
        f();
        c.request_repaint();
    });
}

/// Menu du clic droit sur un logiciel en cours d'exécution.
pub fn soft_menu(resp: &Response, a: &Soft) -> Option<Act> {
    let mut act = None;
    resp.context_menu(|ui| {
        ui.set_min_width(230.0);
        ui.label(RichText::new(&a.name).font(semi(14.0)));
        ui.separator();
        if procs::is_vital(&a.key) {
            ui.label(RichText::new(format!("Indispensable à {},\nil ne peut pas être arrêté.", if cfg!(windows) { "Windows" } else { "macOS" })).color(pal(ui).dim));
        } else {
            if ui.button("Fermer normalement").clicked() {
                act = Some(Act::Close(a.key.clone()));
                ui.close();
            }
            if ui.button(RichText::new("Arrêter complètement").color(pal(ui).bad)).clicked() {
                act = Some(Act::Stop(a.key.clone(), a.name.clone()));
                ui.close();
            }
        }
        if let Some(p) = &a.path {
            ui.separator();
            if ui.button("Ouvrir l'emplacement").clicked() {
                act = Some(Act::Show(p.to_path_buf()));
                ui.close();
            }
            if !procs::is_vital(&a.key) && ui.button("Désinstaller").clicked() {
                act = Some(Act::Remove(a.name.clone()));
                ui.close();
            }
        }
    });
    act
}

fn show_in_explorer(p: &std::path::Path) {
    crate::win::reveal(p);
}

fn size(b: u64) -> String {
    if b >= 1 << 20 { mem(b) } else { format!("{} Ko", b.div_ceil(1024)) }
}

impl App {
    pub fn act(&mut self, ctx: &Context, a: Act) {
        match a {
            Act::Close(key) => {
                let toast = self.toast.clone();
                background(ctx, move || {
                    // Seulement ses propres fenêtres, pas celles des logiciels ouverts depuis lui.
                    let t: Vec<Target> = procs::plan(&key).into_iter().filter(|t| t.name.to_lowercase() == key).collect();
                    let n = procs::close_windows(&t);
                    let m = if n == 0 {
                        "Ce logiciel n'a pas de fenêtre ouverte. Utilise « Arrêter complètement »."
                    } else {
                        "Demande de fermeture envoyée."
                    };
                    *lock(&toast) = Some((m.into(), Instant::now()));
                });
            }
            Act::Stop(key, name) => {
                let s = Arc::new(Mutex::new(Stop { key: key.clone(), name, state: StopState::Loading }));
                self.stop = Some(s.clone());
                background(ctx, move || {
                    let t = procs::plan(&key);
                    lock(&s).state = if t.is_empty() { StopState::Done("Ce logiciel est déjà arrêté.".into()) } else { StopState::Ask(t) };
                });
            }
            Act::Show(p) => show_in_explorer(&p),
            Act::Remove(name) => {
                self.page = Page::Installed;
                self.inst_search = name.split_whitespace().next().unwrap_or("").to_owned();
                self.load_installed(ctx, false);
            }
        }
    }

    /// Relit la liste, puis mesure les dossiers avec une priorité d'arrière-plan.
    pub fn load_installed(&mut self, ctx: &Context, again: bool) {
        let shelf = self.shelf.clone();
        let gen_ = {
            let mut g = lock(&shelf);
            if (g.loaded || g.measuring) && !again {
                return;
            }
            g.measuring = true;
            g.generation += 1;
            g.generation
        };
        let c = ctx.clone();
        background(ctx, move || {
            let list = Arc::new(inst::list());
            {
                let mut g = lock(&shelf);
                if g.generation != gen_ {
                    return;
                }
                g.list = list.clone();
                g.loaded = true;
                g.sizes.retain(|k, _| list.iter().any(|p| p.id() == k));
            }
            c.request_repaint();
            let next = std::sync::atomic::AtomicUsize::new(0);
            std::thread::scope(|sc| {
                for _ in 0..3 {
                    sc.spawn(|| {
                        crate::sys::low_priority();
                        while let Some(p) = list.get(next.fetch_add(1, Ordering::Relaxed)) {
                            if lock(&shelf).generation != gen_ {
                                return;
                            }
                            let v = inst::measure(p, &list);
                            lock(&shelf).sizes.insert(p.id().to_owned(), v);
                        }
                    });
                }
            });
            let mut g = lock(&shelf);
            if g.generation == gen_ {
                g.measuring = false;
            }
        });
    }

    pub fn installed_page(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        self.load_installed(ui.ctx(), false);
        let (list, sizes, loaded, measuring) = {
            let g = lock(&self.shelf);
            (g.list.clone(), g.sizes.clone(), g.loaded, g.measuring)
        };
        if measuring {
            ui.ctx().request_repaint_after(Duration::from_millis(500));
        }
        let total = |x: &Prog| sizes.get(x.id()).map_or(x.declared, |s| s.0 + s.1);
        let sum: u64 = list.iter().map(total).sum();
        let sub = if !loaded {
            "Lecture de la liste".to_owned()
        } else if measuring {
            format!("{} logiciels, {} mesurés sur {}", list.len(), sizes.len(), list.len())
        } else {
            format!("{} logiciels, {} occupés", list.len(), gib(sum))
        };
        ui.horizontal(|ui| {
            title(ui, "Logiciels installés", &sub);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Actualiser").clicked() {
                    self.load_installed(ui.ctx(), true);
                }
                search_box(ui, &mut self.inst_search, "Rechercher un logiciel");
            });
        });

        let q = self.inst_search.trim().to_lowercase();
        let mut v: Vec<&Prog> = list
            .iter()
            .filter(|x| q.is_empty() || x.name.to_lowercase().contains(&q) || x.publisher.to_lowercase().contains(&q))
            .collect();
        let (by, desc) = (self.inst_by, self.inst_desc);
        v.sort_by(|a, b| {
            let o = match by {
                By::Name => b.name.to_lowercase().cmp(&a.name.to_lowercase()),
                By::Size => total(a).cmp(&total(b)),
                By::Date => a.date.cmp(&b.date),
            };
            (if desc { o.reverse() } else { o }).then_with(|| a.name.cmp(&b.name)).then_with(|| a.id().cmp(b.id()))
        });
        let biggest = v.iter().map(|x| total(x)).max().unwrap_or(1).max(1) as f32;

        let mut open: Option<(Prog, bool)> = None;
        card(ui, |ui| {
            let width = ui.available_width() - 14.0;
            let (h, _) = ui.allocate_exact_size(vec2(width, 26.0), Sense::hover());
            // En petite fenêtre, le nom compte plus que la date.
            let date = if width < 760.0 { 0.0 } else { 104.0 };
            const SIZE: f32 = 150.0;
            const BTN: f32 = 124.0;
            let xs = h.right() - BTN - SIZE - date;
            for (r, key, name, right) in [
                (Rect::from_min_max(h.min, pos2(xs - 20.0, h.bottom())), By::Name, "Logiciel", false),
                (Rect::from_min_size(pos2(xs, h.top()), vec2(date, 26.0)), By::Date, "Installé le", true),
                (Rect::from_min_size(pos2(xs + date + 20.0, h.top()), vec2(SIZE - 20.0, 26.0)), By::Size, "Place occupée", true),
            ] {
                if r.width() > 0.0 && header(ui, r, name, right, by == key, desc) {
                    self.inst_desc = if by == key { !desc } else { true };
                    self.inst_by = key;
                }
            }
            if v.is_empty() {
                let t = if loaded { "Aucun logiciel ne correspond à cette recherche." } else { "Lecture de la liste" };
                ui.label(RichText::new(t).color(p.dim));
            }
            ui.spacing_mut().item_spacing.y = 0.0;
            ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, 48.0, v.len(), |ui, range| {
                for x in &v[range] {
                    let (r, _) = ui.allocate_exact_size(vec2(width, 48.0), Sense::hover());
                    let resp = ui.interact(r, Id::unique(("prog", x.id())), Sense::click());
                    if resp.hovered() || resp.context_menu_opened() {
                        ui.painter().rect_filled(r.expand2(vec2(6.0, 0.0)), 6, p.track);
                    }
                    let ir = Rect::from_center_size(pos2(r.left() + 10.0, r.center().y), vec2(20.0, 20.0));
                    paint_icon(ui, &mut self.icons, x.id(), x.icon.as_ref(), ir);
                    let left = r.left() + 32.0;
                    let w = xs - left - 20.0;
                    clipped(ui, pos2(left, r.top() + 16.0), w, &x.name, reg(14.0), p.text);
                    let by = [x.publisher.as_str(), if x.is_store() { "Microsoft Store" } else { &x.version }];
                    let by: Vec<&str> = by.into_iter().filter(|s| !s.is_empty()).collect();
                    clipped(ui, pos2(left, r.top() + 34.0), w, &by.join(", "), reg(12.5), p.dim);
                    if x.date.len() == 8 && date > 0.0 {
                        let d = format!("{}/{}/{}", &x.date[6..], &x.date[4..6], &x.date[..4]);
                        ui.painter().text(pos2(xs + date, r.center().y), Align2::RIGHT_CENTER, d, reg(13.0), p.dim);
                    }
                    let sr = pos2(xs + date + SIZE, r.center().y);
                    let t = total(x);
                    let known = sizes.get(x.id());
                    let (txt, col) = if t == 0 { (if known.is_some() { "inconnue" } else { "mesure" }.to_owned(), p.dim) } else { (size(t), if known.is_some() { p.text } else { p.dim }) };
                    ui.painter().text(sr - vec2(0.0, 5.0), Align2::RIGHT_CENTER, txt, reg(14.0), col);
                    if t > 0 {
                        let b = Rect::from_min_max(pos2(sr.x - SIZE + 20.0, r.bottom() - 13.0), pos2(sr.x, r.bottom() - 10.0));
                        bar(ui.painter(), b, t as f32 / biggest, p.track, p.disk);
                    }
                    let br = Rect::from_min_size(pos2(r.right() - BTN + 16.0, r.center().y - 14.0), vec2(BTN - 16.0, 28.0));
                    let mut u = ui.new_child(UiBuilder::new().id_salt(("btn", x.id())).max_rect(br));
                    if u.add_sized(br.size(), Button::new(RichText::new("Désinstaller").size(13.0))).clicked() {
                        open = Some(((*x).clone(), false));
                    }
                    resp.context_menu(|ui| {
                        ui.set_min_width(230.0);
                        if ui.button("Désinstaller").clicked() {
                            open = Some(((*x).clone(), false));
                            ui.close();
                        }
                        if !x.is_store() && !x.is_self() && ui.button("Désinstaller en profondeur").clicked() {
                            open = Some(((*x).clone(), true));
                            ui.close();
                        }
                        if let Some(d) = x.dir.as_ref().filter(|d| d.is_dir()) {
                            ui.separator();
                            if ui.button("Ouvrir l'emplacement").clicked() {
                                show_in_explorer(d);
                                ui.close();
                            }
                        }
                    });
                    if let Some((a, b)) = known.filter(|k| k.1 > 0) {
                        resp.on_hover_text(format!("Programme : {}\nDonnées : {}", size(*a), size(*b)));
                    }
                }
            });
        });
        if let Some((prog, deep)) = open {
            self.removal = Some(Arc::new(Mutex::new(Removal { prog, deep, bin: true, step: Step::Ask })));
        }
    }

    // ------------------------------------------------------------ dialogues

    fn run_uninstall(&self, ctx: &Context, r: &Arc<Mutex<Removal>>, list: Arc<Vec<Prog>>) {
        let r = r.clone();
        lock(&r).step = Step::Running;
        let shelf = self.shelf.clone();
        background(ctx, move || {
            let (prog, deep) = {
                let g = lock(&r);
                (g.prog.clone(), g.deep)
            };
            let step = match inst::uninstall(&prog) {
                Ok(true) if deep => scan(&prog, &list),
                Ok(true) => Step::Done(format!("{} est désinstallé.", prog.name), None),
                Ok(false) => Step::Stuck("Il est toujours installé. Son désinstalleur est peut-être encore ouvert, ou il a été annulé.".into()),
                Err(e) => Step::Stuck(e),
            };
            lock(&shelf).loaded = false;
            lock(&r).step = step;
        });
    }

    pub fn dialogs(&mut self, ctx: &Context) {
        self.stop_dialog(ctx);
        self.removal_dialog(ctx);
        self.memory_dialog(ctx);
        self.ask_dialog(ctx);
        let mut g = lock(&self.toast);
        if let Some((t, at)) = g.as_ref() {
            if at.elapsed() > Duration::from_secs(4) {
                *g = None;
            } else {
                Area::new(Id::unique("toast")).anchor(Align2::CENTER_BOTTOM, vec2(0.0, -22.0)).order(Order::Foreground).show(ctx, |ui| {
                    let p = pal(ui);
                    Frame::new().fill(p.text).corner_radius(8).inner_margin(Margin::symmetric(16, 10)).show(ui, |ui| {
                        ui.label(RichText::new(t).color(p.bg));
                    });
                });
                ctx.request_repaint_after(Duration::from_millis(500));
            }
        }
    }

    fn stop_dialog(&mut self, ctx: &Context) {
        let Some(s) = self.stop.clone() else { return };
        let mut close = false;
        let mut g = lock(&s);
        let busy = matches!(g.state, StopState::Working | StopState::Loading);
        let m = modal("arret", ctx, |ui| {
            let p = pal(ui);
            ui.label(RichText::new(format!("Arrêter {}", g.name)).font(semi(18.0)));
            let mut next = None;
            match &g.state {
                StopState::Loading => {
                    ui.label("Recherche de ses tâches en arrière-plan");
                }
                StopState::Working => {
                    ui.label("Arrêt en cours");
                }
                StopState::Ask(t) => {
                    ui.label(format!("{} processus vont s'arrêter :", t.len()));
                    process_list(ui, t);
                    ui.label(RichText::new("Le travail non enregistré dans ce logiciel sera perdu.").color(p.warn));
                    buttons(ui, |ui| {
                        if danger(ui, "Arrêter complètement") {
                            next = Some(StopState::Working);
                            let (s, key) = (s.clone(), g.key.clone());
                            background(ctx, move || {
                                let (n, left) = procs::stop_all(&key);
                                lock(&s).state =
                                    if left.is_empty() { StopState::Done(format!("{n} processus arrêtés.")) } else { StopState::Denied(left) };
                            });
                        }
                        close |= ui.button("Annuler").clicked();
                    });
                }
                StopState::Denied(t) => {
                    ui.label(format!("{} protège ces processus. Il faut des droits administrateur :", if cfg!(windows) { "Windows" } else { "macOS" }));
                    process_list(ui, t);
                    buttons(ui, |ui| {
                        if danger(ui, "Réessayer en administrateur") {
                            next = Some(StopState::Working);
                            let (s, t) = (s.clone(), t.clone());
                            background(ctx, move || {
                                let m = match crate::win::elevated(&procs::to_args(&t)) {
                                    Ok(0) => "Tout est arrêté.".to_owned(),
                                    Ok(n) => format!("{n} processus résistent. {} les protège.", if cfg!(windows) { "Windows" } else { "macOS" }),
                                    Err(e) => format!("Arrêt annulé. {e}"),
                                };
                                lock(&s).state = StopState::Done(m);
                            });
                        }
                        close |= ui.button("Fermer").clicked();
                    });
                }
                StopState::Done(t) => {
                    ui.label(t);
                    buttons(ui, |ui| close |= ui.button("Fermer").clicked());
                }
            }
            if let Some(n) = next {
                g.state = n;
            }
        });
        if close || (m && !busy) {
            self.stop = None;
        }
    }

    fn removal_dialog(&mut self, ctx: &Context) {
        let Some(r) = self.removal.clone() else { return };
        let list = lock(&self.shelf).list.clone();
        let mut close = false;
        let mut start = false;
        let mut g = lock(&r);
        let busy = matches!(g.step, Step::Running | Step::Scanning | Step::Cleaning);
        let outside = modal("desinstallation", ctx, |ui| {
            let p = pal(ui);
            ui.label(RichText::new(&g.prog.name).font(semi(18.0)));
            let g = &mut *g;
            let mut next = None;
            match &mut g.step {
                Step::Ask => {
                    if g.prog.is_store() {
                        ui.label("Le magasin retire l'application et ses données.");
                    } else {
                        choice(ui, &mut g.deep, false, "Désinstaller", "Lance le désinstalleur officiel du logiciel.");
                        if !g.prog.is_self() {
                            choice(
                                ui,
                                &mut g.deep,
                                true,
                                "Désinstaller en profondeur",
                                if cfg!(windows) {
                                    "Puis cherche ses dossiers, données, raccourcis et entrées du registre. Tu vois la liste avant toute suppression."
                                } else {
                                    "Puis cherche ses dossiers, données et agents de démarrage. Tu vois la liste avant toute suppression."
                                },
                            );
                        }
                    }
                    buttons(ui, |ui| {
                        start |= danger(ui, if g.deep { "Désinstaller en profondeur" } else { "Désinstaller" });
                        close |= ui.button("Annuler").clicked();
                    });
                }
                Step::Running => {
                    ui.label("Désinstallation en cours. Si une fenêtre du logiciel s'est ouverte, suis ses étapes.");
                }
                Step::Stuck(m) => {
                    ui.label(m.as_str());
                    let scan_only = !g.prog.is_store() && !g.prog.is_self();
                    buttons(ui, |ui| {
                        if ui.button("Vérifier à nouveau").clicked() && !inst::still_there(&g.prog) {
                            next = Some(if g.deep { Step::Scanning } else { Step::Done(format!("{} est désinstallé.", g.prog.name), None) });
                        }
                        if scan_only && ui.button("Nettoyer sans le désinstalleur").on_hover_text("Utile quand le désinstalleur est cassé ou absent").clicked() {
                            next = Some(Step::Scanning);
                        }
                        close |= ui.button("Fermer").clicked();
                    });
                }
                Step::Scanning => {
                    ui.label(if cfg!(windows) { "Recherche des dossiers, raccourcis et entrées du registre restants" } else { "Recherche des dossiers, préférences et agents de démarrage restants" });
                }
                Step::Pick(items) => {
                    let n = items.iter().filter(|i| i.1).count();
                    let sum: u64 = items.iter().filter(|i| i.1).map(|i| i.0.size).sum();
                    ui.label(format!("{} éléments trouvés. Décoche ce que tu veux garder.", items.len()));
                    ui.add_space(4.0);
                    ScrollArea::vertical().max_height(300.0).auto_shrink([false, true]).show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 6.0;
                        for (name, group) in [("Dossiers et fichiers", [Kind::Dir, Kind::File]), (if cfg!(windows) { "Registre" } else { "Préférences et agents" }, [Kind::Key, Kind::Value])] {
                            if !items.iter().any(|i| group.contains(&i.0.kind)) {
                                continue;
                            }
                            ui.label(RichText::new(name).font(semi(13.5)));
                            for (i, on) in items.iter_mut().filter(|i| group.contains(&i.0.kind)) {
                                pick_row(ui, i, on);
                            }
                        }
                    });
                    ui.add_space(4.0);
                    ui.checkbox(&mut g.bin, "Mettre les fichiers à la Corbeille, pour pouvoir revenir en arrière");
                    if !g.bin {
                        ui.label(RichText::new("Les fichiers seront effacés définitivement.").color(p.warn));
                    }
                    ui.label(RichText::new(if cfg!(windows) { "Le registre est sauvegardé avant d'être modifié. Le logiciel est arrêté s'il tourne encore." } else { "Les préférences et agents sont sauvegardés avant d'être modifiés. Le logiciel est arrêté s'il tourne encore." }).color(p.dim).size(13.0));
                    let (bin, chosen): (bool, Vec<Item>) = (g.bin, items.iter().filter(|i| i.1).map(|i| i.0.clone()).collect());
                    buttons(ui, |ui| {
                        ui.add_enabled_ui(n > 0, |ui| {
                            let t = if sum > 0 { format!("Supprimer {n} éléments, {}", size(sum)) } else { format!("Supprimer {n} éléments") };
                            if danger(ui, &t) {
                                next = Some(Step::Cleaning);
                                let (r, prog) = (r.clone(), g.prog.clone());
                                let shelf = self.shelf.clone();
                                background(ctx, move || {
                                    let step = match inst::clean(&prog, &chosen, bin) {
                                        Err(e) => Step::Done(e, None),
                                        Ok(c) => {
                                            let mut t = format!("{} libérés.", size(c.freed));
                                            if c.freed > 0 && bin {
                                                t = format!("{} mis à la Corbeille. Vide-la pour récupérer la place.", size(c.freed));
                                            } else if c.freed == 0 {
                                                t = "Nettoyage terminé.".into();
                                            }
                                            if !c.failed.is_empty() {
                                                t += &format!("\n\n{} éléments n'ont pas pu être supprimés, sans doute encore utilisés :\n{}", c.failed.len(), c.failed.join("\n"));
                                            }
                                            Step::Done(t, c.backup)
                                        }
                                    };
                                    lock(&shelf).loaded = false;
                                    lock(&r).step = step;
                                });
                            }
                        });
                        close |= ui.button("Tout garder").clicked();
                    });
                }
                Step::Cleaning => {
                    ui.label("Nettoyage en cours");
                }
                Step::Done(t, backup) => {
                    ui.label(t.as_str());
                    if let Some(b) = backup
                        && ui.link(if cfg!(windows) { "Voir la sauvegarde du registre" } else { "Voir la sauvegarde" }).clicked()
                    {
                        show_in_explorer(b);
                    }
                    buttons(ui, |ui| {
                        close |= ui.button("Fermer").clicked();
                        if !g.deep && !g.prog.is_store() && !g.prog.is_self() && ui.button("Chercher les restes").clicked() {
                            g.deep = true;
                            next = Some(Step::Scanning);
                        }
                    });
                }
            }
            if let Some(n) = next {
                if matches!(n, Step::Scanning) {
                    let (r, prog, list) = (r.clone(), g.prog.clone(), list.clone());
                    background(ctx, move || {
                        let s = scan(&prog, &list);
                        lock(&r).step = s;
                    });
                }
                g.step = n;
            }
        });
        drop(g);
        if start {
            self.run_uninstall(ctx, &r, list);
        }
        if close || (outside && !busy) {
            self.removal = None;
        }
    }
}

fn scan(prog: &Prog, list: &[Prog]) -> Step {
    let items = inst::leftovers(prog, list);
    if items.is_empty() {
        return Step::Done("Il ne reste rien de ce logiciel.".into(), None);
    }
    Step::Pick(items.into_iter().map(|i| { let on = i.sure; (i, on) }).collect())
}

fn pick_row(ui: &mut Ui, i: &Item, on: &mut bool) {
    let p = pal(ui);
    ui.horizontal(|ui| {
        ui.checkbox(on, "");
        let w = ui.available_width();
        let (r, resp) = ui.allocate_exact_size(vec2(w, if i.sure { 20.0 } else { 38.0 }), Sense::click());
        if resp.clicked() {
            *on = !*on;
        }
        let right = if i.size > 0 {
            ui.painter().text(r.right_top() + vec2(0.0, 10.0), Align2::RIGHT_CENTER, size(i.size), reg(13.0), p.dim).left()
        } else {
            r.right()
        };
        let shown = i.path.clone();
        #[cfg(debug_assertions)]
        let shown = crate::essai::anonymous(&shown);
        clipped(ui, r.left_top() + vec2(0.0, 10.0), right - r.left() - 12.0, &shown.replace('|', " : "), reg(13.0), p.text);
        if !i.sure {
            clipped(ui, r.left_top() + vec2(0.0, 28.0), r.width(), "Peut servir à un autre logiciel du même nom", reg(12.5), p.warn);
        }
        resp.on_hover_text(&i.path);
    });
}

fn process_list(ui: &mut Ui, t: &[Target]) {
    let v = procs::describe(t);
    ScrollArea::vertical().max_height(180.0).auto_shrink([false, true]).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 3.0;
        for (n, k) in v {
            ui.label(if k > 1 { format!("{n}  × {k}") } else { n });
        }
    });
}

/// Rend vrai si l'utilisateur a cliqué dehors ou appuyé sur Échap.
pub fn modal(id: &str, ctx: &Context, add: impl FnOnce(&mut Ui)) -> bool {
    let dark = ctx.global_style().visuals.dark_mode;
    let p = if dark { DARK } else { LIGHT };
    let f = Frame::new().fill(p.card).corner_radius(12).inner_margin(22).stroke(Stroke::new(1.0, p.line));
    Modal::new(Id::unique(id))
        .frame(f)
        .show(ctx, |ui| {
            ui.set_width(520.0);
            ui.spacing_mut().item_spacing.y = 10.0;
            add(ui);
        })
        .should_close()
}

pub fn buttons(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    ui.add_space(8.0);
    ui.horizontal(add);
}

pub fn danger(ui: &mut Ui, t: &str) -> bool {
    let p = pal(ui);
    ui.add(Button::new(RichText::new(t).color(p.bg)).fill(p.bad)).clicked()
}

fn choice(ui: &mut Ui, v: &mut bool, me: bool, name: &str, what: &str) {
    let p = pal(ui);
    let on = *v == me;
    let f = Frame::new().fill(if on { p.track } else { p.card }).corner_radius(8).inner_margin(12).stroke(Stroke::new(if on { 1.5 } else { 1.0 }, if on { p.brand } else { p.line }));
    let r = f.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 3.0;
        ui.add(Label::new(RichText::new(name).font(semi(14.5))).selectable(false));
        ui.add(Label::new(RichText::new(what).color(p.dim)).selectable(false));
    });
    let resp = ui.interact(r.response.rect, ui.scope_id().with(name), Sense::click());
    resp.widget_info(|| WidgetInfo::selected(Role::RadioButton, true, on, name));
    if resp.clicked() {
        *v = me;
    }
}
