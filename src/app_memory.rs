//! Onglet « Mémoire » : ce qui l'occupe, et ce qu'on peut éteindre ou retirer du démarrage.

use super::installed_page::{background, buttons, danger, lock, modal};
use super::*;
use crate::memory::{self as m, Entry, Off, Probe, Share, VmAct};

#[derive(Default)]
struct State {
    probe: Option<Probe>,
    share: Option<Share>,
    off: Vec<Off>,
    startup: Option<Vec<Entry>>,
    /// Entrée du démarrage en cours de modification.
    changing: Option<String>,
}

#[derive(Default)]
pub struct Ram {
    state: Arc<Mutex<State>>,
    reading: Arc<AtomicBool>,
    listing: Arc<AtomicBool>,
    read: Option<Instant>,
    ask: Option<Arc<Mutex<Ask>>>,
}

impl Ram {
    /// Un logiciel a pu s'inscrire au démarrage depuis la dernière visite.
    pub fn reopen(&mut self) {
        let mut g = lock(&self.state);
        if g.changing.is_none() {
            g.startup = None;
        }
    }
}

#[derive(Clone, PartialEq)]
enum What {
    Vm(String, u64),
    Wsl(u64),
    Start(String),
    Auto(String),
}

struct Ask {
    what: What,
    never: bool,
    step: Step,
}
enum Step {
    Ask,
    Working,
    Done(String),
}

impl App {
    fn refresh_memory(&mut self, ctx: &Context) {
        let due = self.ram.read.is_none_or(|t| t.elapsed() > Duration::from_secs(2));
        if due && !self.ram.reading.swap(true, Ordering::AcqRel) {
            self.ram.read = Some(Instant::now());
            let (s, busy) = (self.ram.state.clone(), self.ram.reading.clone());
            background(ctx, move || {
                let mut probe = lock(&s).probe.take().unwrap_or_else(Probe::new);
                let share = probe.read();
                let off = m::turned_off();
                let mut g = lock(&s);
                g.probe = Some(probe);
                g.share = Some(share);
                g.off = off;
                busy.store(false, Ordering::Release);
            });
        }
        if lock(&self.ram.state).startup.is_none() && !self.ram.listing.swap(true, Ordering::AcqRel) {
            let (s, busy) = (self.ram.state.clone(), self.ram.listing.clone());
            background(ctx, move || {
                let v = m::startup();
                lock(&s).startup = Some(v);
                busy.store(false, Ordering::Release);
            });
        }
    }

    pub fn memory_page(&mut self, ui: &mut Ui, s: &Snapshot) {
        self.refresh_memory(ui.ctx());
        let (share, off, startup, changing) = {
            let g = lock(&self.ram.state);
            (g.share.clone(), g.off.clone(), g.startup.clone(), g.changing.clone())
        };
        let Some(share) = share else {
            title(ui, "Mémoire", "Première mesure");
            return;
        };
        title(ui, "Mémoire", &format!("{} utilisés sur {}, {} disponibles", gib(share.used), gib(share.total), gib(share.total - share.used)));
        breakdown(ui, &share);
        ui.add_space(4.0);
        self.machines(ui, &share, &off);

        let mut act = None;
        card(ui, |ui| {
            ui.label(RichText::new("Les logiciels qui en prennent le plus").font(semi(15.0)));
            ui.label(RichText::new("Clic droit pour fermer ou arrêter un logiciel.").color(pal(ui).dim).size(13.0));
            let mut v: Vec<&Soft> = s.apps.iter().filter(|a| !crate::procs::is_vital(&a.key)).collect();
            v.sort_by_key(|a| std::cmp::Reverse(a.ram));
            for a in v.iter().take(6) {
                act = soft_row(ui, &mut self.icons, a, &mem(a.ram), a.ram as f32 / share.total.max(1) as f32, pal(ui).ram, 9).or(act.take());
            }
        });
        if let Some(a) = act {
            self.act(ui.ctx(), a);
        }
        ui.add_space(4.0);
        self.startup_card(ui, s, startup, changing);
        ui.add_space(8.0);
    }

    fn ask_memory(&mut self, what: What) {
        self.ram.ask = Some(Arc::new(Mutex::new(Ask { what, never: false, step: Step::Ask })));
    }

    fn machines(&mut self, ui: &mut Ui, share: &Share, off: &[Off]) {
        let stopped: Vec<&Off> = off.iter().filter(|o| !share.vms.iter().any(|v| v.0 == o.name)).collect();
        if share.vms.is_empty() && share.wsl.is_none() && stopped.is_empty() {
            return;
        }
        let mut ask = None;
        card(ui, |ui| {
            ui.label(RichText::new("Machines virtuelles").font(semi(15.0)));
            for (name, ram) in &share.vms {
                let never = off.iter().any(|o| o.name == *name && o.never);
                let detail = if never { if cfg!(windows) { "Allumée, ne démarre plus avec Windows" } else { "Allumée, ne démarre plus à l'ouverture de session" } } else { "Allumée" };
                machine_row(ui, name, detail, &mem(*ram), |ui| {
                    if danger(ui, "Éteindre") {
                        ask = Some(What::Vm(name.clone(), *ram));
                    }
                    if never && ui.button("Remettre au démarrage").clicked() {
                        ask = Some(What::Auto(name.clone()));
                    }
                });
            }
            if let Some(ram) = share.wsl {
                machine_row(ui, "WSL", "Linux dans Windows, utilisé aussi par Docker Desktop", &mem(ram), |ui| {
                    if danger(ui, "Arrêter") {
                        ask = Some(What::Wsl(ram));
                    }
                });
            }
            for o in stopped {
                let detail = if o.never { if cfg!(windows) { "Éteinte, ne démarre plus avec Windows" } else { "Éteinte, ne démarre plus à l'ouverture de session" } } else { "Éteinte" };
                machine_row(ui, &o.name, detail, "", |ui| {
                    if ui.button("Rallumer").clicked() {
                        ask = Some(What::Start(o.name.clone()));
                    }
                    if o.never && ui.button("Remettre au démarrage").clicked() {
                        ask = Some(What::Auto(o.name.clone()));
                    }
                });
            }
        });
        ui.add_space(4.0);
        if let Some(w) = ask {
            self.ask_memory(w);
        }
    }

    fn startup_card(&mut self, ui: &mut Ui, s: &Snapshot, list: Option<Vec<Entry>>, changing: Option<String>) {
        let mut change = None;
        card(ui, |ui| {
            let p = pal(ui);
            ui.label(RichText::new(if cfg!(windows) { "Au démarrage de Windows" } else { "À l'ouverture de session" }).font(semi(15.0)));
            let Some(list) = &list else {
                ui.label(RichText::new("Lecture de la liste").color(p.dim));
                return;
            };
            let n = list.iter().filter(|e| e.on).count();
            let t = match n {
                0 => "Aucun logiciel ne s'ouvre tout seul.".to_owned(),
                1 => "Un logiciel s'ouvre tout seul.".to_owned(),
                n => format!("{n} logiciels s'ouvrent tout seuls."),
            };
            ui.label(RichText::new(format!("{t} En désactiver un ne le ferme pas et ne le désinstalle pas.")).color(p.dim).size(13.0));
            ui.spacing_mut().item_spacing.y = 0.0;
            for e in list {
                let key = e.key();
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::hover());
                let i = Rect::from_center_size(pos2(r.left() + 8.0, r.center().y), vec2(16.0, 16.0));
                paint_icon(ui, &mut self.icons, &key, e.exe.as_ref(), i);
                let ram = e.ram(&s.apps);
                let mut detail = match &e.exe {
                    _ if ram > 0 => format!("{} en ce moment", mem(ram)),
                    Some(_) => "Fermé en ce moment".into(),
                    // Un script, ou un programme disparu : rien à mesurer.
                    None => "Mémoire inconnue".into(),
                };
                if e.locked {
                    detail += ", réglage protégé";
                } else if e.admin {
                    detail += if cfg!(windows) { ", Windows demandera une autorisation" } else { ", macOS demandera ton autorisation" };
                }
                let width = r.width() - 90.0;
                clipped(ui, pos2(r.left() + 28.0, r.center().y - 8.0), width, &e.name, reg(14.0), if e.on { p.text } else { p.dim });
                clipped(ui, pos2(r.left() + 28.0, r.center().y + 9.0), width, &detail, reg(12.5), p.dim);
                let at = Rect::from_center_size(pos2(r.right() - 20.0, r.center().y), vec2(38.0, 22.0));
                let enabled = !e.locked && changing.is_none();
                let on = if changing.as_ref() == Some(&key) { !e.on } else { e.on };
                if switch(ui, at, &key, on, enabled, &e.name) {
                    change = Some(e.clone());
                }
            }
        });
        let Some(e) = change else { return };
        lock(&self.ram.state).changing = Some(e.key());
        let (state, toast) = (self.ram.state.clone(), self.toast.clone());
        background(ui.ctx(), move || {
            let on = !e.on;
            let r = m::set_startup(&e, on);
            let mut g = lock(&state);
            g.changing = None;
            let text = match r {
                Ok(()) => {
                    // La ligne reste à sa place sous la souris.
                    if let Some(x) = g.startup.iter_mut().flatten().find(|x| x.key() == e.key()) {
                        x.on = on;
                    }
                    format!("{} {}", e.name, if on { if cfg!(windows) { "s'ouvrira avec Windows." } else { "s'ouvrira à l'ouverture de session." } } else if cfg!(windows) { "ne s'ouvrira plus avec Windows." } else { "ne s'ouvrira plus à l'ouverture de session." })
                }
                Err(m) => m,
            };
            drop(g);
            *lock(&toast) = Some((text, Instant::now()));
        });
    }

    pub fn memory_dialog(&mut self, ctx: &Context) {
        let Some(a) = self.ram.ask.clone() else { return };
        let mut g = lock(&a);
        let g = &mut *g;
        let (mut close, mut go) = (false, false);
        let outside = modal("machine", ctx, |ui| {
            let p = pal(ui);
            let head = match &g.what {
                What::Vm(n, _) => format!("Éteindre {n}"),
                What::Wsl(_) => "Arrêter WSL".into(),
                What::Start(n) => format!("Rallumer {n}"),
                What::Auto(n) => format!("Remettre {n} au démarrage"),
            };
            ui.label(RichText::new(&head).font(semi(18.0)));
            match &g.step {
                Step::Ask => {
                    match &g.what {
                        What::Vm(_, ram) => {
                            ui.label(format!("Cette machine virtuelle occupe {}. Elle s'éteint proprement, sans perdre ses fichiers.", mem(*ram)));
                            ui.label(RichText::new("Les services qui tournent dedans ne répondront plus tant qu'elle est éteinte.").color(p.warn));
                            ui.checkbox(&mut g.never, "Ne plus la démarrer avec Windows");
                        }
                        What::Wsl(ram) => {
                            ui.label(format!("WSL occupe {}. Il redémarre tout seul dès qu'un programme en a besoin.", mem(*ram)));
                            ui.label(RichText::new("Les programmes Linux ouverts et les conteneurs Docker s'arrêtent tout de suite. Enregistre ton travail avant.").color(p.warn));
                        }
                        What::Start(_) => {
                            ui.label("Elle reprendra la mémoire dont elle a besoin.");
                        }
                        What::Auto(_) => {
                            ui.label("Elle s'allumera à chaque démarrage du PC et prendra sa mémoire dès l'ouverture de Windows.");
                        }
                    }
                    if !matches!(g.what, What::Wsl(_)) {
                        ui.label(RichText::new("Windows va demander ton autorisation.").color(p.dim).size(13.0));
                    }
                    buttons(ui, |ui| {
                        go = match &g.what {
                            What::Vm(..) => danger(ui, "Éteindre"),
                            What::Wsl(_) => danger(ui, "Arrêter"),
                            What::Start(_) => ui.button("Rallumer").clicked(),
                            What::Auto(_) => ui.button("Remettre au démarrage").clicked(),
                        };
                        close |= ui.button("Annuler").clicked();
                    });
                }
                Step::Working => {
                    ui.label(if matches!(g.what, What::Vm(..)) { "Extinction en cours. Cela peut prendre une minute ou deux." } else { "En cours" });
                }
                Step::Done(t) => {
                    ui.label(t);
                    buttons(ui, |ui| close |= ui.button("Fermer").clicked());
                }
            }
        });
        if go {
            g.step = Step::Working;
            let (a, what, never, state) = (a.clone(), g.what.clone(), g.never, self.ram.state.clone());
            background(ctx, move || {
                let t = run(&what, never);
                lock(&state).off = m::turned_off();
                lock(&a).step = Step::Done(t);
            });
        }
        if close || (outside && !matches!(g.step, Step::Working)) {
            self.ram.ask = None;
        }
    }
}

fn run(what: &What, never: bool) -> String {
    let before = m::used();
    let r = match what {
        What::Vm(n, _) => m::vm(n, VmAct::Stop(never)),
        What::Wsl(_) => m::stop_wsl(),
        What::Start(n) => m::vm(n, VmAct::Start),
        What::Auto(n) => m::vm(n, VmAct::Auto),
    };
    if let Err(e) = r {
        return e;
    }
    match what {
        What::Start(n) => format!("{n} est allumée."),
        What::Auto(n) => format!("{n} démarrera de nouveau avec Windows."),
        _ => {
            // Windows rend la mémoire peu après l'arrêt.
            std::thread::sleep(Duration::from_millis(2500));
            let name = if let What::Vm(n, _) = what { format!("{n} est éteinte") } else { "WSL est arrêté".into() };
            let end = if never { " et ne démarrera plus avec Windows" } else { "" };
            format!("{name}{end}.\nMémoire utilisée : {} avant, {} maintenant.", gib(before), gib(m::used()))
        }
    }
}

fn breakdown(ui: &mut Ui, s: &Share) {
    card(ui, |ui| {
        let p = pal(ui);
        let parts = [
            ("Logiciels et services", s.apps, p.ram, "Ce que chaque programme garde pour lui seul"),
            ("Machines virtuelles", s.virtual_(), p.gpu, "Un autre système qui tourne dans Windows"),
            ("Mémoire compressée", s.compressed, p.cpu, if cfg!(windows) { "Données que Windows a tassées faute de place. Redémarrer le PC la vide." } else { "Données que macOS a compressées faute de place." }),
            (if cfg!(windows) { "Noyau de Windows" } else { "Noyau de macOS" }, s.kernel, p.disk, "Le cœur du système et son cache"),
            ("Partagé et pilotes", s.rest(), p.dim, if cfg!(windows) { "Fichiers communs à plusieurs logiciels, pilotes, cartes graphiques. Windows ne donne pas le détail." } else { "Fichiers communs à plusieurs logiciels, pilotes, cartes graphiques. macOS ne donne pas le détail." }),
        ];
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 18.0), Sense::hover());
        ui.painter().rect_filled(r, 4, p.track);
        let total = s.total.max(1) as f32;
        let mut x = r.left();
        for (_, v, c, _) in &parts {
            let w = (r.width() * *v as f32 / total).min(r.right() - x);
            if w >= 2.0 {
                ui.painter().rect_filled(Rect::from_min_size(pos2(x, r.top()), vec2(w - 1.0, r.height())), 2, *c);
            }
            x += w;
        }
        ui.add_space(4.0);
        ui.spacing_mut().item_spacing.y = 2.0;
        for (name, v, c, what) in parts {
            // Pas de ligne vide pour ce qui n'existe pas sur ce PC.
            if v < 1 << 20 {
                continue;
            }
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::hover());
            ui.painter().rect_filled(Rect::from_center_size(pos2(r.left() + 5.0, r.center().y), vec2(10.0, 10.0)), 3, c);
            clipped(ui, pos2(r.left() + 20.0, r.center().y), 170.0, name, reg(14.0), p.text);
            clipped(ui, pos2(r.left() + 200.0, r.center().y), r.width() - 290.0, what, reg(13.0), p.dim);
            ui.painter().text(r.right_center(), Align2::RIGHT_CENTER, mem(v), semi(14.0), p.text);
        }
    });
}

fn machine_row(ui: &mut Ui, name: &str, detail: &str, ram: &str, add: impl FnOnce(&mut Ui)) {
    let p = pal(ui);
    ui.horizontal(|ui| {
        ui.set_min_height(40.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            add(ui);
            if !ram.is_empty() {
                ui.label(RichText::new(ram).font(semi(15.0)));
            }
            let r = ui.available_rect_before_wrap();
            clipped(ui, pos2(r.left(), r.center().y - 9.0), r.width(), name, reg(14.0), p.text);
            clipped(ui, pos2(r.left(), r.center().y + 9.0), r.width(), detail, reg(12.5), p.dim);
        });
    });
}

fn switch(ui: &mut Ui, r: Rect, key: &str, on: bool, enabled: bool, name: &str) -> bool {
    let p = pal(ui);
    let resp = ui.interact(r.expand(4.0), Id::unique(("demarrage", key)), if enabled { Sense::click() } else { Sense::hover() });
    resp.widget_info(|| WidgetInfo::selected(Role::Switch, enabled, on, name));
    let k = ui.ctx().animate_bool_with_time(resp.id, on, 0.12);
    let fill = p.dim.gamma_multiply(0.55).lerp_to_gamma(p.brand, k);
    ui.painter().rect_filled(r, 11, if enabled { fill } else { fill.gamma_multiply(0.45) });
    ui.painter().circle_filled(pos2(lerp(r.left() + 11.0..=r.right() - 11.0, k), r.center().y), 8.0, p.card);
    if resp.has_focus() || (resp.hovered() && enabled) {
        ui.painter().rect_stroke(r.expand(2.0), 13, Stroke::new(1.5, p.brand), StrokeKind::Outside);
    }
    resp.clicked()
}
