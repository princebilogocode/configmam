//! Couleurs, polices et petits composants dessinés à la main.

use std::sync::Arc;

use eframe::egui::*;

#[derive(Clone, Copy)]
pub struct Pal {
    pub bg: Color32,
    pub side: Color32,
    pub card: Color32,
    pub line: Color32,
    pub track: Color32,
    pub text: Color32,
    pub dim: Color32,
    pub brand: Color32,
    pub cpu: Color32,
    pub ram: Color32,
    pub gpu: Color32,
    pub disk: Color32,
    pub ok: Color32,
    pub warn: Color32,
    pub bad: Color32,
}

const fn c(x: u32) -> Color32 {
    Color32::from_rgb((x >> 16) as u8, (x >> 8) as u8, x as u8)
}

pub const DARK: Pal = Pal {
    bg: c(0x101718), side: c(0x0B1112), card: c(0x182122), line: c(0x263233), track: c(0x263233),
    text: c(0xE9F0EF), dim: c(0x9AABAA), brand: c(0x35D0B8),
    cpu: c(0x35D0B8), ram: c(0x8FA2FF), gpu: c(0xF2A45C), disk: c(0xE58BC0),
    ok: c(0x4FD18B), warn: c(0xEBC04F), bad: c(0xF27D72),
};
pub const LIGHT: Pal = Pal {
    bg: c(0xF3F6F5), side: c(0xE8EEEC), card: c(0xFFFFFF), line: c(0xDCE4E2), track: c(0xE3EAE8),
    text: c(0x14201F), dim: c(0x566664), brand: c(0x0A7F6F),
    cpu: c(0x0A8A79), ram: c(0x4B5FD6), gpu: c(0xB8610F), disk: c(0xB03F85),
    ok: c(0x14794A), warn: c(0x8A6400), bad: c(0xBE3A2E),
};

pub fn pal(ui: &Ui) -> Pal {
    if ui.visuals().dark_mode { DARK } else { LIGHT }
}

pub fn semi(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semi".into()))
}
pub fn reg(size: f32) -> FontId {
    FontId::proportional(size)
}

/// Les polices sont déjà sur la machine : rien à embarquer dans l'exécutable.
pub fn install(ctx: &Context) {
    #[cfg(windows)]
    let load = |names: &[&str]| {
        let dir = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into()) + "\\Fonts\\";
        names.iter().find_map(|n| std::fs::read(format!("{dir}{n}")).ok())
    };
    #[cfg(target_os = "macos")]
    let load = |names: &[&str]| names.iter().find_map(|n| std::fs::read(n).ok());
    let mut f = FontDefinitions::empty();
    let mut fams = |fam: FontFamily, key: &str, files: &[&str]| {
        if let Some(b) = load(files) {
            f.font_data.insert(key.into(), Arc::new(FontData::from_owned(b)));
            f.families.insert(fam, vec![key.into()]);
        }
    };
    #[cfg(windows)]
    {
        fams(FontFamily::Proportional, "reg", &["segoeui.ttf", "arial.ttf", "tahoma.ttf"]);
        fams(FontFamily::Name("semi".into()), "semi", &["seguisb.ttf", "segoeuib.ttf", "arialbd.ttf", "arial.ttf", "tahoma.ttf"]);
        fams(FontFamily::Monospace, "mono", &["consola.ttf", "cour.ttf", "segoeui.ttf", "arial.ttf"]);
    }
    #[cfg(target_os = "macos")]
    {
        fams(FontFamily::Proportional, "reg", &["/System/Library/Fonts/SFNS.ttf", "/System/Library/Fonts/Supplemental/Arial.ttf"]);
        fams(FontFamily::Name("semi".into()), "semi", &["/System/Library/Fonts/Supplemental/Arial Bold.ttf", "/System/Library/Fonts/SFNS.ttf", "/System/Library/Fonts/Supplemental/Arial.ttf"]);
        fams(FontFamily::Monospace, "mono", &["/System/Library/Fonts/SFNSMono.ttf", "/System/Library/Fonts/Supplemental/Courier New.ttf"]);
    }
    ctx.set_fonts(f);

    for (theme, p) in [(Theme::Dark, DARK), (Theme::Light, LIGHT)] {
        ctx.style_mut_of(theme, |s| {
            let v = &mut s.visuals;
            v.panel_fill = p.bg;
            v.window_fill = p.card;
            v.extreme_bg_color = p.card;
            v.override_text_color = Some(p.text);
            v.selection.bg_fill = p.brand.gamma_multiply(0.35);
            v.selection.stroke = Stroke::new(1.0, p.text);
            v.hyperlink_color = p.brand;
            let r = CornerRadius::same(6);
            for (w, fill) in [
                (&mut v.widgets.inactive, p.track),
                (&mut v.widgets.hovered, p.line),
                (&mut v.widgets.active, p.line),
                (&mut v.widgets.open, p.track),
            ] {
                w.corner_radius = r;
                w.bg_fill = fill;
                w.weak_bg_fill = fill;
                w.bg_stroke = Stroke::NONE;
                w.fg_stroke = Stroke::new(1.0, p.text);
                w.expansion = 0.0;
            }
            v.widgets.hovered.bg_stroke = Stroke::new(1.0, p.brand);
            v.widgets.active.bg_stroke = Stroke::new(1.0, p.brand);
            v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.line);
            s.spacing.item_spacing = vec2(12.0, 8.0);
            s.spacing.button_padding = vec2(12.0, 6.0);
            s.spacing.scroll = style::ScrollStyle::solid();
            s.spacing.scroll.bar_width = 8.0;
            for (k, v) in [
                (TextStyle::Body, reg(14.0)),
                (TextStyle::Button, reg(14.0)),
                (TextStyle::Small, reg(12.5)),
                (TextStyle::Heading, semi(22.0)),
                (TextStyle::Monospace, FontId::monospace(13.0)),
            ] {
                s.text_styles.insert(k, v);
            }
        });
    }
}

pub fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let p = pal(ui);
    Frame::new()
        .fill(p.card)
        .corner_radius(10)
        .inner_margin(Margin::symmetric(16, 14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// Colonnes égales de largeur fixe : aucune dérive de taille d'une image à l'autre.
pub fn columns(ui: &mut Ui, n: usize, height: f32, mut add: impl FnMut(&mut Ui, usize)) {
    const GAP: f32 = 12.0;
    let w = (ui.available_width() - GAP * (n as f32 - 1.0)) / n as f32;
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let p = pal(ui);
    for i in 0..n {
        let cell = Rect::from_min_size(r.min + vec2(i as f32 * (w + GAP), 0.0), vec2(w, height));
        ui.painter().rect_filled(cell, 10, p.card);
        let mut u = ui.new_child(UiBuilder::new().id_salt(i).max_rect(cell.shrink2(vec2(16.0, 14.0))));
        u.set_clip_rect(cell.intersect(ui.clip_rect()));
        add(&mut u, i);
    }
}

pub fn bar(painter: &Painter, r: Rect, frac: f32, track: Color32, fill: Color32) {
    let rad = (r.height() / 2.0).min(4.0);
    painter.rect_filled(r, rad, track);
    let w = r.width() * frac.clamp(0.0, 1.0);
    if w >= 1.0 {
        painter.rect_filled(Rect::from_min_size(r.min, vec2(w.max(r.height().min(r.width())), r.height())), rad, fill);
    }
}

/// Courbe de 0 à 100 %, la valeur la plus récente à droite.
pub fn chart(ui: &mut Ui, height: f32, data: &[f32], max_points: usize, color: Color32) {
    let p = pal(ui);
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let g = ui.painter().with_clip_rect(r.expand(1.0).intersect(ui.clip_rect()));
    for k in 0..=2 {
        let y = r.top() + r.height() * k as f32 / 2.0;
        g.line_segment([pos2(r.left(), y), pos2(r.right(), y)], Stroke::new(1.0, p.line));
    }
    if data.is_empty() {
        return;
    }
    let step = r.width() / (max_points - 1) as f32;
    let x0 = r.right() - step * (data.len() - 1) as f32;
    let at = |i: usize| pos2(x0 + step * i as f32, r.bottom() - r.height() * (data[i] / 100.0).clamp(0.0, 1.0));
    let mut mesh = Mesh::default();
    let fill = color.gamma_multiply(0.16);
    for i in 0..data.len() {
        let q = at(i);
        mesh.colored_vertex(q, fill);
        mesh.colored_vertex(pos2(q.x, r.bottom()), fill);
        if i > 0 {
            let k = 2 * i as u32;
            mesh.add_triangle(k - 2, k - 1, k);
            mesh.add_triangle(k - 1, k, k + 1);
        }
    }
    g.add(mesh);
    g.add(Shape::line((0..data.len()).map(at).collect(), Stroke::new(1.8, color)));
    if let Some(m) = resp.hover_pos() {
        let i = (((m.x - x0) / step).round().max(0.0) as usize).min(data.len() - 1);
        let q = at(i);
        g.line_segment([pos2(q.x, r.top()), pos2(q.x, r.bottom())], Stroke::new(1.0, p.dim));
        g.circle_filled(q, 3.5, color);
        let ago = data.len() - 1 - i;
        let when = if ago == 0 { "maintenant".into() } else { format!("il y a {ago} s") };
        resp.on_hover_text_at_pointer(format!("{:.0} %, {when}", data[i]));
    }
}

/// Texte sur une ligne, coupé proprement s'il dépasse.
pub fn clipped(ui: &Ui, pos: Pos2, width: f32, text: &str, font: FontId, color: Color32) -> Rect {
    let mut job = text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = text::TextWrapping::truncate_at_width(width.max(10.0));
    let g = ui.fonts_mut(|f| f.layout_job(job));
    let r = Rect::from_min_size(pos - vec2(0.0, g.size().y / 2.0), g.size());
    ui.painter().galley(r.min, g, color);
    r
}

pub fn segmented<T: PartialEq + Copy>(ui: &mut Ui, value: &mut T, items: &[(T, &str)]) {
    let p = pal(ui);
    ui.spacing_mut().item_spacing.x = 4.0;
    for (v, name) in items {
        let on = *value == *v;
        let b = Button::new(RichText::new(*name).color(if on { p.bg } else { p.text }))
            .fill(if on { p.brand } else { p.track });
        if ui.add(b).clicked() {
            *value = *v;
        }
    }
}

// ---------------------------------------------------------------- nombres

fn fr(x: f64, d: usize) -> String {
    format!("{x:.d$}").replace('.', ",")
}
/// Octets vers Go binaires, comme Windows les affiche.
pub fn gib(b: u64) -> String {
    let g = b as f64 / (1u64 << 30) as f64;
    if g >= 100.0 { format!("{} Go", fr(g, 0)) } else { format!("{} Go", fr(g, 1)) }
}
pub fn mem(b: u64) -> String {
    if b >= 1 << 30 { gib(b) } else { format!("{} Mo", b >> 20) }
}
pub fn rate(b: f64) -> String {
    match b {
        b if b >= 1e9 => format!("{} Go/s", fr(b / 1e9, 1)),
        b if b >= 1e6 => format!("{} Mo/s", fr(b / 1e6, 1)),
        b if b >= 1e3 => format!("{} Ko/s", fr(b / 1e3, 0)),
        _ => "0 Ko/s".into(),
    }
}
pub fn gb(x: f32) -> String {
    if x >= 100.0 { format!("{x:.0} Go") } else { format!("{} Go", fr(x as f64, 1)) }
}
pub fn pct(x: f32) -> String {
    if x >= 9.95 { format!("{x:.0} %") } else { format!("{} %", fr(x as f64, 1)) }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Sans ces deux options, ctrl+v et les liens ne font rien, et rien ne le signale.
    #[test]
    fn pasting_and_links_are_built_in() {
        let l = include_str!("../Cargo.toml").lines().find(|l| l.starts_with("eframe")).unwrap();
        assert!(l.contains("\"clipboard\"") && l.contains("\"links\""));
    }

    #[test]
    fn numbers_in_french() {
        assert_eq!(mem(1536 << 20), "1,5 Go");
        assert_eq!(mem(700 << 20), "700 Mo");
        assert_eq!((pct(4.25), pct(37.6)), ("4,2 %".into(), "38 %".into()));
        assert_eq!((rate(12.0), rate(2_500_000.0)), ("0 Ko/s".into(), "2,5 Mo/s".into()));
    }
}
