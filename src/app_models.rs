//! Onglet « IA en local » : logiciels à installer, catalogue Ollama et recherche Hugging Face.

use super::*;
use crate::ai::{Spec, Suits};
use crate::hf::{self, Quant, Query, Repo};
use crate::setup::{self, Step};
use crate::studio::install::{self, Item};
use crate::studio::hub::{self, Offer};
use crate::studio::media::{self, ASSETS, Asset, Kind};
use crate::studio::State;
use super::studio_page::View;
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq)]
pub enum Source {
    Ollama,
    Hugging,
}

#[derive(Default)]
pub struct Hub {
    pub repos: Vec<Repo>,
    next: Option<String>,
    asked: Option<Query>,
    loading: bool,
    error: Option<String>,
    files: HashMap<String, Option<Result<Vec<Quant>, String>>>,
    /// Ce que contiennent les dépôts d'images, de vidéos et de sons ouverts.
    offers: HashMap<String, Option<Result<Vec<Offer>, String>>>,
}

type Rows = Vec<(&'static Model, Fit)>;
/// Le catalogue n'est recalculé que si l'un de ces éléments change.
#[derive(Default)]
pub struct Cache {
    key: Option<(u8, u32, bool, String, u32)>,
    rows: Rows,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

struct Line<'a> {
    name: &'a str,
    sub: &'a str,
    fit: Option<&'a Fit>,
    min_vram: f32,
    /// Remplace la répartition en mémoire, pour les images et les sons.
    note: &'a str,
    /// Taille inconnue tant que les fichiers ne sont pas lus.
    unknown: bool,
}

/// Une ligne de modèle ; rend la zone du bouton si elle est visible.
fn line(ui: &mut Ui, l: &Line, sense: Sense) -> (Response, Option<Rect>) {
    let p = pal(ui);
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 52.0), sense);
    if !ui.is_rect_visible(r) {
        return (resp, None);
    }
    if sense.senses_click() && resp.hovered() {
        ui.painter().rect_filled(r.expand2(vec2(8.0, 0.0)), 6, p.track);
    }
    ui.painter().line_segment([r.left_top(), r.right_top()], Stroke::new(1.0, p.line));
    let (a, b) = (r.top() + 17.0, r.top() + 36.0);
    let right = r.right() - BTN - 16.0;
    let name_w = (right - r.left()) * 0.46;
    clipped(ui, pos2(r.left(), a), name_w, l.name, semi(14.0), p.text);
    clipped(ui, pos2(r.left(), b), name_w, l.sub, reg(12.5), p.dim);
    if l.fit.is_none() && l.unknown {
        clipped(ui, pos2(r.left() + name_w + 16.0, r.center().y), right - r.left() - name_w - 16.0, "Taille visible dans les versions", reg(13.0), p.dim);
    }
    if let Some(f) = l.fit {
        let (word, col) = match f.level {
            Level::Great => ("Fluide", p.ok),
            Level::Ok => ("Utilisable", p.warn),
            Level::Slow => ("Lent", p.warn),
            Level::No => ("Trop lourd", p.bad),
        };
        let x = r.left() + name_w + 16.0;
        clipped(ui, pos2(x, a), 104.0, word, semi(14.0), col);
        clipped(ui, pos2(x, b), 104.0, &speed(f), reg(12.5), p.dim);
        let x = x + 116.0;
        let (l1, l2) = match f.level {
            Level::No if f.min_vram => (format!("Demande {:.0} Go de VRAM", l.min_vram), String::new()),
            Level::No => (format!("Demande {} de mémoire", gb(f.need)), String::new()),
            _ if !l.note.is_empty() => (l.note.to_owned(), format!("{} de mémoire", gb(f.need))),
            _ if f.free_up > 0.1 => (place(f), format!("Libère {} de RAM avant", gb(f.free_up))),
            _ => (place(f), format!("{} de mémoire", gb(f.need))),
        };
        clipped(ui, pos2(x, a), right - x, &l1, reg(13.5), p.text);
        clipped(ui, pos2(x, b), right - x, &l2, reg(12.5), if f.free_up > 0.1 { p.warn } else { p.dim });
    }
    let br = Rect::from_min_size(pos2(r.right() - BTN, r.center().y - 14.0), vec2(BTN, 28.0));
    (resp, Some(br))
}

/// Le catalogue d'images, de vidéos et de sons de CStudio, du plus à l'aise au plus lourd.
fn find_assets(q: &str, b: &Budget, hide: bool) -> Vec<(&'static Asset, Level)> {
    let mut v: Vec<_> = ASSETS
        .iter()
        .filter(|a| {
            let n = format!("{} {} {}", a.name, a.what, a.kind.noun()).to_lowercase();
            q.split_whitespace().all(|w| n.contains(w))
        })
        .map(|a| (a, a.level(b)))
        .filter(|x| !hide || x.1 > Level::No)
        .collect();
    v.sort_by_key(|x| std::cmp::Reverse(x.1));
    v
}

pub fn music_terms(ui: &mut Ui) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("Powered by Stability AI. Gratuit pour un usage personnel ; un usage commercial demande une inscription.").size(12.5).color(pal(ui).dim));
        ui.hyperlink_to(RichText::new("Lire la licence").size(12.5), media::MUSIC_LICENSE);
    });
}

fn count(n: u64) -> String {
    match n {
        1_000_000.. => format!("{} M", format!("{:.1}", n as f64 / 1e6).replace('.', ",")),
        1_000.. => format!("{} k", n / 1000),
        _ => n.to_string(),
    }
}

fn task_fr(t: &str) -> &str {
    match t {
        "text-generation" => "texte",
        "image-text-to-text" | "any-to-any" => "texte et images",
        "text-to-image" => "création d'images",
        "image-to-image" => "retouche d'images",
        "text-to-video" | "image-to-video" => "vidéo",
        "automatic-speech-recognition" => "transcription",
        "text-to-speech" => "voix",
        "text-to-audio" => "musique et sons",
        "audio-to-audio" => "transformation du son",
        "feature-extraction" | "sentence-similarity" => "recherche",
        "" => "type non précisé",
        x => x,
    }
}

impl App {
    fn ollama_ready(&self) -> bool {
        lock(&self.local).as_ref().is_some_and(|l| l.installed.first() == Some(&true))
    }

    /// Bouton « Lancer » si Ollama est là, sinon la commande à copier.
    fn run_button(&mut self, ui: &mut Ui, id: &str, embed: bool, salt: &str) {
        if self.ollama_ready() && !embed {
            let b = Button::new(RichText::new("Lancer").size(12.5));
            if ui.add_sized([BTN, 28.0], b).on_hover_text(format!("ollama run {id}\nTélécharge le modèle s'il n'est pas déjà là.")).clicked()
                && let Err(e) = setup::run_model(id)
            {
                *lock(&self.toast) = Some((e, Instant::now()));
            }
            return;
        }
        let cmd = format!("ollama {} {id}", if embed { "pull" } else { "run" });
        let key = format!("{salt}{id}");
        let t = if self.just_copied(&key) { "Copié" } else { "Copier la commande" };
        if ui.add_sized([BTN, 28.0], Button::new(RichText::new(t).size(12.5))).on_hover_text(&cmd).clicked() {
            self.copy(ui.ctx(), &key, cmd);
        }
    }

    pub fn launch(&mut self, ui: &mut Ui, m: &'static Model, salt: &str) {
        if m.tool == Tool::Ollama {
            let embed = m.uses & ai::EMBED != 0;
            let there = lock(&self.local).as_ref().is_some_and(|l| l.models.iter().any(|x| x.0 == m.id));
            let hw = self.hw.clone();
            match hw.get() {
                Some(h) if !there && !embed => {
                    let s = self.shared.get();
                    let b = Budget::new(h, s.ram_total.saturating_sub(s.ram_used));
                    let f = install::with_disk(ai::fit(m, &b, self.ctx_k), m.id);
                    self.install_button(ui, &Item::library(m.name, m.id, m.size), &f, h, &b);
                }
                _ => self.run_button(ui, m.id, embed, salt),
            }
        } else {
            let b = Button::new(RichText::new("Ouvrir la page").size(12.5));
            if ui.add_sized([BTN, 28.0], b).on_hover_text(m.id).clicked() {
                ui.ctx().open_url(OpenUrl::new_tab(m.id));
            }
        }
    }

    // ------------------------------------------------------------ logiciels

    pub fn tools_card(&mut self, ui: &mut Ui, h: &Hw, s: &Snapshot) {
        let local = lock(&self.local).clone();
        card(ui, |ui| {
            let p = pal(ui);
            ui.horizontal(|ui| {
                ui.set_min_height(31.0);
                ui.label(RichText::new("Logiciels pour lancer une IA").font(semi(15.0)));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Actualiser").clicked() {
                        self.scan(ui.ctx());
                    }
                });
            });
            let Some(l) = &local else {
                ui.label(RichText::new("Recherche en cours").color(p.dim));
                return;
            };
            let mut all: Vec<(usize, Suits, String)> = ai::TOOLS
                .iter()
                .enumerate()
                .map(|(i, t)| {
                    let (a, b) = ai::suits(t.name, h);
                    (i, a, b)
                })
                .collect();
            all.sort_by_key(|x| std::cmp::Reverse(x.1));
            for (head, want) in [
                ("Adaptés à ta machine", Suits::Yes),
                ("Fonctionnent, avec des limites", Suits::Limited),
                ("Pas adaptés à ta machine", Suits::No),
            ] {
                let v: Vec<_> = all.iter().filter(|x| x.1 == want).collect();
                if v.is_empty() {
                    continue;
                }
                ui.add_space(6.0);
                let c = match want {
                    Suits::Yes => p.ok,
                    Suits::Limited => p.warn,
                    Suits::No => p.bad,
                };
                ui.label(RichText::new(head).font(semi(13.5)).color(c));
                let gap = 28.0;
                let w = (ui.available_width() - gap) / 2.0;
                for pair in v.chunks(2) {
                    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 62.0), Sense::hover());
                    for (k, (i, _, why)) in pair.iter().enumerate() {
                        let c = Rect::from_min_size(r.min + vec2(k as f32 * (w + gap), 0.0), vec2(w, 62.0));
                        self.tool_cell(ui, c, *i, why, l, s);
                    }
                }
            }
            if !l.models.is_empty() {
                ui.add_space(8.0);
                ui.label(RichText::new("Modèles Ollama déjà téléchargés").font(semi(14.0)));
                ui.horizontal_wrapped(|ui| {
                    for (n, size) in &l.models {
                        let on = l.loaded.iter().any(|x| x == n);
                        let t = format!(" {n}  {}{} ", gb(*size as f32 / 1e9), if on { ", chargé" } else { "" });
                        ui.label(RichText::new(t).color(if on { p.ok } else { p.text }).background_color(p.track));
                    }
                });
            }
        });
    }

    fn tool_cell(&mut self, ui: &mut Ui, c: Rect, i: usize, why: &str, l: &Local, s: &Snapshot) {
        let p = pal(ui);
        let t = &ai::TOOLS[i];
        const B: f32 = 100.0;
        let w = c.width() - B - 14.0;
        let ram: u64 = s.apps.iter().filter(|a| t.is_running(&a.key)).map(|a| a.ram).sum();
        let job = self.setup.get(i);
        let btn = Rect::from_min_size(pos2(c.right() - B, c.top() + 10.0), vec2(B, 30.0));
        let mut line3 = (why.to_owned(), p.dim);

        let mut u = ui.new_child(UiBuilder::new().id_salt(("outil", i)).max_rect(btn));
        let working = job.as_ref().is_some_and(|j| matches!(j.step, Step::Download(_) | Step::Installing));
        if working {
            let j = job.as_ref().expect("vérifié juste au-dessus");
            ui.ctx().request_repaint_after(Duration::from_millis(500));
            let secs = j.since.elapsed().as_secs();
            match j.step {
                Step::Download(n) => {
                    let got = if n > 1 << 20 { format!("{} reçus, ", mem(n)) } else { String::new() };
                    line3 = (format!("Téléchargement, {got}{secs} s"), p.text);
                    if u.add_sized(btn.size(), Button::new("Annuler")).clicked() {
                        self.setup.cancel(i);
                    }
                }
                _ => {
                    line3 = (format!("Installation, {secs} s. {}", if cfg!(windows) { "Dis oui si Windows demande." } else { "Saisis ton mot de passe si macOS le demande." }), p.text);
                }
            }
        } else if ram > 0 {
            line3 = (format!("Ouvert, {} de RAM", mem(ram)), p.ok);
        } else if l.installed.get(i) == Some(&true) {
            line3 = ("Installé".into(), p.ok);
            if !t.console && u.add_sized(btn.size(), Button::new("Ouvrir")).clicked() {
                self.setup.clear(i);
                if let Err(e) = setup::launch(i) {
                    *lock(&self.toast) = Some((e, Instant::now()));
                }
            }
        } else {
            let r = u.add_sized(btn.size(), Button::new("Installer").fill(p.track));
            if r.on_hover_text(format!("Télécharge {} depuis son éditeur, vérifie le fichier, l'installe et l'ouvre.\nEn continuant, tu acceptes sa licence.\n{}", t.name, t.url)).clicked() {
                let (c1, c2) = (ui.ctx().clone(), ui.ctx().clone());
                let (local, shelf) = (self.local.clone(), self.shelf.clone());
                self.setup.start(i, move || c1.request_repaint(), move || {
                    let r = ai::scan();
                    *lock(&local) = Some(r);
                    lock(&shelf).loaded = false;
                    c2.request_repaint();
                });
            }
        }
        match job.map(|j| j.step) {
            Some(Step::Done(m)) if ram == 0 => line3 = (m, p.ok),
            Some(Step::Failed(m)) => line3 = (m, p.bad),
            _ => {}
        }
        clipped(ui, pos2(c.left(), c.top() + 12.0), w, t.name, semi(14.0), p.text);
        clipped(ui, pos2(c.left(), c.top() + 30.0), w, t.what, reg(12.5), p.dim);
        let r = clipped(ui, pos2(c.left(), c.top() + 47.0), w, &line3.0, reg(12.5), line3.1);
        ui.interact(r, ui.scope_id().with(("raison", i)), Sense::hover()).on_hover_text(line3.0);
    }

    // ------------------------------------------------------------ modèles

    pub fn models_card(&mut self, ui: &mut Ui, b: &Budget) {
        self.text_jobs(ui);
        if self.jump && lock(&self.local).is_some() {
            self.jump = false;
            ui.scroll_to_cursor(Some(Align::TOP));
        }
        let top = ui.cursor().top();
        card(ui, |ui| {
            let p = pal(ui);
            ui.horizontal(|ui| {
                ui.set_min_height(31.0);
                ui.label(RichText::new("Tous les modèles").font(semi(15.0)));
                ui.add_space(8.0);
                segmented(ui, &mut self.source, &[(Source::Ollama, "Ollama"), (Source::Hugging, "Hugging Face")]);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let hint = if self.source == Source::Ollama { "Rechercher un modèle" } else { "Rechercher dans Hugging Face" };
                    search_box(ui, &mut self.model_search, hint);
                });
            });
            match self.source {
                Source::Ollama => self.ollama_list(ui, b),
                Source::Hugging => self.hub_list(ui, b),
            }
            ui.add_space(8.0);
            ui.label(
                RichText::new(format!(
                    "Vitesses estimées à partir du débit mémoire : un ordre de grandeur, pas une promesse. Catalogue Ollama relevé le {}, Hugging Face en direct.\nAbliterated : un modèle modifié pour ne plus refuser de répondre. Ses réponses n'ont plus de garde-fous.",
                    crate::catalogue::CATALOG_DATE
                ))
                .color(p.dim)
                .size(12.5),
            );
        });
        // Une recherche qui réduit la liste ne doit pas faire sauter la page sous la souris.
        ui.add_space((ui.clip_rect().height() - (ui.cursor().top() - top) - 20.0).max(0.0));
    }

    fn context_choice(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.set_min_height(31.0);
            // Une image ou un son n'a pas de conversation.
            if self.source == Source::Hugging || self.usage != ai::MEDIA {
                ui.label(RichText::new("Longueur de conversation").color(pal(ui).dim)).on_hover_text(
                    "Nombre de tokens gardés en mémoire. Plus c'est long, plus il faut de mémoire. 8 000 tokens font environ 12 pages.",
                );
                segmented(ui, &mut self.ctx_k, &[(4.0, "4K"), (8.0, "8K"), (16.0, "16K"), (32.0, "32K"), (64.0, "64K")]);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.checkbox(&mut self.hide, "Seulement ceux qui passent ici");
            });
        });
        ui.add_space(4.0);
    }

    fn ollama_list(&mut self, ui: &mut Ui, b: &Budget) {
        let p = pal(ui);
        ui.horizontal_wrapped(|ui| {
            segmented(ui, &mut self.usage, &[
                (0, "Tous"), (ai::FREE, "Abliterated"), (ai::CHAT, "Discussion"), (ai::CODE, "Code"), (ai::VISION, "Vision"),
                (ai::THINK, "Raisonnement"), (ai::EMBED, "Recherche"), (ai::MEDIA, "Image et son"),
            ]);
        });
        self.context_choice(ui);
        let q = self.model_search.trim().to_lowercase();
        let key = (self.usage, self.ctx_k as u32, self.hide, q.clone(), (b.ram_free * 4.0) as u32);
        if self.cache.key.as_ref() != Some(&key) {
            let words: Vec<&str> = q.split_whitespace().collect();
            let mut v: Rows = ai::catalog()
                .iter()
                .filter(|m| self.usage == 0 || m.uses & self.usage != 0)
                .filter(|m| {
                    let n = format!("{} {}", m.name, m.id).to_lowercase();
                    words.iter().all(|w| n.contains(w))
                })
                .map(|m| (*m, install::with_disk(ai::fit(m, b, self.ctx_k), if m.tool == Tool::Ollama { m.id } else { "" })))
                .filter(|(_, f)| !self.hide || f.level > Level::No)
                .collect();
            v.sort_by(|(a, fa), (c, fc)| {
                fc.level.cmp(&fa.level).then(c.generation.cmp(&a.generation)).then(c.size.total_cmp(&a.size)).then(a.name.cmp(c.name))
            });
            self.cache = Cache { key: Some(key), rows: v };
        }
        let rows = std::mem::take(&mut self.cache.rows);
        let assets = if self.usage == 0 || self.usage == ai::MEDIA { find_assets(&q, b, self.hide) } else { Vec::new() };
        let n = rows.len() + assets.len();
        ui.label(RichText::new(format!("{n} modèle{}", if n > 1 { "s" } else { "" })).color(p.dim).size(13.0));
        ui.spacing_mut().item_spacing.y = 0.0;
        for (m, f) in &rows {
            let tool = match m.tool {
                Tool::Ollama => "Ollama",
                Tool::Strata => "Strata",
            };
            let free = if m.uses & ai::FREE != 0 { ", sans refus" } else { "" };
            let sub = format!("{tool}, {} à télécharger{free}", gb(m.size));
            let (_, br) = line(ui, &Line { name: m.name, sub: &sub, fit: Some(f), min_vram: m.min_vram, note: "", unknown: false }, Sense::hover());
            if let Some(br) = br.filter(|_| f.level > Level::No) {
                let mut u = ui.new_child(UiBuilder::new().id_salt(m.name).max_rect(br));
                self.launch(&mut u, m, "liste");
            }
        }
        self.cache.rows = rows;
        for (a, l) in &assets {
            self.asset_line(ui, a, *l);
        }
        if assets.iter().any(|(a, _)| a.kind == Kind::Music) {
            ui.add_space(6.0);
            music_terms(ui);
        }
    }

    /// Un modèle d'image, de vidéo ou de son, installé et ouvert par CStudio.
    fn asset_line(&mut self, ui: &mut Ui, a: &'static Asset, l: Level) {
        let s = self.desk.studio.clone();
        let here = s.has(a.id).is_some();
        let job = s.job(&a.key()).filter(|j| j.state != State::Done);
        let sub = match &job {
            Some(j) => match &j.state {
                State::Failed(e) => e.clone(),
                _ if j.total > 1 << 20 => format!("{}, {} sur {}", j.note, mem(j.done), mem(j.total)),
                _ => j.note.clone(),
            },
            None if here => format!("CStudio, {}, installé", a.kind.noun()),
            None => format!("CStudio, {}, {} à télécharger", a.kind.noun(), mem(a.size())),
        };
        let fit = Fit { level: l, need: a.need, gpu: 0.0, speed: None, free_up: 0.0, min_vram: false, disk: false };
        let (_, br) = line(ui, &Line { name: a.name, sub: &sub, fit: Some(&fit), min_vram: 0.0, note: a.what, unknown: false }, Sense::hover());
        let Some(br) = br else { return };
        let mut u = ui.new_child(UiBuilder::new().id_salt(a.id).max_rect(br));
        let run = job.as_ref().is_some_and(|j| j.state == State::Run);
        let word = match () {
            _ if run => "Arrêter",
            _ if here => "Ouvrir",
            _ if l == Level::No => return,
            _ if job.is_some() => "Réessayer",
            _ => "Installer",
        };
        if run {
            ui.ctx().request_repaint_after(Duration::from_millis(500));
        }
        if !u.add_sized([BTN, 28.0], Button::new(RichText::new(word).size(12.5))).on_hover_text(a.what).clicked() {
            return;
        }
        if run {
            s.stop_job(&a.key());
        } else if here {
            self.desk.view = match a.kind {
                Kind::Image => View::Image,
                Kind::Video => View::Video,
                Kind::Music | Kind::Song => View::Music,
                _ => View::Voice,
            };
            self.page = Page::Studio;
        } else if let Some(h) = self.hw.get() {
            media::install(&s, a, h.clone());
        }
    }

    fn hub_list(&mut self, ui: &mut Ui, b: &Budget) {
        let p = pal(ui);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            segmented(ui, &mut self.hub_query.sort, &[
                (hf::Sort::Trending, "Tendances"), (hf::Sort::Downloads, "Plus téléchargés"), (hf::Sort::Likes, "Plus aimés"), (hf::Sort::Recent, "Récents"),
            ]);
            ui.add_space(10.0);
            segmented(ui, &mut self.hub_query.task, &[
                ("", "Tous"), ("text-generation", "Texte"), ("image-text-to-text", "Vision"), ("text-to-image", "Image"),
                ("text-to-video", "Vidéo"), ("text-to-speech", "Voix"), ("text-to-audio", "Musique"), ("automatic-speech-recognition", "Transcription"),
            ]);
        });
        // Les modèles d'images et de sons ne sont pas tous en GGUF, et n'ont pas de longueur de conversation.
        let media = hub::is_media(self.hub_query.task);
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.hub_query.free, "Abliterated");
            if media {
                return;
            }
            ui.checkbox(&mut self.hub_query.gguf, "Prêts à lancer (GGUF)").on_hover_text(
                "Le format que lisent Ollama, LM Studio, Jan et Strata. Décoche pour voir toute la base, y compris les modèles à convertir.",
            );
        });
        if !media {
            self.context_choice(ui);
        }

        // Une recherche part quand la saisie s'arrête un instant.
        let mut want = self.hub_query.clone();
        want.text = self.model_search.trim().to_owned();
        want.gguf &= !media;
        if self.hub_typing.0 != want.text {
            self.hub_typing = (want.text.clone(), Instant::now());
        }
        let settled = self.hub_typing.1.elapsed() > Duration::from_millis(400);
        if !settled {
            ui.ctx().request_repaint_after(Duration::from_millis(420));
        }
        let hub = self.hub.clone();
        if lock(&hub).asked.as_ref() != Some(&want) && (settled || lock(&hub).asked.is_none()) {
            {
                let mut g = lock(&hub);
                g.asked = Some(want.clone());
                g.repos.clear();
                g.next = None;
            }
            self.hub_open = None;
            self.hub_fetch(ui.ctx(), want.clone(), None);
        }

        let (repos, next, loading, error) = {
            let g = lock(&hub);
            (g.repos.clone(), g.next.clone(), g.loading, g.error.clone())
        };
        ui.spacing_mut().item_spacing.y = 0.0;
        // D'abord ceux que CStudio connaît déjà : un clic suffit, et tout ce qu'il faut vient avec.
        let words = want.text.to_lowercase();
        let known: Vec<_> = hub::starters(want.task).filter(|a| format!("{} {}", a.name, a.what).to_lowercase().contains(&words)).map(|a| (a, a.level(b))).filter(|x| !self.hide || x.1 > Level::No).collect();
        if !known.is_empty() {
            ui.add_space(8.0);
            ui.label(RichText::new("Prêts à installer").font(semi(14.0)).color(p.ok));
            ui.add_space(6.0);
            for (a, l) in &known {
                self.asset_line(ui, a, *l);
            }
            ui.add_space(14.0);
            ui.label(RichText::new("Dans Hugging Face").font(semi(14.0)));
            ui.add_space(6.0);
        }
        let mut shown = 0;
        for r in &repos {
            let mut small = "";
            let media = hub::is_media(&r.task);
            let fit = r.params.filter(|_| !media).map(|(t, a)| {
                let uses = if r.gguf { ai::CHAT } else { ai::OTHER };
                let at = |k: f32| ai::estimate(&Spec { params: t, active: a, size: t * k, uses, min_vram: 0.0, overhead: 0.4 }, b, self.ctx_k);
                // Compression courante : environ 0,6 octet par paramètre. Sinon la plus forte encore correcte.
                let f = at(0.6);
                let g = at(0.38);
                if f.level == Level::No && g.level > Level::No {
                    small = ", très compressé";
                    g
                } else {
                    f
                }
            }).map(|f| install::with_disk(f, &r.id));
            if self.hide && fit.is_some_and(|f| f.level == Level::No) {
                continue;
            }
            shown += 1;
            let lock_ = if r.gated { ", accès sur demande" } else { "" };
            let sub = format!("{}, {} téléchargements, {} j'aime{lock_}", task_fr(&r.task), count(r.downloads), count(r.likes));
            let sub = if r.gguf && !small.is_empty() {
                format!("{}, {} téléchargements{small}", task_fr(&r.task), count(r.downloads))
            } else {
                sub
            };
            let fit = fit.filter(|_| r.gguf);
            let opens = r.gguf || media;
            let open = self.hub_open.as_deref() == Some(&r.id);
            let (resp, br) = line(ui, &Line { name: &r.id, sub: &sub, fit: fit.as_ref(), min_vram: 0.0, note: "", unknown: r.gguf && !media }, Sense::click());
            let mut toggle = resp.clicked();
            if let Some(br) = br {
                let mut u = ui.new_child(UiBuilder::new().id_salt(&r.id).max_rect(br));
                if opens {
                    toggle |= u.add_sized(br.size(), Button::new(RichText::new(if open { "Refermer" } else { "Voir les versions" }).size(12.5))).clicked();
                } else if u.add_sized(br.size(), Button::new(RichText::new("Ouvrir la page").size(12.5))).clicked() {
                    toggle = false;
                    ui.ctx().open_url(OpenUrl::new_tab(format!("https://huggingface.co/{}", r.id)));
                }
            }
            if toggle && opens {
                self.hub_open = (!open).then(|| r.id.clone());
            }
            if self.hub_open.as_deref() == Some(&r.id) {
                if media { self.offers(ui, r, b) } else { self.versions(ui, r, b) }
            }
        }
        ui.spacing_mut().item_spacing.y = 8.0;
        ui.add_space(8.0);
        if let Some(e) = error {
            ui.label(RichText::new(e).color(p.bad));
            if ui.button("Réessayer").clicked() {
                lock(&hub).asked = None;
            }
        } else if loading {
            ui.label(RichText::new("Recherche dans Hugging Face").color(p.dim));
        } else if repos.is_empty() {
            ui.label(RichText::new("Aucun modèle ne correspond à cette recherche.").color(p.dim));
        } else if let Some(n) = next {
            if shown == 0 {
                ui.label(RichText::new("Rien de cette page ne passe sur ta machine.").color(p.dim));
            }
            if ui.button("Charger la suite").clicked() {
                let q = lock(&hub).asked.clone();
                if let Some(q) = q {
                    self.hub_fetch(ui.ctx(), q, Some(n));
                }
            }
        }
    }

    fn hub_fetch(&self, ctx: &Context, q: Query, next: Option<String>) {
        let (hub, c) = (self.hub.clone(), ctx.clone());
        {
            let mut g = lock(&hub);
            g.loading = true;
            g.error = None;
        }
        let _ = std::thread::Builder::new().name("huggingface".into()).spawn(move || {
            let r = hf::search(&q, next.as_deref());
            let mut g = lock(&hub);
            // Une recherche plus récente est partie entre-temps : cette réponse ne compte plus.
            if g.asked.as_ref() == Some(&q) {
                g.loading = false;
                match r {
                    Ok((v, n)) => {
                        for x in v {
                            if !g.repos.iter().any(|y| y.id == x.id) {
                                g.repos.push(x);
                            }
                        }
                        g.next = n;
                    }
                    Err(e) => g.error = Some(e),
                }
            }
            drop(g);
            c.request_repaint();
        });
    }

    /// Ce que contient un dépôt d'images, de vidéos ou de sons, installable d'un clic quand CStudio sait le lancer.
    fn offers(&mut self, ui: &mut Ui, r: &Repo, b: &Budget) {
        let p = pal(ui);
        let hub = self.hub.clone();
        let state = lock(&hub).offers.get(&r.id).cloned();
        let page = format!("https://huggingface.co/{}", r.id);
        Frame::new().fill(p.bg).corner_radius(8).inner_margin(Margin::symmetric(14, 8)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            // Le dépôt d'origine d'un modèle du catalogue : sa version prête suffit.
            let ready = hub::ready(&r.id);
            for a in &ready {
                self.asset_line(ui, a, a.level(b));
            }
            match state {
                Some(Some(Err(_))) if !ready.is_empty() => {}
                _ if r.gated && !ready.is_empty() => {}
                _ if r.gated => {
                    ui.label(RichText::new("L'auteur demande un compte Hugging Face pour ce modèle.").color(p.dim));
                }
                None => {
                    lock(&hub).offers.insert(r.id.clone(), None);
                    let (hub, id, c) = (hub.clone(), r.id.clone(), ui.ctx().clone());
                    std::thread::spawn(move || {
                        let f = hub::look(&id);
                        lock(&hub).offers.insert(id, Some(f));
                        c.request_repaint();
                    });
                    ui.label(RichText::new("Lecture du dépôt").color(p.dim));
                }
                Some(None) => {
                    ui.label(RichText::new("Lecture du dépôt").color(p.dim));
                }
                Some(Some(Err(e))) => {
                    ui.label(RichText::new(e).color(p.bad));
                    if ui.button("Réessayer").clicked() {
                        lock(&hub).offers.remove(&r.id);
                    }
                }
                Some(Some(Ok(v))) => {
                    for o in v.iter() {
                        if let Ok(m) = &o.model
                            && !ready.iter().any(|a| a.files[0].3 == m.files[0].3)
                        {
                            self.offer_line(ui, m, b);
                        }
                    }
                    // Une seule explication suffit quand rien ne s'installe.
                    if ready.is_empty() && v.iter().all(|o| o.model.is_err()) {
                        let why = v.iter().find_map(|o| o.model.as_ref().err()).copied().unwrap_or("Aucun fichier de ce dépôt n'est dans un format que CStudio sait lancer.");
                        ui.label(RichText::new(why).color(p.dim));
                    }
                }
            }
            ui.add_space(6.0);
            if ui.link("Voir la page du modèle").clicked() {
                ui.ctx().open_url(OpenUrl::new_tab(&page));
            }
        });
        ui.add_space(8.0);
    }

    fn offer_line(&mut self, ui: &mut Ui, m: &hub::Saved, b: &Budget) {
        // Le même fichier est peut-être déjà dans le catalogue, ou déjà en cours d'installation.
        if let Some(a) = media::asset(&m.id).or_else(|| ASSETS.iter().find(|a| a.files[0].3 == m.files[0].3)) {
            return self.asset_line(ui, a, a.level(b));
        }
        let l = media::level(m.kind, m.need, b);
        let size: u64 = m.files.iter().map(|f| f.2).sum();
        let more = if m.files.len() > 1 { " en tout" } else { "" };
        let sub = format!("CStudio, {}, {} à télécharger{more}", m.kind.noun(), mem(size));
        let fit = Fit { level: l, need: m.need, gpu: 0.0, speed: None, free_up: 0.0, min_vram: false, disk: false };
        let (_, br) = line(ui, &Line { name: &m.name, sub: &sub, fit: Some(&fit), min_vram: 0.0, note: &m.what, unknown: false }, Sense::hover());
        let (Some(br), Some(h), true) = (br, self.hw.get(), l > Level::No) else { return };
        let mut u = ui.new_child(UiBuilder::new().id_salt(&m.id).max_rect(br));
        if u.add_sized([BTN, 28.0], Button::new(RichText::new("Installer").size(12.5))).on_hover_text(&m.what).clicked() {
            hub::install(&self.desk.studio, m, h.clone());
        }
    }

    fn versions(&mut self, ui: &mut Ui, r: &Repo, b: &Budget) {
        let p = pal(ui);
        let hub = self.hub.clone();
        let state = lock(&hub).files.get(&r.id).cloned();
        let page = format!("https://huggingface.co/{}", r.id);
        Frame::new().fill(p.bg).corner_radius(8).inner_margin(Margin::symmetric(14, 8)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let v = match state {
                None => {
                    lock(&hub).files.insert(r.id.clone(), None);
                    let (hub, id, c) = (hub.clone(), r.id.clone(), ui.ctx().clone());
                    std::thread::spawn(move || {
                        let f = hf::files(&id);
                        lock(&hub).files.insert(id, Some(f));
                        c.request_repaint();
                    });
                    ui.label(RichText::new("Lecture des versions").color(p.dim));
                    return;
                }
                Some(None) => {
                    ui.label(RichText::new("Lecture des versions").color(p.dim));
                    return;
                }
                Some(Some(Err(e))) => {
                    ui.label(RichText::new(e).color(p.bad));
                    if ui.button("Réessayer").clicked() {
                        lock(&hub).files.remove(&r.id);
                    }
                    return;
                }
                Some(Some(Ok(v))) => v,
            };
            if v.is_empty() {
                ui.label(RichText::new("Aucun fichier prêt à lancer dans ce dépôt.").color(p.dim));
            }
            let fits: Vec<Fit> = v
                .iter()
                .map(|q| {
                    let (t, a) = r.params.unwrap_or((q.size / 0.6, q.size / 0.6));
                    install::with_disk(ai::estimate(&Spec { params: t, active: a, size: q.size, uses: ai::CHAT, min_vram: 0.0, overhead: 0.4 }, b, self.ctx_k), if q.files.len() == 1 { &r.id } else { "" })
                })
                .collect();
            // La plus grosse version encore agréable est la meilleure en qualité.
            let best = (0..v.len()).filter(|i| fits[*i].level >= Level::Ok).max_by(|a, c| v[*a].size.total_cmp(&v[*c].size));
            for (i, (q, f)) in v.iter().zip(&fits).enumerate() {
                let parts = if q.parts > 1 { format!(", en {} fichiers", q.parts) } else { String::new() };
                let star = if best == Some(i) { ", conseillée ici" } else { "" };
                let sub = format!("{} à télécharger{parts}{star}", gb(q.size));
                let (_, br) = line(ui, &Line { name: &q.name, sub: &sub, fit: Some(f), min_vram: 0.0, note: "", unknown: false }, Sense::hover());
                let Some(br) = br.filter(|_| f.level > Level::No) else { continue };
                let mut u = ui.new_child(UiBuilder::new().id_salt((&r.id, i)).max_rect(br));
                let hw = self.hw.clone();
                match hw.get() {
                    Some(h) if !r.gated && !q.files.is_empty() => {
                        u.set_min_size(br.size());
                        self.install_button(&mut u, &Item::hub(&r.id, q), f, h, b);
                    }
                    _ => {
                        let b = Button::new(RichText::new("Ouvrir la page").size(12.5));
                        if u.add_sized(br.size(), b).on_hover_text("L'auteur demande un compte Hugging Face pour ce modèle.").clicked() {
                            ui.ctx().open_url(OpenUrl::new_tab(format!("{page}/tree/main")));
                        }
                    }
                }
            }
            ui.add_space(6.0);
            if ui.link("Voir la page du modèle").clicked() {
                ui.ctx().open_url(OpenUrl::new_tab(&page));
            }
        });
        ui.add_space(8.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_come_from_cstudio() {
        let b = Budget { vram: 1.6, ram: 11.0, ram_free: 7.0, ram_bw: 30.0, gpu_bw: 80.0 };
        let names = |q: &str| find_assets(q, &b, true).iter().map(|x| x.0.id).collect::<Vec<_>>();
        assert_eq!(names("").len(), ASSETS.len());
        assert_eq!(names("whisper").len(), 3);
        assert!(names("image").contains(&"dreamshaper") && names("vidéo").contains(&"wan-5b") && names("rien de tel").is_empty());
    }
}
