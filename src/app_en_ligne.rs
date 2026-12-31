//! Modèles en ligne à l'écran : la carte des réglages et le panneau « Par API » des créations.

use super::super::installed_page::{buttons, modal};
use super::settings_page::{pick, set};
use super::*;
use csnuage::catalog::{self, Model, PROVIDERS, Provider, Wire};
use csnuage::make::{self, Field, Input, Item, Kind as Making, Order};
use csnuage::{Config, journal};
use serde_json::Value;
use std::collections::BTreeMap;
use studio::online::{self, store};

#[derive(Default)]
pub struct Online {
    /// Amène la carte à l'écran.
    pub show: bool,
    /// Fournisseur déplié.
    at: &'static str,
    key: String,
    url: String,
    find: String,
    /// Listes de modèles déjà lues sur le disque : tâche finie depuis, liste.
    lists: BTreeMap<&'static str, (bool, Vec<Model>)>,
    word: String,
    journal: Option<Vec<Value>>,
    panels: [Panel; 4],
}

type Got<T> = Arc<Mutex<Option<Result<T, String>>>>;
#[derive(Default)]
struct Panel {
    on: bool,
    who: String,
    items: Option<Got<Vec<Item>>>,
    find: String,
    item: Option<Item>,
    fields: Option<Got<Vec<Field>>>,
    values: BTreeMap<String, Value>,
    /// Champ qui attend une image.
    wants: Option<String>,
    /// Ce qui a empêché l'envoi.
    alert: Vec<(String, &'static str)>,
}

fn making(v: View) -> Option<Making> {
    match v {
        View::Image => Some(Making::Image),
        View::Video => Some(Making::Video),
        View::Music => Some(Making::Music),
        View::Voice => Some(Making::Voice),
        _ => None,
    }
}
fn go<T: Send + 'static>(ctx: &Context, f: impl FnOnce() -> Result<T, String> + Send + 'static) -> Got<T> {
    let to: Got<T> = Arc::default();
    let (out, ctx) = (to.clone(), ctx.clone());
    std::thread::spawn(move || {
        let r = f();
        *lock(&out) = Some(r);
        ctx.request_repaint();
    });
    to
}
/// « 1,2 M », « 340 k ».
fn many(n: u64) -> String {
    match n {
        0..1000 => n.to_string(),
        1000..1_000_000 => format!("{} k", n / 1000),
        _ => format!("{:.1} M", n as f64 / 1e6).replace('.', ","),
    }
}
pub fn dollars(c: f64) -> String {
    let t = if c >= 0.1 || c == 0.0 { format!("{c:.2} $") } else { format!("{c:.4} $") };
    t.replace('.', ",")
}
fn price(m: &Model) -> String {
    m.price.map_or(String::new(), |(a, b)| if a == 0.0 && b == 0.0 { "gratuit".into() } else { format!("{a:.2} $ lus, {b:.2} $ écrits par million de tokens").replace('.', ",") })
}
fn go_to(url: &str) {
    let _ = crate::win::open(url, "", false);
}
/// Ce qu'une réponse en ligne a laissé sur le PC, en une ligne.
pub fn told(a: &chat::Away) -> String {
    let n = a.hidden.len();
    let mut t = match n {
        0 => "aucune donnée personnelle trouvée".to_owned(),
        1 => "1 donnée personnelle cachée".into(),
        n => format!("{n} données personnelles cachées"),
    };
    if a.kept > 0 {
        t += &format!(", {}", if a.kept == 1 { "1 image gardée ici".into() } else { format!("{} images gardées ici", a.kept) });
    }
    if let Some(c) = a.cost {
        t += &format!(", {}", dollars(c));
    }
    t
}

impl App {
    fn api(&self, f: impl FnOnce(&mut Config)) {
        self.told(store().change(f));
    }
    pub fn open_online(&mut self) {
        (self.desk.view, self.desk.online.show) = (View::Settings, true);
    }

    pub fn online_settings(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        let c = store().config();
        let r = ui.scope(|ui| {
            card(ui, |ui| {
                let mut open = c.open;
                ui.horizontal(|ui| {
                    ui.set_min_height(31.0);
                    ui.label(RichText::new("Modèles en ligne").font(semi(15.0)));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| pick(ui, &mut open, &[(false, "Fermé"), (true, "Ouvert")]));
                });
                if open != c.open {
                    self.api(|c| c.open = open);
                }
                let n = c.accounts.values().filter(|a| !a.key.is_empty()).count();
                if !c.open {
                    ui.label(RichText::new("Les gros modèles de DeepSeek, OpenAI, Claude, Qwen, Kimi, Mistral et d'autres calculent chez leur fournisseur au lieu de ton PC. Tu ouvres un compte chez eux et tu les paies directement.").color(p.dim));
                    ui.label(RichText::new("Tant que c'est fermé, aucune demande ne part.").color(p.ok));
                    if n > 0 {
                        small(ui, format!("{} ici, chiffrée{} par ton système.", if n == 1 { "1 clé reste enregistrée".into() } else { format!("{n} clés restent enregistrées") }, s(n)), p.dim);
                        self.wipe_button(ui);
                    }
                    return;
                }
                ui.label(RichText::new("Avant chaque envoi, CStudio remplace tes données personnelles par des repères, puis les remet dans la réponse. Le reste de ta demande part chez le fournisseur : c'est lui qui calcule.").color(p.dim));
                ui.add_space(4.0);
                for x in &PROVIDERS {
                    self.provider_row(ui, x, &c);
                }
                self.protection(ui, &c);
                self.spending(ui, &c);
                ui.add_space(8.0);
                ui.label(RichText::new("Ce que CStudio ne peut pas cacher").font(semi(14.0)));
                small(ui, "Le fournisseur lit le sens de ta demande. Il connaît ton compte chez lui et ton adresse Internet. Un nom rare ou un détail que rien ne signale peut passer : ajoute-le à ta liste, et relis ce qui est parti.", p.dim);
                if n > 0 {
                    self.wipe_button(ui);
                }
            });
        });
        if std::mem::take(&mut self.desk.online.show) {
            ui.scroll_to_rect(r.response.rect, Some(Align::Min));
        }
        ui.add_space(4.0);
        self.journal_window(ui.ctx());
    }

    /// Le renvoi depuis la page Modèles.
    pub fn online_card(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        let c = store().config();
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.set_min_height(31.0);
                ui.label(RichText::new("Modèles en ligne").font(semi(15.0)));
                let n: usize = if c.open { c.accounts.values().map(|a| a.models.len()).sum() } else { 0 };
                small(ui, if !c.open { "Fermé. DeepSeek, OpenAI, Claude et d'autres, sans la puissance de ton PC.".into() } else { format!("Ouvert, {n} modèle{} coché{}.", s(n), s(n)) }, p.dim);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Régler").clicked() {
                        self.open_online();
                    }
                });
            });
        });
        ui.add_space(4.0);
    }

    fn wipe_button(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        let sure = self.desk.erase.as_ref().is_some_and(|(k, t)| k == "cles" && t.elapsed() < Duration::from_secs(4));
        ui.add_space(6.0);
        let t = if sure { "Confirmer : toutes les clés seront effacées" } else { "Fermer et effacer les clés" };
        if ui.add(Button::new(RichText::new(t).color(if sure { p.bad } else { p.text }))).clicked() {
            if sure {
                self.desk.erase = None;
                self.told(store().wipe());
                self.desk.online = Online::default();
            } else {
                self.desk.erase = Some(("cles".into(), Instant::now()));
                ui.ctx().request_repaint_after(Duration::from_secs(4));
            }
        }
    }

    fn provider_row(&mut self, ui: &mut Ui, x: &'static Provider, c: &Config) {
        let p = pal(ui);
        let account = c.account(x.id);
        let here = self.desk.online.at == x.id;
        let busy = self.desk.studio.running(&online::job(x.id));
        let sub = match account {
            Some(a) if x.wire != Wire::None => format!("{} coché{}. {}", if a.models.len() == 1 { "1 modèle".into() } else { format!("{} modèles", a.models.len()) }, s(a.models.len()), x.keeps),
            _ => x.keeps.to_owned(),
        };
        let right = if account.is_some() { 190.0 } else { 160.0 };
        set(ui, x.name, &sub, right, |ui| {
            let t = if here { "Replier" } else if account.is_some() { "Gérer" } else { "Ajouter une clé" };
            if ui.button(t).clicked() {
                let o = &mut self.desk.online;
                o.at = if here { "" } else { x.id };
                (o.key, o.find) = (String::new(), String::new());
                o.url = c.accounts.get(x.id).map(|a| a.url.clone()).unwrap_or_default();
            }
            if account.is_some() {
                small(ui, "Clé enregistrée", p.ok);
            }
        });
        if !here {
            if busy {
                self.job_line(ui, &online::job(x.id));
            }
            return;
        }
        Frame::new().fill(p.bg).corner_radius(8).inner_margin(12).show(ui, |ui| {
            ui.set_width(ui.available_width());
            match account {
                None => self.key_form(ui, x, busy),
                Some(a) => self.key_card(ui, x, &a.models.clone(), a.no_keep),
            }
            self.job_line(ui, &online::job(x.id));
        });
    }

    fn key_form(&mut self, ui: &mut Ui, x: &'static Provider, busy: bool) {
        let p = pal(ui);
        let s = self.desk.studio.clone();
        let o = &mut self.desk.online;
        let field = |v, hint: &str| TextEdit::singleline(v).hint_text(RichText::new(hint.to_owned()).color(p.dim)).background_color(p.track).margin(Margin::symmetric(10, 7)).desired_width(f32::INFINITY);
        if x.id == "perso" {
            small(ui, "Tout service qui parle le langage d'OpenAI. L'adresse finit en général par /v1.", p.dim);
            ui.add(field(&mut o.url, "https://exemple.com/v1"));
        } else {
            ui.horizontal(|ui| {
                ui.label("Crée une clé sur le site du fournisseur, puis colle-la ici.");
                if ui.link("Ouvrir la page des clés").clicked() {
                    go_to(x.site);
                }
            });
        }
        ui.add(field(&mut o.key, "Clé").password(true).char_limit(1000));
        ui.horizontal(|ui| {
            let ok = !busy && !o.key.trim().is_empty() && (x.id != "perso" || !o.url.trim().is_empty());
            let b = Button::new(RichText::new("Enregistrer").color(p.bg)).fill(if ok { p.brand } else { p.dim });
            if ui.add_enabled(ok, b).clicked() {
                online::join(&s, x, o.url.clone(), std::mem::take(&mut o.key));
            }
            small(ui, "Elle est chiffrée sur ce PC et ne sert qu'à parler à ce fournisseur.", p.dim);
        });
    }

    fn key_card(&mut self, ui: &mut Ui, x: &'static Provider, on: &[String], no_keep: bool) {
        let p = pal(ui);
        let st = self.desk.studio.clone();
        let running = st.running(&online::job(x.id));
        if x.wire == Wire::None {
            let l: Vec<&str> = x.makes.iter().map(|k| match k { Making::Image => "Images", Making::Video => "Vidéos", Making::Music => "Musique", Making::Voice => "Voix" }).collect();
            ui.label(format!("Se choisit en haut de {}, avec « Par API ».", l.join(", ")));
        } else {
            if x.id == "openrouter" {
                let mut k = no_keep;
                if ui.checkbox(&mut k, "Seulement les hébergeurs qui ne gardent rien").on_hover_text("Certains modèles n'ont aucun hébergeur de ce genre : ils refuseront de répondre.").changed() {
                    self.api(|c| c.accounts.entry(x.id.into()).or_default().no_keep = k);
                }
            }
            let o = &mut self.desk.online;
            // La liste se relit quand une mise à jour vient de finir.
            if o.lists.get(x.id).is_none_or(|l| l.0 && !running) {
                o.lists.insert(x.id, (false, catalog::known(store(), x.id)));
            }
            let all = &mut o.lists.get_mut(x.id).expect("vient d'être posée");
            all.0 = running;
            ui.add(TextEdit::singleline(&mut o.find).hint_text(RichText::new("Chercher un modèle").color(p.dim)).background_color(p.track).margin(Margin::symmetric(10, 7)).desired_width(f32::INFINITY));
            let words: Vec<String> = o.find.to_lowercase().split_whitespace().map(str::to_owned).collect();
            let hits: Vec<&Model> = {
                let hit = |m: &&Model| words.iter().all(|w| m.id.to_lowercase().contains(w) || m.name.to_lowercase().contains(w));
                let (a, b): (Vec<_>, Vec<_>) = all.1.iter().filter(hit).partition(|m| on.contains(&m.id));
                a.into_iter().chain(b).collect()
            };
            let mut flip = None;
            ScrollArea::vertical().id_salt(("modeles", x.id)).max_height(260.0).auto_shrink([false, true]).show(ui, |ui| {
                for m in hits.iter().take(150) {
                    let mut k = on.contains(&m.id);
                    ui.horizontal(|ui| {
                        if ui.checkbox(&mut k, &m.name).on_hover_text(&m.id).changed() {
                            flip = Some((m.id.clone(), k));
                        }
                        let mut t: Vec<String> = vec![];
                        if m.context > 0 {
                            t.push(format!("{} tokens", many(m.context as u64)));
                        }
                        if m.vision {
                            t.push("voit les images".into());
                        }
                        t.extend([price(m), m.note.clone()].into_iter().filter(|t| !t.is_empty()));
                        ui.add(Label::new(RichText::new(t.join(", ")).size(12.5).color(p.dim)).truncate());
                    });
                }
                if hits.len() > 150 {
                    small(ui, format!("Et {} autres : précise ta recherche.", hits.len() - 150), p.dim);
                }
                if hits.is_empty() {
                    small(ui, "Aucun modèle trouvé.", p.dim);
                }
            });
            if let Some((id, k)) = flip {
                self.api(|c| {
                    let l = &mut c.accounts.entry(x.id.into()).or_default().models;
                    l.retain(|y| *y != id);
                    if k {
                        l.push(id);
                    }
                });
            }
        }
        ui.horizontal(|ui| {
            if x.wire != Wire::None && ui.add_enabled(!running, Button::new("Mettre la liste à jour")).clicked() {
                online::update(&st, x);
            }
            small(ui, "Clé", p.dim);
            self.erase_button(ui, x.id, |app| app.told(store().drop_key(x.id)));
        });
    }

    fn protection(&mut self, ui: &mut Ui, c: &Config) {
        let p = pal(ui);
        ui.add_space(10.0);
        ui.label(RichText::new("Ce qui est caché").font(semi(14.0)));
        small(ui, "Toujours : ton nom et les comptes de ce PC, e-mails, téléphones, adresses, dossiers personnels, cartes et comptes bancaires, numéros d'identité, mots de passe et clés.", p.dim);
        let mut n = c.clone();
        set(ui, "Noms des autres personnes", "Les prénoms et noms trouvés dans tes textes sont cachés aussi. Laisse passer si tu parles surtout de personnes connues.", 200.0, |ui| pick(ui, &mut n.strict, &[(true, "Cacher"), (false, "Laisser")]));
        set(ui, "Images que tu joins", "Une image peut montrer un visage, un papier ou une adresse : CStudio ne sait pas les cacher dedans. Date, lieu et appareil sont retirés dans tous les cas.", 230.0, |ui| pick(ui, &mut n.pictures, &[(false, "Garder ici"), (true, "Envoyer")]));
        set(ui, "Mots à cacher en plus", "Nom d'un client, d'un projet, d'un village. Entrée ajoute le mot.", 280.0, |ui| {
            let o = &mut self.desk.online;
            // Dessiné de droite à gauche : le bouton vient en premier.
            let click = ui.button("Ajouter").clicked();
            let r = ui.add(TextEdit::singleline(&mut o.word).background_color(p.track).margin(Margin::symmetric(10, 6)).desired_width(180.0).char_limit(200));
            let add = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if (click || add) && o.word.trim().chars().count() > 1 {
                n.hide.push(std::mem::take(&mut o.word).trim().into());
            }
        });
        for (name, l) in [("Cachés :", &mut n.hide), ("Jamais cachés :", &mut n.show)] {
            if l.is_empty() {
                continue;
            }
            let mut out = None;
            ui.horizontal_wrapped(|ui| {
                small(ui, name, p.dim);
                for (i, w) in l.iter().enumerate() {
                    if ui.add(Button::new(RichText::new(format!("{w}  ×")).size(12.5)).fill(p.track)).on_hover_text("Retirer de la liste").clicked() {
                        out = Some(i);
                    }
                }
            });
            if let Some(i) = out {
                l.remove(i);
            }
        }
        set(ui, "Copie de ce qui part", "CStudio garde ici, sur ce PC, le texte exact de chaque envoi. Les valeurs cachées n'y sont pas.", 250.0, |ui| {
            pick(ui, &mut n.journal, &[(false, "Non"), (true, "Oui")]);
            if ui.button("Relire").clicked() {
                self.desk.online.journal = Some(journal::read(store()));
            }
        });
        if n != *c {
            self.api(|c| (c.strict, c.pictures, c.hide, c.show, c.journal) = (n.strict, n.pictures, n.hide, n.show, n.journal));
        }
    }

    fn spending(&mut self, ui: &mut Ui, c: &Config) {
        let p = pal(ui);
        ui.add_space(10.0);
        ui.label(RichText::new("Dépense").font(semi(14.0)));
        let (mut context, mut daily) = (c.context, c.daily);
        set(ui, "Longueur envoyée au plus", "Chaque question renvoie toute la discussion : plus elle est longue, plus elle coûte.", 320.0, |ui| pick(ui, &mut context, &[(32_768, "32K"), (65_536, "64K"), (131_072, "128K"), (262_144, "256K"), (1 << 20, "1M")]));
        set(ui, "Limite par jour", "Tokens lus et écrits, tous fournisseurs réunis. Une fois atteinte, plus rien ne part jusqu'au lendemain. Elle ne compte pas les images, vidéos et sons.", 340.0, |ui| pick(ui, &mut daily, &[(0, "Aucune"), (200_000, "200 k"), (1_000_000, "1 M"), (5_000_000, "5 M")]));
        if (context, daily) != (c.context, c.daily) {
            self.api(|c| (c.context, c.daily) = (context, daily));
        }
        // Relu une fois par seconde au plus : le serveur local écrit ce fichier.
        let u: Value = ui.ctx().data_mut(|d| {
            let v = d.get_temp_mut_or_insert_with(Id::unique("conso"), || (Instant::now(), store().usage()));
            if v.0.elapsed() > Duration::from_secs(1) {
                *v = (Instant::now(), store().usage());
            }
            v.1.clone()
        });
        let month = csnuage::config::day(csnuage::config::now())[..7].to_owned();
        let mut sum: BTreeMap<&str, (u64, u64, u64, f64, bool)> = BTreeMap::new();
        for (_, day) in u.as_object().into_iter().flatten().filter(|(d, _)| d.starts_with(&month)) {
            for (id, v) in day.as_object().into_iter().flatten() {
                let Some(x) = catalog::provider(id) else { continue };
                let e = sum.entry(x.name).or_default();
                let n = |k: &str| v[k].as_u64().unwrap_or(0);
                *e = (e.0 + n("calls"), e.1 + n("in"), e.2 + n("out"), e.3 + v["cost"].as_f64().unwrap_or(0.0), e.4 || v["unpriced"] == true);
            }
        }
        ui.add_space(4.0);
        if sum.is_empty() {
            small(ui, "Aucune question en ligne ce mois-ci.", p.dim);
        }
        for (name, (calls, read, wrote, cost, some)) in sum {
            let cost = if cost == 0.0 && some { "prix à voir sur ton compte".into() } else { format!("{}{}", dollars(cost), if some { " au moins" } else { "" }) };
            ui.horizontal(|ui| {
                ui.label(name);
                let tokens = if read + wrote > 0 { format!(" {} tokens lus, {} écrits,", many(read), many(wrote)) } else { String::new() };
                small(ui, format!("ce mois-ci : {calls} demande{},{tokens} {cost}", s(calls as usize)), p.dim);
            });
        }
    }

    fn journal_window(&mut self, ctx: &Context) {
        let Some(l) = &self.desk.online.journal else { return };
        let (mut close, mut erase) = (false, false);
        let outside = modal("journal en ligne", ctx, |ui| {
            let p = pal(ui);
            ui.label(RichText::new("Ce qui est parti").font(semi(18.0)));
            small(ui, "Du plus récent au plus ancien. Les repères CACHE_… sont ce que le fournisseur a reçu à la place de tes données.", p.dim);
            if l.is_empty() {
                ui.label("Rien n'est parti pour l'instant.");
            }
            ScrollArea::vertical().max_height(440.0).auto_shrink([false, true]).show(ui, |ui| {
                for (i, v) in l.iter().enumerate() {
                    let t = |k: &str| v[k].as_str().unwrap_or("").to_owned();
                    let hidden: Vec<String> = v["hidden"].as_array().into_iter().flatten().map(|h| format!("{} ({})", h[0].as_str().unwrap_or(""), h[1])).collect();
                    let hidden = if hidden.is_empty() { "rien à cacher".into() } else { format!("caché : {}", hidden.join(", ")) };
                    let head = format!("{}, {}, {}", studio::history::moment(v["when"].as_u64().unwrap_or(0)), t("to"), t("model"));
                    CollapsingHeader::new(RichText::new(head).size(13.5)).id_salt(("parti", i)).show(ui, |ui| {
                        ui.add(Label::new(RichText::new(t("sent")).font(FontId::monospace(12.0))).wrap().selectable(true));
                    });
                    small(ui, format!("{} caractères, {hidden}", v["size"]), p.dim);
                }
            });
            buttons(ui, |ui| {
                close = ui.button("Fermer").clicked();
                erase = !l.is_empty() && ui.button("Effacer cette copie").clicked();
            });
        });
        if erase {
            journal::erase(store());
        }
        if close || erase || outside {
            self.desk.online.journal = None;
        }
    }

    /// Une réponse en ligne dit ce qui est resté ici, et laisse corriger ce qui a été caché à tort.
    pub fn away_line(&mut self, ui: &mut Ui, a: &chat::Away, i: usize) {
        let p = pal(ui);
        if a.hidden.is_empty() {
            small(ui, format!("{} : {}", a.to, told(a)), p.dim);
            return;
        }
        CollapsingHeader::new(RichText::new(format!("{} : {}", a.to, told(a))).size(12.5).color(p.dim)).id_salt(("cache", i)).show(ui, |ui| {
            for [value, mark, kind] in a.hidden.iter().take(60) {
                ui.horizontal(|ui| {
                    ui.add(Label::new(RichText::new(value).size(13.0)).truncate());
                    small(ui, format!("{kind}, parti sous le nom {mark}"), p.dim);
                    if store().config().show.contains(value) {
                        small(ui, "ne sera plus caché", p.warn);
                    } else if ui.add(Button::new(RichText::new("Ne plus cacher").size(12.5)).fill(p.track)).clicked() {
                        self.api(|c| c.show.push(value.clone()));
                    }
                });
            }
        });
    }

    // ------------------------------------------------------------ créations

    /// Un fichier choisi pour le panneau « Par API ». Rend vrai s'il l'a pris.
    pub fn online_file(&mut self, f: &Path) -> bool {
        let Some(k) = making(self.desk.view).filter(|k| !online::makers(*k).is_empty()) else { return false };
        let o = &mut self.desk.online.panels[k as usize];
        if !o.on || !docs::is_image(f) {
            return o.on;
        }
        if let Some(key) = o.wants.take() {
            o.values.insert(key, f.to_string_lossy().into_owned().into());
        }
        true
    }

    /// Le choix « Sur ce PC » ou « Par API », puis le panneau. Rend vrai quand il prend toute la page.
    pub fn online_panel(&mut self, ui: &mut Ui) -> bool {
        let Some(kind) = making(self.desk.view) else { return false };
        if !store().config().open {
            return false;
        }
        let makers = online::makers(kind);
        let o = &mut self.desk.online.panels[kind as usize];
        ui.horizontal(|ui| segmented(ui, &mut o.on, &[(false, "Sur ce PC"), (true, "Par API")]));
        ui.add_space(6.0);
        if !o.on {
            return false;
        }
        if makers.is_empty() {
            card(ui, |ui| {
                let able: Vec<&str> = csnuage::catalog::PROVIDERS.iter().filter(|x| x.makes.contains(&kind)).map(|x| x.name).collect();
                ui.label(format!("Pour créer ici, enregistre la clé d'un de ces services : {}.", able.join(", ")));
                ui.add_space(4.0);
                if ui.button("Ajouter une clé").clicked() {
                    self.open_online();
                }
            });
            return true;
        }
        let who = makers.iter().find(|x| x.id == o.who).copied().unwrap_or(makers[0]);
        if o.who != who.id {
            *o = Panel { on: true, who: who.id.into(), ..Default::default() };
        }
        card(ui, |ui| self.panel_card(ui, kind, who, &makers));
        true
    }

    fn panel_card(&mut self, ui: &mut Ui, kind: Making, who: &'static Provider, makers: &[&'static Provider]) {
        let p = pal(ui);
        let s = self.desk.studio.clone();
        let o = &mut self.desk.online.panels[kind as usize];
        let list = |ctx: &Context, fresh: bool| go(ctx, move || make::catalog(store(), who, kind, fresh, &Arc::default()));
        let items = o.items.get_or_insert_with(|| list(ui.ctx(), false)).clone();
        ui.horizontal(|ui| {
            ui.set_min_height(31.0);
            ComboBox::from_id_salt("createur").selected_text(who.name).show_ui(ui, |ui| {
                for x in makers {
                    if ui.selectable_label(x.id == who.id, x.name).clicked() {
                        o.who = x.id.into();
                        (o.items, o.item, o.fields) = (None, None, None);
                        (o.values.clear(), o.alert.clear());
                    }
                }
            });
            if let Some(i) = &o.item {
                ui.add(Label::new(RichText::new(if i.name.is_empty() { &i.id } else { &i.name }).font(semi(14.0))).truncate());
                if ui.button("Changer de modèle").clicked() {
                    (o.item, o.fields) = (None, None);
                    o.alert.clear();
                }
            } else {
                ui.label("Choisis un modèle");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Mettre la liste à jour").clicked() {
                        o.items = Some(list(ui.ctx(), true));
                    }
                });
            }
        });
        let Some(item) = o.item.clone() else {
            match &*lock(&items) {
                None => {
                    small(ui, "Lecture de la liste…", p.dim);
                }
                Some(Err(e)) => {
                    ui.label(RichText::new(e).color(p.bad));
                }
                Some(Ok(l)) => {
                    ui.add(TextEdit::singleline(&mut o.find).hint_text(RichText::new(if l.len() == 1 { "Chercher un modèle".to_owned() } else { format!("Chercher parmi {} modèles", l.len()) }).color(p.dim)).background_color(p.bg).margin(Margin::symmetric(10, 7)).desired_width(f32::INFINITY));
                    let words: Vec<String> = o.find.to_lowercase().split_whitespace().map(str::to_owned).collect();
                    let hits: Vec<&Item> = l.iter().filter(|i| words.iter().all(|w| i.id.to_lowercase().contains(w) || i.name.to_lowercase().contains(w) || i.about.to_lowercase().contains(w))).collect();
                    ScrollArea::vertical().id_salt("modeles en ligne").max_height(380.0).auto_shrink([false, true]).show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        for i in hits.iter().take(120) {
                            let about = [i.price.as_str(), if i.picture { "part d'une image" } else { "" }, i.about.as_str()].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(". ");
                            ui.push_id(&i.id, |ui| {
                                row(ui, if i.name.is_empty() { &i.id } else { &i.name }, if about.is_empty() { &i.id } else { &about }, p.dim, 90.0, |ui| {
                                    if ui.add(Button::new(RichText::new("Choisir").size(12.5)).fill(p.track)).clicked() {
                                        o.item = Some((*i).clone());
                                        o.fields = None;
                                    }
                                });
                            });
                        }
                        if hits.is_empty() {
                            small(ui, "Aucun modèle trouvé.", p.dim);
                        } else if hits.len() > 120 {
                            small(ui, format!("Et {} autres : précise ta recherche.", hits.len() - 120), p.dim);
                        }
                    });
                }
            }
            return self.made(ui, kind);
        };
        if !item.about.is_empty() || !item.price.is_empty() {
            small(ui, [item.price.as_str(), item.about.as_str()].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(". "), p.dim);
        }
        let i = item.clone();
        let form = o.fields.get_or_insert_with(|| go(ui.ctx(), move || make::form(store(), who, kind, &i, &Arc::default()))).clone();
        let fields = match &*lock(&form) {
            None => {
                small(ui, "Lecture des réglages de ce modèle…", p.dim);
                return;
            }
            Some(Err(e)) => {
                ui.label(RichText::new(e).color(p.bad));
                return;
            }
            Some(Ok(l)) => l.clone(),
        };
        let mut ask = None;
        // Ce qu'il faut remplir d'abord ; le reste a déjà une valeur.
        let main = |f: &Field| f.needed || matches!(f.input, Input::Text(true) | Input::Picture { .. });
        for f in fields.iter().filter(|f| main(f)) {
            field(ui, f, &mut o.values, &mut ask);
        }
        if fields.iter().any(|f| !main(f)) {
            CollapsingHeader::new("Plus de réglages").id_salt(("reglages", &item.id)).show(ui, |ui| {
                for f in fields.iter().filter(|f| !main(f)) {
                    field(ui, f, &mut o.values, &mut ask);
                }
            });
        }
        if let Some(k) = ask {
            o.wants = Some(k);
            self.desk.choose(false);
        }
        let o = &mut self.desk.online.panels[kind as usize];
        let running = s.running(online::create_key(kind));
        let order = |neutral| Order { provider: who.id.into(), item: item.clone(), values: o.values.clone(), neutral };
        let ready = !running && fields.iter().filter(|f| f.needed && f.start.is_null()).all(|f| o.values.get(&f.key).is_some_and(|v| !v.is_null() && v.as_str().is_none_or(|t| !t.trim().is_empty())));
        let mut send = None;
        ui.horizontal(|ui| {
            small(ui, "Payant, facturé par le fournisseur même si le résultat déçoit.", p.dim);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let b = Button::new(RichText::new("Créer").color(p.bg)).fill(if ready { p.brand } else { p.dim });
                if ui.add_enabled(ready, b).clicked() {
                    let found = make::personal(store(), &fields, &order(false));
                    if found.is_empty() {
                        send = Some(false);
                    }
                    o.alert = found;
                }
            });
        });
        if !o.alert.is_empty() {
            let l: Vec<String> = o.alert.iter().take(8).map(|(v, k)| format!("« {v} » ({k})")).collect();
            ui.label(RichText::new(format!("Rien n'est parti : ta demande contient {}.", l.join(", "))).color(p.warn));
            small(ui, "Ici, un repère serait dessiné ou lu à voix haute. Change ta demande, ou choisis :", p.dim);
            let mut free = false;
            ui.horizontal(|ui| {
                if ui.button("Envoyer avec des mots neutres").on_hover_text("Un nom devient « quelqu'un », une adresse « un lieu ».").clicked() {
                    send = Some(true);
                }
                free = ui.button("Ne plus cacher ces mots").on_hover_text("Ils partiront tels quels, ici et dans les discussions. La liste se corrige dans Réglages.").clicked();
            });
            if free {
                let l: Vec<String> = std::mem::take(&mut o.alert).into_iter().map(|x| x.0).collect();
                self.api(|c| c.show.extend(l));
                send = Some(false);
            }
        }
        if let Some(neutral) = send {
            let o = &mut self.desk.online.panels[kind as usize];
            o.alert.clear();
            let order = Order { provider: who.id.into(), item, values: o.values.clone(), neutral };
            online::create(&s, kind, fields, order);
        }
        self.made(ui, kind);
    }

    /// La création en cours, puis ses fichiers.
    fn made(&mut self, ui: &mut Ui, kind: Making) {
        let p = pal(ui);
        let key = online::create_key(kind);
        self.job_line(ui, key);
        let Some(j) = self.desk.studio.job(key).filter(|j| j.state == State::Done) else { return };
        let Some((files, time)) = j.note.rsplit_once('\n') else { return };
        for f in files.lines().map(PathBuf::from) {
            match kind {
                Making::Music | Making::Voice => heard(ui, &f, time),
                _ => {
                    if kind == Making::Image && let Some(t) = self.desk.picture(ui.ctx(), &f, 1024) {
                        ui.add(Image::new(&t).max_size(vec2(ui.available_width(), 460.0)).corner_radius(8));
                    }
                    ui.horizontal(|ui| {
                        if ui.button("Ouvrir").clicked() {
                            open_path(&f);
                        }
                        if ui.button("Voir dans le dossier").clicked() {
                            show_in_folder(&f);
                        }
                        small(ui, format!("Prêt en {time}"), p.dim);
                    });
                }
            }
        }
    }
}

fn s(n: usize) -> &'static str {
    if n > 1 { "s" } else { "" }
}
fn said(v: &Value) -> String {
    v.as_str().map_or_else(|| v.to_string(), str::to_owned)
}

/// Un réglage du modèle, tel que le fournisseur le décrit.
fn field(ui: &mut Ui, f: &Field, values: &mut BTreeMap<String, Value>, ask: &mut Option<String>) {
    let p = pal(ui);
    let now = values.get(&f.key).cloned().unwrap_or_else(|| f.start.clone());
    let mut new = None;
    ui.push_id(&f.key, |ui| {
        if let Input::Text(long) = f.input {
            ui.label(&f.label).on_hover_text(&f.help);
            let mut t = now.as_str().unwrap_or("").to_owned();
            let e = if long { TextEdit::multiline(&mut t).desired_rows(3) } else { TextEdit::singleline(&mut t) };
            if ui.add(e.background_color(p.bg).margin(Margin::symmetric(10, 7)).desired_width(f32::INFINITY)).changed() {
                new = Some(t.into());
            }
            return;
        }
        ui.horizontal(|ui| {
            ui.set_min_height(31.0);
            if !matches!(f.input, Input::Bool) {
                ui.label(&f.label).on_hover_text(&f.help);
            }
            match &f.input {
                Input::Choice(l) => {
                    ComboBox::from_id_salt("choix").selected_text(if now.is_null() { "Au choix du modèle".into() } else { said(&now) }).width(220.0).show_ui(ui, |ui| {
                        for v in l {
                            if ui.selectable_label(*v == now, said(v)).clicked() {
                                new = Some(v.clone());
                            }
                        }
                    });
                }
                Input::Number { min, max, whole } => {
                    let mut n = now.as_f64().unwrap_or(min.unwrap_or(0.0));
                    let d = DragValue::new(&mut n).range(min.unwrap_or(-1e12)..=max.unwrap_or(1e12)).speed(if *whole { 1.0 } else { 0.05 }).max_decimals(if *whole { 0 } else { 2 });
                    if ui.add(d).changed() {
                        new = Some(if *whole { Value::from(n.round() as i64) } else { Value::from(n) });
                    }
                    if now.is_null() && new.is_none() {
                        small(ui, "au choix du modèle", p.dim);
                    }
                }
                Input::Bool => {
                    let mut b = now == true;
                    if ui.checkbox(&mut b, &f.label).on_hover_text(&f.help).changed() {
                        new = Some(b.into());
                    }
                }
                Input::Picture { .. } => {
                    let has = now.as_str().filter(|t| !t.is_empty());
                    if let Some(t) = has {
                        small(ui, Path::new(t).file_name().unwrap_or_default().to_string_lossy(), p.dim);
                        if ui.button("Retirer").clicked() {
                            new = Some(Value::Null);
                        }
                    }
                    if ui.button(if has.is_some() { "Changer" } else { "Choisir une image" }).clicked() {
                        *ask = Some(f.key.clone());
                    }
                    small(ui, "Elle sera envoyée, sans sa date ni son lieu.", p.dim);
                }
                Input::Text(_) => {}
            }
        });
    });
    if let Some(v) = new {
        values.insert(f.key.clone(), v);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_what_stayed_here() {
        let a = chat::Away { to: "DeepSeek".into(), hidden: vec![Default::default(); 2], kept: 1, cost: Some(0.0012) };
        assert_eq!(told(&a), "2 données personnelles cachées, 1 image gardée ici, 0,0012 $");
        assert_eq!(told(&chat::Away::default()), "aucune donnée personnelle trouvée");
        assert_eq!([many(999), many(131_072), many(1_250_000)], ["999", "131 k", "1,2 M"]);
        assert_eq!([Making::Image, Making::Video, Making::Music, Making::Voice].map(|k| k as usize), [0, 1, 2, 3]);
    }
}
