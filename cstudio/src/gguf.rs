//! Lecture d'un fichier GGUF : en-tête, métadonnées, emplacement des tenseurs. Aucun poids n'est chargé ici.

use crate::quant::Ty;
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub enum Val {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
    Strs(Vec<String>),
    Ints(Vec<i64>),
    Floats(Vec<f32>),
}

#[derive(Clone, Debug)]
pub struct Tensor {
    pub dims: Vec<usize>,
    /// Numéro brut du format ; `ty()` rend None s'il n'est pas géré.
    pub raw: u32,
    pub file: usize,
    pub offset: u64,
}
impl Tensor {
    pub fn ty(&self) -> Option<Ty> {
        Ty::from_gguf(self.raw)
    }
    /// Sans débordement : vérifié à l'ouverture.
    pub fn len(&self) -> usize {
        self.dims.iter().product()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

pub struct Gguf {
    pub files: Vec<PathBuf>,
    pub meta: HashMap<String, Val>,
    pub tensors: HashMap<String, Tensor>,
    /// Fin des métadonnées du premier fichier.
    pub meta_end: u64,
}

fn bad(m: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, m.into())
}

/// Lecteur qui compte ce qu'il a lu.
struct Rd<R>(R, u64);
impl<R: Read> Rd<R> {
    fn n<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        let mut b = [0; N];
        self.0.read_exact(&mut b)?;
        self.1 += N as u64;
        Ok(b)
    }
    fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_le_bytes(self.n()?))
    }
    fn u64(&mut self) -> io::Result<u64> {
        Ok(u64::from_le_bytes(self.n()?))
    }
    /// Taille annoncée par le fichier : bornée, car un fichier abîmé ferait réserver des gigaoctets.
    fn len(&mut self, max: u64) -> io::Result<usize> {
        let n = self.u64()?;
        if n > max { Err(bad("taille incohérente dans le fichier GGUF")) } else { Ok(n as usize) }
    }
    fn str(&mut self) -> io::Result<String> {
        let mut b = vec![0; self.len(1 << 26)?];
        self.0.read_exact(&mut b)?;
        self.1 += b.len() as u64;
        Ok(String::from_utf8_lossy(&b).into_owned())
    }
    fn val(&mut self, t: u32) -> io::Result<Val> {
        Ok(match t {
            0 => Val::Int(self.n::<1>()?[0] as i64),
            1 => Val::Int(self.n::<1>()?[0] as i8 as i64),
            2 => Val::Int(u16::from_le_bytes(self.n()?) as i64),
            3 => Val::Int(i16::from_le_bytes(self.n()?) as i64),
            4 => Val::Int(self.u32()? as i64),
            5 => Val::Int(self.u32()? as i32 as i64),
            6 => Val::Float(f32::from_le_bytes(self.n()?) as f64),
            7 => Val::Bool(self.n::<1>()?[0] != 0),
            8 => Val::Str(self.str()?),
            9 => {
                let t = self.u32()?;
                let n = self.len(1 << 26)?;
                match t {
                    8 => Val::Strs((0..n).map(|_| self.str()).collect::<io::Result<_>>()?),
                    6 | 12 => Val::Floats(
                        (0..n)
                            .map(|_| self.val(t).map(|v| if let Val::Float(f) = v { f as f32 } else { 0.0 }))
                            .collect::<io::Result<_>>()?,
                    ),
                    9 => return Err(bad("tableau de tableaux non géré")),
                    _ => Val::Ints(
                        (0..n)
                            .map(|_| {
                                self.val(t).map(|v| match v {
                                    Val::Int(i) => i,
                                    Val::Bool(b) => b as i64,
                                    _ => 0,
                                })
                            })
                            .collect::<io::Result<_>>()?,
                    ),
                }
            }
            10 | 11 => Val::Int(self.u64()? as i64),
            12 => Val::Float(f64::from_le_bytes(self.n()?)),
            _ => return Err(bad(format!("type de métadonnée {t} inconnu"))),
        })
    }
}

impl Gguf {
    /// Ouvre un GGUF, et toutes ses parties s'il est découpé (`-00001-of-00003.gguf`).
    pub fn open(path: &Path) -> io::Result<Gguf> {
        let mut g = Gguf { files: vec![], meta: HashMap::new(), tensors: HashMap::new(), meta_end: 0 };
        if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("safetensors")) {
            g.add_plain(path)?;
            return Ok(g);
        }
        g.add(path)?;
        let n = g.int("split.count").unwrap_or(1);
        if n > 1 {
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let first = format!("-00001-of-{n:05}.gguf");
            let stem = name.strip_suffix(&first).ok_or_else(|| bad("ouvre la première partie du modèle (00001)"))?;
            for i in 2..=n {
                g.add(&path.with_file_name(format!("{stem}-{i:05}-of-{n:05}.gguf")))?;
            }
        }
        // Tête de prédiction téléchargée à part, à côté du modèle.
        let side = path.with_extension("mtp.gguf");
        if side != path && side.is_file() {
            g.add(&side)?;
        }
        Ok(g)
    }

    /// Un safetensors : un en-tête JSON, puis les poids. Les formats sans équivalent gardent un numéro inconnu.
    fn add_plain(&mut self, path: &Path) -> io::Result<()> {
        let f = File::open(path)?;
        let size = f.metadata()?.len();
        let mut r = Rd(BufReader::new(f), 0);
        let mut head = vec![0; r.len(1 << 27)?];
        r.0.read_exact(&mut head)?;
        let base = 8 + head.len() as u64;
        let all: HashMap<String, serde_json::Value> = serde_json::from_slice(&head).map_err(|e| bad(format!("en-tête illisible : {e}")))?;
        for (n, t) in all.into_iter().filter(|(n, _)| n != "__metadata__") {
            let (raw, one) = match t["dtype"].as_str() {
                Some("F32") => (0, 4),
                Some("F16") => (1, 2),
                _ => (u32::MAX, 1),
            };
            let list = |v: &serde_json::Value| v.as_array().map(|a| a.iter().map(|v| v.as_u64()).collect::<Option<Vec<u64>>>()).unwrap_or_default().ok_or_else(|| bad(format!("{n} est mal décrit")));
            let (mut dims, at) = (list(&t["shape"])?, list(&t["data_offsets"])?);
            dims.reverse();
            let len = dims.iter().try_fold(one, |a: u64, d| a.checked_mul(*d)).ok_or_else(|| bad(format!("{n} est mal décrit")))?;
            let &[from, to] = &at[..] else { return Err(bad(format!("{n} est mal décrit"))) };
            if raw != u32::MAX && to.checked_sub(from) != Some(len) {
                return Err(bad(format!("{n} est mal décrit")));
            }
            if to.saturating_add(base) > size {
                return Err(bad("modèle incomplet : le téléchargement s'est arrêté avant la fin"));
            }
            self.tensors.insert(n, Tensor { dims: dims.into_iter().map(|d| d as usize).collect(), raw, file: self.files.len(), offset: base + from });
        }
        self.files.push(path.to_owned());
        Ok(())
    }

    /// Lit les en-têtes seuls, avant que les poids soient là : (nom, début du fichier, taille complète) de chaque partie.
    pub fn from_heads(heads: &[(PathBuf, Vec<u8>, u64)]) -> io::Result<Gguf> {
        let mut g = Gguf { files: vec![], meta: HashMap::new(), tensors: HashMap::new(), meta_end: 0 };
        for (p, b, size) in heads {
            g.read(p, &b[..], *size)?;
        }
        Ok(g)
    }

    fn add(&mut self, path: &Path) -> io::Result<()> {
        let f = File::open(path)?;
        let size = f.metadata()?.len();
        self.read(path, BufReader::with_capacity(1 << 20, f), size)
    }

    fn read(&mut self, path: &Path, r: impl Read, size: u64) -> io::Result<()> {
        let mut r = Rd(r, 0);
        if &r.n::<4>()? != b"GGUF" {
            return Err(bad("ce fichier n'est pas un modèle GGUF"));
        }
        let v = r.u32()?;
        if !(2..=3).contains(&v) {
            return Err(bad(format!("GGUF version {v} non gérée")));
        }
        let (nt, nk) = (r.len(1 << 20)?, r.len(1 << 20)?);
        let mut align = 32u64;
        for _ in 0..nk {
            let k = r.str()?;
            let t = r.u32()?;
            let v = r.val(t)?;
            if let ("general.alignment", Val::Int(a)) = (k.as_str(), &v) {
                align = (*a).max(1) as u64;
            }
            self.meta.entry(k).or_insert(v);
        }
        let file = self.files.len();
        if file == 0 {
            self.meta_end = r.1;
        }
        let mut list = Vec::with_capacity(nt);
        for _ in 0..nt {
            let name = r.str()?;
            let nd = r.u32()?;
            if nd > 5 {
                return Err(bad("tenseur à plus de 5 dimensions"));
            }
            let dims: Vec<usize> = (0..nd).map(|_| r.len(1 << 40)).collect::<io::Result<_>>()?;
            // Assez pour tout modèle réel, et loin des débordements.
            if dims.is_empty() || dims.iter().try_fold(1u64, |a, d| a.checked_mul(*d as u64)).is_none_or(|n| n == 0 || n > 1 << 40) {
                return Err(bad("dimensions de tenseur incohérentes"));
            }
            let raw = r.u32()?;
            list.push((name, Tensor { dims, raw, file, offset: r.u64()? }));
        }
        let base = r.1.next_multiple_of(align);
        for (n, mut t) in list {
            let len = t.ty().map_or(0, |ty| ty.row_bytes(t.len()) as u64);
            t.offset = t.offset.saturating_add(base);
            if t.offset.saturating_add(len) > size {
                return Err(bad("modèle incomplet : le téléchargement s'est arrêté avant la fin"));
            }
            self.tensors.insert(n, t);
        }
        self.files.push(path.to_owned());
        Ok(())
    }

    pub fn str(&self, k: &str) -> Option<&str> {
        if let Some(Val::Str(s)) = self.meta.get(k) { Some(s) } else { None }
    }
    pub fn int(&self, k: &str) -> Option<i64> {
        match self.meta.get(k) {
            Some(Val::Int(i)) => Some(*i),
            Some(Val::Bool(b)) => Some(*b as i64),
            _ => None,
        }
    }
    pub fn float(&self, k: &str) -> Option<f32> {
        match self.meta.get(k) {
            Some(Val::Float(f)) => Some(*f as f32),
            Some(Val::Int(i)) => Some(*i as f32),
            _ => None,
        }
    }
    pub fn strs(&self, k: &str) -> &[String] {
        if let Some(Val::Strs(s)) = self.meta.get(k) { s } else { &[] }
    }
    pub fn ints(&self, k: &str) -> &[i64] {
        if let Some(Val::Ints(s)) = self.meta.get(k) { s } else { &[] }
    }
    pub fn arch(&self) -> &str {
        self.str("general.architecture").unwrap_or("")
    }
    /// Métadonnée propre à l'architecture : `a("block_count")` lit `qwen3moe.block_count`.
    pub fn a(&self, k: &str) -> Option<i64> {
        self.int(&format!("{}.{k}", self.arch()))
    }
    pub fn af(&self, k: &str) -> Option<f32> {
        self.float(&format!("{}.{k}", self.arch()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_files_are_read_and_checked() {
        let p = std::env::temp_dir().join(format!("cstudio-plain-{}.safetensors", std::process::id()));
        let write = |shape: &str, to: u32| {
            let head = format!(r#"{{"__metadata__":{{"format":"pt"}},"a":{{"dtype":"F16","shape":{shape},"data_offsets":[4,{to}]}}}}"#);
            let mut b = (head.len() as u64).to_le_bytes().to_vec();
            b.extend(head.as_bytes());
            b.extend([0; 16]);
            std::fs::write(&p, &b).unwrap();
            (Gguf::open(&p), 8 + head.len() as u64)
        };
        let (g, base) = write("[3,2]", 16);
        let t = g.unwrap().tensors["a"].clone();
        assert_eq!((t.dims, t.raw, t.offset), (vec![2, 3], 1, base + 4));
        assert!(write("[3,3]", 16).0.is_err()); // taille fausse
        assert!(write("[3,3]", 22).0.is_err()); // fichier trop court
        std::fs::remove_file(p).unwrap();
    }

    #[test]
    fn damaged_files_are_refused() {
        let mut b = b"GGUF".to_vec();
        b.extend(3u32.to_le_bytes());
        b.extend(1u64.to_le_bytes()); // un tenseur
        b.extend(0u64.to_le_bytes());
        b.extend(1u64.to_le_bytes());
        b.push(b'x');
        b.extend(2u32.to_le_bytes());
        let head = b.clone();
        let p = std::env::temp_dir().join(format!("cstudio-gguf-{}.gguf", std::process::id()));
        for (d, off) in [([1u64 << 39, 1 << 39], 0u64), ([0, 4], 0), ([64, 64], 0), ([1, 1], u64::MAX - 8)] {
            let mut b = head.clone();
            d.iter().for_each(|d| b.extend(d.to_le_bytes()));
            b.extend(0u32.to_le_bytes());
            b.extend(off.to_le_bytes());
            b.extend([0; 64]);
            std::fs::write(&p, &b).unwrap();
            assert!(Gguf::open(&p).is_err(), "{d:?} {off}");
            std::fs::write(&p, &b[..b.len() - 90]).unwrap();
            assert!(Gguf::open(&p).is_err());
        }
        std::fs::remove_file(p).unwrap();
    }
}
