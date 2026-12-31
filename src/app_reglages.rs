//! Page « Réglages » de CStudio. Chaque ligne dit ce qu'elle change ; un changement s'applique tout de suite.

use super::*;
use studio::{Disk, Settings};

/// Une ligne : nom et effet à gauche, commande à droite sur `right` points.
pub fn set(ui: &mut Ui, name: &str, sub: &str, right: f32, add: impl FnOnce(&mut Ui)) {
    let p = pal(ui);
    ui.add_space(5.0);
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().line_segment([r.left_center(), r.right_center()], Stroke::new(1.0, p.line));
    ui.add_space(1.0);
    ui.horizontal(|ui| {
        let w = ui.available_width() - right - 20.0;
        ui.allocate_ui_with_layout(vec2(w, 40.0), Layout::top_down(Align::Min), |ui| {
            ui.set_width(w);
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.label(name);
            ui.add(Label::new(RichText::new(sub).size(12.5).color(p.dim)).wrap());
        });
        ui.with_layout(Layout::right_to_left(Align::Center), add);
    });
}

/// Un choix parmi quelques-uns. L'alignement à droite dessine la liste à l'envers.
pub fn pick<T: PartialEq + Copy>(ui: &mut Ui, v: &mut T, items: &[(T, &str)]) {
    let back: Vec<(T, &str)> = items.iter().rev().copied().collect();
    ui.horizontal(|ui| segmented(ui, v, &back));
}

/// Curseur avec sa valeur en français ; `zero` remplace 0 quand il a un sens à part.
fn slide<N: emath::Numeric>(ui: &mut Ui, v: &mut N, range: std::ops::RangeInclusive<N>, step: f64, zero: &'static str) {
    let digits = if step < 0.1 { 2 } else { 0 };
    ui.horizontal(|ui| {
        ui.set_min_height(31.0);
        ui.spacing_mut().slider_width = 170.0;
        ui.add(Slider::new(v, range.clone()).step_by(step).show_value(false));
        let d = DragValue::new(v).range(range).speed(step).max_decimals(digits);
        let d = d.custom_formatter(move |x, _| if x == 0.0 && !zero.is_empty() { zero.into() } else { format!("{x:.digits$}").replace('.', ",") });
        ui.add(d.custom_parser(move |t| if t.trim() == zero { Some(0.0) } else { t.trim().replace(',', ".").parse().ok() }));
    });
}

/// Chemin raccourci par le milieu, pour tenir sur `n` caractères.
fn short(s: &str, n: usize) -> String {
    let len = s.chars().count();
    if len <= n {
        return s.into();
    }
    let (a, b) = (n / 3, n - n / 3 - 1);
    format!("{}…{}", s.chars().take(a).collect::<String>(), s.chars().skip(len - b).collect::<String>())
}

fn head(ui: &mut Ui, name: &str, sub: &str, g: &mut Settings, part: fn(&mut Settings, Settings)) {
    let p = pal(ui);
    ui.horizontal(|ui| {
        ui.set_min_height(31.0);
        ui.label(RichText::new(name).font(semi(15.0)));
        let mut best = g.clone();
        part(&mut best, Settings::default());
        // Rien à rétablir : pas de bouton.
        if serde_json::to_string(&best).ok() != serde_json::to_string(g).ok() {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add(Button::new(RichText::new("Rétablir les réglages conseillés").size(12.5)).fill(p.track)).clicked() {
                    *g = best;
                }
            });
        }
    });
    if !sub.is_empty() {
        small(ui, sub, p.dim);
    }
}

impl App {
    pub fn settings_view(&mut self, ui: &mut Ui) {
        let s = self.desk.studio.clone();
        // Pendant qu'on fait glisser un curseur, on n'écrit rien sur le disque.
        let mut g = self.desk.draft.take().unwrap_or_else(|| s.settings());
        let text = |g: &Settings| serde_json::to_string(g).unwrap_or_default();
        self.models_settings(ui, &mut g);
        self.online_settings(ui);
        self.answers_settings(ui, &mut g);
        self.compute_settings(ui, &mut g);
        self.engine_settings(ui, &mut g);
        self.creation_settings(ui, &mut g);
        self.history_settings(ui, &mut g);
        self.server_settings(ui, &mut g);
        if text(&g) != text(&s.settings()) {
            if ui.input(|i| i.pointer.any_down()) {
                self.desk.draft = Some(g);
            } else {
                s.change(|x| *x = g);
            }
        }
    }

    fn models_settings(&mut self, ui: &mut Ui, g: &mut Settings) {
        let p = pal(ui);
        let s = self.desk.studio.clone();
        let list = lock(&s.0.models).clone();
        card(ui, |ui| {
            head(ui, "Modèles", "", g, |g, d| {
                (g.think, g.second, g.keep_original) = (d.think, d.second, d.keep_original);
                if let Some(d) = g.disks.first().filter(|d| d.speed > 0.0) {
                    g.models = d.path.clone(); // le plus rapide des disques mesurés
                }
            });
            set(ui, "Modèle habituel", "Il répond aux nouvelles discussions, sauf dans un projet qui a le sien.", 300.0, |ui| {
                let all = s.choices();
                let now = crate::studio::online::usual(&all, &[&g.model]);
                let Some(seen) = all.iter().find(|m| m.id == now) else {
                    small(ui, "Aucun modèle installé", p.dim);
                    return;
                };
                ComboBox::from_id_salt("modele habituel").selected_text(&seen.name).width(284.0).truncate().show_ui(ui, |ui| {
                    for m in &all {
                        let t = if m.online { format!("{}, en ligne", m.name) } else { format!("{}, {}", m.name, mem(m.size)) };
                        if ui.selectable_label(m.id == now, t).clicked() {
                            g.model = m.id.clone();
                        }
                    }
                });
            });
            set(ui, "Réfléchir avant de répondre", "Les modèles qui savent le faire répondent plus juste, mais bien plus lentement.", 160.0, |ui| pick(ui, &mut g.think, &[(false, "Non"), (true, "Oui")]));
            set(ui, "Dossier des modèles", "Les prochains modèles s'installent là. Ceux déjà installés restent où ils sont et s'utilisent toujours.", 170.0, |ui| {
                if ui.add_enabled(self.desk.asking.is_none(), Button::new("Choisir un dossier")).clicked() {
                    self.desk.ask(Pick::Models);
                }
            });
            for d in g.disks.clone() {
                let on = g.models == d.path;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let full = shown(&d.path);
                    let n = ((ui.available_width() - 170.0) / 7.8).max(20.0) as usize;
                    if ui.radio(on, short(&full, n)).on_hover_text(full).clicked() {
                        g.models = d.path.clone();
                    }
                    small(ui, if d.speed > 0.0 { format!("{:.0} Mo/s mesurés", d.speed) } else { "débit pas mesuré".into() }, p.dim);
                });
            }
            set(ui, "Garder les fichiers d'origine", "Un très gros modèle est réorganisé pour ta machine, sans perte. Son fichier d'origine ne sert plus et double la place occupée.", 160.0, |ui| pick(ui, &mut g.keep_original, &[(false, "Non"), (true, "Oui")]));
            let two = !g.second.as_os_str().is_empty();
            let sub = if two { shown(&g.second) } else { "Automatique : un très gros modèle se répartit sur tes deux disques les plus rapides, quand la place le permet.".into() };
            set(ui, "Second disque", &sub, 250.0, |ui| {
                if ui.add_enabled(self.desk.asking.is_none(), Button::new(if two { "Changer" } else { "Choisir un dossier" })).clicked() {
                    self.desk.ask(Pick::Second);
                }
                if two && ui.button("Ne plus l'utiliser").on_hover_text("Les copies déjà faites restent dans ce dossier.").clicked() {
                    g.second.clear();
                }
            });
            if two {
                let big: Vec<_> = list.iter().filter(|m| m.prepared && !cstudio::prepare::files(&m.path).iter().any(|f| f.ends_with("experts-2.bin"))).collect();
                if big.is_empty() {
                    small(ui, "Aucun très gros modèle installé pour l'instant.", p.dim);
                }
                for m in big {
                    let key = format!("copie {}", m.id);
                    let copied = s.copy_of(m).is_some();
                    ui.horizontal(|ui| {
                        ui.set_min_height(31.0);
                        ui.label(&m.id);
                        small(ui, if copied { "recopié, utilisé au prochain chargement".into() } else { format!("{} à copier", mem(m.size)) }, p.dim);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if copied {
                                self.erase_button(ui, &key, |app| {
                                    let s = app.desk.studio.clone();
                                    s.stop_server(); // il lit peut-être cette copie
                                    app.told(s.drop_copy(m));
                                });
                            } else if !s.running(&key) && ui.button("Copier").clicked() {
                                s.change(|x| x.second = g.second.clone());
                                s.copy_model(m);
                            }
                        });
                    });
                    self.job_line(ui, &key);
                }
            }
            ui.add_space(6.0);
            if ui.button("Ouvrir le dossier des modèles").clicked() {
                open_path(&s.dirs()[0]);
            }
        });
        ui.add_space(4.0);
    }

    fn answers_settings(&mut self, ui: &mut Ui, g: &mut Settings) {
        let p = pal(ui);
        card(ui, |ui| {
            head(ui, "Réponses", "Valable dans les discussions de CStudio. Les outils de code envoient leurs propres valeurs.", g, |g, d| {
                (g.system, g.temperature, g.top_p, g.top_k, g.repeat, g.max_tokens, g.seed) = (d.system, d.temperature, d.top_p, d.top_k, d.repeat, d.max_tokens, d.seed);
            });
            ui.add_space(4.0);
            ui.label("Consigne personnelle");
            small(ui, "Le modèle la reçoit au début de chaque discussion, avant les consignes du projet.", p.dim);
            ui.add(TextEdit::multiline(&mut g.system).hint_text(RichText::new("Exemple : réponds en français simple, sans formules de politesse.").color(p.dim)).background_color(p.track).desired_rows(3).desired_width(f32::INFINITY).char_limit(4000).margin(Margin::symmetric(10, 7)));
            set(ui, "Liberté", "Basse, il choisit les mots les plus attendus. Haute, il surprend davantage et se trompe plus souvent.", 270.0, |ui| slide(ui, &mut g.temperature, 0.0..=2.0, 0.05, ""));
            set(ui, "Choix des mots", "Part des mots probables gardés à chaque pas. Plus bas, les réponses varient moins.", 270.0, |ui| slide(ui, &mut g.top_p, 0.05..=1.0, 0.05, ""));
            set(ui, "Mots candidats", "Nombre de mots entre lesquels il hésite à chaque pas.", 270.0, |ui| slide(ui, &mut g.top_k, 0..=200, 1.0, "sans limite"));
            set(ui, "Répétitions", "Au-dessus de 1, il évite de reprendre les mêmes mots. Trop haut, le code et les listes se dégradent.", 270.0, |ui| slide(ui, &mut g.repeat, 1.0..=1.5, 0.01, ""));
            set(ui, "Longueur maximale d'une réponse", "La réponse s'arrête là. Un mot compte pour un ou deux tokens.", 330.0, |ui| pick(ui, &mut g.max_tokens, &[(1024, "1024"), (2048, "2048"), (4096, "4096"), (8192, "8192"), (16384, "16384")]));
            set(ui, "Tirage", "À 0, la réponse change à chaque essai. Avec un autre nombre, la même question redonne une réponse proche ou identique.", 130.0, |ui| {
                ui.add(DragValue::new(&mut g.seed).range(0..=u32::MAX as u64).speed(1.0));
            });
        });
        ui.add_space(4.0);
    }

    fn compute_settings(&mut self, ui: &mut Ui, g: &mut Settings) {
        let s = self.desk.studio.clone();
        card(ui, |ui| {
            head(ui, "Calcul et mémoire", "Le moteur redémarre à la prochaine question après un changement ici, et recharge le modèle.", g, |g, d| {
                (g.compute, g.threads, g.vram, g.tolerance, g.keep, g.context, g.idle_minutes) = (d.compute, d.threads, d.vram, d.tolerance, d.keep, d.context, d.idle_minutes);
                g.at_once = d.at_once;
            });
            let mut at = studio::COMPUTE.iter().position(|c| *c == g.compute).unwrap_or(0);
            set(ui, "Où calculer", "Automatique choisit selon la place libre. Processeur laisse la carte à tes jeux. Hybride partage le modèle entre les deux.", 390.0, |ui| {
                pick(ui, &mut at, &[(0, "Automatique"), (1, "Processeur"), (2, "Carte graphique"), (3, "Hybride")]);
            });
            g.compute = studio::COMPUTE[at].into();
            let cores = cstudio::os::physical_cores();
            set(ui, "Cœurs du processeur", &format!("Tous, c'est {cores} sur ce PC. Moins, l'ordinateur reste plus disponible pour le reste et les réponses ralentissent."), 270.0, |ui| slide(ui, &mut g.threads, 0..=cores, 1.0, "tous"));
            set(ui, "Carte graphique pour les très gros modèles", "Une partie du modèle vient sur la carte au lieu d'être relue sur le disque.", 160.0, |ui| pick(ui, &mut g.vram, &[(false, "Non"), (true, "Oui")]));
            set(ui, "Précision des très gros modèles", "Équilibré choisit presque toujours le même mot que le modèle complet. Rapide fait des fautes de temps en temps. Fidèle ne change rien, mais il est bien plus lent.", 270.0, |ui| pick(ui, &mut g.tolerance, &[(0.0, "Fidèle"), (0.1, "Équilibré"), (0.2, "Rapide")]));
            set(ui, "Mémoire laissée aux autres logiciels", "CStudio se fait plus petit dès qu'il reste moins que ça.", 270.0, |ui| pick(ui, &mut g.keep, &[(0.5, "0,5 Go"), (1.0, "1 Go"), (2.0, "2 Go"), (4.0, "4 Go")]));
            set(ui, "Longueur de conversation", "L'onglet Code marche dès 16K ; Claude Code et les autres outils branchés demandent au moins 32K. Plus c'est long, plus il faut de mémoire.", 300.0, |ui| pick(ui, &mut g.context, &[(8192, "8K"), (16384, "16K"), (32768, "32K"), (65536, "64K"), (131072, "128K")]));
            set(ui, "Rendre la mémoire après", "Sans question pendant ce temps, le modèle quitte la mémoire. Il se recharge à la question suivante.", 390.0, |ui| pick(ui, &mut g.idle_minutes, &[(5, "5 min"), (10, "10 min"), (30, "30 min"), (60, "1 h"), (0, "Jamais")]));
            set(ui, "Modèles à la fois", "Plusieurs modèles restent prêts et répondent ensemble, par exemple la discussion et un outil de code. Ils se partagent le processeur, donc chacun ralentit. Si la mémoire manque, le plus ancien sort.", 270.0, |ui| pick(ui, &mut g.at_once, &[(1, "1"), (2, "2"), (3, "3"), (4, "4")]));
            if s.port().is_some() {
                ui.add_space(6.0);
                if ui.button("Libérer la mémoire maintenant").clicked() {
                    std::thread::spawn(move || s.free_memory());
                }
            }
        });
        ui.add_space(4.0);
    }

    /// Notre moteur ou un autre, travail par travail.
    fn engine_settings(&mut self, ui: &mut Ui, g: &mut Settings) {
        let s = self.desk.studio.clone();
        card(ui, |ui| {
            head(ui, "Moteurs", "CStudio calcule avec son propre moteur quand il sait le faire. Un autre peut mieux convenir à ta machine.", g, |g, d| g.others = d.others);
            for (kind, work, name) in studio::engines::OURS {
                let sub = match kind {
                    "llama" => "Concerne Bonsai 2. Les très gros modèles répartis sur le disque restent sur CStudio, seul à savoir les lire, et les autres passent déjà par llama.cpp.",
                    "musique" => "sa3.cpp s'arrête à deux minutes et ne prolonge pas un morceau : CStudio reprend la main dans ces cas.",
                    "sd" => "Concerne Stable Diffusion 1.5, dont DreamShaper 8, et Wan 2.2 5B. Les autres modèles passent déjà par stable-diffusion.cpp.",
                    _ => "whisper.cpp lit les mêmes modèles.",
                };
                let mut other = g.others.iter().any(|k| k == kind);
                let was = other;
                set(ui, work, sub, 260.0, |ui| pick(ui, &mut other, &[(false, "CStudio"), (true, name)]));
                if other != was {
                    g.others.retain(|k| k != kind);
                    if other {
                        g.others.push(kind.into());
                        if let Some(h) = self.hw.get() {
                            studio::engines::fetch(&s, kind, name, h.clone());
                        }
                    }
                }
                self.job_line(ui, &format!("moteur-{kind}"));
            }
        });
        ui.add_space(4.0);
    }

    fn creation_settings(&mut self, ui: &mut Ui, g: &mut Settings) {
        let p = pal(ui);
        let s = self.desk.studio.clone();
        let have = lock(&s.0.assets).clone();
        card(ui, |ui| {
            head(ui, "Images, vidéos et sons", "", g, |g, d| (g.out_images, g.out_videos, g.out_sounds) = (d.out_images, d.out_videos, d.out_sounds));
            let own = have.keys().filter_map(|k| Some((k.clone(), k.strip_prefix("perso:")?.to_owned())));
            let of = |k: Kind| media::all().filter(move |a| a.kind == k).filter(|a| have.contains_key(a.id)).map(|a| (a.id.to_owned(), a.name.to_owned()));
            let images: Vec<_> = of(Kind::Image).chain(own).collect();
            let voices: Vec<_> = studio::voice::choices(&s).into_iter().map(|(id, name, _)| (id, name)).collect();
            for (name, sub, v, list) in [("Modèle d'images", "Celui que l'onglet Images propose d'abord.", &mut g.image, images), ("Voix", "Celle qui lit tes textes dans l'onglet Voix, et répond quand tu parles avec CStudio.", &mut g.voice, voices)] {
                set(ui, name, sub, 300.0, |ui| {
                    let Some(now) = list.iter().find(|x| x.0 == *v).or(list.first()).cloned() else {
                        small(ui, "Rien d'installé", p.dim);
                        return;
                    };
                    ComboBox::from_id_salt(name).selected_text(&now.1).width(284.0).truncate().show_ui(ui, |ui| {
                        for (id, n) in &list {
                            if ui.selectable_label(*id == now.0, n).clicked() {
                                *v = id.clone();
                            }
                        }
                    });
                });
            }
            for (name, kind, pick, v) in [("Dossier des images", Kind::Image, Pick::Images, &mut g.out_images), ("Dossier des vidéos", Kind::Video, Pick::Videos, &mut g.out_videos), ("Dossier des sons", Kind::Music, Pick::Sounds, &mut g.out_sounds)] {
                let own = !v.as_os_str().is_empty();
                let sub = if own { shown(v) } else { format!("{}, le dossier habituel", shown(&self.desk.usual(kind))) };
                set(ui, name, &sub, 220.0, |ui| {
                    if ui.add_enabled(self.desk.asking.is_none(), Button::new("Changer")).clicked() {
                        self.desk.ask(pick);
                    }
                    if own && ui.button("Remettre").on_hover_text("Revenir au dossier habituel").clicked() {
                        v.clear();
                    }
                });
            }
        });
        ui.add_space(4.0);
    }

    fn history_settings(&mut self, ui: &mut Ui, g: &mut Settings) {
        let n = self.desk.hist.book.entries.len();
        card(ui, |ui| {
            head(ui, "Historique", "", g, |g, d| g.history = d.history);
            set(ui, "Enregistrer les discussions", "Sinon, une nouvelle discussion disparaît dès que tu en ouvres une autre ou que tu fermes configmam. Celles déjà enregistrées restent.", 160.0, |ui| pick(ui, &mut g.history, &[(false, "Non"), (true, "Oui")]));
            let have = match n {
                0 => "Aucune discussion enregistrée.".to_owned(),
                1 => "Une discussion enregistrée sur ce PC.".into(),
                n => format!("{n} discussions enregistrées sur ce PC."),
            };
            set(ui, "Exporter", &format!("{have} Un fichier Markdown pour chacune, rangé par projet et par dossier."), 170.0, |ui| {
                if ui.add_enabled(n > 0 && self.desk.asking.is_none() && !self.desk.hist.book.loading(), Button::new("Exporter tout")).clicked() {
                    let ids = self.desk.hist.book.entries.iter().map(|e| e.id).collect();
                    self.desk.ask(Pick::Export(ids));
                }
            });
            set(ui, "Effacer", "Supprime toutes les discussions, archives comprises. Tes projets restent.", 170.0, |ui| {
                if ui.add_enabled(n > 0, Button::new(RichText::new("Effacer tout").color(pal(ui).bad))).clicked() {
                    self.erase_history();
                }
            });
        });
        ui.add_space(4.0);
    }

    fn server_settings(&mut self, ui: &mut Ui, g: &mut Settings) {
        let p = pal(ui);
        let s = self.desk.studio.clone();
        card(ui, |ui| {
            head(ui, "Serveur local", "", g, |g, d| g.port = d.port);
            let own = g.port != 0;
            set(ui, "Adresse", "Automatique prend le premier numéro libre à partir de 11500. Un numéro fixe évite de reconfigurer tes autres logiciels.", 260.0, |ui| {
                let mut fixed = own;
                pick(ui, &mut fixed, &[(false, "Automatique"), (true, "Numéro fixe")]);
                if fixed != own {
                    g.port = if fixed { s.port().unwrap_or(11500) } else { 0 };
                }
            });
            ui.horizontal(|ui| {
                ui.set_min_height(31.0);
                if own {
                    ui.label("Numéro");
                    ui.add(DragValue::new(&mut g.port).range(1024..=65535).speed(1.0));
                }
                small(ui, match s.port() {
                    Some(n) if own && n != g.port => format!("Démarré sur {n}. Il passe sur {} à la prochaine question.", g.port),
                    Some(n) => format!("Démarré sur 127.0.0.1:{n}. Il ne répond qu'à cette machine."),
                    None => "Il démarre à la première question et ne répond qu'à cette machine.".into(),
                }, p.dim);
            });
        });
    }
}

impl Desk {
    /// Le dossier habituel des créations, demandé une seule fois à Windows.
    fn usual(&self, kind: Kind) -> PathBuf {
        static DIRS: std::sync::OnceLock<[PathBuf; 3]> = std::sync::OnceLock::new();
        let d = DIRS.get_or_init(|| [Kind::Image, Kind::Video, Kind::Music].map(media::out_dir));
        d[match kind {
            Kind::Image => 0,
            Kind::Video => 1,
            _ => 2,
        }].clone()
    }
    pub fn ask(&mut self, what: Pick) {
        if self.asking.is_none() {
            self.asking = Some((what, docs::pick(true, self.studio.0.ctx.clone())));
        }
    }
}

impl App {
    /// Applique le dossier choisi, quand la boîte de Windows se ferme.
    pub fn answered(&mut self) {
        let Some((what, r)) = self.desk.asking.take() else { return };
        let dir = match r.try_recv() {
            Ok(d) => d,
            Err(std::sync::mpsc::TryRecvError::Empty) => return self.desk.asking = Some((what, r)),
            Err(_) => return,
        };
        let s = self.desk.studio.clone();
        match what {
            Pick::Models => s.change(|x| {
                // Retenu dans la liste : ses modèles restent visibles si on en choisit un autre ensuite.
                if !x.disks.iter().any(|d| d.path == dir) {
                    let letter = dir.components().next().map_or(String::new(), |c| c.as_os_str().to_string_lossy().into_owned());
                    x.disks.push(Disk { letter, path: dir.clone(), speed: 0.0 });
                }
                x.models = dir;
            }),
            Pick::Second if s.dirs().first().is_some_and(|d| d.components().next() == dir.components().next()) => {
                return self.told(Err("Ce dossier est sur le même disque que tes modèles : la copie n'apporterait rien.".into()));
            }
            Pick::Second => s.change(|x| x.second = dir),
            Pick::Images => s.change(|x| x.out_images = dir),
            Pick::Videos => s.change(|x| x.out_videos = dir),
            Pick::Sounds => s.change(|x| x.out_sounds = dir),
            Pick::Export(ids) => {
                self.desk.hist.book.flush();
                let (shelf, toast, ctx) = (self.desk.hist.book.shelf.clone(), self.toast.clone(), s.0.ctx.clone());
                std::thread::spawn(move || {
                    let r = studio::history::export(&studio::base(), &shelf, &ids, &dir);
                    if let Ok(p) = &r {
                        show_in_folder(p);
                    }
                    *lock(&toast) = Some((r.map_or_else(|e| e, |p| format!("Exporté dans {}", shown(&p))), Instant::now()));
                    ctx.request_repaint();
                });
                return;
            }
        }
        if matches!(what, Pick::Models | Pick::Second) {
            std::thread::spawn(move || s.refresh());
        }
    }
}
