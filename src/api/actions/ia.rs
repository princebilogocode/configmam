//! Les IA locales : discussions, créations, modèles et réglages de CStudio.

use std::path::Path;

use super::*;
use crate::ai::{self, Budget, Level, Tool};
use crate::hf;
use crate::setup::Step;
use crate::studio::install::{self, Item};
use crate::studio::media::{self, Kind, Paint};
use crate::studio::reader::{self, How};
use crate::studio::song::{self, Singer};
use crate::studio::voice;
use crate::api::keys;
use crate::studio::{Found, Job, Settings, State as Doing, docs, engines, hub, music, online, video};

const WAIT: u64 = 45;
fn wait_prop() -> Prop {
    ("attendre", int("Secondes à attendre la fin avant de répondre ; 45 par défaut. Ensuite, suis avec attendre_tache.", 0, 900))
}
const KINDS: &[&str] = &["texte", "image", "video", "musique", "chanson", "voix", "transcription", "outil"];
const TASKS: [(&str, &str); 7] = [
    ("texte", "text-generation"), ("vision", "image-text-to-text"), ("image", "text-to-image"), ("video", "text-to-video"),
    ("voix", "text-to-speech"), ("musique", "text-to-audio"), ("transcription", "automatic-speech-recognition"),
];

pub static ACTIONS: &[Action] = &[
    // ---- discuter
    Action {
        name: "modeles", title: "Voir les modèles installés", what: "Les modèles présents dans CStudio : texte, images, vidéos, sons, avec l'identifiant à donner aux autres actions.",
        rights: &["discuter", "creer", "installer", "supprimer", "reglages"], read: true, harsh: false, takes: nothing, run: models,
    },
    Action {
        name: "discuter", title: "Poser une question à un modèle local", what: "Envoie un message à un modèle de texte de CStudio et rend sa réponse. Donne « conversation » pour continuer un échange commencé ici. Si « termine » vaut false, lis la suite avec lire_reponse.",
        rights: &["discuter"], read: false, harsh: false,
        takes: || takes(vec![
            ("*message", text("La question.")), ("modele", text("Identifiant donné par modeles ; le modèle habituel sinon.")), ("conversation", int("Numéro rendu par un appel précédent.", 1, 1 << 52)),
            ("consignes", text("Consignes pour toute la conversation, à la place de celles de l'utilisateur.")), ("fichiers", many("Chemins complets de documents ou d'images à joindre.", text("Un chemin."))),
            ("enregistrer", flag("Garder la conversation dans l'historique de CStudio, visible par l'utilisateur.")), ("attendre", int("Secondes à attendre la réponse ; 45 par défaut.", 0, 900)),
        ]),
        run: talk,
    },
    Action {
        name: "lire_reponse", title: "Lire la suite d'une réponse", what: "Attend la fin d'une réponse commencée par discuter, et rend ce qui est écrit.",
        rights: &["discuter"], read: true, harsh: false,
        takes: || takes(vec![("*conversation", int("Numéro rendu par discuter.", 1, 1 << 52)), ("attendre", int("Secondes à attendre ; 45 par défaut.", 0, 900))]),
        run: |c, a| {
            let (d, id, w) = (c.door.clone(), mine(c, u(a, "conversation", 0))?, u(a, "attendre", WAIT));
            Plan::new("", move |gone| reply(&d, id, w, gone).map(Out::Json))
        },
    },
    Action {
        name: "arreter_reponse", title: "Arrêter une réponse", what: "Interrompt une réponse en cours. Ce qui est déjà écrit reste.",
        rights: &["discuter"], read: false, harsh: false, takes: || takes(vec![("*conversation", int("Numéro rendu par discuter.", 1, 1 << 52))]),
        run: |c, a| {
            let (d, id) = (c.door.clone(), mine(c, u(a, "conversation", 0))?);
            act("Arrêter sa propre réponse", move || {
                if let Some(r) = lock(&d.0.replies).get(&id) {
                    r.stop.store(true, Relaxed);
                }
                reply(&d, id, 10, &|| false)
            })
        },
    },
    Action {
        name: "decharger_modele", title: "Rendre la mémoire des modèles", what: "Retire de la mémoire le modèle chargé. Il se recharge à la prochaine question.",
        rights: &["discuter", "memoire"], read: false, harsh: false, takes: nothing,
        run: |c, _| { let s = c.door.0.studio.clone(); act("Retirer de la mémoire le modèle chargé", move || { s.free_memory(); Ok(json!({"fait": true})) }) },
    },
    // ---- créer
    Action {
        name: "creer_image", title: "Créer une image", what: "Dessine une image à partir d'une description. Rend une tâche, puis le chemin du fichier. voir_image permet de la regarder.",
        rights: &["creer"], read: false, harsh: false,
        takes: || takes(vec![
            ("*description", text("Ce que montre l'image, en détail.")), ("modele", text("Identifiant donné par modeles.")), ("format", one("carre par défaut.", &["carre", "portrait", "paysage", "grand_carre"])),
            ("etapes", int("Étapes de dessin ; le nombre conseillé pour le modèle par défaut.", 1, 40)), ("tirage", int("Le même nombre redonne la même image.", 0, 0x7FFF_FFFF)),
            ("image_de_depart", text("Chemin complet d'une image à transformer.")), ("liberte", num("Part réinventée de l'image de départ ; 0,6 par défaut.", 0.2, 0.95)), wait_prop(),
        ]),
        run: image,
    },
    Action {
        name: "creer_video", title: "Créer une vidéo", what: "Filme une scène décrite. Peut durer de quelques minutes à plusieurs heures selon l'ordinateur. Rend une tâche, qui reprend où elle en était si on l'arrête.",
        rights: &["creer"], read: false, harsh: false,
        takes: || takes(vec![
            ("*description", text("Le sujet, ce qu'il fait, le décor, la lumière, le mouvement de la caméra.")), ("modele", text("Identifiant donné par modeles.")), ("format", one("Le premier format du modèle par défaut.", &["paysage", "portrait", "carre", "hd", "petit"])),
            ("secondes", int("Durée ; 2 par défaut. Au-delà de 5, seulement avec un modèle qui sait partir d'une image.", 1, 20)), ("image_de_depart", text("Chemin complet de la première image.")),
            ("remplacer", flag("Abandonner la vidéo en pause, s'il y en a une.")), wait_prop(),
        ]),
        run: film,
    },
    Action {
        name: "reprendre_video", title: "Reprendre la vidéo en pause", what: "Continue une vidéo arrêtée avant la fin.",
        rights: &["creer"], read: false, harsh: false, takes: || takes(vec![wait_prop()]),
        run: |c, a| {
            let f = video::current().filter(|f| f.done.is_none()).ok_or("Aucune vidéo n'est en pause.")?;
            let (s, h) = (c.door.0.studio.clone(), c.hw()?);
            task(c, format!("Reprendre la vidéo « {} »", brief(&f.prompt, 80)), "video", u(a, "attendre", WAIT), move || { video::film(&s, None, h); Ok(()) })
        },
    },
    Action {
        name: "creer_musique", title: "Créer une musique", what: "Compose une musique sans paroles ou un bruitage, ou prolonge un morceau déjà créé par CStudio. Rend une tâche.",
        rights: &["creer"], read: false, harsh: false,
        takes: || takes(vec![
            ("*description", text("Style, instruments, ambiance, tempo ; en anglais de préférence.")), ("secondes", int("Durée du morceau entier ; 30 par défaut.", 1, 600)), ("modele", text("Identifiant donné par modeles.")),
            ("suite_de", text("Chemin d'un morceau créé par CStudio, à prolonger.")), ("garder", int("Secondes gardées du morceau à prolonger ; toutes par défaut.", 1, 600)), wait_prop(),
        ]),
        run: tune,
    },
    Action {
        name: "ecrire_paroles", title: "Écrire des paroles", what: "Écrit des paroles de chanson sur une idée. Rend une tâche, dont le résultat est le texte à donner à creer_chanson.",
        rights: &["creer"], read: false, harsh: false,
        takes: || takes(vec![("*idee", text("De quoi parle la chanson.")), ("style", text("Style musical.")), ("langue", language()), ("secondes", int("Durée visée ; 120 par défaut.", 20, 600)), wait_prop()]),
        run: words,
    },
    Action {
        name: "creer_chanson", title: "Créer une chanson", what: "Compose et chante une chanson avec ces paroles. Rend une tâche.",
        rights: &["creer"], read: false, harsh: false,
        takes: || takes(vec![
            ("*style", text("Style, instruments, ambiance.")), ("*paroles", text("Paroles ; annonce les parties entre crochets : [Couplet], [Refrain], [Pont].")), ("titre", text("Titre.")), ("langue", language()),
            ("voix", text("femme, homme, duo, ou l'identifiant d'une voix personnelle donné par voix. Au choix du modèle sinon.")), ("secondes", int("Durée ; au choix du modèle sinon.", 20, 600)), ("modele", text("Identifiant donné par modeles.")), wait_prop(),
        ]),
        run: sing,
    },
    Action {
        name: "voix", title: "Voir les voix", what: "Les voix installées, et les façons de dire que lire_a_voix_haute comprend.",
        rights: &["creer"], read: true, harsh: false, takes: nothing,
        run: |c, _| {
            let s = c.door.0.studio.clone();
            read(move || Ok(json!({
                "voix": voice::choices(&s).into_iter().map(|(id, n, w)| json!({"id": id, "nom": n, "description": w})).collect::<Vec<_>>(),
                "emotions": if s.has(reader::MODEL).is_some() { cstudio::script::MOODS.iter().map(|m| m.name).collect() } else { vec![] },
            })))
        },
    },
    Action {
        name: "lire_a_voix_haute", title: "Lire un texte à voix haute", what: "Transforme un texte en fichier son. Avec une voix naturelle, une émotion entre crochets, comme [joyeux], change le ton de la suite. Rend une tâche.",
        rights: &["creer"], read: false, harsh: false,
        takes: || takes(vec![
            ("*texte", text("Le texte à lire.")), ("voix", text("Identifiant donné par voix ; la voix habituelle sinon.")), ("vitesse", num("1 : naturelle.", 0.6, 1.6)), ("intonation", num("De -1, posée, à 1, expressive.", -1.0, 1.0)),
            ("jouer", flag("Faire entendre le son sur l'ordinateur. Les voix légères ou imitées le font toujours.")), wait_prop(),
        ]),
        run: speak,
    },
    Action {
        name: "creer_voix", title: "Imiter une voix", what: "Crée une voix personnelle à partir d'un enregistrement de dix à trente secondes. La personne enregistrée doit être d'accord : l'utilisateur le confirme toujours à l'écran.",
        rights: &["creer"], read: false, harsh: false, takes: || takes(vec![("*nom", text("Nom de la voix.")), ("*fichier", text("Chemin complet de l'enregistrement.")), wait_prop()]),
        run: |c, a| {
            let (n, p, s) = (brief(s(a, "nom"), 40), file(c, s(a, "fichier"))?, c.door.0.studio.clone());
            if n.is_empty() {
                return Err("Donne un nom à cette voix.".into());
            }
            c.confirm();
            task(c, format!("Imiter la voix enregistrée dans {} sous le nom « {n} ». N'autorise que si c'est ta voix, ou si la personne t'a donné son accord", brief(&p.to_string_lossy(), 200)), "ma-voix", u(a, "attendre", WAIT), move || {
                voice::learn(&s, n, voice::From::File(p));
                Ok(())
            })
        },
    },
    Action {
        name: "transcrire", title: "Transcrire un enregistrement", what: "Écrit ce qui est dit dans un son ou une vidéo. Rend une tâche, dont le résultat est le texte.",
        rights: &["creer"], read: false, harsh: false, takes: || takes(vec![("*fichier", text("Chemin complet du son ou de la vidéo.")), ("modele", text("Identifiant donné par modeles.")), wait_prop()]),
        run: |c, a| {
            let (p, m, s) = (file(c, s(a, "fichier"))?, asset(c, Kind::Listen, s(a, "modele"))?, c.door.0.studio.clone());
            task(c, format!("Transcrire {}", brief(&p.to_string_lossy(), 200)), "ecoute", u(a, "attendre", WAIT), move || { media::listen(&s, m.id.into(), p); Ok(()) })
        },
    },
    Action {
        name: "nettoyer_son", title: "Nettoyer un enregistrement", what: "Retire le bruit d'un enregistrement de parole, dans un nouveau fichier. Rend une tâche.",
        rights: &["creer"], read: false, harsh: false, takes: || takes(vec![("*fichier", text("Chemin complet du son.")), wait_prop()]),
        run: |c, a| {
            let (p, s) = (file(c, s(a, "fichier"))?, c.door.0.studio.clone());
            asset(c, Kind::Clean, "")?;
            task(c, format!("Nettoyer {}", brief(&p.to_string_lossy(), 200)), "nettoyage-son", u(a, "attendre", WAIT), move || { voice::polish(&s, p); Ok(()) })
        },
    },
    Action {
        name: "creations", title: "Voir les créations", what: "Les images, vidéos et sons créés par CStudio, les plus récents d'abord.",
        rights: &["creer"], read: true, harsh: false, takes: || takes(vec![("nombre", int("20 par défaut.", 1, 200))]), run: made,
    },
    Action {
        name: "voir_image", title: "Regarder une image", what: "Rend une image pour que tu puisses la voir. Une création de CStudio, ou un fichier de l'ordinateur si la clé a le droit de lire les fichiers.",
        rights: &["creer"], read: true, harsh: false, takes: || takes(vec![("*fichier", text("Chemin complet de l'image.")), ("cote", int("Plus grand côté en pixels ; 768 par défaut.", 64, 1536))]),
        run: |c, a| {
            let (p, max) = (file(c, s(a, "fichier"))?, u(a, "cote", 768) as u32);
            if !docs::is_image(&p) {
                return Err("Ce fichier n'est pas une image.".into());
            }
            Plan::new(format!("Regarder l'image {}", brief(&p.to_string_lossy(), 200)), move |_| {
                let i = media::picture(&p, max).ok_or("Cette image est illisible.")?;
                let raw: Vec<u8> = i.pixels().iter().flat_map(|c| c.to_srgba_unmultiplied()).collect();
                let mut b = std::io::Cursor::new(vec![]);
                let img = image::RgbaImage::from_raw(i.resolution()[0] as u32, i.resolution()[1] as u32, raw).ok_or("Cette image est illisible.")?;
                img.write_to(&mut b, image::ImageFormat::Png).map_err(|e| e.to_string())?;
                Ok(Out::Image(json!({"fichier": p, "largeur": i.resolution()[0], "hauteur": i.resolution()[1]}), b.into_inner()))
            })
        },
    },
    // ---- tâches
    Action {
        name: "taches", title: "Voir les tâches", what: "Les créations, installations et désinstallations en cours ou finies depuis l'ouverture de configmam.",
        rights: JOBS, read: true, harsh: false, takes: nothing,
        run: |c, _| { let (d, k) = (c.door.clone(), c.key.clone()); read(move || Ok(json!({"taches": keys_of(&d).iter().filter(|t| k.level(right_of(t)) != NO).filter_map(|t| look(&d, t, &k.id)).collect::<Vec<_>>()}))) },
    },
    Action {
        name: "attendre_tache", title: "Attendre une tâche", what: "Attend la fin d'une tâche et rend son résultat, ou son avancement si elle n'est pas finie.",
        rights: JOBS, read: true, harsh: false, takes: || takes(vec![("*tache", text("Nom rendu par l'action qui l'a lancée, ou par taches.")), ("secondes", int("50 par défaut.", 0, 900))]),
        run: |c, a| {
            let (d, t, k, w) = (c.door.clone(), known(c, s(a, "tache"))?, c.key.id.clone(), u(a, "secondes", 50));
            Plan::new("", move |gone| watch(&d, &t, &k, w, gone).map(Out::Json))
        },
    },
    Action {
        name: "arreter_tache", title: "Arrêter une tâche", what: "Interrompt une création ou un téléchargement. Un téléchargement ou une vidéo reprendra où il en était.",
        rights: JOBS, read: false, harsh: false, takes: || takes(vec![("*tache", text("Nom rendu par taches."))]),
        run: |c, a| {
            let (d, t, k) = (c.door.clone(), known(c, s(a, "tache"))?, c.key.id.clone());
            if t == "desinstallation" {
                return Err("Un désinstalleur ne s'interrompt pas d'ici : l'utilisateur peut l'annuler à l'écran.".into());
            }
            let title = look(&d, &t, &k).map_or(t.clone(), |v| brief(v["titre"].as_str().unwrap_or(&t), 80));
            Plan::new(format!("Arrêter la tâche « {title} »"), move |gone| {
                match program(&t) {
                    Some(i) => d.0.setup.cancel(i),
                    None => d.0.studio.stop_job(&t),
                }
                watch(&d, &t, &k, 10, gone).map(Out::Json)
            })
        },
    },
    // ---- modèles
    Action {
        name: "catalogue_modeles", title: "Chercher un modèle à installer", what: "Le catalogue de configmam, avec ce que chaque modèle donnera sur cet ordinateur. « id » se donne à installer_modele. Pour le reste d'internet, voir chercher_huggingface.",
        rights: &["installer"], read: true, harsh: false,
        takes: || takes(vec![("type", one("texte par défaut.", KINDS)), ("recherche", text("Mots du nom.")), ("usage", one("Pour les modèles de texte.", &["discussion", "code", "vision"])), ("nombre", int("20 par défaut.", 1, 200))]),
        run: catalog,
    },
    Action {
        name: "chercher_huggingface", title: "Chercher sur Hugging Face", what: "Cherche un modèle sur huggingface.co. « depot » se donne à fichiers_huggingface.",
        rights: &["installer"], read: true, harsh: false,
        takes: || takes(vec![("*recherche", text("Mots du nom.")), ("type", one("texte par défaut.", &TASKS.map(|t| t.0))), ("tri", one("telechargements par défaut.", &["telechargements", "tendances", "aimes", "recents"])), ("sans_censure", flag("Seulement les modèles dont les refus ont été retirés."))]),
        run: search,
    },
    Action {
        name: "fichiers_huggingface", title: "Voir les fichiers d'un dépôt", what: "Les fichiers d'un dépôt Hugging Face que CStudio sait installer, avec leur taille.",
        rights: &["installer"], read: true, harsh: false, takes: || takes(vec![("*depot", text("Comme auteur/nom.")), ("type", one("media pour les images, vidéos et sons ; texte par défaut.", &["texte", "media"]))]),
        run: |_, a| {
            let (r, m) = (repo(s(a, "depot"))?, s(a, "type") == "media");
            read(move || if m {
                let v = hub::look(&r)?;
                Ok(json!({"fichiers": v.iter().map(|o| match &o.model { Ok(m) => json!({"fichier": m.id, "nom": m.name, "type": m.kind.noun(), "taille_go": gb(o.size)}), Err(e) => json!({"impossible": e, "taille_go": gb(o.size)}) }).collect::<Vec<_>>()}))
            } else {
                Ok(json!({"fichiers": hf::files(&r)?.iter().filter(|q| !q.files.is_empty()).map(|q| json!({"fichier": q.name, "taille_go": round(q.size), "lit_les_images": q.mmproj.is_some()})).collect::<Vec<_>>()}))
            })
        },
    },
    Action {
        name: "installer_modele", title: "Installer un modèle", what: "Télécharge un modèle et l'installe. Donne soit « id » (catalogue_modeles), soit « depot » et « fichier » (fichiers_huggingface). Rend une tâche.",
        rights: &["installer"], read: false, harsh: false,
        takes: || takes(vec![
            ("id", text("Identifiant du catalogue.")), ("depot", text("Dépôt Hugging Face.")), ("fichier", text("Fichier de ce dépôt.")), ("type", one("Le même que pour fichiers_huggingface.", &["texte", "media"])),
            ("logiciel", one("Où installer un modèle de texte ; cstudio par défaut.", &["cstudio", "ollama", "lmstudio"])), wait_prop(),
        ]),
        run: install_model,
    },
    Action {
        name: "installer_logiciel", title: "Installer un logiciel d'IA", what: "Installe un logiciel de la liste logiciels_ia. Le système peut demander son autorisation à l'utilisateur. Rend une tâche.",
        rights: &["installer"], read: false, harsh: false, takes: || takes(vec![("*nom", text("Nom donné par logiciels_ia.")), wait_prop()]),
        run: |c, a| ordi::install_tool(c, s(a, "nom"), u(a, "attendre", WAIT)).unwrap_or_else(|| Err("Logiciel inconnu. logiciels_ia donne les noms.".into())),
    },
    Action {
        name: "supprimer_modele", title: "Supprimer un modèle", what: "Efface du disque les fichiers d'un modèle de CStudio, ou une voix personnelle. Sans retour possible.",
        rights: &["supprimer"], read: false, harsh: true, takes: || takes(vec![("*id", text("Identifiant donné par modeles ou voix."))]), run: erase,
    },
    // ---- réglages
    Action {
        name: "reglages", title: "Voir les réglages de CStudio", what: "Modèle habituel, mémoire, calcul et réponses.",
        rights: &["reglages"], read: true, harsh: false, takes: nothing,
        run: |c, _| { let v = json!(c.door.0.studio.settings()); read(move || Ok(SET.iter().map(|x| (x.0.to_owned(), tidy(&v[x.1]))).collect::<serde_json::Map<_, _>>().into())) },
    },
    Action {
        name: "changer_reglages", title: "Changer les réglages de CStudio", what: "Change seulement ce qui est donné. Les valeurs hors limites sont ramenées dans leurs bornes.",
        rights: &["reglages"], read: false, harsh: false,
        takes: || takes(vec![
            ("modele", text("Modèle habituel, donné par modeles.")), ("modele_image", text("Modèle d'images habituel.")), ("voix", text("Voix habituelle.")), ("vitesse_voix", num("1 : naturelle.", 0.6, 1.6)), ("intonation", num("Intonation de la voix.", -1.0, 1.0)),
            ("reflechir", flag("Laisser le modèle réfléchir avant de répondre.")), ("calcul", one("Où calculer.", &crate::studio::COMPUTE)), ("coeurs", int("0 : tous.", 0, 1024)), ("tres_gros_modeles_sur_la_carte", flag("Placer une partie des très gros modèles sur la carte graphique.")),
            ("minutes_avant_de_rendre_la_memoire", int("0 : jamais.", 0, 240)), ("modeles_a_la_fois", int("Modèles de texte gardés en mémoire ensemble.", 1, 4)), ("memoire_laissee_go", num("Mémoire laissée aux autres logiciels.", 0.5, 64.0)), ("contexte", int("Longueur de conversation, en morceaux de mots.", 2048, 262_144)),
            ("erreur_admise", num("Très gros modèles seulement ; 0 : exact.", 0.0, 0.2)), ("temperature", num("Fantaisie des réponses.", 0.0, 2.0)), ("top_p", num("Part des mots probables gardés.", 0.05, 1.0)), ("top_k", int("Nombre de mots candidats.", 0, 200)),
            ("repetition", num("Frein aux répétitions.", 1.0, 1.5)), ("longueur_reponse", int("Morceaux de mots au plus par réponse.", 64, 32_768)), ("tirage", int("0 : différent à chaque fois.", 0, u32::MAX as i64)), ("consignes", text("Consignes ajoutées à toutes les discussions.")),
            ("garder_original", flag("Garder le fichier téléchargé une fois le modèle préparé.")), ("historique", flag("Enregistrer les discussions.")),
        ]),
        run: change,
    },
];

/// Un réglage que l'API montre et change : nom, champ, et phrase. Dossiers, numéro du serveur et moteurs n'y sont pas.
const SET: [(&str, &str, &str); 23] = [
    ("modele", "model", "modèle habituel"), ("modele_image", "image", "modèle d'images"), ("voix", "voice", "voix"), ("vitesse_voix", "pace", "vitesse de la voix"), ("intonation", "tone", "intonation"),
    ("reflechir", "think", "réflexion"), ("calcul", "compute", "calcul"), ("coeurs", "threads", "cœurs"), ("tres_gros_modeles_sur_la_carte", "vram", "très gros modèles sur la carte graphique"),
    ("minutes_avant_de_rendre_la_memoire", "idle_minutes", "minutes avant de rendre la mémoire"), ("modeles_a_la_fois", "at_once", "modèles à la fois"), ("memoire_laissee_go", "keep", "Go laissés aux autres logiciels"), ("contexte", "context", "longueur de conversation"),
    ("erreur_admise", "precision", "erreur admise"), ("temperature", "temperature", "température"), ("top_p", "top_p", "top p"), ("top_k", "top_k", "top k"), ("repetition", "repeat", "frein aux répétitions"),
    ("longueur_reponse", "max_tokens", "longueur des réponses"), ("tirage", "seed", "tirage"), ("consignes", "system", "consignes"), ("garder_original", "keep_original", "garder le fichier d'origine"), ("historique", "history", "enregistrer les discussions"),
];

// ---------------------------------------------------------------- fichiers

/// Un chemin complet sur un disque de cet ordinateur. Une adresse réseau est refusée avant d'être touchée :
/// Windows y enverrait l'identité de l'utilisateur.
pub fn local_path(t: &str) -> Result<PathBuf, Fail> {
    let p = PathBuf::from(t);
    #[cfg(windows)]
    let ok = matches!(p.components().next(), Some(std::path::Component::Prefix(x)) if matches!(x.kind(), std::path::Prefix::Disk(_)));
    #[cfg(not(windows))]
    let ok = true;
    if t.starts_with("\\\\") || t.starts_with("//") || !ok || !p.is_absolute() {
        return Err("Donne le chemin complet d'un fichier de cet ordinateur.".into());
    }
    Ok(p)
}

const OURS: [&str; 5] = ["image-", "video-", "voix-", "musique-", "chanson-"];
fn is_ours(p: &Path) -> bool {
    p.file_name().is_some_and(|n| OURS.iter().any(|o| n.to_string_lossy().starts_with(o)))
}
fn places(s: &Studio) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = [Kind::Image, Kind::Video, Kind::Voice].map(|k| s.out(k)).into();
    v.sort();
    v.dedup();
    v
}

/// Un fichier que la clé peut lire. Les créations de CStudio sont libres ; le reste demande le droit « fichiers », et les
/// données de configmam (discussions, clés) restent fermées : elles ont leur propre droit.
fn file(c: &Cx, t: &str) -> Result<PathBuf, Fail> {
    let found = real(&local_path(t)?).filter(|r| r.is_file());
    let ours = found.as_ref().is_some_and(|r| is_ours(r) && places(&c.door.0.studio).iter().any(|d| real(d).is_some_and(|d| r.parent() == Some(&d))));
    if !ours {
        c.need("fichiers")?;
    }
    let found = found.ok_or("Ce fichier n'existe pas.")?;
    if !ours && real(&base()).is_some_and(|b| found.starts_with(b)) {
        return Err(Fail::Right("Les données de configmam ne se lisent pas comme des fichiers.".into()));
    }
    c.files.borrow_mut().push(found.clone());
    Ok(found)
}

fn made(c: &Cx, a: &Value) -> Result<Plan, Fail> {
    let (s, n) = (c.door.0.studio.clone(), u(a, "nombre", 20) as usize);
    read(move || {
        let mut v: Vec<_> = places(&s).iter().filter_map(|d| std::fs::read_dir(d).ok()).flatten().flatten().map(|e| e.path()).filter(|p| is_ours(p)).filter_map(|p| Some((p.metadata().ok()?, p))).collect();
        v.sort_by_key(|x| std::cmp::Reverse(x.0.modified().ok()));
        let day = |m: &std::fs::Metadata| m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok().map(|d| history::date(d.as_millis() as u64));
        Ok(json!({"creations": v.iter().take(n).map(|(m, p)| json!({"fichier": p, "taille_mo": round(m.len() as f64 / 1e6), "date": day(m)})).collect::<Vec<_>>()}))
    })
}

// ---------------------------------------------------------------- tâches

/// Ces droits donnent des tâches à suivre.
const JOBS: &[&str] = &["creer", "installer", "desinstaller", "ouvrir"];

fn right_of(key: &str) -> &'static str {
    match key {
        "image" | "video" | "voix" | "musique" | "chanson" | "paroles" | "ecoute" | "ma-voix" | "nettoyage-son" => "creer",
        "connexion" => "ouvrir",
        "desinstallation" => "desinstaller",
        _ => "installer",
    }
}
/// Une tâche de `setup`, qui installe les logiciels.
fn program(key: &str) -> Option<usize> {
    let n = key.strip_prefix("logiciel ")?;
    ai::TOOLS.iter().position(|t| t.name == n)
}
fn keys_of(d: &Door) -> Vec<String> {
    let mut v: Vec<String> = d.0.studio.jobs().into_iter().map(|j| j.key).collect();
    v.extend(ai::TOOLS.iter().enumerate().filter(|(i, _)| d.0.setup.get(*i).is_some()).map(|(_, t)| format!("logiciel {}", t.name)));
    v
}
/// Une tâche qui existe, et que la clé a le droit de suivre.
fn known(c: &Cx, key: &str) -> Result<String, Fail> {
    if look(c.door, key, &c.key.id).is_none() {
        return Err("Cette tâche n'existe pas. taches donne les noms.".into());
    }
    if c.key.level(right_of(key)) == NO {
        return Err(denied(&[right_of(key)]));
    }
    Ok(key.into())
}

/// Ce que ces tâches rendent vient de l'utilisateur ou de sa voix : seule la clé qui les a lancées le lit.
fn hidden(task: &str, by: &str, who: &str) -> bool {
    matches!(task, "ecoute" | "paroles") && by != who
}

/// Une tâche, telle que la clé `who` peut la voir.
fn look(d: &Door, key: &str, who: &str) -> Option<Value> {
    if let Some(i) = program(key) {
        let (state, note) = match d.0.setup.get(i)?.step {
            Step::Download(b) => ("en_cours", format!("Téléchargement, {} Mo reçus", b >> 20)),
            Step::Installing => ("en_cours", "Installation".into()),
            Step::Done(t) => ("terminee", t),
            Step::Failed(t) => ("echouee", t),
        };
        return Some(json!({"tache": key, "titre": format!("Installation de {}", ai::TOOLS[i].name), "etat": state, "note": note}));
    }
    let j = d.0.studio.job(key)?;
    let mut v = json!({"tache": key, "titre": j.title});
    if hidden(key, &j.by, who) {
        v["etat"] = match j.state {
            Doing::Run => "en_cours",
            Doing::Done => "terminee",
            Doing::Failed(_) => "echouee",
        }
        .into();
        v["note"] = "Cette clé n'a pas lancé cette tâche : son contenu reste privé.".into();
        return Some(v);
    }
    match &j.state {
        Doing::Run => {
            v["etat"] = "en_cours".into();
            v["note"] = j.note.clone().into();
            if j.total > 0 {
                v["avancement_pourcent"] = round(100.0 * j.done as f64 / j.total as f64).into();
            }
        }
        Doing::Failed(e) => (v["etat"], v["note"]) = ("echouee".into(), e.clone().into()),
        Doing::Done => {
            v["etat"] = "terminee".into();
            v["resultat"] = outcome(d, &j);
        }
    }
    Some(v)
}
fn outcome(d: &Door, j: &Job) -> Value {
    match &j.key[..] {
        "image" | "video" | "voix" | "musique" | "chanson" | "nettoyage-son" => {
            let (f, t) = j.note.split_once('\n').unwrap_or((&j.note, ""));
            json!({"fichier": f, "duree_du_calcul": t})
        }
        "ecoute" => json!({"texte": j.note}),
        "paroles" => match &*lock(&d.0.words) {
            Some(t) => json!({"paroles": *lock(t)}),
            None => json!({"note": j.note}),
        },
        _ => json!({"note": j.note}),
    }
}
fn watch(d: &Door, key: &str, who: &str, secs: u64, gone: &Gone) -> Result<Value, String> {
    let t = Instant::now();
    loop {
        let v = look(d, key, who).ok_or("Cette tâche a disparu : elle a été fermée dans configmam.")?;
        if v["etat"] != "en_cours" || t.elapsed().as_secs() >= secs || gone() {
            return Ok(v);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}
/// Lance une tâche de fond, puis attend un peu sa fin. Une seule à la fois par nom.
pub fn task(c: &Cx, say: String, key: &str, wait: u64, start: impl FnOnce() -> Result<(), String> + 'static) -> Result<Plan, Fail> {
    let (d, key, who) = (c.door.clone(), key.to_owned(), c.key.id.clone());
    let busy = move |d: &Door, key: &str| look(d, key, "").is_some_and(|v| v["etat"] == "en_cours");
    let taken = format!("Une tâche « {key} » est déjà en cours. Attends sa fin avec attendre_tache.");
    if busy(&d, &key) {
        return Err(taken.into());
    }
    Plan::new(say, move |gone| {
        if busy(&d, &key) {
            return Err(taken); // lancée pendant que l'utilisateur lisait la demande
        }
        crate::studio::on_behalf(&who, start)?;
        watch(&d, &key, &who, wait, gone).map(Out::Json)
    })
}

// ---------------------------------------------------------------- modèles présents

/// Le modèle de texte demandé, ou le modèle habituel.
pub fn model(c: &Cx, want: &str) -> Result<String, Fail> {
    let s = &c.door.0.studio;
    let choices = s.choices();
    let usual = s.settings().model;
    // Le modèle en ligne habituel ne sert qu'à une clé qui en a le droit ; les autres reçoivent un modèle de ce PC.
    let far = if want.is_empty() { usual.as_str() } else { want };
    if online::is(far) && (!want.is_empty() || c.key.level("en_ligne") != keys::NO) {
        c.need("en_ligne")?;
        if choices.iter().any(|m| m.id == *far) {
            return Ok(far.into());
        }
        if !want.is_empty() {
            return Err("Ce modèle en ligne n'est pas disponible : l'utilisateur doit ouvrir les modèles en ligne et le cocher dans CStudio, Réglages.".into());
        }
    }
    let all: Vec<String> = choices.into_iter().filter(|m| !m.online).map(|m| m.id).collect();
    if all.is_empty() {
        return Err("Aucun modèle de texte n'est installé dans CStudio.".into());
    }
    if want.is_empty() {
        return Ok(all.iter().find(|m| **m == usual).unwrap_or(&all[0]).clone());
    }
    all.iter().find(|m| **m == want).cloned().ok_or_else(|| format!("Modèle inconnu. Installés : {}.", all.join(", ")).into())
}
/// Le modèle d'image ou de son demandé, sinon le premier installé.
fn asset(c: &Cx, kind: Kind, want: &str) -> Result<&'static media::Asset, Fail> {
    let s = &c.door.0.studio;
    let all: Vec<_> = media::all().filter(|a| a.kind == kind && s.has(a.id).is_some()).collect();
    if all.is_empty() {
        return Err(format!("Aucun modèle n'est installé pour : {}. catalogue_modeles montre ceux qui conviennent.", kind.noun()).into());
    }
    let usual = if want.is_empty() && kind == Kind::Image { s.settings().image } else { want.into() };
    match all.iter().find(|a| a.id == usual) {
        Some(a) => Ok(a),
        None if want.is_empty() => Ok(all[0]),
        None => Err(format!("Modèle inconnu. Installés : {}.", all.iter().map(|a| a.id).collect::<Vec<_>>().join(", ")).into()),
    }
}
fn kind_id(k: Kind) -> &'static str {
    match k {
        Kind::Image => "image",
        Kind::Video => "video",
        Kind::Music => "musique",
        Kind::Song => "chanson",
        Kind::Voice | Kind::Read => "voix",
        Kind::Listen => "transcription",
        Kind::Clone | Kind::Clean | Kind::Swap => "outil",
    }
}
fn models(c: &Cx, _: &Value) -> Result<Plan, Fail> {
    let s = c.door.0.studio.clone();
    let far = c.key.level("en_ligne") != keys::NO;
    read(move || {
        let set = s.settings();
        let mut v: Vec<Value> = lock(&s.0.models).iter().map(|m| json!({"id": m.id, "type": "texte", "taille_go": gb(m.size), "lit_les_images": m.mmproj.is_some(), "habituel": m.id == set.model})).collect();
        if far {
            v.extend(s.choices().iter().filter(|m| m.online).map(|m| json!({"id": m.id, "type": "texte", "nom": m.name, "en_ligne": true, "payant": true, "lit_les_images": m.sees, "habituel": m.id == set.model})));
        }
        v.extend(media::all().filter(|a| s.has(a.id).is_some()).map(|a| json!({"id": a.id, "type": kind_id(a.kind), "nom": a.name, "description": a.what, "taille_go": gb(a.size()), "habituel": a.id == set.image})));
        Ok(json!({"modeles": v}))
    })
}

// ---------------------------------------------------------------- discuter

/// Une conversation de cette clé. Celles des autres n'existent pas pour elle.
fn mine(c: &Cx, id: u64) -> Result<u64, Fail> {
    lock(&c.door.0.replies).get(&id).filter(|r| r.key == c.key.id).map(|_| id).ok_or_else(|| "Cette conversation n'existe pas ou n'est plus gardée.".into())
}

fn talk(c: &Cx, a: &Value) -> Result<Plan, Fail> {
    const GONE: &str = "Cette conversation attend encore sa réponse. Lis-la avec lire_reponse.";
    let old = a["conversation"].as_u64().map(|id| mine(c, id)).transpose()?;
    let before = match old {
        None => None,
        Some(id) => {
            let g = lock(&c.door.0.replies);
            let r = g.get(&id).ok_or("Cette conversation n'est plus gardée.")?;
            if r.busy() {
                return Err(GONE.into());
            }
            Some(r.talk.model.clone())
        }
    };
    let want = s(a, "modele");
    let m = model(c, if want.is_empty() { before.as_deref().unwrap_or("") } else { want })?;
    let message = s(a, "message").to_owned();
    if message.is_empty() {
        return Err("Le message est vide.".into());
    }
    let files = a["fichiers"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|t| file(c, t)).collect::<Result<Vec<_>, _>>()?;
    let names: Vec<String> = files.iter().map(|f| brief(&f.to_string_lossy(), 150)).collect();
    let say = if names.is_empty() { format!("Discuter avec {}", online::label(&m)) } else { format!("Discuter avec {} en lisant {}", online::label(&m), names.join(", ")) };
    let say = if online::is(&m) { format!("{say}, en ligne et payant") } else { say };
    let fast = c.door.0.hw.get().is_some_and(|h| h.gpus.iter().any(|g| g.discrete && g.vram > 5 << 30));
    let (d, key, guide, save, wait) = (c.door.clone(), c.key.id.clone(), a["consignes"].as_str().map(|t| t.chars().take(8000).collect::<String>()), a["enregistrer"].as_bool(), u(a, "attendre", WAIT));
    Plan::new(say, move |gone| {
        let joined = files
            .into_iter()
            .map(|f| {
                let name = f.file_name().unwrap_or_default().to_string_lossy().into_owned();
                if docs::is_image(&f) { Ok(chat::Join::Image(f)) } else { docs::read(&f).map(|text| chat::Join::Text { name, text }) }
            })
            .collect::<Result<Vec<_>, String>>()?;
        let id = {
            let mut g = lock(&d.0.replies);
            let id = old.unwrap_or_else(|| {
                // Les plus anciennes s'effacent : elles ne vivent qu'en mémoire.
                while g.len() >= 40 && let Some(k) = g.iter().filter(|r| !r.1.busy()).min_by_key(|r| r.1.since).map(|r| *r.0) {
                    g.remove(&k);
                }
                let mut talk = chat::Talk::new();
                while g.contains_key(&talk.id) {
                    talk.id += 1;
                }
                talk.title = message.lines().next().unwrap_or("").chars().take(48).collect();
                let id = talk.id;
                g.insert(id, Reply { key, talk, guide: d.0.studio.settings().system, save: false, live: Arc::default(), stop: Arc::default(), since: Instant::now() });
                id
            });
            let r = g.get_mut(&id).ok_or("Cette conversation n'est plus gardée.")?;
            if r.busy() {
                return Err(GONE.into());
            }
            if let Some(t) = guide {
                r.guide = t;
            }
            r.save = save.unwrap_or(r.save);
            r.talk.model.clone_from(&m);
            r.talk.msgs.push(chat::Msg { user: true, text: message, joined, ..Default::default() });
            (r.live, r.stop, r.since) = (Arc::default(), Arc::default(), Instant::now());
            d.0.studio.seen();
            chat::ask(&d.0.studio, &r.talk, m, &r.guide, fast, r.live.clone(), r.stop.clone());
            id
        };
        // La réponse se range d'elle-même, que l'agent revienne la lire ou non.
        let e = d.clone();
        std::thread::spawn(move || settle(&e, id));
        reply(&d, id, wait, gone).map(Out::Json)
    })
}

fn settle(d: &Door, id: u64) {
    loop {
        std::thread::sleep(Duration::from_millis(100));
        let mut g = lock(&d.0.replies);
        let Some(r) = g.get_mut(&id) else { return };
        let msg = {
            let mut l = lock(&r.live);
            if l.busy {
                continue;
            }
            std::mem::take(&mut l.msg)
        };
        r.talk.msgs.push(msg);
        r.talk.active = history::now();
        let t = r.save.then(|| r.talk.clone());
        drop(g);
        if let Some(t) = t {
            let _ = d.on_ui(move |a| a.keep_talk(&t));
        }
        return;
    }
}

fn reply(d: &Door, id: u64, secs: u64, gone: &Gone) -> Result<Value, String> {
    let t = Instant::now();
    loop {
        {
            let g = lock(&d.0.replies);
            let r = g.get(&id).ok_or("Cette conversation n'est plus gardée.")?;
            let show = |m: &chat::Msg, done: bool, note: &str| {
                let mut v = json!({"conversation": id, "termine": done, "reponse": m.text, "modele": r.talk.model});
                if m.speed > 0.0 {
                    v["tokens_par_seconde"] = round(m.speed).into();
                }
                if m.part > 0.0 && m.part < 0.995 {
                    v["part_des_documents_lue"] = (f64::from(m.part * 100.0).round() / 100.0).into();
                }
                if !note.is_empty() {
                    v["note"] = note.into();
                }
                v
            };
            if !r.busy() {
                let m = r.talk.msgs.last().ok_or("Cette conversation est vide.")?;
                return if m.error.is_empty() { Ok(show(m, true, "")) } else { Err(m.error.clone()) };
            }
            if t.elapsed().as_secs() >= secs || gone() {
                let l = lock(&r.live);
                return Ok(show(&l.msg, false, &l.note));
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

// ---------------------------------------------------------------- créer

fn wanted(t: &str, what: &str) -> Result<String, Fail> {
    match t.chars().count() {
        0 => Err(format!("Il manque {what}.").into()),
        1..=8000 => Ok(t.into()),
        _ => Err("Texte trop long : 8 000 caractères au plus.".into()),
    }
}

fn image(c: &Cx, a: &Value) -> Result<Plan, Fail> {
    let m = asset(c, Kind::Image, s(a, "modele"))?;
    let prompt = wanted(s(a, "description"), "la description")?;
    let size = match s(a, "format") {
        "portrait" => (512, 768),
        "paysage" => (768, 512),
        "grand_carre" => (1024, 1024),
        _ => (512, 512),
    };
    let from = match s(a, "image_de_depart") {
        "" => None,
        t => Some(file(c, t)?),
    };
    let say = format!("Créer une image : « {} »{}", brief(&prompt, 100), from.as_ref().map_or(String::new(), |f| format!(", à partir de {}", brief(&f.to_string_lossy(), 150))));
    let p = Paint { model: m.id.into(), prompt, size, steps: u(a, "etapes", u64::from(if m.steps == 0 { 20 } else { m.steps })) as u32, seed: u(a, "tirage", media::stamp() as u64 & 0x7FFF_FFFF), from, strength: f(a, "liberte", 0.6) };
    let (s, h) = (c.door.0.studio.clone(), c.hw()?);
    task(c, say, "image", u(a, "attendre", WAIT), move || {
        // Sinon l'ébauche de l'image précédente s'affiche en attendant la nouvelle.
        let _ = std::fs::remove_file(media::preview());
        media::paint(&s, p, h);
        Ok(())
    })
}

fn film(c: &Cx, a: &Value) -> Result<Plan, Fail> {
    let m = asset(c, Kind::Video, s(a, "modele"))?;
    let r = video::recipe(m.id).ok_or("CStudio ne sait pas utiliser ce modèle.")?;
    let prompt = wanted(s(a, "description"), "la description")?;
    let plain = |n: &str| history::fold(n);
    let size = match s(a, "format") {
        "" => r.sizes[0].0,
        t => r.sizes.iter().find(|x| plain(x.1) == t).map(|x| x.0).ok_or_else(|| format!("Formats de ce modèle : {}.", r.sizes.iter().map(|x| plain(x.1)).collect::<Vec<_>>().join(", ")))?,
    };
    let secs = u(a, "secondes", 2) as u32;
    if secs > 5 && !r.starts_from_image {
        return Err("Ce modèle s'arrête à 5 secondes.".into());
    }
    let from = match s(a, "image_de_depart") {
        "" => None,
        _ if !r.starts_from_image => return Err("Ce modèle ne sait pas partir d'une image.".into()),
        t => Some(file(c, t)?),
    };
    let paused = video::current().filter(|f| f.done.is_none());
    if paused.is_some() && !b(a, "remplacer") {
        return Err("Une vidéo est en pause. Termine-la avec reprendre_video, ou donne « remplacer » pour l'abandonner.".into());
    }
    let (s, h) = (c.door.0.studio.clone(), c.hw()?);
    let say = format!("Créer une vidéo de {secs} s : « {} »{}{}", brief(&prompt, 100), from.as_ref().map_or(String::new(), |f| format!(", à partir de {}", brief(&f.to_string_lossy(), 150))), if paused.is_some() { ", et abandonner celle qui est en pause" } else { "" });
    let x = video::Film::new(m.id, &prompt, size, secs * r.fps + 1, media::stamp() as u64 % 1_000_000_000, from);
    task(c, say, "video", u(a, "attendre", WAIT), move || {
        video::film(&s, Some(x), h);
        Ok(())
    })
}

fn tune(c: &Cx, a: &Value) -> Result<Plan, Fail> {
    let prompt = wanted(s(a, "description"), "la description")?;
    if prompt.len() >= 2000 {
        return Err("Description trop longue pour ce modèle : 2 000 caractères au plus.".into());
    }
    let mut secs = u(a, "secondes", 30) as u32;
    let (id, after) = match s(a, "suite_de") {
        "" => (asset(c, Kind::Music, s(a, "modele"))?.id.to_owned(), None),
        t => {
            let old = music::open(&file(c, t)?).ok_or("Ce fichier n'est pas un morceau créé par CStudio.")?;
            let keep = (u(a, "garder", u64::from(old.secs)) as u32).min(old.secs);
            if a["secondes"].is_null() {
                secs = keep + 30;
            }
            if secs < keep + 5 {
                return Err(format!("La durée demandée doit dépasser d'au moins 5 secondes les {keep} secondes gardées.").into());
            }
            (old.model.clone(), Some((old, keep)))
        }
    };
    if secs > music::longest() {
        return Err(format!("Sur cet ordinateur, un morceau dure {} secondes au plus.", music::longest()).into());
    }
    let (s, h) = (c.door.0.studio.clone(), c.hw()?);
    task(c, format!("Créer une musique de {secs} s : « {} »", brief(&prompt, 100)), "musique", u(a, "attendre", WAIT), move || {
        let own = engines::own(&s, "musique", &h);
        music::compose(&s, music::Order { model: id, prompt, secs, seed: media::stamp() as u64, after }, own);
        Ok(())
    })
}

fn language() -> Value {
    one("Deux lettres ; fr par défaut.", &song::LANGUAGES.map(|l| l.0))
}
fn tongue(a: &Value) -> String {
    if s(a, "langue").is_empty() { "fr".into() } else { s(a, "langue").into() }
}
fn words(c: &Cx, a: &Value) -> Result<Plan, Fail> {
    let (idea, style, lang, secs) = (wanted(s(a, "idee"), "l'idée")?, s(a, "style").to_owned(), tongue(a), u(a, "secondes", 120) as u32);
    let d = c.door.clone();
    let chat = model(c, "").ok();
    if chat.is_none() && d.0.studio.has(song::MODEL).is_none() {
        return Err("Installe un modèle de texte ou de chansons pour écrire des paroles.".into());
    }
    task(c, format!("Écrire des paroles : « {} »", brief(&idea, 100)), "paroles", u(a, "attendre", WAIT), move || {
        let to = song::Draft::default();
        *lock(&d.0.words) = Some(to.clone());
        song::words(&d.0.studio, idea, style, lang, secs, chat, to);
        Ok(())
    })
}
fn sing(c: &Cx, a: &Value) -> Result<Plan, Fail> {
    let s_ = c.door.0.studio.clone();
    let m = asset(c, Kind::Song, s(a, "modele"))?;
    let singer = match s(a, "voix") {
        "" => Singer::Any,
        t => match Singer::read(t, &voice::list()) {
            Singer::Any => return Err("Voix inconnue : femme, homme, duo, ou une voix personnelle donnée par voix.".into()),
            Singer::Own(_) if s_.has(song::SWAP).is_none() => return Err("Pour chanter avec une voix personnelle, installe d'abord le modèle « voix-chantee ».".into()),
            x => x,
        },
    };
    let sheet = cstudio::sing::Sheet { style: wanted(s(a, "style"), "le style")?, lyrics: wanted(s(a, "paroles"), "les paroles")?, language: tongue(a), secs: u(a, "secondes", 0) as u32, ..Default::default() };
    let title: String = s(a, "titre").chars().take(80).collect();
    let say = format!("Créer une chanson{}", if title.is_empty() { String::new() } else { format!(" : « {} »", brief(&title, 80)) });
    task(c, say, "chanson", u(a, "attendre", WAIT), move || {
        song::make(&s_, song::Order { model: m.id.into(), title, sheet, singer, seed: media::stamp() as u64, enrich: true });
        Ok(())
    })
}

fn speak(c: &Cx, a: &Value) -> Result<Plan, Fail> {
    let s_ = c.door.0.studio.clone();
    let say = s(a, "texte").to_owned();
    let all = voice::choices(&s_);
    let first = all.first().ok_or("Aucune voix n'est installée. catalogue_modeles montre celles qui conviennent, avec le type voix.")?;
    let set = s_.settings();
    let want = if s(a, "voix").is_empty() { &set.voice[..] } else { s(a, "voix") };
    let v = match all.iter().find(|v| v.0 == want) {
        Some(v) => v,
        None if s(a, "voix").is_empty() => first,
        None => return Err("Voix inconnue : l'action voix donne les identifiants.".into()),
    };
    let own = voice::list().into_iter().find(|o| o.id == v.0);
    // Une voix légère reste lue par son propre moteur, même quand la lecture naturelle est installée.
    let natural = s_.has(reader::MODEL).is_some() && media::asset(&v.0).is_none_or(|x| x.kind != Kind::Voice);
    let most = if natural { reader::MOST } else { 25_000 };
    if say.is_empty() || say.chars().count() > most {
        return Err(format!("Donne un texte de {most} caractères au plus.").into());
    }
    let (speed, tone, live) = (f(a, "vitesse", set.pace), f(a, "intonation", set.tone), b(a, "jouer"));
    let (id, name) = (v.0.clone(), v.1.clone());
    task(c, format!("Lire un texte avec la voix {} : « {} »", brief(&name, 40), brief(&say, 80)), "voix", u(a, "attendre", WAIT), move || {
        match own {
            _ if natural => reader::read(&s_, id, say, How { speed, tone, ..Default::default() }, live),
            Some(o) => voice::speak(&s_, o, say),
            None => media::speak(&s_, id, say, speed),
        }
        Ok(())
    })
}

// ---------------------------------------------------------------- installer et supprimer

fn repo(t: &str) -> Result<String, Fail> {
    if hf::id_ok(t) { Ok(t.into()) } else { Err("Donne un dépôt sous la forme auteur/nom.".into()) }
}
fn budget(c: &Cx) -> Result<Budget, Fail> {
    let n = c.door.0.shared.get();
    Ok(Budget::new(&c.hw()?, n.ram_total.saturating_sub(n.ram_used)))
}
fn verdict(l: Level) -> &'static str {
    match l {
        Level::No => "impossible",
        Level::Slow => "lent",
        Level::Ok => "correct",
        Level::Great => "ideal",
    }
}

fn catalog(c: &Cx, a: &Value) -> Result<Plan, Fail> {
    let (b, kind, q, n) = (budget(c)?, s(a, "type").to_owned(), history::fold(s(a, "recherche")), u(a, "nombre", 20) as usize);
    let usage = match s(a, "usage") {
        "code" => ai::CODE,
        "vision" => ai::VISION,
        "discussion" => ai::CHAT,
        _ => 0,
    };
    let s = c.door.0.studio.clone();
    let fits = move |t: &str| history::fold(t).contains(&q);
    read(move || {
        if !kind.is_empty() && kind != "texte" {
            let v: Vec<_> = media::all().filter(|a| kind_id(a.kind) == kind && (fits(a.name) || fits(a.id))).take(n).collect();
            return Ok(json!({"modeles": v.iter().map(|a| json!({"id": a.id, "nom": a.name, "description": a.what, "taille_go": gb(a.size()), "sur_cet_ordinateur": verdict(a.level(&b)), "installe": s.has(a.id).is_some()})).collect::<Vec<_>>()}));
        }
        let mut v: Vec<_> = ai::catalog().iter().filter(|m| m.tool == Tool::Ollama && (usage == 0 || m.uses & usage != 0) && (fits(m.name) || fits(m.id))).map(|m| (m, install::with_disk(ai::fit(m, &b, 8.0), m.id))).collect();
        v.sort_by(|x, y| (y.1.level, y.0.generation).cmp(&(x.1.level, x.0.generation)).then(y.0.size.total_cmp(&x.0.size)));
        // Le modèle conseillé en tête, comme dans la page « IA en local ».
        let best = ai::recommend(if usage == 0 { ai::CHAT } else { usage }, &b, 8.0).map(|x| x.0.id);
        v.sort_by_key(|x| Some(x.0.id) != best);
        Ok(json!({
            "conseille": best,
            "modeles": v.iter().take(n).map(|(m, f)| json!({"id": m.id, "nom": m.name, "taille_go": round(m.size), "sur_cet_ordinateur": verdict(f.level), "tokens_par_seconde_estimes": f.speed.map(round), "en_partie_sur_le_disque": f.disk})).collect::<Vec<_>>(),
        }))
    })
}

fn search(_: &Cx, a: &Value) -> Result<Plan, Fail> {
    let kind = if s(a, "type").is_empty() { "texte" } else { s(a, "type") };
    let task = TASKS.iter().find(|t| t.0 == kind).map_or("", |t| t.1);
    let sort = match s(a, "tri") {
        "tendances" => hf::Sort::Trending,
        "aimes" => hf::Sort::Likes,
        "recents" => hf::Sort::Recent,
        _ => hf::Sort::Downloads,
    };
    let q = hf::Query { text: s(a, "recherche").chars().take(200).collect(), sort, gguf: !hub::is_media(task), free: b(a, "sans_censure"), task };
    read(move || {
        let kind = if hub::is_media(q.task) { "media" } else { "texte" };
        Ok(json!({"type": kind, "depots": hf::search(&q, None)?.0.iter().map(|r| json!({"depot": r.id, "telechargements": r.downloads, "aime": r.likes, "compte_exige": r.gated})).collect::<Vec<_>>()}))
    })
}

fn install_model(c: &Cx, a: &Value) -> Result<Plan, Fail> {
    let (d, h, b, w) = (c.door.clone(), c.hw()?, budget(c)?, u(a, "attendre", WAIT));
    let st = d.0.studio.clone();
    let big = |n: u64| format!("{} Go", gb(n).to_string().replace('.', ","));
    let (id, depot, want) = (s(a, "id"), s(a, "depot"), s(a, "fichier"));
    let item = if !depot.is_empty() {
        let r = repo(depot)?;
        if s(a, "type") == "media" {
            let v = hub::look(&r)?;
            let m = v.into_iter().filter_map(|o| o.model.ok().map(|m| (o.size, m))).find(|o| o.1.id == want).ok_or("Ce fichier n'est pas dans ceux que donne fichiers_huggingface.")?;
            if st.has(&m.1.id).is_some() {
                return Err("Ce modèle est déjà installé.".into());
            }
            return task(c, format!("Installer {} ({}) depuis huggingface.co/{r}", brief(&m.1.name, 80), big(m.0)), &format!("media {}", m.1.id), w, move || {
                hub::install(&st, &m.1, h);
                Ok(())
            });
        }
        let v = hf::files(&r)?;
        let q = v.iter().find(|q| q.name == want && !q.files.is_empty()).ok_or("Ce fichier n'est pas dans ceux que donne fichiers_huggingface.")?;
        Item::hub(&r, q)
    } else if let Some(m) = media::asset(id) {
        if st.has(m.id).is_some() {
            return Err("Ce modèle est déjà installé.".into());
        }
        return task(c, format!("Installer {} ({})", m.name, big(m.size())), &m.key(), w, move || {
            media::install(&st, m, h);
            Ok(())
        });
    } else {
        let m = ai::catalog().iter().find(|m| m.id == id && m.tool == Tool::Ollama).ok_or("Donne un « id » de catalogue_modeles, ou un « depot » et un « fichier ».")?;
        Item::library(m.name, m.id, m.size)
    };
    let i = match s(a, "logiciel") {
        "ollama" => install::OLLAMA,
        "lmstudio" => install::LMSTUDIO,
        _ => install::CSTUDIO,
    };
    let l = lock(&d.0.local).clone();
    if !install::present(l.as_ref())[i] {
        return Err(format!("{} n'est pas installé.", install::NAMES[i]).into());
    }
    if i == install::OLLAMA && item.ollama.is_none() {
        return Err("Ollama ne sait pas prendre ce modèle. Choisis cstudio.".into());
    }
    if install::already(&item, &st, l.as_ref())[i] {
        return Err(format!("Ce modèle est déjà dans {}.", install::NAMES[i]).into());
    }
    let mut to = [false; 3];
    to[i] = true;
    let from = if depot.is_empty() { String::new() } else { format!(", depuis huggingface.co/{depot}") };
    let say = format!("Installer {} ({}) dans {}{from}", brief(&item.name, 80), big((f64::from(item.size) * 1e9) as u64), install::NAMES[i]);
    let key = item.key();
    task(c, say, &key, w, move || {
        let (local, ctx) = (d.0.local.clone(), st.0.ctx.clone());
        install::start(&st, &item, to, b, h, move || {
            *lock(&local) = Some(ai::scan());
            ctx.request_repaint();
        });
        Ok(())
    })
}

fn erase(c: &Cx, a: &Value) -> Result<Plan, Fail> {
    let (id, st) = (s(a, "id"), c.door.0.studio.clone());
    if let Some(o) = voice::list().into_iter().find(|o| o.id == id) {
        return act(format!("Supprimer la voix personnelle « {} »", brief(&o.name, 60)), move || voice::remove(&o).map(|()| json!({"fait": true})));
    }
    // Un calcul en cours tient peut-être ce modèle ouvert.
    let busy = move |s: &Studio| s.jobs().iter().any(|j| j.state == Doing::Run && ["creer", "installer"].contains(&right_of(&j.key)));
    if busy(&st) {
        return Err("Une création ou une installation est en cours. Attends sa fin avant de supprimer un modèle.".into());
    }
    const LATE: &str = "Une création vient de commencer : rien n'a été supprimé.";
    let found: Option<Found> = lock(&st.0.models).iter().find(|m| m.id == id).cloned();
    if let Some(m) = found {
        return act(format!("Supprimer le modèle {} ({} Go) du disque", brief(&m.id, 100), gb(m.size)), move || {
            if busy(&st) { Err(LATE.into()) } else { st.delete(&m).map(|()| json!({"fait": true})) }
        });
    }
    let m = media::asset(id).filter(|m| st.has(m.id).is_some()).ok_or("Aucun modèle installé n'a cet identifiant.")?;
    act(format!("Supprimer le modèle {} ({} Go) du disque", m.name, gb(m.size())), move || {
        if busy(&st) { Err(LATE.into()) } else { media::remove(&st, m.id).map(|()| json!({"fait": true})) }
    })
}

// ---------------------------------------------------------------- réglages

/// Un nombre sans les décimales que son passage en binaire lui ajoute.
fn tidy(v: &Value) -> Value {
    if v.is_f64() { v.as_f64().map_or(Value::Null, |x| ((x * 1000.0).round() / 1000.0).into()) } else { v.clone() }
}

fn change(c: &Cx, a: &Value) -> Result<Plan, Fail> {
    if !s(a, "modele").is_empty() {
        model(c, s(a, "modele"))?;
    }
    if !s(a, "modele_image").is_empty() {
        asset(c, Kind::Image, s(a, "modele_image"))?;
    }
    let st = c.door.0.studio.clone();
    if !s(a, "voix").is_empty() && !voice::choices(&st).iter().any(|v| v.0 == s(a, "voix")) {
        return Err("Voix inconnue : l'action voix donne les identifiants.".into());
    }
    let new: Vec<_> = SET.iter().filter(|x| !a[x.0].is_null()).map(|x| (x, a[x.0].clone())).collect();
    if new.is_empty() {
        return Err("Aucun réglage à changer.".into());
    }
    let word = |v: &Value| match v {
        Value::Bool(b) => if *b { "oui" } else { "non" }.to_owned(),
        Value::String(t) => format!("« {} »", brief(t, 200)),
        v => v.to_string().replace('.', ","),
    };
    let say = format!("Changer les réglages de CStudio : {}", new.iter().map(|(x, v)| format!("{} {}", x.2, word(v))).collect::<Vec<_>>().join(", "));
    act(say, move || {
        let mut bad = None;
        st.change(|s| match merge(s, &new) {
            Ok(n) => *s = n,
            Err(e) => bad = Some(e),
        });
        let v = json!(st.settings());
        bad.map_or_else(|| Ok(new.iter().map(|(x, _)| (x.0.to_owned(), tidy(&v[x.1]))).collect::<serde_json::Map<_, _>>().into()), Err)
    })
}
fn merge(s: &Settings, new: &[(&(&str, &str, &str), Value)]) -> Result<Settings, String> {
    let mut v = json!(s);
    for (x, n) in new {
        v[x.1] = n.clone();
    }
    serde_json::from_value(v).map_err(|e| format!("Réglage refusé : {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_shown_exist_and_paths_stay_out() {
        let v = json!(Settings::default());
        let t = (find("changer_reglages").unwrap().takes)();
        for x in SET {
            assert!(!v[x.1].is_null() && t["properties"][x.0].is_object(), "{}", x.0);
        }
        assert_eq!(t["properties"].as_object().unwrap().len(), SET.len());
        assert!(!SET.iter().any(|x| ["models", "disks", "second", "port", "others", "out_images", "out_videos", "out_sounds"].contains(&x.1)));
        let named = |n: &str| SET.iter().find(|x| x.1 == n).unwrap();
        let n = merge(&Settings::default(), &[(named("temperature"), json!(0.2)), (named("precision"), json!(0.0)), (named("at_once"), json!(2))]).unwrap();
        assert!(n.temperature == 0.2 && n.tolerance == 0.0 && n.at_once == 2 && n.top_k == Settings::default().top_k);
        assert_eq!(tidy(&json!(0.1f32)), json!(0.1));
    }

    #[test]
    fn network_paths_are_refused_before_being_touched() {
        for bad in ["", "a.txt", "..\\a", "\\\\pc\\part\\a", "//pc/part/a", "\\\\?\\UNC\\pc\\a", "\\\\.\\pipe\\x", "http://x/a"] {
            assert!(local_path(bad).is_err(), "{bad}");
        }
        #[cfg(windows)]
        assert!(local_path("/pc/a").is_err() && local_path("C:a").is_err() && local_path("C:\\a b\\c.txt").is_ok());
        #[cfg(not(windows))]
        assert!(local_path("/Users/a/c.txt").is_ok());
    }

    #[test]
    fn private_results_stay_with_their_key() {
        assert!(hidden("ecoute", "", "k1") && hidden("paroles", "k2", "k1"));
        assert!(!hidden("ecoute", "k1", "k1") && !hidden("image", "", "k1"));
        let by = std::thread::spawn(|| crate::studio::on_behalf("k1", crate::studio::author)).join().unwrap();
        assert!(by == "k1" && crate::studio::author().is_empty());
    }

    #[test]
    fn each_job_asks_for_its_own_right() {
        assert_eq!(["image", "paroles", "connexion", "desinstallation", "texte qwen3:4b", "media x", "logiciel Ollama", "moteur"].map(right_of), ["creer", "creer", "ouvrir", "desinstaller", "installer", "installer", "installer", "installer"]);
        assert!(program("logiciel Ollama").is_some() && program("logiciel x").is_none() && program("image").is_none());
    }
}
