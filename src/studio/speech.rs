//! Parler avec un modèle : le micro s'ouvre, la fin de la phrase se détecte seule, la réponse est lue à voix haute
//! pendant qu'elle s'écrit, puis le micro se rouvre.
//!
//! Le micro est fermé quand la voix de synthèse parle : sans cela, le modèle se répondrait à lui-même.

use super::chat::Live;
use super::media::{self, Kind};
use super::reader::{How, Reader};
use super::voice::{self, Player};
use super::*;
use cstudio::script;
use cstudio::speak::RATE;
use std::process::{ChildStdin, ChildStdout, Stdio};
use std::sync::atomic::AtomicU32;

/// Consigne ajoutée à la discussion : une réponse écrite se lit mal à voix haute.
pub const GUIDE: &str = "Tu parles à voix haute avec la personne. Réponds en quelques phrases courtes et naturelles, sans liste, sans titre, sans code et sans mise en forme.";

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Step {
    #[default]
    Opening,
    Listening,
    Hearing,
    Thinking,
    Speaking,
}

#[derive(Default)]
struct Shared {
    step: Step,
    /// Ce que la personne vient de dire, à envoyer au modèle.
    heard: Option<String>,
    sent: bool,
    /// Réponse complète, une fois rangée dans la discussion.
    answer: Option<String>,
    error: Option<String>,
    /// Secondes entre la fin de la question et le premier son de la réponse.
    delay: Option<f32>,
}

/// Une conversation vocale ouverte.
pub struct Speech {
    stop: Arc<AtomicBool>,
    skip: Arc<AtomicBool>,
    level: Arc<AtomicU32>,
    shared: Arc<Mutex<Shared>>,
}

impl Speech {
    /// `ear` : le modèle de transcription ; `tongue` : la voix de synthèse.
    /// `model` se charge pendant que la personne parle : sinon la première réponse attendrait tout le chargement.
    pub fn start(s: &Studio, model: String, ear: String, tongue: String, live: Arc<Mutex<Live>>) -> Speech {
        let me = Speech { stop: Default::default(), skip: Default::default(), level: Default::default(), shared: Default::default() };
        let (s, stop, skip, level, shared) = (s.clone(), me.stop.clone(), me.skip.clone(), me.level.clone(), me.shared.clone());
        let (early, quit) = (s.clone(), me.stop.clone());
        std::thread::spawn(move || {
            // Un échec se dira à la première question, qui recharge le modèle.
            if let Ok(port) = early.ensure() {
                let _ = load(port, &model, &quit);
            }
        });
        std::thread::spawn(move || {
            if let Err(e) = converse(&s, &ear, &tongue, &live, &stop, &skip, &level, &shared) {
                lock(&shared).error = Some(e);
            }
            stop.store(true, Relaxed);
            s.0.ctx.request_repaint();
        });
        me
    }
    pub fn step(&self) -> Step {
        lock(&self.shared).step
    }
    pub fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Relaxed))
    }
    pub fn delay(&self) -> Option<f32> {
        lock(&self.shared).delay
    }
    pub fn heard(&self) -> Option<String> {
        lock(&self.shared).heard.take()
    }
    /// La question est partie : la réponse s'écrira dans `live`.
    pub fn sent(&self) {
        lock(&self.shared).sent = true;
    }
    pub fn answered(&self, text: &str) {
        lock(&self.shared).answer = Some(text.to_owned());
    }
    /// Coupe la réponse en cours et rend la parole.
    pub fn skip(&self) {
        self.skip.store(true, Relaxed);
    }
    pub fn over(&self) -> bool {
        self.stop.load(Relaxed)
    }
    pub fn error(&self) -> Option<String> {
        lock(&self.shared).error.take()
    }
}
impl Drop for Speech {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
    }
}

#[allow(clippy::too_many_arguments)]
fn converse(s: &Studio, ear: &str, tongue: &str, live: &Mutex<Live>, stop: &AtomicBool, skip: &AtomicBool, level: &AtomicU32, shared: &Mutex<Shared>) -> Result<(), String> {
    let step = |x: Step| {
        lock(shared).step = x;
        s.0.ctx.request_repaint();
    };
    let mut ear = Ear::open(s, ear, tongue)?;
    let mut tongue = Tongue::open(s, tongue)?;
    while !stop.load(Relaxed) {
        step(Step::Listening);
        let Some(sound) = phrase(stop, level)? else { break };
        let end = Instant::now();
        step(Step::Hearing);
        let text = ear.write(&sound)?;
        if text.is_empty() {
            continue; // un bruit, pas une phrase
        }
        {
            let mut g = lock(shared);
            (g.step, g.sent, g.answer, g.heard) = (Step::Thinking, false, None, Some(text));
        }
        skip.store(false, Relaxed);
        s.0.ctx.request_repaint();
        while !lock(shared).sent {
            if stop.load(Relaxed) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        let mut out = None::<Player>;
        let mut told = 0;
        loop {
            if stop.load(Relaxed) || skip.load(Relaxed) {
                break;
            }
            let whole = lock(shared).answer.clone();
            let (text, done) = whole.map_or_else(|| (lock(live).msg.text.clone(), false), |t| (t, true));
            match next(text.get(told..).unwrap_or(""), out.is_none(), done) {
                Some(n) => {
                    let say = spoken(&text[told..told + n]);
                    told += n;
                    if say.is_empty() {
                        continue;
                    }
                    tongue.say(&say, &mut |rate, pcm| {
                        if out.is_none() {
                            out = Some(Player::open(rate).ok_or("Aucune sortie son disponible.")?);
                            lock(shared).delay = Some(end.elapsed().as_secs_f32());
                            step(Step::Speaking);
                        }
                        if let Some(o) = &mut out {
                            // Par quarts de seconde : couper la parole prend effet tout de suite.
                            pcm.chunks(rate as usize / 4).for_each(|c| o.push(c.to_vec()));
                        }
                        Ok(!stop.load(Relaxed) && !skip.load(Relaxed))
                    })?;
                }
                None if done => break,
                None => std::thread::sleep(Duration::from_millis(20)),
            }
        }
        while out.as_mut().is_some_and(|o| !o.clear()) && !stop.load(Relaxed) && !skip.load(Relaxed) {
            std::thread::sleep(Duration::from_millis(30));
        }
        drop(out);
        // Une réponse coupée doit finir de s'arrêter avant la question suivante.
        while lock(shared).answer.is_none() && !stop.load(Relaxed) {
            std::thread::sleep(Duration::from_millis(30));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- écouter

/// Durée d'un bloc du micro.
const BLOCK: f32 = 0.05;

/// Repère le début et la fin d'une phrase au volume, en suivant le bruit de la pièce.
#[derive(Debug)]
struct Gate {
    noise: f32,
    voiced: usize,
    quiet: usize,
    open: bool,
}
#[derive(PartialEq, Debug)]
enum Heard {
    Nothing,
    Speech,
    End,
}
impl Gate {
    fn new() -> Gate {
        Gate { noise: 0.004, voiced: 0, quiet: 0, open: false }
    }
    fn push(&mut self, block: &[f32]) -> Heard {
        let rms = (block.iter().map(|x| x * x).sum::<f32>() / block.len().max(1) as f32).sqrt();
        let loud = rms > (self.noise * 3.0).max(0.006);
        if !loud {
            // Le bruit de fond se suit vite vers le bas, lentement vers le haut.
            self.noise = if rms < self.noise { rms * 0.5 + self.noise * 0.5 } else { rms * 0.05 + self.noise * 0.95 };
        }
        (self.voiced, self.quiet) = if loud { (self.voiced + 1, 0) } else { (0, self.quiet + 1) };
        if !self.open {
            self.open = self.voiced >= 3; // un clic ne dure pas 150 ms
            return if self.open { Heard::Speech } else { Heard::Nothing };
        }
        // 0,8 s de silence : assez pour respirer au milieu d'une phrase.
        if self.quiet as f32 * BLOCK >= 0.8 { Heard::End } else { Heard::Speech }
    }
}

/// Attend une phrase entière. `None` si l'on arrête avant.
fn phrase(stop: &AtomicBool, level: &AtomicU32) -> Result<Option<Vec<f32>>, String> {
    let (mut gate, mut kept, mut done) = (Gate::new(), Vec::<f32>::new(), false);
    let lead = (voice::RATE as f32 * 0.4) as usize;
    voice::record(stop, level, &mut |b| {
        kept.extend_from_slice(b);
        match gate.push(b) {
            // Avant la phrase, on ne garde que de quoi ne pas couper sa première syllabe.
            Heard::Nothing => {
                let n = kept.len().saturating_sub(lead);
                kept.drain(..n);
            }
            Heard::Speech => done = kept.len() as f32 > voice::RATE as f32 * voice::LONGEST,
            Heard::End => done = true,
        }
        !done
    })?;
    level.store(0, Relaxed);
    Ok(done.then_some(kept))
}

/// La dictée pour l'outil de code, dans un processus à part : une ligne JSON par évènement. Fermée avec l'entrée.
pub fn dictate(lang: &str) -> i32 {
    fn say(v: Value) {
        use std::io::Write;
        let mut o = std::io::stdout().lock();
        // Plus personne n'écoute : le micro se ferme.
        if writeln!(o, "{v}").and_then(|()| o.flush()).is_err() {
            std::process::exit(0);
        }
    }
    std::thread::spawn(|| {
        let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
        std::process::exit(0);
    });
    let run = || -> Result<(), String> {
        let s = Studio::new(eframe::egui::Context::default());
        s.refresh();
        let list = media::ASSETS.iter().filter(|a| a.kind == Kind::Listen).map(|a| a.id);
        let id = ["whisper-small", "whisper-base"].into_iter().chain(list).find(|id| s.has(id).is_some()).ok_or("Pour dicter, installe d'abord un modèle Whisper dans CStudio, onglet Voix.")?;
        let mut ear = Ear::open(&s, id, "")?;
        if lang.len() == 2 && lang.bytes().all(|c| c.is_ascii_lowercase()) {
            ear.lang = lang.into();
        }
        let level: Arc<AtomicU32> = Arc::default();
        let l = level.clone();
        std::thread::spawn(move || {
            let mut last = 0;
            loop {
                std::thread::sleep(Duration::from_millis(120));
                let n = l.load(Relaxed);
                if n != last {
                    say(json!({"niveau": f32::from_bits(n)}));
                    last = n;
                }
            }
        });
        let stop = AtomicBool::new(false);
        loop {
            say(json!({"etat": "ecoute"}));
            let Some(x) = phrase(&stop, &level)? else { return Ok(()) };
            say(json!({"etat": "transcrit"}));
            say(json!({"texte": ear.write(&x)?}));
        }
    };
    match run() {
        Ok(()) => 0,
        Err(e) => {
            say(json!({"erreur": e}));
            1
        }
    }
}

struct Ear {
    core: Core,
    lang: String,
}
enum Core {
    /// Notre moteur, chargé une fois pour toute la conversation.
    Own(Box<cstudio::ear::Ear>),
    /// whisper.cpp, pour les processeurs sans AVX2.
    Old { exe: PathBuf, args: Vec<String>, file: PathBuf },
}
impl Ear {
    fn open(s: &Studio, model: &str, tongue: &str) -> Result<Ear, String> {
        let missing = "Installe d'abord un modèle Whisper, dans l'onglet Voix.";
        let at = s.has(model).ok_or(missing)?;
        let a = media::asset(model).ok_or(missing)?;
        let core = if cstudio::ear::cpu_ok() {
            Core::Own(Box::new(cstudio::ear::Ear::open(&at.join(a.files[0].0), cstudio::os::physical_cores())?))
        } else {
            Core::Old { exe: engines::exe("ecoute", "whisper-cli.exe").ok_or(missing)?, args: a.args(&at), file: base().join("parole.wav") }
        };
        Ok(Ear { core, lang: language(tongue).into() })
    }
    fn write(&mut self, sound: &[f32]) -> Result<String, String> {
        let x = voice::resample(sound, voice::RATE, 16_000);
        // Whisper calcule toujours 30 secondes : lui dire que la phrase est courte divise son travail.
        let room = ((x.len() as f32 / 16_000.0 * 50.0) as usize + 128).next_multiple_of(64).clamp(384, 1500);
        let (exe, args, file) = match &mut self.core {
            Core::Own(ear) => {
                let o = cstudio::ear::Options { lang: self.lang.clone(), room, ..Default::default() };
                return Ok(said(&ear.hear(&x, &o, &mut |_| true)?.text()));
            }
            Core::Old { exe, args, file } => (exe, args, file),
        };
        std::fs::write(&*file, voice::wav(&voice::pcm(&x), 16_000, None)).map_err(|e| e.to_string())?;
        let r = win::hidden(&*exe)
            .args(&*args)
            .args(["-l", &self.lang, "-np", "-nt", "-ac", &room.to_string(), "-t", &cstudio::os::physical_cores().to_string(), "-f"])
            .arg(&*file)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output();
        let _ = std::fs::remove_file(&*file);
        let r = r.map_err(|e| format!("La transcription ne démarre pas : {e}"))?;
        if !r.status.success() {
            return Err("La transcription a échoué.".into());
        }
        Ok(said(&String::from_utf8_lossy(&r.stdout)))
    }
}

/// Ce qui a été dit, sans les annotations de Whisper pour les bruits : « [Musique] », « (rires) », « *soupir* ».
fn said(raw: &str) -> String {
    let mut out = String::new();
    let mut close = None;
    for c in raw.chars() {
        match (close, c) {
            (Some(x), _) if c == x => close = None,
            (Some(_), _) => {}
            (None, '[') => close = Some(']'),
            (None, '(') => close = Some(')'),
            (None, '*') => close = Some('*'),
            _ => out.push(c),
        }
    }
    let t = out.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().any(char::is_alphanumeric) { t } else { String::new() }
}

/// Langue d'une voix de synthèse, d'après son modèle : « fr_FR-siwis-medium.onnx ».
fn language(tongue: &str) -> &str {
    let files = media::asset(tongue).map_or("", |a| a.files.first().map_or("", |f| f.0));
    let at = files.find("piper-").map(|i| &files[i + 6..]);
    at.and_then(|x| x.get(..2)).filter(|x| x.chars().all(|c| c.is_ascii_lowercase())).unwrap_or("auto")
}

// ---------------------------------------------------------------- parler

/// La voix qui répond : la nôtre, qui parle dès les premiers mots, ou une voix légère.
enum Tongue {
    Natural(Reader, How),
    Light(Light),
}
impl Tongue {
    fn open(s: &Studio, id: &str) -> Result<Tongue, String> {
        if media::asset(id).is_some() {
            return Light::open(s, id).map(Tongue::Light);
        }
        let g = s.settings();
        Ok(Tongue::Natural(Reader::open(s, id)?, How { speed: g.pace, tone: g.tone, ..Default::default() }))
    }
    /// Dit un texte. `out` reçoit le son au fur et à mesure et rend faux pour couper la parole.
    fn say(&mut self, text: &str, out: &mut dyn FnMut(u32, Vec<i16>) -> Result<bool, String>) -> Result<(), String> {
        let (r, how) = match self {
            Tongue::Light(l) => return l.say(text).and_then(|(rate, x)| out(rate, x)).map(|_| ()),
            Tongue::Natural(r, how) => (r, how),
        };
        for p in script::pieces(text) {
            let mut state = Ok(true);
            let mut give = |x: Vec<i16>| {
                state = out(RATE as u32, x);
                matches!(state, Ok(true))
            };
            let said = r.say(&p, how, &mut |x| give(voice::pcm(x)));
            if said.is_ok() {
                give(vec![0; (p.pause * RATE as f32) as usize]);
            }
            // Une parole coupée n'est pas une erreur.
            if !state? {
                return Ok(());
            }
            said?;
        }
        Ok(())
    }
}

/// Une voix légère, chargée une fois et gardée prête.
struct Light {
    child: Child,
    to: ChildStdin,
    from: BufReader<ChildStdout>,
}
impl Light {
    fn open(s: &Studio, id: &str) -> Result<Light, String> {
        let missing = "Installe d'abord une voix, dans l'onglet Voix.";
        let at = s.has(id).ok_or(missing)?;
        let dll = engines::exe("voix", "sherpa-onnx-c-api.dll").ok_or(missing)?;
        let a = media::asset(id).filter(|a| a.kind == Kind::Voice).ok_or(missing)?.args(&at);
        let ask = base().join("parler.json");
        std::fs::write(&ask, json!({"dll": dll, "dir": a[0], "model": a[1], "speed": 1.0, "flow": true}).to_string()).map_err(|e| e.to_string())?;
        let mut c = win::hidden(std::env::current_exe().map_err(|e| e.to_string())?);
        let mut child = c.arg("--cstudio-voix").arg(&ask).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|e| e.to_string())?;
        let (to, from) = (child.stdin.take().ok_or("voix muette")?, BufReader::new(child.stdout.take().ok_or("voix muette")?));
        Ok(Light { child, to, from })
    }
    fn say(&mut self, text: &str) -> Result<(u32, Vec<i16>), String> {
        let gone = |_| "La voix de synthèse s'est arrêtée.".to_string();
        writeln!(self.to, "{}", Value::from(text)).and_then(|()| self.to.flush()).map_err(gone)?;
        let mut h = [0u8; 8];
        self.from.read_exact(&mut h).map_err(gone)?;
        let [rate, n] = [0, 4].map(|i| u32::from_le_bytes(h[i..i + 4].try_into().unwrap()));
        let mut b = vec![0u8; (n as usize).min(rate as usize * 600) * 2];
        self.from.read_exact(&mut b).map_err(gone)?;
        Ok((rate.max(8000), b.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect()))
    }
}
impl Drop for Light {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Octets du prochain morceau à lire, `None` s'il faut attendre la suite. Le premier part tôt, quitte à être court.
fn next(rest: &str, first: bool, done: bool) -> Option<usize> {
    let min = if first { 10 } else { 40 };
    let mut before = ' ';
    let mut it = rest.char_indices().peekable();
    let mut count = 0;
    while let Some((i, c)) = it.next() {
        count += 1;
        let end = i + c.len_utf8();
        let gap = it.peek().is_some_and(|x| x.1.is_whitespace());
        // « 1. » commence une liste, il ne finit pas une phrase.
        let stop = c == '\n' || gap && (matches!(c, '!' | '?' | '…' | ':' | ';') || c == '.' && !before.is_ascii_digit());
        let breath = c == ',' && gap && count >= if first { 45 } else { 160 };
        if count >= min && (stop || breath) {
            return Some(end);
        }
        before = c;
    }
    (done && !rest.is_empty()).then_some(rest.len())
}

/// Retire ce qui ne se prononce pas.
fn spoken(t: &str) -> String {
    let t: String = t.chars().filter(|c| !matches!(c, '*' | '#' | '`' | '_' | '|' | '>') && !('\u{1F000}'..='\u{1FAFF}').contains(c) && !('\u{2600}'..='\u{27BF}').contains(c)).collect();
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    let t = t.trim_start_matches(['-', '•', ' ']);
    if t.chars().any(char::is_alphanumeric) { t.to_owned() } else { String::new() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_where_a_phrase_ends() {
        let block = |v: f32| (0..2400).map(|i| if i % 2 == 0 { v } else { -v }).collect::<Vec<_>>();
        let mut g = Gate::new();
        // Une pièce bruyante, puis un clic : rien.
        for _ in 0..40 {
            assert_eq!(g.push(&block(0.005)), Heard::Nothing);
        }
        assert_eq!(g.push(&block(0.5)), Heard::Nothing);
        assert_eq!(g.push(&block(0.005)), Heard::Nothing);
        // Une phrase avec une respiration de 0,4 s au milieu.
        let mut r = vec![];
        for v in [vec![0.1; 20], vec![0.005; 8], vec![0.1; 20], vec![0.005; 16]].concat() {
            r.push(g.push(&block(v)));
        }
        assert_eq!(r.iter().position(|x| *x == Heard::End), Some(63));
        assert_eq!(r.iter().filter(|x| **x == Heard::Nothing).count(), 2);
    }

    #[test]
    fn speaks_sentence_by_sentence() {
        assert_eq!(next("Bonjour, je", true, false), None);
        let t = "Bonjour Awa. Il fait beau aujourd'hui et la température monte. Fin";
        let n = next(t, true, false).unwrap();
        assert_eq!(&t[..n], "Bonjour Awa.");
        let m = next(&t[n..], false, false).unwrap();
        assert_eq!(t[n..n + m].trim(), "Il fait beau aujourd'hui et la température monte.");
        assert_eq!(next(&t[n + m..], false, false), None);
        assert_eq!(next(&t[n + m..], false, true), Some(4));
        // Ni « 3.5 » ni « 1. » ne coupent.
        assert_eq!(next("La version 3.5 et le point 1. ensuite", true, false), None);
        assert_eq!(spoken("**Très** bien ! 😀\n- `oui`"), "Très bien ! - oui");
        assert_eq!(spoken(" ** \n"), "");
    }

    #[test]
    fn ignores_noises_written_by_whisper() {
        assert_eq!(said(" [Musique] Bonjour (rires) à tous.\n"), "Bonjour à tous.");
        assert_eq!(said(" [BLANK_AUDIO]\n ..."), "");
    }
}
