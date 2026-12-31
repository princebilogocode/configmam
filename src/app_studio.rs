//! Onglet « CStudio » : discuter, créer des images et de la voix, gérer les modèles, brancher ses outils.

use super::*;
use crate::studio::install::{self, CSTUDIO, Item, NAMES};
use crate::studio::media::{self, Asset, Kind, Paint};
use crate::studio::{self, State, Studio, chat, connect, docs, engines, speech, video};
use chat::{Join, Live, Msg, Talk};
use std::path::{Path, PathBuf};
use studio::lock;

#[path = "app_en_ligne.rs"]
mod online_page;
#[path = "app_history.rs"]
mod history_page;
#[path = "app_reglages.rs"]
mod settings_page;
use history_page::Hist;
use studio::online::{self, Choice};

#[derive(Clone, Copy, PartialEq)]
pub enum View {
    Chat,
    Code,
    Image,
    Video,
    Voice,
    Music,
    Models,
    Connect,
    Settings,
}

/// Ce qu'on fera du dossier demandé à Windows.
pub enum Pick {
    Models,
    Second,
    Images,
    Videos,
    Sounds,
    Export(Vec<u64>),
}

pub struct Desk {
    pub studio: Studio,
    pub view: View,
    started: bool,
    listed: bool,
    hist: Hist,
    talk: Talk,
    input: String,
    joined: Vec<Join>,
    live: Arc<Mutex<Live>>,
    stop: Arc<AtomicBool>,
    errors: Vec<String>,
    // images
    prompt: String,
    size: (u32, u32),
    steps: u32,
    seed: Option<u64>,
    from: Option<PathBuf>,
    strength: f32,
    // vidéos
    scene: String,
    clip: String,
    shape: (u32, u32),
    secs: u32,
    opening: Option<PathBuf>,
    /// Image affichée du film ou de son ébauche.
    screen: Option<TextureHandle>,
    shown: (Option<std::time::SystemTime>, u32),
    playing: Option<Instant>,
    film: (Instant, Option<video::Film>),
    // sons
    pub own: super::voice_page::VoiceDesk,
    pub music: super::music_page::MusicDesk,
    pub song: super::song_page::SongDesk,
    pub code: super::code_page::CodeDesk,
    pub online: online_page::Online,
    listen: String,
    pics: std::collections::HashMap<PathBuf, (std::time::SystemTime, Option<TextureHandle>)>,
    /// Destinations cochées pour le modèle dont le menu est ouvert.
    pub dest: (String, [bool; 3]),
    erase: Option<(String, Instant)>,
    folder: Option<PathBuf>,
    /// Boîte de choix ouverte : vrai pour un dossier.
    picking: Option<(bool, std::sync::mpsc::Receiver<PathBuf>)>,
    asking: Option<(Pick, std::sync::mpsc::Receiver<PathBuf>)>,
    free: (Instant, u64),
    /// Réglages en cours de modification, pas encore enregistrés.
    draft: Option<studio::Settings>,
    /// Conversation vocale ouverte.
    speech: Option<speech::Speech>,
}

impl Desk {
    pub fn new(ctx: Context) -> Self {
        Desk {
            hist: Hist::new(&ctx),
            studio: Studio::new(ctx),
            view: View::Chat,
            started: false,
            listed: false,
            talk: Talk::new(),
            input: String::new(),
            joined: vec![],
            live: Arc::default(),
            stop: Arc::default(),
            errors: vec![],
            prompt: String::new(),
            size: (512, 512),
            steps: 0,
            seed: None,
            from: None,
            strength: 0.6,
            scene: String::new(),
            clip: String::new(),
            shape: (0, 0),
            secs: 2,
            opening: None,
            screen: None,
            shown: (None, u32::MAX),
            playing: None,
            film: (Instant::now(), video::current()),
            own: Default::default(),
            music: Default::default(),
            song: Default::default(),
            code: Default::default(),
            online: Default::default(),
            listen: String::new(),
            pics: Default::default(),
            dest: Default::default(),
            erase: None,
            folder: None,
            picking: None,
            asking: None,
            free: (Instant::now(), 0),
            draft: None,
            speech: None,
        }
    }
    /// Le modèle de la discussion : le sien, celui du projet, puis celui des réglages.
    fn model(&self, list: &[Choice]) -> String {
        let own = self.hist.book.shelf.project(self.talk.project).map(|x| x.model.clone()).unwrap_or_default();
        let set = self.studio.settings().model;
        online::usual(list, &[&self.talk.model, &own, &set])
    }
    /// Un choix fait dans un projet qui a son modèle ne vaut que pour cette discussion.
    fn use_model(&mut self, id: &str) {
        if self.hist.book.shelf.project(self.talk.project).is_some_and(|x| !x.model.is_empty()) {
            self.talk.model = id.into();
        } else {
            self.talk.model.clear();
            self.studio.change(|s| s.model = id.into());
        }
    }
    /// Enregistre la discussion ouverte, si l'historique est actif.
    fn keep(&mut self) {
        self.talk.active = studio::history::now();
        if self.studio.settings().history {
            self.hist.book.put(&self.talk);
        }
    }
    pub fn choose(&mut self, folder: bool) {
        if self.picking.is_none() {
            self.picking = Some((folder, docs::pick(folder, self.studio.0.ctx.clone())));
        }
    }
    /// Le fichier choisi, traité ensuite comme un fichier glissé dans la vue ouverte.
    fn chosen(&mut self) -> Option<PathBuf> {
        let (folder, r) = self.picking.take()?;
        match r.try_recv() {
            Ok(p) if folder => self.folder = Some(p),
            Ok(p) => return Some(p).filter(|p| !matches!(self.view, View::Image | View::Video) || docs::is_image(p)),
            Err(std::sync::mpsc::TryRecvError::Empty) => self.picking = Some((folder, r)),
            Err(_) => {}
        }
        None
    }
    fn picture(&mut self, ctx: &Context, p: &Path, max: u32) -> Option<TextureHandle> {
        let at = p.metadata().and_then(|m| m.modified()).ok()?;
        if let Some((t, h)) = self.pics.get(p)
            && *t == at
        {
            return h.clone();
        }
        if self.pics.len() > 40 {
            self.pics.clear();
        }
        let h = media::picture(p, max).map(|i| ctx.load_texture(p.to_string_lossy(), i, TextureOptions::LINEAR));
        // Un aperçu en cours d'écriture se relit à l'image suivante, en gardant l'ancien.
        if h.is_none() && let Some(old) = self.pics.get(p) {
            return old.1.clone();
        }
        self.pics.insert(p.to_owned(), (at, h.clone()));
        h
    }
}

/// Le modèle de la discussion ouverte, s'il y en a un.
pub fn chosen_model(d: &Desk) -> Option<String> {
    let list = d.studio.choices();
    Some(d.model(&list)).filter(|m| !m.is_empty())
}
fn open_path(p: &Path) {
    let _ = crate::win::open(&p.to_string_lossy(), "", false);
}
fn show_in_folder(p: &Path) {
    crate::win::reveal(p);
}

pub fn small(ui: &mut Ui, t: impl Into<String>, c: Color32) -> Response {
    ui.label(RichText::new(t).size(12.5).color(c))
}

/// Une ligne avec un nom, une explication et des boutons à droite.
pub fn row(ui: &mut Ui, name: &str, sub: &str, color: Color32, right: f32, add: impl FnOnce(&mut Ui)) {
    let p = pal(ui);
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 52.0), Sense::hover());
    if !ui.is_rect_visible(r) {
        return;
    }
    ui.painter().line_segment([r.left_top(), r.right_top()], Stroke::new(1.0, p.line));
    let w = r.width() - right - 16.0;
    clipped(ui, pos2(r.left(), r.top() + 17.0), w, name, semi(14.0), p.text);
    let s = clipped(ui, pos2(r.left(), r.top() + 36.0), w, sub, reg(12.5), color);
    ui.interact(s, ui.scope_id().with(("ligne", name)), Sense::hover()).on_hover_text(sub);
    let b = Rect::from_min_max(pos2(r.right() - right, r.center().y - 14.0), pos2(r.right(), r.center().y + 14.0));
    let mut u = ui.new_child(UiBuilder::new().id_salt(("boutons", name)).max_rect(b).layout(Layout::right_to_left(Align::Center)));
    add(&mut u);
}

/// Texte d'un modèle : blocs de code à part, titres et gras rendus, le reste tel quel.
fn rich(ui: &mut Ui, text: &str, salt: usize, copied: &mut Option<String>) {
    let p = pal(ui);
    let mut code: Option<(String, String)> = None;
    let mut para = String::new();
    let mut n = 0;
    let flush = |ui: &mut Ui, s: &mut String| {
        let t = s.trim_matches('\n');
        if !t.is_empty() {
            let mut job = text::LayoutJob::default();
            job.wrap.max_width = ui.available_width();
            for (i, l) in t.lines().enumerate() {
                if i > 0 {
                    job.append("\n", 0.0, TextFormat::simple(reg(14.5), p.text));
                }
                let head = l.trim_start_matches('#');
                let title = head.len() < l.len() && head.starts_with(' ');
                let l = if title { head.trim_start().to_owned() } else { l.replacen("* ", "• ", usize::from(l.trim_start().starts_with("* "))) };
                for (k, part) in l.split("**").enumerate() {
                    for (j, x) in part.split('`').enumerate() {
                        let f = if title { semi(16.0) } else if k % 2 == 1 { semi(14.5) } else if j % 2 == 1 { FontId::monospace(13.5) } else { reg(14.5) };
                        let mut tf = TextFormat::simple(f, p.text);
                        tf.line_height = Some(21.0);
                        if j % 2 == 1 {
                            tf.background = p.track;
                        }
                        job.append(x, 0.0, tf);
                    }
                }
            }
            ui.add(Label::new(job).selectable(true));
        }
        s.clear();
    };
    let block = |ui: &mut Ui, lang: &str, body: &str, n: usize, copied: &mut Option<String>| {
        Frame::new().fill(p.bg).corner_radius(8).inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                small(ui, lang, p.dim);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(Button::new(RichText::new("Copier").size(12.5)).fill(p.track)).clicked() {
                        *copied = Some(body.to_owned());
                    }
                });
            });
            ScrollArea::horizontal().id_salt((salt, n)).show(ui, |ui| {
                ui.add(Label::new(RichText::new(body.trim_end()).font(FontId::monospace(13.0))).selectable(true).wrap_mode(TextWrapMode::Extend));
            });
        });
    };
    for l in text.lines() {
        if let Some(lang) = l.trim_start().strip_prefix("```") {
            match code.take() {
                Some((lang, body)) => {
                    n += 1;
                    block(ui, &lang, &body, n, copied);
                }
                None => {
                    flush(ui, &mut para);
                    code = Some((lang.trim().to_owned(), String::new()));
                }
            }
        } else if let Some((_, b)) = &mut code {
            *b += l;
            b.push('\n');
        } else if l.trim().is_empty() {
            flush(ui, &mut para);
        } else {
            para += l;
            para.push('\n');
        }
    }
    if let Some((lang, body)) = code {
        block(ui, &lang, &body, n + 1, copied);
    }
    flush(ui, &mut para);
}

impl App {
    pub fn studio_page(&mut self, ui: &mut Ui) {
        let hw = self.hw.clone();
        let Some(h) = hw.get() else {
            title(ui, "CStudio", "Lecture de la configuration");
            return;
        };
        self.desk.studio.seen();
        self.desk.hist.book.tick();
        self.told(self.desk.hist.book.trouble().map_or(Ok(()), Err));
        self.answered();
        if !self.desk.started {
            self.desk.started = true;
            let s = self.desk.studio.clone();
            let first = s.settings().models.as_os_str().is_empty() || engines::find("llama").is_none();
            if first {
                self.first_run(h);
            }
            // Même au premier lancement : des modèles peuvent déjà être là.
            std::thread::spawn(move || s.refresh());
        }
        let dropped = ui.ctx().input(|i| i.raw.dropped_files.clone());
        for f in dropped.into_iter().map(|f| f.path().to_owned()).chain(self.desk.chosen()).filter(|f| f.is_file()) {
            if self.online_file(&f) {
                continue;
            }
            match self.desk.view {
                View::Code => {} // déposé dans l'écran de code
                View::Voice => self.take_sound(f),
                View::Music => self.take_tune(f),
                View::Image if docs::is_image(&f) => self.desk.from = Some(f),
                View::Video if docs::is_image(&f) => self.desk.opening = Some(f),
                _ => {
                    self.desk.view = View::Chat;
                    self.join(f);
                }
            }
        }
        let open = online::store().config().open;
        title(ui, "CStudio", if open { "Des IA puissantes sur ton propre ordinateur, et des modèles en ligne quand tu les choisis." } else { "Des IA puissantes sur ton propre ordinateur, sans rien envoyer sur Internet." });
        self.desk.code.tick();
        // Une question posée pendant qu'on regarde ailleurs se voit.
        let code = if self.desk.code.waits() && self.desk.view != View::Code { "Code ●" } else { "Code" };
        ui.horizontal(|ui| {
            segmented(ui, &mut self.desk.view, &[(View::Chat, "Discuter"), (View::Code, code), (View::Image, "Images"), (View::Video, "Vidéos"), (View::Music, "Musique"), (View::Voice, "Voix"), (View::Models, "Modèles"), (View::Connect, "Connexions"), (View::Settings, "Réglages")]);
        });
        ui.add_space(8.0);
        self.setup_card(ui, h);
        match self.desk.view {
            View::Chat => self.chat_view(ui),
            View::Code => self.code_view(ui),
            v => {
                ScrollArea::vertical().id_salt(("studio", v as u8)).auto_shrink([false, false]).show(ui, |ui| {
                    ui.set_width(ui.available_width() - 6.0);
                    let away = self.online_panel(ui);
                    match v {
                        _ if away => {}
                        View::Image => self.image_view(ui, h),
                        View::Video => self.video_view(ui, h),
                        View::Voice => self.voice_view(ui, h),
                        View::Music => self.song_view(ui, h),
                        View::Models => self.studio_models(ui, h),
                        View::Settings => self.settings_view(ui),
                        _ => self.connect_view(ui),
                    }
                    ui.add_space(12.0);
                });
            }
        }
        self.history_dialogs(ui.ctx());
    }

    /// Relève une fois ce que CStudio a déjà installé, pour les pages qui l'affichent sans l'ouvrir.
    pub fn list_studio(&mut self) {
        if !std::mem::replace(&mut self.desk.listed, true) {
            let s = self.desk.studio.clone();
            std::thread::spawn(move || s.refresh());
        }
    }

    fn first_run(&self, h: &Hw) {
        let h = h.clone();
        self.desk.studio.start("moteur", "Préparation de CStudio", move |t| engines::first_run(t, &h));
    }

    fn setup_card(&mut self, ui: &mut Ui, h: &Hw) {
        let p = pal(ui);
        let s = self.desk.studio.clone();
        let Some(j) = s.job("moteur") else { return };
        if j.state == State::Done {
            return;
        }
        card(ui, |ui| {
            let v = engines::variant("llama", h);
            let card_name = h.best_gpu().or(h.gpus.first()).map_or("ton processeur", |g| g.name.as_str());
            ui.label(RichText::new("Premier lancement").font(semi(15.0)));
            ui.label(RichText::new(format!("CStudio installe le moteur {} pour {card_name}, {} à télécharger, et choisit le disque le plus rapide pour les modèles.", engines::label(v), mem(engines::size("llama", v)))).color(p.dim));
            self.job_line(ui, "moteur");
            if matches!(j.state, State::Failed(_)) && ui.button("Réessayer").clicked() {
                self.first_run(h);
            }
        });
    }

    /// L'avancement d'une tâche, avec de quoi l'arrêter. Rend vrai si elle tourne.
    pub fn job_line(&self, ui: &mut Ui, key: &str) -> bool {
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 5.0;
            self.job_lines(ui, key)
        })
        .inner
    }
    fn job_lines(&self, ui: &mut Ui, key: &str) -> bool {
        let p = pal(ui);
        let Some(j) = self.desk.studio.job(key) else { return false };
        match &j.state {
            State::Run => {
                ui.ctx().request_repaint_after(Duration::from_millis(500));
                ui.horizontal(|ui| {
                    ui.set_min_height(31.0);
                    let mut t = j.note.clone();
                    if j.total > 1 << 20 {
                        t += &format!(", {} sur {}", mem(j.done), mem(j.total));
                        if j.rate > 1e4 {
                            let left = (j.total.saturating_sub(j.done)) as f64 / j.rate;
                            t += &format!(", {}, {}", rate(j.rate), if left > 90.0 { format!("encore {:.0} min", left / 60.0) } else { format!("encore {left:.0} s") });
                        }
                    } else if j.total == 100 {
                        t += &format!(", {} %", j.done);
                    } else if j.total > 0 {
                        t += &format!(", étape {} sur {}", j.done, j.total);
                    }
                    ui.label(RichText::new(t).size(13.0));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("Arrêter").clicked() {
                            self.desk.studio.stop_job(key);
                        }
                    });
                });
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 6.0), Sense::hover());
                bar(ui.painter(), r, if j.total > 0 { j.done as f32 / j.total as f32 } else { 0.0 }, p.track, p.brand);
                true
            }
            State::Failed(e) => {
                ui.label(RichText::new(e).color(p.bad));
                false
            }
            State::Done => false,
        }
    }

    // ------------------------------------------------------------ discuter

    fn join(&mut self, f: PathBuf) {
        if docs::is_image(&f) {
            self.desk.joined.push(Join::Image(f));
            return;
        }
        let name = f.file_name().unwrap_or_default().to_string_lossy().into_owned();
        match docs::read(&f) {
            Ok(text) => self.desk.joined.push(Join::Text { name, text }),
            Err(e) => self.desk.errors = vec![format!("{name} : {e}")],
        }
    }

    fn chat_view(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        let list = self.desk.studio.choices();
        let model = self.desk.model(&list);
        let live = self.desk.live.clone();
        // La réponse finie rejoint la discussion.
        {
            let mut l = lock(&live);
            if !l.busy && l.since.take().is_some() {
                let m = std::mem::take(&mut l.msg);
                if let Some(x) = &self.desk.speech {
                    x.answered(&m.text);
                }
                if !m.text.is_empty() || !m.think.is_empty() || !m.error.is_empty() {
                    self.desk.talk.msgs.push(m);
                    self.desk.keep();
                }
            }
        }
        let busy = lock(&live).busy;
        self.follow_speech(&model, busy);

        if self.desk.hist.open {
            let all = ui.available_rect_before_wrap();
            let side = Rect::from_min_size(all.min, vec2(history_page::WIDTH, all.height() - 18.0));
            ui.painter().rect_filled(side, 10, p.card);
            let mut u = ui.new_child(UiBuilder::new().id_salt("historique").max_rect(side.shrink(10.0)));
            u.set_clip_rect(side.intersect(ui.clip_rect()));
            self.history_panel(&mut u, busy);
            let rest = Rect::from_min_max(all.min + vec2(history_page::WIDTH + 14.0, 0.0), all.max);
            self.thread(&mut ui.new_child(UiBuilder::new().id_salt("fil").max_rect(rest)), &list, model, busy);
        } else {
            self.thread(ui, &list, model, busy);
        }
    }

    /// La discussion ouverte, ses commandes et le champ de saisie.
    fn thread(&mut self, ui: &mut Ui, list: &[Choice], model: String, busy: bool) {
        let p = pal(ui);
        let s = self.desk.studio.clone();
        let live = self.desk.live.clone();
        ui.horizontal(|ui| {
            ui.set_min_height(31.0);
            if list.is_empty() {
                ui.label(RichText::new("Aucun modèle installé").color(p.dim));
            } else {
                let shown = if model.is_empty() { "Choisir un modèle".to_owned() } else { online::label(&model) };
                ComboBox::from_id_salt("modele").selected_text(shown).width((ui.available_width() - if self.desk.hist.open { 270.0 } else { 460.0 }).clamp(110.0, 300.0)).height(420.0).truncate().show_ui(ui, |ui| {
                    for (i, m) in list.iter().enumerate() {
                        if m.online && i.checked_sub(1).is_none_or(|k| !list[k].online) {
                            ui.add_space(4.0);
                            small(ui, "En ligne, payants", p.dim);
                        }
                        let t = if m.online { m.name.clone() } else { format!("{}, {}", m.id, mem(m.size)) };
                        if ui.selectable_label(m.id == model, t).clicked() {
                            self.desk.use_model(&m.id);
                        }
                    }
                });
            }
            let mut code = self.desk.talk.code;
            segmented(ui, &mut code, &[(false, "Discussion"), (true, "Code")]);
            self.desk.talk.code = code;
            let mut think = s.settings().think;
            if ui.checkbox(&mut think, "Réfléchir").on_hover_text("Certains modèles réfléchissent avant de répondre : c'est plus juste, mais bien plus long.").changed() {
                s.change(|s| s.think = think);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !self.desk.hist.open {
                    if ui.add_enabled(!busy, Button::new("Nouvelle")).clicked() {
                        self.desk.talk = Talk { code, ..Talk::new() };
                    }
                    if ui.button("Historique").clicked() {
                        self.desk.hist.open = true;
                    }
                }
            });
        });
        ui.add_space(4.0);
        self.split_bar(ui, list, &model);
        ui.add_space(4.0);

        let bottom = 118.0 + if self.desk.speech.is_some() { 30.0 } else { 0.0 } + if self.desk.joined.is_empty() { 0.0 } else { 30.0 } + self.desk.errors.len() as f32 * 20.0;
        let height = (ui.available_height() - bottom).max(80.0);
        let mut copied = None;
        let mut goto = false;
        let away = online::is(&model);
        ScrollArea::vertical().id_salt(("fil", self.desk.talk.id)).max_height(height).auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
            ui.set_width(ui.available_width() - 8.0);
            if self.desk.talk.msgs.is_empty() && !busy {
                ui.add_space(24.0);
                if list.is_empty() {
                    ui.label(RichText::new("Choisis d'abord un modèle").font(semi(18.0)));
                    ui.label(RichText::new("CStudio te propose ceux que ta machine peut faire tourner, même plus gros que ta mémoire.").color(p.dim));
                    ui.horizontal(|ui| {
                        goto = ui.button("Voir les modèles").clicked();
                        if ui.button("Modèles en ligne").clicked() {
                            self.open_online();
                        }
                    });
                } else {
                    if let Some(x) = self.desk.hist.book.shelf.project(self.desk.talk.project) {
                        let more = if x.system.trim().is_empty() { "" } else { ". Ses consignes s'appliquent." };
                        ui.label(RichText::new(format!("Dans le projet {}{more}", x.name)).color(p.dim));
                    }
                    ui.label(RichText::new("Pose ta première question").font(semi(18.0)));
                    ui.label(RichText::new("Glisse ici un document, du code ou une image pour travailler dessus.").color(p.dim));
                    if !model.is_empty() {
                        ui.label(RichText::new(if away { format!("Ta demande part chez {}, sans tes données personnelles.", online::host(&model)) } else { "Tout reste sur ton PC.".into() }).color(p.dim));
                    }
                }
            }
            let msgs = std::mem::take(&mut self.desk.talk.msgs);
            for (i, m) in msgs.iter().enumerate() {
                self.bubble(ui, m, i, &mut copied);
            }
            self.desk.talk.msgs = msgs;
            if busy {
                let (id, m, mut note, since) = {
                    let l = lock(&live);
                    (l.id, l.msg.clone(), l.note.clone(), l.since)
                };
                if m.text.is_empty() && m.think.is_empty() {
                    let st = lock(&s.0.live).clone();
                    let all = st["models"].as_array().cloned().unwrap_or_default();
                    let mine = all.iter().find(|m| m["serving"].as_u64() == Some(id)).cloned();
                    // La place libre prendra la question : elle n'attend que si toutes les autres travaillent.
                    let other = all.iter().find(|m| ["lecture", "réponse"].contains(&m["phase"].as_str().unwrap_or("")));
                    let wait = mine.is_none() && st["waiting"].as_u64() > Some(0);
                    let st = mine.clone().unwrap_or(st);
                    // Tant que le moteur n'a pas pris la question, elle attend : dire « chargement » ferait croire à une panne.
                    if note.starts_with("Chargement") {
                        if mine.is_some_and(|m| m["phase"] != "chargement") {
                            note = "Lecture de la question".into();
                        } else if let Some(m) = other.filter(|_| wait) {
                            note = format!("{} répond à un autre outil. Ta question passe juste après", m["model"].as_str().unwrap_or("Le moteur"));
                        }
                    }
                    let (a, b) = (st["tokens"].as_u64().unwrap_or(0), st["prompt"].as_u64().unwrap_or(0));
                    let more = if note.starts_with("Lecture") && b > 0 && a > 0 { format!(", {a} sur {b} morceaux de mots") } else { String::new() };
                    ui.label(RichText::new(format!("{note}{more}, {} s", since.map_or(0, |t| t.elapsed().as_secs()))).color(p.dim));
                    ui.ctx().request_repaint_after(Duration::from_millis(500));
                } else {
                    self.bubble(ui, &m, usize::MAX, &mut copied);
                }
            }
        });
        if goto {
            self.desk.view = View::Models;
        }
        if let Some(t) = copied {
            ui.ctx().copy_text(t);
            *lock(&self.toast) = Some(("Copié".into(), Instant::now()));
        }

        for e in &self.desk.errors {
            small(ui, e, p.bad);
        }
        if !self.desk.joined.is_empty() {
            ui.horizontal(|ui| {
                let mut out = None;
                for (i, j) in self.desk.joined.iter().enumerate() {
                    let n = match j {
                        Join::Image(p) => p.file_name().unwrap_or_default().to_string_lossy().into_owned(),
                        Join::Text { name, .. } => name.clone(),
                    };
                    if ui.add(Button::new(RichText::new(format!("{n}  ×")).size(12.5)).fill(p.track)).on_hover_text("Retirer").clicked() {
                        out = Some(i);
                    }
                }
                if let Some(i) = out {
                    self.desk.joined.remove(i);
                }
                let sees = list.iter().any(|m| m.id == model && m.sees);
                if !sees && away && self.desk.joined.iter().any(|j| matches!(j, Join::Image(_))) {
                    small(ui, if online::store().config().pictures { "Ce modèle ne voit pas les images. Elle restera ici." } else { "L'image restera sur ton PC. Réglages, Modèles en ligne, permet de l'envoyer." }, p.warn);
                } else if !sees && self.desk.joined.iter().any(|j| matches!(j, Join::Image(_))) {
                    small(ui, "Ce modèle ne voit pas les images. Choisis un modèle de vision.", p.warn);
                }
            });
        }
        Frame::new().fill(p.card).corner_radius(10).inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            if self.desk.speech.is_some() {
                return self.speech_bar(ui);
            }
            // Entrée envoie, Maj+Entrée va à la ligne : à lire avant que le champ ne prenne la touche.
            let id = Id::unique("question");
            let enter = ui.memory(|m| m.has_focus(id)) && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
            ui.add(TextEdit::multiline(&mut self.desk.input).id(id).frame(Frame::NONE).desired_rows(2).desired_width(f32::INFINITY).hint_text(RichText::new("Écris ta question").color(p.dim)));
            ui.horizontal(|ui| {
                if ui.button("Joindre un fichier").clicked() {
                    self.desk.errors.clear();
                    self.desk.choose(false);
                }
                if ui.add_enabled(!busy && !model.is_empty(), Button::new("Parler")).on_hover_text(if away { "Pose ta question à voix haute et écoute la réponse. Ta voix reste ici ; le texte part au modèle en ligne." } else { "Pose ta question à voix haute et écoute la réponse. Rien ne sort de ton PC." }).clicked() {
                    self.talk_aloud(&model);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let ready = !model.is_empty() && !self.desk.input.trim().is_empty();
                    if busy {
                        if ui.button("Arrêter").clicked() {
                            chat::halt(&s, &self.desk.live, &self.desk.stop);
                        }
                    } else {
                        let b = Button::new(RichText::new("Envoyer").color(p.bg)).fill(if ready { p.brand } else { p.dim });
                        if ui.add_enabled(ready, b).clicked() || enter && ready {
                            self.send(model.clone());
                        }
                    }
                });
            });
        });
    }

    /// La conversation vocale : envoie ce qui a été dit, et s'arrête avec la vue ou sur une erreur.
    fn follow_speech(&mut self, model: &str, busy: bool) {
        let Some(x) = &self.desk.speech else { return };
        if let Some(e) = x.error() {
            self.desk.errors = vec![e];
        }
        if x.over() {
            self.desk.speech = None;
        } else if !busy && let Some(t) = x.heard() {
            self.desk.input = t;
            self.send(model.to_owned());
            if let Some(x) = &self.desk.speech {
                x.sent();
            }
        }
    }

    /// Ce qui se passe pendant qu'on parle, à la place du champ de saisie.
    fn speech_bar(&mut self, ui: &mut Ui) {
        use speech::Step::*;
        let p = pal(ui);
        let Some(x) = &self.desk.speech else { return };
        let step = x.step();
        let (title, what) = match step {
            Opening => ("Ouverture du micro", "La voix et la transcription se préparent."),
            Listening => ("Je t'écoute", "Parle normalement. Un court silence suffit pour envoyer."),
            Hearing => ("Je transcris", "Ta phrase devient du texte, sur ton PC."),
            Thinking => ("Je réfléchis", "La réponse sera lue dès sa première phrase."),
            Speaking => ("Je réponds", "Le micro est fermé pendant la lecture."),
        };
        let l = x.level();
        ui.ctx().request_repaint_after(Duration::from_millis(if step == Listening { 40 } else { 150 }));
        ui.label(RichText::new(title).font(semi(15.0)));
        small(ui, x.delay().map_or(what.to_owned(), |d| format!("{what} Dernière réponse commencée après {} s.", format!("{d:.1}").replace('.', ","))), p.dim);
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 6.0), Sense::hover());
        bar(ui.painter(), r, if step == Listening { l.sqrt() } else { 0.0 }, p.track, if l > 0.98 { p.bad } else { p.brand });
        ui.add_space(4.0);
        let (mut skip, mut end) = (false, false);
        ui.horizontal(|ui| {
            skip = ui.add_enabled(matches!(step, Thinking | Speaking), Button::new("Couper la réponse")).clicked();
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| end = ui.button("Fermer le micro").clicked());
        });
        if skip || end {
            x.skip();
            chat::halt(&self.desk.studio, &self.desk.live, &self.desk.stop);
        }
        if end {
            self.desk.speech = None;
        }
    }

    /// Ouvre la conversation vocale, ou dit ce qui manque.
    fn talk_aloud(&mut self, model: &str) {
        let s = self.desk.studio.clone();
        let ears = [self.desk.listen.clone(), "whisper-small".into(), "whisper-base".into(), self.listener()];
        let ear = ears.into_iter().find(|x| s.has(x).is_some());
        let set = s.settings().voice;
        // Une voix imitée sans la voix naturelle répondrait trop lentement.
        let natural = s.has(crate::studio::reader::MODEL).is_some();
        let list: Vec<String> = crate::studio::voice::choices(&s).into_iter().map(|v| v.0).filter(|id| natural || media::asset(id).is_some()).collect();
        let tongue = list.iter().find(|id| **id == set).or(list.first()).cloned();
        self.desk.errors.clear();
        match (ear, tongue) {
            (Some(e), Some(t)) => self.desk.speech = Some(speech::Speech::start(&s, model.to_owned(), e, t, self.desk.live.clone())),
            (None, _) => self.desk.errors.push("Pour parler, installe d'abord un modèle Whisper dans l'onglet Voix.".into()),
            _ => self.desk.errors.push("Pour entendre la réponse, installe d'abord une voix dans l'onglet Voix.".into()),
        }
    }

    fn send(&mut self, model: String) {
        let fast = self.hw.get().is_some_and(|h| h.gpus.iter().any(|g| g.discrete && g.vram > 5 << 30));
        let d = &mut self.desk;
        d.errors.clear();
        let text = std::mem::take(&mut d.input).trim().to_owned();
        if d.talk.title.is_empty() {
            d.talk.title = text.lines().next().unwrap_or("").chars().take(48).collect();
        }
        d.talk.msgs.push(Msg { user: true, text, joined: std::mem::take(&mut d.joined), ..Default::default() });
        d.keep();
        d.stop = Arc::new(AtomicBool::new(false));
        let mine = d.studio.settings().system;
        let project = d.hist.book.shelf.project(d.talk.project).map_or("", |x| x.system.trim());
        let aloud = if d.speech.is_some() { speech::GUIDE } else { "" };
        let guide = [mine.trim(), project, aloud].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join("\n\n");
        chat::ask(&d.studio, &d.talk, model, &guide, fast, d.live.clone(), d.stop.clone());
    }

    fn bubble(&mut self, ui: &mut Ui, m: &Msg, i: usize, copied: &mut Option<String>) {
        let p = pal(ui);
        if m.user {
            ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
                Frame::new().fill(p.track).corner_radius(12).inner_margin(Margin::symmetric(14, 9)).show(ui, |ui| {
                    ui.set_max_width(ui.available_width() * 0.8);
                    ui.with_layout(Layout::top_down(Align::Min), |ui| {
                        for j in &m.joined {
                            match j {
                                Join::Image(f) => {
                                    if let Some(t) = self.desk.picture(ui.ctx(), f, 480) {
                                        ui.add(Image::new(&t).max_size(vec2(240.0, 180.0)).corner_radius(8));
                                    }
                                }
                                Join::Text { name, .. } => {
                                    small(ui, name, p.brand);
                                }
                            }
                        }
                        ui.add(Label::new(RichText::new(&m.text).size(14.5)).selectable(true));
                    });
                });
            });
        } else {
            if !m.think.is_empty() {
                CollapsingHeader::new(RichText::new("Raisonnement").size(12.5).color(p.dim)).id_salt(("pense", i)).default_open(m.text.is_empty()).show(ui, |ui| {
                    ui.add(Label::new(RichText::new(m.think.trim()).size(13.0).color(p.dim)).selectable(true));
                });
            }
            rich(ui, &m.text, i, copied);
            if !m.error.is_empty() {
                ui.label(RichText::new(&m.error).color(p.bad));
            }
            ui.horizontal(|ui| {
                let mut t = online::label(&m.model);
                if m.speed > 0.0 {
                    t += &format!(", {} tokens/s", format!("{:.1}", m.speed).replace('.', ","));
                }
                if m.part > 0.0 && m.part < 0.995 {
                    t += &format!(", a lu les passages utiles ({:.0} % du document)", (m.part * 100.0).max(1.0));
                }
                small(ui, t, p.dim);
                if i != usize::MAX && !m.text.is_empty() && ui.add(Button::new(RichText::new("Copier").size(12.5)).fill(Color32::TRANSPARENT)).clicked() {
                    *copied = Some(m.text.clone());
                }
            });
            if let Some(a) = &m.away {
                self.away_line(ui, a, i);
            }
        }
        ui.add_space(8.0);
    }

    /// Où se trouve le modèle en ce moment : carte graphique, RAM, SSD.
    fn split_bar(&self, ui: &mut Ui, list: &[Choice], model: &str) {
        let p = pal(ui);
        if online::is(model) {
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
            let t = format!("{} calcule sur ses serveurs. Tes données personnelles sont cachées avant l'envoi.", online::host(model));
            clipped(ui, pos2(r.left(), r.center().y), r.width(), &t, reg(12.5), p.dim);
            return;
        }
        let st = lock(&self.desk.studio.0.live).clone();
        let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
        let c = &st["cache"];
        let n = |v: &serde_json::Value| v.as_u64().unwrap_or(0) as f32;
        let track = Rect::from_min_size(pos2(r.left(), r.top() + 4.0), vec2(r.width(), 6.0));
        let engine = st["engine"].as_str().unwrap_or("");
        let total = n(&st["resident"]) + n(&c["total"]);
        if engine == "CStudio" && total > 0.0 && n(&c["total"]) > 0.0 {
            let ram = n(&st["resident"]) + n(&c["used"]);
            let vram = n(&c["vram_used"]);
            ui.painter().rect_filled(track, 3, p.disk);
            let mut x = track.left();
            for (v, col) in [(vram, p.gpu), (ram, p.ram)] {
                let w = track.width() * (v / total).clamp(0.0, 1.0);
                ui.painter().rect_filled(Rect::from_min_size(pos2(x, track.top()), vec2(w, 6.0)), 3, col);
                x += w;
            }
            let mut x = r.left();
            for (name, v, col) in [("Carte graphique", vram, p.gpu), ("RAM", ram, p.ram), ("SSD", (total - ram - vram).max(0.0), p.disk)] {
                ui.painter().circle_filled(pos2(x + 4.0, r.top() + 22.0), 3.5, col);
                let t = clipped(ui, pos2(x + 13.0, r.top() + 22.0), 220.0, &format!("{name} {}", gb(v / 1e9)), reg(12.5), p.text);
                x = t.right() + 18.0;
            }
            let read = n(&c["read"]);
            // Sous un huitième du modèle, le SSD est relu sans cesse : autant dire comment y remédier.
            let (note, col) = if n(&c["budget"]) < n(&c["total"]) / 8.0 {
                ("Mémoire presque pleine : ferme des logiciels pour accélérer ce modèle.".into(), p.warn)
            } else {
                (format!("{} lus sur le SSD depuis le chargement", gb(read / 1e9)), p.dim)
            };
            clipped(ui, pos2(x, r.top() + 22.0), r.right() - x, &note, reg(12.5), col);
            resp.on_hover_text("CStudio déplace en temps réel les parties utiles du modèle entre ta carte, ta RAM et ton SSD. Si un autre logiciel a besoin de mémoire, il lui en rend.");
        } else {
            let m = list.iter().find(|m| m.id == model);
            let idle = match self.desk.studio.settings().idle_minutes {
                0 => "Il la garde jusqu'à la fermeture de configmam.".into(),
                1 => "Il la rend après une minute sans question.".into(),
                n => format!("Il la rend après {n} minutes sans question."),
            };
            let t = match (st["phase"].as_str().unwrap_or(""), engine, m) {
                ("chargement", ..) => format!("Chargement de {}", st["model"].as_str().unwrap_or("")),
                (_, "llama.cpp", _) => format!("{} est en mémoire, moteur llama.cpp {}. {}", st["model"].as_str().unwrap_or(""), engines::find("llama").map_or("", |x| engines::label(x.1)), idle),
                (_, "CStudio", _) => format!("{} est en mémoire, moteur CStudio.", st["model"].as_str().unwrap_or("")),
                (_, _, Some(m)) if m.prepared => "Modèle réparti entre carte graphique, RAM et SSD. Il se charge à la première question.".into(),
                (_, _, Some(_)) => "Le modèle se charge à la première question.".into(),
                _ => String::new(),
            };
            let also: Vec<&str> = st["models"].as_array().into_iter().flatten().filter(|m| m["engine"] != "" && m["model"] != st["model"]).filter_map(|m| m["model"].as_str()).collect();
            let t = if also.is_empty() { t } else { format!("{t} Aussi en mémoire : {}.", also.join(", ")) };
            clipped(ui, pos2(r.left(), r.center().y), r.width(), &t, reg(12.5), p.dim);
        }
    }

    // ------------------------------------------------------------ images

    fn image_view(&mut self, ui: &mut Ui, h: &Hw) {
        let p = pal(ui);
        let s = self.desk.studio.clone();
        let have = lock(&s.0.assets).clone();
        let usable: Vec<(String, String)> = media::all()
            .filter(|a| a.kind == Kind::Image && have.contains_key(a.id))
            .map(|a| (a.id.to_owned(), a.name.to_owned()))
            .chain(have.keys().filter_map(|k| Some((k.clone(), k.strip_prefix("perso:")?.to_owned()))))
            .collect();
        if !usable.is_empty() {
            let mut model = s.settings().image;
            if !usable.iter().any(|x| x.0 == model) {
                model = usable[0].0.clone();
            }
            card(ui, |ui| {
                ui.add(TextEdit::multiline(&mut self.desk.prompt).desired_rows(3).desired_width(f32::INFINITY).hint_text(RichText::new("Décris l'image. La plupart des modèles comprennent mieux l'anglais.").color(p.dim)));
                ui.horizontal_wrapped(|ui| {
                    ComboBox::from_id_salt("image").selected_text(usable.iter().find(|x| x.0 == model).map_or("", |x| &x.1)).width(190.0).show_ui(ui, |ui| {
                        for (id, name) in &usable {
                            if ui.selectable_label(*id == model, name).clicked() {
                                s.change(|s| s.image = id.clone());
                                self.desk.steps = 0;
                            }
                        }
                    });
                    segmented(ui, &mut self.desk.size, &[((512, 512), "Carré"), ((512, 768), "Portrait"), ((768, 512), "Paysage"), ((1024, 1024), "Grand")]);
                });
                let usual = media::asset(&model).map_or(20, |a| a.steps);
                let mut steps = if self.desk.steps == 0 { usual } else { self.desk.steps };
                ui.horizontal(|ui| {
                    ui.set_min_height(31.0);
                    ui.label("Étapes");
                    if ui.add(Slider::new(&mut steps, 1..=40)).on_hover_text(format!("{usual} conseillées pour ce modèle. Plus d'étapes, plus de détails et plus d'attente.")).changed() {
                        self.desk.steps = steps;
                    }
                    let mut keep = self.desk.seed.is_some();
                    if ui.checkbox(&mut keep, "Garder le même tirage").on_hover_text("La même description redonne la même image : pratique pour n'en changer qu'un mot.").changed() {
                        self.desk.seed = keep.then(|| Instant::now().elapsed().as_nanos() as u64 ^ self.desk.talk.id & 0x7FFF_FFFF);
                    }
                });
                ui.horizontal(|ui| {
                    match self.desk.from.clone() {
                        Some(f) => {
                            if let Some(t) = self.desk.picture(ui.ctx(), &f, 200) {
                                ui.add(Image::new(&t).max_size(vec2(72.0, 54.0)).corner_radius(6));
                            }
                            if model != "flux2-klein" {
                                ui.label("Liberté");
                                ui.add(Slider::new(&mut self.desk.strength, 0.2..=0.95).show_value(false)).on_hover_text("À gauche, reste proche de l'image de départ. À droite, réinvente.");
                            }
                            if ui.button("Retirer").clicked() {
                                self.desk.from = None;
                            }
                        }
                        None => {
                            if ui.button("Partir d'une image").clicked() {
                                self.desk.choose(false);
                            }
                        }
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let ok = !self.desk.prompt.trim().is_empty() && !s.running("image");
                        let b = Button::new(RichText::new("Créer l'image").color(p.bg)).fill(if ok { p.brand } else { p.dim });
                        if ui.add_enabled(ok, b).clicked() {
                            let seed = self.desk.seed.unwrap_or_else(|| std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_millis() as u64 & 0x7FFF_FFFF));
                            // Sinon l'ébauche de l'image précédente s'affiche en attendant la nouvelle.
                            let _ = std::fs::remove_file(media::preview());
                            self.desk.pics.remove(&media::preview());
                            media::paint(&s, Paint { model: model.clone(), prompt: self.desk.prompt.trim().to_owned(), size: self.desk.size, steps, seed, from: self.desk.from.clone(), strength: self.desk.strength }, h.clone());
                        }
                    });
                });
                if self.job_line(ui, "image") && let Some(t) = self.desk.picture(ui.ctx(), &media::preview(), 512) {
                    let k = 360.0 / t.resolution_vec2().max_elem().max(1.0);
                    ui.add(Image::new(&t).fit_to_exact_size(t.resolution_vec2() * k).corner_radius(8));
                }
                if let Some(j) = s.job("image").filter(|j| j.state == State::Done)
                    && let Some((path, time)) = j.note.split_once('\n')
                {
                    let path = PathBuf::from(path);
                    if let Some(t) = self.desk.picture(ui.ctx(), &path, 1024) {
                        ui.add(Image::new(&t).max_size(vec2(ui.available_width(), 460.0)).corner_radius(8));
                    }
                    ui.horizontal(|ui| {
                        if ui.button("Ouvrir").clicked() {
                            open_path(&path);
                        }
                        if ui.button("Voir dans le dossier").clicked() {
                            show_in_folder(&path);
                        }
                        if ui.button("Repartir de cette image").clicked() {
                            self.desk.from = Some(path.clone());
                        }
                        small(ui, format!("Créée en {time}"), p.dim);
                    });
                }
            });
            ui.add_space(4.0);
        }
        self.asset_card(ui, h, Kind::Image, "Modèles d'images");
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.set_min_height(31.0);
                ui.label(RichText::new("Tu as déjà un modèle Stable Diffusion (.safetensors ou .gguf) ? Dépose-le dans ce dossier.").color(p.dim));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Ouvrir le dossier").clicked() {
                        let d = s.dirs()[0].join("studio").join("perso");
                        let _ = std::fs::create_dir_all(&d);
                        open_path(&d);
                    }
                });
            });
        });
    }

    // ------------------------------------------------------------ vidéos

    fn video_view(&mut self, ui: &mut Ui, h: &Hw) {
        let p = pal(ui);
        let s = self.desk.studio.clone();
        let usable: Vec<(&'static Asset, &'static video::Recipe)> = media::all().filter(|a| a.kind == Kind::Video && s.has(a.id).is_some()).filter_map(|a| Some((a, video::recipe(a.id)?))).collect();
        let running = s.running("video");
        if self.desk.film.0.elapsed() > Duration::from_secs(1) {
            self.desk.film = (Instant::now(), video::current());
        }
        if let Some((a, r)) = usable.iter().find(|x| x.0.id == self.desk.clip).or(usable.first()).copied() {
            if !r.sizes.iter().any(|x| x.0 == self.desk.shape) {
                self.desk.shape = r.sizes[0].0;
            }
            card(ui, |ui| {
                ui.add(TextEdit::multiline(&mut self.desk.scene).desired_rows(3).desired_width(f32::INFINITY).hint_text(RichText::new("Décris la scène : le sujet, ce qu'il fait, le décor, la lumière, le mouvement de la caméra.").color(p.dim)));
                ui.horizontal_wrapped(|ui| {
                    ComboBox::from_id_salt("video").selected_text(a.name).width(190.0).show_ui(ui, |ui| {
                        for (v, x) in &usable {
                            if ui.selectable_label(v.id == a.id, v.name).clicked() {
                                self.desk.clip = v.id.into();
                                self.desk.shape = x.sizes[0].0; // le format conseillé pour ce modèle
                            }
                        }
                    });
                    // La HD demande une carte capable d'en calculer assez d'images à la fois.
                    let large = h.best_gpu().is_some_and(|g| g.vram >= 6 << 30);
                    let sizes: Vec<_> = r.sizes.iter().filter(|x| large || x.1 != "HD").copied().collect();
                    segmented(ui, &mut self.desk.shape, &sizes);
                });
                ui.horizontal(|ui| {
                    ui.set_min_height(31.0);
                    ui.label("Durée");
                    if r.starts_from_image {
                        segmented(ui, &mut self.desk.secs, &[(1, "1 s"), (2, "2 s"), (5, "5 s"), (10, "10 s"), (20, "20 s")]);
                    } else {
                        self.desk.secs = self.desk.secs.min(5);
                        segmented(ui, &mut self.desk.secs, &[(1, "1 s"), (2, "2 s"), (5, "5 s")]);
                    }
                    let t = match video::expect(r, self.desk.shape, self.desk.secs * r.fps + 1) {
                        Some(t) => format!("Environ {} sur ta machine", video::duration(t)),
                        None => "La durée sera connue après la première étape".into(),
                    };
                    small(ui, t, p.dim).on_hover_text("Tu peux arrêter à tout moment, même éteindre l'ordinateur : le calcul reprend à la dernière étape terminée.");
                });
                ui.horizontal(|ui| {
                    if r.starts_from_image {
                        match self.desk.opening.clone() {
                            Some(f) => {
                                if let Some(t) = self.desk.picture(ui.ctx(), &f, 200) {
                                    ui.add(Image::new(&t).max_size(vec2(72.0, 54.0)).corner_radius(6));
                                }
                                if ui.button("Retirer").clicked() {
                                    self.desk.opening = None;
                                }
                            }
                            None => {
                                if ui.button("Partir d'une image").clicked() {
                                    self.desk.choose(false);
                                }
                            }
                        }
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let ok = !self.desk.scene.trim().is_empty() && !running;
                        let b = Button::new(RichText::new("Créer la vidéo").color(p.bg)).fill(if ok { p.brand } else { p.dim });
                        if ui.add_enabled(ok, b).clicked() {
                            let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_millis() as u64 % 1_000_000_000);
                            let from = self.desk.opening.clone().filter(|_| r.starts_from_image);
                            let f = video::Film::new(a.id, self.desk.scene.trim(), self.desk.shape, self.desk.secs * r.fps + 1, seed, from);
                            self.start_film(Some(f), h);
                        }
                    });
                });
            });
            ui.add_space(4.0);
        }
        if let Some(f) = self.desk.film.1.clone() {
            card(ui, |ui| self.film_card(ui, h, &f, running));
            ui.add_space(4.0);
        }
        self.asset_card(ui, h, Kind::Video, "Modèles de vidéo");
    }

    fn start_film(&mut self, new: Option<video::Film>, h: &Hw) {
        if new.is_some() {
            video::forget(); // sinon l'ébauche précédente resterait affichée
            (self.desk.screen, self.desk.shown) = (None, (None, u32::MAX));
        }
        self.desk.playing = None;
        if let Some(f) = &new {
            self.desk.film = (Instant::now() + Duration::from_secs(1), Some(f.clone()));
        }
        video::film(&self.desk.studio, new, h.clone());
    }

    /// La vidéo en cours, en pause ou terminée.
    fn film_card(&mut self, ui: &mut Ui, h: &Hw, f: &video::Film, running: bool) {
        let p = pal(ui);
        let fps = video::recipe(&f.model).map_or(24, |r| r.fps);
        self.job_line(ui, "video");
        let show = |d: &mut Desk, i: ColorImage| match &mut d.screen {
            Some(t) => t.set(i, TextureOptions::LINEAR),
            None => d.screen = Some(ui.ctx().load_texture("film", i, TextureOptions::LINEAR)),
        };
        if f.done.is_some() {
            let k = self.desk.playing.map_or(0, |t| (t.elapsed().as_secs_f32() * fps as f32) as u32 % f.made.max(1));
            if self.desk.shown != (None, k) && let Some(i) = video::frame(f, k) {
                show(&mut self.desk, i);
                self.desk.shown = (None, k);
            }
            if self.desk.playing.is_some() {
                ui.ctx().request_repaint_after(Duration::from_millis(1000 / fps as u64));
            }
        } else if let Some((at, i)) = video::sketch(f, self.desk.shown.0) {
            show(&mut self.desk, i);
            self.desk.shown = (Some(at), u32::MAX);
        }
        if let Some(t) = &self.desk.screen {
            let r = ui.add(Image::new(t).max_size(vec2(ui.available_width(), 300.0)).corner_radius(8).sense(Sense::click()));
            if f.done.is_some() && r.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                self.desk.playing = if self.desk.playing.is_some() { None } else { Some(Instant::now()) };
            }
        }
        ui.horizontal(|ui| {
            if let Some(path) = &f.done {
                if ui.button(if self.desk.playing.is_some() { "Pause" } else { "Lire" }).clicked() {
                    self.desk.playing = if self.desk.playing.is_some() { None } else { Some(Instant::now()) };
                }
                if ui.button("Ouvrir").clicked() {
                    open_path(path);
                }
                if ui.button("Voir dans le dossier").clicked() {
                    show_in_folder(path);
                }
                if video::recipe(&f.model).is_some_and(|r| r.starts_from_image) && ui.add_enabled(!running, Button::new("Prolonger de 2 s")).on_hover_text("La suite part de la dernière image. Change la description pour changer l'action.").clicked() {
                    let mut g = f.clone();
                    g.extend(2 * fps, self.desk.scene.trim());
                    if g.keep() {
                        self.desk.film = (Instant::now(), Some(g));
                        self.start_film(None, h);
                    }
                }
                small(ui, format!("{:.0} s de vidéo", f.made as f32 / fps as f32), p.dim);
            } else if !running {
                if ui.add(Button::new(RichText::new("Reprendre").color(p.bg)).fill(p.brand)).clicked() {
                    self.start_film(None, h);
                }
                if ui.button("Abandonner").clicked() {
                    video::forget();
                    self.desk.studio.forget("video");
                    (self.desk.film.1, self.desk.screen) = (None, None);
                }
                small(ui, match f.step {
                    0 => "En pause".into(),
                    1 => "En pause, 1 étape terminée".to_owned(),
                    n => format!("En pause, {n} étapes terminées"),
                }, p.dim);
            }
        });
    }

    pub fn asset_card(&mut self, ui: &mut Ui, h: &Hw, kind: Kind, name: &str) {
        let p = pal(ui);
        let b = Budget::new(h, 0);
        let s = self.desk.studio.clone();
        card(ui, |ui| {
            ui.label(RichText::new(name).font(semi(15.0)));
            ui.spacing_mut().item_spacing.y = 0.0;
            let mut v: Vec<(&'static Asset, Level)> = media::all().filter(|a| a.kind == kind).map(|a| (a, a.level(&b))).collect();
            v.sort_by_key(|x| x.1 == Level::No);
            for (a, l) in v {
                let here = s.has(a.id).is_some();
                let word = match l {
                    Level::Great => "",
                    Level::Ok => "",
                    Level::Slow => " Lent sur ta machine.",
                    Level::No => " Demande plus de mémoire que la tienne.",
                };
                let sub = format!("{}{word}", a.what);
                if s.job(&a.key()).is_some_and(|j| j.state != State::Done) {
                    ui.add_space(8.0);
                    ui.label(RichText::new(a.name).font(semi(14.0)));
                    if !self.job_line(ui, &a.key()) && ui.button("Réessayer").clicked() {
                        media::install(&s, a, h.clone());
                    }
                    ui.add_space(8.0);
                    continue;
                }
                row(ui, a.name, &sub, if l >= Level::Ok { p.dim } else { p.warn }, 190.0, |ui| {
                    if here {
                        self.erase_button(ui, a.id, |app| {
                            if let Err(e) = media::remove(&app.desk.studio, a.id) {
                                *lock(&app.toast) = Some((e, Instant::now()));
                            }
                        });
                        small(ui, "Installé", p.ok);
                    } else if l > Level::No {
                        if ui.add(Button::new(RichText::new("Installer").size(12.5)).fill(p.track)).clicked() {
                            media::install(&s, a, h.clone());
                        }
                        small(ui, mem(a.size()), p.dim);
                    }
                });
            }
        });
        ui.add_space(4.0);
    }

    /// Bouton en deux temps : le second clic, dans les quatre secondes, supprime.
    pub fn erase_button(&mut self, ui: &mut Ui, id: &str, act: impl FnOnce(&mut App)) {
        let p = pal(ui);
        let sure = self.desk.erase.as_ref().is_some_and(|(k, t)| k == id && t.elapsed() < Duration::from_secs(4));
        let b = Button::new(RichText::new(if sure { "Confirmer" } else { "Supprimer" }).size(12.5).color(if sure { p.bad } else { p.text }));
        if ui.add(b).clicked() {
            if sure {
                self.desk.erase = None;
                act(self);
            } else {
                self.desk.erase = Some((id.to_owned(), Instant::now()));
                ui.ctx().request_repaint_after(Duration::from_secs(4));
            }
        }
    }

    // ------------------------------------------------------------ voix

    /// Le modèle de transcription le plus précis parmi ceux installés.
    pub fn listener(&self) -> String {
        let s = &self.desk.studio;
        if s.has(&self.desk.listen).is_some() {
            return self.desk.listen.clone();
        }
        media::all().rev().find(|a| a.kind == Kind::Listen && s.has(a.id).is_some()).map_or(String::new(), |a| a.id.into())
    }

    fn voice_view(&mut self, ui: &mut Ui, h: &Hw) {
        let p = pal(ui);
        let s = self.desk.studio.clone();
        let of = |k: Kind| media::all().filter(|a| a.kind == k && s.has(a.id).is_some()).collect::<Vec<_>>();
        self.read_card(ui);
        self.own_card(ui);
        let ears = of(Kind::Listen);
        if !ears.is_empty() {
            let cur = self.listener();
            card(ui, |ui| {
                ui.label(RichText::new("Transcrire un enregistrement").font(semi(15.0)));
                ui.horizontal(|ui| {
                    ComboBox::from_id_salt("ecoute").selected_text(media::asset(&cur).map_or("", |a| a.name)).show_ui(ui, |ui| {
                        for v in &ears {
                            if ui.selectable_label(v.id == cur, v.name).clicked() {
                                self.desk.listen = v.id.into();
                            }
                        }
                    });
                    small(ui, "Un son ou une vidéo. Tu peux aussi glisser un fichier ici.", p.dim);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add_enabled(!s.running("ecoute"), Button::new("Choisir un fichier")).clicked() {
                            self.desk.own.aim = super::voice_page::Aim::Listen;
                            self.desk.choose(false);
                        }
                    });
                });
                self.job_line(ui, "ecoute");
                if let Some(j) = s.job("ecoute").filter(|j| j.state == State::Done) {
                    ui.add(Label::new(RichText::new(&j.note).size(14.5)).selectable(true));
                    ui.horizontal(|ui| {
                        if ui.button("Copier").clicked() {
                            ui.ctx().copy_text(j.note.clone());
                        }
                        if ui.button("Travailler dessus").on_hover_text("Joint la transcription à la discussion").clicked() {
                            self.desk.joined.push(Join::Text { name: "Transcription".into(), text: j.note.clone() });
                            self.desk.view = View::Chat;
                        }
                    });
                }
            });
            ui.add_space(4.0);
        }
        self.clean_card(ui);
        self.asset_card(ui, h, Kind::Read, "Voix naturelle");
        self.asset_card(ui, h, Kind::Voice, "Voix légères");
        self.asset_card(ui, h, Kind::Clone, "Voix imitée");
        self.asset_card(ui, h, Kind::Listen, "Transcription");
        self.asset_card(ui, h, Kind::Clean, "Nettoyage");
    }

    // ------------------------------------------------------------ modèles

    fn studio_models(&mut self, ui: &mut Ui, h: &Hw) {
        let p = pal(ui);
        let s = self.desk.studio.clone();
        let b = Budget::new(h, self.shared.get().ram_total.saturating_sub(self.shared.get().ram_used));
        self.text_jobs(ui);
        self.online_card(ui);
        let list = lock(&s.0.models).clone();
        if !list.is_empty() {
            card(ui, |ui| {
                ui.label(RichText::new("Installés").font(semi(15.0)));
                ui.spacing_mut().item_spacing.y = 0.0;
                for m in &list {
                    let mut sub = mem(m.size);
                    sub += if m.prepared { ", réparti entre carte, RAM et SSD par le moteur CStudio" } else if m.ours { ", en mémoire avec le moteur CStudio" } else { ", en mémoire avec llama.cpp" };
                    if m.mmproj.is_some() {
                        sub += ", voit les images";
                    }
                    row(ui, &m.id, &sub, p.dim, 200.0, |ui| {
                        self.erase_button(ui, &m.id, |app| {
                            if let Err(e) = app.desk.studio.delete(m) {
                                *lock(&app.toast) = Some((e, Instant::now()));
                            }
                        });
                        if ui.add(Button::new(RichText::new("Discuter").size(12.5)).fill(p.track)).clicked() {
                            self.desk.use_model(&m.id);
                            self.desk.view = View::Chat;
                        }
                    });
                }
            });
            ui.add_space(4.0);
        }
        card(ui, |ui| {
            ui.label(RichText::new("Conseillés pour ta machine").font(semi(15.0)));
            ui.spacing_mut().item_spacing.y = 0.0;
            let mut seen = vec![];
            for (u, why) in [(ai::CHAT, "Pour discuter"), (ai::CODE, "Pour coder"), (ai::VISION, "Pour lire des images")] {
                let Some((m, f)) = ai::recommend(u, &b, self.ctx_k) else { continue };
                if seen.contains(&m.id) {
                    continue;
                }
                seen.push(m.id);
                let it = Item::library(m.name, m.id, m.size);
                let sub = format!("{why}, {}, {} à télécharger", speed(&f), gb(m.size));
                row(ui, m.name, &sub, p.dim, 130.0, |ui| self.install_button(ui, &it, &f, h, &b));
            }
            let light = light_model();
            if !list.iter().any(|m| m.id == light.id()) {
                let f = ai::estimate(&ai::Spec { params: 4.2, active: 4.2, size: light.size, uses: ai::CHAT, min_vram: 0.0, overhead: 0.2 }, &b, self.ctx_k);
                let sub = format!("Pour les petites machines : 1,6 Go de RAM au plus, sans carte graphique ni lecture d'images. {} à télécharger.", gb(light.size));
                row(ui, &light.name, &sub, p.dim, 130.0, |ui| self.install_button(ui, &light, &f, h, &b));
            }
            let big = big_model();
            if 18.6 + 1.5 > b.ram + b.vram && !list.iter().any(|m| m.id.to_lowercase().contains("qwen3-coder-30b") || m.id == big.id()) {
                let f = install::with_disk(ai::estimate(&ai::Spec { params: 30.5, active: 3.3, size: 18.6, uses: ai::CODE, min_vram: 0.0, overhead: 0.4 }, &b, self.ctx_k), "Qwen3-Coder-30B-A3B");
                row(ui, "Qwen3 Coder 30B", "Bien plus gros que ta mémoire : CStudio le répartit jusqu'au SSD. 18,6 Go à télécharger.", p.dim, 130.0, |ui| self.install_button(ui, &big, &f, h, &b));
            }
            let giant = Item::library("GPT-OSS 120B", "gpt-oss:120b", 63.4);
            if 63.4 + 1.5 > b.ram + b.vram && !list.iter().any(|m| m.id.to_lowercase().contains("gpt-oss-120b") || m.id == giant.id()) {
                let f = install::with_disk(ai::estimate(&ai::Spec { params: 117.0, active: 5.1, size: 63.4, uses: ai::CHAT, min_vram: 0.0, overhead: 0.4 }, &b, self.ctx_k), "gpt-oss-120b");
                row(ui, "GPT-OSS 120B", "Pour une question difficile qui peut attendre : moins d'un mot par seconde sur un PC de 16 Go. 63,4 Go à télécharger, répartis sur tes disques.", p.dim, 130.0, |ui| self.install_button(ui, &giant, &f, h, &b));
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui.button("Tous les modèles Ollama et Hugging Face").clicked() {
                    self.page = Page::Ai;
                    self.jump = true;
                }
            });
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui.button("Ouvrir le dossier des modèles").clicked() {
                open_path(&s.dirs()[0]);
            }
            if ui.button("Régler le calcul et la mémoire").clicked() {
                self.desk.view = View::Settings;
            }
        });
    }

    pub fn text_jobs(&mut self, ui: &mut Ui) {
        let v: Vec<_> = self.desk.studio.jobs().into_iter().filter(|j| j.key.starts_with("texte ")).collect();
        if v.is_empty() {
            return;
        }
        let p = pal(ui);
        card(ui, |ui| {
            ui.label(RichText::new("Installations").font(semi(15.0)));
            for j in v {
                ui.add_space(4.0);
                ui.label(RichText::new(&j.title).font(semi(14.0)));
                if !self.job_line(ui, &j.key) {
                    ui.horizontal(|ui| {
                        if j.state == State::Done {
                            ui.label(RichText::new(&j.note).color(p.ok));
                        } else {
                            small(ui, "Relance l'installation pour reprendre là où elle s'est arrêtée.", p.dim);
                        }
                        if ui.button("Retirer de la liste").clicked() {
                            self.desk.studio.forget(&j.key);
                        }
                    });
                }
            }
        });
        ui.add_space(4.0);
    }

    /// « Installer », avec le choix des logiciels où ranger le modèle.
    pub fn install_button(&mut self, ui: &mut Ui, it: &Item, f: &Fit, h: &Hw, b: &Budget) {
        let p = pal(ui);
        let s = self.desk.studio.clone();
        let key = it.key();
        if s.running(&key) {
            ui.add_enabled(false, Button::new(RichText::new("En cours").size(12.5)).min_size(vec2(BTN.min(ui.available_width()), 28.0)));
            return;
        }
        let (here, had) = {
            let l = lock(&self.local);
            (install::present(l.as_ref()), install::already(it, &s, l.as_ref()))
        };
        let can = [it.ollama.is_some(), true, true];
        let (top, why) = install::best(f, here, can, b);
        let r = ui.add_sized(vec2(BTN.min(ui.available_width()), 28.0), Button::new(if had.contains(&true) { RichText::new("Installé").size(12.5).color(p.ok) } else { RichText::new("Installer").size(12.5) }).fill(p.track));
        if r.clicked() {
            let mut d = [false; 3];
            d[top] = !had[top];
            self.desk.dest = (key.clone(), d);
        }
        let frame = Frame::new().fill(p.card).stroke(Stroke::new(1.0, p.line)).corner_radius(10).inner_margin(Margin::same(14)).shadow(ui.visuals().popup_shadow);
        // Ni le style serré ni le texte justifié des menus : c'est un petit formulaire.
        Popup::menu(&r).style(style::StyleModifier::default()).layout(Layout::top_down(Align::Min)).frame(frame).close_behavior(PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
            ui.set_width(300.0);
            ui.spacing_mut().item_spacing.y = 7.0;
            ui.label(RichText::new("Installer dans").font(semi(14.0)));
            for i in [CSTUDIO, install::OLLAMA, install::LMSTUDIO] {
                let ok = here[i] && can[i] && !had[i];
                let mut t = NAMES[i].to_owned();
                if had[i] {
                    t += ", déjà installé";
                } else if i == top {
                    t += ", conseillé";
                } else if !here[i] {
                    t += ", pas installé sur ce PC";
                } else if !can[i] {
                    t += ", ne prend pas ce format";
                }
                ui.add_enabled(ok, Checkbox::new(&mut self.desk.dest.1[i], t));
            }
            small(ui, format!("{} : {why}.", NAMES[top]), p.dim);
            if f.disk && (self.desk.dest.1[0] || self.desk.dest.1[1]) {
                small(ui, "Ollama et LM Studio risquent de saturer ta mémoire avec ce modèle.", p.warn);
            }
            if self.desk.free.1 == 0 || self.desk.free.0.elapsed() > Duration::from_secs(3) {
                self.desk.free = (Instant::now(), studio::free_space(&s.dirs()[0]));
            }
            let what = if had[install::OLLAMA] { "Repris d'Ollama, sans rien télécharger".to_owned() } else { format!("{} à télécharger une seule fois", gb(it.size)) };
            small(ui, format!("{what}, {} libres sur {}.", gb(self.desk.free.1 as f32 / 1e9), s.dirs()[0].components().next().map_or(String::new(), |c| c.as_os_str().to_string_lossy().into_owned())), p.dim);
            ui.add_space(3.0);
            let any = self.desk.dest.1.iter().any(|x| *x);
            if ui.add_enabled(any, Button::new(RichText::new("Installer maintenant").color(p.bg)).fill(if any { p.brand } else { p.dim })).clicked() {
                let (local, c) = (self.local.clone(), ui.ctx().clone());
                install::start(&s, it, self.desk.dest.1, *b, h.clone(), move || {
                    *lock(&local) = Some(ai::scan());
                    c.request_repaint();
                });
                ui.close();
            }
        });
    }

    // ------------------------------------------------------------ connexions

    fn connect_view(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        let s = self.desk.studio.clone();
        let list = s.choices();
        let model = online::usual(&list, &[&s.settings().model]);
        card(ui, |ui| {
            ui.label(RichText::new("Outils de code").font(semi(15.0)));
            ui.label(RichText::new("Chaque outil s'ouvre branché sur le modèle choisi ici, pour cette session seulement. Sa configuration habituelle ne change pas.").color(p.dim));
            ui.horizontal(|ui| {
                ui.set_min_height(31.0);
                ui.label("Dans le dossier");
                let t = self.desk.folder.as_ref().map_or("Choisir".to_owned(), |f| shown(f));
                if ui.button(t).clicked() {
                    self.desk.choose(true);
                }
                if list.is_empty() {
                    small(ui, "Installe d'abord un modèle.", p.dim);
                    return;
                }
                ui.label("avec");
                ComboBox::from_id_salt("modele des outils").selected_text(if model.is_empty() { "Choisir un modèle".to_owned() } else { online::label(&model) }).width(260.0).truncate().show_ui(ui, |ui| {
                    for m in &list {
                        if ui.selectable_label(m.id == model, &m.name).clicked() {
                            s.change(|x| x.model = m.id.clone());
                        }
                    }
                });
            });
            if online::is(&model) {
                small(ui, format!("En ligne et payant : ce que l'outil lit de ton projet part chez {}, données personnelles cachées.", online::host(&model)), p.warn);
            }
            self.job_line(ui, "connexion");
            if let Some(j) = s.job("connexion").filter(|j| j.state == State::Done) {
                ui.label(RichText::new(j.note).color(p.ok));
            }
            ui.spacing_mut().item_spacing.y = 0.0;
            for a in connect::AGENTS {
                let here = a.find().is_some();
                row(ui, a.name, a.what, p.dim, 220.0, |ui| {
                    if here {
                        let ok = !model.is_empty() && self.desk.folder.is_some() && !s.running("connexion");
                        if ui.add_enabled(ok, Button::new(RichText::new("Ouvrir avec CStudio").size(12.5)).fill(p.track)).on_disabled_hover_text("Choisis d'abord un dossier et installe un modèle.").clicked()
                            && let Some(f) = self.desk.folder.clone()
                        {
                            connect::open(&s, a, model.clone(), f);
                        }
                    } else {
                        let t = if self.just_copied(a.name) { "Copié" } else { "Copier l'installation" };
                        if ui.add(Button::new(RichText::new(t).size(12.5))).on_hover_text(format!("À coller dans PowerShell :\n{}", a.get)).clicked() {
                            self.copy(ui.ctx(), a.name, a.get.into());
                        }
                    }
                });
            }
        });
        ui.add_space(4.0);
        card(ui, |ui| {
            ui.label(RichText::new("À savoir").font(semi(15.0)));
            ui.label(RichText::new("Un agent de code envoie plusieurs milliers de mots avant ta première question : sans carte rapide, compte plusieurs minutes. Prends un modèle qui tient dans ta mémoire et sait utiliser des outils, comme Bonsai 2 ou Qwen 3.5. Les petits Qwen 2.5 Coder ne savent pas.").color(p.dim));
        });
        ui.add_space(4.0);
        card(ui, |ui| {
            ui.label(RichText::new("Tout autre logiciel").font(semi(15.0)));
            ui.label(RichText::new("CStudio parle le langage d'OpenAI et celui d'Anthropic. Donne cette adresse à ton logiciel, avec n'importe quelle clé.").color(p.dim));
            let port = s.port();
            for (name, tail) in [("Compatible OpenAI", "/v1"), ("Compatible Anthropic", "")] {
                let url = format!("http://127.0.0.1:{}{tail}", port.unwrap_or(match s.settings().port { 0 => 11500, n => n }));
                ui.horizontal(|ui| {
                    ui.set_min_height(31.0);
                    ui.label(name);
                    ui.label(RichText::new(&url).font(FontId::monospace(13.5)));
                    if ui.button(if self.just_copied(name) { "Copié" } else { "Copier" }).clicked() {
                        self.copy(ui.ctx(), name, url.clone());
                    }
                });
            }
            ui.horizontal(|ui| match port {
                Some(_) => {
                    ui.label(RichText::new("Le serveur local est démarré.").color(p.ok));
                    if ui.button("Arrêter").clicked() {
                        let s = s.clone();
                        std::thread::spawn(move || s.stop_server());
                    }
                }
                None => {
                    if ui.button("Démarrer le serveur local").clicked() {
                        let s = s.clone();
                        std::thread::spawn(move || s.ensure());
                    }
                    small(ui, "Il ne répond qu'à cette machine.", p.dim);
                }
            });
        });
    }
}

pub fn shown(p: &Path) -> String {
    #[cfg(debug_assertions)]
    return crate::essai::anonymous(&p.to_string_lossy());
    #[cfg(not(debug_assertions))]
    p.to_string_lossy().into_owned()
}

/// Le gros modèle de code mis en avant quand il dépasse la mémoire.
fn big_model() -> Item {
    Item::library("Qwen3 Coder 30B", "qwen3-coder:30b", 18.6)
}

/// Quatre milliards de paramètres à trois valeurs (−1, 0, 1), avec sa tête de prédiction. Licence Apache 2.0.
fn light_model() -> Item {
    const FILE: &str = "Ternary-Bonsai-2-4B-PQ2_0-MTP-Q8_0.gguf";
    let file = crate::hf::File { path: FILE.into(), size: 1_274_642_176, sha: Some("0acf517de1dc3d85c403a60df6b8b07a4878ac174f368d4390be98406a4d6c0d".into()) };
    let q = crate::hf::Quant { name: "PQ2_0".into(), size: 1.27, parts: 1, tag: None, files: vec![file], mmproj: None };
    Item { name: "Bonsai 2 4B rapide".into(), ..Item::hub("prism-ml/Ternary-Bonsai-2-4B-gguf", &q) }
}

/// Commandes d'un son qui vient d'être créé.
pub fn heard(ui: &mut Ui, path: &Path, time: &str) {
    ui.horizontal(|ui| {
        if ui.button("Réécouter").clicked() {
            media::play(path);
        }
        if ui.button("Couper").clicked() {
            media::silence();
        }
        if ui.button("Voir le fichier").clicked() {
            show_in_folder(path);
        }
        small(ui, format!("Prêt en {time}"), pal(ui).dim);
    });
}
