//! Page « Voix » : lecture d'un texte, voix personnelles et nettoyage d'un enregistrement.

use super::studio_page::{heard, row, small};
use super::*;
use crate::studio::docs;
use crate::studio::media;
use crate::studio::reader::{self, How};
use crate::studio::voice::{self, From, Mic};
use crate::studio::{State, lock};
use cstudio::script::MOODS;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Ce que deviendra le prochain fichier choisi ou glissé dans la page.
#[derive(Clone, Copy, PartialEq, Default)]
pub enum Aim {
    #[default]
    Listen,
    Learn,
    Clean,
    /// Un morceau à prolonger.
    Extend,
    /// Un document à lire.
    Script,
}

#[derive(Default)]
pub struct VoiceDesk {
    pub aim: Aim,
    say: String,
    /// Le texte d'un document, une fois lu.
    text: Arc<Mutex<Option<Result<String, String>>>>,
    /// Créer le fichier sans le faire entendre.
    quiet: bool,
    /// La voix préparée pendant la saisie, et quand.
    warm: Option<(String, Instant)>,
    name: String,
    /// L'utilisateur affirme avoir le droit d'imiter cette voix.
    agreed: bool,
    mic: Option<Mic>,
    /// Voix personnelles, relues quand une création se termine.
    mine: Option<Vec<voice::Own>>,
    busy: bool,
}

/// Une phrase riche en sons différents, à lire pendant l'enregistrement.
const READ: &str = "« Ce matin, un vieux jardinier longeait le quai avec sa brouette grinçante. Il s'arrêta devant la fontaine, but une gorgée d'eau fraîche, puis demanda en souriant : pourquoi les oiseaux chantent-ils plus fort quand il pleut ? Personne ne sut répondre, alors il haussa les épaules et reprit tranquillement son chemin. »";

/// Ce que dit une voix quand on l'essaie.
const TRY: &str = "Bonjour ! Voici ma voix. Je peux lire un message, une histoire ou un livre entier.";

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
}

/// 12 430, avec une espace insécable.
fn thousands(n: usize) -> String {
    let s = n.to_string();
    s.bytes().enumerate().fold(String::new(), |mut o, (i, b)| {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            o.push('\u{a0}');
        }
        o.push(b as char);
        o
    })
}

impl App {
    pub fn own_voices(&mut self) -> Vec<voice::Own> {
        let v = &mut self.desk.own;
        let busy = self.desk.studio.running("ma-voix");
        if v.mine.is_none() || v.busy && !busy {
            v.mine = Some(voice::list());
        }
        v.busy = busy;
        v.mine.clone().unwrap_or_default()
    }

    /// Un fichier son arrive dans la page « Musique » : une voix pour chanter, ou un morceau à prolonger.
    pub fn take_tune(&mut self, f: PathBuf) {
        let v = &mut self.desk.own;
        let learn = v.aim == Aim::Learn || v.agreed && !v.name.trim().is_empty();
        v.aim = Aim::Listen;
        if learn { self.learn_voice(From::File(f)) } else { self.take_song(&f) }
    }

    /// Un fichier son arrive dans la page « Voix ».
    pub fn take_sound(&mut self, f: PathBuf) {
        let s = self.desk.studio.clone();
        let v = &mut self.desk.own;
        let aim = std::mem::take(&mut v.aim);
        let written = f.extension().is_some_and(|e| ["txt", "md", "pdf", "docx", "odt", "rtf", "html"].iter().any(|x| e.eq_ignore_ascii_case(x)));
        if aim == Aim::Script || written {
            let (to, ctx) = (v.text.clone(), s.0.ctx.clone());
            std::thread::spawn(move || {
                *lock(&to) = Some(docs::read(&f));
                ctx.request_repaint();
            });
            return;
        }
        match aim {
            // Une voix nommée et autorisée attend son enregistrement : le fichier glissé est pour elle.
            Aim::Listen if v.agreed && !v.name.trim().is_empty() => self.learn_voice(From::File(f)),
            Aim::Listen => media::listen(&s, self.listener(), f),
            Aim::Clean => voice::polish(&s, f),
            Aim::Extend => self.take_song(&f),
            Aim::Learn => self.learn_voice(From::File(f)),
            Aim::Script => {}
        }
    }

    fn learn_voice(&mut self, from: From) {
        let v = &mut self.desk.own;
        if v.agreed && !v.name.trim().is_empty() {
            voice::learn(&self.desk.studio, std::mem::take(&mut v.name), from);
            v.agreed = false; // une nouvelle voix, un nouvel accord
        }
    }

    pub fn read_card(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        let s = self.desk.studio.clone();
        let own = self.own_voices(); // relues quand une nouvelle voix vient d'être créée
        let list = voice::choices_of(&s, own);
        let Some(first) = list.first() else { return };
        let now = s.settings();
        let (id, name, what) = list.iter().find(|v| v.0 == now.voice).unwrap_or(first).clone();
        let mine = self.desk.own.mine.iter().flatten().find(|o| o.id == id).cloned();
        // Les voix légères n'ont ni émotions ni intonation.
        let natural = s.has(reader::MODEL).is_some() && media::asset(&id).is_none();
        let fed = lock(&self.desk.own.text).take();
        if let Some(r) = fed {
            match r {
                Ok(x) => self.desk.own.say = x,
                Err(e) => *lock(&self.toast) = Some((e, Instant::now())),
            }
        }
        card(ui, |ui| {
            ui.label(RichText::new("Faire lire un texte").font(semi(15.0)));
            let field = Id::unique("texte à lire");
            let hint = if natural { "Écris ou colle ton texte, même très long. Place une émotion devant ce qu'elle doit changer." } else { "Écris ou colle le texte à lire" };
            let mut typed = false;
            ScrollArea::vertical().id_salt("lecture").max_height(260.0).show(ui, |ui| {
                let w = TextEdit::multiline(&mut self.desk.own.say).id(field).desired_rows(if natural { 7 } else { 3 }).desired_width(f32::INFINITY).background_color(p.bg);
                typed = ui.add(w.hint_text(RichText::new(hint).color(p.dim))).changed();
            });
            if typed && natural && self.desk.own.warm.as_ref().is_none_or(|(v, t)| *v != id || t.elapsed().as_secs() > 120) {
                self.desk.own.warm = Some((id.clone(), Instant::now()));
                reader::warm(&s, id.clone());
            }
            if natural {
                self.tags(ui, field);
            }
            ui.horizontal(|ui| {
                ui.set_min_height(31.0);
                ui.label("Voix");
                ComboBox::from_id_salt("voix").selected_text(format!("{name}, {what}")).width(270.0).height(420.0).show_ui(ui, |ui| {
                    for (v, n, what) in &list {
                        if ui.selectable_label(*v == id, format!("{n}, {what}")).clicked() {
                            s.change(|s| s.voice = v.clone());
                        }
                    }
                });
                if natural && ui.add_enabled(!s.running("voix"), Button::new("Essayer")).on_hover_text("Une courte phrase avec cette voix").clicked() {
                    let how = How { speed: now.pace, tone: now.tone, ..Default::default() };
                    reader::read(&s, id.clone(), TRY.into(), how, true);
                }
                if ui.add_enabled(self.desk.own.text.lock().is_ok(), Button::new("Ouvrir un document")).on_hover_text("Un texte, un PDF ou un document Word").clicked() {
                    self.desk.own.aim = Aim::Script;
                    self.desk.choose(false);
                }
            });
            let (mut pace, mut tone) = (now.pace, now.tone);
            ui.horizontal(|ui| {
                ui.set_min_height(31.0);
                if mine.is_none() || natural {
                    ui.label("Vitesse");
                    ui.add(Slider::new(&mut pace, 0.6..=1.6).step_by(0.05).custom_formatter(|v, _| format!("× {v:.2}").replace('.', ",")));
                }
                if natural {
                    ui.add_space(10.0);
                    ui.label("Intonation");
                    let word = |v: f64| if v < -0.6 { "très posée" } else if v < -0.15 { "posée" } else if v <= 0.15 { "naturelle" } else if v <= 0.6 { "vivante" } else { "très vivante" };
                    ui.add(Slider::new(&mut tone, -1.0..=1.0).step_by(0.1).custom_formatter(move |v, _| word(v).into()));
                }
            });
            if (pace, tone) != (now.pace, now.tone) {
                s.change(|s| (s.pace, s.tone) = (pace, tone));
            }
            let v = &mut self.desk.own;
            let many = v.say.chars().count();
            ui.horizontal(|ui| {
                ui.set_min_height(31.0);
                if natural {
                    ui.checkbox(&mut v.quiet, "Créer le fichier sans l'écouter");
                }
                if many > 0 {
                    // Quatorze caractères par seconde, mesuré sur nos voix.
                    let secs = many as f32 / 14.0 / pace;
                    let long = if secs < 90.0 { format!("{secs:.0} s") } else { format!("{:.0} min", secs / 60.0) };
                    small(ui, format!("{} caractères, environ {long} de son", thousands(many)), p.dim);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let most = if natural { reader::MOST } else { 25_000 };
                    let ok = !v.say.trim().is_empty() && !s.running("voix") && many <= most;
                    let b = Button::new(RichText::new(if v.quiet && natural { "Créer le son" } else { "Lire à voix haute" }).color(p.bg)).fill(if ok { p.brand } else { p.dim });
                    if ui.add_enabled(ok, b).on_disabled_hover_text(format!("{} caractères au plus à la fois.", thousands(most))).clicked() {
                        match mine {
                            _ if natural => reader::read(&s, id.clone(), v.say.clone(), How { speed: pace, tone, ..Default::default() }, !v.quiet),
                            Some(o) => voice::speak(&s, o, v.say.clone()),
                            None => media::speak(&s, id.clone(), v.say.clone(), pace),
                        }
                    }
                });
            });
            self.job_line(ui, "voix");
            if let Some(j) = s.job("voix").filter(|j| j.state == State::Done)
                && let Some((path, time)) = j.note.split_once('\n')
            {
                heard(ui, Path::new(path), time);
            }
        });
        ui.add_space(4.0);
    }

    /// Les balises : un clic en place une devant la sélection, ou là où se trouve le curseur.
    fn tags(&mut self, ui: &mut Ui, field: Id) {
        let p = pal(ui);
        let mut put = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            let all = MOODS.iter().map(|m| (m.name, "")).chain([("normal", "Revient à la voix naturelle"), ("pause 1s", "Un silence, de la durée que tu veux"), ("lent", ""), ("rapide", "")]);
            for (tag, why) in all {
                let b = Button::new(RichText::new(capital(tag)).size(12.5)).fill(p.track).corner_radius(13);
                let mut r = ui.add(b);
                if !why.is_empty() {
                    r = r.on_hover_text(why);
                }
                if r.clicked() {
                    put = Some(tag);
                }
            }
        });
        let Some(tag) = put else { return };
        let say = &mut self.desk.own.say;
        let mut state = TextEdit::load_state(ui.ctx(), field).unwrap_or_default();
        let many = say.chars().count();
        let (a, b) = state.cursor.char_range().map_or((many, many), |r| {
            let r = r.as_sorted_char_range();
            (usize::from(r.start).min(many), usize::from(r.end).min(many))
        });
        // Au milieu d'un mot, la balise se place devant lui ; collée à la fin d'un mot, elle s'en écarte.
        let all: Vec<char> = say.chars().collect();
        let glued = a == b && a > 0 && !all[a - 1].is_whitespace();
        let back = if glued && all.get(a).is_some_and(|c| c.is_alphanumeric()) { all[..a].iter().rev().take_while(|c| !c.is_whitespace()).count() } else { 0 };
        let (a, b) = (a - back, b - back);
        let at = |n: usize| say.char_indices().nth(n).map_or(say.len(), |c| c.0);
        let (x, y) = (at(a), at(b));
        let mut text = format!("{}[{tag}] ", if glued && back == 0 { " " } else { "" });
        let after = a + text.chars().count() + (b - a);
        text += &say[x..y];
        if b > a && !tag.starts_with("pause") && tag != "normal" {
            text += " [normal]";
        }
        say.replace_range(x..y, &text);
        state.cursor.set_char_range(Some(text::CCursorRange::one(text::CCursor::new(after))));
        state.store(ui.ctx(), field);
        ui.memory_mut(|m| m.request_focus(field));
    }

    pub fn own_card(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        let s = self.desk.studio.clone();
        if [voice::MODEL, reader::MODEL, crate::studio::song::MODEL].iter().all(|m| s.has(m).is_none()) {
            return;
        }
        let mine = self.own_voices();
        card(ui, |ui| {
            ui.label(RichText::new("Mes voix").font(semi(15.0)));
            for o in &mine {
                row(ui, &o.name, "", p.dim, 260.0, |ui| {
                    self.erase_button(ui, &o.id, |app| {
                        if let Err(e) = voice::remove(o) {
                            *lock(&app.toast) = Some((e, Instant::now()));
                        }
                        app.desk.own.mine = None;
                    });
                    if ui.button("Écouter l'original").clicked() {
                        media::play(&o.sample());
                    }
                });
            }
            if self.desk.own.mic.is_some() {
                self.recording(ui);
                return;
            }
            small(ui, "Dix à vingt secondes de parole suffisent, au micro ou depuis un fichier. Tout reste sur cet ordinateur.", p.dim);
            let v = &mut self.desk.own;
            ui.horizontal(|ui| {
                ui.add(TextEdit::singleline(&mut v.name).desired_width(200.0).background_color(p.bg).char_limit(40).hint_text(RichText::new("Nom de la voix").color(p.dim)));
                ui.checkbox(&mut v.agreed, "C'est ma voix, ou la personne m'a donné son accord");
            });
            let ok = v.agreed && !v.name.trim().is_empty() && !s.running("ma-voix");
            ui.horizontal(|ui| {
                let why = "Donne un nom à la voix et confirme l'accord de la personne.";
                let b = Button::new(RichText::new("Enregistrer au micro").color(p.bg)).fill(if ok { p.brand } else { p.dim });
                if ui.add_enabled(ok, b).on_disabled_hover_text(why).clicked() {
                    media::silence();
                    self.desk.own.mic = Some(Mic::start());
                }
                if ui.add_enabled(ok, Button::new("Choisir un fichier")).on_disabled_hover_text(why).clicked() {
                    self.desk.own.aim = Aim::Learn;
                    self.desk.choose(false);
                }
            });
            self.job_line(ui, "ma-voix");
            if let Some(j) = s.job("ma-voix").filter(|j| j.state == State::Done) {
                small(ui, &j.note, p.ok);
            }
        });
        ui.add_space(4.0);
    }

    fn recording(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        let Some(m) = &self.desk.own.mic else { return };
        ui.ctx().request_repaint_after(Duration::from_millis(50));
        ui.label(RichText::new("Lis ce texte à voix haute, comme si tu parlais à quelqu'un.").size(13.0));
        ui.label(RichText::new(READ).size(15.0));
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 6.0), Sense::hover());
        let l = m.level();
        // Rouge : le micro sature et la voix sera déformée.
        bar(ui.painter(), r, l.sqrt(), p.track, if l > 0.98 { p.bad } else { p.brand });
        let (secs, over) = (m.secs(), m.over());
        let (mut end, mut drop) = (over, false);
        ui.horizontal(|ui| {
            small(ui, format!("{secs:.0} s sur {:.0}", voice::LONGEST), p.dim);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let ok = secs > voice::SHORTEST;
                let b = Button::new(RichText::new("Terminer").color(p.bg)).fill(if ok { p.brand } else { p.dim });
                end |= ui.add_enabled(ok, b).clicked();
                drop = ui.button("Annuler").clicked();
            });
        });
        if (end || drop)
            && let Some(m) = self.desk.own.mic.take()
        {
            match m.finish() {
                _ if drop => {}
                Ok(v) => self.learn_voice(From::Mic(v)),
                Err(e) => *lock(&self.toast) = Some((e, Instant::now())),
            }
        }
    }

    pub fn clean_card(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        let s = self.desk.studio.clone();
        if s.has(voice::CLEANER).is_none() {
            return;
        }
        card(ui, |ui| {
            ui.label(RichText::new("Nettoyer un enregistrement").font(semi(15.0)));
            ui.horizontal(|ui| {
                small(ui, "Retire le souffle et les bruits de fond d'un son ou d'une vidéo, vingt minutes au plus.", p.dim);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add_enabled(!s.running("nettoyage-son"), Button::new("Choisir un fichier")).clicked() {
                        self.desk.own.aim = Aim::Clean;
                        self.desk.choose(false);
                    }
                });
            });
            self.job_line(ui, "nettoyage-son");
            if let Some(j) = s.job("nettoyage-son").filter(|j| j.state == State::Done)
                && let Some((path, time)) = j.note.split_once('\n')
            {
                heard(ui, Path::new(path), time);
            }
        });
        ui.add_space(4.0);
    }
}
