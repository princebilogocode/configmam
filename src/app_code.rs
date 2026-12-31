//! Onglet « Code » de CStudio : CStudio Code dans la fenêtre, avec les mêmes écrans que dans un terminal.

use super::*;
use crate::studio::{docs, online};
use cscode::agent::{Core, Options};
use cscode::conf;
use cscode::editor::{Key as K, Press};
use cscode::style::{Line, Rgb};
use eframe::egui::epaint::text::{FontInsert, FontPriority, InsertFontFamily};
use eframe::egui::{Event, EventFilter, FontData, FontFamily, FontId, Id, Key, Modifiers, OpenUrl, output::IMEOutput};
use std::path::PathBuf;
use std::sync::mpsc::Receiver;

type Spot = (usize, usize);
struct Tab {
    app: cscode::ui::App,
    dir: PathBuf,
    epoch: u64,
    fixed: Vec<Line>,
    live: Vec<Line>,
    cursor: Option<Spot>,
    /// Texte choisi à la souris : début et fin, en ligne et colonne.
    pick: Option<(Spot, Spot)>,
    focus: bool,
}
#[derive(Default)]
pub struct CodeDesk {
    tabs: Vec<Tab>,
    at: usize,
    asked: Option<Receiver<PathBuf>>,
    size: f32,
    trouble: String,
}
impl Drop for CodeDesk {
    fn drop(&mut self) {
        self.tabs.iter().for_each(|t| t.app.end());
    }
}

fn family() -> FontFamily {
    FontFamily::Name("code".into())
}
/// Une police à chasse fixe, et une autre pour les signes qu'elle n'a pas. Chargées à la première ouverture.
fn fonts(ctx: &Context) -> bool {
    let id = Id::unique("polices du code");
    if ctx.fonts(|f| f.families().contains(&family())) {
        return true;
    }
    if ctx.data(|d| d.get_temp::<bool>(id)).is_none() {
        ctx.data_mut(|d| d.insert_temp(id, true));
        let win = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into()) + "\\Fonts\\";
        let sets: [&[&str]; 2] = if cfg!(windows) { [&["CascadiaMono.ttf", "consola.ttf", "cour.ttf"], &["seguisym.ttf"]] } else { [&["/System/Library/Fonts/SFNSMono.ttf", "/System/Library/Fonts/Supplemental/Courier New.ttf"], &["/System/Library/Fonts/Apple Symbols.ttf"]] };
        for (i, set) in sets.iter().enumerate() {
            let hit = set.iter().find_map(|f| std::fs::read(if cfg!(windows) { format!("{win}{f}") } else { (*f).to_owned() }).ok());
            if let Some(b) = hit {
                ctx.add_font(FontInsert { name: format!("code{i}"), data: FontData::from_owned(b), families: vec![InsertFontFamily { family: family(), priority: FontPriority::Lowest }] });
            }
        }
    }
    ctx.request_repaint();
    false
}
fn color(c: Rgb) -> Color32 {
    Color32::from_rgb(c.0, c.1, c.2)
}

/// Les évènements du clavier, traduits pour l'outil.
fn press(key: Key, m: Modifiers) -> Option<Press> {
    let k = match key {
        Key::Enter => K::Enter,
        Key::Tab if m.shift => K::BackTab,
        Key::Tab => K::Tab,
        Key::Escape => K::Esc,
        Key::Backspace => K::Back,
        Key::Delete => K::Del,
        Key::ArrowLeft => K::Left,
        Key::ArrowRight => K::Right,
        Key::ArrowUp => K::Up,
        Key::ArrowDown => K::Down,
        Key::Home => K::Home,
        Key::End => K::End,
        // Une lettre seule arrive comme du texte.
        k if (m.ctrl || m.alt) && !(m.ctrl && m.alt) => {
            let n = k.name();
            let mut c = n.chars();
            K::Char(c.next().filter(|_| c.next().is_none())?.to_ascii_lowercase())
        }
        _ => return None,
    };
    Some(Press { key: k, ctrl: m.ctrl, alt: m.alt, shift: m.shift })
}
fn order(p: (Spot, Spot)) -> (Spot, Spot) {
    if p.0 <= p.1 { p } else { (p.1, p.0) }
}
/// Les caractères d'une ligne avec leur colonne.
fn cells(l: &Line) -> impl Iterator<Item = (usize, char, cscode::style::Style)> + '_ {
    let mut x = 0;
    l.spans.iter().flat_map(|s| s.text.chars().map(move |c| (c, s.style))).map(move |(c, st)| {
        let at = x;
        x += cscode::style::width(c.encode_utf8(&mut [0; 4]));
        (at, c, st)
    })
}
/// Les traits et les blocs sont dessinés : ceux des polices laissent des jours entre les lignes.
fn block(g: &Painter, r: Rect, c: char, col: Color32) -> bool {
    let (m, w, h) = (r.center(), r.width(), r.height());
    let part = |a: f32, b: f32, c: f32, d: f32| {
        g.rect_filled(Rect::from_min_max(pos2(r.left() + w * a, r.top() + h * b), pos2(r.left() + w * c, r.top() + h * d)), 0, col);
    };
    match c {
        '█' => part(0.0, 0.0, 1.0, 1.0),
        '▀' => part(0.0, 0.0, 1.0, 0.5),
        '▄' => part(0.0, 0.5, 1.0, 1.0),
        '▘' => part(0.0, 0.0, 0.5, 0.5),
        '▖' => part(0.0, 0.5, 0.5, 1.0),
        '▟' => {
            part(0.5, 0.0, 1.0, 0.5);
            part(0.0, 0.5, 1.0, 1.0);
        }
        '▜' => {
            part(0.0, 0.0, 1.0, 0.5);
            part(0.5, 0.5, 1.0, 1.0);
        }
        '─' => drop(g.hline(r.x_range(), m.y, Stroke::new(1.0, col))),
        '╌' => drop(g.hline(r.left() + w * 0.2..=r.left() + w * 0.8, m.y, Stroke::new(1.0, col))),
        '│' => drop(g.vline(m.x, r.y_range(), Stroke::new(1.0, col))),
        '┌' | '┐' | '└' | '┘' | '├' | '┤' | '┬' | '┴' | '┼' => {
            let s = Stroke::new(1.0, col);
            if "┌└├┬┴┼".contains(c) {
                g.hline(m.x..=r.right(), m.y, s);
            }
            if "┐┘┤┬┴┼".contains(c) {
                g.hline(r.left()..=m.x, m.y, s);
            }
            if "┌┐├┤┬┼".contains(c) {
                g.vline(m.x, m.y..=r.bottom(), s);
            }
            if "└┘├┤┴┼".contains(c) {
                g.vline(m.x, r.top()..=m.y, s);
            }
        }
        _ => return false,
    }
    true
}

impl Tab {
    fn row(&self, i: usize) -> Option<&Line> {
        self.fixed.get(i).or_else(|| self.live.get(i.checked_sub(self.fixed.len())?))
    }
    fn picked(&self) -> Option<String> {
        let (a, b) = order(self.pick?);
        let l: Vec<String> = (a.0..=b.0).filter_map(|y| {
            let (from, to) = (if y == a.0 { a.1 } else { 0 }, if y == b.0 { b.1 } else { usize::MAX });
            Some(cells(self.row(y)?).filter(|c| (from..to).contains(&c.0)).map(|c| c.1).collect::<String>().trim_end().to_owned())
        }).collect();
        Some(l.join("\n")).filter(|t| !t.trim().is_empty())
    }
    fn draw(&self, g: &Painter, ui: &Ui, i: usize, at: Pos2, cw: f32, h: f32, font: &FontId, right: f32) {
        let Some(l) = self.row(i) else { return };
        let text = color(self.app.theme().text);
        let cell = |x: usize, n: usize| Rect::from_min_size(pos2(at.x + x as f32 * cw, at.y), vec2(cw * n as f32, h));
        if let Some(c) = l.fill {
            g.rect_filled(Rect::from_min_max(at, pos2(right, at.y + h)), 0, color(c));
        }
        if let Some(p) = self.pick {
            let (a, b) = order(p);
            if (a.0..=b.0).contains(&i) {
                let (x0, x1) = (if i == a.0 { a.1 } else { 0 }, if i == b.0 { b.1 } else { l.width().max(1) });
                g.rect_filled(cell(x0, x1.saturating_sub(x0)), 0, pal(ui).brand.gamma_multiply(0.4));
            }
        }
        // Les lettres simples par groupes ; le reste une par une, pour que la grille ne dérive jamais.
        let mut run: Option<(usize, String, cscode::style::Style)> = None;
        let flush = |run: &mut Option<(usize, String, cscode::style::Style)>| {
            if let Some((x, t, st)) = run.take() {
                let mut col = st.fg.map_or(text, color);
                let n = cscode::style::width(&t);
                if let Some(b) = st.bg {
                    g.rect_filled(cell(x, n), 0, color(b));
                }
                if st.invert {
                    g.rect_filled(cell(x, n), 0, col);
                    col = pal(ui).bg;
                }
                if t.trim().is_empty() {
                    return;
                }
                let one = t.chars().next().filter(|_| t.chars().count() == 1);
                if !one.is_some_and(|c| block(g, cell(x, 1), c, col)) {
                    let mut f = text::TextFormat { font_id: font.clone(), color: col, italics: st.italic, ..Default::default() };
                    if st.under {
                        f.underline = Stroke::new(1.0, col);
                    }
                    if st.strike {
                        f.strikethrough = Stroke::new(1.0, col);
                    }
                    let gal = ui.fonts_mut(|x| x.layout_job(text::LayoutJob::single_section(t, f)));
                    let p = pos2(at.x + x as f32 * cw, at.y + (h - gal.size().y) / 2.0);
                    g.galley(p, gal.clone(), col);
                    if st.bold {
                        // La police n'a qu'une graisse : un léger décalage l'épaissit.
                        g.galley(p + vec2(0.45, 0.0), gal, col);
                    }
                }
            }
        };
        for (x, c, st) in cells(l) {
            let plain = c.is_ascii() || matches!(c, 'à'..='ÿ' | 'À'..='Ý' | 'œ' | '’' | '…' | '·' | '«' | '»' | '\u{a0}');
            match &mut run {
                Some((_, t, s)) if plain && *s == st && t.chars().next_back().is_some_and(|c| c.is_ascii() || c.is_alphabetic() || "’…·«»\u{a0}".contains(c)) => t.push(c),
                _ => {
                    flush(&mut run);
                    run = Some((x, c.to_string(), st));
                    if !plain {
                        flush(&mut run);
                    }
                }
            }
        }
        flush(&mut run);
    }
}

impl CodeDesk {
    /// Une discussion attend une réponse de l'utilisateur.
    pub fn waits(&self) -> bool {
        self.tabs.iter().any(|t| t.app.asks())
    }
    pub fn tick(&mut self) {
        for t in &mut self.tabs {
            t.app.tick();
        }
    }
}

impl App {
    fn open_code(&mut self, dir: PathBuf) {
        let studio = self.desk.studio.clone();
        let fallback = studio.settings().model;
        // Un serveur choisi dans les réglages de l'outil passe avant le nôtre.
        let connect: cscode::agent::Connect = if cscode::host::other().is_some() { cscode::host::connect(None) } else { Arc::new(move || studio.ensure().map(|p| cscode::api::Client { url: format!("http://127.0.0.1:{p}/v1"), key: String::new() })) };
        let (core, rx) = Core::new(Options { cwd: dir.clone(), connect, model: None, fallback, mode: None, allow: vec![], deny: vec![], dirs: vec![], extract: Some(docs::read), session: None, extra: String::new(), max_turns: 0, alone: false, flags: Default::default() });
        let c = &mut self.desk.code;
        c.tabs.push(Tab { app: cscode::ui::App::new(core, rx, false), dir, epoch: 0, fixed: vec![], live: vec![], cursor: None, pick: None, focus: true });
        c.at = c.tabs.len() - 1;
    }

    pub fn code_view(&mut self, ui: &mut Ui) {
        if let Some(r) = self.desk.code.asked.take() {
            match r.try_recv() {
                Ok(p) => self.open_code(p),
                Err(std::sync::mpsc::TryRecvError::Empty) => self.desk.code.asked = Some(r),
                Err(_) => {}
            }
        }
        if !fonts(ui.ctx()) {
            return;
        }
        if self.desk.code.tabs.is_empty() {
            return self.code_start(ui);
        }
        let mut close = None;
        ui.horizontal(|ui| {
            let c = &mut self.desk.code;
            ui.spacing_mut().item_spacing.x = 4.0;
            let p = pal(ui);
            for (i, t) in c.tabs.iter().enumerate() {
                let name = t.dir.file_name().map_or_else(|| t.dir.display().to_string(), |n| n.to_string_lossy().into_owned());
                let mark = if t.app.asks() { "● " } else if t.app.busy() { "… " } else { "" };
                let on = i == c.at;
                let b = ui.add(Button::new(RichText::new(format!("{mark}{name}")).color(if on { p.text } else { p.dim })).fill(if on { p.track } else { Color32::TRANSPARENT })).on_hover_text(format!("{}\nClic du milieu : fermer", t.dir.display()));
                if b.clicked() {
                    c.at = i;
                }
                if b.middle_clicked() {
                    close = Some(i);
                }
            }
            if ui.button("+").on_hover_text("Ouvrir un autre dossier").clicked() && c.asked.is_none() {
                c.asked = Some(docs::pick(true, ui.ctx().clone()));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Fermer").on_hover_text("Fermer cette discussion. Elle reste enregistrée : /resume la rouvre.").clicked() {
                    close = Some(c.at);
                }
                if ui.button("Terminal").on_hover_text("Ouvrir ce dossier dans un vrai terminal").clicked()
                    && let Err(e) = terminal(&c.tabs[c.at].dir)
                {
                    c.trouble = e;
                }
                if ui.button("A+").on_hover_text("Agrandir le texte").clicked() {
                    c.size = (c.size + 1.0).min(24.0);
                }
                if ui.button("A-").on_hover_text("Réduire le texte").clicked() {
                    c.size = (c.size - 1.0).max(9.0);
                }
                if !c.trouble.is_empty() {
                    ui.label(RichText::new(&c.trouble).color(p.dim));
                }
            });
        });
        if let Some(i) = close {
            let c = &mut self.desk.code;
            c.tabs.remove(i).app.end();
            c.at = c.at.min(c.tabs.len().saturating_sub(1));
            if c.tabs.is_empty() {
                return;
            }
        }
        self.code_screen(ui);
    }

    fn code_start(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            card(ui, |ui| {
                ui.label(RichText::new("CStudio Code").font(semi(18.0)));
                ui.label("Décris ce que tu veux : l'outil lit ton projet, écrit le code, lance les commandes et te montre chaque changement avant de le faire.");
                let usual = self.desk.studio.settings().model;
                ui.label(RichText::new(if online::is(&usual) { format!("Avec {}, ce que l'outil lit de ton projet part chez {}, données personnelles cachées. /model choisit un autre modèle.", online::label(&usual), online::host(&usual)) } else { "Tout reste sur ton ordinateur.".into() }).color(p.dim));
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui.add(Button::new(RichText::new("Choisir un dossier").color(p.bg)).fill(p.brand)).clicked() && self.desk.code.asked.is_none() {
                        self.desk.code.asked = Some(docs::pick(true, ui.ctx().clone()));
                    }
                    ui.label(RichText::new("Prends le dossier de ton projet, ou un dossier vide pour en commencer un.").color(p.dim));
                });
            });
            let seen = ui.ctx().data_mut(|d| {
                d.get_temp_mut_or_insert_with(Id::unique("dossiers du code"), || {
                    let mut l: Vec<PathBuf> = conf::state()["trusted"].as_array().into_iter().flatten().rev().filter_map(|v| v.as_str()).map(PathBuf::from).filter(|p| !conf::remote(p) && p.is_dir()).take(12).collect();
                    let mut had = std::collections::HashSet::new();
                    l.retain(|p| had.insert(p.clone()));
                    l
                })
                .clone()
            });
            if !seen.is_empty() {
                ui.add_space(8.0);
                card(ui, |ui| {
                    ui.label(RichText::new("Dossiers déjà ouverts").font(semi(15.0)));
                    for d in seen {
                        if ui.link(conf::tilde(&d)).clicked() {
                            self.open_code(d);
                        }
                    }
                });
            }
            ui.add_space(8.0);
            card(ui, |ui| {
                ui.label(RichText::new("Dans un terminal").font(semi(15.0)));
                ui.label("Place-toi dans ton projet et tape cscode. Les discussions, les réglages et les skills sont les mêmes ici et là-bas.");
            });
        });
    }

    fn code_screen(&mut self, ui: &mut Ui) {
        let c = &mut self.desk.code;
        if c.size == 0.0 {
            c.size = 14.0;
        }
        let font = FontId::new(c.size, family());
        let t = &mut c.tabs[c.at];
        t.app.shade(!ui.visuals().dark_mode);
        let light = t.app.theme().name == "clair";
        let back = if light { Color32::from_rgb(252, 252, 252) } else { Color32::from_rgb(14, 14, 16) };
        let cw = ui.fonts_mut(|f| f.glyph_width(&font, 'M'));
        let h = (c.size * 1.38).round();
        let (area, resp) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
        ui.painter().rect_filled(area, 8, back);
        let inner = area.shrink2(vec2(10.0, 8.0));
        let bar = 14.0;
        let (cols, rows) = ((((inner.width() - bar) / cw) as usize).max(20), ((inner.height() / h) as usize).max(6));

        // Clavier
        if resp.clicked() || std::mem::take(&mut t.focus) {
            resp.request_focus();
        }
        let mut scroll = 0.0;
        if ui.memory(|m| m.has_focus(resp.id)) {
            ui.memory_mut(|m| m.set_focus_lock_filter(resp.id, EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true }));
            let events = ui.input(|i| i.events.clone());
            let mods = ui.input(|i| i.modifiers);
            for e in events {
                let typed = matches!(e, Event::Text(_) | Event::Paste(_) | Event::Key { pressed: true, .. });
                match e {
                    Event::Text(x) if !mods.alt || mods.ctrl => x.chars().for_each(|c| t.app.key(Press::of(K::Char(c)))),
                    Event::Ime(eframe::egui::ImeEvent::Commit(x)) => x.chars().for_each(|c| t.app.key(Press::of(K::Char(c)))),
                    Event::Paste(x) => t.app.paste(&x),
                    // Sans sélection, ctrl+x ouvre un raccourci à deux touches ; seul ctrl+c interrompt.
                    Event::Cut if t.picked().is_none() => t.app.key(Press { ctrl: true, ..Press::of(K::Char('x')) }),
                    Event::Copy | Event::Cut => match t.picked() {
                        Some(x) => {
                            ui.ctx().copy_text(x);
                            t.pick = None;
                        }
                        None => t.app.key(Press { ctrl: true, ..Press::of(K::Char('c')) }),
                    },
                    Event::Key { key: Key::PageUp, pressed: true, .. } => scroll += inner.height() * 0.9,
                    Event::Key { key: Key::PageDown, pressed: true, .. } => scroll -= inner.height() * 0.9,
                    Event::Key { key, pressed: true, modifiers, .. } => {
                        if let Some(p) = press(key, modifiers) {
                            t.app.key(p);
                        }
                    }
                    _ => {}
                }
                if typed {
                    t.pick = None;
                }
            }
        }
        for f in ui.input(|i| i.raw.dropped_files.clone()) {
            t.app.paste(&f.path().display().to_string());
        }
        t.app.tick();
        if let Some(x) = t.app.clip.take() {
            ui.ctx().copy_text(x);
        }
        let v = t.app.view(cols, rows);
        if v.epoch != t.epoch {
            t.fixed.clear();
            t.epoch = v.epoch;
            t.pick = None;
        }
        t.fixed.extend(v.fixed);
        t.live = v.live;
        t.cursor = v.cursor;
        let over = t.app.quit;

        // Écran
        let n = t.fixed.len() + t.live.len();
        let focused = resp.has_focus();
        let mut u = ui.new_child(UiBuilder::new().max_rect(inner));
        ScrollArea::vertical().id_salt(("code", c.at, t.epoch)).auto_shrink([false, false]).stick_to_bottom(true).show_viewport(&mut u, |ui, view| {
            if scroll != 0.0 {
                ui.scroll_with_delta(vec2(0.0, scroll));
            }
            ui.set_height((n as f32 * h).max(view.height()));
            let top = ui.max_rect().min;
            let g = ui.painter().clone();
            let (a, b) = ((view.top() / h) as usize, ((view.bottom() / h) as usize + 1).min(n));
            for i in a..b {
                t.draw(&g, ui, i, pos2(top.x, top.y + i as f32 * h), cw, h, &font, top.x + cols as f32 * cw);
            }
            if let Some((y, x)) = t.cursor {
                let r = Rect::from_min_size(pos2(top.x + x as f32 * cw, top.y + (t.fixed.len() + y) as f32 * h), vec2(cw, h));
                if focused {
                    g.rect_filled(r, 1, color(t.app.theme().text).gamma_multiply(0.55));
                    ui.output_mut(|o| o.ime = Some(IMEOutput { purpose: eframe::egui::IMEPurpose::Terminal, rect: r, cursor_rect: r, should_interrupt_composition: false }));
                } else {
                    g.rect_stroke(r, 1, Stroke::new(1.0, pal(ui).dim), StrokeKind::Inside);
                }
            }
            // Souris : choisir du texte, cliquer un choix ou un lien.
            let spot = |p: Pos2| (((p.y - top.y) / h).clamp(0.0, n as f32 - 1.0) as usize, ((p.x - top.x) / cw + 0.35).max(0.0) as usize);
            if let Some(p) = resp.interact_pointer_pos() {
                if resp.drag_started() {
                    let from = ui.input(|i| i.pointer.press_origin()).unwrap_or(p);
                    t.pick = Some((spot(from), spot(p)));
                } else if resp.dragged()
                    && let Some(k) = &mut t.pick
                {
                    k.1 = spot(p);
                    // Au bord, le texte défile.
                    let d = if p.y < inner.top() { h } else if p.y > inner.bottom() { -h } else { 0.0 };
                    if d != 0.0 {
                        ui.scroll_with_delta(vec2(0.0, d));
                    }
                } else if resp.clicked() {
                    t.pick = None;
                    let (y, x) = spot(p);
                    let line = t.row(y).map(|l| l.text()).unwrap_or_default();
                    let digit = line.trim_start_matches([' ', '❯']).split_once(". ").and_then(|x| x.0.parse::<u8>().ok()).filter(|d| (1..10).contains(d));
                    if let Some(d) = digit.filter(|_| y >= t.fixed.len() && t.app.choosing()) {
                        t.app.key(Press::of(K::Char((b'0' + d) as char)));
                    } else if let Some(l) = link(&line, x) {
                        ui.ctx().open_url(OpenUrl::new_tab(l));
                    }
                }
            }
        });
        if over {
            let i = c.at;
            c.tabs.remove(i).app.end();
            c.at = i.saturating_sub(1);
            return ui.ctx().request_repaint();
        }
        let t = &c.tabs[c.at];
        ui.ctx().request_repaint_after(t.app.pace());
    }
}
/// L'adresse web sous la souris.
fn link(line: &str, x: usize) -> Option<String> {
    let c: Vec<char> = line.chars().collect();
    let edge = |c: &char| c.is_whitespace() || "()<>\"'│".contains(*c);
    let x = x.min(c.len().checked_sub(1)?);
    let a = c[..x].iter().rposition(edge).map_or(0, |i| i + 1);
    let b = c[x..].iter().position(edge).map_or(c.len(), |i| x + i);
    let t: String = c.get(a..b)?.iter().collect();
    let t = t.trim_end_matches(['.', ',', ';', ':']);
    (t.starts_with("https://") || t.starts_with("http://")).then(|| t.to_owned())
}
/// Ouvre l'outil dans un vrai terminal, sur ce dossier.
fn terminal(dir: &std::path::Path) -> Result<(), String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let tool = me.with_file_name(if cfg!(windows) { "cscode.exe" } else { "cscode" });
    if !tool.is_file() {
        return Err("cscode n'est pas installé à côté de configmam.".into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const NEW_CONSOLE: u32 = 0x10;
        std::process::Command::new(tool).current_dir(dir).creation_flags(NEW_CONSOLE).spawn().map(drop).map_err(|e| e.to_string())
    }
    #[cfg(not(windows))]
    {
        let q = |p: &std::path::Path| format!("'{}'", p.display().to_string().replace('\'', "'\\''"));
        let line = format!("cd {} && {}", q(dir), q(&tool)).replace('\\', "\\\\").replace('"', "\\\"");
        std::process::Command::new("osascript").args(["-e", &format!("tell application \"Terminal\" to do script \"{line}\""), "-e", "tell application \"Terminal\" to activate"]).spawn().map(drop).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_and_keys() {
        let l = "voir https://exemple.fr/a?b=1, puis (http://x.y)";
        assert_eq!(link(l, 8).as_deref(), Some("https://exemple.fr/a?b=1"));
        assert_eq!(link(l, 40).as_deref(), Some("http://x.y"));
        assert!(link(l, 1).is_none() && link("", 3).is_none());
        assert_eq!(press(Key::O, Modifiers::CTRL).unwrap().key, K::Char('o'));
        assert_eq!(press(Key::Tab, Modifiers::SHIFT).unwrap().key, K::BackTab);
        assert!(press(Key::A, Modifiers::NONE).is_none());
    }
}
