//! Chansons avec paroles : écrire les paroles, les faire chanter, et garder dans chaque fichier de quoi la refaire.

use super::media::{self, asset, play, stamp};
use super::*;
use cstudio::sing::{self, Event, Options, Sheet};
use std::io::{Seek, SeekFrom};

/// La chanson calculée par notre moteur, et celle qui passe par audio.cpp.
pub const MODEL: &str = "chansons";
pub const YUE: &str = "yue2";
/// Ce qui met la voix de quelqu'un à la place de celle d'une chanson.
pub const SWAP: &str = "voix-chantee";
/// La durée la plus longue que le modèle peut choisir seul.
const FREE: u32 = 240;
const TAG: &[u8; 4] = b"csch";

/// Nom affiché, puis ce que le modèle reçoit : il a appris les styles en anglais.
pub const STYLES: [(&str, &str); 16] = [
    ("Pop", "pop, catchy melody, polished production"),
    ("Rap", "hip-hop, rap, punchy drums, deep 808 bass"),
    ("R&B", "contemporary R&B, smooth vocals, warm chords, slow groove"),
    ("K-pop", "K-pop, bright synths, energetic dance beat, layered hooks"),
    ("Afrobeats", "afrobeats, log drums, syncopated percussion, joyful groove"),
    ("Coupé-décalé", "coupé-décalé, fast ivorian dance percussion, bright guitars, festive"),
    ("Zouk", "zouk love, caribbean groove, soft synths, romantic"),
    ("Reggae", "reggae, offbeat guitar, deep bass, relaxed"),
    ("Rock", "rock, electric guitars, live drums, powerful chorus"),
    ("Électro", "electronic dance music, big synth lead, four-on-the-floor kick"),
    ("Chanson", "french chanson, acoustic guitar, accordion, intimate vocal"),
    ("Soul", "soul, brass section, hammond organ, expressive vocal"),
    ("Gospel", "gospel, choir, piano, hand claps, uplifting"),
    ("Jazz", "jazz, upright bass, brushed drums, piano, smoky vocal"),
    ("Folk", "folk, fingerpicked acoustic guitar, warm harmonies"),
    ("Drill", "drill, sliding 808s, dark piano, fast hi-hats, aggressive flow"),
];

/// Code de la langue et son nom. Vide : au choix du modèle.
pub const LANGUAGES: [(&str, &str); 14] = [
    ("fr", "Français"), ("en", "Anglais"), ("es", "Espagnol"), ("pt", "Portugais"), ("it", "Italien"), ("de", "Allemand"), ("ar", "Arabe"),
    ("ko", "Coréen"), ("ja", "Japonais"), ("zh", "Chinois"), ("ru", "Russe"), ("tr", "Turc"), ("hi", "Hindi"), ("sw", "Swahili"),
];

#[derive(Clone, PartialEq, Default)]
pub enum Singer {
    #[default]
    Any,
    Woman,
    Man,
    Duet,
    Own(voice::Own),
}
impl Singer {
    fn code(&self) -> &str {
        match self {
            Singer::Any => "",
            Singer::Woman => "femme",
            Singer::Man => "homme",
            Singer::Duet => "duo",
            Singer::Own(v) => &v.id,
        }
    }
    pub fn name(&self) -> &str {
        match self {
            Singer::Any => "Au choix du modèle",
            Singer::Woman => "Une femme",
            Singer::Man => "Un homme",
            Singer::Duet => "Un duo",
            Singer::Own(v) => &v.name,
        }
    }
    /// Une voix personnelle supprimée depuis laisse le choix au modèle.
    pub fn read(code: &str, mine: &[voice::Own]) -> Singer {
        match code {
            "femme" => Singer::Woman,
            "homme" => Singer::Man,
            "duo" => Singer::Duet,
            id => mine.iter().find(|v| v.id == id).map_or(Singer::Any, |v| Singer::Own(v.clone())),
        }
    }
}

pub struct Order {
    pub model: String,
    pub title: String,
    pub sheet: Sheet,
    pub singer: Singer,
    pub seed: u64,
    /// Le modèle détaille le style avant de composer.
    pub enrich: bool,
}

/// Une chanson déjà créée.
#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    pub path: PathBuf,
    pub title: String,
    pub model: String,
    pub sheet: Sheet,
    /// Le style tel qu'il a été demandé, avant que le modèle le détaille.
    pub asked: String,
    /// Qui chante, tel que [`Singer::read`] le relit, et son nom.
    pub singer: String,
    pub voice: String,
    pub seed: u64,
}

pub fn can(s: &Studio) -> Option<&'static str> {
    [MODEL, YUE].into_iter().find(|m| s.has(m).is_some())
}

/// Les rubriques que les modèles connaissent, et les noms sous lesquels on les écrit en français.
const PARTS: [(&str, &str); 11] = [
    ("couplet", "Verse"), ("refrain", "Chorus"), ("pré-refrain", "Pre-Chorus"), ("pre-refrain", "Pre-Chorus"), ("pont", "Bridge"), ("fin", "Outro"),
    ("introduction", "Intro"), ("instrumental", "Instrumental"), ("solo", "Solo"), ("final", "Outro"), ("intro", "Intro"),
];

/// Met les paroles dans la forme apprise par les modèles : chaque partie annoncée entre crochets. Sans annonce, les
/// blocs séparés par une ligne vide sont des couplets, et celui qui revient est le refrain.
pub fn shape(text: &str) -> String {
    let named = |l: &str| -> Option<String> {
        let l = l.trim();
        let inner = l.strip_prefix('[').and_then(|l| l.strip_suffix(']')).or_else(|| l.strip_prefix('(').and_then(|l| l.strip_suffix(')'))).or_else(|| l.strip_suffix(':'))?.trim();
        let low = inner.to_lowercase();
        let hit = PARTS.iter().filter(|(fr, _)| low.strip_prefix(fr).is_some_and(|r| r.chars().next().is_none_or(|c| !c.is_alphabetic()))).max_by_key(|p| p.0.len());
        match hit {
            Some((fr, en)) => Some(format!("[{en}{}]", &inner[inner.char_indices().nth(fr.chars().count()).map_or(inner.len(), |c| c.0)..])),
            None => l.starts_with('[').then(|| format!("[{inner}]")),
        }
    };
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    if lines.iter().any(|l| named(l).is_some()) {
        let v: Vec<String> = lines.iter().map(|l| named(l).unwrap_or_else(|| (*l).to_owned())).collect();
        return v.join("\n").trim().to_owned();
    }
    let blocks: Vec<String> = lines.split(|l| l.is_empty()).filter(|b| !b.is_empty()).map(|b| b.join("\n")).collect();
    let v: Vec<String> = blocks.iter().map(|b| format!("[{}]\n{b}", if blocks.iter().filter(|x| *x == b).count() > 1 { "Chorus" } else { "Verse" })).collect();
    v.join("\n\n")
}

/// Le premier vers, faute de titre.
fn first_line(lyrics: &str) -> String {
    let line = lyrics.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('[')).unwrap_or("Sans titre");
    let mut s: String = line.chars().take(48).collect();
    // Un long vers s'arrête à la fin d'un mot.
    if s.len() < line.len() && let Some(i) = s.rfind(' ') {
        s.truncate(i);
    }
    s.trim_end_matches([',', ' ']).to_owned()
}

fn files(at: &Path) -> Option<sing::Files> {
    let f = |i: usize| asset(MODEL).map(|a| at.join(a.files[i].0));
    Some(sing::Files { plan: f(0)?, text: f(1)?, dit: f(2)?, decoder: f(3)? })
}

// ---------------------------------------------------------------- paroles

/// Paroles en cours d'écriture, lues par la page.
pub type Draft = Arc<Mutex<String>>;

/// Écrit des paroles sur une idée. Le modèle de discussion s'en charge s'il y en a un, sinon celui des chansons.
pub fn words(s: &Studio, idea: String, style: String, language: String, secs: u32, chat: Option<String>, to: Draft) {
    s.start("paroles", "Paroles", move |t| {
        t.note("Chargement du modèle");
        lock(&to).clear();
        let show = |text: &str| {
            *lock(&to) = text.to_owned();
            t.studio.0.ctx.request_repaint();
        };
        let text = match chat {
            Some(model) => ask(t, &model, &idea, &style, &language, secs, &show)?,
            None => {
                let at = t.studio.has(MODEL).ok_or("Installe un modèle de discussion pour écrire des paroles.")?;
                t.studio.free_memory();
                let want = Sheet { language, secs, ..Sheet::default() };
                let o = Options { seed: stamp() as u64, steps: 8, threads: cstudio::os::physical_cores(), enrich: true, longest: FREE };
                let idea = if style.is_empty() { idea } else { format!("{idea}\n{style}") };
                sing::write(&files(&at).ok_or("Modèle inconnu.")?, &idea, &want, &o, &mut |e| {
                    if let Event::Words(w) = e {
                        show(w);
                        t.edit(|j| j.note = "Écriture".into());
                    }
                    !t.stopped()
                })?
                .lyrics
            }
        };
        show(&text);
        Ok(String::new())
    });
}

/// Environ quatre secondes par vers, refrains compris.
fn request(model: &str, idea: &str, style: &str, language: &str, secs: u32) -> Value {
    let lines = if secs == 0 { 24 } else { (secs / 4).clamp(4, 80) };
    let tongue = LANGUAGES.iter().find(|l| l.0 == language).map_or("la langue de l'idée", |l| l.1);
    let guide = format!(
        "Tu es parolier. Écris les paroles d'une chanson, en {tongue}, d'environ {lines} vers. Des vers courts, faciles à chanter, qui riment, avec des images concrètes et une histoire qui avance. \
         Le refrain est simple et se retient. Annonce chaque partie sur sa propre ligne, exactement ainsi : [Verse 1], [Chorus], [Verse 2], [Bridge], [Outro]. \
         Réponds seulement avec les paroles : ni titre, ni commentaire, ni accords."
    );
    let user = if style.is_empty() { format!("Idée : {idea}") } else { format!("Idée : {idea}\nStyle : {style}") };
    json!({
        "model": model, "stream": true, "temperature": 0.9, "top_p": 0.95, "max_tokens": 1500, "chat_template_kwargs": {"enable_thinking": false},
        "messages": [{"role": "system", "content": guide}, {"role": "user", "content": user}],
    })
}

/// Retire ce que certains modèles ajoutent malgré la consigne.
fn only_words(t: &str) -> String {
    let t = t.rsplit_once("</think>").map_or(t, |t| t.1);
    t.lines().filter(|l| !l.trim_start().starts_with("```")).map(|l| l.replace("**", "")).collect::<Vec<_>>().join("\n").trim().to_owned()
}

fn ask(t: &Ticket, model: &str, idea: &str, style: &str, language: &str, secs: u32, show: &dyn Fn(&str)) -> Result<String, String> {
    let port = t.studio.ensure()?;
    call(port, "POST", "/cstudio/charger", Some(&json!({"model": model, "images": false})), Duration::from_secs(600))?;
    if t.stopped() {
        return Err(win::STOPPED.into());
    }
    t.note("Écriture");
    let (code, mut r) = send(port, "POST", "/v1/chat/completions", Some(&request(model, idea, style, language, secs)), Duration::from_secs(1800))?;
    if code >= 400 {
        let mut b = String::new();
        let _ = r.by_ref().take(1 << 20).read_to_string(&mut b);
        return Err(serde_json::from_str(&b).ok().and_then(|v| message(&v)).unwrap_or(format!("Erreur {code} du moteur local.")));
    }
    let mut text = String::new();
    for l in r.lines() {
        if t.stopped() {
            let _ = call(port, "POST", "/cstudio/arreter", Some(&json!({})), Duration::from_secs(5));
            return Err(win::STOPPED.into());
        }
        let l = l.map_err(|e| format!("L'écriture s'est interrompue : {e}"))?;
        let Some(v) = l.strip_prefix("data:").and_then(|d| serde_json::from_str::<Value>(d.trim()).ok()) else { continue };
        if let Some(m) = message(&v) {
            return Err(m);
        }
        if let Some(x) = v["choices"][0]["delta"]["content"].as_str() {
            text += x;
            show(&only_words(&text));
        }
    }
    let text = only_words(&text);
    if text.is_empty() { Err("Le modèle n'a rien écrit. Précise ton idée ou choisis un autre modèle.".into()) } else { Ok(text) }
}

// ---------------------------------------------------------------- chant

/// La hauteur habituelle d'une voix, en hertz : le chœur des passages voisés.
fn pitch(x: &[f32], rate: usize) -> Option<f32> {
    let (n, low, high) = (rate / 20, rate / 400, rate / 70);
    let mut all: Vec<f32> = x
        .chunks(rate / 10)
        .filter(|w| w.len() >= n + high)
        .filter_map(|w| {
            let at = |lag: usize| -> f32 {
                let (a, b) = (&w[..n], &w[lag..lag + n]);
                let dot = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f32>();
                dot(a, b) / (dot(a, a) * dot(b, b)).sqrt().max(1e-6)
            };
            let v: Vec<f32> = (low..high).map(at).collect();
            let top = v.iter().copied().fold(0.0, f32::max);
            // Le premier sommet presque aussi haut que le meilleur : les suivants sont ses multiples.
            let i = (1..v.len() - 1).find(|&i| v[i] > 0.9 * top && v[i] >= v[i - 1] && v[i] >= v[i + 1])?;
            (top > 0.6).then(|| rate as f32 / (i + low) as f32)
        })
        .collect();
    all.sort_by(f32::total_cmp);
    all.get(all.len() / 2).copied()
}

/// Le style complet envoyé au modèle.
fn style(asked: &str, singer: &str) -> String {
    [asked.trim(), singer].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(", ")
}

/// Temps restant, à partir de la part du travail déjà faite.
fn left(since: Instant, done: f32) -> String {
    let l = since.elapsed().as_secs_f32() * (1.0 - done) / done.max(1e-3);
    if done < 0.03 || l < 10.0 { String::new() } else if l > 90.0 { format!(", encore {:.0} min", l / 60.0) } else { format!(", encore {l:.0} s") }
}

/// Compose et chante. Le résultat va dans le dossier des musiques.
pub fn make(s: &Studio, o: Order) {
    s.start("chanson", "Chanson", move |t| {
        let at = t.studio.has(&o.model).ok_or("Installe d'abord un modèle de chansons.")?;
        let dir = t.studio.out(media::Kind::Song);
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let out = dir.join(format!("chanson-{}.wav", stamp()));
        let since = Instant::now();
        t.note("Chargement du modèle");
        t.studio.free_memory();
        let own = match &o.singer {
            Singer::Own(v) => Some(Target::open(t, v)?),
            _ => None,
        };
        let singer = match &o.singer {
            Singer::Any => "",
            Singer::Woman => "female lead vocal",
            Singer::Man => "male lead vocal",
            Singer::Duet => "duet, male and female lead vocals",
            // Une voix proche de la sienne au départ demande moins de changements ensuite.
            Singer::Own(_) if own.as_ref().is_some_and(|v| v.hertz < 165.0) => "male lead vocal",
            Singer::Own(_) => "female lead vocal",
        };
        let mut want = o.sheet.clone();
        want.lyrics = if want.lyrics.trim().is_empty() { sing::SILENT.into() } else { shape(&want.lyrics) };
        want.style = style(&o.sheet.style, singer);
        let mut track = Track {
            path: out.clone(),
            title: if o.title.trim().is_empty() { first_line(&want.lyrics) } else { o.title.trim().to_owned() },
            model: o.model.clone(),
            sheet: want.clone(),
            asked: o.sheet.style.clone(),
            singer: o.singer.code().into(),
            voice: if o.singer == Singer::Any { String::new() } else { o.singer.name().into() },
            seed: o.seed,
        };
        let mut sound = if o.model == YUE {
            yue(t, &at, &want, o.seed)?
        } else {
            let opt = Options { seed: o.seed, steps: asset(MODEL).map_or(8, |a| a.steps as usize), threads: cstudio::os::physical_cores(), enrich: o.enrich, longest: FREE };
            let mut first = None;
            // Parts mesurées du travail : composer, rendre, finir le son.
            let part = |i: usize, n: usize, from: f32, to: f32| from + (to - from) * i as f32 / n.max(1) as f32;
            let song = sing::sing(&files(&at).ok_or("Modèle inconnu.")?, &want, &opt, &mut |e| {
                let (note, done) = match e {
                    Event::Sheet(_) => ("Composition", 0.0),
                    Event::Notes(i, n) => ("Composition", part(i, n, 0.0, 0.15)),
                    Event::Step(i, n) => ("Interprétation", part(i, n, 0.15, 0.8)),
                    Event::Sound(i, n) => ("Finition du son", part(i, n, 0.8, 1.0)),
                    _ => return !t.stopped(),
                };
                let t0 = *first.get_or_insert_with(Instant::now);
                let note = format!("{note}{}", left(t0, done));
                t.edit(|j| (j.note, j.done, j.total) = (note, (done * 100.0) as u64, 100));
                t.studio.0.ctx.request_repaint();
                !t.stopped()
            })?;
            track.sheet = song.sheet;
            song.sound
        };
        track.sheet.secs = (sound.len() / 2 / sing::RATE) as u32;
        if let Some(v) = own {
            // La chanson d'origine est gardée : la conversion est longue, et peut échouer.
            let first = Track { path: dir.join(format!("chanson-{}.wav", stamp())), voice: "voix d'origine".into(), singer: String::new(), ..track.clone() };
            save(&sound, &first).map_err(|e| e.to_string())?;
            sound = v.sing(t, &sound)?;
        }
        save(&sound, &track).map_err(|e| e.to_string())?;
        play(&out);
        Ok(format!("{}\n{:.0} s", out.display(), since.elapsed().as_secs_f32()))
    });
}

/// Refait une chanson avec la voix de quelqu'un, dans un nouveau fichier.
pub fn swap(s: &Studio, k: Track, v: voice::Own) {
    s.start("chanson", "Changement de voix", move |t| {
        let since = Instant::now();
        t.note("Chargement du modèle");
        t.studio.free_memory();
        let to = Target::open(t, &v)?;
        let old = stereo(&std::fs::read(&k.path).map_err(|e| format!("La chanson ne se lit plus : {e}"))?).ok_or("Ce fichier n'est pas une chanson de CStudio.")?;
        let new = to.sing(t, &old)?;
        let path = t.studio.out(media::Kind::Song).join(format!("chanson-{}.wav", stamp()));
        save(&new, &Track { path: path.clone(), singer: v.id.clone(), voice: v.name.clone(), ..k }).map_err(|e| e.to_string())?;
        play(&path);
        Ok(format!("{}\n{:.0} s", path.display(), since.elapsed().as_secs_f32()))
    });
}

/// La voix à imiter, et de quoi le faire.
struct Target {
    exe: PathBuf,
    /// Séparation, puis conversion.
    models: Vec<String>,
    sound: Vec<f32>,
    hertz: f32,
}
/// Fréquences attendues par les deux modèles.
const SPLIT: u32 = 44_100;
const VOICE: u32 = 24_000;

impl Target {
    fn open(t: &Ticket, v: &voice::Own) -> Result<Target, String> {
        const MISSING: &str = "Installe d'abord « Ma voix chante » pour utiliser ta voix.";
        let at = t.studio.has(SWAP).ok_or(MISSING)?;
        let exe = engines::ready(t, "chant", "audiocpp_cli.exe")?.ok_or(MISSING)?;
        let mut sound = voice::decode(&v.sample(), VOICE, voice::LONGEST)?;
        let hertz = pitch(&sound, VOICE as usize).ok_or("Aucune voix ne s'entend dans cet enregistrement. Refais-le plus près du micro.")?;
        // Le temps de calcul suit la durée de l'exemple ; huit secondes suffisent à reconnaître une voix.
        sound.truncate(VOICE as usize * 8);
        Ok(Target { exe, models: asset(SWAP).ok_or("Modèle inconnu.")?.args(&at), sound, hertz })
    }

    /// Sépare la voix de la musique, la remplace, puis remet les deux ensemble.
    fn sing(&self, t: &Ticket, song: &[i16]) -> Result<Vec<i16>, String> {
        let work = base().join(format!("chant-{}", stamp()));
        std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
        let r = self.steps(t, song, &work);
        for f in ["chanson.wav", "vocals.wav", "drums.wav", "bass.wav", "other.wav", "chant.wav", "voix.wav", "nouvelle.wav"] {
            let _ = std::fs::remove_file(work.join(f));
        }
        let _ = std::fs::remove_dir(&work);
        r
    }

    fn steps(&self, t: &Ticket, song: &[i16], work: &Path) -> Result<Vec<i16>, String> {
        let full = sing::RATE as u32;
        let put = |name: &str, x: &[f32], rate: u32, channels: u16| std::fs::write(work.join(name), voice::wav_of(&voice::pcm(x), rate, channels, None)).map_err(|e| e.to_string());
        t.note("Préparation du son");
        let [l, r] = [0, 1].map(|c| voice::resample(&song.iter().skip(c).step_by(2).map(|v| f32::from(*v) / 32768.0).collect::<Vec<_>>(), full, SPLIT));
        put("chanson.wav", &l.iter().zip(&r).flat_map(|(l, r)| [*l, *r]).collect::<Vec<_>>(), SPLIT, 2)?;
        self.run(t, work, "Séparation de la voix et de la musique", &["--task", "sep", "--family", "htdemucs", "--model", &self.models[0], "--audio", "chanson.wav", "--out-dir", "."])?;
        let (rate, sung) = samples(&std::fs::read(work.join("vocals.wav")).map_err(|_| "La séparation n'a rien rendu.")?).ok_or("Le son séparé est illisible.")?;
        let sung = [0, 1].map(|c| voice::resample(&sung.iter().skip(c).step_by(2).copied().collect::<Vec<_>>(), rate, full));
        let mono: Vec<f32> = sung[0].iter().zip(&sung[1]).map(|(l, r)| (l + r) / 2.0).collect();
        let voiced = voice::resample(&mono, full, VOICE);
        let from = pitch(&voiced, VOICE as usize).ok_or("Aucune voix ne s'entend dans cette chanson.")?;
        put("chant.wav", &voiced, VOICE, 1)?;
        put("voix.wav", &self.sound, VOICE, 1)?;
        let shift = format!("pitch_shift={}", octaves(from, self.hertz) * 12);
        let steps = format!("num_steps={}", asset(SWAP).map_or(8, |a| a.steps));
        self.run(t, work, "Ta voix chante", &[
            "--task", "svc", "--family", "soulx_singer", "--model", &self.models[1], "--audio", "chant.wav", "--voice-ref", "voix.wav", "--request-option", &steps, "--request-option", "guidance_scale=0", "--request-option", &shift,
            "--request-option", "seed=2026", "--out", "nouvelle.wav",
        ])?;
        let (rate, new) = samples(&std::fs::read(work.join("nouvelle.wav")).map_err(|_| "La conversion n'a rien rendu.")?).ok_or("Le son converti est illisible.")?;
        Ok(mix(song, &sung, &voice::resample(&new, rate, full)))
    }

    fn run(&self, t: &Ticket, work: &Path, what: &str, args: &[&str]) -> Result<(), String> {
        let mut c = win::hidden(&self.exe);
        c.current_dir(work).args(args).args(["--backend", backend(), "--threads", &cstudio::os::physical_cores().to_string(), "--log"]);
        timed(t, what, c)
    }
}

/// Octaves à ajouter pour chanter dans sa propre hauteur : tout autre écart serait faux avec la musique. On chante
/// d'habitude un peu plus haut qu'on ne parle.
fn octaves(from: f32, spoken: f32) -> i32 {
    (spoken * 1.3 / from).log2().round() as i32
}

/// Remet la nouvelle voix, au volume de l'ancienne, sur la musique seule.
fn mix(song: &[i16], old: &[Vec<f32>; 2], new: &[f32]) -> Vec<i16> {
    let force = |x: &[f32]| (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt();
    let gain = (force(&old[0]).powi(2) + force(&old[1]).powi(2)).max(1e-9).sqrt() / std::f32::consts::SQRT_2 / force(new).max(1e-6);
    let at = |x: &[f32], i: usize| x.get(i).copied().unwrap_or(0.0);
    let out: Vec<f32> = song.iter().enumerate().map(|(i, v)| f32::from(*v) / 32768.0 - at(&old[i % 2], i / 2) + gain.min(8.0) * at(new, i / 2)).collect();
    let top = out.iter().fold(0f32, |m, v| m.max(v.abs()));
    voice::pcm(&out.iter().map(|v| v * (0.98 / top.max(0.98))).collect::<Vec<_>>())
}

fn backend() -> &'static str {
    match engines::find("chant").map(|f| f.1) {
        Some("metal") => "metal",
        Some("vulkan") => "vulkan",
        _ => "cpu",
    }
}

/// Lance un programme qui ne dit pas où il en est : on montre le temps écoulé.
fn timed(t: &Ticket, what: &str, c: std::process::Command) -> Result<(), String> {
    let since = Instant::now();
    let mut shown = u64::MAX;
    media::follow(c, &mut |_| {
        let now = since.elapsed().as_secs();
        if now != shown {
            shown = now;
            t.edit(|j| (j.note, j.done, j.total) = (format!("{what}, {}:{:02}", now / 60, now % 60), 0, 0));
            t.studio.0.ctx.request_repaint();
        }
        !t.stopped()
    })
}

/// YuE2, avec audio.cpp : plus lent sans carte graphique, et réservé à un usage non commercial.
fn yue(t: &Ticket, at: &Path, want: &Sheet, seed: u64) -> Result<Vec<i16>, String> {
    let exe = engines::ready(t, "chant", "audiocpp_cli.exe")?.ok_or("Le moteur de YuE2 manque : supprime puis réinstalle ce modèle.")?;
    let secs = if want.secs == 0 { 60 } else { want.secs };
    let work = base().join(format!("chant-{}", stamp()));
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let run = || -> Result<Vec<i16>, String> {
        let ask = work.join("demande.json");
        let tongue = LANGUAGES.iter().find(|l| l.0 == want.language).map_or("", |l| l.0);
        let style = style(match tongue { "fr" => "French", "en" => "English", "es" => "Spanish", "ko" => "Korean", "ja" => "Japanese", "zh" => "Chinese", _ => "" }, &want.style);
        let one = json!({"id": "chanson", "lyrics": want.lyrics, "seed": seed as u32 >> 1, "options": {"style": style, "cot": "off", "semantic_max_tokens": (secs * 25).to_string()}});
        std::fs::write(&ask, json!({"requests": [one]}).to_string()).map_err(|e| e.to_string())?;
        let mut c = win::hidden(&exe);
        c.current_dir(&work).args(["--task", "gen", "--family", "yue2", "--model"]).arg(at.join("yue2")).args(["--session-option", "yue2.model_gguf=yue2-3b-q4_0.gguf"]);
        c.args(["--backend", backend(), "--threads", &cstudio::os::physical_cores().to_string(), "--request-sequence", "demande.json", "--out-dir", ".", "--log"]);
        timed(t, "Interprétation", c)?;
        let x = std::fs::read(work.join("chanson.wav")).map_err(|_| "Le moteur n'a rendu aucun son.")?;
        stereo(&x).ok_or_else(|| "Le son rendu par le moteur est illisible.".into())
    };
    let r = run();
    for f in ["demande.json", "chanson.wav"] {
        let _ = std::fs::remove_file(work.join(f));
    }
    let _ = std::fs::remove_dir(&work);
    r
}

/// Les échantillons d'un WAV 16 bits, deux canaux, à 48 kHz.
fn stereo(b: &[u8]) -> Option<Vec<i16>> {
    let (f, x) = parts(b)?;
    (f[..8] == [1, 0, 2, 0, 0x80, 0xBB, 0, 0] && f[14] == 16).then(|| x.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect())
}
/// La fréquence et les échantillons d'un WAV, en 16 bits ou en flottants, canaux entrelacés.
fn samples(b: &[u8]) -> Option<(u32, Vec<f32>)> {
    let (f, x) = parts(b)?;
    let v = match f[14] {
        16 => x.chunks_exact(2).map(|c| f32::from(i16::from_le_bytes([c[0], c[1]])) / 32768.0).collect(),
        32 if f[0] != 1 => x.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect(),
        _ => return None,
    };
    Some((u32::from_le_bytes(f[4..8].try_into().ok()?), v))
}
/// La description et le contenu d'un fichier WAV.
fn parts(b: &[u8]) -> Option<(&[u8], &[u8])> {
    let mut at = 12;
    let mut form = None;
    while let Some(h) = b.get(at..at + 8) {
        let n = u32::from_le_bytes(h[4..].try_into().ok()?) as usize;
        let body = &b[at + 8..(at + 8 + n).min(b.len())];
        match &h[..4] {
            b"fmt " if body.len() >= 16 => form = Some(body),
            b"data" => return Some((form?, body)),
            _ => {}
        }
        at += 8 + n + n % 2;
    }
    None
}

// ---------------------------------------------------------------- bibliothèque

fn save(sound: &[i16], k: &Track) -> std::io::Result<()> {
    let s = &k.sheet;
    let j = json!({
        "titre": k.title, "modele": k.model, "demande": k.asked, "chant": k.singer, "voix": k.voice, "graine": k.seed.to_string(), "style": s.style, "paroles": s.lyrics,
        "langue": s.language, "secondes": sound.len() / 2 / sing::RATE, "tempo": s.bpm, "tonalite": s.key, "mesure": s.beat,
    });
    let mut b = voice::wav_of(sound, sing::RATE as u32, 2, Some("Chanson créée par une IA avec CStudio"));
    music::attach(&mut b, TAG, j.to_string().as_bytes());
    write(&k.path, &b)
}

fn open(path: &Path) -> Option<Track> {
    let mut f = std::fs::File::open(path).ok()?;
    let size = f.metadata().ok()?.len();
    let mut h = [0; 12];
    f.read_exact(&mut h).ok()?;
    let mut at = 12;
    while &h[..4] == b"RIFF" {
        let mut c = [0; 8];
        f.seek(SeekFrom::Start(at)).ok()?;
        f.read_exact(&mut c).ok()?;
        let n = u64::from(u32::from_le_bytes(c[4..].try_into().ok()?));
        if at + 8 + n > size {
            return None;
        }
        if &c[..4] == TAG {
            let mut b = vec![0; n as usize];
            f.read_exact(&mut b).ok()?;
            let j: Value = serde_json::from_slice(&b).ok()?;
            let text = |k: &str| j[k].as_str().unwrap_or_default().to_owned();
            let num = |k: &str| j[k].as_u64().unwrap_or(0) as u32;
            let sheet = Sheet { style: text("style"), lyrics: text("paroles"), language: text("langue"), secs: num("secondes"), bpm: num("tempo"), key: text("tonalite"), beat: text("mesure") };
            return Some(Track { path: path.into(), title: text("titre"), model: text("modele"), sheet, asked: text("demande"), singer: text("chant"), voice: text("voix"), seed: text("graine").parse().unwrap_or(1) });
        }
        at += 8 + n + n % 2;
    }
    None
}

/// Les chansons du dossier des musiques, la plus récente d'abord.
pub fn list(s: &Studio) -> Vec<Track> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(s.out(media::Kind::Song))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("chanson-")) && p.extension().is_some_and(|e| e == "wav"))
        .collect();
    // La plus récemment terminée d'abord.
    v.sort_by_cached_key(|p| p.metadata().and_then(|m| m.modified()).ok());
    v.iter().rev().take(200).filter_map(|p| open(p)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lyrics_take_the_shape_models_know() {
        assert_eq!(shape("[Couplet 1]\nBonjour\n\n[Refrain]\nLa la"), "[Verse 1]\nBonjour\n\n[Chorus]\nLa la");
        assert_eq!(shape("Pré-refrain :\nOh\nPont:\nAh"), "[Pre-Chorus]\nOh\n[Bridge]\nAh");
        assert_eq!(shape("[Verse - rap]\nYo"), "[Verse - rap]\nYo");
        assert_eq!(shape("un\ndeux\n\nla la\n\ntrois\n\nla la"), "[Verse]\nun\ndeux\n\n[Chorus]\nla la\n\n[Verse]\ntrois\n\n[Chorus]\nla la");
        // « Finalement : » n'annonce rien.
        assert_eq!(shape("Finalement:\nje pars"), "[Verse]\nFinalement:\nje pars");
        assert_eq!(shape(" \n"), "");
        assert_eq!(first_line("[Verse]\n\nLe matin se lève,\nx"), "Le matin se lève");
        assert_eq!(first_line("Le soleil se lève sur la ville, et je marche vers toi"), "Le soleil se lève sur la ville, et je marche");
    }

    #[test]
    fn a_song_remembers_how_it_was_made() {
        let path = std::env::temp_dir().join(format!("chanson-{}.wav", std::process::id()));
        let sheet = Sheet { style: "French pop".into(), lyrics: "[Verse]\nÉté".into(), language: "fr".into(), secs: 2, bpm: 90, key: "C major".into(), beat: "4".into() };
        let k = Track { path: path.clone(), title: "Été".into(), model: MODEL.into(), sheet, asked: "pop".into(), singer: "perso:1".into(), voice: "Moi".into(), seed: u64::MAX };
        let sound: Vec<i16> = (0..2 * 2 * sing::RATE as i32).map(|i| (i % 700) as i16).collect();
        save(&sound, &k).unwrap();
        assert_eq!(open(&path), Some(k));
        let b = std::fs::read(&path).unwrap();
        assert_eq!(stereo(&b), Some(sound));
        for bad in [&b[..b.len() - 5], &b[..30], &b[..3]] {
            std::fs::write(&path, bad).unwrap();
            assert_eq!(open(&path), None);
        }
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn pitch_tells_a_low_voice_from_a_high_one() {
        for hz in [110.0f32, 220.0] {
            let x: Vec<f32> = (0..48_000).map(|i| (1..6).map(|k| (i as f32 * hz * k as f32 * std::f32::consts::TAU / 48_000.0).sin() / k as f32).sum::<f32>()).collect();
            let p = pitch(&x, 48_000).unwrap();
            assert!((p / hz - 1.0).abs() < 0.03, "{p}");
        }
        assert_eq!(pitch(&[0.0; 48_000], 48_000), None);
    }

    #[test]
    fn a_new_voice_stays_in_tune_and_at_level() {
        assert_eq!((octaves(200.0, 120.0), octaves(330.0, 120.0), octaves(180.0, 210.0), octaves(110.0, 200.0)), (0, -1, 1, 1));
        let song: Vec<i16> = (0..4000).map(|i| if i % 2 == 0 { 9000 } else { 5000 }).collect();
        let old = [vec![0.2; 2000], vec![0.1; 2000]];
        let v = mix(&song, &old, &vec![0.4; 1500]);
        let want = (0.2f32 * 0.2 + 0.1 * 0.1).sqrt() / std::f32::consts::SQRT_2;
        assert!((f32::from(v[0]) / 32768.0 - (9000.0 / 32768.0 - 0.2 + want)).abs() < 1e-3);
        // La musique continue après la fin de la voix.
        assert!((f32::from(v[3999]) / 32768.0 - (5000.0 / 32768.0 - 0.1)).abs() < 1e-3);
    }

    #[test]
    fn written_words_come_alone() {
        assert_eq!(only_words("<think>hum</think>\n```\n**[Verse 1]**\nOui\n```"), "[Verse 1]\nOui");
    }
}
