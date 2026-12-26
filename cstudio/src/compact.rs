//! Compression en flux : un modèle safetensors traverse la mémoire par petits morceaux et ressort en GGUF 4 bits.
//! L'original n'est jamais écrit sur le disque, et la mémoire utilisée ne dépend pas de la taille du modèle.

use crate::quant::{Ty, f16_to_f32};
use serde_json::Value;
use std::collections::HashSet;
use std::fs::File;
use std::io;
use std::os::windows::fs::FileExt;

/// Taille des morceaux lus, en octets d'origine.
const CHUNK: usize = 8 << 20;
const ALIGN: u64 = 32;

struct Item {
    name: String,
    /// Dans l'ordre de GGUF : la dimension la plus serrée d'abord.
    dims: Vec<u64>,
    from: Ty,
    to: Ty,
    /// Place dans les données du fichier d'origine, puis dans celles du GGUF.
    src: (u64, u64),
    dst: u64,
}
impl Item {
    fn len(&self) -> u64 {
        self.dims.iter().product()
    }
    fn out(&self) -> u64 {
        bytes(self.to, self.len())
    }
}

fn bytes(t: Ty, n: u64) -> u64 {
    let (v, b) = t.block();
    n / v as u64 * b as u64
}

fn code(t: Ty) -> u32 {
    match t {
        Ty::F32 => 0,
        Ty::F16 => 1,
        Ty::Q4_0 => 2,
        _ => 8,
    }
}

/// Un des fichiers du modèle d'origine.
pub struct Shard {
    /// Octets avant les données : la longueur de l'en-tête, puis l'en-tête.
    pub head: u64,
    pub size: u64,
    items: Vec<Item>,
}

pub struct Plan {
    pub shards: Vec<Shard>,
    /// En-tête du GGUF, complété jusqu'au début des données.
    pub header: Vec<u8>,
    pub total: u64,
}

/// Ce que devient un tenseur. Les réglages fins restent intacts, l'attention garde 8 bits, le gros passe à 4.
fn target(name: &str, dims: &[u64], from: Ty) -> Ty {
    let plain = if from == Ty::F16 { Ty::F16 } else { Ty::F32 };
    let small = dims.len() < 2 || dims[1..].iter().product::<u64>() == 1 || !dims[0].is_multiple_of(32);
    let keep = ["embed", "norm", "router", "shift_table", "modulation", "proj_out", "final_layer", "_in.", "pad_token"];
    if small || name.ends_with(".bias") || name.ends_with(".scale") || keep.iter().any(|k| name.contains(k)) {
        plain
    } else if dims.len() == 3 || !(name.contains("attn") || name.contains("shared_experts")) {
        Ty::Q4_0
    } else {
        Ty::Q8_0
    }
}

fn bad(m: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, m.into())
}

/// Prépare le fichier final à partir des en-têtes des fichiers d'origine : (en-tête JSON, taille totale).
pub fn plan(heads: &[(Vec<u8>, u64)]) -> io::Result<Plan> {
    let (mut shards, mut at, mut seen) = (vec![], 0u64, HashSet::new());
    for (json, size) in heads {
        let v: Value = serde_json::from_slice(json).map_err(|_| bad("en-tête illisible"))?;
        let head = json.len() as u64 + 8;
        let mut items = vec![];
        for (name, t) in v.as_object().ok_or_else(|| bad("en-tête inattendu"))? {
            if name == "__metadata__" {
                continue;
            }
            let from = match t["dtype"].as_str() {
                Some("F32") => Ty::F32,
                Some("F16") => Ty::F16,
                Some("BF16") => Ty::BF16,
                d => return Err(bad(format!("format {} non pris en charge ({name})", d.unwrap_or("inconnu")))),
            };
            let ints = |k: &str| t[k].as_array().and_then(|a| a.iter().map(Value::as_u64).collect::<Option<Vec<u64>>>()).ok_or_else(|| bad(format!("fiche de {name}")));
            let (mut dims, o) = (ints("shape")?, ints("data_offsets")?);
            dims.reverse();
            if dims.is_empty() {
                dims.push(1);
            }
            let n = dims.iter().try_fold(1u64, |a, d| a.checked_mul(*d)).filter(|n| *n > 0 && *n < 1 << 40);
            let ok = o.len() == 2 && o[0] <= o[1] && head.checked_add(o[1]).is_some_and(|e| e <= *size) && n.is_some_and(|n| bytes(from, n) == o[1] - o[0]);
            if !ok || dims.len() > 4 || name.len() > 63 || !seen.insert(name.clone()) {
                return Err(bad(format!("tenseur invalide : {name}")));
            }
            items.push(Item { to: target(name, &dims, from), name: name.clone(), dims, from, src: (o[0], o[1]), dst: 0 });
        }
        items.sort_by_key(|i| i.src.0);
        if items.windows(2).any(|w| w[0].src.1 > w[1].src.0) {
            return Err(bad("tenseurs superposés"));
        }
        for i in &mut items {
            i.dst = at;
            at = (at + i.out()).next_multiple_of(ALIGN);
        }
        shards.push(Shard { head, size: *size, items });
    }
    let mut h = b"GGUF".to_vec();
    h.extend(3u32.to_le_bytes());
    h.extend((seen.len() as u64).to_le_bytes());
    let meta = [("converter.name", "CStudio")];
    h.extend((meta.len() as u64).to_le_bytes());
    let text = |h: &mut Vec<u8>, s: &str| {
        h.extend((s.len() as u64).to_le_bytes());
        h.extend(s.as_bytes());
    };
    for (k, v) in meta {
        text(&mut h, k);
        h.extend(8u32.to_le_bytes());
        text(&mut h, v);
    }
    for i in shards.iter().flat_map(|s| &s.items) {
        text(&mut h, &i.name);
        h.extend((i.dims.len() as u32).to_le_bytes());
        i.dims.iter().for_each(|d| h.extend(d.to_le_bytes()));
        h.extend(code(i.to).to_le_bytes());
        h.extend(i.dst.to_le_bytes());
    }
    h.resize(h.len().next_multiple_of(ALIGN as usize), 0);
    let total = h.len() as u64 + at;
    Ok(Plan { shards, header: h, total })
}

/// Reçoit un fichier d'origine dans l'ordre et écrit sa version compressée à sa place.
pub struct Pour<'a> {
    shard: &'a Shard,
    out: &'a File,
    base: u64,
    /// Octets d'origine reçus, tenseur en cours, valeurs déjà écrites de ce tenseur.
    at: u64,
    item: usize,
    wrote: u64,
    wait: Vec<u8>,
}

impl<'a> Pour<'a> {
    pub fn new(plan: &'a Plan, shard: usize, out: &'a File) -> Self {
        Pour { shard: &plan.shards[shard], out, base: plan.header.len() as u64, at: 0, item: 0, wrote: 0, wait: Vec::with_capacity(CHUNK) }
    }

    pub fn push(&mut self, mut b: &[u8]) -> io::Result<()> {
        while !b.is_empty() {
            let Some(i) = self.shard.items.get(self.item) else {
                self.at += b.len() as u64;
                return Ok(());
            };
            let (from, end) = (self.shard.head + i.src.0, self.shard.head + i.src.1);
            if self.at < from {
                let n = ((from - self.at) as usize).min(b.len());
                self.at += n as u64;
                b = &b[n..];
                continue;
            }
            let n = ((end - self.at) as usize).min(b.len()).min(CHUNK - self.wait.len());
            self.wait.extend_from_slice(&b[..n]);
            self.at += n as u64;
            b = &b[n..];
            if self.wait.len() == CHUNK || self.at == end {
                // Un morceau contient toujours des blocs entiers : 8 Mio se divise par 32 valeurs de 4 octets.
                let o = convert(&self.wait, i.from, i.to);
                write_at(self.out, &o, self.base + i.dst + bytes(i.to, self.wrote))?;
                self.wrote += (self.wait.len() / i.from.block().1) as u64;
                self.wait.clear();
            }
            if self.at == end {
                self.item += 1;
                self.wrote = 0;
            }
        }
        Ok(())
    }

    /// Vrai si tout le fichier d'origine est passé.
    pub fn done(&self) -> bool {
        self.at == self.shard.size && self.item == self.shard.items.len()
    }
}

fn write_at(f: &File, mut b: &[u8], mut at: u64) -> io::Result<()> {
    while !b.is_empty() {
        let n = f.seek_write(b, at)?;
        if n == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        b = &b[n..];
        at += n as u64;
    }
    Ok(())
}

fn floats(b: &[u8], t: Ty, out: &mut Vec<f32>) {
    out.clear();
    match t {
        Ty::F32 => out.extend(b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))),
        Ty::BF16 => out.extend(b.chunks_exact(2).map(|c| f32::from_bits((u16::from_le_bytes([c[0], c[1]]) as u32) << 16))),
        _ => out.extend(b.chunks_exact(2).map(|c| f16_to_f32(u16::from_le_bytes([c[0], c[1]])))),
    }
}

/// Convertit un morceau sur tous les cœurs physiques.
fn convert(b: &[u8], from: Ty, to: Ty) -> Vec<u8> {
    if from == to {
        return b.to_vec();
    }
    let size = from.block().1;
    let n = b.len() / size;
    let (vals, out) = to.block();
    let mut o = vec![0u8; n / vals * out];
    let threads = crate::os::physical_cores().max(1);
    let part = (n / vals).div_ceil(threads).max(1);
    std::thread::scope(|s| {
        for (src, dst) in b.chunks(part * vals * size).zip(o.chunks_mut(part * out)) {
            s.spawn(move || {
                let mut x = Vec::with_capacity(1024);
                for (src, dst) in src.chunks(1024 * size).zip(dst.chunks_mut(1024 / vals * out)) {
                    floats(src, from, &mut x);
                    match to {
                        Ty::Q4_0 => x.chunks_exact(32).zip(dst.chunks_exact_mut(18)).for_each(|(x, d)| q4(x.try_into().unwrap(), d)),
                        Ty::Q8_0 => x.chunks_exact(32).zip(dst.chunks_exact_mut(34)).for_each(|(x, d)| q8(x, d)),
                        _ => x.iter().zip(dst.chunks_exact_mut(4)).for_each(|(x, d)| d.copy_from_slice(&x.to_le_bytes())),
                    }
                }
            });
        }
    });
    o
}

/// f32 vers f16, au plus proche, sans instruction particulière.
fn half(v: f32) -> u16 {
    let s = (v.to_bits() >> 16 & 0x8000) as u16;
    let a = v.abs();
    if a.is_nan() {
        return s | 0x7e00;
    }
    if a >= 65520.0 {
        return s | 0x7c00;
    }
    if a < 6.103_515_6e-5 {
        return s | (a * 16_777_216.0).round_ties_even() as u16;
    }
    let b = a.to_bits();
    let (m, r) = ((b - 0x3800_0000) >> 13, b & 0x1fff);
    s | (m + (r > 0x1000 || r == 0x1000 && m & 1 == 1) as u32) as u16
}

/// Un bloc Q4_0. Le format n'a qu'une échelle : on garde, parmi neuf, celle qui déforme le moins le bloc.
fn q4(x: &[f32; 32], d: &mut [u8]) {
    let max = x.iter().fold(0f32, |m, v| if v.abs() > m.abs() { *v } else { m });
    if max == 0.0 || !max.is_finite() {
        d.fill(0x88);
        d[..2].fill(0);
        return;
    }
    let (mut best, mut keep, mut scale) = (-1f32, [0f32; 32], 0f32);
    for k in 0..9 {
        let inv = -(8.0 - 0.35 * k as f32) / max;
        let mut l = [0f32; 32];
        // Arrondi par addition : vectorisé par le compilateur.
        for (l, x) in l.iter_mut().zip(x) {
            *l = ((x * inv).clamp(-8.0, 7.0) + 12_582_912.0) - 12_582_912.0;
        }
        let (mut xl, mut ll) = ([0f32; 8], [0f32; 8]);
        for (l, x) in l.chunks_exact(8).zip(x.chunks_exact(8)) {
            for i in 0..8 {
                xl[i] += x[i] * l[i];
                ll[i] += l[i] * l[i];
            }
        }
        let (xl, ll) = (xl.iter().sum::<f32>(), ll.iter().sum::<f32>());
        if ll > 0.0 && xl * xl / ll > best {
            (best, keep, scale) = (xl * xl / ll, l, xl / ll);
        }
    }
    d[..2].copy_from_slice(&half(scale).to_le_bytes());
    for i in 0..16 {
        d[2 + i] = (keep[i] + 8.0) as u8 | ((keep[i + 16] + 8.0) as u8) << 4;
    }
}

fn q8(x: &[f32], d: &mut [u8]) {
    let k = x.iter().fold(0f32, |m, v| m.max(v.abs())) / 127.0;
    let inv = if k > 0.0 { 1.0 / k } else { 0.0 };
    d[..2].copy_from_slice(&half(k).to_le_bytes());
    for (d, x) in d[2..].iter_mut().zip(x) {
        *d = (x * inv).round() as i8 as u8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gguf::Gguf;

    fn noise(n: usize) -> Vec<f32> {
        let mut s = 1u64;
        let mut u = || {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (s >> 40) as f32 / (1u64 << 24) as f32
        };
        (0..n).map(|_| ((0..6).map(|_| u()).sum::<f32>() - 3.0) * 0.02).collect()
    }
    fn back(d: &[u8]) -> Vec<f32> {
        let k = f16_to_f32(u16::from_le_bytes([d[0], d[1]]));
        (0..32).map(|i| ((d[2 + i % 16] >> (i / 16 * 4) & 15) as f32 - 8.0) * k).collect()
    }

    #[test]
    fn halves_match_the_hardware() {
        for v in [0.0f32, 1.0, -2.5, 0.1, 65504.0, 1e-7, -3.3e-5, 6.1e-5, 0.333_333, 1e9, 65519.0, 2049.0, 2051.0] {
            let mut h = [0u16];
            // SAFETY: machine de test avec F16C.
            unsafe { crate::quant::to_f16(&[v], h.as_mut_ptr()) };
            assert_eq!(half(v), h[0], "{v}");
        }
    }

    /// Notre choix d'échelle déforme moins que la méthode habituelle, à taille égale.
    #[test]
    fn four_bits_lose_less_than_usual() {
        let (mut ours, mut usual) = (0f64, 0f64);
        for x in noise(32 * 4000).chunks_exact(32) {
            let mut d = [0u8; 18];
            q4(x.try_into().unwrap(), &mut d);
            ours += x.iter().zip(back(&d)).map(|(a, b)| ((a - b) as f64).powi(2)).sum::<f64>();
            let k = x.iter().fold(0f32, |m, v| if v.abs() > m.abs() { *v } else { m }) / -8.0;
            usual += x.iter().map(|a| ((a - (((a / k + 8.5) as i32).min(15) as f32 - 8.0) * k) as f64).powi(2)).sum::<f64>();
        }
        println!("erreur : {:.3} de la méthode habituelle", ours / usual);
        assert!(ours < usual * 0.95);
    }

    #[test]
    fn a_model_goes_through_in_pieces() {
        let experts = noise(64 * 32 * 4);
        let bias = [1.5f32, -2.0];
        let mut data: Vec<u8> = experts.iter().flat_map(|v| ((v.to_bits() >> 16) as u16).to_le_bytes()).collect();
        let n = data.len();
        data.extend(bias.iter().flat_map(|v| v.to_le_bytes()));
        let json = format!(r#"{{"__metadata__":{{"a":"b"}},"b.0.experts.w1":{{"dtype":"BF16","shape":[4,32,64],"data_offsets":[0,{n}]}},"b.0.bias":{{"dtype":"F32","shape":[2],"data_offsets":[{n},{}]}}}}"#, n + 8);
        let mut file = (json.len() as u64).to_le_bytes().to_vec();
        file.extend(json.as_bytes());
        file.extend(&data);
        let p = plan(&[(json.clone().into_bytes(), file.len() as u64)]).unwrap();
        let path = std::env::temp_dir().join(format!("cstudio-flux-{}.gguf", std::process::id()));
        let f = File::options().read(true).write(true).create(true).truncate(true).open(&path).unwrap();
        write_at(&f, &p.header, 0).unwrap();
        f.set_len(p.total).unwrap();
        let mut w = Pour::new(&p, 0, &f);
        file.chunks(777).for_each(|c| w.push(c).unwrap());
        assert!(w.done());
        drop(f);
        let g = Gguf::open(&path).unwrap();
        let t = &g.tensors["b.0.experts.w1"];
        assert_eq!((t.dims.as_slice(), t.ty()), (&[64, 32, 4][..], Some(Ty::Q4_0)));
        let all = std::fs::read(&path).unwrap();
        let err: f32 = all[t.offset as usize..].chunks_exact(18).zip(experts.chunks_exact(32)).map(|(d, x)| back(d).iter().zip(x).map(|(a, b)| (a - b).powi(2)).sum::<f32>()).sum();
        assert!(err / experts.iter().map(|x| x * x).sum::<f32>() < 0.01, "{err}");
        let b = &g.tensors["b.0.bias"];
        assert_eq!(&all[b.offset as usize..][..8], bias.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>());
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn refuses_broken_headers() {
        for j in [r#"{"a":{"dtype":"F32","shape":[4],"data_offsets":[0,8]}}"#, r#"{"a":{"dtype":"F32","shape":[4],"data_offsets":[0,16]},"b":{"dtype":"F32","shape":[4],"data_offsets":[8,24]}}"#, r#"{"a":{"dtype":"I8","shape":[4],"data_offsets":[0,4]}}"#, "[]"] {
            assert!(plan(&[(j.as_bytes().to_vec(), 1000)]).is_err(), "{j}");
        }
        assert!(plan(&[(br#"{"a":{"dtype":"F32","shape":[4],"data_offsets":[0,16]}}"#.to_vec(), 20)]).is_err());
    }
}
