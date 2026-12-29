//! Page « Musique » : créer une musique ou un bruitage de la durée voulue, puis le prolonger.

use super::studio_page::{heard, small};
use super::*;
use crate::studio::media::{self, Kind};
use crate::studio::music::{self, Order, Song};
use crate::studio::{State, engines};
use std::path::{Path, PathBuf};

pub struct MusicDesk {
    tune: String,
    band: String,
    secs: u32,
    more: Option<More>,
    /// Dernier morceau fini, s'il peut être prolongé.
    last: (String, Option<Song>),
    /// Le fichier choisi ne peut pas être prolongé.
    refused: bool,
}
/// Une suite en préparation.
struct More {
    song: Song,
    keep: u32,
    add: u32,
    tune: String,
}
impl Default for MusicDesk {
    fn default() -> Self {
        MusicDesk { tune: String::new(), band: String::new(), secs: 30, more: None, last: Default::default(), refused: false }
    }
}

/// `3:05`, comme sur un lecteur.
pub fn clock(s: u32) -> String {
    format!("{}:{:02}", s / 60, s % 60)
}
/// Accepte `3:05`, `3 min`, `90` ou `90 s`.
fn seconds(t: &str) -> Option<f64> {
    let t = t.trim().replace(',', ".");
    if let Some((m, s)) = t.split_once(':') {
        return Some(m.trim().parse::<f64>().ok()? * 60.0 + s.trim().parse::<f64>().ok()?);
    }
    match t.strip_suffix("min").or(t.strip_suffix('m')) {
        Some(m) => Some(m.trim().parse::<f64>().ok()? * 60.0),
        None => t.trim_end_matches('s').trim().parse().ok(),
    }
}
pub fn time(ui: &mut Ui, v: &mut u32, range: std::ops::RangeInclusive<u32>) -> Response {
    let d = DragValue::new(v).range(range).speed(1.0).custom_formatter(|x, _| clock(x as u32)).custom_parser(seconds);
    ui.add(d).on_hover_text("Clique pour écrire une durée, comme 3:30")
}
pub fn seed() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| u64::from(d.subsec_nanos()))
}

impl App {
    /// Un fichier choisi pour être prolongé.
    pub fn take_song(&mut self, f: &Path) {
        let m = &mut self.desk.music;
        let song = music::open(f);
        m.refused = song.is_none();
        m.more = song.and_then(More::new);
    }

    pub fn music_card(&mut self, ui: &mut Ui, h: &Hw) {
        let p = pal(ui);
        let s = self.desk.studio.clone();
        let bands: Vec<_> = media::all().filter(|a| a.kind == Kind::Music && s.has(a.id).is_some()).collect();
        let Some(first) = bands.first() else { return };
        if !bands.iter().any(|b| b.id == self.desk.music.band) {
            self.desk.music.band = first.id.into();
        }
        let running = s.running("musique");
        card(ui, |ui| {
            if self.desk.music.more.is_some() {
                self.more_view(ui, h, running);
            } else {
                let m = &mut self.desk.music;
                ui.label(RichText::new("Créer une musique ou un bruitage").font(semi(15.0)));
                let noise = m.band.ends_with("bruitages");
                let hint = if noise { "En anglais : heavy rain on a metal roof" } else { "En anglais : calm acoustic guitar and soft piano, 90 BPM" };
                ui.add(TextEdit::multiline(&mut m.tune).desired_rows(2).desired_width(f32::INFINITY).background_color(p.bg).hint_text(RichText::new(hint).color(p.dim)));
                ui.horizontal(|ui| {
                    ui.set_min_height(31.0);
                    ui.label("Durée");
                    time(ui, &mut m.secs, 1..=music::longest());
                    let all: &[(u32, &str)] = if noise { &[(5, "5 s"), (10, "10 s"), (30, "30 s"), (60, "1 min")] } else { &[(30, "30 s"), (60, "1 min"), (120, "2 min"), (180, "3 min"), (240, "4 min"), (300, "5 min")] };
                    let n = all.iter().filter(|x| x.0 <= music::longest()).count();
                    segmented(ui, &mut m.secs, &all[..n]);
                });
                let mut pick = false;
                ui.horizontal(|ui| {
                    ComboBox::from_id_salt("musique").selected_text(media::asset(&m.band).map_or("", |a| a.name)).show_ui(ui, |ui| {
                        for v in &bands {
                            if ui.selectable_label(v.id == m.band, v.name).clicked() {
                                m.band = v.id.into();
                            }
                        }
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let ok = !m.tune.trim().is_empty() && !running && m.tune.len() < 2_000;
                        let b = Button::new(RichText::new("Créer").color(p.bg)).fill(if ok { p.brand } else { p.dim });
                        if ui.add_enabled(ok, b).clicked() {
                            m.refused = false;
                            music::compose(&s, Order { model: m.band.clone(), prompt: m.tune.clone(), secs: m.secs, seed: seed(), after: None }, engines::own(&s, "musique", h));
                        }
                        pick = music::longest() > 120 && ui.add_enabled(!running, Button::new("Prolonger un morceau")).on_hover_text("Choisis un morceau créé par CStudio").clicked();
                    });
                });
                if pick {
                    self.desk.own.aim = super::voice_page::Aim::Extend;
                    self.desk.choose(false);
                }
                if self.desk.music.refused {
                    small(ui, "Ce fichier ne peut pas être prolongé : il faut un morceau créé par CStudio avec cette version ou une plus récente.", p.warn);
                }
            }
            self.job_line(ui, "musique");
            if let Some(j) = s.job("musique").filter(|j| j.state == State::Done)
                && let Some((path, time)) = j.note.split_once('\n')
            {
                let m = &mut self.desk.music;
                if m.last.0 != path {
                    m.last = (path.into(), music::open(Path::new(path)));
                    m.more = None;
                }
                ui.horizontal(|ui| {
                    heard(ui, &PathBuf::from(path), time);
                    if m.more.is_none()
                        && let Some(song) = m.last.1.as_ref().filter(|x| x.secs < music::longest())
                        && ui.button("Prolonger").on_hover_text("Compose une suite, avec le même style ou un autre").clicked()
                    {
                        m.more = More::new(song.clone());
                    }
                });
            }
        });
        ui.add_space(4.0);
    }

    fn more_view(&mut self, ui: &mut Ui, h: &Hw, running: bool) {
        let p = pal(ui);
        let s = self.desk.studio.clone();
        let Some(m) = &mut self.desk.music.more else { return };
        let mut close = false;
        ui.label(RichText::new("Prolonger un morceau").font(semi(15.0)));
        small(ui, format!("{}, {}", m.song.path.file_name().unwrap_or_default().to_string_lossy(), clock(m.song.secs)), p.dim);
        ui.horizontal(|ui| {
            ui.set_min_height(31.0);
            ui.label("Garder jusqu'à");
            ui.spacing_mut().slider_width = 260.0;
            let range = More::range(&m.song);
            ui.add(Slider::new(&mut m.keep, range.clone()).show_value(false));
            time(ui, &mut m.keep, range);
            if ui.button("Écouter ce passage").on_hover_text("Les cinq secondes avant la suite").clicked() {
                m.song.preview(m.keep);
            }
        });
        ui.horizontal(|ui| {
            ui.set_min_height(31.0);
            ui.label("Ajouter");
            let room = music::longest() - m.keep;
            m.add = m.add.min(room);
            time(ui, &mut m.add, 5..=room);
            segmented(ui, &mut m.add, &[(30, "30 s"), (60, "1 min"), (120, "2 min"), (180, "3 min")]);
            small(ui, format!("Durée finale : {}", clock(m.keep + m.add.min(room))), p.dim);
        });
        ui.label("Style de la suite");
        ui.add(TextEdit::multiline(&mut m.tune).desired_rows(2).desired_width(f32::INFINITY).background_color(p.bg));
        ui.horizontal(|ui| {
            ui.set_min_height(31.0);
            small(ui, "Le début ne change pas. Le morceau d'origine est conservé.", p.dim);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let ok = !m.tune.trim().is_empty() && !running && m.tune.len() < 2_000;
                let b = Button::new(RichText::new("Créer la suite").color(p.bg)).fill(if ok { p.brand } else { p.dim });
                if ui.add_enabled(ok, b).clicked() {
                    let o = Order { model: m.song.model.clone(), prompt: m.tune.clone(), secs: m.keep + m.add, seed: seed(), after: Some((m.song.clone(), m.keep)) };
                    music::compose(&s, o, engines::own(&s, "musique", h));
                }
                close = ui.add_enabled(!running, Button::new("Annuler")).clicked();
            });
        });
        if close {
            self.desk.music.more = None;
        }
    }
}

impl More {
    /// Il faut un peu de musique pour que la suite lui ressemble, et cinq secondes de place pour elle.
    fn range(s: &Song) -> std::ops::RangeInclusive<u32> {
        5..=s.secs.min(music::longest() - 5)
    }
    /// La fin d'un morceau conclut : on propose de repartir un peu avant.
    fn new(song: Song) -> Option<More> {
        let range = More::range(&song);
        let keep = (song.secs - (song.secs / 5).min(10)).max(5).min(*range.end());
        (!range.is_empty()).then(|| More { keep, add: 60, tune: song.prompt.clone(), song })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn durations_are_read_as_people_write_them() {
        for (t, s) in [("3:05", 185.0), ("90", 90.0), ("90 s", 90.0), ("4 min", 240.0), ("1,5 min", 90.0), ("2m", 120.0)] {
            assert_eq!(super::seconds(t), Some(s), "{t}");
        }
        assert_eq!(super::seconds("longtemps"), None);
        assert_eq!(super::clock(185), "3:05");
    }
}
