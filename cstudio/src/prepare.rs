//! Prépare un modèle MoE : ses experts passent en deux couches, alignées pour la lecture directe.
//!
//! Le dossier obtenu se suffit à lui-même : `base.gguf` (tout sauf les experts), `experts.bin`, `carte.json`.

use crate::experts::{LayerMap, Part, aligned};
use crate::gguf::Gguf;
use crate::model::Config;
use crate::os::{Direct, PAGE, Region};
use crate::quant::{DETAIL, SKETCH, Ty, decode, sketch_of, split_q4k};
use serde_json::{Value, json};
use std::fs::File;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

const NAMES: [&str; 3] = ["ffn_gate_exps", "ffn_up_exps", "ffn_down_exps"];

pub struct Prepared {
    pub base: PathBuf,
    pub experts: PathBuf,
    pub maps: Vec<LayerMap>,
}

/// Le plan de rangement, calculé depuis le GGUF d'origine.
fn plan(g: &Gguf, c: &Config) -> Result<Vec<LayerMap>, String> {
    let mut at = 0u64;
    (0..c.layers)
        .map(|l| {
            let (mut s, mut d) = (0, 0);
            let mut parts = Vec::with_capacity(3);
            for (i, n) in NAMES.iter().enumerate() {
                let t = g.tensors.get(&format!("blk.{l}.{n}.weight")).ok_or_else(|| format!("couche {l} : experts absents"))?;
                let ty = t.ty().ok_or_else(|| format!("format de poids {} non géré", t.raw))?;
                let (ins, outs) = if i == 2 { (c.ff, c.dim) } else { (c.dim, c.ff) };
                if t.dims != [ins, outs, c.experts] || ins % 256 != 0 {
                    return Err(format!("couche {l} : dimensions d'experts non gérées"));
                }
                let p = Part { ty, ins, outs, sketch: s, detail: d };
                s += p.sketch_len();
                d += p.detail_len().next_multiple_of(64);
                parts.push(p);
            }
            let m = LayerMap { parts: [parts[0], parts[1], parts[2]], at, sketch_len: aligned(s), detail_len: aligned(d) };
            at += m.stride() * c.experts as u64;
            Ok(m)
        })
        .collect()
}

/// Place nécessaire pour préparer ce modèle, en octets.
pub fn needed(g: &Gguf) -> Result<u64, String> {
    let c = Config::new(g)?;
    let experts: u64 = plan(g, &c)?.iter().map(|m| m.stride() * c.experts as u64).sum();
    let base: u64 = g.tensors.iter().filter(|(n, _)| !is_expert(n)).filter_map(|(_, t)| t.ty().map(|y| y.row_bytes(t.len()) as u64)).sum();
    Ok(experts + base + (32 << 20))
}

fn is_expert(name: &str) -> bool {
    NAMES.iter().any(|n| name.contains(n))
}

/// Convertit `src` dans le dossier `dir`. `progress` reçoit l'avancement de 0 à 1.
pub fn prepare(src: &Path, dir: &Path, threads: usize, stop: &AtomicBool, progress: &(dyn Fn(f32) + Sync)) -> Result<Prepared, String> {
    let g = Gguf::open(src).map_err(|e| e.to_string())?;
    let c = Config::new(&g)?;
    let maps = plan(&g, &c)?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let io = |e: std::io::Error| format!("écriture du modèle : {e}");
    let part = dir.join("experts.partiel");
    let mut out = File::create(&part).map_err(io)?;
    let files = g.files.iter().map(|p| Direct::open(p).map_err(|e| e.to_string())).collect::<Result<Vec<_>, _>>()?;
    for (l, m) in maps.iter().enumerate() {
        let tensors = NAMES.map(|n| &g.tensors[&format!("blk.{l}.{n}.weight")]);
        // Lots de 8 experts : peu de mémoire, et assez de travail pour tous les fils.
        for first in (0..c.experts).step_by(8) {
            if stop.load(Relaxed) {
                drop(out);
                let _ = std::fs::remove_file(&part);
                return Err("préparation annulée".into());
            }
            let count = (c.experts - first).min(8);
            let mut src = Vec::with_capacity(3);
            for (t, p) in tensors.iter().zip(&m.parts) {
                let one = p.outs * p.ty.row_bytes(p.ins);
                src.push(crate::model::read_block(&files[t.file], t.offset + (first * one) as u64, count * one)?);
            }
            let stride = m.stride() as usize;
            let mut buf = Region::new(stride * count).ok_or("mémoire insuffisante")?;
            let next = AtomicUsize::new(0);
            let slots: Vec<std::sync::Mutex<&mut [u8]>> = buf.chunks_exact_mut(stride).take(count).map(std::sync::Mutex::new).collect();
            std::thread::scope(|s| {
                for _ in 0..threads.max(1) {
                    s.spawn(|| {
                        crate::os::background_priority();
                        loop {
                            let e = next.fetch_add(1, Relaxed);
                            if e >= count {
                                return;
                            }
                            let mut o = slots[e].lock().unwrap();
                            let (sk, de) = o.split_at_mut(m.sketch_len);
                            for (p, (r, skip)) in m.parts.iter().zip(&src) {
                                let one = p.outs * p.ty.row_bytes(p.ins);
                                convert(p, &r[skip + e * one..][..one], &mut sk[p.sketch..][..p.sketch_len()], &mut de[p.detail..][..p.detail_len()]);
                            }
                        }
                    });
                }
            });
            drop(slots);
            out.write_all(&buf[..stride * count]).map_err(io)?;
            progress((l * c.experts + first + count) as f32 / (maps.len() * c.experts) as f32);
        }
    }
    out.sync_all().map_err(io)?;
    drop(out);
    write_base(&g, &dir.join("base.gguf")).map_err(io)?;
    std::fs::rename(&part, dir.join("experts.bin")).map_err(io)?;
    // Écrite en dernier : un dossier sans carte est une préparation interrompue.
    std::fs::write(dir.join("carte.json"), map_json(&maps).to_string()).map_err(io)?;
    open(dir)
}

fn convert(p: &Part, src: &[u8], sk: &mut [u8], de: &mut [u8]) {
    if p.split() {
        for ((b, s), d) in src.chunks_exact(144).zip(sk.chunks_exact_mut(SKETCH)).zip(de.chunks_exact_mut(DETAIL)) {
            split_q4k(b, s, d);
        }
        return;
    }
    de.copy_from_slice(src);
    let mut f = vec![0f32; p.ins];
    for (row, s) in src.chunks_exact(p.ty.row_bytes(p.ins)).zip(sk.chunks_exact_mut(p.ins / 256 * SKETCH)) {
        decode(p.ty, row, &mut f);
        f.chunks_exact(256).zip(s.chunks_exact_mut(SKETCH)).for_each(|(x, s)| sketch_of(x, s));
    }
}

fn map_json(maps: &[LayerMap]) -> Value {
    let part = |p: &Part| json!([ty_id(p.ty), p.ins, p.outs, p.sketch, p.detail]);
    json!({"version": 1, "couches": maps.iter().map(|m| json!({
        "parts": m.parts.iter().map(part).collect::<Vec<_>>(), "at": m.at, "sketch": m.sketch_len, "detail": m.detail_len
    })).collect::<Vec<_>>()})
}

fn ty_id(t: Ty) -> u32 {
    (0..64).find(|i| Ty::from_gguf(*i) == Some(t)).unwrap()
}

/// Ouvre un modèle préparé, en vérifiant que les zones décrites tiennent dans le fichier.
pub fn open(dir: &Path) -> Result<Prepared, String> {
    let bad = || "modèle préparé illisible : relance sa préparation".to_owned();
    let v: Value = serde_json::from_slice(&std::fs::read(dir.join("carte.json")).map_err(|_| bad())?).map_err(|_| bad())?;
    let experts = dir.join("experts.bin");
    let size = std::fs::metadata(&experts).map_err(|_| bad())?.len();
    // Bornes larges, qui rendent tout débordement impossible dans les calculs de taille.
    let n = |v: &Value| v.as_u64().filter(|n| *n < 1 << 31).map(|n| n as usize);
    let mut maps = vec![];
    for l in v["couches"].as_array().filter(|_| v["version"] == 1).ok_or_else(bad)? {
        let mut parts = vec![];
        for p in l["parts"].as_array().ok_or_else(bad)? {
            let ty = n(&p[0]).and_then(|t| Ty::from_gguf(t as u32)).ok_or_else(bad)?;
            let f = |i: usize| n(&p[i]).ok_or_else(bad);
            parts.push(Part { ty, ins: f(1)?, outs: f(2)?, sketch: f(3)?, detail: f(4)? });
        }
        let g = |k: &str| n(&l[k]).ok_or_else(bad);
        let m = LayerMap { parts: parts.try_into().map_err(|_| bad())?, at: l["at"].as_u64().filter(|a| *a < 1 << 48 && a % PAGE as u64 == 0).ok_or_else(bad)?, sketch_len: g("sketch")?, detail_len: g("detail")? };
        let fits = m.parts.iter().all(|p| p.ins % 256 == 0 && p.ins <= 1 << 20 && p.outs <= 1 << 20 && p.sketch + p.sketch_len() <= m.sketch_len && p.detail + p.detail_len() <= m.detail_len);
        if !fits || m.sketch_len % PAGE != 0 || m.detail_len % PAGE != 0 || m.at + m.stride() > size {
            return Err(bad());
        }
        maps.push(m);
    }
    Ok(Prepared { base: dir.join("base.gguf"), experts, maps })
}

/// Recopie le GGUF sans ses experts : en-tête et métadonnées à l'identique.
fn write_base(g: &Gguf, to: &Path) -> std::io::Result<()> {
    let mut keep: Vec<_> = g.tensors.iter().filter(|(n, _)| !is_expert(n)).collect();
    keep.sort_by_key(|(_, t)| (t.file, t.offset));
    let mut src = g.files.iter().map(File::open).collect::<Result<Vec<_>, _>>()?;
    let mut w = BufWriter::new(File::create(to)?);
    let mut head = vec![0u8; g.meta_end as usize];
    src[0].read_exact(&mut head)?;
    head[8..16].copy_from_slice(&(keep.len() as u64).to_le_bytes());
    w.write_all(&head)?;
    let align = g.int("general.alignment").unwrap_or(32).max(1) as u64;
    let mut off = 0u64;
    let size = |t: &crate::gguf::Tensor| t.ty().map_or(0, |y| y.row_bytes(t.len()) as u64);
    for (n, t) in &keep {
        w.write_all(&(n.len() as u64).to_le_bytes())?;
        w.write_all(n.as_bytes())?;
        w.write_all(&(t.dims.len() as u32).to_le_bytes())?;
        for d in &t.dims {
            w.write_all(&(*d as u64).to_le_bytes())?;
        }
        w.write_all(&t.raw.to_le_bytes())?;
        w.write_all(&off.to_le_bytes())?;
        off = (off + size(t)).next_multiple_of(align);
    }
    let pad = |w: &mut BufWriter<File>| -> std::io::Result<()> {
        let p = w.stream_position()?;
        w.write_all(&vec![0; (p.next_multiple_of(align) - p) as usize])
    };
    pad(&mut w)?;
    for (_, t) in &keep {
        src[t.file].seek(SeekFrom::Start(t.offset))?;
        std::io::copy(&mut (&mut src[t.file]).take(size(t)), &mut w)?;
        pad(&mut w)?;
    }
    w.into_inner().map_err(|e| e.into_error())?.sync_all()
}
