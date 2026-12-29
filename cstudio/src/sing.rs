//! Chansons avec paroles : ACE-Step 1.5, calculé sur le processeur. Un modèle de langue lit le style et les paroles,
//! choisit le tempo, la tonalité et la durée, puis écrit la chanson en « notes » (cinq par seconde). Un transformeur
//! en fait un son latent en quelques étapes, qu'un décodeur change en deux canaux à 48 kHz.
//!
//! Chaque réseau est lu quand son tour vient et rendu ensuite. Le modèle de langue écrit deux versions à la fois,
//! l'une avec les consignes et l'autre sans : l'écart entre les deux renforce le respect du style. Elles passent
//! ensemble dans les poids, qui ne sont donc lus qu'une fois par note.

use crate::gemm::{Right, block, ready, ready_len};
use crate::layers::{Keys, Linear, Turn, Weights, attend, bell, norm_to, philox, rows, several};
use crate::math::{self, Mat};
use crate::pool::{Out, Pool};
use crate::quant::{Input, Ty, axpy_f16, decode_fast, dot_f16, to_f16};
use crate::tokenizer::Tokenizer;
use std::cell::RefCell;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const RATE: usize = 48_000;
/// Durées possibles, en secondes.
pub const SHORTEST: u32 = 10;
pub const LONGEST: u32 = 600;
/// Échantillons par image de son latente, valeurs de chacune, images par seconde et par note.
const FRAME: usize = 1920;
const IO: usize = 64;
const PER_SECOND: usize = 25;
const PER_NOTE: usize = 5;
/// Images décodées à la fois : la mémoire du décodeur ne dépend pas de la durée.
const WINDOW: usize = 64;

/// Marqueurs du modèle de langue, puis première note et nombre de notes.
const START: u32 = 151_644;
const END: u32 = 151_645;
const THINK: u32 = 151_667;
const THOUGHT: u32 = 151_668;
const NOTE: u32 = 151_669;
const NOTES: usize = 64_000;
const VOID: u32 = 151_643;

/// Ce que l'on écrit à la place des paroles pour un morceau sans voix.
pub const SILENT: &str = "[Instrumental]";
const STOPPED: &str = "Arrêté.";

pub struct Files {
    pub plan: PathBuf,
    pub text: PathBuf,
    pub dit: PathBuf,
    pub decoder: PathBuf,
}

/// La partition : ce que l'on demande, complété par le modèle de langue.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sheet {
    pub style: String,
    pub lyrics: String,
    /// Deux lettres : « fr », « en »…
    pub language: String,
    /// 0 ou vide : au choix du modèle.
    pub secs: u32,
    pub bpm: u32,
    pub key: String,
    pub beat: String,
}

#[derive(Clone, Copy)]
pub struct Options {
    pub seed: u64,
    pub steps: usize,
    pub threads: usize,
    /// Le modèle détaille le style demandé avant de composer.
    pub enrich: bool,
    /// Durée la plus longue qu'il peut choisir.
    pub longest: u32,
}

/// Où en est le calcul. Rendre `false` l'arrête.
pub enum Event<'a> {
    Pulse,
    /// La partition complète.
    Sheet(&'a Sheet),
    /// Paroles en cours d'écriture.
    Words(&'a str),
    /// Notes écrites, sur combien.
    Notes(usize, usize),
    /// Étape de rendu finie, sur combien.
    Step(usize, usize),
    /// Fenêtre de son finie, sur combien.
    Sound(usize, usize),
}
type Watch<'a> = &'a mut dyn FnMut(Event) -> bool;
fn tell(watch: Watch, e: Event) -> Result<(), String> {
    if watch(e) { Ok(()) } else { Err(STOPPED.into()) }
}

pub struct Song {
    pub sheet: Sheet,
    /// Deux canaux entrelacés.
    pub sound: Vec<i16>,
}

/// Écrit des paroles et un style à partir d'une idée.
pub fn write(f: &Files, idea: &str, want: &Sheet, o: &Options, watch: Watch) -> Result<Sheet, String> {
    check(want, o)?;
    let pool = &Pool::new(o.threads);
    let mut p = Planner::open(f, o.seed)?;
    let head = p.turn("Expand the user's input into a more detailed and specific musical description:", &format!("{idea}\n"));
    let mut line = Stream::default();
    let ask = Sheet { style: String::new(), lyrics: String::new(), ..want.clone() };
    let mut sheet = p.fill(pool, &mut line, &head, &ask, true, o.longest, watch)?;
    let mut ids = p.thought(&head, &sheet);
    p.sync(pool, &mut line, &ids, watch)?;
    let from = ids.len();
    let mut text = String::new();
    while ids.len() - from < 1500 {
        let next = p.pick(&line, 0..THINK, &[END]);
        if next == END {
            break;
        }
        ids.push(next);
        text = p.text(&ids[from..]);
        tell(watch, Event::Words(lyrics_of(&text)))?;
        p.sync(pool, &mut line, &ids, watch)?;
    }
    sheet.lyrics = lyrics_of(&text).to_owned();
    if sheet.lyrics.is_empty() {
        return Err("Le modèle n'a pas écrit de paroles. Précise ton idée et réessaie.".into());
    }
    Ok(sheet)
}
/// Le modèle rappelle la langue avant les paroles.
fn lyrics_of(t: &str) -> &str {
    t.split_once("# Lyric\n").map_or(if t.trim_start().starts_with('#') { "" } else { t }, |t| t.1).trim()
}

fn check(s: &Sheet, o: &Options) -> Result<(), String> {
    if !crate::ear::cpu_ok() {
        return Err("Ce processeur est trop ancien : AVX2 est nécessaire.".into());
    }
    if (s.secs != 0 && !(SHORTEST..=LONGEST).contains(&s.secs)) || !(SHORTEST..=LONGEST).contains(&o.longest) || !(1..=100).contains(&o.steps) {
        return Err("Durée ou nombre d'étapes impossible.".into());
    }
    Ok(())
}

/// Compose et chante `want`.
pub fn sing(f: &Files, want: &Sheet, o: &Options, watch: Watch) -> Result<Song, String> {
    check(want, o)?;
    if want.style.trim().is_empty() || want.lyrics.trim().is_empty() {
        return Err("Il faut un style et des paroles.".into());
    }
    let pool = &Pool::new(o.threads);
    let mut p = Planner::open(f, o.seed)?;
    let (sheet, notes) = p.compose(pool, want, o, watch)?;
    drop(p);
    if notes.is_empty() {
        return Err("Le modèle n'a rien composé. Change la graine ou le style et réessaie.".into());
    }

    let w = Weights::open(&f.dit)?;
    let mut heard = notes_to_frames(&w, pool, &notes)?;
    let real = heard.len() / IO;
    if real % 2 != 0 {
        // Le rendu travaille par paires : une image de silence complète la dernière.
        heard.extend(w.plain_lines("silence_latent", IO, 1)?);
    }
    let cross = conditions(f, &w, pool, &sheet, watch)?;
    let net = Denoiser::open(&w, pool, &cross, heard.len() / IO, watch)?;
    let mut x: Vec<f32> = (0..heard.len() as u32).map(|k| philox([0, 0, k, 0], o.seed)).map(|r| bell(r[0], r[1]).0).collect();
    let times = schedule(o.steps);
    for (i, t) in times.windows(2).enumerate() {
        let v = net.run(pool, &heard, &x, t[0], &mut || watch(Event::Pulse)).ok_or(STOPPED)?;
        math::add_scaled(&mut x, t[1] - t[0], &v);
        tell(watch, Event::Step(i + 1, o.steps))?;
    }
    drop(net);
    if x.iter().any(|v| !v.is_finite()) {
        return Err("Le calcul de la chanson a échoué.".into());
    }

    let dec = Decoder::open(&f.decoder)?;
    let total = x.len() / IO;
    let mut out = Vec::with_capacity(total * FRAME * 2);
    let windows = total.div_ceil(WINDOW);
    for k in 0..windows {
        dec.run(pool, &x, k * WINDOW..((k + 1) * WINDOW).min(total), &mut out);
        tell(watch, Event::Sound(k + 1, windows))?;
    }
    out.truncate(real * FRAME * 2);
    let gain = crate::tune::level(&out);
    Ok(Song { sheet, sound: crate::tune::finish(&out, gain) })
}

/// Les instants du rendu, de 1 (bruit) à 0 (son), plus serrés au début.
fn schedule(steps: usize) -> Vec<f32> {
    (0..=steps).map(|i| 1.0 - i as f32 / steps as f32).map(|t| 3.0 * t / (1.0 + 2.0 * t)).collect()
}

// ---------------------------------------------------------------- une couche de Qwen 3

/// Attention puis réseau à porte, chacun après sa normalisation. La même forme sert à tous les réseaux d'ACE-Step.
struct Layer {
    norms: [Vec<f32>; 2],
    own: [Vec<f32>; 2],
    q: Linear,
    k: Linear,
    v: Linear,
    o: Linear,
    gate: Linear,
    up: Linear,
    down: Linear,
}
const D: usize = 128;
const HEADS: usize = 16;
const SHARED: usize = 8;
const BASE: f32 = 1e6;
const EPS: f32 = 1e-6;

impl Layer {
    fn open(w: &Weights, at: &str, n: usize) -> Result<Layer, String> {
        let gain = |s: &str, n| w.plain(&format!("{at}.{s}.weight"), &[n]);
        let lin = |s: &str, a, b| w.linear(&format!("{at}.{s}"), a, b);
        let wide = w.g.tensors.get(&format!("{at}.mlp.up_proj.weight")).and_then(|t| t.dims.get(1)).copied().ok_or("Modèle de chanson incomplet.")?;
        Ok(Layer {
            norms: [gain("input_layernorm", n)?, gain("post_attention_layernorm", n)?],
            own: [gain("self_attn.q_norm", D)?, gain("self_attn.k_norm", D)?],
            q: lin("self_attn.q_proj", n, HEADS * D)?,
            k: lin("self_attn.k_proj", n, SHARED * D)?,
            v: lin("self_attn.v_proj", n, SHARED * D)?,
            o: lin("self_attn.o_proj", HEADS * D, n)?,
            gate: lin("mlp.gate_proj", n, wide)?,
            up: lin("mlp.up_proj", n, wide)?,
            down: lin("mlp.down_proj", wide, n)?,
        })
    }
    /// Toutes les lignes à la fois : `at` donne la position de chacune, `see` les lignes qu'elle regarde.
    fn run(&self, pool: &Pool, x: &mut [f32], turn: &Turn, at: &(dyn Fn(usize) -> usize + Sync), see: &(dyn Fn(usize) -> Range<usize> + Sync)) {
        let [mut y, mut q, mut k, mut v] = [const { Vec::new() }; 4];
        norm_to(pool, x, &self.norms[0], &[], EPS, &mut y);
        self.q.wide(pool, &y, &mut q);
        self.k.wide(pool, &y, &mut k);
        self.v.wide(pool, &y, &mut v);
        place(pool, &mut q, HEADS, &self.own[0], turn, at);
        place(pool, &mut k, SHARED, &self.own[1], turn, at);
        attend(pool, &q, &k, &v, HEADS, SHARED, D, see, &mut y);
        self.o.wide(pool, &y, &mut q);
        math::add(x, &q);
        norm_to(pool, x, &self.norms[1], &[], EPS, &mut y);
        gate(pool, &self.gate, &self.up, &self.down, &y, [&mut q, &mut k, &mut v]);
        math::add(x, &v);
    }
}
/// Normalise chaque tête et la tourne selon sa position.
fn place(pool: &Pool, x: &mut [f32], heads: usize, gain: &[f32], turn: &Turn, at: &(dyn Fn(usize) -> usize + Sync)) {
    rows(pool, x, heads * D, |i, r| {
        for h in r.chunks_exact_mut(D) {
            math::rms_scale(h, gain, EPS);
            turn.apply(at(i), h);
        }
    });
}
/// `down(silu(gate(x)) * up(x))`, dans le troisième tampon.
fn gate(pool: &Pool, g: &Linear, up: &Linear, down: &Linear, x: &[f32], [a, b, out]: [&mut Vec<f32>; 3]) {
    g.wide(pool, x, a);
    up.wide(pool, x, b);
    rows(pool, a, g.outs, |i, r| math::silu_mul(r, &b[i * g.outs..][..g.outs]));
    down.wide(pool, a, out);
}

// ---------------------------------------------------------------- le modèle de langue

/// Un texte en cours de lecture, avec ce que chaque couche en retient.
#[derive(Default)]
struct Stream {
    ids: Vec<u32>,
    room: usize,
    /// Par couche, les clés puis les valeurs : tête, position, valeurs.
    seen: Vec<[Vec<u16>; 2]>,
    /// Ce que le modèle pense après le dernier mot.
    last: Vec<f32>,
}
impl Stream {
    /// Garantit la place de `n` mots.
    fn grow(&mut self, layers: usize, n: usize) {
        if self.room >= n {
            return;
        }
        let room = n.next_multiple_of(512);
        let (old, len) = (self.room, self.ids.len());
        self.seen.resize_with(layers, Default::default);
        for x in self.seen.iter_mut().flatten() {
            let mut new = vec![0u16; SHARED * room * D];
            for h in 0..SHARED {
                let len = len * D;
                new[h * room * D..][..len].copy_from_slice(&x[h * old * D..][..len]);
            }
            *x = new;
        }
        self.room = room;
    }
}

struct Planner {
    n: usize,
    words: Tokenizer,
    embed: Linear,
    layers: Vec<Layer>,
    norm: Vec<f32>,
    turn: Turn,
    seed: u64,
    tmp: Vec<Input>,
}
/// Mots que le modèle peut lire et écrire en tout, et mots lus à la fois.
const ROOM: usize = 12_288;
const AT_ONCE: usize = 128;

const KEYS: [&str; 7] = ["A", "B", "C", "D", "E", "F", "G"];
pub const LANGUAGES: [&str; 50] = [
    "ar", "az", "bg", "bn", "ca", "cs", "da", "de", "el", "en", "es", "fa", "fi", "fr", "he", "hi", "hr", "ht", "hu", "id", "is", "it", "ja", "ko", "la", "lt", "ms",
    "ne", "nl", "no", "pa", "pl", "pt", "ro", "ru", "sa", "sk", "sr", "sv", "sw", "ta", "te", "th", "tl", "tr", "uk", "ur", "vi", "yue", "zh",
];

impl Planner {
    fn open(f: &Files, seed: u64) -> Result<Planner, String> {
        let w = Weights::open(&f.plan)?;
        let int = |k: &str| w.int(&format!("acestep-lm.{k}"));
        let (n, layers, vocab) = (int("embedding_length")?, int("block_count")?, int("vocab_size")?);
        if vocab < NOTE as usize + NOTES || !shape_ok(&w, "acestep-lm")? || layers > 64 {
            return Err(format!("{} : forme inconnue.", w.name));
        }
        let (ty, b) = w.raw("model.embed_tokens.weight", &[n, vocab], 0..vocab)?;
        Ok(Planner {
            n,
            words: words(&w)?,
            embed: Linear { ty, all: Arc::new(b), at: 0, bias: vec![], ins: n, outs: vocab },
            layers: (0..layers).map(|l| Layer::open(&w, &format!("model.layers.{l}"), n)).collect::<Result<_, _>>()?,
            norm: w.plain("model.norm.weight", &[n])?,
            turn: Turn::new(ROOM, D / 2, BASE),
            seed: seed ^ 0x9E37_79B9_7F4A_7C15,
            tmp: vec![],
        })
    }
    fn text(&self, ids: &[u32]) -> String {
        let b: Vec<u8> = ids.iter().flat_map(|i| self.words.bytes(*i).iter().copied()).collect();
        String::from_utf8_lossy(&b).trim_end_matches('\u{FFFD}').to_owned()
    }
    fn ids(&self, t: &str) -> Vec<u32> {
        self.words.encode(t, false)
    }

    /// Le début d'un échange, jusqu'à la réponse.
    fn turn(&self, orders: &str, user: &str) -> Vec<u32> {
        let mut v = vec![START];
        v.extend(self.ids(&format!("system\n# Instruction\n{orders}\n\n")));
        v.push(END);
        v.extend(self.ids("\n"));
        v.push(START);
        v.extend(self.ids(&format!("user\n{user}")));
        v.push(END);
        v.extend(self.ids("\n"));
        v.push(START);
        v.extend(self.ids("assistant\n"));
        v
    }
    /// La suite, avec la partition déjà décidée.
    fn thought(&self, head: &[u32], s: &Sheet) -> Vec<u32> {
        let mut v = head.to_vec();
        v.push(THINK);
        v.extend(self.ids(&format!("\n{}", yaml(s))));
        v.push(THOUGHT);
        v.extend(self.ids("\n\n"));
        v
    }

    /// Fait lire `ids` à un texte, en gardant le début s'il l'a déjà lu.
    fn sync(&mut self, pool: &Pool, s: &mut Stream, ids: &[u32], watch: Watch) -> Result<(), String> {
        if ids.len() > ROOM {
            return Err("Ces paroles sont trop longues.".into());
        }
        let same = s.ids.iter().zip(ids).take_while(|(a, b)| a == b).count();
        if same == ids.len() && same == s.ids.len() {
            return Ok(());
        }
        s.ids.truncate(same.min(ids.len() - 1));
        for part in ids[s.ids.len()..].chunks(AT_ONCE) {
            tell(watch, Event::Pulse)?;
            self.read(pool, &mut [s], &[part]);
        }
        Ok(())
    }

    /// Fait avancer plusieurs textes à la fois, chacun de ses mots.
    fn read(&mut self, pool: &Pool, lines: &mut [&mut Stream], ids: &[&[u32]]) {
        let n = self.n;
        // Pour chaque ligne du calcul : son texte et sa position.
        let mut rows_: Vec<(usize, usize)> = vec![];
        let mut x = vec![];
        for (l, (s, ids)) in lines.iter_mut().zip(ids).enumerate() {
            s.grow(self.layers.len(), s.ids.len() + ids.len());
            for id in *ids {
                rows_.push((l, s.ids.len()));
                s.ids.push(*id);
                let at = x.len();
                x.resize(at + n, 0.0);
                let rb = self.embed.ty.row_bytes(n);
                decode_fast(self.embed.ty, &self.embed.data()[*id as usize * rb..][..rb], &mut x[at..]);
            }
        }
        let t = rows_.len();
        let mut tmp = std::mem::take(&mut self.tmp);
        let mut y = vec![0.0; t * n];
        let (mut q, mut k, mut v) = (vec![0.0; t * HEADS * D], vec![0.0; t * SHARED * D], vec![0.0; t * SHARED * D]);
        for (i, l) in self.layers.iter().enumerate() {
            y.chunks_exact_mut(n).zip(x.chunks_exact(n)).for_each(|(y, x)| math::rms_norm(x, &l.norms[0], EPS, y));
            several(pool, &[&l.q, &l.k, &l.v], &y, &mut [&mut q, &mut k, &mut v], &mut tmp);
            for (r, (line, at)) in rows_.iter().enumerate() {
                let head = |x: &mut [f32], g: &[f32]| {
                    math::rms_scale(x, g, EPS);
                    self.turn.apply(*at, x);
                };
                q[r * HEADS * D..][..HEADS * D].chunks_exact_mut(D).for_each(|h| head(h, &l.own[0]));
                k[r * SHARED * D..][..SHARED * D].chunks_exact_mut(D).for_each(|h| head(h, &l.own[1]));
                let s = &mut lines[*line];
                for (to, from) in s.seen[i].iter_mut().zip([&k, &v]) {
                    for h in 0..SHARED {
                        let to = &mut to[(h * s.room + at) * D..][..D];
                        // SAFETY: F16C vérifié à l'ouverture ; `D` cases de chaque côté.
                        unsafe { to_f16(&from[(r * SHARED + h) * D..][..D], to.as_mut_ptr()) };
                    }
                }
            }
            let mut z = vec![0.0; t * HEADS * D];
            let (o, lines) = (Out(z.as_mut_ptr()), &*lines);
            pool.run(t * HEADS, |j| {
                let (r, h) = (j / HEADS, j % HEADS);
                let (line, at) = rows_[r];
                let s = &lines[line];
                let from = h * SHARED / HEADS * s.room * D;
                let [keys, values] = &s.seen[i];
                let (keys, values) = (&keys[from..][..(at + 1) * D], &values[from..][..(at + 1) * D]);
                let q = &q[j * D..][..D];
                // SAFETY: `D` valeurs de chaque côté ; chaque tâche écrit sa tête.
                unsafe {
                    let mut w: Vec<f32> = keys.chunks_exact(D).map(|k| dot_f16(k.as_ptr(), q.as_ptr(), D)).collect();
                    math::soften(&mut w, 1.0 / (D as f32).sqrt());
                    let o = o.slice(j * D, D);
                    w.iter().zip(values.chunks_exact(D)).filter(|(w, _)| **w > 1e-7).for_each(|(w, v)| axpy_f16(o, *w, v.as_ptr()));
                }
            });
            several(pool, &[&l.o], &z, &mut [&mut y], &mut tmp);
            math::add(&mut x, &y);
            y.chunks_exact_mut(n).zip(x.chunks_exact(n)).for_each(|(y, x)| math::rms_norm(x, &l.norms[1], EPS, y));
            let (mut a, mut b) = (vec![0.0; t * l.gate.outs], vec![0.0; t * l.gate.outs]);
            several(pool, &[&l.gate, &l.up], &y, &mut [&mut a, &mut b], &mut tmp);
            math::silu_mul(&mut a, &b);
            several(pool, &[&l.down], &a, &mut [&mut y], &mut tmp);
            math::add(&mut x, &y);
        }
        self.tmp = tmp;
        for (l, s) in lines.iter_mut().enumerate() {
            let r = rows_.iter().rposition(|r| r.0 == l).unwrap_or(0);
            s.last.resize(n, 0.0);
            math::rms_norm(&x[r * n..][..n], &self.norm, EPS, &mut s.last);
        }
    }

    /// Ce que vaut chaque mot de `which` après le dernier, pour chaque texte à la suite.
    fn scores(&mut self, pool: &Pool, lines: &[&Stream], which: Range<u32>) -> Vec<f32> {
        let (rb, outs) = (self.embed.ty.row_bytes(self.n), which.len());
        let x: Vec<f32> = lines.iter().flat_map(|s| s.last.iter().copied()).collect();
        let mut out = vec![0.0; lines.len() * outs];
        let p = self.embed.data()[which.start as usize * rb..which.end as usize * rb].as_ptr();
        math::mul(pool, &Mat { p, ty: self.embed.ty, ins: self.n, outs }, &x, &mut out, &mut self.tmp);
        out
    }

    /// Tire un mot de `which` ou de `more`.
    fn pick(&mut self, s: &Stream, which: Range<u32>, more: &[u32]) -> u32 {
        let pool = &Pool::new(1);
        let mut v = self.scores(pool, &[s], which.clone());
        for m in more {
            v.extend(self.scores(pool, &[s], *m..m + 1));
        }
        let i = draw(&mut v, 0.85, 0.9, &mut self.seed);
        if i < which.len() { which.start + i as u32 } else { more[i - which.len()] }
    }

    /// Choisit une des lignes proposées, mot après mot, et la rend.
    fn choose(&mut self, pool: &Pool, s: &mut Stream, before: &[u32], options: Vec<String>, watch: Watch) -> Result<String, String> {
        let mut left: Vec<(Vec<u32>, String)> = options.into_iter().map(|o| (self.ids(&o), o)).collect();
        let mut ids = before.to_vec();
        for at in 0.. {
            if left.len() == 1 {
                break;
            }
            let mut next: Vec<u32> = left.iter().filter_map(|l| l.0.get(at).copied()).collect();
            next.sort_unstable();
            next.dedup();
            let id = match next[..] {
                [] => break,
                [id] => id,
                _ => {
                    self.sync(pool, s, &ids, watch)?;
                    let mut v: Vec<f32> = next.iter().flat_map(|i| self.scores(pool, &[&*s], *i..i + 1)).collect();
                    next[draw(&mut v, 0.85, 0.9, &mut self.seed)]
                }
            };
            left.retain(|l| l.0.get(at) == Some(&id));
            ids.push(id);
        }
        Ok(left.swap_remove(0).1)
    }

    /// Décide de ce que `ask` laisse ouvert, dans l'ordre où le modèle a appris à le faire.
    #[allow(clippy::too_many_arguments)]
    fn fill(&mut self, pool: &Pool, s: &mut Stream, head: &[u32], ask: &Sheet, enrich: bool, longest: u32, watch: Watch) -> Result<Sheet, String> {
        let mut out = ask.clone();
        let mut head = head.to_vec();
        head.push(THINK);
        let mut said = "\n".to_owned();
        let one = |p: &mut Planner, s: &mut Stream, said: &mut String, name: &str, now: String, all: &mut dyn FnMut() -> Vec<String>, watch: Watch| {
            let line = if now.is_empty() {
                let ids = [&head[..], &p.ids(said)].concat();
                p.choose(pool, s, &ids, all().into_iter().map(|v| format!("{name}: {v}\n")).collect(), watch)?
            } else {
                format!("{name}: {now}\n")
            };
            said.push_str(&line);
            Ok::<_, String>(line[name.len() + 2..].trim_end().to_owned())
        };
        let number = |n: u32| if n == 0 { String::new() } else { n.to_string() };
        out.bpm = one(self, s, &mut said, "bpm", number(ask.bpm), &mut || (30..=300).map(|v| v.to_string()).collect(), watch)?.parse().unwrap_or(120);
        if enrich {
            let ids = [&head[..], &self.ids(&format!("{said}caption:"))].concat();
            let got = self.caption(pool, s, ids, watch)?;
            if !got.is_empty() {
                out.style = got;
            }
            said = format!("\n{}", yaml(&Sheet { bpm: out.bpm, style: out.style.clone(), ..Sheet::default() }));
        }
        out.secs = one(self, s, &mut said, "duration", number(ask.secs), &mut || (SHORTEST..=longest).map(|v| v.to_string()).collect(), watch)?.parse().unwrap_or(60);
        let keys = || KEYS.iter().flat_map(|k| ["", "#", "b"].map(|a| ["major", "minor"].map(|m| format!("{k}{a} {m}")))).flatten().collect();
        out.key = one(self, s, &mut said, "keyscale", ask.key.clone(), &mut { keys }, watch)?;
        out.language = one(self, s, &mut said, "language", ask.language.clone(), &mut || LANGUAGES.iter().map(|l| l.to_string()).collect(), watch)?;
        out.beat = one(self, s, &mut said, "timesignature", ask.beat.clone(), &mut || ["2", "3", "4", "6"].map(str::to_owned).to_vec(), watch)?;
        Ok(out)
    }

    /// La description détaillée : du texte libre, jusqu'à la rubrique suivante.
    fn caption(&mut self, pool: &Pool, s: &mut Stream, mut ids: Vec<u32>, watch: Watch) -> Result<String, String> {
        let from = ids.len();
        loop {
            self.sync(pool, s, &ids, watch)?;
            ids.push(self.pick(s, 0..VOID, &[THOUGHT]));
            let text = self.text(&ids[from..]);
            // Une ligne qui ne commence pas par une espace est la rubrique suivante.
            let next = text.match_indices('\n').find(|(i, _)| text[i + 1..].starts_with(|c: char| !c.is_whitespace())).map(|m| m.0);
            if next.is_some() || ids.last() == Some(&THOUGHT) || ids.len() - from > 400 {
                let text = &text[..next.unwrap_or(text.len())];
                return Ok(text.split_whitespace().collect::<Vec<_>>().join(" ").trim_matches(['\'', '"']).to_owned());
            }
        }
    }

    /// Complète la partition, puis écrit les notes.
    fn compose(&mut self, pool: &Pool, want: &Sheet, o: &Options, watch: Watch) -> Result<(Sheet, Vec<u32>), String> {
        const ORDERS: &str = "Generate audio semantic tokens based on the given conditions:";
        let head = |p: &Planner, s: &Sheet| p.turn(ORDERS, &format!("# Caption\n{}\n\n# Lyric\n{}\n", s.style, s.lyrics));
        let mut with = Stream::default();
        let ids = head(self, want);
        let sheet = self.fill(pool, &mut with, &ids, want, o.enrich, o.longest, watch)?;
        tell(watch, Event::Sheet(&sheet))?;

        let many = sheet.secs as usize * PER_SECOND / PER_NOTE;
        let ids = self.thought(&head(self, &sheet), &sheet);
        self.sync(pool, &mut with, &ids, watch)?;
        let mut without = Stream::default();
        // Sans consigne ni réflexion : une page vide, comme à l'apprentissage.
        let mut empty = self.turn(ORDERS, "");
        empty.push(THINK);
        empty.extend(self.ids("\n\n"));
        empty.push(THOUGHT);
        empty.extend(self.ids("\n\n"));
        self.sync(pool, &mut without, &empty, watch)?;
        if ids.len() + many > ROOM {
            return Err("Ces paroles sont trop longues pour cette durée.".into());
        }

        let mut notes = Vec::with_capacity(many);
        while notes.len() < many {
            let v = self.scores(pool, &[&with, &without], NOTE..NOTE + NOTES as u32);
            let end = self.scores(pool, &[&with, &without], END..END + 1);
            let (a, b) = v.split_at(NOTES);
            let push = |a: f32, b: f32| b + 2.0 * (a - b);
            let mut v: Vec<f32> = a.iter().zip(b).map(|(a, b)| push(*a, *b)).collect();
            // Une fin trop précoce laisserait la chanson en suspens.
            if notes.len() * 10 >= many * 9 {
                v.push(push(end[0], end[1]));
            }
            let i = draw(&mut v, 0.85, 0.9, &mut self.seed);
            if i == NOTES {
                break;
            }
            notes.push(i as u32);
            tell(watch, Event::Notes(notes.len(), many))?;
            let id = [NOTE + i as u32];
            self.read(pool, &mut [&mut with, &mut without], &[&id, &id]);
        }
        Ok((sheet, notes))
    }
}

/// Tire une valeur au sort selon son score, parmi les plus probables dont la somme atteint `top`.
fn draw(v: &mut [f32], heat: f32, top: f32, seed: &mut u64) -> usize {
    let max = v.iter().copied().fold(f32::MIN, f32::max);
    let mut all = 0f64;
    let mut best: Vec<(f32, usize)> = vec![];
    for (i, v) in v.iter().enumerate() {
        let d = (v - max) / heat;
        if d > -16.0 {
            let p = d.exp();
            all += p as f64;
            best.push((p, i));
        }
    }
    best.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
    let mut sum = 0f64;
    let keep = best.iter().position(|b| { sum += b.0 as f64; sum >= top as f64 * all }).map_or(best.len(), |i| i + 1);
    best.truncate(keep);
    *seed = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *seed;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    let r = ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64;
    let mut left = r * best.iter().map(|b| b.0 as f64).sum::<f64>();
    for (p, i) in &best {
        left -= *p as f64;
        if left <= 0.0 {
            return *i;
        }
    }
    best.first().map_or(0, |b| b.1)
}

/// La partition comme le modèle l'a apprise : lignes repliées après la 80e colonne.
fn yaml(s: &Sheet) -> String {
    let mut out = String::new();
    let mut line = |k: &str, v: &str| {
        if !v.is_empty() && v != "0" {
            out.push_str(&format!("{k}: {v}\n"));
        }
    };
    line("bpm", &s.bpm.to_string());
    let mut col = "caption:".len();
    let mut style = String::new();
    for (i, w) in s.style.split_whitespace().enumerate() {
        if col > 80 {
            style.push_str("\n  ");
            col = 2;
        } else {
            style.push_str(if i > 0 { " " } else { "" });
            col += 1;
        }
        style.push_str(w);
        col += w.len();
    }
    line("caption", &style);
    line("duration", &s.secs.to_string());
    line("keyscale", &s.key);
    line("language", &s.language);
    line("timesignature", &s.beat);
    out
}

fn words(w: &Weights) -> Result<Tokenizer, String> {
    Ok(Tokenizer::new(&w.g)?.one_digit())
}
fn shape_ok(w: &Weights, k: &str) -> Result<bool, String> {
    let int = |s: &str| w.int(&format!("{k}.{s}"));
    Ok(int("attention.head_count")? == HEADS && int("attention.head_count_kv")? == SHARED && int("attention.key_length")? == D && (w.float(&format!("{k}.rope.freq_base"))? - BASE).abs() < 1.0)
}

// ---------------------------------------------------------------- des notes et du texte aux consignes du rendu

const HIDDEN: usize = 2048;

/// Chaque note porte six réglages de 8 ou 5 crans, et devient cinq images de son.
fn notes_to_frames(w: &Weights, pool: &Pool, notes: &[u32]) -> Result<Vec<f32>, String> {
    let mut x = Vec::with_capacity(notes.len() * 6);
    for n in notes {
        let mut n = *n as usize;
        for l in [8, 8, 8, 5, 5, 5] {
            x.push((n % l) as f32 / ((l - 1) as f32 / 2.0) - 1.0);
            n /= l;
        }
    }
    let (mut y, mut z) = (vec![], vec![]);
    w.linear("tokenizer.quantizer.project_out", 6, HIDDEN)?.wide(pool, &x, &mut y);
    w.linear("detokenizer.embed_tokens", HIDDEN, HIDDEN)?.wide(pool, &y, &mut z);
    let place = w.plain("detokenizer.special_tokens", &[HIDDEN, PER_NOTE])?;
    let mut x = Vec::with_capacity(z.len() * PER_NOTE);
    for r in z.chunks_exact(HIDDEN) {
        x.extend(place.chunks_exact(HIDDEN).flat_map(|p| r.iter().zip(p).map(|(a, b)| a + b)));
    }
    let turn = Turn::new(PER_NOTE, D / 2, BASE);
    for l in 0..2 {
        Layer::open(w, &format!("detokenizer.layers.{l}"), HIDDEN)?.run(pool, &mut x, &turn, &|i| i % PER_NOTE, &|i| i / PER_NOTE * PER_NOTE..(i / PER_NOTE + 1) * PER_NOTE);
    }
    norm_to(pool, &x, &w.plain("detokenizer.norm.weight", &[HIDDEN])?, &[], EPS, &mut y);
    w.linear("detokenizer.proj_out", HIDDEN, IO)?.wide(pool, &y, &mut z);
    Ok(z)
}

/// Ce que le rendu regarde : les paroles, le timbre, puis la description.
fn conditions(f: &Files, w: &Weights, pool: &Pool, s: &Sheet, watch: Watch) -> Result<Vec<f32>, String> {
    let t = Weights::open(&f.text)?;
    let int = |k: &str| t.int(&format!("acestep-text-enc.{k}"));
    let (n, layers, vocab) = (int("embedding_length")?, int("block_count")?, int("vocab_size")?);
    if !shape_ok(&t, "acestep-text-enc")? || !shape_ok(w, "acestep-dit")? || w.int("acestep.text_hidden_dim")? != n || layers > 64 {
        return Err(format!("{} : forme inconnue.", t.name));
    }
    let words = words(&t)?;
    let or = |v: String, no: &str| if v.is_empty() || v == "0" { no.to_owned() } else { v };
    let text = format!(
        "# Instruction\nGenerate audio semantic tokens based on the given conditions:\n\n# Caption\n{}\n\n# Metas\n- bpm: {}\n- timesignature: {}\n- keyscale: {}\n- duration: {} seconds\n",
        s.style,
        or(s.bpm.to_string(), "N/A"),
        or(s.beat.clone(), "N/A"),
        or(s.key.clone(), "N/A"),
        s.secs
    );
    let lyric = format!("# Languages\n{}\n\n# Lyric\n{}", or(s.language.clone(), "unknown"), s.lyrics);
    let mut text = words.encode(&text, false);
    text.push(VOID);
    text.extend(words.encode("\n", false));
    text.push(VOID);
    let mut lyric = words.encode(&lyric, false);
    lyric.extend([VOID, VOID]);
    let embed = |ids: &[u32]| -> Result<Vec<f32>, String> {
        let mut out = vec![0.0; ids.len() * n];
        for (id, o) in ids.iter().zip(out.chunks_exact_mut(n)) {
            let (ty, b) = t.raw("embed_tokens.weight", &[n, vocab], *id as usize..*id as usize + 1)?;
            decode_fast(ty, &b, o);
        }
        Ok(out)
    };

    let mut x = embed(&text)?;
    let turn = Turn::new(text.len().max(lyric.len()), D / 2, BASE);
    for l in 0..layers {
        tell(watch, Event::Pulse)?;
        Layer::open(&t, &format!("layers.{l}"), n)?.run(pool, &mut x, &turn, &|i| i, &|i| 0..i + 1);
    }
    let mut y = vec![];
    norm_to(pool, &x, &t.plain("norm.weight", &[n])?, &[], EPS, &mut y);
    let mut text = vec![];
    w.linear("encoder.text_projector", n, HIDDEN)?.wide(pool, &y, &mut text);

    let mut stack = |at: &str, ins: usize, depth: usize, x: &[f32], cls: bool| -> Result<Vec<f32>, String> {
        let mut y = if cls { w.plain(&format!("{at}.special_token"), &[HIDDEN])? } else { vec![] };
        let mut z = vec![];
        w.linear(&format!("{at}.embed_tokens"), ins, HIDDEN)?.wide(pool, x, &mut z);
        y.extend_from_slice(&z);
        let many = y.len() / HIDDEN;
        let turn = Turn::new(many, D / 2, BASE);
        for l in 0..depth {
            tell(watch, Event::Pulse)?;
            // Une couche sur deux ne regarde qu'à 128 mots autour d'elle.
            let reach = if l % 2 == 0 { 128 } else { many };
            Layer::open(w, &format!("{at}.layers.{l}"), HIDDEN)?.run(pool, &mut y, &turn, &|i| i, &|i| i.saturating_sub(reach)..(i + reach + 1).min(many));
        }
        norm_to(pool, &y, &w.plain(&format!("{at}.norm.weight"), &[HIDDEN])?, &[], EPS, &mut z);
        Ok(z)
    };
    let mut out = stack("encoder.lyric_encoder", n, w.int("acestep.num_lyric_encoder_hidden_layers")?, &embed(&lyric)?, false)?;
    // Le timbre est celui d'une image de silence : un enregistrement donné ici ne change presque pas la voix, mesure faite.
    let calm = w.plain_lines("silence_latent", IO, 1)?;
    let timbre = stack("encoder.timbre_encoder", IO, w.int("acestep.num_timbre_encoder_hidden_layers")?, &calm, w.g.int("acestep.encoder_hidden_size").is_some_and(|n| n > 0))?;
    out.extend_from_slice(&timbre[..HIDDEN]);
    out.extend_from_slice(&text);
    Ok(out)
}

// ---------------------------------------------------------------- le rendu

struct Block {
    /// Six réglages de `n` valeurs auxquels s'ajoute l'instant : décalage, échelle et porte, pour l'attention puis le reste.
    base: Vec<f32>,
    norms: [Vec<f32>; 3],
    own: [Vec<f32>; 2],
    ask: Vec<f32>,
    mine: [Linear; 4],
    q: Linear,
    text_out: Linear,
    gate: Linear,
    up: Linear,
    down: Linear,
    text: Keys,
}
struct Denoiser {
    n: usize,
    reach: usize,
    /// Pour l'instant, puis pour l'écart à l'instant de référence, toujours nul ici.
    time: [[Linear; 3]; 2],
    enter: Linear,
    exit: Linear,
    last: Vec<f32>,
    base: Vec<f32>,
    blocks: Vec<Block>,
    turn: Turn,
}

/// Une couche en flottants à partir de ses valeurs.
fn floats(w: Vec<f32>, bias: Vec<f32>, ins: usize, outs: usize) -> Linear {
    Linear { ty: Ty::F32, all: Arc::new(w.iter().flat_map(|v| v.to_le_bytes()).collect()), at: 0, bias, ins, outs }
}

impl Denoiser {
    fn open(w: &Weights, pool: &Pool, cross: &[f32], t: usize, watch: Watch) -> Result<Denoiser, String> {
        let int = |k: &str| w.int(&format!("acestep-dit.{k}"));
        let (n, depth) = (int("embedding_length")?, int("block_count")?);
        let known = w.int("acestep.in_channels")? == 3 * IO && w.int("acestep.audio_acoustic_hidden_dim")? == IO && w.int("acestep.patch_size")? == 2;
        if !known || depth > 64 || t % 2 != 0 {
            return Err(format!("{} : forme inconnue.", w.name));
        }
        let mut text = vec![];
        w.linear("decoder.condition_embedder", HIDDEN, n)?.wide(pool, cross, &mut text);
        let mut blocks = vec![];
        let (mut k, mut v) = (vec![], vec![]);
        for l in 0..depth {
            tell(watch, Event::Pulse)?;
            let at = |s: &str| format!("decoder.layers.{l}.{s}");
            let gain = |s: &str, n| w.plain(&at(&format!("{s}.weight")), &[n]);
            let lin = |s: &str, a, b| w.linear(&at(s), a, b);
            lin("cross_attn.k_proj", n, SHARED * D)?.wide(pool, &text, &mut k);
            lin("cross_attn.v_proj", n, SHARED * D)?.wide(pool, &text, &mut v);
            let own = gain("cross_attn.k_norm", D)?;
            rows(pool, &mut k, SHARED * D, |_, r| r.chunks_exact_mut(D).for_each(|h| math::rms_scale(h, &own, EPS)));
            let mut keys = Keys::default();
            keys.set(pool, &k, &v, SHARED * D, SHARED, D);
            let wide = w.g.tensors.get(&at("mlp.up_proj.weight")).and_then(|t| t.dims.get(1)).copied().ok_or("Modèle de chanson incomplet.")?;
            blocks.push(Block {
                base: w.plain(&at("scale_shift_table"), &[n, 6])?,
                norms: [gain("self_attn_norm", n)?, gain("cross_attn_norm", n)?, gain("mlp_norm", n)?],
                own: [gain("self_attn.q_norm", D)?, gain("self_attn.k_norm", D)?],
                ask: gain("cross_attn.q_norm", D)?,
                mine: [
                    lin("self_attn.q_proj", n, HEADS * D)?,
                    lin("self_attn.k_proj", n, SHARED * D)?,
                    lin("self_attn.v_proj", n, SHARED * D)?,
                    lin("self_attn.o_proj", HEADS * D, n)?,
                ],
                q: lin("cross_attn.q_proj", n, HEADS * D)?,
                text_out: lin("cross_attn.o_proj", HEADS * D, n)?,
                gate: lin("mlp.gate_proj", n, wide)?,
                up: lin("mlp.up_proj", n, wide)?,
                down: lin("mlp.down_proj", wide, n)?,
                text: keys,
            });
        }
        // Deux images entrent et sortent ensemble : les poids rangés par canal le sont ici par image.
        let pair = |k: &str, c: usize| Ok::<_, String>(w.plain(&format!("decoder.{k}.1.weight"), &[2, c, n])?);
        let raw = pair("proj_in", 3 * IO)?;
        let enter = raw.chunks_exact(6 * IO).flat_map(|r| (0..6 * IO).map(|j| r[j % (3 * IO) * 2 + j / (3 * IO)])).collect();
        let raw = pair("proj_out", IO)?;
        let exit = (0..2 * IO).flat_map(|j| raw.chunks_exact(2 * IO).map(move |r| r[j % IO * 2 + j / IO])).collect();
        let bias = w.plain("decoder.proj_out.1.bias", &[IO])?;
        let time = |k: &str| Ok::<_, String>([w.linear(&format!("decoder.{k}.linear_1"), 256, n)?, w.linear(&format!("decoder.{k}.linear_2"), n, n)?, w.linear(&format!("decoder.{k}.time_proj"), n, 6 * n)?]);
        Ok(Denoiser {
            n,
            reach: w.int("acestep.sliding_window")?,
            time: [time("time_embed")?, time("time_embed_r")?],
            enter: floats(enter, w.plain("decoder.proj_in.1.bias", &[n])?, 6 * IO, n),
            exit: floats(exit, [&bias[..], &bias].concat(), n, 2 * IO),
            last: w.plain("decoder.norm_out.weight", &[n])?,
            base: w.plain("decoder.scale_shift_table", &[n, 2])?,
            blocks,
            turn: Turn::new(t / 2, D / 2, BASE),
        })
    }

    /// La direction du rendu à l'instant `time`. `None` si `go` a demandé l'arrêt.
    fn run(&self, pool: &Pool, heard: &[f32], x: &[f32], time: f32, go: &mut dyn FnMut() -> bool) -> Option<Vec<f32>> {
        let n = self.n;
        let [mut y, mut q, mut k, mut v] = [const { Vec::new() }; 4];
        let (mut now, mut all) = (vec![0.0; n], vec![0.0; 6 * n]);
        for (layers, t) in self.time.iter().zip([time, 0.0]) {
            let wave = |i: usize| t * 1000.0 * (-(10_000f32.ln()) * (i % 128) as f32 / 128.0).exp();
            let wave: Vec<f32> = (0..256).map(|i| if i < 128 { wave(i).cos() } else { wave(i).sin() }).collect();
            let ones = vec![1.0; n];
            layers[0].wide(pool, &wave, &mut y);
            math::silu_mul(&mut y, &ones);
            layers[1].wide(pool, &y, &mut q);
            math::add(&mut now, &q);
            math::silu_mul(&mut q, &ones);
            layers[2].wide(pool, &q, &mut y);
            math::add(&mut all, &y);
        }

        let mut near = Vec::with_capacity(x.len() * 3);
        for (h, x) in heard.chunks_exact(IO).zip(x.chunks_exact(IO)) {
            near.extend_from_slice(h);
            near.extend([1.0; IO]);
            near.extend_from_slice(x);
        }
        let mut x = vec![];
        self.enter.wide(pool, &near, &mut x);
        let t = x.len() / n;
        for (i, b) in self.blocks.iter().enumerate() {
            if !go() {
                return None;
            }
            let mut set = b.base.clone();
            math::add(&mut set, &all);
            let set: Vec<&mut [f32]> = set.chunks_exact_mut(n).collect();
            let [ha, sa, ga, hf, sf, gf] = <[&mut [f32]; 6]>::try_from(set).ok()?;
            // `norme * (1 + échelle) + décalage` : le gain de la norme et l'échelle se confondent.
            for (s, norm) in [(&mut *sa, &b.norms[0]), (&mut *sf, &b.norms[2])] {
                s.iter_mut().zip(norm).for_each(|(s, n)| *s = (*s + 1.0) * n);
            }
            norm_to(pool, &x, sa, ha, EPS, &mut y);
            b.mine[0].wide(pool, &y, &mut q);
            b.mine[1].wide(pool, &y, &mut k);
            b.mine[2].wide(pool, &y, &mut v);
            place(pool, &mut q, HEADS, &b.own[0], &self.turn, &|i| i);
            place(pool, &mut k, SHARED, &b.own[1], &self.turn, &|i| i);
            let reach = if i % 2 == 0 { self.reach } else { t };
            attend(pool, &q, &k, &v, HEADS, SHARED, D, |i| i.saturating_sub(reach)..(i + reach + 1).min(t), &mut y);
            b.mine[3].wide(pool, &y, &mut q);
            rows(pool, &mut x, n, |i, r| math::add_mul(r, &q[i * n..][..n], ga));

            norm_to(pool, &x, &b.norms[1], &[], EPS, &mut y);
            b.q.wide(pool, &y, &mut q);
            rows(pool, &mut q, HEADS * D, |_, r| r.chunks_exact_mut(D).for_each(|h| math::rms_scale(h, &b.ask, EPS)));
            b.text.shared(pool, &q, HEADS * D, HEADS, &mut y, |s| math::soften(s, 1.0 / (D as f32).sqrt()));
            b.text_out.wide(pool, &y, &mut q);
            math::add(&mut x, &q);

            norm_to(pool, &x, sf, hf, EPS, &mut y);
            gate(pool, &b.gate, &b.up, &b.down, &y, [&mut q, &mut k, &mut v]);
            rows(pool, &mut x, n, |i, r| math::add_mul(r, &v[i * n..][..n], gf));
        }
        let (mut shift, mut scale) = (self.base[..n].to_vec(), self.base[n..].to_vec());
        math::add(&mut shift, &now);
        math::add(&mut scale, &now);
        scale.iter_mut().zip(&self.last).for_each(|(s, n)| *s = (*s + 1.0) * n);
        norm_to(pool, &x, &scale, &shift, EPS, &mut y);
        self.exit.wide(pool, &y, &mut v);
        Some(v)
    }
}

// ---------------------------------------------------------------- du latent au son

/// Convolution : chaque ligne sortie combine `taps` lignes d'entrée. Les poids sont rangés pour le calcul.
struct Conv {
    w: Vec<f32>,
    bias: Vec<f32>,
    ins: usize,
    outs: usize,
    /// Places des lignes lues, par rapport à celle de la sortie.
    taps: Vec<isize>,
}
impl Conv {
    /// `many` lignes de sortie ; ce qui manque autour de `x` vaut zéro.
    fn run(&self, pool: &Pool, x: &[f32], many: usize, out: &mut Vec<f32>) {
        let (n, k) = (self.ins, self.taps.len());
        let t = (x.len() / n) as isize;
        out.resize(many * self.outs, 0.0);
        let part = many.div_ceil(pool.threads() * 4).clamp(6, 96).next_multiple_of(6);
        let o = Out(out.as_mut_ptr());
        thread_local!(static NEAR: RefCell<Vec<f32>> = const { RefCell::new(Vec::new()) });
        pool.run(many.div_ceil(part), |i| {
            let from = i * part;
            let here = part.min(many - from);
            NEAR.with_borrow_mut(|near| {
                near.resize(here * k * n, 0.0);
                for (r, near) in near.chunks_exact_mut(k * n).enumerate() {
                    for (tap, near) in self.taps.iter().zip(near.chunks_exact_mut(n)) {
                        let at = (from + r) as isize + tap;
                        if (0..t).contains(&at) { near.copy_from_slice(&x[at as usize * n..][..n]) } else { near.fill(0.0) }
                    }
                }
                // SAFETY: chaque tâche écrit ses lignes ; `block` vérifie la matrice de droite.
                unsafe {
                    block(near.as_ptr(), k * n, here, Right::Ready(&self.w), k * n, 0..self.outs, o.at(from * self.outs), self.outs);
                    if !self.bias.is_empty() {
                        o.slice(from * self.outs, here * self.outs).chunks_exact_mut(self.outs).for_each(|r| math::add(r, &self.bias));
                    }
                }
            });
        });
    }
}

type Snake = [Vec<f32>; 2];
struct Unit {
    snakes: [Snake; 2],
    wide: Conv,
    mix: Conv,
}
struct Stage {
    snake: Snake,
    /// Étire le temps `step` fois.
    up: Conv,
    step: usize,
    units: Vec<Unit>,
    /// Lignes utiles de chaque côté de la fenêtre après l'étirement.
    margin: usize,
}
struct Decoder {
    enter: Conv,
    margin: usize,
    stages: Vec<Stage>,
    snake: Snake,
    exit: Conv,
}

/// Lit une couche dont la force et la direction sont rangées à part. `[taille, a, b]` : chaque groupe de `taille * a`
/// valeurs a sa force.
fn strong(w: &Weights, k: &str, dims: [usize; 3]) -> Result<Vec<f32>, String> {
    let g = w.plain(&format!("{k}.weight_g"), &[1, 1, dims[2]])?;
    let mut v = w.plain(&format!("{k}.weight_v"), &dims)?;
    for (v, g) in v.chunks_exact_mut(dims[0] * dims[1]).zip(g) {
        let k = g / (v.iter().map(|v| v * v).sum::<f32>().sqrt() + 1e-12);
        v.iter_mut().for_each(|v| *v *= k);
    }
    Ok(v)
}

impl Conv {
    /// `size` places espacées de `gap`, centrées sur la ligne calculée.
    fn open(w: &Weights, k: &str, size: usize, gap: isize, ins: usize, outs: usize) -> Result<Conv, String> {
        let v = strong(w, k, [size, ins, outs])?;
        // La valeur `(sortie, entrée, place)` va en `(sortie, place, entrée)`.
        let mut turned = vec![0.0; v.len()];
        for (o, r) in turned.chunks_exact_mut(size * ins).enumerate() {
            r.iter_mut().enumerate().for_each(|(i, r)| *r = v[(o * ins + i % ins) * size + i / ins]);
        }
        let mut near = vec![0.0; ready_len(size * ins, outs)];
        ready(&turned, size * ins, 1, size * ins, outs, &mut near);
        let bias = format!("{k}.bias");
        let bias = if w.has(&bias) { w.plain(&bias, &[outs])? } else { vec![] };
        Ok(Conv { w: near, bias, ins, outs, taps: (0..size as isize).map(|t| (t - size as isize / 2) * gap).collect() })
    }
}
fn snake(w: &Weights, k: &str, n: usize) -> Result<Snake, String> {
    let a = w.plain(&format!("{k}.alpha"), &[1, n, 1])?;
    let b = w.plain(&format!("{k}.beta"), &[1, n, 1])?;
    Ok([a.iter().map(|v| v.exp()).collect(), b.iter().map(|v| (-v).exp()).collect()])
}
fn slither(pool: &Pool, x: &mut [f32], s: &Snake) {
    rows(pool, x, s[0].len(), |_, r| math::snake(r, &s[0], &s[1]));
}
impl Unit {
    fn three(w: &Weights, at: &str, n: usize) -> Result<Vec<Unit>, String> {
        let one = |(i, gap): (usize, isize)| {
            let at = format!("{at}.res_unit{}", i + 1);
            Ok(Unit {
                snakes: [snake(w, &format!("{at}.snake1"), n)?, snake(w, &format!("{at}.snake2"), n)?],
                wide: Conv::open(w, &format!("{at}.conv1"), 7, gap, n, n)?,
                mix: Conv::open(w, &format!("{at}.conv2"), 1, 1, n, n)?,
            })
        };
        [1, 3, 9].into_iter().enumerate().map(one).collect()
    }
    fn run(&self, pool: &Pool, x: &mut [f32], [y, z]: [&mut Vec<f32>; 2]) {
        let t = x.len() / self.mix.ins;
        y.clear();
        y.extend_from_slice(x);
        slither(pool, y, &self.snakes[0]);
        self.wide.run(pool, y, t, z);
        slither(pool, z, &self.snakes[1]);
        self.mix.run(pool, z, t, y);
        math::add(x, y);
    }
}

impl Decoder {
    fn open(p: &Path) -> Result<Decoder, String> {
        let w = Weights::open(p)?;
        if w.g.arch() != "acestep-vae" {
            return Err(format!("{} : forme inconnue.", w.name));
        }
        let mut stages = vec![];
        for (i, (step, ins, outs)) in [(10, 2048, 1024), (6, 1024, 512), (4, 512, 256), (4, 256, 128), (2, 128, 128)].into_iter().enumerate() {
            let at = format!("decoder.block.{i}");
            // Étirer revient à une convolution de deux lignes, la courante et la précédente, qui en rend `step` d'un coup.
            let v = strong(&w, &format!("{at}.conv_t1"), [2 * step, outs, ins])?;
            let mut turned = vec![0.0; v.len()];
            for (o, r) in turned.chunks_exact_mut(2 * ins).enumerate() {
                let (j, c) = (o / outs, o % outs);
                r.iter_mut().enumerate().for_each(|(i, r)| *r = v[(i % ins * outs + c) * 2 * step + j + i / ins * step]);
            }
            let mut near = vec![0.0; ready_len(2 * ins, step * outs)];
            ready(&turned, 2 * ins, 1, 2 * ins, step * outs, &mut near);
            let bias = w.plain(&format!("{at}.conv_t1.bias"), &[outs])?.repeat(step);
            stages.push(Stage {
                snake: snake(&w, &format!("{at}.snake1"), ins)?,
                up: Conv { w: near, bias, ins, outs: step * outs, taps: vec![0, -1] },
                step,
                units: Unit::three(&w, &at, outs)?,
                margin: 0,
            });
        }
        // De la fin vers le début : ce que chaque étage doit voir autour de la fenêtre pour un résultat exact.
        let mut need = 3;
        for s in stages.iter_mut().rev() {
            s.margin = need + 3 * (1 + 3 + 9);
            need = s.margin.div_ceil(s.step) + 1;
        }
        Ok(Decoder {
            enter: Conv::open(&w, "decoder.conv1", 7, 1, IO, 2048)?,
            margin: need + 3,
            stages,
            snake: snake(&w, "decoder.snake1", 128)?,
            exit: Conv::open(&w, "decoder.conv2", 7, 1, 128, 2)?,
        })
    }

    /// Ajoute à `out` le son des images `want`, identique à celui d'un calcul d'un seul tenant.
    fn run(&self, pool: &Pool, z: &[f32], want: Range<usize>, out: &mut Vec<f32>) {
        let total = z.len() / IO;
        let (mut from, to) = (want.start.saturating_sub(self.margin), (want.end + self.margin).min(total));
        let (mut x, mut y, mut near, mut wide) = (vec![], vec![], vec![], 1);
        self.enter.run(pool, &z[from * IO..to * IO], to - from, &mut x);
        for s in &self.stages {
            slither(pool, &mut x, &s.snake);
            let t = x.len() / s.up.ins;
            s.up.run(pool, &x, t + 1, &mut y);
            let n = s.up.outs / s.step;
            wide *= s.step;
            // On ne garde que la fenêtre et sa marge.
            let start = (want.start * wide).saturating_sub(s.margin).max(from * s.step);
            let end = (want.end * wide + s.margin).min((from + t) * s.step);
            let skip = s.step / 2 + start - from * s.step;
            x.clear();
            x.extend_from_slice(&y[skip * n..(skip + end - start) * n]);
            from = start;
            for u in &s.units {
                u.run(pool, &mut x, [&mut y, &mut near]);
            }
        }
        slither(pool, &mut x, &self.snake);
        self.exit.run(pool, &x, x.len() / 128, &mut y);
        out.extend_from_slice(&y[(want.start * wide - from) * 2..][..want.len() * wide * 2]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_goes_from_noise_to_sound() {
        let s = schedule(8);
        assert_eq!((s[0], s[8], s.len()), (1.0, 0.0, 9));
        assert!((s[4] - 0.75).abs() < 1e-6 && s.windows(2).all(|w| w[0] > w[1]));
    }

    #[test]
    fn sheet_is_written_as_learnt() {
        let s = Sheet { style: "mot ".repeat(30), secs: 60, bpm: 120, key: "C major".into(), language: "fr".into(), beat: "4".into(), ..Sheet::default() };
        let y = yaml(&s);
        assert!(y.starts_with("bpm: 120\ncaption: mot mot") && y.ends_with("\nduration: 60\nkeyscale: C major\nlanguage: fr\ntimesignature: 4\n"));
        assert!(y.contains("\n  mot") && y.lines().all(|l| l.len() < 90));
        assert_eq!(yaml(&Sheet::default()), "");
    }

    #[test]
    fn lyrics_are_found_after_the_language() {
        assert_eq!(lyrics_of("# Languages\nfr\n\n# Lyric\n[Verse]\nBonjour\n"), "[Verse]\nBonjour");
        assert_eq!(lyrics_of("# Langu"), "");
        assert_eq!(lyrics_of("[Verse]\nBonjour"), "[Verse]\nBonjour");
    }

    #[test]
    fn draw_keeps_to_the_likely_ones() {
        let mut seed = 5;
        let mut seen = [0; 4];
        for _ in 0..2000 {
            seen[draw(&mut [2.0, 2.0, -3.0, f32::NEG_INFINITY], 1.0, 0.9, &mut seed)] += 1;
        }
        assert!(seen[0] > 800 && seen[1] > 800 && seen[2] == 0 && seen[3] == 0, "{seen:?}");
    }

    /// Étirer par `Conv` donne la convolution transposée habituelle.
    #[test]
    fn convolution_reads_its_neighbours() {
        let (ins, outs) = (3, 5);
        let plain: Vec<f32> = (0..2 * ins * outs).map(|i| (i as f32 * 0.9).sin()).collect();
        let mut w = vec![0.0; ready_len(2 * ins, outs)];
        ready(&plain, 2 * ins, 1, 2 * ins, outs, &mut w);
        let c = Conv { w, bias: vec![1.0; outs], ins, outs, taps: vec![0, -1] };
        let x: Vec<f32> = (0..50 * ins).map(|i| (i as f32 * 0.4).cos()).collect();
        let mut out = vec![];
        c.run(&Pool::new(3), &x, 51, &mut out);
        for (i, o) in out.iter().enumerate() {
            let (t, r) = (i / outs, i % outs);
            let at = |t: Option<usize>, j: usize| t.filter(|t| *t < 50).map_or(0.0, |t| x[t * ins + j]);
            let want = 1.0 + (0..ins).map(|j| at(Some(t), j) * plain[r * 2 * ins + j] + at(t.checked_sub(1), j) * plain[r * 2 * ins + ins + j]).sum::<f32>();
            assert!((o - want).abs() < 1e-4, "{i}");
        }
    }
}
