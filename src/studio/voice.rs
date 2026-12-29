//! Voix personnelles : enregistrement au micro, nettoyage, imitation d'une voix et lecture pendant la création.
//!
//! Le modèle de voix tourne dans un `llama-server` à part, sur le processeur, et reste prêt quelques minutes.
//! Mesuré sur une Quadro de 2 Go : la petite carte est trois fois plus lente que quatre cœurs.

use super::*;
use cstudio::os;
use std::process::Child;
use std::sync::atomic::AtomicU32;
use std::thread::JoinHandle;
#[cfg(windows)]
use windows::Win32::Media::Audio::*;
#[cfg(windows)]
use windows::core::HSTRING;

/// Échantillons par seconde de nos enregistrements : la qualité que le nettoyage attend.
pub const RATE: u32 = 48_000;
/// Durée de voix utile : au-delà, l'imitation ne gagne rien et chaque lecture démarre plus tard.
pub const LONGEST: f32 = 30.0;
/// En dessous, le timbre n'est pas reconnaissable.
pub const SHORTEST: f32 = 4.0;
/// Le modèle qui imite une voix, et celui qui retire le bruit.
pub const MODEL: &str = "pocket-fr";
pub const CLEANER: &str = "nettoyage";
/// Début de l'identifiant d'une voix personnelle dans les réglages.
pub const OWN: &str = "perso:";
/// L'empreinte d'une voix, à côté de son enregistrement.
pub const PRINT: &str = "empreinte.bin";

/// Une voix enregistrée par l'utilisateur.
#[derive(Clone, Debug, PartialEq)]
pub struct Own {
    pub id: String,
    pub name: String,
    pub dir: PathBuf,
}
impl Own {
    pub fn sample(&self) -> PathBuf {
        self.dir.join("voix.wav")
    }
}

fn root() -> PathBuf {
    base().join("voix")
}

pub fn list() -> Vec<Own> {
    let mut v: Vec<Own> = std::fs::read_dir(root())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let dir = e.path();
            let j: Value = serde_json::from_slice(&std::fs::read(dir.join("voix.json")).ok()?).ok()?;
            let own = Own { id: format!("{OWN}{}", e.file_name().to_string_lossy()), name: j["name"].as_str()?.to_owned(), dir };
            own.sample().is_file().then_some(own)
        })
        .collect();
    v.sort_by_key(|o| o.name.to_lowercase());
    v
}

/// Les voix qui peuvent lire ici : identifiant, nom et description. Les siennes d'abord.
pub fn choices(s: &Studio) -> Vec<(String, String, String)> {
    choices_of(s, list())
}
pub fn choices_of(s: &Studio, mine: Vec<Own>) -> Vec<(String, String, String)> {
    let natural = s.has(reader::MODEL).is_some();
    let mut v = vec![];
    if natural || s.has(MODEL).is_some() {
        v.extend(mine.into_iter().map(|o| (o.id, o.name, "ta voix".into())));
    }
    if natural {
        v.extend(reader::stocks().map(|(id, x)| (id, x.name.into(), x.what.into())));
    }
    v.extend(media::all().filter(|a| a.kind == media::Kind::Voice && s.has(a.id).is_some()).map(|a| (a.id.into(), a.name.into(), "voix légère".into())));
    v
}

pub fn remove(o: &Own) -> Result<(), String> {
    // Seulement nos fichiers : le dossier reste s'il contient autre chose.
    let _ = std::fs::remove_file(o.dir.join(PRINT));
    for f in ["voix.wav", "voix.json"] {
        std::fs::remove_file(o.dir.join(f)).map_err(|e| e.to_string())?;
    }
    let _ = std::fs::remove_dir(&o.dir);
    Ok(())
}

// ---------------------------------------------------------------- micro

/// Enregistrement en cours.
pub struct Mic {
    stop: Arc<AtomicBool>,
    level: Arc<AtomicU32>,
    since: Instant,
    work: JoinHandle<Result<Vec<f32>, String>>,
}

impl Mic {
    pub fn start() -> Mic {
        let (stop, level) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicU32::new(0)));
        let (s, l) = (stop.clone(), level.clone());
        Mic { stop, level, since: Instant::now(), work: std::thread::spawn(move || capture(&s, &l)) }
    }
    /// Volume du moment, de 0 à 1.
    pub fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Relaxed))
    }
    pub fn secs(&self) -> f32 {
        self.since.elapsed().as_secs_f32()
    }
    /// Fini de lui-même : micro absent, refusé ou durée atteinte.
    pub fn over(&self) -> bool {
        self.work.is_finished()
    }
    pub fn finish(self) -> Result<Vec<f32>, String> {
        self.stop.store(true, Relaxed);
        self.work.join().unwrap_or_else(|_| Err("L'enregistrement s'est arrêté.".into()))
    }
}

#[cfg(windows)]
fn format(rate: u32) -> WAVEFORMATEX {
    WAVEFORMATEX { wFormatTag: WAVE_FORMAT_PCM as u16, nChannels: 1, nSamplesPerSec: rate, nAvgBytesPerSec: rate * 2, nBlockAlign: 2, wBitsPerSample: 16, cbSize: 0 }
}

fn capture(stop: &AtomicBool, level: &AtomicU32) -> Result<Vec<f32>, String> {
    let mut out = Vec::new();
    record(stop, level, &mut |b| {
        out.extend_from_slice(b);
        out.len() < RATE as usize * LONGEST as usize
    })?;
    if out.iter().all(|x| x.abs() < 0.003) {
        return Err("Le micro n'a rien capté. Vérifie qu'il n'est pas coupé.".into());
    }
    Ok(out)
}

/// Donne le son du micro par blocs de 50 ms, jusqu'à `stop` ou tant que `keep` rend vrai.
#[cfg(windows)]
pub(super) fn record(stop: &AtomicBool, level: &AtomicU32, keep: &mut dyn FnMut(&[f32]) -> bool) -> Result<(), String> {
    const N: usize = RATE as usize / 20;
    // Essais : un son enregistré tient lieu de micro, deux fois, puis le silence.
    #[cfg(debug_assertions)]
    if let Some(f) = std::env::var_os("CONFIGMAM_MICRO") {
        static USED: AtomicU32 = AtomicU32::new(0);
        let mut x = if USED.fetch_add(1, Relaxed) >= 2 { vec![] } else { decode(Path::new(&f), RATE, LONGEST)? };
        x.resize(x.len() + RATE as usize * 600, 0.0);
        for b in x.chunks(N) {
            std::thread::sleep(Duration::from_millis(50));
            level.store(b.iter().fold(0f32, |a, v| a.max(v.abs())).to_bits(), Relaxed);
            if stop.load(Relaxed) || !keep(b) {
                break;
            }
        }
        return Ok(());
    }
    const HEAD: u32 = size_of::<WAVEHDR>() as u32;
    let mut more = true;
    let mut data = vec![[0i16; N]; 8];
    let mut heads: Vec<WAVEHDR> = data.iter_mut().map(|d| WAVEHDR { lpData: windows::core::PSTR(d.as_mut_ptr().cast()), dwBufferLength: (N * 2) as u32, ..Default::default() }).collect();
    let mut h = HWAVEIN::default();
    // SAFETY: tampons et en-têtes vivent jusqu'à waveInReset puis waveInClose, qui les rendent.
    unsafe {
        if waveInOpen(Some(&mut h), WAVE_MAPPER, &format(RATE), None, None, CALLBACK_NULL) != 0 {
            return Err("Aucun micro disponible. Branche un micro et autorise son accès dans Paramètres, Confidentialité, Microphone.".into());
        }
        for b in &mut heads {
            waveInPrepareHeader(h, b, HEAD);
            waveInAddBuffer(h, b, HEAD);
        }
        waveInStart(h);
        // Les tampons reviennent dans l'ordre où ils sont partis.
        let mut turn = 0;
        while !stop.load(Relaxed) && more {
            std::thread::sleep(Duration::from_millis(15));
            // Windows remplit ce champ depuis un autre fil.
            while more && std::ptr::read_volatile(&raw const heads[turn].dwFlags) & WHDR_DONE != 0 {
                let (b, d) = (&mut heads[turn], &data[turn]);
                turn = (turn + 1) % data.len();
                let got = &d[..(b.dwBytesRecorded as usize / 2).min(N)];
                let peak = got.iter().map(|x| x.unsigned_abs()).max().unwrap_or(0);
                level.store((f32::from(peak) / 32768.0).to_bits(), Relaxed);
                more = keep(&got.iter().map(|&x| f32::from(x) / 32768.0).collect::<Vec<_>>());
                b.dwFlags &= !WHDR_DONE;
                waveInAddBuffer(h, b, HEAD);
            }
        }
        waveInReset(h);
        for b in &mut heads {
            waveInUnprepareHeader(h, b, HEAD);
        }
        waveInClose(h);
    }
    Ok(())
}

/// Micro sur macOS (CoreAudio via cpal) : blocs mono de 50 ms à 48 kHz, comme sous Windows.
#[cfg(target_os = "macos")]
pub(super) fn record(stop: &AtomicBool, level: &AtomicU32, keep: &mut dyn FnMut(&[f32]) -> bool) -> Result<(), String> {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use std::sync::Mutex;

    const N: usize = RATE as usize / 20;
    #[cfg(debug_assertions)]
    if let Some(f) = std::env::var_os("CONFIGMAM_MICRO") {
        static USED: AtomicU32 = AtomicU32::new(0);
        let mut x = if USED.fetch_add(1, Relaxed) >= 2 { vec![] } else { decode(Path::new(&f), RATE, LONGEST)? };
        x.resize(x.len() + RATE as usize * 600, 0.0);
        for b in x.chunks(N) {
            std::thread::sleep(Duration::from_millis(50));
            level.store(b.iter().fold(0f32, |a, v| a.max(v.abs())).to_bits(), Relaxed);
            if stop.load(Relaxed) || !keep(b) {
                break;
            }
        }
        return Ok(());
    }

    let host = cpal::default_host();
    let device = host.default_input_device().ok_or("Aucun micro disponible. Autorise l'accès au microphone dans Réglages Système, Confidentialité et sécurité, Microphone.")?;
    let default = device.default_input_config().map_err(|e| format!("Aucun micro disponible : {e}"))?;
    // macOS accepte presque toujours 48 kHz ; sinon on rééchantillonne par morceaux.
    let mut chosen: Option<(cpal::StreamConfig, cpal::SampleFormat)> = None;
    if let Ok(ranges) = device.supported_input_configs() {
        for r in ranges {
            if r.min_sample_rate().0 <= RATE && RATE <= r.max_sample_rate().0 {
                chosen = Some((r.with_sample_rate(cpal::SampleRate(RATE)).into(), r.sample_format()));
                if r.sample_format() == cpal::SampleFormat::F32 {
                    break;
                }
            }
        }
    }
    let (config, format) = chosen.unwrap_or_else(|| {
        let f = default.sample_format();
        (default.into(), f)
    });
    let channels = config.channels as usize;
    let device_rate = config.sample_rate.0;
    let shared: Arc<Mutex<Vec<f32>>> = Arc::new(Mutex::new(Vec::new()));
    let sh = shared.clone();
    let err = |_e| {};
    let stream = match format {
        cpal::SampleFormat::F32 => device.build_input_stream(&config, move |d: &[f32], _: &cpal::InputCallbackInfo| push_frames(d, channels, &sh), err, None),
        cpal::SampleFormat::I16 => device.build_input_stream(&config, move |d: &[i16], _: &cpal::InputCallbackInfo| push_frames(d, channels, &sh), err, None),
        cpal::SampleFormat::U16 => device.build_input_stream(&config, move |d: &[u16], _: &cpal::InputCallbackInfo| push_frames(d, channels, &sh), err, None),
        cpal::SampleFormat::I32 => device.build_input_stream(&config, move |d: &[i32], _: &cpal::InputCallbackInfo| push_frames(d, channels, &sh), err, None),
        f => return Err(format!("Format de micro non géré par configmam ({f}).")),
    }
    .map_err(|e| format!("Le micro n'a pas pu s'ouvrir : {e}"))?;
    stream.play().map_err(|e| format!("Le micro n'a pas pu démarrer : {e}"))?;

    fn push_frames<T>(data: &[T], channels: usize, sh: &Arc<std::sync::Mutex<Vec<f32>>>)
    where
        T: cpal::SizedSample + cpal::Sample,
        f32: cpal::FromSample<T>,
    {
        let mut g = sh.lock().unwrap_or_else(|e| e.into_inner());
        for frame in data.chunks(channels.max(1)) {
            let mut sum = 0.0f32;
            for x in frame {
                sum += x.to_sample::<f32>();
            }
            g.push(sum / frame.len().max(1) as f32);
        }
    }

    let mut dev_pending: Vec<f32> = Vec::new();
    let mut ready: Vec<f32> = Vec::new();
    while !stop.load(Relaxed) {
        std::thread::sleep(Duration::from_millis(15));
        let mut fresh = Vec::new();
        std::mem::swap(&mut fresh, &mut *shared.lock().unwrap_or_else(|e| e.into_inner()));
        if device_rate == RATE {
            ready.extend_from_slice(&fresh);
        } else {
            dev_pending.extend_from_slice(&fresh);
            let step = (device_rate / 10) as usize;
            if dev_pending.len() >= step {
                let mut part = resample(&dev_pending, device_rate, RATE);
                dev_pending.clear();
                ready.append(&mut part);
            }
        }
        while ready.len() >= N {
            let block: Vec<f32> = ready.drain(..N).collect();
            let peak = block.iter().fold(0f32, |a, v| a.max(v.abs()));
            level.store(peak.to_bits(), Relaxed);
            if !keep(&block) {
                drop(stream);
                return Ok(());
            }
        }
    }
    drop(stream);
    Ok(())
}

// ---------------------------------------------------------------- lecture en direct

/// Sortie son alimentée par morceaux.
#[cfg(windows)]
pub(super) struct Player {
    h: HWAVEOUT,
    #[expect(clippy::vec_box, reason = "Windows garde l'adresse de chaque en-tête")]
    queue: Vec<Box<(WAVEHDR, Vec<i16>)>>,
}
// SAFETY: une sortie son s'utilise depuis n'importe quel fil, un seul à la fois ici.
#[cfg(windows)]
unsafe impl Send for Player {}

#[cfg(windows)]
impl Player {
    const HEAD: u32 = size_of::<WAVEHDR>() as u32;
    pub(super) fn open(rate: u32) -> Option<Player> {
        let mut h = HWAVEOUT::default();
        // SAFETY: format complet, poignée de sortie valide.
        let ok = unsafe { waveOutOpen(Some(&mut h), WAVE_MAPPER, &format(rate), None, None, CALLBACK_NULL) } == 0;
        #[cfg(debug_assertions)]
        if ok && std::env::var_os("CONFIGMAM_MICRO").is_some() {
            // SAFETY: sortie ouverte juste au-dessus.
            unsafe { waveOutSetVolume(Some(h), 0) };
        }
        ok.then_some(Player { h, queue: vec![] })
    }
    pub(super) fn push(&mut self, s: Vec<i16>) {
        self.clear();
        let mut b = Box::new((WAVEHDR::default(), s));
        b.0.lpData = windows::core::PSTR(b.1.as_mut_ptr().cast());
        b.0.dwBufferLength = (b.1.len() * 2) as u32;
        // SAFETY: l'en-tête et ses données restent en place dans leur boîte jusqu'à la fin de leur lecture.
        unsafe {
            waveOutPrepareHeader(self.h, &mut b.0, Self::HEAD);
            waveOutWrite(self.h, &mut b.0, Self::HEAD);
        }
        self.queue.push(b);
    }
    /// Rend les morceaux déjà joués ; vrai si tout l'a été.
    pub(super) fn clear(&mut self) -> bool {
        let h = self.h;
        self.queue.retain_mut(|b| {
            // SAFETY: Windows écrit ce champ depuis un autre fil ; l'en-tête est rendu une fois joué.
            unsafe {
                let done = std::ptr::read_volatile(&raw const b.0.dwFlags) & WHDR_DONE != 0;
                if done {
                    waveOutUnprepareHeader(h, &mut b.0, Self::HEAD);
                }
                !done
            }
        });
        self.queue.is_empty()
    }
}
#[cfg(windows)]
impl Drop for Player {
    fn drop(&mut self) {
        // SAFETY: après waveOutReset, Windows n'utilise plus aucun tampon.
        unsafe { waveOutReset(self.h) };
        self.clear();
        // SAFETY: poignée ouverte par open, fermée une seule fois.
        unsafe { waveOutClose(self.h) };
    }
}

/// Sortie son sur macOS (CoreAudio via cpal), alimentée par morceaux.
#[cfg(target_os = "macos")]
pub(super) struct Player {
    _stream: cpal::Stream,
    queue: Arc<std::sync::Mutex<std::collections::VecDeque<f32>>>,
    from: u32,
    to: u32,
}
// SAFETY: la sortie reste sur le fil qui l'a créée ; un seul fil s'en sert à la fois.
#[cfg(target_os = "macos")]
unsafe impl Send for Player {}

#[cfg(target_os = "macos")]
impl Player {
    pub(super) fn open(rate: u32) -> Option<Player> {
        use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
        let host = cpal::default_host();
        let device = host.default_output_device()?;
        let default = device.default_output_config().ok()?;
        let format = default.sample_format();
        let to = default.sample_rate().0;
        let config: cpal::StreamConfig = default.into();
        let channels = config.channels as usize;
        let queue: Arc<std::sync::Mutex<std::collections::VecDeque<f32>>> = Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
        let q = queue.clone();
        let err = |_e| {};
        fn fill<T>(data: &mut [T], channels: usize, q: &Arc<std::sync::Mutex<std::collections::VecDeque<f32>>>)
        where
            T: cpal::SizedSample + cpal::Sample,
            T: cpal::FromSample<f32>,
        {
            let mut g = q.lock().unwrap_or_else(|e| e.into_inner());
            for frame in data.chunks_mut(channels.max(1)) {
                let s = g.pop_front().unwrap_or(0.0);
                let v = T::from_sample(s);
                for x in frame {
                    *x = v;
                }
            }
        }
        let stream = match format {
            cpal::SampleFormat::F32 => device.build_output_stream(&config, move |d: &mut [f32], _: &cpal::OutputCallbackInfo| fill(d, channels, &q), err, None),
            cpal::SampleFormat::I16 => device.build_output_stream(&config, move |d: &mut [i16], _: &cpal::OutputCallbackInfo| fill(d, channels, &q), err, None),
            cpal::SampleFormat::U16 => device.build_output_stream(&config, move |d: &mut [u16], _: &cpal::OutputCallbackInfo| fill(d, channels, &q), err, None),
            _ => return None,
        }
        .ok()?;
        stream.play().ok()?;
        Some(Player { _stream: stream, queue, from: rate, to })
    }
    pub(super) fn push(&mut self, s: Vec<i16>) {
        let x: Vec<f32> = s.iter().map(|v| *v as f32 / 32768.0).collect();
        let y = if self.from != self.to { resample(&x, self.from, self.to) } else { x };
        let mut g = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        g.extend(y);
    }
    /// Rend vrai si tout a été joué.
    pub(super) fn clear(&mut self) -> bool {
        self.queue.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
    }
}

// ---------------------------------------------------------------- moteur

struct Voice {
    child: Child,
    port: u16,
    key: String,
    used: Instant,
    _bound: Option<os::Bound>,
}
static ENGINE: Mutex<Option<Voice>> = Mutex::new(None);

/// Rend la mémoire du modèle de voix.
pub fn release() {
    if let Some(mut v) = lock(&ENGINE).take() {
        let _ = v.child.kill();
        let _ = v.child.wait();
    }
}

fn engine(t: &Ticket) -> Result<(u16, String), String> {
    let mut g = lock(&ENGINE);
    if let Some(v) = g.as_mut()
        && matches!(v.child.try_wait(), Ok(None))
    {
        v.used = Instant::now();
        return Ok((v.port, v.key.clone()));
    }
    *g = None;
    let exe = engines::ready(t, "llama", "llama-server.exe")?.ok_or("Installe d'abord le modèle « Imiter une voix ».")?;
    let at = t.studio.has(MODEL).ok_or("Installe d'abord le modèle « Imiter une voix ».")?;
    let a = media::asset(MODEL).ok_or("Modèle inconnu.")?;
    t.note("Chargement de la voix");
    let port = std::net::TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map_err(|e| e.to_string())?.port();
    let key = os::secret()?;
    let mut c = win::hidden(exe);
    c.env("LLAMA_API_KEY", &key);
    c.args(a.args(&at)).args(["--host", "127.0.0.1", "--port", &port.to_string(), "--no-webui", "-np", "1", "-t", &os::physical_cores().to_string()]);
    c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    os::quiet(&mut c);
    let mut child = c.spawn().map_err(|e| format!("Le moteur de voix ne démarre pas : {e}"))?;
    let bound = os::bind(&child);
    let since = Instant::now();
    while !call(port, "GET", "/health", None, Duration::from_secs(2)).is_ok_and(|v| v["status"] == "ok") {
        let dead = !matches!(child.try_wait(), Ok(None));
        if dead || t.stopped() || since.elapsed() > Duration::from_secs(120) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(if t.stopped() { "Arrêté." } else { "Le modèle de voix n'a pas pu être chargé." }.into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    *g = Some(Voice { child, port, key: key.clone(), used: Instant::now(), _bound: bound });
    drop(g);
    // Sans lecture pendant trois minutes, la mémoire est rendue.
    std::thread::spawn(|| {
        loop {
            std::thread::sleep(Duration::from_secs(10));
            match &*lock(&ENGINE) {
                None => return,
                Some(v) if v.used.elapsed() < Duration::from_secs(180) => continue,
                _ => {}
            }
            return release();
        }
    });
    Ok((port, key))
}

/// Coupe un texte en morceaux d'environ `max` caractères, aux fins de phrase quand c'est possible.
pub fn pieces(text: &str, max: usize) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut cur = String::new();
    let mut n = 0;
    let mut chars = text.trim().chars().peekable();
    while let Some(c) = chars.next() {
        cur.push(if c.is_control() { ' ' } else { c });
        n += 1;
        let gap = chars.peek().is_none_or(|c| c.is_whitespace());
        let end = c == '\n' || gap && matches!(c, '.' | '!' | '?' | '…');
        // Une phrase sans fin se coupe à une virgule, puis à une espace.
        if end && n >= max / 3 || n >= max && gap && matches!(c, ',' | ';' | ':') || n >= max * 3 / 2 && gap {
            out.push(std::mem::take(&mut cur));
            n = 0;
        }
    }
    out.push(cur);
    out.iter().map(|s| s.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|s| s.chars().any(char::is_alphanumeric)).collect()
}

/// Secondes de son à préparer avant de commencer, pour que la lecture ne rattrape pas la création.
/// `total` : durée estimée du texte ; `speed` : secondes de son créées par seconde.
pub(super) fn lead(total: f32, speed: f32) -> f32 {
    (total * (1.0 - speed * 0.95)).clamp(0.4, 12.0)
}

/// Lit un texte avec une voix personnelle ; le son sort pendant que la suite se crée.
pub fn speak(s: &Studio, own: Own, text: String) {
    s.start("voix", "Voix", move |t| {
        let since = Instant::now();
        let list = pieces(&text, 220);
        if list.is_empty() {
            return Err("Rien à lire dans ce texte.".into());
        }
        let sample = chat::base64(&std::fs::read(own.sample()).map_err(|_| "Cette voix n'est plus là.")?);
        let (port, key) = engine(t)?;
        let (mut all, mut out, mut first) = (Vec::<i16>::new(), None::<Player>, None);
        // Une personne dit environ quinze lettres par seconde.
        let total = text.chars().count() as f32 / 15.0;
        let mut begun = None::<Instant>;
        let mut played = 0;
        for (k, p) in list.iter().enumerate() {
            t.edit(|j| (j.note, j.done, j.total) = ("Lecture".into(), k as u64 + 1, if list.len() > 1 { list.len() as u64 } else { 0 }));
            // La même graine garde le même ton d'une phrase à l'autre.
            let ask = json!({"input": p, "speaker_ref_b64": sample, "stream": true, "response_format": "pcm16", "seed": 7});
            let (code, mut r) = send_with(port, &key, "POST", "/tts", Some(&ask), Duration::from_secs(120))?;
            if code != 200 {
                let mut m = String::new();
                let _ = r.take(4096).read_to_string(&mut m);
                return Err(serde_json::from_str(&m).ok().and_then(|v| message(&v)).unwrap_or("Le modèle de voix a refusé ce texte.".into()));
            }
            let (mut b, mut held) = ([0u8; 4800], Vec::<u8>::new());
            loop {
                let n = r.read(&mut b).map_err(|e| format!("La lecture s'est interrompue : {e}"))?;
                if t.stopped() {
                    return Err("Arrêté.".into());
                }
                held.extend(&b[..n]);
                let even = held.len() & !1;
                all.extend(held[..even].chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])));
                held.drain(..even);
                if n == 0 {
                    // Une respiration entre deux morceaux.
                    all.resize(all.len() + 24_000 / 6, 0);
                }
                let (made, last) = (all.len() as f32 / 24_000.0, n == 0 && k + 1 == list.len());
                let at = *begun.get_or_insert_with(Instant::now);
                if out.is_none() && (last || made > 0.4 && made >= lead(total, made / at.elapsed().as_secs_f32().max(0.01))) {
                    first = Some(since.elapsed());
                    out = Player::open(24_000);
                }
                // Le son part par dixièmes de seconde.
                if let Some(o) = &mut out
                    && (n == 0 || all.len() - played >= 2400)
                {
                    o.push(all[played..].to_vec());
                    played = all.len();
                }
                if n == 0 {
                    break;
                }
            }
        }
        if let Some(v) = lock(&ENGINE).as_mut() {
            v.used = Instant::now();
        }
        let made = since.elapsed();
        let dir = t.studio.out(media::Kind::Voice);
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let file = dir.join(format!("voix-imitee-{}.wav", media::stamp()));
        std::fs::write(&file, wav(&all, 24_000, Some("Voix de synthèse créée avec CStudio"))).map_err(|e| e.to_string())?;
        while out.as_mut().is_some_and(|o| !o.clear()) && !t.stopped() {
            std::thread::sleep(Duration::from_millis(40));
        }
        Ok(format!("{}\n{:.1} s, première parole après {:.1} s", file.display(), made.as_secs_f32(), first.unwrap_or(made).as_secs_f32()))
    });
}

// ---------------------------------------------------------------- fichiers

/// Son mono en 16 bits. `note` inscrit dans le fichier ce qu'il est : une voix imitée doit pouvoir se reconnaître.
pub fn wav(s: &[i16], rate: u32, note: Option<&str>) -> Vec<u8> {
    wav_of(s, rate, 1, note)
}

/// Le même, avec `channels` canaux entrelacés.
pub fn wav_of(s: &[i16], rate: u32, channels: u16, note: Option<&str>) -> Vec<u8> {
    let mut info = vec![];
    if let Some(n) = note {
        let mut b = n.as_bytes().to_vec();
        b.push(0);
        b.resize(b.len().next_multiple_of(2), 0);
        info.extend(b"LIST");
        info.extend((12 + b.len() as u32).to_le_bytes());
        info.extend(b"INFOICMT");
        info.extend((b.len() as u32).to_le_bytes());
        info.extend(b);
    }
    let n = (s.len() * 2) as u32;
    let mut o = Vec::with_capacity(44 + info.len() + s.len() * 2);
    o.extend(b"RIFF");
    o.extend((36 + n + info.len() as u32).to_le_bytes());
    o.extend(b"WAVEfmt ");
    o.extend(16u32.to_le_bytes());
    o.extend([1, 0]);
    o.extend(channels.to_le_bytes());
    o.extend(rate.to_le_bytes());
    o.extend((rate * 2 * u32::from(channels)).to_le_bytes());
    o.extend((2 * channels).to_le_bytes());
    o.extend([16, 0]);
    o.extend(info);
    o.extend(b"data");
    o.extend(n.to_le_bytes());
    s.iter().for_each(|x| o.extend(x.to_le_bytes()));
    o
}

pub fn pcm(s: &[f32]) -> Vec<i16> {
    s.iter().map(|x| (x.clamp(-1.0, 1.0) * 32767.0) as i16).collect()
}

/// Lit le son d'un fichier audio ou vidéo, en mono, `secs` secondes au plus.
#[cfg(windows)]
pub fn decode(path: &Path, rate: u32, secs: f32) -> Result<Vec<f32>, String> {
    use windows::Win32::Media::MediaFoundation::*;
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
    let run = || -> windows::core::Result<Vec<f32>> {
        // SAFETY: interfaces COM comptées par la bibliothèque ; chaque tampon est lu entre Lock et Unlock.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
            let r = MFCreateSourceReaderFromURL(&HSTRING::from(path), None)?;
            let track = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
            r.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
            r.SetStreamSelection(track, true)?;
            let m = MFCreateMediaType()?;
            m.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            m.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float)?;
            r.SetCurrentMediaType(track, None, &m)?;
            let got = r.GetCurrentMediaType(track)?;
            let (from, ch) = (got.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)?.max(1), got.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)?.max(1) as usize);
            let most = (secs * from as f32) as usize;
            let mut mono: Vec<f32> = vec![];
            while mono.len() < most {
                let (mut flags, mut sample) = (0u32, None);
                r.ReadSample(track, 0, None, Some(&mut flags), None, Some(&mut sample))?;
                if let Some(s) = sample {
                    let b: IMFMediaBuffer = s.ConvertToContiguousBuffer()?;
                    let (mut p, mut n) = (std::ptr::null_mut(), 0u32);
                    b.Lock(&mut p, None, Some(&mut n))?;
                    let raw = std::slice::from_raw_parts(p, n as usize);
                    let v: Vec<f32> = raw.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
                    b.Unlock()?;
                    mono.extend(v.chunks_exact(ch).map(|f| f.iter().sum::<f32>() / ch as f32));
                }
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    break;
                }
            }
            mono.truncate(most);
            Ok(resample(&mono, from, rate))
        }
    };
    match run() {
        Ok(v) if v.is_empty() => Err("Ce fichier ne contient aucun son.".into()),
        Ok(v) => Ok(v),
        Err(_) => Err("Ce fichier n'a pas pu être lu. Windows ouvre les formats wav, mp3, m4a, flac, wma et mp4.".into()),
    }
}

/// macOS décode wav, mp3, m4a, aac, flac, aiff et l'audio des vidéos avec CoreAudio (`afconvert`).
#[cfg(target_os = "macos")]
pub fn decode(path: &Path, rate: u32, secs: f32) -> Result<Vec<f32>, String> {
    let tmp = std::env::temp_dir().join(format!("configmam-son-{}-{}.wav", std::process::id(), media::stamp()));
    let out = std::process::Command::new("/usr/bin/afconvert")
        .args(["-f", "WAVE", "-d", &format!("LEI16@{rate}"), "-c", "1"])
        .arg(path)
        .arg(&tmp)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    let ok = out.is_ok_and(|s| s.success());
    if !ok {
        let _ = std::fs::remove_file(&tmp);
        return Err("Ce fichier n'a pas pu être lu. macOS ouvre les formats wav, mp3, m4a, aac, flac, aiff et l'audio des vidéos.".into());
    }
    let b = std::fs::read(&tmp).map_err(|e| e.to_string());
    let _ = std::fs::remove_file(&tmp);
    let b = b?;
    let mut pcm: Vec<f32> = Vec::new();
    // RIFF, puis les morceaux : fmt pour le format, data pour les échantillons.
    if b.len() < 12 || &b[..4] != b"RIFF" || &b[8..12] != b"WAVE" {
        return Err("Ce fichier ne contient aucun son.".into());
    }
    let mut i = 12;
    let (mut bits, mut channels) = (16u16, 1u16);
    while i + 8 <= b.len() {
        let id = &b[i..i + 4];
        let len = u32::from_le_bytes([b[i + 4], b[i + 5], b[i + 6], b[i + 7]]) as usize;
        let from = i + 8;
        let to = (from + len).min(b.len());
        if id == b"fmt " && to >= from + 16 {
            channels = u16::from_le_bytes([b[from + 2], b[from + 3]]).max(1);
            bits = u16::from_le_bytes([b[from + 14], b[from + 15]]);
        } else if id == b"data" {
            let data = &b[from..to];
            match bits {
                16 => pcm = data.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect(),
                8 => pcm = data.iter().map(|x| (*x as f32 - 128.0) / 128.0).collect(),
                32 => pcm = data.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect(),
                _ => return Err("Format sonore inattendu.".into()),
            }
            break;
        }
        i = from + len + (len & 1);
    }
    if channels > 1 {
        pcm = pcm.chunks_exact(channels as usize).map(|c| c.iter().sum::<f32>() / channels as f32).collect();
    }
    pcm.truncate((rate as f32 * secs) as usize);
    if pcm.is_empty() {
        return Err("Ce fichier ne contient aucun son.".into());
    }
    Ok(pcm)
}

/// Change la cadence par un filtre à fenêtre : une simple interpolation ferait siffler les aigus.
pub(super) fn resample(x: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || x.is_empty() {
        return x.to_vec();
    }
    let step = f64::from(from) / f64::from(to);
    let cut = (1.0 / step).min(1.0) * 0.95;
    let half = 16.0 / cut;
    (0..(x.len() as f64 / step) as usize)
        .map(|i| {
            let c = i as f64 * step;
            let (a, b) = ((c - half).ceil().max(0.0) as usize, ((c + half) as usize).min(x.len() - 1));
            let (mut s, mut w) = (0.0, 0.0);
            for (k, v) in x[a..=b].iter().enumerate() {
                let d = (a + k) as f64 - c;
                let z = d * cut * std::f64::consts::PI;
                let g = if z.abs() < 1e-9 { 1.0 } else { z.sin() / z } * (0.5 + 0.5 * (std::f64::consts::PI * d / half).cos());
                s += g * f64::from(*v);
                w += g;
            }
            if w.abs() < 1e-9 { 0.0 } else { (s / w) as f32 }
        })
        .collect()
}

/// Retire les silences du début et de la fin, et ramène le volume à un niveau constant.
fn tidy(x: &[f32], rate: u32) -> Vec<f32> {
    let n = rate as usize / 50;
    let loud: Vec<f32> = x.chunks(n).map(|c| (c.iter().map(|v| v * v).sum::<f32>() / c.len() as f32).sqrt()).collect();
    let top = loud.iter().copied().fold(0.0, f32::max);
    let on = |v: &f32| *v > top * 0.06;
    let (Some(a), Some(b)) = (loud.iter().position(on), loud.iter().rposition(on)) else { return vec![] };
    let cut = &x[a.saturating_sub(4) * n..((b + 6) * n).min(x.len())];
    let peak = cut.iter().fold(1e-4f32, |m, v| m.max(v.abs()));
    cut.iter().map(|v| v * (0.85 / peak).min(20.0)).collect()
}

/// Retire le souffle et les bruits de fond d'un son.
fn clean(t: &Ticket, sound: &[f32], work: &Path) -> Result<Vec<f32>, String> {
    let exe = engines::ready(t, "voix", "sherpa-onnx-offline-denoiser.exe")?.ok_or("Installe d'abord le nettoyage du son.")?;
    let at = t.studio.has(CLEANER).ok_or("Installe d'abord le nettoyage du son.")?;
    let a = media::asset(CLEANER).ok_or("Modèle inconnu.")?;
    let (from, to) = ("brut.wav", "net.wav");
    std::fs::write(work.join(from), wav(&pcm(sound), RATE, None)).map_err(|e| e.to_string())?;
    let mut c = win::hidden(exe);
    // Chemins relatifs : cet outil lit mal les dossiers accentués.
    c.current_dir(work).args(a.args(&at)).args([format!("--num-threads={}", os::physical_cores()), format!("--input-wav={from}"), format!("--output-wav={to}")]);
    let r = media::follow(c, &mut |_| !t.stopped()).and_then(|()| decode(&work.join(to), RATE, f32::MAX));
    let _ = std::fs::remove_file(work.join(from));
    let _ = std::fs::remove_file(work.join(to));
    r
}

/// D'où vient le son à traiter.
pub enum From {
    Mic(Vec<f32>),
    File(PathBuf),
}

/// Crée une voix personnelle. L'appelant s'est assuré de l'accord de la personne.
pub fn learn(s: &Studio, name: String, from: From) {
    s.start("ma-voix", "Nouvelle voix", move |t| {
        t.note("Préparation du son");
        let sound = match from {
            From::Mic(v) => v,
            From::File(p) => decode(&p, RATE, LONGEST * 2.0)?,
        };
        let dir = root().join(media::stamp().to_string());
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let run = || {
            let sound = if t.studio.has(CLEANER).is_some() {
                t.note("Nettoyage du son");
                clean(t, &sound, &dir)?
            } else {
                sound.clone()
            };
            let mut v = tidy(&sound, RATE);
            v.truncate((RATE as f32 * LONGEST) as usize);
            if (v.len() as f32) < RATE as f32 * SHORTEST {
                return Err(format!("Il faut au moins {SHORTEST:.0} secondes de parole. Dix à vingt secondes donnent le meilleur résultat."));
            }
            std::fs::write(dir.join("voix.wav"), wav(&pcm(&resample(&v, RATE, 24_000)), 24_000, None)).map_err(|e| e.to_string())?;
            std::fs::write(dir.join("voix.json"), json!({"name": name.trim(), "accord": true}).to_string()).map_err(|e| e.to_string())
        };
        if let Err(e) = run() {
            let _ = std::fs::remove_file(dir.join("voix.wav"));
            let _ = std::fs::remove_dir(&dir);
            return Err(e);
        }
        let id = format!("{OWN}{}", dir.file_name().unwrap_or_default().to_string_lossy());
        if t.studio.has(reader::MODEL).is_some() {
            t.note("Étude de la voix");
            // Un échec se dira à la première lecture.
            let _ = reader::print(&t.studio, &Own { id: id.clone(), name: String::new(), dir });
        }
        t.studio.change(|s| s.voice = id);
        Ok(format!("La voix « {} » est prête.", name.trim()))
    });
}

/// Nettoie un enregistrement et range le résultat dans le dossier des sons.
pub fn polish(s: &Studio, file: PathBuf) {
    s.start("nettoyage-son", "Nettoyage", move |t| {
        let since = Instant::now();
        t.note("Lecture du fichier");
        // Vingt minutes au plus : tout tient en mémoire.
        let x = decode(&file, RATE, 1200.0)?;
        t.note("Nettoyage du son");
        let dir = t.studio.out(media::Kind::Voice);
        let work = dir.join(format!("nettoyage-{}", media::stamp()));
        std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
        let r = clean(t, &x, &work);
        let _ = std::fs::remove_dir(&work);
        let v = r?;
        let stem = file.file_stem().unwrap_or_default().to_string_lossy();
        let out = dir.join(format!("{stem}-net-{}.wav", media::stamp()));
        std::fs::write(&out, wav(&pcm(&v), RATE, None)).map_err(|e| e.to_string())?;
        media::play(&out);
        Ok(format!("{}\n{:.1} s", out.display(), since.elapsed().as_secs_f32()))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_texts_are_cut_between_sentences() {
        let t = "Il neige. Le train part à 6.30 et tout le monde dort encore dans la grande ville blanche. Est-ce la fin ? Non !";
        let v = pieces(t, 60);
        assert_eq!(v.join(" "), t);
        assert!(v.len() > 1 && v.iter().all(|p| p.ends_with(['.', '!', '?'])), "{v:?}");
        let long = "mot ".repeat(300);
        assert!(pieces(&long, 100).iter().all(|p| p.len() < 170));
        assert!(pieces(" … \n ", 100).is_empty());
    }

    #[test]
    fn imitated_voices_say_what_they_are() {
        let w = wav(&[1, -2, 3], 24_000, Some("Voix de synthèse"));
        assert_eq!(u32::from_le_bytes([w[4], w[5], w[6], w[7]]) as usize, w.len() - 8);
        assert!(w.windows(4).any(|x| x == b"ICMT"));
        assert_eq!(&w[w.len() - 6..], &[1, 0, 254, 255, 3, 0]);
    }

    #[test]
    fn windows_reads_our_sounds_back() {
        let x: Vec<f32> = (0..24_000).map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / 24_000.0).sin() * 0.5).collect();
        let p = std::env::temp_dir().join(format!("configmam-son-{}.wav", std::process::id()));
        std::fs::write(&p, wav(&pcm(&x), 24_000, Some("essai"))).unwrap();
        let y = decode(&p, 48_000, 10.0);
        let _ = std::fs::remove_file(&p);
        let y = y.unwrap();
        assert!((47_000..=48_100).contains(&y.len()), "{}", y.len());
        // Le son garde sa hauteur et sa force.
        let turns = y.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
        assert!((435..=445).contains(&turns), "{turns}");
        assert!((y.iter().fold(0f32, |m, v| m.max(v.abs())) - 0.5).abs() < 0.03);
    }

    #[test]
    fn slow_machines_take_a_longer_lead() {
        assert_eq!(lead(20.0, 2.0), 0.4);
        // À 0,8 fois la vitesse de la parole, vingt secondes de texte se terminent sans trou.
        let a = lead(20.0, 0.8);
        assert!((20.0 - a) / 0.8 <= 20.0, "{a}");
        assert_eq!(lead(3000.0, 0.5), 12.0);
    }

    #[test]
    fn silence_is_trimmed() {
        let mut x = vec![0.0; 48_000];
        x.extend((0..48_000).map(|i| (i as f32 * 0.05).sin() * 0.1));
        x.extend(vec![0.0; 48_000]);
        let y = tidy(&x, 48_000);
        assert!((48_000..60_000).contains(&y.len()), "{}", y.len());
        assert!((y.iter().fold(0f32, |m, v| m.max(*v)) - 0.85).abs() < 0.01);
    }
}
