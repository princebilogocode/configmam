//! Mesures en direct. Un seul appel noyau lit tous les processus, PDH fournit le reste.

use std::collections::HashMap;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, FILETIME};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows::Win32::System::Performance::*;
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::{
    GetSystemTimes, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::core::{HSTRING, PCWSTR, PWSTR, w};

pub const HISTORY: usize = 90;

#[derive(Clone, Default)]
pub struct Gpu {
    pub name: String,
    pub vendor: u32,
    pub dedicated: u64,
    pub used: u64,
    pub load: f32,
    luid: String,
}

impl Gpu {
    /// Une vraie carte graphique a sa propre mémoire ; un circuit intégré n'en réserve que très peu.
    pub fn is_discrete(&self) -> bool {
        self.dedicated >= 1 << 30
    }
    pub fn is_nvidia(&self) -> bool {
        self.vendor == 0x10DE
    }
}

#[derive(Clone, Default)]
pub struct NvState {
    pub temp: Option<u32>,
    pub watts: Option<f32>,
}

/// Un logiciel : tous les processus issus du même exécutable.
#[derive(Clone, Default)]
pub struct App {
    pub key: String,
    pub name: String,
    pub path: Option<Arc<PathBuf>>,
    pub count: u32,
    pub cpu: f32,
    pub ram: u64,
    pub gpu: f32,
    pub vram: u64,
    pub io: f64,
}

#[derive(Clone, Default)]
pub struct Snapshot {
    pub ready: bool,
    pub cpu: f32,
    pub cores: Vec<f32>,
    pub mhz: f32,
    pub ram_used: u64,
    pub ram_total: u64,
    pub commit_used: u64,
    pub commit_total: u64,
    pub gpus: Vec<Gpu>,
    pub nv: NvState,
    pub disk_active: f32,
    pub disk_read: f64,
    pub disk_write: f64,
    pub net_down: f64,
    pub net_up: f64,
    pub processes: u32,
    pub threads: u32,
    pub apps: Vec<App>,
    pub hist: History,
    pub sample_ms: f32,
}

#[derive(Clone, Default)]
pub struct History {
    pub cpu: Vec<f32>,
    pub ram: Vec<f32>,
    pub gpus: Vec<Vec<f32>>,
    pub disk: Vec<f32>,
}

fn push(v: &mut Vec<f32>, x: f32) {
    if v.len() == HISTORY {
        v.remove(0);
    }
    v.push(x);
}

// ---------------------------------------------------------------- noyau

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQuerySystemInformation(class: u32, buf: *mut c_void, len: u32, ret: *mut u32) -> i32;
}
const SYSTEM_PROCESS_INFORMATION: u32 = 5;
const SYSTEM_PROCESSOR_PERFORMANCE: u32 = 8;
const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;

/// Début documenté de SYSTEM_PROCESS_INFORMATION (x64).
#[repr(C)]
#[derive(Clone, Copy)]
struct RawProcess {
    next: u32,
    threads: u32,
    private_ws: i64,
    hard_faults: u32,
    threads_peak: u32,
    cycles: u64,
    created: i64,
    user: i64,
    kernel: i64,
    name_len: u16,
    name_max: u16,
    name_ptr: *const u16,
    priority: i32,
    pid: usize,
    parent: usize,
    handles: u32,
    session: u32,
    unique_key: usize,
    mem: [usize; 5],
    quotas: [usize; 4],
    pagefile: [usize; 3],
    io_ops: [i64; 3],
    io_read: i64,
    io_write: i64,
    io_other: i64,
}
const _: () = assert!(size_of::<RawProcess>() == 256);

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RawCore {
    idle: i64,
    kernel: i64,
    user: i64,
    dpc: i64,
    interrupt: i64,
    interrupts: u32,
}

pub struct Proc {
    pub pid: u32,
    pub parent: u32,
    pub created: i64,
    pub name: String,
    pub threads: u32,
    pub ram: u64,
    pub cpu_time: i64,
    pub io: i64,
}

/// Tous les processus à cet instant.
pub fn processes() -> Vec<Proc> {
    read_processes(&mut vec![0u64; 128 * 1024])
}

fn read_processes(buf: &mut Vec<u64>) -> Vec<Proc> {
    loop {
        let mut need = 0u32;
        let len = (buf.len() * 8) as u32;
        // SAFETY: le tampon est aligné sur 8 octets et sa taille réelle est transmise au noyau.
        let st = unsafe {
            NtQuerySystemInformation(SYSTEM_PROCESS_INFORMATION, buf.as_mut_ptr().cast(), len, &mut need)
        };
        if st == STATUS_INFO_LENGTH_MISMATCH {
            buf.resize((need as usize + 64 * 1024) / 8, 0);
            continue;
        }
        if st < 0 {
            return Vec::new();
        }
        break;
    }
    let base = buf.as_ptr().cast::<u8>();
    let end = buf.len() * 8;
    let mut out = Vec::with_capacity(400);
    let mut off = 0usize;
    while off + size_of::<RawProcess>() <= end {
        // SAFETY: l'entrée tient dans le tampon (vérifié ci-dessus) ; le nom pointe dans ce même tampon.
        let p = unsafe { base.add(off).cast::<RawProcess>().read_unaligned() };
        let name = if p.name_ptr.is_null() {
            String::new()
        } else {
            String::from_utf16_lossy(unsafe {
                std::slice::from_raw_parts(p.name_ptr, p.name_len as usize / 2)
            })
        };
        if p.pid != 0 {
            out.push(Proc {
                pid: p.pid as u32,
                parent: p.parent as u32,
                created: p.created,
                name: if p.pid == 4 { "System".into() } else { name },
                threads: p.threads,
                ram: p.private_ws.max(0) as u64,
                cpu_time: p.user + p.kernel,
                io: p.io_read + p.io_write,
            });
        }
        if p.next == 0 {
            break;
        }
        off += p.next as usize;
    }
    out
}

fn read_cores(n: usize) -> Vec<RawCore> {
    let mut v = vec![RawCore::default(); n];
    let mut got = 0u32;
    // SAFETY: tampon de n éléments, taille exacte transmise.
    let st = unsafe {
        NtQuerySystemInformation(
            SYSTEM_PROCESSOR_PERFORMANCE,
            v.as_mut_ptr().cast(),
            (n * size_of::<RawCore>()) as u32,
            &mut got,
        )
    };
    if st < 0 {
        return Vec::new();
    }
    v.truncate(got as usize / size_of::<RawCore>());
    v
}

fn system_times() -> (u64, u64) {
    let (mut i, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
    // SAFETY: trois pointeurs valides vers des FILETIME locaux.
    let _ = unsafe { GetSystemTimes(Some(&mut i), Some(&mut k), Some(&mut u)) };
    let f = |t: FILETIME| ((t.dwHighDateTime as u64) << 32) | t.dwLowDateTime as u64;
    (f(i), f(k) + f(u))
}

/// Le fil courant ne prend que le processeur laissé libre par les autres.
pub fn low_priority() {
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_LOWEST};
    // SAFETY: agit seulement sur le fil courant.
    let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_LOWEST) };
}

pub fn memory() -> MEMORYSTATUSEX {
    let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: structure initialisée avec sa taille.
    let _ = unsafe { GlobalMemoryStatusEx(&mut m) };
    m
}

// ---------------------------------------------------------------- PDH

pub struct Pdh {
    query: PDH_HQUERY,
    buf: Vec<u64>,
}

impl Pdh {
    pub fn new() -> Self {
        let mut query = PDH_HQUERY::default();
        // SAFETY: création d'une requête temps réel.
        unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut query) };
        Self { query, buf: Vec::new() }
    }
    pub fn add(&self, path: PCWSTR) -> Option<PDH_HCOUNTER> {
        let mut c = PDH_HCOUNTER::default();
        // SAFETY: chemin constant terminé par zéro.
        (unsafe { PdhAddEnglishCounterW(self.query, path, 0, &mut c) } == 0).then_some(c)
    }
    pub fn collect(&self) {
        // SAFETY: requête ouverte dans new().
        unsafe { PdhCollectQueryData(self.query) };
    }
    pub fn each(&mut self, c: Option<PDH_HCOUNTER>, mut f: impl FnMut(&str, f64)) {
        let Some(c) = c else { return };
        let (mut size, mut count) = ((self.buf.len() * 8) as u32, 0u32);
        for _ in 0..3 {
            let ptr = (size > 0).then_some(self.buf.as_mut_ptr().cast());
            // SAFETY: PDH écrit au plus `size` octets dans le tampon aligné.
            let r = unsafe { PdhGetFormattedCounterArrayW(c, PDH_FMT_DOUBLE, &mut size, &mut count, ptr) };
            if r == PDH_MORE_DATA {
                self.buf.resize(size as usize / 8 + 512, 0);
                size = (self.buf.len() * 8) as u32;
                continue;
            }
            if r != 0 || ptr.is_none() {
                return;
            }
            // SAFETY: PDH vient d'y écrire `count` éléments et leurs noms.
            let items = unsafe {
                std::slice::from_raw_parts(
                    self.buf.as_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>(),
                    count as usize,
                )
            };
            for it in items {
                if it.FmtValue.CStatus <= 1 {
                    // SAFETY: nom terminé par zéro et valeur demandée en double.
                    let (n, v) = unsafe { (it.szName.to_string(), it.FmtValue.Anonymous.doubleValue) };
                    if let Ok(n) = n {
                        f(&n, v);
                    }
                }
            }
            return;
        }
    }
    pub fn one(&mut self, c: Option<PDH_HCOUNTER>) -> f64 {
        let mut v = 0.0;
        self.each(c, |_, x| v = x);
        v
    }
}

// ---------------------------------------------------------------- noms des logiciels

fn wide(s: &[u16]) -> String {
    String::from_utf16_lossy(&s[..s.iter().position(|c| *c == 0).unwrap_or(s.len())])
}

pub fn process_path(pid: u32) -> Option<PathBuf> {
    // SAFETY: descripteur fermé avant de sortir, tampon dimensionné.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut b = [0u16; 1024];
        let mut n = b.len() as u32;
        let r = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(b.as_mut_ptr()), &mut n);
        let _ = CloseHandle(h);
        r.ok()?;
        Some(PathBuf::from(String::from_utf16_lossy(&b[..n as usize])))
    }
}

/// « Google Chrome » plutôt que « chrome.exe », lu dans la fiche de version du fichier.
pub fn description(path: &std::path::Path) -> Option<String> {
    let p = HSTRING::from(path);
    // SAFETY: les pointeurs rendus par VerQueryValueW restent dans `data`, vivant jusqu'au retour.
    unsafe {
        let n = GetFileVersionInfoSizeW(&p, None);
        if n == 0 {
            return None;
        }
        let mut data = vec![0u8; n as usize];
        GetFileVersionInfoW(&p, None, n, data.as_mut_ptr().cast()).ok()?;
        let (mut ptr, mut len) = (std::ptr::null_mut::<c_void>(), 0u32);
        if !VerQueryValueW(data.as_ptr().cast(), w!("\\VarFileInfo\\Translation"), &mut ptr, &mut len).as_bool()
            || len < 4
        {
            return None;
        }
        let lang = ptr.cast::<[u16; 2]>().read_unaligned();
        let q = HSTRING::from(format!("\\StringFileInfo\\{:04x}{:04x}\\FileDescription", lang[0], lang[1]));
        if !VerQueryValueW(data.as_ptr().cast(), &q, &mut ptr, &mut len).as_bool() || len == 0 {
            return None;
        }
        let s = wide(std::slice::from_raw_parts(ptr.cast::<u16>(), len as usize));
        let s = s.trim();
        (!s.is_empty() && s.chars().count() <= 60).then(|| s.to_owned())
    }
}

#[derive(Clone)]
struct Label {
    name: String,
    path: Option<Arc<PathBuf>>,
}

fn label(exe: &str, pid: u32) -> Label {
    let path = process_path(pid);
    let fixed = match exe.to_ascii_lowercase().as_str() {
        "svchost.exe" => Some("Services Windows"),
        "system" => Some("Noyau Windows"),
        "memory compression" => Some("Mémoire compressée"),
        "registry" => Some("Registre Windows"),
        "secure system" => Some("Zone sécurisée de Windows"),
        "dwm.exe" => Some("Affichage de Windows"),
        "msmpeng.exe" => Some("Antivirus Microsoft Defender"),
        "vmmem" | "vmmemwsl" => Some("Machine virtuelle (WSL, Docker)"),
        _ => None,
    };
    let name = fixed
        .map(str::to_owned)
        .or_else(|| path.as_deref().and_then(description))
        .unwrap_or_else(|| exe.strip_suffix(".exe").unwrap_or(exe).to_owned());
    Label { name, path: path.map(Arc::new) }
}

// ---------------------------------------------------------------- GPU

pub fn list_gpus() -> Vec<Gpu> {
    let mut out: Vec<Gpu> = Vec::new();
    // SAFETY: appels COM DXGI classiques, objets libérés par le crate.
    unsafe {
        let Ok(f) = CreateDXGIFactory1::<IDXGIFactory1>() else { return out };
        let mut i = 0;
        while let Ok(a) = f.EnumAdapters1(i) {
            i += 1;
            let Ok(d) = a.GetDesc1() else { continue };
            // 0x1414 : rendu logiciel de Microsoft
            if d.VendorId == 0x1414 || d.Flags & 2 != 0 {
                continue;
            }
            let luid = format!("luid_0x{:08x}_0x{:08x}", d.AdapterLuid.HighPart, d.AdapterLuid.LowPart);
            if out.iter().any(|g| g.luid == luid) {
                continue;
            }
            out.push(Gpu {
                name: wide(&d.Description),
                vendor: d.VendorId,
                dedicated: d.DedicatedVideoMemory as u64,
                luid,
                ..Default::default()
            });
        }
    }
    out.sort_by_key(|g| std::cmp::Reverse(g.dedicated));
    out
}

/// « pid_1234_luid_0x0_0xABC_phys_0_eng_3_engtype_3D » vers (pid, luid, moteur)
fn parse_engine(s: &str) -> Option<(u32, &str, &str)> {
    let pid = s.strip_prefix("pid_")?.split('_').next()?.parse().ok()?;
    let l = s.find("luid_")?;
    let p = s.find("_phys_")?;
    let engine = s[p..].split("_eng_").nth(1).unwrap_or("0");
    Some((pid, s.get(l..p)?, engine))
}

// ---------------------------------------------------------------- boucle

pub struct Shared {
    pub snap: Mutex<Arc<Snapshot>>,
    /// Fenêtre réduite : on ralentit fortement la mesure.
    pub idle: AtomicBool,
}

impl Shared {
    pub fn get(&self) -> Arc<Snapshot> {
        self.snap.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

pub struct Sampler {
    ncpu: usize,
    pdh: Pdh,
    c_perf: Option<PDH_HCOUNTER>,
    c_freq: Option<PDH_HCOUNTER>,
    c_gpu: Option<PDH_HCOUNTER>,
    c_vram: Option<PDH_HCOUNTER>,
    c_avram: Option<PDH_HCOUNTER>,
    c_disk: [Option<PDH_HCOUNTER>; 3],
    c_net: [Option<PDH_HCOUNTER>; 2],
    buf: Vec<u64>,
    times: (u64, u64),
    cores: Vec<RawCore>,
    last: HashMap<(u32, i64), (i64, i64)>,
    at: Instant,
    labels: HashMap<String, Label>,
    gpus: Vec<Gpu>,
    nvml: Option<nvml_wrapper::Nvml>,
    nv: NvState,
    tick: u32,
    hist: History,
}

impl Default for Sampler {
    fn default() -> Self {
        Self::new()
    }
}

impl Sampler {
    pub fn new() -> Self {
        let pdh = Pdh::new();
        let gpus = list_gpus();
        let nvml = gpus.iter().any(Gpu::is_nvidia).then(|| nvml_wrapper::Nvml::init().ok()).flatten();
        let ncpu = std::thread::available_parallelism().map_or(1, |n| n.get());
        let mut buf = vec![0u64; 128 * 1024];
        // L'heure doit être celle de la lecture : les compteurs ajoutés ensuite prennent du temps.
        let at = Instant::now();
        let last = read_processes(&mut buf).iter().map(|p| ((p.pid, p.created), (p.cpu_time, p.io))).collect();
        let s = Self {
            c_perf: pdh.add(w!("\\Processor Information(_Total)\\% Processor Performance")),
            c_freq: pdh.add(w!("\\Processor Information(_Total)\\Processor Frequency")),
            c_gpu: pdh.add(w!("\\GPU Engine(*)\\Utilization Percentage")),
            c_vram: pdh.add(w!("\\GPU Process Memory(*)\\Dedicated Usage")),
            c_avram: pdh.add(w!("\\GPU Adapter Memory(*)\\Dedicated Usage")),
            c_disk: [
                pdh.add(w!("\\PhysicalDisk(*)\\% Idle Time")),
                pdh.add(w!("\\PhysicalDisk(_Total)\\Disk Read Bytes/sec")),
                pdh.add(w!("\\PhysicalDisk(_Total)\\Disk Write Bytes/sec")),
            ],
            c_net: [
                pdh.add(w!("\\Network Interface(*)\\Bytes Received/sec")),
                pdh.add(w!("\\Network Interface(*)\\Bytes Sent/sec")),
            ],
            hist: History { gpus: vec![Vec::new(); gpus.len()], ..Default::default() },
            ncpu,
            buf,
            times: system_times(),
            cores: read_cores(ncpu),
            last,
            at,
            labels: HashMap::new(),
            gpus,
            nvml,
            nv: NvState::default(),
            tick: 0,
            pdh,
        };
        s.pdh.collect();
        s
    }

    pub fn sample(&mut self) -> Snapshot {
        let t0 = Instant::now();
        self.pdh.collect();

        // processeur
        let times = system_times();
        let (di, dt_cpu) = (times.0.saturating_sub(self.times.0), times.1.saturating_sub(self.times.1));
        self.times = times;
        let cpu = if dt_cpu > 0 { 100.0 * (1.0 - di as f32 / dt_cpu as f32) } else { 0.0 }.clamp(0.0, 100.0);
        let now = read_cores(self.ncpu);
        let cores = now
            .iter()
            .zip(&self.cores)
            .map(|(a, b)| {
                let total = (a.kernel - b.kernel) + (a.user - b.user);
                let idle = a.idle - b.idle;
                if total > 0 { (100.0 * (1.0 - idle as f32 / total as f32)).clamp(0.0, 100.0) } else { 0.0 }
            })
            .collect();
        self.cores = now;
        let mhz = (self.pdh.one(self.c_freq) * self.pdh.one(self.c_perf) / 100.0) as f32;

        // GPU : comme le Gestionnaire des tâches, la charge est celle du moteur le plus occupé
        let mut per_engine: HashMap<(String, String), f64> = HashMap::new();
        let mut per_proc: HashMap<u32, f64> = HashMap::new();
        self.pdh.each(self.c_gpu, |n, v| {
            if v > 0.0
                && let Some((pid, luid, eng)) = parse_engine(n)
            {
                *per_engine.entry((luid.to_ascii_lowercase(), eng.to_owned())).or_default() += v;
                let e = per_proc.entry(pid).or_default();
                *e = e.max(v);
            }
        });
        let mut vram_proc: HashMap<u32, u64> = HashMap::new();
        self.pdh.each(self.c_vram, |n, v| {
            if let Some(pid) = n.strip_prefix("pid_").and_then(|s| s.split('_').next()).and_then(|s| s.parse().ok()) {
                *vram_proc.entry(pid).or_default() += v as u64;
            }
        });
        for g in &mut self.gpus {
            g.load = per_engine
                .iter()
                .filter(|((l, _), _)| *l == g.luid)
                .fold(0.0f64, |m, (_, v)| m.max(*v))
                .clamp(0.0, 100.0) as f32;
            g.used = 0;
        }
        let gpus = &mut self.gpus;
        self.pdh.each(self.c_avram, |n, v| {
            let n = n.to_ascii_lowercase();
            if let Some(g) = gpus.iter_mut().find(|g| n.starts_with(&g.luid)) {
                g.used += v as u64;
            }
        });
        // NVML réveille la carte : on l'interroge peu, et seulement si elle travaille déjà.
        if self.tick % 3 == 0 {
            self.nv = NvState::default();
            let active = self.gpus.iter().any(|g| g.is_nvidia() && (g.load > 0.5 || g.used > 0));
            if active && let Some(d) = self.nvml.as_ref().and_then(|n| n.device_by_index(0).ok()) {
                self.nv.temp = d
                    .temperature(nvml_wrapper::enum_wrappers::device::TemperatureSensor::Gpu)
                    .ok()
                    .filter(|t| *t > 0);
                self.nv.watts = d.power_usage().ok().map(|m| m as f32 / 1000.0).filter(|w| *w > 0.0);
            }
        }
        self.tick = self.tick.wrapping_add(1);

        // disque et réseau
        // Le disque le plus occupé, pas la moyenne : elle cacherait un disque saturé.
        let mut disk_active = 0.0f32;
        self.pdh.each(self.c_disk[0], |n, v| {
            if n != "_Total" {
                disk_active = disk_active.max((100.0 - v as f32).clamp(0.0, 100.0));
            }
        });
        let disk_read = self.pdh.one(self.c_disk[1]);
        let disk_write = self.pdh.one(self.c_disk[2]);
        // Les cartes virtuelles recopient le trafic : on garde la plus active au lieu d'additionner.
        let (mut down, mut up) = (0.0f64, 0.0f64);
        self.pdh.each(self.c_net[0], |_, v| down = down.max(v));
        self.pdh.each(self.c_net[1], |_, v| up = up.max(v));

        // logiciels
        let at = Instant::now();
        let dt = at.duration_since(self.at).as_secs_f64().max(0.05);
        self.at = at;
        let procs = read_processes(&mut self.buf);
        let mut threads = 0;
        let mut last = HashMap::with_capacity(procs.len());
        let mut apps: HashMap<String, App> = HashMap::with_capacity(200);
        let scale = 100.0 / (dt * 1e7 * self.ncpu as f64);
        for p in &procs {
            threads += p.threads;
            let id = (p.pid, p.created);
            let (cpu0, io0) = self.last.get(&id).copied().unwrap_or((p.cpu_time, p.io));
            last.insert(id, (p.cpu_time, p.io));
            let key = p.name.to_ascii_lowercase();
            let a = apps.entry(key).or_insert_with_key(|k| {
                let l = self.labels.entry(k.clone()).or_insert_with(|| label(&p.name, p.pid)).clone();
                App { key: k.clone(), name: l.name, path: l.path, ..Default::default() }
            });
            a.count += 1;
            a.cpu += ((p.cpu_time - cpu0).max(0) as f64 * scale) as f32;
            a.ram += p.ram;
            a.io += (p.io - io0).max(0) as f64 / dt;
            a.gpu += per_proc.get(&p.pid).copied().unwrap_or(0.0) as f32;
            a.vram += vram_proc.get(&p.pid).copied().unwrap_or(0);
        }
        self.last = last;
        let apps = apps
            .into_values()
            .map(|mut a| {
                a.cpu = a.cpu.min(100.0);
                a.gpu = a.gpu.min(100.0);
                a
            })
            .collect();

        let m = memory();
        let used = m.ullTotalPhys - m.ullAvailPhys;
        push(&mut self.hist.cpu, cpu);
        push(&mut self.hist.ram, 100.0 * used as f32 / m.ullTotalPhys.max(1) as f32);
        push(&mut self.hist.disk, disk_active);
        for (h, g) in self.hist.gpus.iter_mut().zip(&self.gpus) {
            push(h, g.load);
        }

        Snapshot {
            ready: true,
            cpu,
            cores,
            mhz,
            ram_used: used,
            ram_total: m.ullTotalPhys,
            commit_used: m.ullTotalPageFile - m.ullAvailPageFile,
            commit_total: m.ullTotalPageFile,
            gpus: self.gpus.clone(),
            nv: self.nv.clone(),
            disk_active,
            disk_read,
            disk_write,
            net_down: down,
            net_up: up,
            processes: procs.len() as u32,
            threads,
            apps,
            hist: self.hist.clone(),
            sample_ms: t0.elapsed().as_secs_f32() * 1000.0,
        }
    }
}

pub fn spawn(shared: Arc<Shared>, notify: impl Fn() + Send + 'static) {
    let run = move || {
        let mut s = Sampler::new();
        let mut wait = Duration::from_millis(300);
        loop {
            std::thread::sleep(wait);
            #[allow(unused_mut)]
            let mut snap = s.sample();
            #[cfg(debug_assertions)]
            snap.apps.retain(|a| crate::essai::visible(&a.name));
            let snap = Arc::new(snap);
            *shared.snap.lock().unwrap_or_else(|e| e.into_inner()) = snap;
            let idle = shared.idle.load(Ordering::Relaxed);
            if !idle {
                notify();
            }
            // réduit : une mesure toutes les 4 s, par tranches pour réagir vite au retour
            wait = Duration::from_millis(1000);
            for _ in 0..if idle { 12 } else { 0 } {
                if !shared.idle.load(Ordering::Relaxed) {
                    wait = Duration::from_millis(50);
                    break;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        }
    };
    let _ = std::thread::Builder::new().name("mesures".into()).spawn(run);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_names() {
        let s = "pid_1234_luid_0x00000000_0x0000ABCD_phys_0_eng_3_engtype_VideoDecode";
        assert_eq!(parse_engine(s), Some((1234, "luid_0x00000000_0x0000ABCD", "3_engtype_VideoDecode")));
        assert_eq!(parse_engine("n'importe quoi"), None);
    }

    /// Secondes de processeur de ce processus, comptées par Windows.
    fn own_cpu() -> f64 {
        use windows::Win32::{Foundation::FILETIME, System::Threading::{GetCurrentProcess, GetProcessTimes}};
        let mut t = [FILETIME::default(); 4];
        let [a, b, k, u] = &mut t;
        // SAFETY: quatre sorties valides, pseudo-descripteur du processus courant.
        unsafe { GetProcessTimes(GetCurrentProcess(), a, b, k, u) }.unwrap();
        [t[2], t[3]].iter().map(|f| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) as f64 / 1e7).sum()
    }

    /// Vérifie les mesures contre le compteur de Windows : les autres tests travaillent dans le même processus.
    #[test]
    fn live_sample_sees_this_process() {
        let mut s = Sampler::new();
        // La période va d'une lecture des processus à l'autre, au milieu de chaque mesure : le temps de
        // processeur de cette période est donc compris entre celui du calcul seul et celui de l'ensemble.
        let before = own_cpu();
        s.sample();
        let (start, t, c) = (s.at, Instant::now(), own_cpu());
        let mut x = 1u64;
        while t.elapsed() < Duration::from_millis(1200) {
            x = std::hint::black_box(x.wrapping_mul(31).wrapping_add(7));
        }
        let least = own_cpu() - c;
        let snap = s.sample();
        let most = own_cpu() - before;
        let share = |x: f64| (x / (s.at - start).as_secs_f64() * 100.0 / s.ncpu as f64) as f32;
        let (least, most) = (share(least), share(most));
        let me = std::env::current_exe().unwrap().file_name().unwrap().to_string_lossy().to_lowercase();
        let a = snap.apps.iter().find(|a| a.key == me).expect("processus courant absent");
        assert!(least > 0.0 && a.cpu > least - 1.0 && a.cpu < most + 1.0, "cpu {} hors de {least} à {most}", a.cpu);
        assert!(a.ram > 200_000 && a.ram < 2 << 30);
        assert!(snap.ram_used < snap.ram_total && snap.processes > 20 && snap.threads > snap.processes);
        assert_eq!(snap.cores.len(), s.ncpu);
        let sum: u64 = snap.apps.iter().map(|a| a.ram).sum();
        assert!(sum < snap.ram_total, "la RAM des logiciels dépasse le total");
        println!("échantillon {:.1} ms, cpu {:.0}%, {:.0} MHz, {} logiciels", snap.sample_ms, snap.cpu, snap.mhz, snap.apps.len());
        for g in &snap.gpus {
            println!("{} {:.0}% {}/{} Mo", g.name, g.load, g.used >> 20, g.dedicated >> 20);
        }
        for _ in 0..3 {
            std::thread::sleep(Duration::from_millis(1000));
            let x = s.sample();
            s.pdh.each(s.c_disk[0], |n, v| println!("disque {n} inactif {v:.1} %"));
            println!("actif {:.0} %, {:.1} Mo/s", x.disk_active, (x.disk_read + x.disk_write) / 1e6);
        }
        let t = Instant::now();
        let n = 20;
        for _ in 0..n {
            s.sample();
        }
        println!("moyenne à chaud {:.1} ms", t.elapsed().as_secs_f32() * 1000.0 / n as f32);
    }
}
