//! Pilote de démonstration, absent de la version livrée. Il sert aux essais et aux captures du README.
//! CONFIGMAM_ESSAI désigne un fichier : chaque ligne ajoutée est jouée dans l'ordre.
//! `click x y`, `right x y`, `move x y`, `scroll x y points`, `type texte`, `enter`, `wait secondes`.
//! Les positions sont en points, depuis le coin de la fenêtre. Seuls les logiciels de VISIBLE sont montrés.

use std::sync::Mutex;
use std::time::Instant;

use eframe::egui::*;

struct State {
    read: usize,
    from: Pos2,
    at: Pos2,
    since: Option<Instant>,
    done: usize,
    pressed: Option<Instant>,
}
static STATE: Mutex<State> = Mutex::new(State {
    read: 0,
    from: pos2(600.0, 420.0),
    at: pos2(600.0, 420.0),
    since: None,
    done: 0,
    pressed: None,
});

const VISIBLE: &[&str] = &[
    "ollama", "configmam", "explor", "brave", "blender", "vlc", "git", "libreoffice", "handbrake", "obs", "winrar", "node", "python",
    "windows", "mémoire", "noyau", "defender", "affichage", "visual studio code", "ffmpeg", "steam", "démo",
];

/// Fichier glissé par l'essai : `file chemin`.
#[derive(Debug)]
struct Given(std::path::PathBuf);
impl DroppedFile for Given {
    fn path(&self) -> &std::path::Path {
        &self.0
    }
    fn bytes(&self) -> Result<Vec<u8>, String> {
        std::fs::read(&self.0).map_err(|e| e.to_string())
    }
}

pub fn on() -> bool {
    std::env::var_os("CONFIGMAM_ESSAI").is_some()
}
pub fn visible(name: &str) -> bool {
    let n = name.to_lowercase();
    !on() || VISIBLE.iter().any(|v| n.contains(v))
}

/// Remplace le nom de l'utilisateur dans les chemins montrés.
pub fn anonymous(path: &str) -> String {
    match std::env::var("USERPROFILE") {
        Ok(home) if on() => path.replace(&home, "C:\\Users\\toi"),
        _ => path.to_owned(),
    }
}

pub fn inject(ctx: &Context, raw: &mut RawInput) {
    let Some(file) = std::env::var_os("CONFIGMAM_ESSAI") else { return };
    raw.focused = true;
    // La vraie souris ne doit pas brouiller l'essai.
    raw.events.retain(|e| !matches!(e, Event::PointerGone | Event::PointerMoved(_) | Event::PointerButton { .. }));
    ctx.request_repaint();
    let text = std::fs::read_to_string(file).unwrap_or_default();
    let Some(line) = text.lines().nth(STATE.lock().unwrap().read).map(str::to_owned) else { return };
    let mut g = STATE.lock().unwrap();
    let w: Vec<&str> = line.split_whitespace().collect();
    let n = |i: usize| w.get(i).and_then(|x| x.parse::<f32>().ok()).unwrap_or(0.0);
    let t = g.since.get_or_insert_with(Instant::now).elapsed().as_secs_f32();
    let end = |g: &mut State| {
        g.read += 1;
        g.since = None;
        g.done = 0;
        g.from = g.at;
    };
    match w.first().copied() {
        Some("wait") => {
            if t >= n(1) {
                end(&mut g);
            }
        }
        Some("file") => {
            raw.dropped_files.push(std::sync::Arc::new(Given(line[5..].into())));
            end(&mut g);
        }
        Some("enter") => {
            if t >= 0.1 {
                for pressed in [true, false] {
                    raw.events.push(Event::Key { key: Key::Enter, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE });
                }
                end(&mut g);
            }
        }
        Some("type") => {
            let text = line[5..].to_owned();
            if let Some(c) = text.chars().nth(g.done).filter(|_| t > g.done as f32 * 0.09) {
                raw.events.push(Event::Text(c.to_string()));
                g.done += 1;
            } else if g.done >= text.chars().count() {
                end(&mut g);
            }
        }
        Some("scroll") => {
            // défilement en 0,8 s
            let k = (t / 0.8).min(1.0);
            let k = k * k * (3.0 - 2.0 * k);
            let total = n(3);
            let step = (total * k) as i32 - g.done as i32;
            g.at = pos2(n(1), n(2));
            raw.events.push(Event::PointerMoved(g.at));
            raw.events.push(Event::MouseWheel {
                unit: MouseWheelUnit::Point,
                delta: vec2(0.0, step as f32),
                phase: TouchPhase::Move,
                source: MouseWheelSource::Unknown,
                modifiers: Modifiers::NONE,
            });
            g.done = (g.done as i32 + step) as usize;
            if t >= 0.8 {
                end(&mut g);
            }
        }
        Some(a @ ("click" | "right" | "move")) => {
            let k = (t / 0.55).min(1.0);
            let k = k * k * (3.0 - 2.0 * k);
            g.at = g.from + (pos2(n(1), n(2)) - g.from) * k;
            let pos = g.at;
            raw.events.push(Event::PointerMoved(pos));
            if t >= 0.75 {
                if a != "move" {
                    let button = if a == "right" { PointerButton::Secondary } else { PointerButton::Primary };
                    for pressed in [true, false] {
                        raw.events.push(Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE });
                    }
                    g.pressed = Some(Instant::now());
                }
                end(&mut g);
            }
        }
        _ => end(&mut g),
    }
}

/// Dessine le curseur de démonstration et l'onde du clic.
pub fn paint(ctx: &Context) {
    if !on() {
        return;
    }
    let g = STATE.lock().unwrap();
    let p = ctx.layer_painter(LayerId::new(Order::Debug, Id::unique("curseur")));
    if let Some(k) = g.pressed.map(|t| t.elapsed().as_secs_f32() / 0.45).filter(|k| *k < 1.0) {
        p.circle_stroke(g.at, 6.0 + 20.0 * k, Stroke::new(2.0, Color32::WHITE.gamma_multiply(1.0 - k)));
    }
    let s = |x: f32, y: f32| g.at + vec2(x, y);
    let left = vec![s(0.0, 0.0), s(0.0, 17.0), s(4.2, 13.2)];
    let right = vec![s(0.0, 0.0), s(4.2, 13.2), s(12.0, 12.0)];
    for t in [left, right] {
        p.add(Shape::convex_polygon(t, Color32::WHITE, Stroke::NONE));
    }
    p.add(Shape::closed_line(vec![s(0.0, 0.0), s(0.0, 17.0), s(4.2, 13.2), s(12.0, 12.0)], Stroke::new(1.2, Color32::BLACK)));
}
