//! La fenêtre, la navigation et les pages de mesure.

use std::cmp::Ordering as Ord_;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use eframe::egui::*;

use crate::ai::{self, Budget, Fit, Level, Local, Model, Tool};
use crate::hw::{self, Hw};
use crate::icons::Icons;
use crate::sys::{self, App as Soft, Shared, Snapshot};
use crate::theme::*;

#[path = "app_api.rs"]
mod api_page;
#[path = "app_bench.rs"]
mod bench_page;
#[path = "app_installed.rs"]
mod installed_page;
#[path = "app_memory.rs"]
mod memory_page;
#[path = "app_models.rs"]
mod models_page;
#[path = "app_voice.rs"]
mod voice_page;
#[path = "app_music.rs"]
mod music_page;
#[path = "app_song.rs"]
mod song_page;
#[path = "app_code.rs"]
mod code_page;
#[path = "app_studio.rs"]
mod studio_page;
use installed_page::{Act, By, Removal, Shelf, Stop, soft_menu};
use models_page::{Cache, Hub, Source};

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Live,
    Memory,
    Apps,
    Installed,
    Machine,
    Ai,
    Studio,
    Bench,
    Api,
}

#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Name,
    Cpu,
    Ram,
    Gpu,
    Vram,
    Io,
}

pub struct App {
    shared: Arc<Shared>,
    hw: Arc<OnceLock<Hw>>,
    local: Arc<Mutex<Option<Local>>>,
    scanning: Arc<AtomicBool>,
    scanned: Instant,
    icons: Icons,
    logo: TextureHandle,
    page: Page,
    sort: Sort,
    descending: bool,
    search: String,
    usage: u8,
    ctx_k: f32,
    hide: bool,
    copied: Option<(String, Instant)>,
    // onglet Installer
    shelf: Arc<Mutex<Shelf>>,
    inst_search: String,
    inst_by: By,
    inst_desc: bool,
    removal: Option<Arc<Mutex<Removal>>>,
    stop: Option<Arc<Mutex<Stop>>>,
    toast: Arc<Mutex<Option<(String, Instant)>>>,
    // modèles
    setup: crate::setup::Setup,
    source: Source,
    model_search: String,
    cache: Cache,
    hub: Arc<Mutex<Hub>>,
    hub_query: crate::hf::Query,
    hub_typing: (String, Instant),
    hub_open: Option<String>,
    /// Descendre jusqu'aux modèles à l'ouverture (--page modeles ou huggingface).
    jump: bool,
    desk: studio_page::Desk,
    trial: bench_page::BenchDesk,
    ram: memory_page::Ram,
    /// Accès par API et par MCP.
    door: crate::api::Door,
    api: api_page::ApiDesk,
}

const BTN: f32 = 148.0;

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, page: Option<&str>) -> Self {
        let ctx = cc.egui_ctx.clone();
        install(&ctx);
        let saved = crate::prefs::get("theme");
        ctx.set_theme(match saved.as_str() {
            "clair" => ThemePreference::Light,
            "sombre" => ThemePreference::Dark,
            _ => ThemePreference::System,
        });

        let shared = Arc::new(Shared { snap: Mutex::default(), idle: AtomicBool::new(false) });
        let c = ctx.clone();
        sys::spawn(shared.clone(), move || c.request_repaint());

        let hw = Arc::new(OnceLock::new());
        let (h, c) = (hw.clone(), ctx.clone());
        let _ = std::thread::Builder::new().name("fiche".into()).spawn(move || {
            let _ = h.set(hw::read());
            c.request_repaint();
        });

        let (mut desk, local, setup) = (studio_page::Desk::new(ctx.clone()), Arc::<Mutex<Option<Local>>>::default(), crate::setup::Setup::default());
        if page == Some("code") {
            desk.view = studio_page::View::Code;
        }
        let door = crate::api::Door::new(desk.studio.clone(), hw.clone(), shared.clone(), local.clone(), setup.clone());
        door.apply();
        let trial = bench_page::BenchDesk::new(crate::bench::Bench::open(desk.studio.clone(), hw.clone()));
        let mut app = Self {
            shared,
            hw,
            local,
            scanning: Arc::default(),
            scanned: Instant::now(),
            icons: Icons::new(ctx.clone()),
            logo: ctx.load_texture("logo", crate::logo(), TextureOptions::LINEAR),
            page: match page {
                Some("memoire") => Page::Memory,
                Some("logiciels") => Page::Apps,
                Some("machine") => Page::Machine,
                Some("installer") => Page::Installed,
                Some("cstudio" | "code") => Page::Studio,
                Some("benchmark") => Page::Bench,
                Some("api") => Page::Api,
                Some("ia" | "modeles" | "huggingface") => Page::Ai,
                _ => Page::Live,
            },
            sort: Sort::Ram,
            descending: true,
            search: String::new(),
            usage: 0,
            ctx_k: 8.0,
            hide: true,
            copied: None,
            shelf: Arc::default(),
            inst_search: String::new(),
            inst_by: By::Size,
            inst_desc: true,
            removal: None,
            stop: None,
            toast: Arc::default(),
            setup,
            source: if page == Some("huggingface") { Source::Hugging } else { Source::Ollama },
            model_search: String::new(),
            cache: Cache::default(),
            hub: Arc::default(),
            hub_query: crate::hf::Query { text: String::new(), sort: crate::hf::Sort::Trending, gguf: true, free: false, task: "" },
            hub_typing: (String::new(), Instant::now()),
            hub_open: None,
            jump: matches!(page, Some("modeles" | "huggingface")),
            trial,
            desk,
            ram: Default::default(),
            door,
            api: Default::default(),
        };
        app.scan(&ctx);
        app
    }

    fn scan(&mut self, ctx: &Context) {
        if self.scanning.swap(true, Ordering::AcqRel) {
            return;
        }
        self.scanned = Instant::now();
        let (l, s, c) = (self.local.clone(), self.scanning.clone(), ctx.clone());
        let _ = std::thread::Builder::new().name("ia".into()).spawn(move || {
            let r = ai::scan();
            *l.lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
            s.store(false, Ordering::Release);
            c.request_repaint();
        });
    }

    fn copy(&mut self, ctx: &Context, id: &str, text: String) {
        ctx.copy_text(text);
        self.copied = Some((id.to_owned(), Instant::now()));
        ctx.request_repaint_after(Duration::from_millis(1600));
    }
    fn just_copied(&self, id: &str) -> bool {
        self.copied.as_ref().is_some_and(|(k, t)| k == id && t.elapsed() < Duration::from_millis(1500))
    }

    // ------------------------------------------------------------ navigation

    fn nav(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            ui.add(Image::new(&self.logo).fit_to_exact_size(vec2(32.0, 32.0)));
            ui.label(RichText::new("configmam").font(semi(18.0)));
        });
        ui.add_space(18.0);
        ui.spacing_mut().item_spacing.y = 4.0;
        for (page, name) in [
            (Page::Live, "En direct"),
            (Page::Memory, "Mémoire"),
            (Page::Apps, "Logiciels"),
            (Page::Installed, "Installer"),
            (Page::Machine, "Ma machine"),
            (Page::Ai, "IA en local"),
            (Page::Studio, "CStudio"),
            (Page::Bench, "Benchmark"),
            (Page::Api, "API et agents"),
        ] {
            let on = self.page == page;
            let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 38.0), Sense::click());
            resp.widget_info(|| WidgetInfo::selected(Role::Tab, true, on, name));
            let fill = if on { p.card } else if resp.hovered() { p.track } else { Color32::TRANSPARENT };
            ui.painter().rect_filled(r, 8, fill);
            if resp.has_focus() {
                ui.painter().rect_stroke(r, 8, Stroke::new(1.5, p.brand), StrokeKind::Inside);
            }
            let f = if on { semi(14.5) } else { reg(14.5) };
            ui.painter().text(r.left_center() + vec2(12.0, 0.0), Align2::LEFT_CENTER, name, f, if on { p.brand } else { p.text });
            if resp.clicked() {
                self.page = page;
                if page == Page::Memory {
                    self.ram.reopen();
                }
                if page == Page::Ai && self.scanned.elapsed() > Duration::from_secs(10) {
                    self.scan(ui.ctx());
                }
            }
        }
        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            ui.add_space(6.0);
            let dark = ui.visuals().dark_mode;
            if self.setup.busy() {
                ui.ctx().request_repaint_after(Duration::from_millis(500));
            }
            if ui.button(if dark { "Thème clair" } else { "Thème sombre" }).clicked() {
                ui.ctx().set_theme(if dark { ThemePreference::Light } else { ThemePreference::Dark });
                crate::prefs::set("theme", if dark { "clair" } else { "sombre" });
            }
        });
    }

    // ------------------------------------------------------------ en direct

    fn live(&mut self, ui: &mut Ui, s: &Snapshot) {
        let p = pal(ui);
        title(ui, "En direct", &if s.ready { format!("{} processus et {} threads, relevés en {:.0} ms", s.processes, s.threads, s.sample_ms) } else { "Première mesure".into() });
        let main = s.gpus.first();
        let freq = if s.mhz > 0.0 { format!("{} GHz", format!("{:.2}", s.mhz / 1000.0).replace('.', ",")) } else { "fréquence non exposée".into() };
        columns(ui, 2, 178.0, |ui, i| match i {
            0 => meter(ui, "Processeur", &pct(s.cpu), &freq, &s.hist.cpu, p.cpu),
            _ => meter(
                ui,
                "Mémoire",
                &pct(100.0 * s.ram_used as f32 / s.ram_total.max(1) as f32),
                &format!("{} sur {}", gib(s.ram_used), gib(s.ram_total)),
                &s.hist.ram,
                p.ram,
            ),
        });
        ui.add_space(4.0);
        columns(ui, 2, 178.0, |ui, i| match i {
            0 => match main {
                Some(g) => {
                    let mut d = if cfg!(target_os = "macos") && !g.is_discrete() {
                        format!("{} utilisés, mémoire partagée avec le processeur", mem(g.used))
                    } else {
                        format!("{} sur {} de VRAM", mem(g.used), gib(g.dedicated))
                    };
                    if g.is_nvidia() {
                        if let Some(t) = s.nv.temp {
                            d += &format!(", {t} °C");
                        }
                        if let Some(w) = s.nv.watts {
                            d += &format!(", {w:.0} W");
                        }
                    }
                    let h = s.hist.gpus.first().map_or(&[][..], |v| v);
                    meter(ui, "Carte graphique", &pct(g.load), &d, h, p.gpu);
                }
                None => meter(ui, "Carte graphique", "Aucune", "", &[], p.gpu),
            },
            _ => meter(
                ui,
                "Disque",
                &pct(s.disk_active),
                &format!("lecture {}, écriture {}", rate(s.disk_read), rate(s.disk_write)),
                &s.hist.disk,
                p.disk,
            ),
        });
        ui.add_space(4.0);

        // cœurs, carte secondaire, réseau
        columns(ui, 2, 86.0, |ui, i| {
            if i == 0 {
                ui.label(RichText::new("Charge par cœur logique").color(p.dim).size(13.0));
                let r = ui.available_rect_before_wrap();
                let n = s.cores.len().max(1);
                let gap = if n > 24 { 2.0 } else { 6.0 };
                let w = (r.width() - gap * (n as f32 - 1.0)) / n as f32;
                for (k, v) in s.cores.iter().enumerate() {
                    let c = Rect::from_min_size(r.min + vec2(k as f32 * (w + gap), 2.0), vec2(w, r.height() - 2.0));
                    ui.painter().rect_filled(c, 3, p.track);
                    let mut f = c;
                    f.set_top(c.bottom() - (c.height() * v / 100.0).max(1.0));
                    ui.painter().rect_filled(f, 3, p.cpu);
                }
            } else {
                let row = |ui: &mut Ui, k: &str, v: String| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(k).color(p.dim).size(13.0));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.label(v));
                    });
                };
                ui.spacing_mut().item_spacing.y = 5.0;
                row(ui, "Réseau", format!("reçu {}, envoyé {}", rate(s.net_down), rate(s.net_up)));
                match s.gpus.get(1) {
                    Some(g) => row(ui, &g.name, pct(g.load)),
                    None => row(ui, if cfg!(windows) { "Mémoire engagée" } else { "Mémoire et échange" }, format!("{} sur {}", gib(s.commit_used), gib(s.commit_total))),
                }
            }
        });
        ui.add_space(4.0);

        // qui consomme quoi
        let top = |f: fn(&Soft) -> f64| {
            let mut v: Vec<&Soft> = s.apps.iter().filter(|a| f(a) > 0.0).collect();
            v.sort_by(|a, b| f(b).partial_cmp(&f(a)).unwrap_or(Ord_::Equal));
            v.truncate(6);
            v
        };
        let vram = s.apps.iter().any(|a| a.vram > 0);
        let gpu_key: fn(&Soft) -> f64 =
            if vram {
                |a| if a.gpu >= 0.05 || a.vram > 16 << 20 { a.gpu as f64 * 1e12 + a.vram as f64 } else { 0.0 }
            } else {
                |a| a.gpu as f64
            };
        let lists = [top(|a| a.cpu as f64), top(|a| a.ram as f64), top(gpu_key)];
        let total = s.ram_total.max(1) as f32;
        let icons = &mut self.icons;
        let mut act = None;
        columns(ui, 3, 268.0, |ui, i| {
            let (name, color) = [("Processeur utilisé par", p.cpu), ("Mémoire utilisée par", p.ram), ("Carte graphique utilisée par", p.gpu)][i];
            ui.label(RichText::new(name).font(semi(14.0)));
            ui.add_space(2.0);
            if lists[i].is_empty() {
                ui.label(RichText::new("Aucun logiciel en ce moment").color(p.dim));
            }
            for a in &lists[i] {
                let (v, frac) = match i {
                    0 => (pct(a.cpu), a.cpu / 100.0),
                    1 => (mem(a.ram), a.ram as f32 / total),
                    _ if a.vram > 0 => (format!("{}, {}", pct(a.gpu), mem(a.vram)), a.gpu / 100.0),
                    _ => (pct(a.gpu), a.gpu / 100.0),
                };
                act = soft_row(ui, icons, a, &v, frac, color, i).or(act.take());
            }
        });
        if let Some(a) = act {
            self.act(ui.ctx(), a);
        }
        ui.add_space(8.0);
    }

    // ------------------------------------------------------------ logiciels

    fn apps(&mut self, ui: &mut Ui, s: &Snapshot) {
        let p = pal(ui);
        ui.horizontal(|ui| {
            title(ui, "Logiciels", "Clic droit sur un logiciel pour l'arrêter avec toutes ses tâches de fond.");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                search_box(ui, &mut self.search, "Rechercher un logiciel");
            });
        });
        let q = self.search.trim().to_lowercase();
        let mut v: Vec<&Soft> =
            s.apps.iter().filter(|a| q.is_empty() || a.name.to_lowercase().contains(&q) || a.key.contains(&q)).collect();
        let (sort, desc) = (self.sort, self.descending);
        v.sort_by(|a, b| {
            let k = |x: &Soft| match sort {
                Sort::Cpu => x.cpu as f64,
                Sort::Ram => x.ram as f64,
                Sort::Gpu => x.gpu as f64,
                Sort::Vram => x.vram as f64,
                Sort::Io => x.io,
                Sort::Name => 0.0,
            };
            let o = if sort == Sort::Name {
                b.name.to_lowercase().cmp(&a.name.to_lowercase())
            } else {
                k(a).partial_cmp(&k(b)).unwrap_or(Ord_::Equal)
            };
            // à égalité, la mémoire départage pour que les lignes ne sautent pas
            let o = if desc { o.reverse() } else { o };
            o.then(b.ram.cmp(&a.ram)).then(a.key.cmp(&b.key))
        });

        const W: [f32; 5] = [88.0, 82.0, 66.0, 78.0, 92.0];
        let sum: f32 = W.iter().sum();
        let cols = [(Sort::Cpu, "Processeur"), (Sort::Ram, "Mémoire"), (Sort::Gpu, "GPU"), (Sort::Vram, "VRAM"), (Sort::Io, "E/S")];
        let max = [
            100.0,
            v.iter().map(|a| a.ram).max().unwrap_or(1).max(1) as f32,
            100.0,
            v.iter().map(|a| a.vram).max().unwrap_or(1).max(1) as f32,
            v.iter().map(|a| a.io).fold(1.0, f64::max) as f32,
        ];

        let mut act = None;
        card(ui, |ui| {
            let width = ui.available_width() - 14.0;
            let (h, _) = ui.allocate_exact_size(vec2(width, 26.0), Sense::hover());
            let mut head = |ui: &mut Ui, r: Rect, key: Sort, name: &str, right: bool| {
                if header(ui, r, name, right, self.sort == key, self.descending) {
                    self.descending = if self.sort == key { !self.descending } else { true };
                    self.sort = key;
                }
            };
            let mut x = h.right() - sum;
            head(ui, Rect::from_min_max(h.min, pos2(x - 40.0, h.bottom())), Sort::Name, "Logiciel", false);
            for (k, (key, name)) in cols.iter().enumerate() {
                head(ui, Rect::from_min_size(pos2(x + 12.0, h.top()), vec2(W[k] - 12.0, h.height())), *key, name, true);
                x += W[k];
            }
            if v.is_empty() {
                ui.label(RichText::new(if s.ready { "Aucun logiciel ne correspond à cette recherche." } else { "Mesure en cours" }).color(p.dim));
            }
            ui.spacing_mut().item_spacing.y = 0.0;
            ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, 34.0, v.len(), |ui, range| {
                for a in &v[range] {
                    let (r, _) = ui.allocate_exact_size(vec2(width, 34.0), Sense::hover());
                    // Identifié par logiciel, pas par ligne : la liste se retrie sous le menu ouvert.
                    let resp = ui.interact(r, Id::unique(("logiciel", &a.key)), Sense::click());
                    if resp.hovered() || resp.context_menu_opened() {
                        ui.painter().rect_filled(r.expand2(vec2(6.0, 0.0)), 6, p.track);
                    }
                    let left = icon(ui, &mut self.icons, a, r.left_center());
                    let x0 = r.right() - sum;
                    let n = clipped(ui, pos2(left, r.center().y), x0 - left - 50.0, &a.name, reg(14.0), p.text);
                    if a.count > 1 {
                        ui.painter().text(pos2(n.right() + 8.0, r.center().y), Align2::LEFT_CENTER, format!("× {}", a.count), reg(12.5), p.dim);
                    }
                    let vals = [
                        (a.cpu, pct(a.cpu), p.cpu),
                        (a.ram as f32, mem(a.ram), p.ram),
                        (a.gpu, pct(a.gpu), p.gpu),
                        (a.vram as f32, mem(a.vram), p.gpu),
                        (a.io as f32, rate(a.io), p.disk),
                    ];
                    let mut x = x0;
                    for (k, (raw, txt, color)) in vals.into_iter().enumerate() {
                        let c = Rect::from_min_max(pos2(x + 12.0, r.top()), pos2(x + W[k], r.bottom()));
                        let zero = raw < if k == 0 || k == 2 { 0.05 } else { 1000.0 };
                        ui.painter().text(c.right_center() - vec2(0.0, 2.0), Align2::RIGHT_CENTER, if zero { "0".into() } else { txt }, reg(13.5), if zero { p.dim } else { p.text });
                        if !zero {
                            let b = Rect::from_min_max(pos2(c.left(), c.bottom() - 6.0), pos2(c.right(), c.bottom() - 3.0));
                            bar(ui.painter(), b, raw / max[k], p.track, color);
                        }
                        x += W[k];
                    }
                    act = soft_menu(&resp, a).or(act.take());
                    if let Some(path) = &a.path {
                        resp.on_hover_text(path.display().to_string());
                    }
                }
            });
        });
        if let Some(a) = act {
            self.act(ui.ctx(), a);
        }
    }

    // ------------------------------------------------------------ machine

    fn machine(&mut self, ui: &mut Ui) {
        let hw = self.hw.clone();
        let Some(h) = hw.get() else {
            title(ui, "Ma machine", "Lecture de la configuration");
            return;
        };
        ui.horizontal(|ui| {
            title(ui, "Ma machine", &h.model);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button(if self.just_copied("fiche") { "Fiche copiée" } else { "Copier la fiche" }).clicked() {
                    self.copy(ui.ctx(), "fiche", report(h));
                }
            });
        });
        for (name, rows) in spec(h) {
            card(ui, |ui| {
                let p = pal(ui);
                ui.label(RichText::new(name).font(semi(15.0)));
                ui.spacing_mut().item_spacing.y = 4.0;
                for (k, v) in rows {
                    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::hover());
                    clipped(ui, r.left_center(), 190.0, &k, reg(14.0), p.dim);
                    clipped(ui, r.left_center() + vec2(200.0, 0.0), r.width() - 200.0, &v, reg(14.0), p.text);
                }
                if name == "Stockage" {
                    for v in &h.volumes {
                        let used = v.size.saturating_sub(v.free);
                        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover());
                        clipped(ui, r.left_center(), 190.0, &format!("Volume {}", v.letter), reg(14.0), p.dim);
                        let f = used as f32 / v.size.max(1) as f32;
                        let b = Rect::from_min_size(pos2(r.left() + 200.0, r.center().y - 4.0), vec2((r.width() - 420.0).max(60.0), 8.0));
                        bar(ui.painter(), b, f, p.track, if f > 0.9 { p.bad } else { p.disk });
                        ui.painter().text(r.right_center(), Align2::RIGHT_CENTER, format!("{} libres sur {}", gib(v.free), gib(v.size)), reg(13.5), p.text);
                    }
                }
            });
        }
        ui.add_space(8.0);
    }

    // ------------------------------------------------------------ IA

    fn ai(&mut self, ui: &mut Ui, s: &Snapshot) {
        let p = pal(ui);
        let hw = self.hw.clone();
        let Some(h) = hw.get() else {
            title(ui, "IA en local", "Lecture de la configuration");
            return;
        };
        let b = Budget::new(h, s.ram_total.saturating_sub(s.ram_used));
        title(ui, "IA en local", &verdict_sentence(&b));

        // recommandations
        let picks: Vec<_> = [(ai::CHAT, "Pour discuter"), (ai::CODE, "Pour coder"), (ai::VISION, "Pour lire des images")]
            .into_iter()
            .filter_map(|(u, n)| ai::recommend(u, &b, self.ctx_k).map(|r| (n, r)))
            .collect();
        if !picks.is_empty() {
            columns(ui, picks.len(), 146.0, |ui, i| {
                let (name, (m, f)) = &picks[i];
                ui.spacing_mut().item_spacing.y = 4.0;
                ui.label(RichText::new(*name).color(p.dim).size(13.0));
                ui.label(RichText::new(m.name).font(semi(17.0)));
                ui.label(RichText::new(speed(f)).size(13.0));
                ui.label(RichText::new(place(f)).color(p.dim).size(13.0));
                self.launch(ui, m, "reco");
            });
            ui.add_space(4.0);
        }

        self.list_studio();
        self.tools_card(ui, h, s);
        self.models_card(ui, &b);
        ui.add_space(8.0);
    }
}

impl eframe::App for App {
    #[cfg(debug_assertions)]
    fn raw_input_hook(&mut self, ctx: &Context, raw: &mut RawInput) {
        crate::essai::inject(ctx, raw);
    }

    fn logic(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        let hidden = ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        self.shared.idle.store(hidden, Ordering::Relaxed);
        self.icons.poll(ctx);
        while let Some(f) = self.door.task() {
            f(self);
        }
    }

    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        let p = pal(ui);
        let s = self.shared.get();
        Panel::left("nav")
            .exact_size(196.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::new().fill(p.side).inner_margin(Margin::same(14)))
            .show(ui, |ui| self.nav(ui));
        CentralPanel::default().frame(Frame::new().fill(p.bg).inner_margin(Margin { left: 24, right: 10, top: 18, bottom: 0 })).show(ui, |ui| {
            if matches!(self.page, Page::Apps | Page::Installed | Page::Studio) {
                ui.set_width(ui.available_width() - 14.0);
                match self.page {
                    Page::Apps => self.apps(ui, &s),
                    Page::Installed => self.installed_page(ui),
                    _ => self.studio_page(ui),
                }
                return;
            }
            let id = self.page as u8;
            ScrollArea::vertical().id_salt(id).auto_shrink([false, false]).show(ui, |ui| {
                ui.set_width(ui.available_width() - 6.0);
                match self.page {
                    Page::Live => self.live(ui, &s),
                    Page::Memory => self.memory_page(ui, &s),
                    Page::Machine => self.machine(ui),
                    Page::Bench => self.bench_page(ui),
                    Page::Api => self.api_page(ui),
                    _ => self.ai(ui, &s),
                }
            });
        });
        self.dialogs(ui.ctx());
        #[cfg(debug_assertions)]
        crate::essai::paint(ui.ctx());
    }
}

// ---------------------------------------------------------------- morceaux

fn title(ui: &mut Ui, t: &str, sub: &str) {
    let p = pal(ui);
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.heading(t);
        ui.label(RichText::new(sub).color(p.dim));
        ui.add_space(8.0);
    });
}

fn meter(ui: &mut Ui, name: &str, value: &str, detail: &str, data: &[f32], color: Color32) {
    let p = pal(ui);
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::hover());
    ui.painter().text(r.left_top(), Align2::LEFT_TOP, name, semi(14.0), p.text);
    clipped(ui, pos2(r.left(), r.top() + 32.0), r.width() - 110.0, detail, reg(13.0), p.dim);
    ui.painter().text(r.right_center() - vec2(0.0, 2.0), Align2::RIGHT_CENTER, value, semi(28.0), color);
    let h = ui.available_height();
    chart(ui, h, data, sys::HISTORY, color);
}

fn paint_icon(ui: &Ui, icons: &mut Icons, key: &str, path: Option<&Arc<std::path::PathBuf>>, r: Rect) {
    match icons.get(key, path) {
        Some(t) => {
            ui.painter().image(t.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        }
        None => {
            ui.painter().rect_filled(r, 4, pal(ui).track);
        }
    }
}

/// Dessine l'icône et rend l'abscisse où commence le texte.
fn icon(ui: &Ui, icons: &mut Icons, a: &Soft, left_center: Pos2) -> f32 {
    let r = Rect::from_min_size(left_center - vec2(0.0, 8.0), vec2(16.0, 16.0));
    paint_icon(ui, icons, &a.key, a.path.as_ref(), r);
    r.right() + 10.0
}

/// Titre de colonne cliquable. Rend vrai au clic.
fn header(ui: &mut Ui, r: Rect, name: &str, right: bool, on: bool, descending: bool) -> bool {
    let p = pal(ui);
    let resp = ui.interact(r, ui.scope_id().with(name), Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
    let resp = if name == "E/S" {
        resp.on_hover_text("Tout ce que le logiciel lit et écrit : fichiers, cache et échanges avec d'autres programmes.")
    } else {
        resp
    };
    let arrow = if on { if descending { " ↓" } else { " ↑" } } else { "" };
    let (pos, al) = if right { (r.right_center(), Align2::RIGHT_CENTER) } else { (r.left_center(), Align2::LEFT_CENTER) };
    let c = if on || resp.hovered() || resp.has_focus() { p.brand } else { p.dim };
    ui.painter().text(pos, al, format!("{name}{arrow}"), semi(13.0), c);
    resp.clicked()
}

fn search_box(ui: &mut Ui, text: &mut String, hint: &str) {
    let p = pal(ui);
    ui.add(
        TextEdit::singleline(text)
            .hint_text(RichText::new(hint).color(p.dim))
            .background_color(if p.card == ui.visuals().extreme_bg_color { p.track } else { p.card })
            .desired_width(220.0)
            .margin(Margin::symmetric(10, 7)),
    );
}

fn soft_row(ui: &mut Ui, icons: &mut Icons, a: &Soft, value: &str, frac: f32, color: Color32, list: usize) -> Option<Act> {
    let p = pal(ui);
    ui.spacing_mut().item_spacing.y = 4.0;
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
    let resp = ui.interact(r, Id::unique(("direct", list, &a.key)), Sense::click());
    if resp.hovered() || resp.context_menu_opened() {
        ui.painter().rect_filled(r.expand2(vec2(6.0, 1.0)), 6, p.track);
    }
    let mid = pos2(r.left(), r.top() + 11.0);
    let x = icon(ui, icons, a, mid);
    let v = ui.painter().text(pos2(r.right(), mid.y), Align2::RIGHT_CENTER, value, reg(13.5), p.text);
    clipped(ui, pos2(x, mid.y), v.left() - x - 8.0, &a.name, reg(13.5), p.text);
    bar(ui.painter(), Rect::from_min_max(pos2(r.left(), r.bottom() - 5.0), pos2(r.right(), r.bottom() - 2.0)), frac, if resp.hovered() { p.line } else { p.track }, color);
    soft_menu(&resp, a)
}

fn speed(f: &Fit) -> String {
    if f.disk {
        return "par CStudio".into();
    }
    match f.speed {
        Some(v) if v >= 10.0 => format!("≈ {v:.0} tokens/s"),
        Some(v) => format!("≈ {} tokens/s", format!("{v:.1}").replace('.', ",")),
        None => String::new(),
    }
}

fn place(f: &Fit) -> String {
    if f.disk {
        "réparti jusqu'au SSD".into()
    } else if f.gpu >= 1.0 {
        "sur la carte graphique".into()
    } else if f.gpu > 0.0 {
        format!("{:.0} % GPU, le reste en RAM", f.gpu * 100.0)
    } else {
        "sur le processeur".into()
    }
}

fn verdict_sentence(b: &Budget) -> String {
    if b.vram < 0.5 {
        return format!("Sans carte graphique dédiée, ton processeur peut porter des modèles jusqu'à {} environ.", gb(b.ram));
    }
    format!(
        "Jusqu'à {} tout tient sur la carte graphique, au plus rapide. Jusqu'à {} en partageant avec la RAM.",
        gb(b.vram),
        gb(b.vram + b.ram)
    )
}

type Section = (&'static str, Vec<(String, String)>);

fn spec(h: &Hw) -> Vec<Section> {
    let row = |k: &str, v: String| (k.to_owned(), v);
    let mut cpu = vec![row("Modèle", h.cpu.clone()), row("Cœurs", format!("{} physiques, {} logiques", h.cores, h.threads))];
    cpu.push(row(if cfg!(target_os = "macos") { "Fréquence" } else { "Fréquence de base" }, format!("{} GHz", format!("{:.2}", h.cpu_mhz as f32 / 1000.0).replace('.', ","))));
    if h.l3_kb > 0 {
        cpu.push(row("Cache L3", format!("{} Mo", h.l3_kb / 1024)));
    }

    let mut gpu = Vec::new();
    for g in &h.gpus {
        gpu.push(row(if g.discrete { "Carte dédiée" } else { "Circuit intégré" }, g.name.clone()));
        if g.discrete {
            let from = if g.measured { "" } else { " (valeur indicative)" };
            gpu.push(row("Mémoire vidéo", format!("{}, débit {:.0} Go/s{from}", gib(g.vram), g.bandwidth)));
        }
        let cuda = g.cuda.map_or(String::new(), |(a, b)| format!(", CUDA Compute {a}.{b}"));
        gpu.push(row("Pilote", format!("{}{cuda}", g.driver)));
    }

    let mut ram = vec![row("Total utilisable", gib(h.ram_total)), row("Débit théorique", format!("{:.0} Go/s", h.ram_bandwidth()))];
    for s in &h.sticks {
        let mut v = gib(s.size);
        for x in [s.kind.to_owned(), if s.mts > 0 { format!("{} MT/s", s.mts) } else { String::new() }, s.maker.clone()] {
            if !x.is_empty() {
                v += &format!(", {x}");
            }
        }
        ram.push(row(if s.slot.is_empty() { "Barrette" } else { &s.slot }, v));
    }

    let disks = h
        .disks
        .iter()
        .map(|d| {
            let k = if d.kind.is_empty() { String::new() } else { format!(", {}", d.kind) };
            (d.name.clone(), format!("{:.0} Go{k}", d.size as f64 / 1e9))
        })
        .collect();

    let mut sys = vec![
        row(if cfg!(target_os = "macos") { "macOS" } else { "Windows" }, h.os.clone()),
        row(if cfg!(target_os = "macos") { "Modèle" } else { "Carte mère" }, h.board.clone()),
        row(if cfg!(target_os = "macos") { "Micrologiciel" } else { "BIOS" }, h.bios.clone()),
    ];
    if let Some(b) = &h.battery {
        sys.push(row("Batterie au démarrage", b.clone()));
    }
    vec![("Processeur", cpu), ("Graphismes", gpu), ("Mémoire", ram), ("Stockage", disks), ("Système", sys)]
}

fn report(h: &Hw) -> String {
    let mut t = format!("{}\r\n", h.model);
    for (name, rows) in spec(h) {
        t += &format!("\r\n{name}\r\n");
        for (k, v) in rows {
            t += &format!("  {k} : {v}\r\n");
        }
    }
    for v in &h.volumes {
        t += &format!("  Volume {} : {} libres sur {}\r\n", v.letter, gib(v.free), gib(v.size));
    }
    t
}
