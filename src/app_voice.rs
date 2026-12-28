//! Page « Sons » : lecture d'un texte, voix personnelles et nettoyage d'un enregistrement.

use super::studio_page::{heard, row, small};
use super::*;
use crate::studio::media::{self, ASSETS, Kind};
use crate::studio::voice::{self, From, Mic};
use crate::studio::{State, lock};
use std::path::{Path, PathBuf};

/// Ce que deviendra le prochain fichier choisi ou glissé dans la page.
#[derive(Clone, Copy, PartialEq, Default)]
pub enum Aim {
    #[default]
    Listen,
    Learn,
    Clean,
    /// Un morceau à prolonger.
    Extend,
}

#[derive(Default)]
pub struct VoiceDesk {
    pub aim: Aim,
    say: String,
    pace: Option<f32>,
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

impl App {
    fn own_voices(&mut self) -> Vec<voice::Own> {
        let v = &mut self.desk.own;
        let busy = self.desk.studio.running("ma-voix");
        if v.mine.is_none() || v.busy && !busy {
            v.mine = Some(voice::list());
        }
        v.busy = busy;
        v.mine.clone().unwrap_or_default()
    }

    /// Un fichier son arrive dans la page.
    pub fn take_sound(&mut self, f: PathBuf) {
        let s = self.desk.studio.clone();
        let v = &mut self.desk.own;
        match std::mem::take(&mut v.aim) {
            // Une voix nommée et autorisée attend son enregistrement : le fichier glissé est pour elle.
            Aim::Listen if v.agreed && !v.name.trim().is_empty() => self.learn_voice(From::File(f)),
            Aim::Listen => media::listen(&s, self.listener(), f),
            Aim::Clean => voice::polish(&s, f),
            Aim::Extend => self.take_song(&f),
            Aim::Learn => self.learn_voice(From::File(f)),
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
        let own = if s.has(voice::MODEL).is_some() { self.own_voices() } else { vec![] };
        let list: Vec<(String, String)> =
            own.iter().map(|o| (o.id.clone(), o.name.clone())).chain(ASSETS.iter().filter(|a| a.kind == Kind::Voice && s.has(a.id).is_some()).map(|a| (a.id.into(), a.name.into()))).collect();
        let Some(first) = list.first() else { return };
        let wanted = s.settings().voice;
        let (id, name) = list.iter().find(|v| v.0 == wanted).unwrap_or(first).clone();
        let mine = own.into_iter().find(|o| o.id == id);
        card(ui, |ui| {
            ui.label(RichText::new("Faire lire un texte").font(semi(15.0)));
            ui.add(TextEdit::multiline(&mut self.desk.own.say).desired_rows(3).desired_width(f32::INFINITY).hint_text(RichText::new("Écris ou colle le texte à lire").color(p.dim)));
            ui.horizontal(|ui| {
                ComboBox::from_id_salt("voix").selected_text(name).show_ui(ui, |ui| {
                    for (v, n) in &list {
                        if ui.selectable_label(*v == id, n).clicked() {
                            s.change(|s| s.voice = v.clone());
                        }
                    }
                });
                let mut pace = self.desk.own.pace.unwrap_or(1.0);
                if mine.is_none() {
                    segmented(ui, &mut pace, &[(0.8, "Lent"), (1.0, "Normal"), (1.25, "Rapide")]);
                    self.desk.own.pace = Some(pace);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let say = &self.desk.own.say;
                    let ok = !say.trim().is_empty() && !s.running("voix") && say.len() < 25_000;
                    let b = Button::new(RichText::new("Lire à voix haute").color(p.bg)).fill(if ok { p.brand } else { p.dim });
                    if ui.add_enabled(ok, b).on_disabled_hover_text("25 000 caractères au plus à la fois.").clicked() {
                        match &mine {
                            Some(o) => voice::speak(&s, o.clone(), say.clone()),
                            None => media::speak(&s, id.clone(), say.clone(), pace),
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

    pub fn own_card(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        let s = self.desk.studio.clone();
        if s.has(voice::MODEL).is_none() {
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
                ui.add(TextEdit::singleline(&mut v.name).desired_width(200.0).char_limit(40).hint_text(RichText::new("Nom de la voix").color(p.dim)));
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
