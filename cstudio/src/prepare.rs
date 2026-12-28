//! Prépare un modèle MoE : ses experts passent en deux couches, alignées pour la lecture directe.
//!
//! Le modèle traverse la mémoire par petits morceaux, qu'il vienne d'un fichier ou d'Internet : l'original n'a pas
//! besoin d'être sur le disque. Le dossier obtenu se suffit à lui-même : `base.gguf` (tout sauf les experts),
//! `experts.bin`, `carte.json`, et `experts-2.bin` sur un second disque si le modèle y est réparti.

use crate::experts::{LayerMap, Part, aligned};
use crate::gguf::{Gguf, Val};
use crate::model::Config;
use crate::os::PAGE;
use crate::quant::{DETAIL, SKETCH, Ty, decode, sketch_of, split_mx, split_q4k};
use crate::sha::Sha;
use serde_json::{Value, json};
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

const NAMES: [&str; 3] = ["ffn_gate_exps", "ffn_up_exps", "ffn_down_exps"];
/// Experts convertis ensemble : peu de mémoire, et assez de travail pour tous les fils.
const BATCH: usize = 8;
/// Octets reçus entre deux points de reprise.
const MARK: u64 = 512 << 20;

pub struct Prepared {
    pub base: PathBuf,
    /// `experts.bin`, puis sa seconde moitié si le modèle est sur deux disques.
    pub experts: Vec<PathBuf>,
    pub maps: Vec<LayerMap>,
}

#[derive(Clone, Copy)]
enum Kind {
    /// Recopié à cette position de `base.gguf`.
    Base(u64),
    /// Matrice `part` des experts d'une couche.
    Expert { layer: usize, part: usize },
    /// Constantes ajoutées par cette matrice.
    Bias { layer: usize, part: usize },
}
struct Item {
    file: usize,
    from: u64,
    len: u64,
    kind: Kind,
}

/// Où va chaque octet du modèle d'origine.
pub struct Plan {
    maps: Vec<LayerMap>,
    n: usize,
    items: Vec<Item>,
    /// Tailles des fichiers d'origine.
    sizes: Vec<u64>,
    head: Vec<u8>,
    base: u64,
    disks: [u64; 2],
    share: u8,
    /// Empreinte du plan : une reprise ne mélange jamais deux modèles.
    id: String,
}

fn layers(g: &Gguf, c: &Config, share: u8) -> Result<Vec<LayerMap>, String> {
    let mut at = [0u64; 2];
    (0..c.layers)
        .map(|l| {
            let (mut s, mut d) = (0, 0);
            let mut parts = Vec::with_capacity(3);
            let mut biased = 0;
            for (i, n) in NAMES.iter().enumerate() {
                let t = g.tensors.get(&format!("blk.{l}.{n}.weight")).ok_or_else(|| format!("couche {l} : experts absents"))?;
                let ty = t.ty().ok_or_else(|| format!("format de poids {} non géré", t.raw))?;
                let (ins, outs) = if i == 2 { (c.ff, c.dim) } else { (c.dim, c.ff) };
                let p = Part { ty, ins, outs, sketch: s, detail: d };
                if t.dims != [ins, outs, c.experts] || !p.fits() {
                    return Err(format!("couche {l} : dimensions d'experts non gérées"));
                }
                if let Some(b) = g.tensors.get(&format!("blk.{l}.{n}.bias")) {
                    if b.dims != [outs, c.experts] || b.ty() != Some(Ty::F32) {
                        return Err(format!("couche {l} : constantes d'experts non gérées"));
                    }
                    biased += 1;
                }
                s += p.sketch_len();
                d += p.detail_len().next_multiple_of(64);
                parts.push(p);
            }
            let bias = match biased {
                0 => None,
                3 => {
                    let b = s.next_multiple_of(64);
                    s = b + (2 * c.ff + c.dim) * 4;
                    Some(b)
                }
                _ => return Err(format!("couche {l} : constantes d'experts incomplètes")),
            };
            // Des formats mélangés dans une même couche demanderaient deux préparations de l'entrée.
            if parts.iter().any(|p: &Part| (p.ty == Ty::MXFP4) != (parts[0].ty == Ty::MXFP4)) || bias.is_some() && !parts[0].split() {
                return Err(format!("couche {l} : mélange de formats non géré"));
            }
            let m = LayerMap { parts: [parts[0], parts[1], parts[2]], at, sketch_len: aligned(s), detail_len: aligned(d), share, bias };
            let z = m.sizes(c.experts);
            at = [at[0] + z[0], at[1] + z[1]];
            Ok(m)
        })
        .collect()
}

/// Place nécessaire sur le disque principal, puis sur le second, qui reçoit `share` pour cent des experts.
pub fn needed(g: &Gguf, share: u8) -> Result<[u64; 2], String> {
    let c = Config::new(g)?;
    let mut z = [32 << 20, 0];
    for m in layers(g, &c, share)? {
        let s = m.sizes(c.experts);
        z = [z[0] + s[0], z[1] + s[1]];
    }
    z[0] += g.tensors.iter().filter(|(n, _)| !is_expert(n)).filter_map(|(_, t)| t.ty().map(|y| y.row_bytes(t.len()) as u64)).sum::<u64>();
    Ok(z)
}

fn is_expert(name: &str) -> bool {
    NAMES.iter().any(|n| name.contains(n))
}

impl Plan {
    /// `heads` : début de chaque fichier du modèle, avec au moins tout son en-tête, et sa taille.
    /// `share` : part des experts, en pour cent, posée sur un second disque.
    pub fn new(heads: &[(PathBuf, Vec<u8>, u64)], share: u8) -> Result<Plan, String> {
        let g = Gguf::from_heads(heads).map_err(|e| e.to_string())?;
        let c = Config::new(&g)?;
        let maps = layers(&g, &c, share.min(100))?;
        let len = |t: &crate::gguf::Tensor| t.ty().map(|y| y.row_bytes(t.len()) as u64);
        let mut keep: Vec<_> = g.tensors.iter().filter(|(n, _)| !is_expert(n)).collect();
        keep.sort_by_key(|(_, t)| (t.file, t.offset));
        // L'en-tête d'origine, avec moins de tenseurs, et sans l'annonce d'autres parties.
        let mut head = heads[0].1.get(..g.meta_end as usize).ok_or("en-tête incomplet")?.to_vec();
        head[8..16].copy_from_slice(&(keep.len() as u64).to_le_bytes());
        if let Some(Val::Int(n)) = g.meta.get("split.count")
            && *n > 1
        {
            let key = b"split.count";
            let i = head.windows(key.len()).position(|w| w == key).ok_or("en-tête inattendu")? + key.len();
            if head[i..i + 4] != 2u32.to_le_bytes() {
                return Err("en-tête inattendu".into());
            }
            head[i + 4..i + 6].copy_from_slice(&1u16.to_le_bytes());
        }
        let align = g.int("general.alignment").unwrap_or(32).max(1) as u64;
        let mut items = vec![];
        let mut off = 0u64;
        for (n, t) in &keep {
            let l = len(t).ok_or_else(|| format!("format de poids {} non géré ({n})", t.raw))?;
            head.extend((n.len() as u64).to_le_bytes());
            head.extend(n.as_bytes());
            head.extend((t.dims.len() as u32).to_le_bytes());
            t.dims.iter().for_each(|d| head.extend((*d as u64).to_le_bytes()));
            head.extend(t.raw.to_le_bytes());
            head.extend(off.to_le_bytes());
            items.push(Item { file: t.file, from: t.offset, len: l, kind: Kind::Base(off) });
            off = (off + l).next_multiple_of(align);
        }
        head.resize(head.len().next_multiple_of(align as usize), 0);
        for i in &mut items {
            if let Kind::Base(o) = &mut i.kind {
                *o += head.len() as u64;
            }
        }
        for layer in 0..c.layers {
            for (part, n) in NAMES.iter().enumerate() {
                for (end, kind) in [("weight", Kind::Expert { layer, part }), ("bias", Kind::Bias { layer, part })] {
                    if let Some(t) = g.tensors.get(&format!("blk.{layer}.{n}.{end}")) {
                        items.push(Item { file: t.file, from: t.offset, len: len(t).ok_or("format non géré")?, kind });
                    }
                }
            }
        }
        items.sort_by_key(|i| (i.file, i.from));
        if items.windows(2).any(|w| w[0].file == w[1].file && w[0].from + w[0].len > w[1].from) {
            return Err("poids superposés dans le fichier d'origine".into());
        }
        let sizes: Vec<u64> = heads.iter().map(|h| h.2).collect();
        let mut id = Sha::default();
        id.add(&head);
        id.add(format!("{sizes:?} {share}").as_bytes());
        let disks = maps.iter().fold([0; 2], |z, m| {
            let s = m.sizes(c.experts);
            [z[0] + s[0], z[1] + s[1]]
        });
        Ok(Plan { maps, n: c.experts, items, sizes, base: head.len() as u64 + off, head, disks, share, id: id.end() })
    }
    /// Octets des experts seuls, tous disques confondus.
    pub fn experts(&self) -> u64 {
        self.disks[0] + self.disks[1]
    }
    /// Octets à écrire sur chaque disque.
    pub fn needed(&self) -> [u64; 2] {
        [self.disks[0] + self.base + (32 << 20), self.disks[1]]
    }
    /// Octets du modèle d'origine.
    pub fn total(&self) -> u64 {
        self.sizes.iter().sum()
    }
}

/// Reçoit les fichiers d'origine dans l'ordre et range chaque octet à sa place.
pub struct Pour<'a> {
    p: &'a Plan,
    dir: PathBuf,
    second: Option<PathBuf>,
    base: File,
    parts: Vec<File>,
    threads: usize,
    /// Fichier d'origine en cours, position dans ce fichier, poids en cours.
    pub file: usize,
    pub at: u64,
    item: usize,
    wait: Vec<u8>,
    /// Absente pour un fichier déjà sur le disque : il n'y a ni transfert à vérifier, ni reprise à préparer.
    sha: Option<Sha>,
    marked: u64,
}

fn io(e: io::Error) -> String {
    format!("écriture du modèle : {e}")
}

/// Crée un fichier de taille fixe dont les trous n'occupent rien : le remplir dans le désordre n'écrit rien deux fois.
fn reserve(p: &Path, len: u64) -> io::Result<File> {
    let f = File::options().read(true).write(true).create(true).truncate(false).open(p)?;
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::{Foundation::HANDLE, System::IO::DeviceIoControl};
        // SAFETY: poignée valable, aucun tampon. FSCTL_SET_SPARSE ; un refus ne coûte que des écritures en plus.
        unsafe {
            let _ = DeviceIoControl(HANDLE(f.as_raw_handle()), 0x000900C4, None, 0, None, 0, None, None);
        }
    }
    f.set_len(len)?;
    Ok(f)
}

fn write_at(f: &File, mut b: &[u8], mut at: u64) -> io::Result<()> {
    while !b.is_empty() {
        let n = crate::os::write_at(f, b, at)?;
        if n == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        b = &b[n..];
        at += n as u64;
    }
    Ok(())
}

impl<'a> Pour<'a> {
    /// Ouvre ou reprend la préparation dans `dir`. `second` : dossier sur l'autre disque, si le plan en prévoit un.
    /// `remote` : le modèle arrive d'Internet, donc on vérifie son empreinte et on note l'avancement.
    pub fn new(p: &'a Plan, dir: &Path, second: Option<&Path>, threads: usize, remote: bool) -> Result<Pour<'a>, String> {
        let second = second.filter(|_| p.share > 0).map(Path::to_owned);
        if p.share > 0 && second.is_none() {
            return Err("second dossier absent".into());
        }
        let log = std::fs::read(dir.join("suivi.json")).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).filter(|v| v["id"] == p.id.as_str());
        std::fs::create_dir_all(dir).map_err(io)?;
        let mut parts = vec![];
        let mut whole = dir.join("base.partiel").metadata().is_ok_and(|m| m.len() == p.base);
        for (path, len) in [(Some(dir.join("experts.partiel")), p.disks[0]), (second.as_ref().map(|s| s.join("experts-2.partiel")), p.disks[1])] {
            let Some(path) = path else { continue };
            std::fs::create_dir_all(path.parent().unwrap()).map_err(io)?;
            whole &= path.metadata().is_ok_and(|m| m.len() == len);
            parts.push(reserve(&path, len).map_err(io)?);
        }
        let base = reserve(&dir.join("base.partiel"), p.base).map_err(io)?;
        write_at(&base, &p.head, 0).map_err(io)?;
        let mut me = Pour { p, dir: dir.to_owned(), second, base, parts, threads: threads.max(1), file: 0, at: 0, item: 0, wait: vec![], sha: remote.then(Sha::default), marked: 0 };
        if let Some(v) = log.filter(|_| whole && remote)
            && let (Some(f), Some(at), Some(sha)) = (v["fichier"].as_u64(), v["position"].as_u64(), v["empreinte"].as_str().and_then(Sha::load))
            && p.sizes.get(f as usize).is_some_and(|s| at <= *s)
        {
            (me.file, me.at, me.sha, me.marked) = (f as usize, at, Some(sha), at);
            me.item = p.items.iter().position(|i| (i.file, i.from + i.len) > (me.file, at)).unwrap_or(p.items.len());
        }
        Ok(me)
    }

    /// Octets d'origine déjà rangés.
    pub fn done(&self) -> u64 {
        self.p.sizes[..self.file].iter().sum::<u64>() + self.at
    }
    /// Tous les fichiers sont passés.
    pub fn complete(&self) -> bool {
        self.file == self.p.sizes.len()
    }

    pub fn push(&mut self, mut b: &[u8]) -> Result<(), String> {
        while !b.is_empty() {
            let i = self.p.items.get(self.item).filter(|i| i.file == self.file);
            let (from, len, kind) = match i {
                Some(i) => (i.from, i.len, i.kind),
                None => (u64::MAX, 0, Kind::Base(0)),
            };
            if self.at < from {
                let n = (from - self.at).min(b.len() as u64) as usize;
                self.hash(&b[..n]);
                b = &b[n..];
                continue;
            }
            let inside = self.at - from;
            let unit = match kind {
                Kind::Base(_) => 8 << 20,
                Kind::Bias { .. } => len,
                Kind::Expert { .. } => len / self.p.n as u64 * BATCH as u64,
            };
            // Fin du lot en cours, comptée depuis le début du poids.
            let end = ((inside / unit + 1) * unit).min(len);
            let n = (end - inside).min(b.len() as u64) as usize;
            self.wait.extend_from_slice(&b[..n]);
            self.hash(&b[..n]);
            b = &b[n..];
            if inside + n as u64 == end {
                let start = end - self.wait.len() as u64;
                let w = std::mem::take(&mut self.wait);
                self.place(kind, start, len, &w).map_err(io)?;
                self.wait = w;
                self.wait.clear();
                if end == len {
                    self.item += 1;
                }
                if self.at - self.marked >= MARK {
                    self.mark()?;
                }
            }
        }
        Ok(())
    }

    fn hash(&mut self, b: &[u8]) {
        if let Some(s) = &mut self.sha {
            s.add(b);
        }
        self.at += b.len() as u64;
    }

    /// Note où reprendre, une fois que tout ce qui précède est vraiment sur le disque.
    fn mark(&mut self) -> Result<(), String> {
        let Some(sha) = &self.sha else { return Ok(()) };
        for f in self.parts.iter().chain([&self.base]) {
            f.sync_data().map_err(io)?;
        }
        let v = json!({"id": self.p.id, "part": self.p.share, "fichier": self.file, "position": self.at, "empreinte": sha.save()});
        let tmp = self.dir.join("suivi.tmp");
        std::fs::write(&tmp, v.to_string()).and_then(|()| std::fs::rename(&tmp, self.dir.join("suivi.json"))).map_err(io)?;
        self.marked = self.at;
        Ok(())
    }

    fn place(&self, kind: Kind, start: u64, len: u64, b: &[u8]) -> io::Result<()> {
        let n = self.p.n;
        match kind {
            Kind::Base(at) => write_at(&self.base, b, at + start),
            Kind::Bias { layer, part } => {
                let m = &self.p.maps[layer];
                // `gate` et `up` ont la même longueur, qui est celle de l'entrée de `down`.
                let at = m.bias.unwrap() + part * m.parts[2].ins * 4;
                for (e, b) in b.chunks_exact(len as usize / n).enumerate() {
                    let (disk, o) = m.place(e, false);
                    write_at(&self.parts[disk], b, o + at as u64)?;
                }
                Ok(())
            }
            Kind::Expert { layer, part } => {
                let (m, one) = (&self.p.maps[layer], len as usize / n);
                let (p, first) = (&m.parts[part], start as usize / one);
                let next = AtomicUsize::new(0);
                std::thread::scope(|s| {
                    let work: Vec<_> = (0..self.threads)
                        .map(|_| {
                            s.spawn(|| -> io::Result<()> {
                                crate::os::background_priority();
                                let (mut sk, mut de) = (vec![0; p.sketch_len()], vec![0; p.detail_len()]);
                                loop {
                                    let k = next.fetch_add(1, Relaxed);
                                    let Some(src) = b.get(k * one..(k + 1) * one) else { return Ok(()) };
                                    convert(p, src, &mut sk, &mut de);
                                    for (detail, zone, inner) in [(false, &sk, p.sketch), (true, &de, p.detail)] {
                                        let (disk, o) = m.place(first + k, detail);
                                        write_at(&self.parts[disk], zone, o + inner as u64)?;
                                    }
                                }
                            })
                        })
                        .collect();
                    work.into_iter().try_for_each(|w| w.join().unwrap_or_else(|_| Err(io::Error::other("conversion interrompue"))))
                })
            }
        }
    }

    /// Termine le fichier d'origine en cours. `sha` : son empreinte attendue.
    pub fn next(&mut self, sha: Option<&str>) -> Result<(), String> {
        if self.at != self.p.sizes[self.file] || !self.wait.is_empty() {
            return Err("fichier du modèle incomplet".into());
        }
        let got = self.sha.replace(Sha::default()).map(Sha::end);
        if sha.is_some_and(|s| got.is_none_or(|g| !s.eq_ignore_ascii_case(&g))) {
            self.discard();
            return Err("Un fichier reçu ne correspond pas à son empreinte : il a été refusé par sécurité. Réessaie.".into());
        }
        self.sha = self.sha.take().filter(|_| sha.is_some());
        (self.file, self.at) = (self.file + 1, 0);
        self.mark()
    }

    fn temporary(&self) -> Vec<PathBuf> {
        let mut v = vec![self.dir.join("experts.partiel"), self.dir.join("base.partiel"), self.dir.join("suivi.json")];
        v.extend(self.second.as_ref().map(|s| s.join("experts-2.partiel")));
        v
    }

    /// Oublie tout le travail fait.
    pub fn discard(&mut self) {
        for p in self.temporary() {
            let _ = std::fs::remove_file(p);
        }
        let _ = std::fs::remove_dir(&self.dir);
        self.second.as_ref().map(std::fs::remove_dir);
    }

    /// Donne leur nom définitif aux fichiers, puis relit l'ensemble comme le fera le moteur.
    pub fn finish(self) -> Result<Prepared, String> {
        if !self.complete() {
            return Err("modèle incomplet".into());
        }
        let Pour { p, dir, second, base, parts, .. } = self;
        for f in parts.iter().chain([&base]) {
            f.sync_all().map_err(io)?;
        }
        drop((base, parts));
        std::fs::rename(dir.join("base.partiel"), dir.join("base.gguf")).map_err(io)?;
        std::fs::rename(dir.join("experts.partiel"), dir.join("experts.bin")).map_err(io)?;
        let second = second.map(|s| (s.join("experts-2.partiel"), s.join("experts-2.bin")));
        if let Some((a, b)) = &second {
            std::fs::rename(a, b).map_err(io)?;
        }
        // Écrite en dernier : un dossier sans carte est une préparation interrompue.
        std::fs::write(dir.join("carte.json"), map_json(&p.maps, second.as_ref().map(|s| s.1.as_path())).to_string()).map_err(io)?;
        let _ = std::fs::remove_file(dir.join("suivi.json"));
        open(&dir)
    }
}

/// Convertit un modèle déjà sur le disque. `progress` reçoit l'avancement de 0 à 1.
pub fn prepare(src: &Path, dir: &Path, second: Option<&Path>, threads: usize, stop: &AtomicBool, progress: &(dyn Fn(f32) + Sync)) -> Result<Prepared, String> {
    let files = Gguf::open(src).map_err(|e| e.to_string())?.files;
    let p = Plan::new(&files.iter().map(|f| head(f)).collect::<Result<Vec<_>, _>>()?, if second.is_some() { 50 } else { 0 })?;
    let mut w = Pour::new(&p, dir, second, threads, false)?;
    let mut buf = vec![0; 8 << 20];
    while !w.complete() {
        let mut f = File::open(&files[w.file]).map_err(|e| e.to_string())?;
        io::Seek::seek(&mut f, io::SeekFrom::Start(w.at)).map_err(|e| e.to_string())?;
        loop {
            if stop.load(Relaxed) {
                w.discard();
                return Err("préparation annulée".into());
            }
            let n = f.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            w.push(&buf[..n])?;
            progress(w.done() as f32 / p.total() as f32);
        }
        w.next(None)?;
    }
    w.finish()
}

/// Relit l'original `src` et le modèle préparé `dir`, et dit s'ils portent exactement les mêmes poids.
/// C'est ce qui autorise à supprimer l'original.
pub fn same(src: &Path, dir: &Path, threads: usize, stop: &AtomicBool, progress: &(dyn Fn(f32) + Sync)) -> Result<bool, String> {
    let r = open(dir)?;
    let g = Gguf::open(src).map_err(|e| e.to_string())?;
    let c = Config::new(&g)?;
    let e = |e: io::Error| e.to_string();
    let base = Gguf::open(&r.base).map_err(e)?;
    let from = g.files.iter().map(File::open).collect::<io::Result<Vec<_>>>().map_err(e)?;
    let (kept, disks) = (File::open(&r.base).map_err(e)?, r.experts.iter().map(File::open).collect::<io::Result<Vec<_>>>().map_err(e)?);
    let read = |f: &File, at: u64, len: usize| -> io::Result<Vec<u8>> {
        let (mut b, mut n) = (vec![0; len], 0);
        while n < len {
            match crate::os::read_at(f, &mut b[n..], at + n as u64)? {
                0 => return Err(io::ErrorKind::UnexpectedEof.into()),
                k => n += k,
            }
        }
        Ok(b)
    };
    if r.maps.len() != c.layers || g.meta.len() != base.meta.len() {
        return Ok(false);
    }
    for (n, t) in g.tensors.iter().filter(|(n, _)| !is_expert(n)) {
        let Some(k) = base.tensors.get(n).filter(|k| k.dims == t.dims && k.raw == t.raw) else { return Ok(false) };
        let len = t.ty().ok_or("format non géré")?.row_bytes(t.len());
        for at in (0..len).step_by(16 << 20) {
            let l = (len - at).min(16 << 20);
            if read(&from[t.file], t.offset + at as u64, l).map_err(e)? != read(&kept, k.offset + at as u64, l).map_err(e)? {
                return Ok(false);
            }
        }
    }
    let (next, same) = (AtomicUsize::new(0), AtomicBool::new(true));
    let count = c.layers * c.experts;
    std::thread::scope(|s| {
        let work: Vec<_> = (0..threads.max(1))
            .map(|_| {
                s.spawn(|| -> io::Result<()> {
                    crate::os::background_priority();
                    loop {
                        let k = next.fetch_add(1, Relaxed);
                        if k >= count || stop.load(Relaxed) || !same.load(Relaxed) {
                            return Ok(());
                        }
                        let (l, x) = (k / c.experts, k % c.experts);
                        let m = &r.maps[l];
                        let zone = |d: bool| {
                            let (disk, at) = m.place(x, d);
                            read(&disks[disk], at, if d { m.detail_len } else { m.sketch_len })
                        };
                        let (sk, de) = (zone(false)?, zone(true)?);
                        for (i, (p, n)) in m.parts.iter().zip(NAMES).enumerate() {
                            let Some(t) = g.tensors.get(&format!("blk.{l}.{n}.weight")).filter(|t| t.ty() == Some(p.ty)) else { return Err(io::ErrorKind::InvalidData.into()) };
                            let one = p.outs * p.ty.row_bytes(p.ins);
                            let src = read(&from[t.file], t.offset + (x * one) as u64, one)?;
                            let (mut a, mut b) = (vec![0; p.sketch_len()], vec![0; p.detail_len()]);
                            convert(p, &src, &mut a, &mut b);
                            let mut ok = a == sk[p.sketch..][..a.len()] && b == de[p.detail..][..b.len()];
                            if let (Some(at), Some(t)) = (m.bias, g.tensors.get(&format!("blk.{l}.{n}.bias"))) {
                                let len = p.outs * 4;
                                ok &= read(&from[t.file], t.offset + (x * len) as u64, len)? == sk[at + i * m.parts[2].ins * 4..][..len];
                            }
                            if !ok {
                                same.store(false, Relaxed);
                                return Ok(());
                            }
                        }
                        progress(k as f32 / count as f32);
                    }
                })
            })
            .collect();
        work.into_iter().try_for_each(|w| w.join().unwrap_or_else(|_| Err(io::Error::other("vérification interrompue"))))
    })
    .map_err(e)?;
    if stop.load(Relaxed) { Err("vérification annulée".into()) } else { Ok(same.load(Relaxed)) }
}

/// Le début d'un fichier, assez long pour contenir son en-tête.
fn head(f: &Path) -> Result<(PathBuf, Vec<u8>, u64), String> {
    let e = |e: io::Error| format!("{} : {e}", f.display());
    let mut b = vec![];
    File::open(f).map_err(e)?.take(64 << 20).read_to_end(&mut b).map_err(e)?;
    Ok((f.to_owned(), b, f.metadata().map_err(e)?.len()))
}

fn convert(p: &Part, src: &[u8], sk: &mut [u8], de: &mut [u8]) {
    let (a, b) = p.row();
    match p.ty {
        Ty::MXFP4 => {
            for ((w, s), d) in src.chunks_exact(p.ty.row_bytes(p.ins)).zip(sk.chunks_exact_mut(a)).zip(de.chunks_exact_mut(b)) {
                split_mx(w, p.ins, s, d);
            }
        }
        Ty::Q4_K => {
            for ((b, s), d) in src.chunks_exact(144).zip(sk.chunks_exact_mut(SKETCH)).zip(de.chunks_exact_mut(DETAIL)) {
                split_q4k(b, s, d);
            }
        }
        _ => {
            de.copy_from_slice(src);
            let mut f = vec![0f32; p.ins];
            for (row, s) in src.chunks_exact(b).zip(sk.chunks_exact_mut(a)) {
                decode(p.ty, row, &mut f);
                f.chunks_exact(256).zip(s.chunks_exact_mut(SKETCH)).for_each(|(x, s)| sketch_of(x, s));
            }
        }
    }
}

fn map_json(maps: &[LayerMap], second: Option<&Path>) -> Value {
    let part = |p: &Part| json!([ty_id(p.ty), p.ins, p.outs, p.sketch, p.detail]);
    json!({"version": 2, "second": second, "part": maps.first().map_or(0, |m| m.share), "couches": maps.iter().map(|m| json!({
        "parts": m.parts.iter().map(part).collect::<Vec<_>>(), "at": m.at, "sketch": m.sketch_len, "detail": m.detail_len, "constantes": m.bias
    })).collect::<Vec<_>>()})
}

fn ty_id(t: Ty) -> u32 {
    (0..64).find(|i| Ty::from_gguf(*i) == Some(t)).unwrap()
}

/// Les fichiers d'un modèle préparé, où qu'ils soient.
pub fn files(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = ["base.gguf", "experts.bin", "experts.chaleur", "carte.json"].iter().map(|f| dir.join(f)).collect();
    let map: Value = std::fs::read(dir.join("carte.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    v.extend(map["second"].as_str().map(PathBuf::from).filter(|p| p.file_name().is_some_and(|n| n == "experts-2.bin")));
    v.retain(|p| p.is_file());
    v
}

/// Part du second disque choisie au début d'une préparation interrompue dans ce dossier.
pub fn started(dir: &Path) -> Option<u8> {
    let v: Value = serde_json::from_slice(&std::fs::read(dir.join("suivi.json")).ok()?).ok()?;
    v["part"].as_u64().filter(|p| *p < 100).map(|p| p as u8)
}

/// Ouvre un modèle préparé, en vérifiant que les zones décrites tiennent dans les fichiers.
pub fn open(dir: &Path) -> Result<Prepared, String> {
    let bad = || "modèle préparé illisible : relance sa préparation".to_owned();
    let v: Value = serde_json::from_slice(&std::fs::read(dir.join("carte.json")).map_err(|_| bad())?).map_err(|_| bad())?;
    let mut experts = vec![dir.join("experts.bin")];
    if let Some(s) = v["second"].as_str().map(PathBuf::from) {
        if !s.is_file() {
            return Err(format!("La moitié de ce modèle est sur un disque absent : {}", s.display()));
        }
        experts.push(s);
    }
    let size = experts.iter().map(|p| p.metadata().map(|m| m.len())).collect::<Result<Vec<_>, _>>().map_err(|_| bad())?;
    // Bornes larges, qui rendent tout débordement impossible dans les calculs de taille.
    let n = |v: &Value| v.as_u64().filter(|n| *n < 1 << 31).map(|n| n as usize);
    let start = |v: &Value| v.as_u64().filter(|a| *a < 1 << 48 && a % PAGE as u64 == 0);
    // Les premiers modèles sur deux disques étaient partagés par moitié, sans le dire.
    let share = if experts.len() == 2 { v["part"].as_u64().unwrap_or(50) } else { 0 };
    if share > 99 || (share == 0) != (experts.len() == 1) {
        return Err(bad());
    }
    let share = share as u8;
    let mut maps = vec![];
    for l in v["couches"].as_array().filter(|_| v["version"] == 1 || v["version"] == 2).ok_or_else(bad)? {
        let mut parts = vec![];
        for p in l["parts"].as_array().ok_or_else(bad)? {
            let ty = n(&p[0]).and_then(|t| Ty::from_gguf(t as u32)).ok_or_else(bad)?;
            let f = |i: usize| n(&p[i]).ok_or_else(bad);
            parts.push(Part { ty, ins: f(1)?, outs: f(2)?, sketch: f(3)?, detail: f(4)? });
        }
        let g = |k: &str| n(&l[k]).ok_or_else(bad);
        // La version 1 n'avait qu'un disque.
        let at = if l["at"].is_array() { [start(&l["at"][0]).ok_or_else(bad)?, start(&l["at"][1]).ok_or_else(bad)?] } else { [start(&l["at"]).ok_or_else(bad)?, 0] };
        let bias = if l["constantes"].is_null() { None } else { Some(g("constantes")?) };
        let m = LayerMap { parts: parts.try_into().map_err(|_| bad())?, at, sketch_len: g("sketch")?, detail_len: g("detail")?, share, bias };
        let small = m.parts.iter().all(|p| p.fits() && p.ins <= 1 << 20 && p.outs <= 1 << 20);
        let fits = small && m.parts.iter().all(|p| p.sketch + p.sketch_len() <= m.sketch_len && p.detail + p.detail_len() <= m.detail_len);
        let bias_ok = bias.is_none_or(|b| b % 4 == 0 && b + (2 * m.parts[2].ins + m.parts[2].outs) * 4 <= m.sketch_len);
        let one = m.sizes(1);
        if !fits || !bias_ok || m.sketch_len % PAGE != 0 || m.detail_len % PAGE != 0 || (0..size.len()).any(|d| m.at[d] + one[d] > size[d]) {
            return Err(bad());
        }
        maps.push(m);
    }
    Ok(Prepared { base: dir.join("base.gguf"), experts, maps })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quant::{join_mx, mx_row};

    /// Un petit gpt-oss au contenu tiré au hasard : (fichier complet, matrices d'experts).
    fn sample(layers: usize, dim: usize, n: usize) -> Vec<u8> {
        let mut s = 5u32;
        let mut rnd = move || {
            s = s.wrapping_mul(1664525).wrapping_add(1013904223);
            (s >> 16) as u8
        };
        let text = |h: &mut Vec<u8>, t: &str| {
            h.extend((t.len() as u64).to_le_bytes());
            h.extend(t.as_bytes());
        };
        let mut list: Vec<(String, Vec<usize>, u32)> = vec![("token_embd.weight".into(), vec![dim, 32], 8)];
        for l in 0..layers {
            for x in ["down", "gate", "up"] {
                list.push((format!("blk.{l}.ffn_{x}_exps.bias"), vec![dim, n], 0));
                list.push((format!("blk.{l}.ffn_{x}_exps.weight"), vec![dim, dim, n], 39));
            }
            list.push((format!("blk.{l}.ffn_gate_inp.weight"), vec![dim, n], 0));
        }
        let meta: [(&str, u32); 9] = [("block_count", layers as u32), ("embedding_length", dim as u32), ("attention.head_count", 2), ("expert_count", n as u32), ("expert_used_count", 2), ("expert_feed_forward_length", dim as u32), ("context_length", 128), ("attention.sliding_window", 16), ("attention.key_length", 32)];
        let mut h = b"GGUF".to_vec();
        h.extend(3u32.to_le_bytes());
        h.extend((list.len() as u64).to_le_bytes());
        h.extend((meta.len() as u64 + 2).to_le_bytes());
        for (k, v) in [("general.architecture", None), ("split.count", Some(1u16))] {
            text(&mut h, k);
            match v {
                None => {
                    h.extend(8u32.to_le_bytes());
                    text(&mut h, "gpt-oss");
                }
                Some(v) => {
                    h.extend(2u32.to_le_bytes());
                    h.extend(v.to_le_bytes());
                }
            }
        }
        for (k, v) in meta {
            text(&mut h, &format!("gpt-oss.{k}"));
            h.extend(4u32.to_le_bytes());
            h.extend(v.to_le_bytes());
        }
        let mut data = vec![];
        for (name, dims, raw) in list {
            text(&mut h, &name);
            h.extend((dims.len() as u32).to_le_bytes());
            dims.iter().for_each(|d| h.extend((*d as u64).to_le_bytes()));
            h.extend(raw.to_le_bytes());
            h.extend((data.len() as u64).to_le_bytes());
            let len = Ty::from_gguf(raw).unwrap().row_bytes(dims.iter().product());
            data.extend((0..len).map(|_| rnd()));
            data.resize(data.len().next_multiple_of(32), 0);
        }
        h.resize(h.len().next_multiple_of(32), 0);
        h.extend(data);
        h
    }

    #[test]
    fn a_model_split_on_two_disks_comes_back_bit_for_bit() {
        let (dim, n) = (192, 9);
        let all = sample(2, dim, n);
        let mut want = Sha::default();
        want.add(&all);
        let want = want.end();
        let root = std::env::temp_dir().join(format!("cstudio-prepare-{}", std::process::id()));
        for share in [0, 50, 27, 70] {
            let two = share > 0;
            let (dir, other) = (root.join("a"), root.join("b"));
            let heads = [(PathBuf::from("x.gguf"), all.clone(), all.len() as u64)];
            let p = Plan::new(&heads, share).unwrap();
            let second = two.then_some(other.as_path());
            // Coupé au milieu d'un lot, puis repris au dernier point noté.
            let mut w = Pour::new(&p, &dir, second, 2, true).unwrap();
            let half = all.len() / 2 + 7;
            for c in all[..half].chunks(1000) {
                w.push(c).unwrap();
                if w.wait.is_empty() {
                    w.mark().unwrap();
                }
            }
            drop(w);
            let mut w = Pour::new(&p, &dir, second, 2, true).unwrap();
            assert!(w.at > 0 && w.at <= half as u64);
            all[w.at as usize..].chunks(777).for_each(|c| w.push(c).unwrap());
            w.next(Some(&want)).unwrap();
            let r = w.finish().unwrap();
            assert_eq!(r.experts.len(), 1 + two as usize);

            let g = Gguf::from_heads(&heads).unwrap();
            let base = Gguf::open(&r.base).unwrap();
            assert!(base.tensors.keys().all(|k| !is_expert(k)) && base.tensors.len() == 3);
            let (t, b) = (&g.tensors["blk.1.ffn_gate_inp.weight"], &base.tensors["blk.1.ffn_gate_inp.weight"]);
            let kept = std::fs::read(&r.base).unwrap();
            assert_eq!(kept[b.offset as usize..][..dim * n * 4], all[t.offset as usize..][..dim * n * 4]);
            let disks: Vec<Vec<u8>> = r.experts.iter().map(|p| std::fs::read(p).unwrap()).collect();
            for (l, m) in r.maps.iter().enumerate() {
                for (i, name) in NAMES.iter().enumerate() {
                    let (w, c) = (&g.tensors[&format!("blk.{l}.{name}.weight")], &g.tensors[&format!("blk.{l}.{name}.bias")]);
                    for e in 0..n {
                        let zone = |d: bool| {
                            let (k, at) = m.place(e, d);
                            &disks[k][at as usize..]
                        };
                        let (part, (a, b)) = (&m.parts[i], mx_row(dim));
                        let mut back = vec![0; dim * dim / 32 * 17];
                        for r in 0..dim {
                            join_mx(&zone(false)[part.sketch + r * a..][..a], &zone(true)[part.detail + r * b..][..b], dim, &mut back[r * dim / 32 * 17..][..dim / 32 * 17]);
                        }
                        assert!(back == all[w.offset as usize + e * back.len()..][..back.len()], "couche {l}, {name}, expert {e}");
                        let at = m.bias.unwrap() + i * dim * 4;
                        assert_eq!(zone(false)[at..][..dim * 4], all[c.offset as usize + e * dim * 4..][..dim * 4]);
                    }
                }
            }
            let (src, stop) = (root.join("x.gguf"), AtomicBool::new(false));
            std::fs::write(&src, &all).unwrap();
            assert!(same(&src, &dir, 2, &stop, &|_| {}).unwrap());
            // Un seul bit changé dans un expert se voit.
            let mut bad = all.clone();
            let t = &g.tensors["blk.1.ffn_up_exps.weight"];
            bad[t.offset as usize + 5000] ^= 1;
            std::fs::write(&src, &bad).unwrap();
            assert!(!same(&src, &dir, 2, &stop, &|_| {}).unwrap());
            // Une mauvaise empreinte efface tout.
            files(&dir).iter().for_each(|f| std::fs::remove_file(f).unwrap());
            let mut w = Pour::new(&p, &dir, second, 2, true).unwrap();
            w.push(&all).unwrap();
            assert!(w.next(Some(&"0".repeat(64))).is_err() && !dir.join("experts.partiel").exists());
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
