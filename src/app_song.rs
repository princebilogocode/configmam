//! Page « Musique » : écrire une chanson et la faire chanter, puis retrouver, refaire ou reprendre les précédentes.

use super::studio_page::{chosen_model, heard, row, small};
use super::*;
use crate::studio::media::{self, Kind};
use crate::studio::song::{self, LANGUAGES, Order, STYLES, Singer, Track};
use crate::studio::{State, lock};
use cstudio::sing::{self, Sheet};
use std::path::Path;

pub struct SongDesk {
    title: String,
    idea: String,
    lyrics: String,
    /// Faux : un morceau sans voix.
    sung: bool,
    picked: [bool; STYLES.len()],
    more: String,
    singer: Singer,
    language: String,
    /// 0 : au choix du modèle.
    secs: u32,
    enrich: bool,
    band: String,
    /// La carte des voix est ouverte sous le choix de la voix.
    adding: bool,
    draft: song::Draft,
    writing: bool,
    singing: bool,
    tracks: Option<Vec<Track>>,
    /// Chanson dont on lit les paroles.
    open: Option<std::path::PathBuf>,
}
impl Default for SongDesk {
    fn default() -> Self {
        SongDesk {
            title: String::new(),
            idea: String::new(),
            lyrics: String::new(),
            sung: true,
            picked: [false; STYLES.len()],
            more: String::new(),
            singer: Singer::Any,
            language: "fr".into(),
            secs: 0,
            enrich: true,
            band: String::new(),
            adding: false,
            draft: Default::default(),
            writing: false,
            singing: false,
            tracks: None,
            open: None,
        }
    }
}
impl SongDesk {
    /// Le style en clair, pour la personne et pour qui écrit les paroles.
    fn plain(&self) -> String {
        let v: Vec<&str> = STYLES.iter().zip(&self.picked).filter(|x| *x.1).map(|x| x.0.0).chain(Some(self.more.trim()).filter(|m| !m.is_empty())).collect();
        v.join(", ")
    }
    fn style(&self) -> String {
        let v: Vec<&str> = STYLES.iter().zip(&self.picked).filter(|x| *x.1).map(|x| x.0.1).chain(Some(self.more.trim()).filter(|m| !m.is_empty())).collect();
        v.join(", ")
    }
    fn order(&self) -> Order {
        let lyrics = if self.sung { self.lyrics.clone() } else { String::new() };
        let singer = if self.sung { self.singer.clone() } else { Singer::Any };
        let language = if self.sung { self.language.clone() } else { String::new() };
        let sheet = Sheet { style: self.style(), lyrics, language, secs: self.secs, ..Sheet::default() };
        Order { model: self.band.clone(), title: self.title.clone(), sheet, singer, seed: super::music_page::seed(), enrich: self.enrich }
    }
}

/// Des étiquettes à cocher, qui passent à la ligne.
fn chips(ui: &mut Ui, on: &mut [bool; STYLES.len()]) {
    let p = pal(ui);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        for ((name, _), on) in STYLES.iter().zip(on) {
            let b = Button::new(RichText::new(*name).size(13.0).color(if *on { p.bg } else { p.text })).fill(if *on { p.brand } else { p.track }).corner_radius(14);
            if ui.add(b).clicked() {
                *on = !*on;
            }
        }
    });
}

impl App {
    pub fn song_view(&mut self, ui: &mut Ui, h: &Hw) {
        let s = self.desk.studio.clone();
        let have = song::can(&s).is_some();
        if have {
            self.song_card(ui);
            if self.desk.song.adding {
                self.own_card(ui);
            }
            if s.has(song::SWAP).is_none() && (self.desk.song.adding || matches!(self.desk.song.singer, Singer::Own(_))) {
                self.asset_card(ui, h, Kind::Swap, "Pour chanter avec ta voix");
            }
            self.tracks_card(ui);
        } else {
            self.asset_card(ui, h, Kind::Song, "Chansons avec paroles");
        }
        self.music_card(ui, h);
        if have {
            self.asset_card(ui, h, Kind::Song, "Modèles de chansons");
            self.asset_card(ui, h, Kind::Swap, "Ta voix dans les chansons");
        }
        self.asset_card(ui, h, Kind::Music, "Musique et bruitages");
        super::models_page::music_terms(ui);
    }

    fn song_card(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        let s = self.desk.studio.clone();
        let mine = self.own_voices();
        let chat = chosen_model(&self.desk);
        let bands: Vec<_> = media::all().filter(|a| a.kind == Kind::Song && s.has(a.id).is_some()).collect();
        let d = &mut self.desk.song;
        if !bands.iter().any(|b| b.id == d.band) {
            d.band = bands.first().map_or(String::new(), |b| b.id.into());
        }
        let (writing, singing) = (s.running("paroles"), s.running("chanson"));
        if writing || d.writing {
            let t = lock(&d.draft).clone();
            // Les anciennes paroles restent si rien n'a pu être écrit.
            if !t.is_empty() {
                d.lyrics = t;
            }
        }
        d.writing = writing;
        let mut make = false;
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Nouvelle chanson").font(semi(15.0)));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| segmented(ui, &mut self.desk.song.sung, &[(false, "Sans paroles"), (true, "Avec paroles")]));
            });
            let d = &mut self.desk.song;
            if d.sung {
                ui.allocate_ui_with_layout(vec2(ui.available_width(), 31.0), Layout::right_to_left(Align::Center), |ui| {
                    let ok = !d.idea.trim().is_empty() && !writing && !singing;
                    if ui.add_enabled(ok, Button::new("Écrire les paroles")).on_disabled_hover_text("Décris ton idée en quelques mots.").clicked() {
                        song::words(&s, d.idea.trim().into(), d.plain(), d.language.clone(), d.secs, chat.clone(), d.draft.clone());
                    }
                    let edit = TextEdit::singleline(&mut d.idea).desired_width(f32::INFINITY).background_color(p.bg).char_limit(600);
                    ui.add(edit.hint_text(RichText::new("De quoi parle la chanson ?").color(p.dim)));
                });
                if let Some(m) = chat.as_ref().filter(|m| crate::studio::online::is(m)) {
                    small(ui, format!("Les paroles seront écrites en ligne par {}, données personnelles cachées.", crate::studio::online::label(m)), p.dim);
                }
            }
            self.job_line(ui, "paroles");
            let d = &mut self.desk.song;
            if d.sung {
                let hint = "Colle tes paroles ici, ou fais-les écrire.\n\n[Couplet 1]\nTon premier vers\n\n[Refrain]\nCe qui se retient";
                ScrollArea::vertical().id_salt("paroles").max_height(300.0).show(ui, |ui| {
                    ui.add_enabled(!writing, TextEdit::multiline(&mut d.lyrics).desired_rows(9).desired_width(f32::INFINITY).background_color(p.bg).char_limit(8_000).hint_text(RichText::new(hint).color(p.dim)));
                });
                ui.horizontal(|ui| {
                    small(ui, "Ajouter", p.dim);
                    for part in ["Couplet", "Refrain", "Pont", "Fin"] {
                        if ui.add_enabled(!writing, Button::new(RichText::new(part).size(12.5)).fill(p.track)).clicked() {
                            let l = d.lyrics.trim_end().to_owned();
                            d.lyrics = format!("{l}{}[{part}]\n", if l.is_empty() { "" } else { "\n\n" });
                        }
                    }
                    let lines = d.lyrics.lines().filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('[')).count() as u32;
                    // Un vers chanté tient rarement en moins de deux secondes et demie.
                    if d.secs > 0 && lines * 5 / 2 > d.secs {
                        small(ui, format!("{lines} vers en {} : la fin risque d'être coupée.", super::music_page::clock(d.secs)), p.warn);
                    }
                });
            }
            ui.add_space(4.0);
            ui.label("Style");
            chips(ui, &mut d.picked);
            let hint = if d.sung { "Précise : instruments, ambiance, tempo, façon de chanter" } else { "Précise : instruments, ambiance, tempo" };
            ui.add(TextEdit::singleline(&mut d.more).desired_width(f32::INFINITY).background_color(p.bg).char_limit(400).hint_text(RichText::new(hint).color(p.dim)));
            ui.horizontal_wrapped(|ui| {
                ui.set_min_height(31.0);
                if d.sung {
                    ui.label("Voix");
                    ComboBox::from_id_salt("chanteur").selected_text(d.singer.name().to_owned()).width(170.0).show_ui(ui, |ui| {
                        for v in [Singer::Any, Singer::Woman, Singer::Man, Singer::Duet].into_iter().chain(mine.iter().cloned().map(Singer::Own)) {
                            if ui.selectable_label(v == d.singer, v.name().to_owned()).clicked() {
                                d.singer = v;
                            }
                        }
                    });
                    if ui.button(if d.adding { "Fermer mes voix" } else { "Ajouter une voix" }).on_hover_text("Au micro ou depuis un fichier, puis réutilisable").clicked() {
                        d.adding = !d.adding;
                    }
                    ui.label("Langue");
                    let now = LANGUAGES.iter().find(|l| l.0 == d.language).map_or("Au choix du modèle", |l| l.1);
                    ComboBox::from_id_salt("langue chantée").selected_text(now).show_ui(ui, |ui| {
                        for (code, name) in LANGUAGES.into_iter().chain([("", "Au choix du modèle")]) {
                            if ui.selectable_label(d.language == code, name).clicked() {
                                d.language = code.into();
                            }
                        }
                    });
                }
            });
            ui.horizontal(|ui| {
                ui.set_min_height(31.0);
                ui.label("Durée");
                segmented(ui, &mut d.secs, &[(0, "Automatique"), (30, "30 s"), (60, "1 min"), (120, "2 min"), (180, "3 min"), (240, "4 min")]);
                if d.secs > 0 {
                    super::music_page::time(ui, &mut d.secs, 20..=sing::LONGEST);
                }
            });
            ui.horizontal(|ui| {
                ui.add(TextEdit::singleline(&mut d.title).desired_width(220.0).background_color(p.bg).char_limit(80).hint_text(RichText::new("Titre, si tu en as un").color(p.dim)));
                if bands.len() > 1 {
                    ComboBox::from_id_salt("modèle de chansons").selected_text(media::asset(&d.band).map_or("", |a| a.name)).show_ui(ui, |ui| {
                        for v in &bands {
                            if ui.selectable_label(v.id == d.band, v.name).on_hover_text(v.what).clicked() {
                                d.band = v.id.into();
                            }
                        }
                    });
                }
                if d.band == song::MODEL {
                    ui.checkbox(&mut d.enrich, "Enrichir le style").on_hover_text("Le modèle détaille les instruments et l'ambiance avant de composer. Décoche pour suivre ta description à la lettre.");
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let voiceless = matches!(d.singer, Singer::Own(_)) && s.has(song::SWAP).is_none();
                    let why = if d.sung && voiceless { "Installe « Ma voix chante », juste en dessous, pour utiliser ta voix." } else if d.style().is_empty() { "Choisis au moins un style." } else if d.sung && d.lyrics.trim().is_empty() { "Il manque les paroles." } else { "Une création est déjà en cours." };
                    let ok = !(d.sung && voiceless) && !singing && !writing && !d.style().is_empty() && !(d.sung && d.lyrics.trim().is_empty());
                    let b = Button::new(RichText::new("Créer la chanson").color(p.bg)).fill(if ok { p.brand } else { p.dim });
                    make = ui.add_enabled(ok, b).on_disabled_hover_text(why).clicked();
                });
            });
            if matches!(d.singer, Singer::Own(_)) && s.has(song::SWAP).is_some() {
                small(ui, "La chanson est d'abord créée, puis ta voix remplace celle du modèle. Sans grosse carte graphique, compte bien plus de temps que pour la chanson seule.", p.dim);
            }
            if d.band == song::YUE {
                small(ui, "YuE2 est réservé à un usage non commercial (licence CC BY-NC 4.0).", p.warn);
            }
            if make {
                song::make(&s, d.order());
            }
            self.job_line(ui, "chanson");
            if let Some(j) = s.job("chanson").filter(|j| j.state == State::Done)
                && let Some((path, time)) = j.note.split_once('\n')
            {
                heard(ui, Path::new(path), time);
            }
        });
        ui.add_space(4.0);
    }

    fn tracks_card(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        let s = self.desk.studio.clone();
        let singing = s.running("chanson");
        let d = &mut self.desk.song;
        if d.tracks.is_none() || d.singing && !singing {
            d.tracks = Some(song::list(&s));
        }
        d.singing = singing;
        let tracks = d.tracks.clone().unwrap_or_default();
        if tracks.is_empty() {
            return;
        }
        let mine = self.own_voices();
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Mes chansons").font(semi(15.0)));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Couper le son").clicked() {
                        media::silence();
                    }
                });
            });
            ui.spacing_mut().item_spacing.y = 0.0;
            for k in &tracks {
                let mut sub = super::music_page::clock(k.sheet.secs);
                for x in [&k.voice, &k.asked] {
                    if !x.is_empty() {
                        sub += &format!(", {x}");
                    }
                }
                row(ui, &k.title, &sub, p.dim, 410.0, |ui| {
                    self.erase_button(ui, &k.path.to_string_lossy(), |app| {
                        if let Err(e) = std::fs::remove_file(&k.path) {
                            *lock(&app.toast) = Some((format!("La chanson n'a pas pu être supprimée : {e}"), Instant::now()));
                        }
                        app.desk.song.tracks = None;
                    });
                    let d = &mut self.desk.song;
                    ui.menu_button("Retravailler", |ui| {
                        if ui.button("Modifier les paroles ou le style").clicked() {
                            d.take(k, &mine);
                            ui.close();
                        }
                        if ui.add_enabled(!singing && s.has(&k.model).is_some(), Button::new("Une autre version")).on_hover_text("Mêmes paroles, même style, autre mélodie").clicked() {
                            let sheet = Sheet { style: k.asked.clone(), bpm: 0, key: String::new(), beat: String::new(), ..k.sheet.clone() };
                            song::make(&s, Order { model: k.model.clone(), title: k.title.clone(), sheet, singer: Singer::read(&k.singer, &mine), seed: super::music_page::seed(), enrich: d.enrich });
                            ui.close();
                        }
                        if s.has(song::SWAP).is_some() && k.sheet.lyrics != sing::SILENT {
                            for v in &mine {
                                if ui.add_enabled(!singing, Button::new(format!("Chanter avec la voix de {}", v.name))).clicked() {
                                    song::swap(&s, k.clone(), v.clone());
                                    ui.close();
                                }
                            }
                        }
                    });
                    let open = d.open.as_ref() == Some(&k.path);
                    if ui.button("Paroles").clicked() {
                        d.open = (!open).then(|| k.path.clone());
                    }
                    if ui.button("Écouter").clicked() {
                        media::play(&k.path);
                    }
                });
                if self.desk.song.open.as_ref() == Some(&k.path) {
                    ui.add(Label::new(RichText::new(&k.sheet.lyrics).size(14.0)).selectable(true));
                    small(ui, format!("{} BPM, {}. {}", k.sheet.bpm, k.sheet.key, k.sheet.style), p.dim);
                    ui.add_space(10.0);
                }
            }
        });
        ui.add_space(4.0);
    }
}

impl SongDesk {
    fn take(&mut self, k: &Track, mine: &[crate::studio::voice::Own]) {
        self.title = k.title.clone();
        self.sung = k.sheet.lyrics != sing::SILENT;
        self.lyrics = if self.sung { k.sheet.lyrics.clone() } else { String::new() };
        // Les styles cochés se reconnaissent à leur texte ; le reste redevient une précision.
        let mut rest = k.asked.clone();
        for ((_, tags), on) in STYLES.iter().zip(&mut self.picked) {
            *on = rest.contains(tags);
            rest = rest.replacen(tags, "", 1);
        }
        self.more = rest.split(", ").map(str::trim).filter(|x| !x.is_empty()).collect::<Vec<_>>().join(", ");
        self.singer = Singer::read(&k.singer, mine);
        self.language = k.sheet.language.clone();
        self.secs = k.sheet.secs;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_song_can_be_taken_up_again() {
        let mut d = SongDesk { sung: true, lyrics: "[Verse]\nOui".into(), more: "piano, lent".into(), ..Default::default() };
        d.picked[1] = true;
        d.picked[4] = true;
        let o = d.order();
        let k = Track { path: "x".into(), title: "T".into(), model: o.model, asked: o.sheet.style.clone(), singer: "duo".into(), voice: String::new(), seed: 1, sheet: Sheet { secs: 42, ..o.sheet } };
        let mut e = SongDesk::default();
        e.take(&k, &[]);
        assert!(e.picked == d.picked && e.more == "piano, lent" && e.singer == Singer::Duet && e.secs == 42);
        assert_eq!(e.style(), d.style());
    }
}
