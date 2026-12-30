//! Page « API et agents » : ouvrir l'accès, créer des clés, choisir leurs droits, et voir ce qui a été fait avec elles.

use std::collections::BTreeMap;

use super::installed_page::{buttons, modal};
use super::studio_page::{row, small};
use super::*;
use crate::api::keys::{self, ASK, Key, NO, PROFILES, RIGHTS, YES};
use crate::api::{Line, PATIENCE, State, mcp};
use crate::studio::history::{date, now};

const HOUR: u64 = 3_600_000;
/// Un nombre de jours choisi à la main, et une date laissée telle quelle.
const DAYS: u64 = u64::MAX;
const SAME: u64 = u64::MAX - 1;

/// Une clé en cours de création, ou de modification si `id` est là.
struct Form {
    id: Option<String>,
    name: String,
    rights: BTreeMap<String, u8>,
    /// Durée en heures ; 0 : jamais.
    lasts: u64,
    days: u64,
    rate: u32,
    error: String,
}
impl Form {
    fn new() -> Form {
        Form { id: None, name: String::new(), rights: keys::profile(2), lasts: 720, days: 180, rate: 60, error: String::new() }
    }
    fn of(k: &Key) -> Form {
        Form { id: Some(k.id.clone()), name: k.name.clone(), rights: RIGHTS.iter().map(|r| (r.id.into(), k.level(r.id))).collect(), lasts: SAME, days: 180, rate: k.rate, error: String::new() }
    }
    fn expires(&self, old: u64) -> u64 {
        match self.lasts {
            0 => 0,
            SAME => old,
            DAYS => now() + self.days * 24 * HOUR,
            h => now() + h * HOUR,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Tongue {
    Claude,
    Codex,
    Other,
    Http,
}

pub struct ApiDesk {
    form: Option<Form>,
    /// Nom et texte de la clé qui vient d'être créée : montrée une seule fois.
    fresh: Option<(String, String)>,
    tongue: Tongue,
    port: Option<u16>,
    error: String,
    /// Amener à l'écran la clé créée ou le formulaire ouvert : ils sont en haut de la page.
    reveal: bool,
    /// Demande affichée, et depuis quand : le bouton « Autoriser » attend un instant pour ne pas prendre un clic destiné à autre chose.
    asked: (u64, Instant),
}
impl Default for ApiDesk {
    fn default() -> Self {
        ApiDesk { form: None, fresh: None, tongue: Tongue::Claude, port: None, error: String::new(), reveal: false, asked: (0, Instant::now()) }
    }
}

fn ago(at: u64) -> String {
    match now().saturating_sub(at) / 60_000 {
        0 => "à l'instant".into(),
        m @ 1..60 => format!("il y a {m} min"),
        m @ 60..1440 => format!("il y a {} h", m / 60),
        _ => date(at),
    }
}
/// La date, ou le temps qui reste quand il en reste peu.
fn until(at: u64) -> String {
    match at.saturating_sub(now()) / 60_000 {
        _ if at == 0 => "n'expire jamais".into(),
        0 => "expirée".into(),
        m @ 1..120 => format!("expire dans {m} min"),
        m @ 120..2880 => format!("expire dans {} h", m / 60),
        _ => format!("expire le {}", date(at)),
    }
}
fn summary(k: &Key) -> String {
    let n = |l| RIGHTS.iter().filter(|r| k.level(r.id) == l).count();
    let s = |n: usize| if n > 1 { "s" } else { "" };
    match (n(YES), n(ASK)) {
        (0, 0) => "aucun droit".into(),
        (a, 0) => format!("{a} droit{}", s(a)),
        (0, b) => format!("{b} droit{} avec ton accord", s(b)),
        (a, b) => format!("{a} droit{}, {b} avec ton accord", s(a)),
    }
}

/// Un choix aligné à droite, dessiné à l'envers.
fn pick<T: PartialEq + Copy>(ui: &mut Ui, v: &mut T, items: &[(T, &str)]) {
    let back: Vec<(T, &str)> = items.iter().rev().copied().collect();
    segmented(ui, v, &back);
}

/// Ce qu'il faut coller dans l'autre logiciel.
fn recipe(t: Tongue, exe: &str, key: &str, port: u16) -> (&'static str, String) {
    let var = mcp::VAR;
    match t {
        Tongue::Claude => ("Colle cette commande dans un terminal, puis ouvre Claude Code.", format!("claude mcp add --env {var}={key} --transport stdio --scope user configmam -- \"{exe}\" --mcp")),
        Tongue::Codex => ("Ajoute ces lignes à la fin du fichier config.toml du dossier .codex.", format!("[mcp_servers.configmam]\ncommand = '{exe}'\nargs = [\"--mcp\"]\ntool_timeout_sec = 900\nenv = {{ {var} = \"{key}\" }}")),
        Tongue::Other => ("Le format le plus courant : cherche « MCP » dans les réglages de ton agent.", serde_json::to_string_pretty(&serde_json::json!({"mcpServers": {"configmam": {"command": exe, "args": ["--mcp"], "env": {var: key}}}})).unwrap_or_default()),
        Tongue::Http => (
            "Pour tes programmes et tes scripts. configmam doit être ouvert.",
            format!("Adresse   http://127.0.0.1:{port}\nMCP       http://127.0.0.1:{port}/mcp\n\ncurl{} -H \"Authorization: Bearer {key}\" http://127.0.0.1:{port}/v1/actions\ncurl{0} -H \"Authorization: Bearer {key}\" -X POST http://127.0.0.1:{port}/v1/actions/etat_ordinateur", if cfg!(windows) { ".exe" } else { "" }),
        ),
    }
}

impl App {
    pub fn api_page(&mut self, ui: &mut Ui) {
        title(ui, "API et agents", "Pilote configmam depuis un autre programme, ou confie-le à un agent IA");
        self.access_card(ui);
        ui.add_space(4.0);
        self.fresh_card(ui);
        self.form_card(ui);
        self.keys_card(ui);
        self.log_card(ui);
        ui.add_space(8.0);
        // Les durées affichées et la dernière utilisation avancent toutes seules.
        ui.ctx().request_repaint_after(Duration::from_secs(5));
    }

    fn access_card(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        let s = self.door.store();
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.set_min_height(31.0);
                ui.label(RichText::new("Accès de l'extérieur").font(semi(15.0)));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let mut on = s.on;
                    pick(ui, &mut on, &[(false, "Éteint"), (true, "Allumé")]);
                    if on != s.on {
                        self.api.error = self.door.change(|s| { s.on = on; Ok(()) }).err().unwrap_or_default();
                        self.door.apply();
                    }
                });
            });
            ui.label(RichText::new("Seuls les programmes de cet ordinateur peuvent s'y connecter, et seulement avec une clé. Rien n'est ouvert sur internet.").color(p.dim));
            ui.horizontal(|ui| {
                ui.set_min_height(31.0);
                match self.door.state() {
                    State::On(port) => {
                        ui.label(RichText::new(format!("À l'écoute sur http://127.0.0.1:{port}")).color(p.ok));
                    }
                    State::Failed(e) => {
                        ui.label(RichText::new(e).color(p.bad));
                    }
                    State::Off => {
                        ui.label(RichText::new(if s.on { "Démarrage" } else { "Aucune clé ne fonctionne tant que l'accès est éteint." }).color(p.dim));
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let mut port = self.api.port.unwrap_or(s.port);
                    let r = ui.add(DragValue::new(&mut port).range(1024..=65535).custom_formatter(|n, _| format!("{n:.0}")));
                    small(ui, "Port", p.dim);
                    self.api.port = (r.has_focus() || r.dragged()).then_some(port);
                    if self.api.port.is_none() && port != s.port {
                        self.api.error = self.door.change(|s| { s.port = port; Ok(()) }).err().unwrap_or_default();
                        self.door.apply();
                    }
                });
            });
            if !self.api.error.is_empty() {
                ui.label(RichText::new(&self.api.error).color(p.bad));
            }
        });
    }

    /// La clé toute neuve, et la façon de s'en servir.
    fn fresh_card(&mut self, ui: &mut Ui) {
        let Some((name, key)) = self.api.fresh.clone() else { return };
        let p = pal(ui);
        let exe = std::env::current_exe().map_or("configmam".into(), |e| super::studio_page::shown(&e));
        let mut close = false;
        card(ui, |ui| {
            let head = ui.label(RichText::new(format!("La clé « {name} » est prête")).font(semi(15.0)));
            if std::mem::take(&mut self.api.reveal) {
                head.scroll_to_me(Some(Align::Center));
            }
            ui.label(RichText::new("Copie-la maintenant : elle ne sera plus jamais affichée. Celui qui la possède a les droits que tu viens de choisir.").color(p.warn));
            ui.horizontal(|ui| {
                ui.set_min_height(31.0);
                ui.add(Label::new(RichText::new(&key).font(FontId::monospace(13.5))).selectable(true));
                if ui.button(if self.just_copied("cle") { "Copiée" } else { "Copier la clé" }).clicked() {
                    self.copy(ui.ctx(), "cle", key.clone());
                }
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| segmented(ui, &mut self.api.tongue, &[(Tongue::Claude, "Claude Code"), (Tongue::Codex, "Codex"), (Tongue::Other, "Autre agent"), (Tongue::Http, "API HTTP")]));
            let (what, text) = recipe(self.api.tongue, &exe, &key, self.door.store().port);
            ui.label(RichText::new(what).color(p.dim));
            Frame::new().fill(p.bg).corner_radius(8).inner_margin(12).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.add(Label::new(RichText::new(&text).font(FontId::monospace(12.5))).wrap().selectable(true));
            });
            ui.horizontal(|ui| {
                if ui.button(if self.just_copied("recette") { "Copié" } else { "Copier" }).clicked() {
                    self.copy(ui.ctx(), "recette", text.clone());
                }
                close = ui.button("J'ai copié la clé, la cacher").clicked();
            });
        });
        if close {
            self.api.fresh = None;
        }
        ui.add_space(4.0);
    }

    fn keys_card(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        let s = self.door.store();
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.set_min_height(31.0);
                ui.label(RichText::new("Clés").font(semi(15.0)));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if self.api.form.is_none() && ui.add(Button::new(RichText::new("Nouvelle clé").color(p.bg)).fill(p.brand)).clicked() {
                        (self.api.form, self.api.reveal) = (Some(Form::new()), true);
                    }
                });
            });
            if s.keys.is_empty() {
                ui.label(RichText::new("Aucune clé. Crées-en une par programme ou par agent : tu pourras retirer l'une sans gêner les autres.").color(p.dim));
            }
            ui.spacing_mut().item_spacing.y = 0.0;
            for k in &s.keys {
                let used = if k.last == 0 { "jamais utilisée".into() } else { format!("utilisée {}", ago(k.last)) };
                let (state, color) = if k.expired(now()) { ("Expirée ", p.warn) } else if k.paused { ("En pause, ", p.warn) } else { ("", p.dim) };
                let end = if k.expired(now()) { format!("depuis le {}", date(k.expires)) } else { until(k.expires) };
                row(ui, &k.name, &format!("{state}{end}, {}, {used}, finit par {}", summary(k), k.hint), color, 270.0, |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let id = k.id.clone();
                    self.erase_button(ui, &format!("cle {}", k.id), |app| {
                        app.api.error = app.door.change(|s| { s.keys.retain(|x| x.id != id); Ok(()) }).err().unwrap_or_default();
                        if app.api.form.as_ref().is_some_and(|f| f.id.as_ref() == Some(&id)) {
                            app.api.form = None;
                        }
                    });
                    if ui.add(Button::new(RichText::new("Modifier").size(12.5))).clicked() {
                        (self.api.form, self.api.reveal) = (Some(Form::of(k)), true);
                    }
                    if ui.add(Button::new(RichText::new(if k.paused { "Reprendre" } else { "Mettre en pause" }).size(12.5))).clicked() {
                        self.api.error = self.door.change(|s| { s.keys.iter_mut().filter(|x| x.id == k.id).for_each(|x| x.paused = !k.paused); Ok(()) }).err().unwrap_or_default();
                    }
                });
            }
        });
        ui.add_space(4.0);
    }

    fn form_card(&mut self, ui: &mut Ui) {
        let Some(mut f) = self.api.form.take() else { return };
        let p = pal(ui);
        let (mut save, mut close) = (false, false);
        card(ui, |ui| {
            let head = ui.label(RichText::new(if f.id.is_some() { "Modifier la clé" } else { "Nouvelle clé" }).font(semi(15.0)));
            if std::mem::take(&mut self.api.reveal) {
                head.scroll_to_me(Some(Align::Min));
            }
            ui.horizontal(|ui| {
                ui.set_min_height(31.0);
                ui.label("Nom");
                ui.add(TextEdit::singleline(&mut f.name).desired_width(280.0).background_color(p.bg).char_limit(40).hint_text(RichText::new("Claude Code, mon script…").color(p.dim)));
            });
            ui.horizontal_wrapped(|ui| {
                ui.set_min_height(31.0);
                ui.label("Valable");
                let mut all = vec![(1, "1 h"), (24, "1 jour"), (168, "7 jours"), (720, "30 jours"), (2160, "90 jours"), (DAYS, "Autre"), (0, "Toujours")];
                if f.id.is_some() {
                    all.insert(0, (SAME, "Ne pas changer"));
                }
                segmented(ui, &mut f.lasts, &all);
                if f.lasts == DAYS {
                    ui.add(DragValue::new(&mut f.days).range(1..=3650).suffix(" jours"));
                }
                if f.lasts != SAME {
                    small(ui, until(f.expires(0)), p.dim);
                }
            });
            ui.horizontal(|ui| {
                ui.set_min_height(31.0);
                ui.label("Demandes par minute").on_hover_text("Au-delà, la clé doit patienter. Protège d'un programme qui s'emballe.");
                segmented(ui, &mut f.rate, &[(20, "20"), (60, "60"), (300, "300"), (1200, "1 200")]);
            });
            ui.add_space(6.0);
            ui.label(RichText::new("Ce qu'elle peut faire").font(semi(14.0)));
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
                for (i, (name, what)) in PROFILES.iter().enumerate() {
                    let on = f.rights == keys::profile(i);
                    let b = Button::new(RichText::new(*name).color(if on { p.bg } else { p.text })).fill(if on { p.brand } else { p.track });
                    if ui.add(b).on_hover_text(*what).clicked() {
                        f.rights = keys::profile(i);
                    }
                }
            });
            let what = PROFILES.iter().enumerate().find(|(i, _)| f.rights == keys::profile(*i)).map_or("Droits choisis un par un.", |x| x.1.1);
            small(ui, what, p.dim);
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for r in RIGHTS {
                    let v = f.rights.entry(r.id.into()).or_insert(NO);
                    let color = if r.risky && *v == YES { p.warn } else { p.dim };
                    row(ui, r.name, r.what, color, 270.0, |ui| {
                        if r.risky {
                            pick(ui, v, &[(NO, "Non"), (ASK, "Avec mon accord"), (YES, "Oui")]);
                        } else {
                            pick(ui, v, &[(NO, "Non"), (YES, "Oui")]);
                        }
                    });
                }
            });
            ui.add_space(4.0);
            small(ui, "« Avec mon accord » : une fenêtre te montre l'action et attend ta réponse. Aucune clé ne peut créer d'autres clés, ni changer ses propres droits.", p.dim);
            small(ui, "Ces droits limitent ce qui passe par configmam. Un agent à qui tu donnes aussi un terminal garde ce que ce terminal lui permet.", p.dim);
            if !f.error.is_empty() {
                ui.label(RichText::new(&f.error).color(p.bad));
            }
            ui.horizontal(|ui| {
                let ok = !f.name.trim().is_empty() && f.rights.values().any(|v| *v != NO);
                let b = Button::new(RichText::new(if f.id.is_some() { "Enregistrer" } else { "Créer la clé" }).color(p.bg)).fill(if ok { p.brand } else { p.dim });
                save = ui.add_enabled(ok, b).on_disabled_hover_text("Donne un nom et au moins un droit.").clicked();
                close = ui.button("Annuler").clicked();
            });
        });
        ui.add_space(4.0);
        if save {
            match self.save_key(&f) {
                Ok(()) => close = true,
                Err(e) => f.error = e,
            }
        }
        if !close {
            self.api.form = Some(f);
        }
    }

    fn save_key(&mut self, f: &Form) -> Result<(), String> {
        let name = f.name.split_whitespace().collect::<Vec<_>>().join(" ");
        let taken = |s: &keys::Store| s.keys.iter().any(|k| k.name == name && Some(&k.id) != f.id.as_ref());
        let made = self.door.change(|s| {
            if taken(s) {
                return Err("Une autre clé porte déjà ce nom.".into());
            }
            match &f.id {
                Some(id) => {
                    let k = s.keys.iter_mut().find(|k| k.id == *id).ok_or("Cette clé n'existe plus.")?;
                    (k.expires, k.name, k.rights, k.rate) = (f.expires(k.expires), name.clone(), f.rights.clone(), f.rate);
                    Ok(None)
                }
                None => {
                    s.on = true; // une clé ne sert à rien si l'accès reste éteint
                    let mut k = Key::default();
                    (k.name, k.rights, k.expires, k.rate) = (name.clone(), f.rights.clone(), f.expires(0), f.rate);
                    s.create(k).map(Some)
                }
            }
        })?;
        if let Some(text) = made {
            (self.api.fresh, self.api.reveal) = (Some((name, text)), true);
            if !matches!(self.door.state(), State::On(_)) {
                self.door.apply();
            }
        }
        Ok(())
    }

    fn log_card(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        let v = self.door.lines();
        if v.is_empty() {
            return;
        }
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.set_min_height(31.0);
                ui.label(RichText::new("Journal").font(semi(15.0)));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(Button::new(RichText::new("Effacer").size(12.5))).clicked() {
                        self.door.clear_log();
                    }
                });
            });
            small(ui, "Ce que chaque clé a demandé. Le contenu des discussions n'y est pas.", p.dim);
            for Line { at, key, text, trouble, times } in v.iter().take(60) {
                ui.horizontal(|ui| {
                    ui.set_min_height(24.0);
                    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::hover());
                    let y = r.center().y;
                    clipped(ui, pos2(r.left(), y), 108.0, &ago(*at), reg(12.5), p.dim);
                    clipped(ui, pos2(r.left() + 116.0, y), 130.0, key, reg(12.5), p.dim);
                    let t = if *times > 1 { format!("{text} ({times} fois)") } else { text.clone() };
                    let (t, c) = if trouble.is_empty() { (t, p.text) } else { (format!("{t}. {trouble}"), p.bad) };
                    let s = clipped(ui, pos2(r.left() + 254.0, y), r.width() - 254.0, &t, reg(13.0), c);
                    ui.interact(s, ui.scope_id().with(("journal", at, text)), Sense::hover()).on_hover_text(t);
                });
            }
        });
    }

    /// Une clé demande l'accord de l'utilisateur.
    pub fn ask_dialog(&mut self, ctx: &Context) {
        let asks = self.door.asks();
        let Some(a) = asks.first() else { return };
        if self.api.asked.0 != a.id {
            self.api.asked = (a.id, Instant::now());
        }
        let ready = self.api.asked.1.elapsed() > Duration::from_millis(800);
        let mut answer = None;
        modal("accord", ctx, |ui| {
            let p = pal(ui);
            ui.label(RichText::new(format!("« {} » demande ton accord", a.key)).font(semi(18.0)));
            ui.add(Label::new(RichText::new(format!("{}.", a.say)).size(15.0)).wrap());
            let left = PATIENCE.saturating_sub(a.since.elapsed()).as_secs();
            let more = if asks.len() > 1 { format!(" {} autres demandes attendent.", asks.len() - 1) } else { String::new() };
            small(ui, format!("Sans réponse, la demande sera refusée dans {left} s.{more}"), p.dim);
            buttons(ui, |ui| {
                if ui.button("Refuser").clicked() || ui.input(|i| i.key_pressed(eframe::egui::Key::Escape)) {
                    answer = Some(false);
                }
                let b = Button::new(RichText::new("Autoriser cette fois").color(p.bg)).fill(if ready { p.brand } else { p.dim });
                if ui.add_enabled(ready, b).clicked() {
                    answer = Some(true);
                }
            });
        });
        if let Some(yes) = answer {
            self.door.answer(a, yes);
        }
        ctx.request_repaint_after(Duration::from_millis(if ready { 1000 } else { 100 }));
    }

    // ------------------------------------------------------------ demandes venues d'une clé

    pub fn show_page(&mut self, page: &str) {
        self.page = match page {
            "memoire" => Page::Memory,
            "logiciels" => Page::Apps,
            "installer" => Page::Installed,
            "machine" => Page::Machine,
            "ia" => Page::Ai,
            "cstudio" => Page::Studio,
            "benchmark" => Page::Bench,
            "api" => Page::Api,
            _ => Page::Live,
        };
        if self.page == Page::Memory {
            self.ram.reopen();
        }
    }
    pub fn refresh_installed(&mut self) {
        let ctx = self.desk.studio.0.ctx.clone();
        self.load_installed(&ctx, true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recipes_carry_the_key_and_stay_readable() {
        let exe = "C:\\Mes logiciels\\configmam.exe";
        for t in [Tongue::Claude, Tongue::Codex, Tongue::Other, Tongue::Http] {
            assert!(recipe(t, exe, "cfm_x", 11600).1.contains("cfm_x"));
        }
        let v: serde_json::Value = serde_json::from_str(&recipe(Tongue::Other, exe, "cfm_x", 1).1).unwrap();
        assert_eq!(v["mcpServers"]["configmam"]["command"], exe);
    }

    #[test]
    fn a_change_keeps_or_moves_the_date() {
        let mut f = Form::of(&Key::default());
        assert_eq!(f.expires(5), 5);
        f.lasts = 0;
        assert_eq!((f.expires(5), until(0)), (0, "n'expire jamais".into()));
        f.lasts = 1;
        assert!(f.expires(5) > now() && until(f.expires(5)).starts_with("expire dans"));
    }
}
