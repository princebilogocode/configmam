//! La mémoire de la carte graphique comme étage du cache, entre la RAM et le SSD.
//!
//! Direct3D 12 est présent sur tout Windows 10 et 11, quelle que soit la marque de la carte. La carte ne calcule rien
//! ici : elle garde des experts, rendus à la RAM bien plus vite que par un SSD.

use crate::os::Region;
use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};
use windows::core::{Interface, Result};

/// Ce que la carte garde libre pour l'écran et les autres logiciels.
const KEEP: u64 = 350 << 20;
/// Morceau réservé d'un coup.
const CHUNK: u64 = 32 << 20;
/// Transferts par envoi.
const BATCH: usize = 6;

pub enum Job {
    /// Copie vers la carte, puis libère la RAM.
    Store { place: Place, data: Region },
    /// Ramène en RAM.
    Fetch { id: usize, place: Place, data: Region },
    /// Rend un morceau entier.
    Free(u32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    chunk: u32,
    at: u32,
}

pub struct Fetched {
    pub id: usize,
    /// None : la carte a échoué, il faut relire le SSD.
    pub data: Option<Region>,
}

struct Queue {
    list: Mutex<(VecDeque<Job>, bool)>,
    wake: Condvar,
}

/// Carte graphique et place qu'elle offre.
pub struct Card {
    adapter: IDXGIAdapter3,
    pub name: String,
}
impl Card {
    /// La carte dédiée qui a le plus de mémoire, au moins 1 Go. Une puce intégrée partage la RAM : inutile ici.
    pub fn best() -> Option<Card> {
        // SAFETY: appels COM simples, objets libérés par leurs compteurs.
        unsafe {
            let f: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).ok()?;
            let mut best: Option<(usize, Card)> = None;
            for i in 0.. {
                let Ok(a) = f.EnumAdapters1(i) else { break };
                let Ok(d) = a.GetDesc1() else { continue };
                let soft = d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0;
                if soft || d.DedicatedVideoMemory < 1000 << 20 || best.as_ref().is_some_and(|b| b.0 >= d.DedicatedVideoMemory) {
                    continue;
                }
                if let Ok(adapter) = a.cast() {
                    let n = d.Description.iter().position(|c| *c == 0).unwrap_or(d.Description.len());
                    best = Some((d.DedicatedVideoMemory, Card { adapter, name: String::from_utf16_lossy(&d.Description[..n]) }));
                }
            }
            best.map(|b| b.1)
        }
    }
    /// Octets que nous pouvons occuper en ce moment, selon Windows.
    fn budget(&self) -> u64 {
        let mut i = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        // SAFETY: structure de sortie valide.
        match unsafe { self.adapter.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut i) } {
            Ok(()) => i.Budget.saturating_sub(KEEP),
            Err(_) => 0,
        }
    }
}

/// Côté cache : quels experts sont sur la carte, et où.
pub struct Vram {
    card: Card,
    queue: Arc<Queue>,
    /// Place de chaque couche d'expert.
    pub places: HashMap<usize, Place>,
    /// Places libres par taille.
    free: HashMap<u32, Vec<Place>>,
    chunks: HashMap<u32, u32>, // numéro -> taille des places
    next: u32,
    pub used: u64,
    pub budget: u64,
    pub fetched: u64,
    storing: Arc<std::sync::atomic::AtomicUsize>,
}

impl Vram {
    pub fn start(sizes: &[u32], tx: Sender<Fetched>) -> Option<Vram> {
        let card = Card::best()?;
        let max = sizes.iter().copied().max()? as u64;
        let queue = Arc::new(Queue { list: Mutex::new((VecDeque::new(), false)), wake: Condvar::new() });
        let storing = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let engine = Engine::new(&card, max).ok()?;
        let (q, s) = (queue.clone(), storing.clone());
        std::thread::Builder::new().name("carte".into()).spawn(move || work(engine, &q, &tx, &s)).ok()?;
        let budget = card.budget();
        Some(Vram { card, queue, places: HashMap::new(), free: HashMap::new(), chunks: HashMap::new(), next: 0, used: 0, budget, fetched: 0, storing })
    }

    pub fn name(&self) -> &str {
        &self.card.name
    }

    fn send(&self, j: Job, urgent: bool) {
        let mut q = self.queue.list.lock().unwrap();
        if urgent { q.0.push_front(j) } else { q.0.push_back(j) };
        drop(q);
        self.queue.wake.notify_one();
    }

    /// Suit la mémoire de la carte ; rend des morceaux si un jeu ou un autre logiciel la réclame.
    pub fn adapt(&mut self) {
        self.budget = self.card.budget();
        while self.used > self.budget {
            let Some(&c) = self.chunks.keys().next() else { break };
            self.chunks.remove(&c);
            self.places.retain(|_, p| p.chunk != c);
            self.free.values_mut().for_each(|v| v.retain(|p| p.chunk != c));
            self.used -= CHUNK;
            self.send(Job::Free(c), false);
        }
    }

    /// Range une couche sur la carte. `worth` : valeur d'une couche déjà rangée, 0 si la RAM l'a aussi.
    pub fn store(&mut self, slot: usize, data: Region, mine: f32, worth: impl Fn(usize) -> f32) {
        if self.places.contains_key(&slot) || self.storing.load(std::sync::atomic::Ordering::Relaxed) >= 12 {
            return; // déjà là, ou carte occupée : on laisse partir
        }
        let size = data.len() as u32;
        let mut place = self.free.get_mut(&size).and_then(Vec::pop);
        if place.is_none() && self.used + CHUNK <= self.budget {
            let c = self.next;
            self.next += 1;
            self.chunks.insert(c, size);
            self.used += CHUNK;
            let v = self.free.entry(size).or_default();
            v.extend((0..CHUNK as u32 / size).map(|i| Place { chunk: c, at: i * size }));
            place = v.pop();
        }
        if place.is_none() {
            let worst = self.places.iter().filter(|(_, p)| self.chunks.get(&p.chunk) == Some(&size)).map(|(s, _)| (worth(*s), *s)).min_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((w, s)) = worst
                && w < mine
            {
                place = self.places.remove(&s);
            }
        }
        let Some(place) = place else { return };
        self.places.insert(slot, place);
        self.storing.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.send(Job::Store { place, data }, false);
    }

    /// Demande une couche ; la copie de la carte reste valable. Faux : elle n'y est pas.
    pub fn fetch(&mut self, slot: usize, data: Region) -> std::result::Result<(), Region> {
        let Some(&place) = self.places.get(&slot) else { return Err(data) };
        self.fetched += data.len() as u64;
        // Dans l'ordre d'arrivée : une copie vers cette place peut être encore en attente.
        self.send(Job::Fetch { id: slot, place, data }, false);
        Ok(())
    }

    /// La carte a échoué : on ne s'en sert plus.
    pub fn abandon(&mut self) {
        self.places.clear();
        self.free.clear();
        self.budget = 0;
    }
}
impl Drop for Vram {
    fn drop(&mut self) {
        self.queue.list.lock().unwrap().1 = true;
        self.queue.wake.notify_all();
    }
}

/// Côté carte : un seul fil lui parle.
struct Engine {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    alloc: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    fence: ID3D12Fence,
    event: HANDLE,
    value: u64,
    up: (ID3D12Resource, *mut u8),
    down: (ID3D12Resource, *mut u8),
    slot: u64,
    chunks: HashMap<u32, ID3D12Resource>,
}
// SAFETY: l'objet entier passe à un seul fil ; Direct3D 12 est indépendant du fil.
unsafe impl Send for Engine {}

impl Engine {
    fn new(card: &Card, slot: u64) -> Result<Engine> {
        // SAFETY: suite d'appels documentée ; chaque échec remonte et libère les objets.
        unsafe {
            let mut d: Option<ID3D12Device> = None;
            D3D12CreateDevice(&card.adapter, D3D_FEATURE_LEVEL_11_0, &mut d)?;
            let device = d.ok_or_else(windows::core::Error::from_thread)?;
            let kind = D3D12_COMMAND_LIST_TYPE_COPY;
            let queue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: kind, ..Default::default() })?;
            let alloc: ID3D12CommandAllocator = device.CreateCommandAllocator(kind)?;
            let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, kind, &alloc, None)?;
            list.Close()?;
            let fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
            let map = |h, s| -> Result<(ID3D12Resource, *mut u8)> {
                let b = buffer(&device, h, slot * BATCH as u64, s)?;
                let mut p = std::ptr::null_mut();
                b.Map(0, None, Some(&mut p))?;
                Ok((b, p.cast()))
            };
            let up = map(D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ)?;
            let down = map(D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST)?;
            let event = CreateEventW(None, false, false, None)?;
            Ok(Engine { queue, alloc, list, fence, event, value: 0, up, down, slot, chunks: HashMap::new(), device })
        }
    }

    fn batch(&mut self, jobs: &mut [Job]) -> Result<()> {
        // SAFETY: les tampons mappés font `slot * BATCH` octets, chaque transfert en occupe au plus `slot`,
        // et les places viennent du répartiteur : elles tiennent dans leur morceau.
        unsafe {
            self.alloc.Reset()?;
            self.list.Reset(&self.alloc, None)?;
            for (i, j) in jobs.iter().enumerate() {
                let at = i as u64 * self.slot;
                match j {
                    Job::Store { place, data } => {
                        if !self.chunks.contains_key(&place.chunk) {
                            let b = buffer(&self.device, D3D12_HEAP_TYPE_DEFAULT, CHUNK, D3D12_RESOURCE_STATE_COMMON)?;
                            self.chunks.insert(place.chunk, b);
                        }
                        std::ptr::copy_nonoverlapping(data.ptr(), self.up.1.add(at as usize), data.len());
                        self.list.CopyBufferRegion(&self.chunks[&place.chunk], place.at as u64, &self.up.0, at, data.len() as u64);
                    }
                    Job::Fetch { place, data, .. } => {
                        let c = self.chunks.get(&place.chunk).ok_or_else(windows::core::Error::empty)?;
                        self.list.CopyBufferRegion(&self.down.0, at, c, place.at as u64, data.len() as u64);
                    }
                    Job::Free(_) => {}
                }
            }
            self.list.Close()?;
            self.queue.ExecuteCommandLists(&[Some(self.list.cast()?)]);
            self.value += 1;
            self.queue.Signal(&self.fence, self.value)?;
            if self.fence.GetCompletedValue() < self.value {
                self.fence.SetEventOnCompletion(self.value, self.event)?;
                WaitForSingleObject(self.event, INFINITE);
            }
            self.device.GetDeviceRemovedReason()?;
            for (i, j) in jobs.iter_mut().enumerate() {
                if let Job::Fetch { data, .. } = j {
                    std::ptr::copy_nonoverlapping(self.down.1.add(i * self.slot as usize), data.ptr(), data.len());
                }
            }
            Ok(())
        }
    }
}
impl Drop for Engine {
    fn drop(&mut self) {
        // SAFETY: événement créé par nous ; `batch` attend toujours la fin des copies.
        let _ = unsafe { CloseHandle(self.event) };
    }
}

unsafe fn buffer(d: &ID3D12Device, heap: D3D12_HEAP_TYPE, size: u64, state: D3D12_RESOURCE_STATES) -> Result<ID3D12Resource> {
    let h = D3D12_HEAP_PROPERTIES { Type: heap, CreationNodeMask: 1, VisibleNodeMask: 1, ..Default::default() };
    let r = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let mut b = None;
    // SAFETY: descriptions complètes d'un tampon simple.
    unsafe { d.CreateCommittedResource(&h, D3D12_HEAP_FLAG_NONE, &r, state, None, &mut b)? };
    b.ok_or_else(windows::core::Error::from_thread)
}

fn work(mut e: Engine, q: &Queue, tx: &Sender<Fetched>, storing: &std::sync::atomic::AtomicUsize) {
    let mut dead = false;
    loop {
        let mut jobs: Vec<Job> = {
            let mut g = q.list.lock().unwrap();
            loop {
                if g.1 {
                    return;
                }
                if !g.0.is_empty() {
                    break;
                }
                g = q.wake.wait(g).unwrap();
            }
            let n = g.0.len().min(BATCH);
            // un morceau rendu clôt le lot : les copies d'avant l'utilisent peut-être encore
            let n = g.0.iter().take(n).position(|j| matches!(j, Job::Free(_))).map_or(n, |i| i + 1);
            g.0.drain(..n).collect()
        };
        dead = dead || e.batch(&mut jobs).is_err();
        for j in jobs {
            match j {
                Job::Store { .. } => {
                    storing.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
                }
                Job::Fetch { id, data, .. } => {
                    if tx.send(Fetched { id, data: (!dead).then_some(data) }).is_err() {
                        return;
                    }
                }
                Job::Free(c) => {
                    e.chunks.remove(&c);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Aller-retour par la carte, si ce PC en a une.
    #[test]
    fn the_card_gives_back_what_it_was_given() {
        let (tx, rx) = std::sync::mpsc::channel();
        let size = 1 << 20;
        let Some(mut v) = Vram::start(&[size, 2 * size], tx) else { return println!("pas de carte dédiée") };
        let fill = |k: usize, n: u32| {
            let mut r = Region::new(n as usize).unwrap();
            r.iter_mut().enumerate().for_each(|(i, b)| *b = (i * 31 + k * 7 + (i >> 12)) as u8);
            r
        };
        for k in 0..40 {
            while v.storing.load(std::sync::atomic::Ordering::Relaxed) > 8 {
                std::thread::yield_now();
            }
            v.store(k, fill(k, size * (1 + k as u32 % 2)), 1.0, |_| 0.5);
        }
        if v.budget < 3 * CHUNK {
            return println!("carte pleine");
        }
        for k in (0..40).rev() {
            assert!(v.fetch(k, Region::new((size * (1 + k as u32 % 2)) as usize).unwrap()).is_ok());
            let f = rx.recv().unwrap();
            assert!(f.id == k && f.data.unwrap()[..] == fill(k, size * (1 + k as u32 % 2))[..], "{k}");
        }
        assert!(v.fetch(99, Region::new(1).unwrap()).is_err());
        v.budget = 0;
        println!("{} : {} Mo", v.name(), v.used >> 20);
    }
}
