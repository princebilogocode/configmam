//! Les experts d'un modèle MoE, répartis entre la mémoire et le SSD.
//!
//! Chaque expert a deux couches : l'ébauche et le détail. Le cache garde les plus demandés, et le SSD
//! apporte les autres pendant que le processeur calcule ceux qui sont déjà là.

use crate::math::silu_mul;
use crate::os::{self, Direct, PAGE, Region};
use crate::pool::{Out, Pool};
use crate::quant::{DETAIL, Input, SKETCH, Ty, dot_layers, dot_n};
use crate::vram::{Fetched, Vram};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Ce qu'un calcul exige des experts.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Need {
    /// Les poids complets, quitte à attendre le SSD.
    Exact,
    /// Une part d'erreur tolérée, de 0 (exact) à 1. Un expert ignoré coûte son poids dans la réponse, une
    /// ébauche environ un tiers : on ne lit que ce qui ramène chaque token sous cette part.
    Within(f32),
    /// Seulement ce qui est déjà en mémoire : sert à proposer des mots, vérifiés ensuite.
    Memory,
}

/// Une matrice d'expert dans le fichier préparé. Positions relatives au début de sa couche.
#[derive(Clone, Copy, Debug)]
pub struct Part {
    pub ty: Ty,
    pub ins: usize,
    pub outs: usize,
    pub sketch: usize,
    pub detail: usize,
}
impl Part {
    /// Un Q4_K est coupé en deux ; les autres formats sont gardés entiers dans le détail.
    pub fn split(&self) -> bool {
        self.ty == Ty::Q4_K
    }
    pub fn sketch_len(&self) -> usize {
        self.outs * self.ins / 256 * SKETCH
    }
    pub fn detail_len(&self) -> usize {
        if self.split() { self.outs * self.ins / 256 * DETAIL } else { self.outs * self.ty.row_bytes(self.ins) }
    }
}

/// Une couche du modèle : `gate`, `up`, `down`, puis où sont les experts dans le fichier.
#[derive(Clone, Debug)]
pub struct LayerMap {
    pub parts: [Part; 3],
    pub at: u64,
    pub sketch_len: usize,
    pub detail_len: usize,
}
impl LayerMap {
    pub fn stride(&self) -> u64 {
        (self.sketch_len + self.detail_len) as u64
    }
}

/// Erreur relative d'une ébauche de 2 bits.
const SKETCH_COST: f32 = 0.35;

const S: usize = 0;
const D: usize = 1;

struct Req {
    id: usize,
    layer: usize,
    at: u64,
    buf: Region,
    urgent: bool,
}
struct Done {
    id: usize,
    buf: Result<Region, String>,
    /// Vient de la carte graphique.
    card: bool,
}

struct Queue {
    list: Mutex<(VecDeque<Req>, bool)>,
    wake: Condvar,
}

#[derive(Clone, Copy, Default, Debug)]
pub struct Stats {
    /// Experts servis complets depuis la mémoire, servis en ébauche, attendus depuis le SSD, ignorés (proposition).
    pub hits: u64,
    pub sketched: u64,
    pub misses: u64,
    pub skipped: u64,
    pub read: u64,
    pub wait: Duration,
    pub vram_used: u64,
    pub vram_budget: u64,
    /// Octets ramenés de la carte.
    pub fetched: u64,
    pub used: u64,
    pub budget: u64,
    pub total: u64,
}

pub struct Limits {
    /// Mémoire à laisser libre pour le reste du PC.
    pub keep_free: u64,
    /// Plafond du cache, 0 : aucun.
    pub max: u64,
    /// Se servir de la mémoire de la carte graphique.
    pub vram: bool,
}

pub struct Experts {
    maps: Vec<LayerMap>,
    n: usize,
    active: usize,
    dim: usize,
    ff: usize,
    /// Deux cases par expert : ébauche, détail.
    slots: Vec<Option<Region>>,
    /// Popularité, avec oubli : chaque usage pèse un peu plus que le précédent.
    heat: Vec<f32>,
    weight: f32,
    loading: Vec<bool>,
    pinned: Vec<bool>,
    queue: Arc<Queue>,
    done: Mutex<Receiver<Done>>,
    vram: Option<Vram>,
    pending: usize,
    pub stats: Stats,
    pub limits: Limits,
    checked: Instant,
    profile: PathBuf,
    inputs: Vec<Input>,
    other: Vec<Input>,
}

/// Lectures simultanées par disque : assez pour remplir la file d'un SSD SATA.
const READERS: usize = 6;
/// Experts en cours de lecture au plus : borne la mémoire en transit.
const WINDOW: usize = 24;

impl Experts {
    /// `files` : le modèle préparé, et éventuellement sa copie sur un second disque.
    pub fn open(files: &[PathBuf], maps: Vec<LayerMap>, n: usize, active: usize, dim: usize, ff: usize, limits: Limits) -> Result<Experts, String> {
        let size = std::fs::metadata(&files[0]).map_err(|e| e.to_string())?.len();
        for m in &maps {
            let shapes = m.parts.iter().enumerate().all(|(i, p)| (p.ins, p.outs) == if i == 2 { (ff, dim) } else { (dim, ff) });
            if !shapes || m.at + m.stride() * n as u64 > size {
                return Err("modèle préparé illisible : relance sa préparation".into());
            }
        }
        let (tx, done) = channel();
        let queue = Arc::new(Queue { list: Mutex::new((VecDeque::new(), false)), wake: Condvar::new() });
        for f in files {
            for _ in 0..READERS {
                let d = Direct::open(f).map_err(|e| format!("{} : {e}", f.display()))?;
                let (q, tx) = (queue.clone(), tx.clone());
                std::thread::spawn(move || reader(d, &q, &tx));
            }
        }
        let vram = if limits.vram {
            let mut sizes: Vec<u32> = maps.iter().flat_map(|m| [m.sketch_len as u32, m.detail_len as u32]).collect();
            sizes.sort();
            sizes.dedup();
            let (vt, vr) = channel::<Fetched>();
            let tx = tx.clone();
            std::thread::spawn(move || {
                for f in vr {
                    if tx.send(Done { id: f.id, buf: f.data.ok_or_else(String::new), card: true }).is_err() {
                        return;
                    }
                }
            });
            Vram::start(&sizes, vt)
        } else {
            None
        };
        let count = maps.len() * n;
        let total = maps.iter().map(|m| m.stride() * n as u64).sum();
        let profile = files[0].with_extension("chaleur");
        let mut heat = vec![0f32; count];
        if let Ok(b) = std::fs::read(&profile)
            && b.len() == count * 4
        {
            for (h, b) in heat.iter_mut().zip(b.chunks_exact(4)) {
                let v = f32::from_le_bytes(b.try_into().unwrap());
                *h = if v.is_finite() { v.clamp(0.0, 1e6) } else { 0.0 };
            }
        }
        let mut e = Experts {
            slots: (0..count * 2).map(|_| None).collect(),
            loading: vec![false; count * 2],
            pinned: vec![false; count],
            heat,
            weight: 1.0,
            maps,
            n,
            active,
            dim,
            ff,
            queue,
            done: Mutex::new(done),
            vram,
            pending: 0,
            stats: Stats { total, ..Default::default() },
            limits,
            checked: Instant::now() - Duration::from_secs(1),
            profile,
            inputs: vec![],
            other: vec![],
        };
        e.adapt();
        Ok(e)
    }

    /// Enregistre la popularité apprise.
    pub fn save(&self) {
        let k = 1.0 / self.weight;
        let b: Vec<u8> = self.heat.iter().flat_map(|h| (h * k).to_le_bytes()).collect();
        let _ = std::fs::write(&self.profile, b);
    }

    /// Suit la mémoire du PC : rend du cache quand elle manque, en reprend quand elle revient.
    pub fn adapt(&mut self) {
        if self.checked.elapsed() < Duration::from_millis(100) {
            return;
        }
        self.checked = Instant::now();
        let (free, _) = os::memory();
        let room = self.stats.used + free;
        let min = 64 << 20;
        let mut b = room.saturating_sub(self.limits.keep_free).max(min);
        if self.limits.max > 0 {
            b = b.min(self.limits.max);
        }
        self.stats.budget = b;
        if let Some(v) = &mut self.vram {
            v.adapt();
            (self.stats.vram_used, self.stats.vram_budget, self.stats.fetched) = (v.used, v.budget, v.fetched);
        }
        self.shrink(0);
    }

    /// Valeur d'une couche en mémoire. L'ébauche vaut plus : elle est petite et sert même seule.
    fn worth(&self, slot: usize) -> f32 {
        self.heat[slot / 2] * if slot % 2 == S && self.maps[slot / 2 / self.n].parts.iter().any(Part::split) { 1.6 } else { 1.0 }
    }

    /// Libère les moins demandés jusqu'à pouvoir ajouter `more` octets.
    fn shrink(&mut self, more: u64) {
        while self.stats.used + more > self.stats.budget {
            let mut best = (f32::INFINITY, usize::MAX);
            for (i, s) in self.slots.iter().enumerate() {
                if s.is_some() && !self.pinned[i / 2] {
                    let w = self.worth(i);
                    if w < best.0 {
                        best = (w, i);
                    }
                }
            }
            if best.1 == usize::MAX {
                return; // tout ce qui reste sert au calcul en cours
            }
            let r = self.slots[best.1].take().unwrap();
            self.stats.used -= r.len() as u64;
            if let Some(mut v) = self.vram.take() {
                // Sur la carte, une copie que la RAM possède aussi ne vaut presque rien.
                v.store(best.1, r, best.0, |s| if self.slots[s].is_some() { self.worth(s) * 0.1 } else { self.worth(s) });
                self.vram = Some(v);
            }
        }
    }

    fn request(&mut self, slot: usize, urgent: bool) -> Result<(), String> {
        if self.slots[slot].is_some() {
            return Ok(());
        }
        if self.loading[slot] {
            if urgent {
                // demandé d'avance et encore en attente : passe devant
                let mut q = self.queue.list.lock().unwrap();
                if let Some(i) = q.0.iter().position(|r| r.id == slot && !r.urgent)
                    && let Some(mut r) = q.0.remove(i)
                {
                    r.urgent = true;
                    let i = q.0.partition_point(|x| x.urgent);
                    q.0.insert(i, r);
                }
            }
            return Ok(());
        }
        let (layer, e) = (slot / 2 / self.n, slot / 2 % self.n);
        let m = &self.maps[layer];
        let (len, off) = if slot % 2 == S { (m.sketch_len, 0) } else { (m.detail_len, m.sketch_len as u64) };
        let at = m.at + e as u64 * m.stride() + off;
        self.shrink(len as u64);
        let buf = Region::new(len).ok_or("mémoire insuffisante")?;
        self.stats.used += buf.len() as u64;
        self.loading[slot] = true;
        self.pending += 1;
        let buf = match &mut self.vram {
            Some(v) => match v.fetch(slot, buf) {
                Ok(()) => return Ok(()),
                Err(b) => b,
            },
            None => buf,
        };
        self.stats.read += buf.len() as u64;
        let mut q = self.queue.list.lock().unwrap();
        let r = Req { id: slot, layer, at, buf, urgent };
        if urgent {
            // après les urgences déjà là, avant les lectures anticipées
            let i = q.0.partition_point(|x| x.urgent);
            q.0.insert(i, r);
        } else {
            q.0.push_back(r);
        }
        drop(q);
        self.queue.wake.notify_one();
        Ok(())
    }

    /// Range les lectures terminées. `wait` : en attend au moins une.
    fn collect(&mut self, wait: bool) -> Result<(), String> {
        let mut first = wait && self.pending > 0;
        loop {
            let d = if first {
                let t = Instant::now();
                let d = self.done.get_mut().unwrap().recv().map_err(|_| "lecture du modèle interrompue")?;
                self.stats.wait += t.elapsed();
                d
            } else {
                match self.done.get_mut().unwrap().try_recv() {
                    Ok(d) => d,
                    Err(_) => return Ok(()),
                }
            };
            first = false;
            self.pending -= 1;
            self.loading[d.id] = false;
            if d.card && d.buf.is_err() {
                // Pilote réinitialisé, carte retirée : tout continue sans elle.
                if let Some(v) = &mut self.vram {
                    v.abandon();
                }
                let m = &self.maps[d.id / 2 / self.n];
                self.stats.used -= if d.id % 2 == S { m.sketch_len } else { m.detail_len } as u64;
                self.request(d.id, true)?;
                continue;
            }
            self.slots[d.id] = Some(d.buf?);
        }
    }

    fn split(&self, layer: usize) -> bool {
        self.maps[layer].parts.iter().any(Part::split)
    }
    fn exact(&self, layer: usize, id: usize) -> bool {
        self.slots[id * 2 + D].is_some() && (self.slots[id * 2 + S].is_some() || !self.split(layer))
    }

    /// Calcule la couche MoE. `probs` : score de chaque expert pour chaque token.
    pub fn run(&mut self, pool: &Pool, layer: usize, x: &[f32], probs: &[f32], need: Need, out: &mut [f32]) -> Result<(), String> {
        let (n, d, ff) = (self.n, self.dim, self.ff);
        let t = x.len() / d;
        self.adapt();
        let users = self.users(probs);
        let list: Vec<usize> = (0..n).filter(|e| !users[*e].is_empty()).collect();
        if need != Need::Memory {
            for &e in &list {
                self.heat[layer * n + e] += self.weight * (users[e].len() as f32).min(8.0);
            }
        }
        self.collect(false)?;
        for v in [&mut self.inputs, &mut self.other] {
            if v.len() < t {
                v.resize_with(t, Input::default);
            }
        }
        let odd = self.maps[layer].parts[0].ty;
        let ip = Out(self.inputs.as_mut_ptr());
        let op = Out(self.other.as_mut_ptr());
        pool.run(t, |i| unsafe {
            ip.slice(i, 1)[0].set(Ty::Q4_K, &x[i * d..][..d]);
            if odd.block().0 != 256 {
                op.slice(i, 1)[0].set(odd, &x[i * d..][..d]);
            }
        });

        // Ce qu'il faut avoir de chaque expert : 0 rien de plus, 1 l'ébauche, 2 tout.
        let want = self.choose(layer, probs.len() / n, &users, need);
        // Résultats rangés par expert puis additionnés dans l'ordre : le texte ne dépend pas de l'ordre des lectures.
        let mut results: Vec<Option<Vec<f32>>> = vec![None; n];
        let split = self.split(layer);
        let has = |me: &Self, e: usize| -> u8 {
            let id = layer * n + e;
            if me.exact(layer, id) { 2 } else { me.slots[id * 2 + S].is_some() as u8 }
        };
        let mut todo: Vec<usize> = vec![];
        for &e in &list {
            if has(self, e).max(want[e]) == 0 {
                self.stats.skipped += 1;
            } else {
                todo.push(e);
            }
        }
        // Les présents se calculent pendant que les absents arrivent ; les plus lourds sont demandés d'abord.
        let load = |e: usize| users[e].iter().map(|u| u.1).fold(0.0, f32::max);
        todo.sort_by(|a, b| load(*b).total_cmp(&load(*a)));
        let mut asked = vec![false; n];
        let mut flying = 0usize;
        while !todo.is_empty() {
            for &e in &todo {
                if asked[e] {
                    continue;
                }
                let id = layer * n + e;
                let h = has(self, e);
                if h >= want[e] {
                    self.stats.hits += 1;
                } else if flying < WINDOW {
                    self.stats.misses += 1;
                    flying += 1;
                    self.pinned[id] = true;
                    if h == 0 && (want[e] == 1 || split) {
                        self.request(id * 2 + S, true)?;
                    }
                    if want[e] == 2 {
                        self.request(id * 2 + D, true)?;
                    }
                } else {
                    continue;
                }
                self.pinned[id] = true;
                asked[e] = true;
            }
            let ready: Vec<usize> = todo.iter().copied().filter(|&e| asked[e] && has(self, e) >= want[e]).collect();
            if ready.is_empty() {
                self.collect(true)?;
                continue;
            }
            self.compute(pool, layer, &ready, &users, ff, &mut results);
            for &e in &ready {
                self.pinned[layer * n + e] = false;
                self.stats.sketched += (has(self, e) < 2) as u64;
            }
            flying = flying.saturating_sub(ready.len());
            todo.retain(|e| !ready.contains(e));
            self.collect(false)?;
        }
        // Un token dont des experts ont été ignorés répartit leur poids sur les autres.
        let mut got = vec![0f32; t];
        for &e in &list {
            if results[e].is_some() {
                users[e].iter().for_each(|u| got[u.0] += u.1);
            }
        }
        // Les lectures d'avance de cette couche ont servi, ou se sont trompées.
        self.pinned[layer * n..(layer + 1) * n].fill(false);
        out.fill(0.0);
        for &e in &list {
            let Some(r) = &results[e] else { continue };
            for (r, &(i, w)) in r.chunks_exact(d).zip(&users[e]) {
                let w = w / got[i];
                out[i * d..][..d].iter_mut().zip(r).for_each(|(o, v)| *o += w * v);
            }
        }
        if layer + 1 == self.maps.len() && need != Need::Memory {
            // Mesuré sur 470 passages réels : à cache égal, 1,1 trouve 69 % des experts en mémoire, 1,002 seulement 52 %.
            self.weight *= 1.1f32.powi(t.min(32) as i32);
            if self.weight > 1e6 {
                let k = 1.0 / self.weight;
                self.heat.iter_mut().for_each(|h| *h *= k);
                self.weight = 1.0;
            }
        }
        Ok(())
    }

    /// Pour chaque expert, les tokens qui le demandent et le poids de sa réponse.
    fn users(&self, probs: &[f32]) -> Vec<Vec<(usize, f32)>> {
        let n = self.n;
        let mut users: Vec<Vec<(usize, f32)>> = vec![vec![]; n];
        let mut order: Vec<usize> = Vec::with_capacity(n);
        for (i, p) in probs.chunks_exact(n).enumerate() {
            order.clear();
            order.extend(0..n);
            order.select_nth_unstable_by(self.active - 1, |a, b| p[*b].total_cmp(&p[*a]));
            let sum: f32 = order[..self.active].iter().map(|e| p[*e]).sum();
            for &e in &order[..self.active] {
                users[e].push((i, p[e] / sum));
            }
        }
        users
    }

    /// Lit d'avance les experts que `layer` va sans doute demander, pendant que la couche d'avant se calcule.
    pub fn ahead(&mut self, layer: usize, probs: &[f32], need: Need) -> Result<(), String> {
        if need == Need::Memory {
            return Ok(());
        }
        let users = self.users(probs);
        let want = self.choose(layer, probs.len() / self.n, &users, need);
        let split = self.split(layer);
        let mut list: Vec<(f32, usize)> =
            (0..self.n).filter(|e| want[*e] > 0 && !users[*e].is_empty()).map(|e| (users[e].iter().map(|u| u.1).fold(0.0, f32::max), e)).collect();
        list.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut asked = 0;
        for (_, e) in list {
            let id = layer * self.n + e;
            // Ce qui est là doit y rester jusqu'au calcul.
            self.pinned[id] = true;
            let need = [want[e] == 1 || split, want[e] == 2];
            for k in [S, D] {
                if need[k] && self.slots[id * 2 + k].is_none() && !self.loading[id * 2 + k] {
                    if asked >= WINDOW {
                        return Ok(());
                    }
                    self.request(id * 2 + k, false)?;
                    asked += 1;
                }
            }
        }
        Ok(())
    }

    /// Choisit les lectures les plus utiles : la plus forte baisse d'erreur par octet, jusqu'au seuil de chaque token.
    fn choose(&self, layer: usize, t: usize, users: &[Vec<(usize, f32)>], need: Need) -> Vec<u8> {
        let max = match need {
            Need::Exact => return vec![2; self.n],
            Need::Memory => return vec![0; self.n],
            Need::Within(m) => m,
        };
        let m = &self.maps[layer];
        let split = self.split(layer);
        let cost = [1.0, SKETCH_COST, 0.0];
        let mut level: Vec<u8> = (0..self.n)
            .map(|e| {
                let id = layer * self.n + e;
                if self.exact(layer, id) { 2 } else { self.slots[id * 2 + S].is_some() as u8 }
            })
            .collect();
        let have = level.clone();
        let mut of: Vec<Vec<(usize, f32)>> = vec![vec![]; t];
        for (e, u) in users.iter().enumerate() {
            u.iter().for_each(|&(i, w)| of[i].push((e, w)));
        }
        // Un octet venu de la carte coûte bien moins qu'un octet du SSD.
        let near = |slot: usize| if self.vram.as_ref().is_some_and(|v| v.places.contains_key(&slot)) { 0.08 } else { 1.0 };
        for v in &of {
            loop {
                let error: f32 = v.iter().map(|&(e, w)| w * cost[level[e] as usize]).sum();
                if error <= max {
                    break;
                }
                let gain = |&(e, w): &(usize, f32)| {
                    let id = (layer * self.n + e) * 2;
                    let (sk, de) = (m.sketch_len as f32 * near(id + S), m.detail_len as f32 * near(id + D));
                    let full = if have[e] == 1 || !split { de } else { sk + de };
                    match level[e] {
                        0 => [(w * (1.0 - SKETCH_COST) / sk, e, 1), (w / full, e, 2)].into_iter().max_by(|a, b| a.0.total_cmp(&b.0)),
                        1 => Some((w * SKETCH_COST / de, e, 2)),
                        _ => None,
                    }
                };
                let Some((_, e, l)) = v.iter().filter_map(gain).max_by(|a, b| a.0.total_cmp(&b.0)) else { break };
                level[e] = l;
            }
        }
        level
    }

    fn compute(&self, pool: &Pool, layer: usize, ready: &[usize], users: &[Vec<(usize, f32)>], ff: usize, results: &mut [Option<Vec<f32>>]) {
        let (d, map) = (self.dim, &self.maps[layer]);
        // (début des tokens de chaque expert dans les tampons)
        let mut start = Vec::with_capacity(ready.len());
        let mut pairs = 0;
        for &e in ready {
            start.push(pairs);
            pairs += users[e].len();
        }
        let (mut a, mut b, mut o) = (vec![0f32; pairs * ff], vec![0f32; pairs * ff], vec![0f32; pairs * d]);
        let mut mid: Vec<Input> = Vec::new();
        mid.resize_with(pairs, Input::default);
        let (ap, bp, op, mp) = (Out(a.as_mut_ptr()), Out(b.as_mut_ptr()), Out(o.as_mut_ptr()), Out(mid.as_mut_ptr()));
        const CUT: usize = 8;
        let layers = |e: usize| {
            let id = layer * self.n + e;
            (self.slots[id * 2 + S].as_ref(), self.slots[id * 2 + D].as_ref())
        };
        let cut = |k: usize, outs: usize| outs * k / CUT..outs * (k + 1) / CUT;
        // Lignes `rows` d'une matrice d'expert contre tous ses tokens, quatre à la fois.
        let block = |p: &Part, e: usize, rows: std::ops::Range<usize>, x: &[&Input], out: &Out<f32>, at: usize| {
            let (s, det) = layers(e);
            let w = p.ins / 256;
            let null = std::ptr::null();
            // SAFETY: les lignes sont dans les zones chargées, les entrées préparées pour ce format,
            // et chaque fil écrit ses propres lignes.
            unsafe {
                macro_rules! go {
                    ($r:expr, $x:expr) => {
                        match (p.split(), s, det) {
                            (false, _, Some(d)) => dot_n(p.ty, d.ptr().add(p.detail + $r * p.ty.row_bytes(p.ins)), $x, p.ins),
                            (true, Some(s), Some(d)) => {
                                dot_layers(s.ptr().add(p.sketch + $r * w * SKETCH), d.ptr().add(p.detail + $r * w * DETAIL), $x, p.ins)
                            }
                            (_, Some(s), _) => dot_layers(s.ptr().add(p.sketch + $r * w * SKETCH), null, $x, p.ins),
                            _ => unreachable!("expert absent"),
                        }
                    };
                }
                let mut i = 0;
                while i + 4 <= x.len() {
                    for r in rows.clone() {
                        let v = go!(r, [x[i], x[i + 1], x[i + 2], x[i + 3]]);
                        for (c, v) in v.into_iter().enumerate() {
                            out.slice(at + (i + c) * p.outs + r, 1)[0] = v;
                        }
                    }
                    i += 4;
                }
                for (i, x) in x.iter().enumerate().skip(i) {
                    for r in rows.clone() {
                        out.slice(at + i * p.outs + r, 1)[0] = go!(r, [*x])[0];
                    }
                }
            }
        };
        let k_input = |p: &Part, e: usize| p.ty.block().0 == 256 || layers(e).1.is_none();
        pool.run(ready.len() * CUT, |j| {
            let (r, k) = (j / CUT, j % CUT);
            let e = ready[r];
            for (p, buf) in [(&map.parts[0], &ap), (&map.parts[1], &bp)] {
                let inputs = if k_input(p, e) { &self.inputs } else { &self.other };
                let x: Vec<&Input> = users[e].iter().map(|u| &inputs[u.0]).collect();
                block(p, e, cut(k, ff), &x, buf, start[r] * ff);
            }
        });
        let down = &map.parts[2];
        pool.run(ready.len(), |r| {
            for i in 0..users[ready[r]].len() {
                let at = start[r] + i;
                // SAFETY: chaque fil a son expert.
                unsafe {
                    let a = ap.slice(at * ff, ff);
                    silu_mul(a, bp.slice(at * ff, ff));
                    mp.slice(at, 1)[0].set(if k_input(down, ready[r]) { Ty::Q4_K } else { down.ty }, a);
                }
            }
        });
        let mid = &mid;
        pool.run(ready.len() * CUT, |j| {
            let (r, k) = (j / CUT, j % CUT);
            let x: Vec<&Input> = mid[start[r]..][..users[ready[r]].len()].iter().collect();
            block(down, ready[r], cut(k, d), &x, &op, start[r] * d);
        });
        for (r, &e) in ready.iter().enumerate() {
            results[e] = Some(o[start[r] * d..(start[r] + users[e].len()) * d].to_vec());
        }
    }

    /// Charge un peu des experts les plus demandés pendant que rien ne calcule. Faux : il n'y a plus rien à faire.
    pub fn idle(&mut self) -> Result<bool, String> {
        self.adapt();
        self.collect(false)?;
        if self.pending >= 4 {
            self.collect(true)?;
        }
        let mut best = (0f32, usize::MAX);
        for i in 0..self.slots.len() {
            if self.slots[i].is_none() && !self.loading[i] {
                let w = self.worth(i);
                if w > best.0 {
                    best = (w, i);
                }
            }
        }
        let i = best.1;
        if i == usize::MAX {
            return Ok(self.pending > 0);
        }
        let m = &self.maps[i / 2 / self.n];
        let len = if i % 2 == S { m.sketch_len } else { m.detail_len } as u64;
        if self.stats.used + len > self.stats.budget {
            return Ok(self.pending > 0);
        }
        self.request(i, false)?;
        Ok(true)
    }

    /// Attend les lectures en cours.
    pub fn settle(&mut self) -> Result<(), String> {
        while self.pending > 0 {
            self.collect(true)?;
        }
        Ok(())
    }
}

impl Drop for Experts {
    fn drop(&mut self) {
        self.save();
        self.queue.list.lock().unwrap().1 = true;
        self.queue.wake.notify_all();
    }
}

fn reader(f: Direct, q: &Queue, tx: &Sender<Done>) {
    os::background_priority();
    loop {
        let mut r = {
            let mut g = q.list.lock().unwrap();
            loop {
                if g.1 {
                    return;
                }
                if let Some(r) = g.0.pop_front() {
                    break r;
                }
                g = q.wake.wait(g).unwrap();
            }
        };
        let n = f.read(r.at, &mut r.buf);
        let buf = match n {
            Ok(n) if n == r.buf.len() => Ok(r.buf),
            Ok(_) => Err(format!("modèle incomplet (couche {})", r.layer)),
            Err(e) => Err(format!("lecture du modèle impossible : {e}")),
        };
        if tx.send(Done { id: r.id, buf, card: false }).is_err() {
            return;
        }
    }
}

pub fn aligned(n: usize) -> usize {
    n.next_multiple_of(PAGE)
}

/// Le modèle préparé a-t-il déjà appris ses experts populaires ?
pub fn has_profile(p: &Path) -> bool {
    p.with_extension("chaleur").exists()
}
