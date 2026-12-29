//! Ce que la lecture à voix haute partage entre l'application de bureau et celles des téléphones : les voix livrées,
//! la façon de dire, et le fichier qui s'écrit pendant que la parole se calcule.

use crate::script::{MOODS, Piece};
use crate::speak::{Line, RATE, Speaker, VOICE};
use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

/// Une voix livrée : nom, description, numéro de son empreinte, nuances qui la font.
pub struct Stock {
    pub name: &'static str,
    pub what: &'static str,
    pub print: usize,
    pub tints: &'static [(&'static str, f32)],
}
const fn stock(name: &'static str, what: &'static str, print: usize, tints: &'static [(&'static str, f32)]) -> Stock {
    Stock { name, what, print, tints }
}
pub const STOCKS: &[Stock] = &[
    stock("Louise", "femme, français", 0, &[("identity.gender", 2.0)]),
    stock("Gaspard", "homme, français", 0, &[]),
    stock("Armand", "homme, français, grave", 0, &[("identity.age", 1.5), ("pitch.pitch", -1.0)]),
    stock("Ginevra", "femme, italien", 1, &[]),
    stock("Ximena", "femme, espagnol", 2, &[]),
    stock("Rodrigo", "homme, espagnol", 3, &[]),
    stock("Thiago", "homme, portugais", 4, &[]),
    stock("Liesel", "femme, allemand", 5, &[]),
    stock("Savannah", "femme, anglais", 6, &[]),
    stock("Imogen", "femme, anglais britannique", 7, &[]),
    stock("Thaddeus", "homme, anglais, présentateur", 8, &[]),
    stock("Rupert", "homme, anglais britannique", 9, &[]),
];

/// Comment lire : vitesse (1 : naturelle), intonation (de -1 à 1), façon de dire et sa force.
#[derive(Clone, Debug, PartialEq)]
pub struct How {
    pub speed: f32,
    pub tone: f32,
    pub mood: Option<usize>,
    pub force: f32,
}
impl Default for How {
    fn default() -> Self {
        How { speed: 1.0, tone: 0.0, mood: None, force: 1.0 }
    }
}

/// L'empreinte d'une voix, telle qu'un fichier la range.
pub fn floats(b: &[u8]) -> Option<Vec<f32>> {
    let b = &b[b.len().checked_sub(VOICE * 4)?..];
    Some(b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()).filter(|v: &Vec<f32>| v.iter().all(|x| x.is_finite()))
}

/// Dit un morceau avec cette empreinte et ses nuances. `out` reçoit le son sans les silences du début et de la fin.
pub fn say(speaker: &Speaker, print: &[f32], tints: &[(String, f32)], p: &Piece, how: &How, out: &mut dyn FnMut(&[f32]) -> bool) -> Result<(), String> {
    let mood = |m: usize| MOODS[m].tints.iter().map(|t| (t.0.to_owned(), t.1 * how.force)).collect::<Vec<_>>();
    let mut tints = tints.to_vec();
    if how.tone != 0.0 {
        tints.push(("pitch.pitch_range".into(), how.tone * 2.0));
        tints.push(("expressive.expressive".into(), how.tone * 6.0));
    }
    tints.extend(p.mood.or(how.mood.filter(|_| p.spans.is_empty())).into_iter().flat_map(mood));
    let speed = how.speed * p.speed;
    let line = Line {
        text: p.text.clone(),
        rate: (speed != 1.0).then_some(PACE * speed),
        tints,
        spans: p.spans.iter().map(|(r, m)| (r.clone(), mood(*m))).collect(),
        // La même graine garde le même ton d'un morceau à l'autre.
        seed: 7,
        ..Default::default()
    };
    let mut edge = Edge::default();
    speaker.say(print, &line, &mut |x| {
        let y = edge.push(x);
        y.is_empty() || out(&y)
    })
}

/// Octets de texte par seconde à la vitesse naturelle.
const PACE: f32 = 15.0;

/// Retire le silence avant et après la parole, sans attendre la fin du son.
#[derive(Default)]
struct Edge {
    held: Vec<f32>,
    begun: bool,
}
impl Edge {
    const STEP: usize = RATE / 100;
    fn push(&mut self, x: &[f32]) -> Vec<f32> {
        self.held.extend_from_slice(x);
        let loud = |c: &[f32]| c.iter().map(|v| v * v).sum::<f32>() / c.len() as f32 > 0.004 * 0.004;
        let whole = self.held.len() / Self::STEP;
        let on: Vec<bool> = self.held.chunks_exact(Self::STEP).take(whole).map(loud).collect();
        let Some(last) = on.iter().rposition(|v| *v) else {
            // Rien que du silence : avant la parole, seul le dernier instant compte.
            if !self.begun {
                self.held.drain(..self.held.len().saturating_sub(4 * Self::STEP));
            }
            return vec![];
        };
        let first = if self.begun { 0 } else { on.iter().position(|v| *v).unwrap_or(0).saturating_sub(3) };
        self.begun = true;
        // Le silence qui suit attend : c'est une respiration si la parole reprend, la fin sinon.
        let end = ((last + 5) * Self::STEP).min(self.held.len());
        let out = self.held[first * Self::STEP..end].to_vec();
        self.held.drain(..end);
        out
    }
}

/// Un son qui s'écrit sur le disque pendant sa création.
pub struct Sheet {
    f: BufWriter<File>,
    head: usize,
    /// Valeurs écrites.
    pub many: usize,
}
impl Sheet {
    pub fn new(p: &Path) -> std::io::Result<Sheet> {
        let head = wav(&[], RATE as u32, Some("Voix de synthèse créée avec CStudio"));
        let mut f = BufWriter::new(File::create(p)?);
        f.write_all(&head)?;
        Ok(Sheet { f, head: head.len(), many: 0 })
    }
    pub fn add(&mut self, x: &[i16]) -> std::io::Result<()> {
        self.many += x.len();
        x.iter().try_for_each(|v| self.f.write_all(&v.to_le_bytes()))
    }
    /// Écrit la durée, connue seulement à la fin.
    pub fn close(mut self) -> std::io::Result<()> {
        let n = u32::try_from(self.many * 2).unwrap_or(u32::MAX - 1024);
        self.f.seek(SeekFrom::Start(4))?;
        self.f.write_all(&(n + self.head as u32 - 8).to_le_bytes())?;
        self.f.seek(SeekFrom::Start(self.head as u64 - 4))?;
        self.f.write_all(&n.to_le_bytes())?;
        self.f.flush()
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_around_speech_is_removed_as_it_comes() {
        let tone = |n: usize| (0..n).map(|i| (i as f32 * 0.1).sin() * 0.3).collect::<Vec<_>>();
        let mut x = vec![0.0; RATE];
        x.extend(tone(RATE));
        x.extend(vec![0.0; RATE / 2]);
        x.extend(tone(RATE));
        x.extend(vec![0.0; RATE]);
        for cut in [97, 2940, 30_000] {
            let mut e = Edge::default();
            let y: Vec<f32> = x.chunks(cut).flat_map(|c| e.push(c)).collect();
            // Deux sons et la respiration du milieu, à un dixième de seconde près.
            assert!((y.len() as i32 - (RATE * 5 / 2) as i32).abs() < RATE as i32 / 10, "{cut} : {}", y.len());
        }
    }

    #[test]
    fn a_sound_written_bit_by_bit_is_a_plain_file() {
        let p = std::env::temp_dir().join(format!("configmam-lecture-{}.wav", std::process::id()));
        let mut f = Sheet::new(&p).unwrap();
        f.add(&[1, -2]).unwrap();
        f.add(&[3]).unwrap();
        f.close().unwrap();
        let b = std::fs::read(&p);
        let _ = std::fs::remove_file(&p);
        assert_eq!(b.unwrap(), wav(&[1, -2, 3], RATE as u32, Some("Voix de synthèse créée avec CStudio")));
    }
}
