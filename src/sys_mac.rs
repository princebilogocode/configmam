//! Mesures en direct sur macOS : processus (libproc), processeur et mémoire (Mach), réseau (getifaddrs),
//! carte graphique et disques (ioreg). Un seul relevé toutes les secondes.

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_int, c_void};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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
    /// Une vraie carte graphique a sa propre mémoire ; une puce Apple partage toute la RAM.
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

// ---------------------------------------------------------------- interface Mach et libproc

type MachPort = u32;
type KernReturn = c_int;

const KERN_SUCCESS: KernReturn = 0;
const HOST_VM_INFO64: c_int = 4;
const PROCESSOR_CPU_LOAD_INFO: c_int = 2;
const PROC_PIDTBSDINFO: c_int = 3;
const PROC_PIDTASKINFO: c_int = 4;
const RUSAGE_INFO_V2: c_int = 2;

unsafe extern "C" {
    fn mach_host_self() -> MachPort;
    fn host_processor_info(host: MachPort, flavor: c_int, count: *mut u32, info: *mut *mut c_int, info_count: *mut u32) -> KernReturn;
    fn host_statistics64(host: MachPort, flavor: c_int, info: *mut c_int, count: *mut u32) -> KernReturn;
    fn host_page_size(host: MachPort, size: *mut u32) -> KernReturn;
    fn vm_deallocate(target: MachPort, address: usize, size: usize) -> KernReturn;
    static mach_task_self_: MachPort;
    fn proc_listallpids(buffer: *mut c_void, size: c_int) -> c_int;
    fn proc_pidinfo(pid: c_int, flavor: c_int, arg: u64, buffer: *mut c_void, size: c_int) -> c_int;
    fn proc_pidpath(pid: c_int, buffer: *mut c_void, size: u32) -> c_int;
    fn proc_pid_rusage(pid: c_int, flavor: c_int, buffer: *mut c_void) -> c_int;
    fn pthread_set_qos_class_self_np(qos: u32, priority: c_int) -> c_int;
}

fn host() -> MachPort {
    // SAFETY: appel système sans paramètre.
    unsafe { mach_host_self() }
}

fn task_self() -> MachPort {
    // SAFETY: port du processus courant, toujours valide.
    unsafe { mach_task_self_ }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ProcBsd {
    pbi_flags: u32,
    pbi_status: u32,
    pbi_xstatus: u32,
    pbi_pid: u32,
    pbi_ppid: u32,
    pbi_uid: u32,
    pbi_gid: u32,
    pbi_ruid: u32,
    pbi_rgid: u32,
    pbi_svuid: u32,
    pbi_svgid: u32,
    rfu_1: u32,
    pbi_comm: [u8; 16],
    pbi_name: [u8; 32],
    pbi_nfiles: u32,
    pbi_pgid: u32,
    pbi_pjobc: u32,
    e_tdev: u32,
    e_tpgid: u32,
    pbi_nice: i32,
    pbi_start_tvsec: u64,
    pbi_start_tvusec: u64,
}
const _: () = assert!(size_of::<ProcBsd>() == 136);

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ProcTask {
    pti_virtual_size: u64,
    pti_resident_size: u64,
    pti_total_user: u64,
    pti_total_system: u64,
    pti_threads_user: u64,
    pti_threads_system: u64,
    pti_policy: i32,
    pti_faults: i32,
    pti_pageins: i32,
    pti_cow_faults: i32,
    pti_messages_sent: i32,
    pti_messages_received: i32,
    pti_syscalls_mach: i32,
    pti_syscalls_unix: i32,
    pti_csw: i32,
    pti_threadnum: i32,
    pti_numrunning: i32,
    pti_priority: i32,
}
const _: () = assert!(size_of::<ProcTask>() == 96);

/// Extrait de `rusage_info_v2` : temps, mémoire et octets lus ou écrits sur les disques.
#[repr(C)]
#[derive(Clone, Copy)]
struct Rusage {
    ri_uuid: [u8; 16],
    ri_user_time: u64,
    ri_system_time: u64,
    ri_pkg_idle_wkups: u64,
    ri_interrupt_wkups: u64,
    ri_pageins: u64,
    ri_wired_size: u64,
    ri_resident_size: u64,
    ri_phys_footprint: u64,
    ri_proc_start_abstime: u64,
    ri_proc_exit_abstime: u64,
    ri_child_user_time: u64,
    ri_child_system_time: u64,
    ri_child_pkg_idle_wkups: u64,
    ri_child_interrupt_wkups: u64,
    ri_child_pageins: u64,
    ri_child_elapsed_abstime: u64,
    ri_diskio_bytesread: u64,
    ri_diskio_byteswritten: u64,
}
const _: () = assert!(size_of::<Rusage>() == 160);

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct VmStatistics64 {
    free_count: u32,
    active_count: u32,
    inactive_count: u32,
    wire_count: u32,
    zero_fill_count: u64,
    reactivations: u64,
    pageins: u64,
    pageouts: u64,
    faults: u64,
    cow_faults: u64,
    lookups: u64,
    hits: u64,
    purges: u64,
    purgeable_count: u32,
    speculative_count: u32,
    decompressions: u64,
    compressions: u64,
    swapins: u64,
    swapouts: u64,
    compressor_page_count: u32,
    throttled_count: u32,
    external_page_count: u32,
    internal_page_count: u32,
    total_uncompressed_pages_in_compressor: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SwapUsage {
    total: u64,
    avail: u64,
    used: u64,
    pagesize: u32,
    encrypted: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CpuTick {
    user: u32,
    system: u32,
    idle: u32,
    nice: u32,
}

#[derive(Clone, Default)]
#[allow(dead_code)] // détail utile, non affiché pour l'instant
pub struct Mem {
    pub total: u64,
    pub available: u64,
    pub free: u64,
    pub inactive: u64,
    pub speculative: u64,
    pub purgeable: u64,
    pub wired: u64,
    pub compressed: u64,
    pub swap_total: u64,
    pub swap_used: u64,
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

fn sysctl_bytes(name: &str) -> Option<Vec<u8>> {
    let c = CString::new(name).ok()?;
    let mut len = 0usize;
    // SAFETY: le pointeur nul demande seulement la taille.
    let r = unsafe { libc::sysctlbyname(c.as_ptr(), std::ptr::null_mut(), &mut len, std::ptr::null_mut(), 0) };
    if r != 0 || len == 0 {
        return None;
    }
    let mut b = vec![0u8; len];
    let r = unsafe { libc::sysctlbyname(c.as_ptr(), b.as_mut_ptr().cast(), &mut len, std::ptr::null_mut(), 0) };
    (r == 0).then(|| {
        b.truncate(len);
        b
    })
}

fn sysctl_u64(name: &str) -> Option<u64> {
    let b = sysctl_bytes(name)?;
    match b.len() {
        8 => Some(u64::from_ne_bytes(b[..8].try_into().ok()?)),
        4 => Some(u32::from_ne_bytes(b[..4].try_into().ok()?) as u64),
        _ => None,
    }
}

fn sysctl_mhz(name: &str) -> Option<f32> {
    let b = sysctl_bytes(name)?;
    match b.len() {
        8 => Some(u64::from_ne_bytes(b[..8].try_into().ok()?) as f32 / 1e6),
        4 => Some(u32::from_ne_bytes(b[..4].try_into().ok()?) as f32 / 1e6),
        _ => None,
    }
}

fn page_size() -> u64 {
    let mut p = 0u32;
    // SAFETY: pointeur valide.
    let ok = unsafe { host_page_size(host(), &mut p) } == KERN_SUCCESS;
    if ok && p > 0 {
        return p as u64;
    }
    (sysctl_u64("hw.pagesize").unwrap_or(4096)).max(4096)
}

/// Mémoire de la machine et de l'échange.
pub fn memory() -> Mem {
    let total = sysctl_u64("hw.memsize").unwrap_or(0);
    let page = page_size();
    let mut vm = VmStatistics64::default();
    let mut count = (size_of::<VmStatistics64>() / size_of::<c_int>()) as u32;
    // SAFETY: structure de la taille annoncée par `count`.
    let ok = unsafe { host_statistics64(host(), HOST_VM_INFO64, (&raw mut vm).cast(), &mut count) } == KERN_SUCCESS;
    if !ok {
        return Mem { total, ..Default::default() };
    }
    let free = vm.free_count as u64 * page;
    let inactive = vm.inactive_count as u64 * page;
    let speculative = vm.speculative_count as u64 * page;
    let purgeable = vm.purgeable_count as u64 * page;
    let available = (free + inactive + speculative + purgeable).min(total);
    let mut swap = SwapUsage::default();
    let mut size = size_of::<SwapUsage>();
    if let Some(name) = CString::new("vm.swapusage").ok() {
        // SAFETY: structure de la taille transmise.
        unsafe { libc::sysctlbyname(name.as_ptr(), (&raw mut swap).cast(), &mut size, std::ptr::null_mut(), 0) };
    }
    Mem {
        total,
        available,
        free,
        inactive,
        speculative,
        purgeable,
        wired: vm.wire_count as u64 * page,
        compressed: vm.compressor_page_count as u64 * page,
        swap_total: swap.total,
        swap_used: swap.used,
    }
}

fn read_cores() -> Vec<CpuTick> {
    let mut count = 0u32;
    let mut info: *mut c_int = std::ptr::null_mut();
    let mut info_count = 0u32;
    // SAFETY: le noyau alloue le tableau et le nombre d'entrées est rendu.
    let r = unsafe { host_processor_info(host(), PROCESSOR_CPU_LOAD_INFO, &mut count, &mut info, &mut info_count) };
    if r != KERN_SUCCESS || info.is_null() {
        return Vec::new();
    }
    let v = unsafe { std::slice::from_raw_parts(info.cast::<CpuTick>(), count as usize).to_vec() };
    // SAFETY: zone rendue par host_processor_info.
    unsafe { vm_deallocate(task_self(), info as usize, info_count as usize * size_of::<c_int>()) };
    v
}

/// Le fil courant ne prend que le processeur laissé libre par les autres.
pub fn low_priority() {
    // QOS_CLASS_BACKGROUND
    // SAFETY: agit seulement sur le fil courant.
    unsafe { pthread_set_qos_class_self_np(0x09, 0) };
}

// ---------------------------------------------------------------- processus

fn trim_bytes(b: &[u8]) -> String {
    let end = b.iter().position(|c| *c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..end]).into_owned()
}

/// Nom du paquet .app qui contient ce chemin, s'il y en a un.
fn bundle_name(path: &Path) -> Option<String> {
    let s = path.to_string_lossy();
    let i = s.find(".app/Contents/")?;
    let before = &s[..i];
    let name = before.rsplit('/').next()?.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

/// Info.plist de l'application qui contient `path`, avec son nom affiché.
fn app_info(path: &Path) -> Option<(PathBuf, plist::Dictionary)> {
    let s = path.to_string_lossy();
    let i = s.find(".app/")?;
    let root = PathBuf::from(&s[..i + 4]);
    let info = root.join("Contents/Info.plist");
    let v = plist::Value::from_file(&info).ok()?;
    let dict = v.into_dictionary()?;
    Some((root, dict))
}

fn proc_path(pid: u32) -> Option<PathBuf> {
    let mut b = [0u8; 4096];
    // SAFETY: tampon de la taille transmise.
    let n = unsafe { proc_pidpath(pid as c_int, b.as_mut_ptr().cast(), b.len() as u32) };
    if n <= 0 {
        return None;
    }
    let s = String::from_utf8_lossy(&b[..n as usize]).into_owned();
    (!s.is_empty()).then(|| PathBuf::from(s))
}

pub fn process_path(pid: u32) -> Option<PathBuf> {
    proc_path(pid)
}

fn read_proc(pid: u32) -> Option<Proc> {
    let mut bsd = ProcBsd::default();
    // SAFETY: structure de la taille annoncée.
    let n = unsafe { proc_pidinfo(pid as c_int, PROC_PIDTBSDINFO, 0, (&raw mut bsd).cast(), size_of::<ProcBsd>() as c_int) };
    if n <= 0 {
        return None;
    }
    let mut task = ProcTask::default();
    let t = unsafe { proc_pidinfo(pid as c_int, PROC_PIDTASKINFO, 0, (&raw mut task).cast(), size_of::<ProcTask>() as c_int) };
    if t <= 0 {
        task = ProcTask::default();
    }
    let path = proc_path(pid);
    let name = bundle_name(path.as_deref().unwrap_or(Path::new("")))
        .or_else(|| path.as_ref().and_then(|p| p.file_name()).map(|f| f.to_string_lossy().into_owned()))
        .unwrap_or_else(|| {
            let n = trim_bytes(&bsd.pbi_name);
            if n.is_empty() { trim_bytes(&bsd.pbi_comm) } else { n }
        });
    let name = if pid == 1 { "launchd".to_owned() } else { name };
    let mut io = 0i64;
    let mut r = Rusage {
        ri_uuid: [0; 16],
        ri_user_time: 0,
        ri_system_time: 0,
        ri_pkg_idle_wkups: 0,
        ri_interrupt_wkups: 0,
        ri_pageins: 0,
        ri_wired_size: 0,
        ri_resident_size: 0,
        ri_phys_footprint: 0,
        ri_proc_start_abstime: 0,
        ri_proc_exit_abstime: 0,
        ri_child_user_time: 0,
        ri_child_system_time: 0,
        ri_child_pkg_idle_wkups: 0,
        ri_child_interrupt_wkups: 0,
        ri_child_pageins: 0,
        ri_child_elapsed_abstime: 0,
        ri_diskio_bytesread: 0,
        ri_diskio_byteswritten: 0,
    };
    // SAFETY: structure de la taille de rusage_info_v2.
    if unsafe { proc_pid_rusage(pid as c_int, RUSAGE_INFO_V2, (&raw mut r).cast()) } == 0 {
        io = (r.ri_diskio_bytesread + r.ri_diskio_byteswritten) as i64;
    }
    Some(Proc {
        pid,
        parent: bsd.pbi_ppid,
        created: (bsd.pbi_start_tvsec as i64) * 1_000_000_000 + (bsd.pbi_start_tvusec as i64) * 1000,
        name,
        threads: task.pti_threadnum.max(0) as u32,
        ram: task.pti_resident_size,
        cpu_time: (task.pti_total_user + task.pti_total_system) as i64,
        io,
    })
}

/// Tous les processus à cet instant.
pub fn processes() -> Vec<Proc> {
    let mut buf = vec![0i32; 8192];
    // SAFETY: tampon de la taille annoncée.
    let n = unsafe { proc_listallpids(buf.as_mut_ptr().cast(), (buf.len() * size_of::<i32>()) as c_int) };
    if n <= 0 {
        return Vec::new();
    }
    buf.truncate((n as usize).min(buf.len()));
    let mut out = Vec::with_capacity(buf.len());
    for pid in buf {
        if pid > 0 && let Some(p) = read_proc(pid as u32) {
            out.push(p);
        }
    }
    out
}

/// « Google Chrome » plutôt que « Google Chrome Helper », lu dans le paquet de l'application.
pub fn description(path: &Path) -> Option<String> {
    let (_, d) = app_info(path)?;
    for k in ["CFBundleDisplayName", "CFBundleName"] {
        if let Some(s) = d.get(k).and_then(|v| v.as_string()) {
            let s = s.trim();
            if !s.is_empty() {
                return Some(s.to_owned());
            }
        }
    }
    bundle_name(path)
}

#[derive(Clone)]
struct Label {
    name: String,
    path: Option<Arc<PathBuf>>,
}

fn label(name: &str, path: Option<&Path>) -> Label {
    let lname = path.and_then(description).unwrap_or_else(|| name.to_owned());
    Label { name: lname, path: path.map(|p| Arc::new(p.to_owned())) }
}

// ---------------------------------------------------------------- GPU

fn parse_mem(s: &str) -> u64 {
    let s = s.trim().to_lowercase();
    let (num, unit) = s.split_once(' ').unwrap_or((&s, ""));
    let n: f64 = num.trim().trim_end_matches("mb").trim_end_matches("gb").parse().unwrap_or(0.0);
    if unit.starts_with("gb") || s.ends_with("gb") {
        (n * (1u64 << 30) as f64) as u64
    } else if unit.starts_with("mb") || s.ends_with("mb") {
        (n * (1u64 << 20) as f64) as u64
    } else {
        n as u64
    }
}

pub fn list_gpus() -> Vec<Gpu> {
    let Ok(out) = std::process::Command::new("/usr/sbin/system_profiler").args(["SPDisplaysDataType", "-json"]).output() else {
        return Vec::new();
    };
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(&out.stdout) else { return Vec::new() };
    let Some(arr) = v["SPDisplaysDataType"].as_array() else { return Vec::new() };
    let mut gpus: Vec<Gpu> = Vec::new();
    for (i, d) in arr.iter().enumerate() {
        let Some(o) = d.as_object() else { continue };
        let name = o
            .get("sppci_model")
            .and_then(|x| x.as_str())
            .or_else(|| o.get("_name").and_then(|x| x.as_str()))
            .unwrap_or("Carte graphique")
            .to_owned();
        let vendor_name = o.get("spdisplays_vendor").and_then(|x| x.as_str()).unwrap_or("");
        let vendor = if vendor_name.to_lowercase().contains("nvidia") {
            0x10DE
        } else if vendor_name.to_lowercase().contains("ati") || vendor_name.to_lowercase().contains("amd") {
            0x1002
        } else if vendor_name.to_lowercase().contains("intel") {
            0x8086
        } else {
            0x106B
        };
        let vram = o
            .get("spdisplays_vram")
            .or_else(|| o.get("spdisplays_vram_shared"))
            .and_then(|x| x.as_str())
            .map(parse_mem)
            .unwrap_or(0);
        let luid = format!("gpu{i}");
        if gpus.iter().any(|g| g.name == name && g.luid == luid) {
            continue;
        }
        gpus.push(Gpu { name, vendor, dedicated: vram, luid, ..Default::default() });
    }
    gpus.sort_by_key(|g| std::cmp::Reverse(g.dedicated));
    gpus
}

#[derive(Clone, Copy, Default)]
struct DiskSample {
    read: u64,
    write: u64,
    time: u64,
}

fn field(line: &str, key: &str) -> Option<u64> {
    let pat = format!("\"{key}\"=");
    let i = line.find(&pat)? + pat.len();
    let rest = &line[i..];
    let end = rest.find([',', '}']).unwrap_or(rest.len());
    rest[..end].trim().parse().ok()
}

fn ioreg_disks() -> Vec<DiskSample> {
    let Ok(out) = std::process::Command::new("/usr/sbin/ioreg").args(["-rc", "IOBlockStorageDriver", "-d", "1", "-w0"]).output() else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut v = Vec::new();
    for line in text.lines().filter(|l| l.contains("\"Statistics\"")) {
        let (read, write) = (field(line, "Bytes (Read)"), field(line, "Bytes (Write)"));
        let time = field(line, "Total Time (Read)").unwrap_or(0) + field(line, "Total Time (Write)").unwrap_or(0);
        if let (Some(read), Some(write)) = (read, write) {
            v.push(DiskSample { read, write, time });
        }
    }
    v
}

/// Charge et mémoire occupée de la carte graphique Apple (ou de la première carte).
fn ioreg_gpu() -> Option<(f32, u64)> {
    let out = std::process::Command::new("/usr/sbin/ioreg").args(["-rc", "IOAccelerator", "-d", "1", "-w0"]).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let mut found: Option<(f32, u64)> = None;
    for line in text.lines().filter(|l| l.contains("\"PerformanceStatistics\"")) {
        let load = field(line, "Device Utilization %").unwrap_or(0) as f32;
        let used = field(line, "In use system memory").unwrap_or(0);
        let mine = (load.clamp(0.0, 100.0), used);
        found = Some(match found {
            Some((l, u)) => (l.max(mine.0), u.max(mine.1)),
            None => mine,
        });
    }
    found
}

// ---------------------------------------------------------------- réseau

fn net_bytes() -> (u64, u64) {
    let mut down = 0u64;
    let mut up = 0u64;
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs alloue la liste, libérée par freeifaddrs.
    unsafe {
        if libc::getifaddrs(&mut list) != 0 || list.is_null() {
            return (0, 0);
        }
        let mut p = list;
        while !p.is_null() {
            let ifa = &*p;
            if !ifa.ifa_addr.is_null()
                && (*ifa.ifa_addr).sa_family == libc::AF_LINK as u8
                && !ifa.ifa_data.is_null()
                && !ifa.ifa_name.is_null()
            {
                let name = CStr::from_ptr(ifa.ifa_name).to_string_lossy();
                if name != "lo0" {
                    let d = ifa.ifa_data.cast::<libc::if_data>();
                    if !d.is_null() {
                        down = down.wrapping_add((*d).ifi_ibytes as u64);
                        up = up.wrapping_add((*d).ifi_obytes as u64);
                    }
                }
            }
            p = (*p).ifa_next;
        }
        libc::freeifaddrs(list);
    }
    (down, up)
}

/// Fréquence des cœurs performants : macOS ne la publie pas sur les puces Apple.
fn cpu_mhz() -> f32 {
    if let Some(m) = sysctl_mhz("hw.cpufrequency_max").or_else(|| sysctl_mhz("hw.cpufrequency")) {
        return m;
    }
    let brand = sysctl_bytes("machdep.cpu.brand_string").map(|b| String::from_utf8_lossy(&b).to_lowercase()).unwrap_or_default();
    for (name, mhz) in [("m5", 4500.0), ("m4", 4410.0), ("m3", 4050.0), ("m2", 3500.0), ("m1", 3200.0)] {
        if brand.contains(name) {
            return mhz;
        }
    }
    0.0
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
    mhz: f32,
    cores: Vec<CpuTick>,
    last: HashMap<(u32, i64), (i64, i64)>,
    at: Instant,
    labels: HashMap<String, Label>,
    gpus: Vec<Gpu>,
    tick: u32,
    hist: History,
    disk_prev: Vec<DiskSample>,
    disk_at: Instant,
    disk_active: f32,
    disk_read: f64,
    disk_write: f64,
    net_prev: (u64, u64),
    net_at: Instant,
}

impl Default for Sampler {
    fn default() -> Self {
        Self::new()
    }
}

impl Sampler {
    pub fn new() -> Self {
        let gpus = list_gpus();
        let ncpu = std::thread::available_parallelism().map_or(1, |n| n.get());
        let at = Instant::now();
        let last = processes().iter().map(|p| ((p.pid, p.created), (p.cpu_time, p.io))).collect();
        let cores = read_cores();
        Self {
            hist: History { gpus: vec![Vec::new(); gpus.len()], ..Default::default() },
            ncpu,
            mhz: cpu_mhz(),
            cores,
            last,
            at,
            labels: HashMap::new(),
            gpus,
            tick: 0,
            disk_prev: ioreg_disks(),
            disk_at: Instant::now(),
            disk_active: 0.0,
            disk_read: 0.0,
            disk_write: 0.0,
            net_prev: net_bytes(),
            net_at: Instant::now(),
        }
    }

    pub fn sample(&mut self) -> Snapshot {
        let t0 = Instant::now();

        // processeur

        let now = read_cores();
        let mut cpu = 0.0f32;
        let mut cores = Vec::with_capacity(now.len());
        let mut sum = (0u64, 0u64);
        for (a, b) in now.iter().zip(&self.cores) {
            let du = a.user.saturating_sub(b.user) as u64 + a.system.saturating_sub(b.system) as u64 + a.nice.saturating_sub(b.nice) as u64;
            let di = a.idle.saturating_sub(b.idle) as u64;
            sum.0 += du;
            sum.1 += di;
            cores.push(if du + di > 0 { (100.0 * du as f32 / (du + di) as f32).clamp(0.0, 100.0) } else { 0.0 });
        }
        if sum.0 + sum.1 > 0 {
            cpu = (100.0 * sum.0 as f32 / (sum.0 + sum.1) as f32).clamp(0.0, 100.0);
        }
        self.cores = now;
        let mhz = self.mhz;

        // carte graphique et disques : ioreg est plus coûteux, on l'interroge un relevé sur deux
        if self.tick % 2 == 0 {
            if let Some((load, used)) = ioreg_gpu()
                && let Some(g) = self.gpus.first_mut()
            {
                g.load = load;
                g.used = used;
            }
            let cur = ioreg_disks();
            let dt = Instant::now().duration_since(self.disk_at).as_secs_f64().max(0.05);
            if !cur.is_empty() && cur.len() == self.disk_prev.len() {
                let (mut read, mut write, mut active) = (0.0f64, 0.0f64, 0.0f32);
                for (a, b) in cur.iter().zip(&self.disk_prev) {
                    read += a.read.saturating_sub(b.read) as f64 / dt;
                    write += a.write.saturating_sub(b.write) as f64 / dt;
                    active = active.max((a.time.saturating_sub(b.time) as f64 / (dt * 1e9) * 100.0) as f32).clamp(0.0, 100.0);
                }
                self.disk_active = active;
                self.disk_read = read;
                self.disk_write = write;
            }
            if !cur.is_empty() {
                self.disk_prev = cur;
                self.disk_at = Instant::now();
            }
        }
        self.tick = self.tick.wrapping_add(1);

        // réseau : on garde le trafic de la machine, sans les cartes virtuelles qui recopient tout
        let net = net_bytes();
        let net_dt = Instant::now().duration_since(self.net_at).as_secs_f64().max(0.05);
        let (mut down, mut up) = (0.0f64, 0.0f64);
        if net.0 >= self.net_prev.0 && net.1 >= self.net_prev.1 {
            down = (net.0 - self.net_prev.0) as f64 / net_dt;
            up = (net.1 - self.net_prev.1) as f64 / net_dt;
        }
        self.net_prev = net;
        self.net_at = Instant::now();

        // logiciels
        let at = Instant::now();
        let dt = at.duration_since(self.at).as_secs_f64().max(0.05);
        self.at = at;
        let procs = processes();
        let mut threads = 0u32;
        let mut last = HashMap::with_capacity(procs.len());
        let mut apps: HashMap<String, App> = HashMap::with_capacity(200);
        let scale = 100.0 / (dt * 1e9 * self.ncpu as f64);
        for p in &procs {
            threads += p.threads;
            let id = (p.pid, p.created);
            let (cpu0, io0) = self.last.get(&id).copied().unwrap_or((p.cpu_time, p.io));
            last.insert(id, (p.cpu_time, p.io));
            let key = p.name.to_lowercase();
            let a = apps.entry(key).or_insert_with_key(|k| {
                let path = process_path(p.pid);
                let l = self.labels.entry(k.clone()).or_insert_with(|| label(&p.name, path.as_deref())).clone();
                App { key: k.clone(), name: l.name, path: l.path, ..Default::default() }
            });
            a.count += 1;
            a.cpu += ((p.cpu_time - cpu0).max(0) as f64 * scale) as f32;
            a.ram += p.ram;
            a.io += (p.io - io0).max(0) as f64 / dt;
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
        let used = m.total.saturating_sub(m.available).min(m.total);
        push(&mut self.hist.cpu, cpu);
        push(&mut self.hist.ram, 100.0 * used as f32 / m.total.max(1) as f32);
        push(&mut self.hist.disk, self.disk_active);
        for (h, g) in self.hist.gpus.iter_mut().zip(&self.gpus) {
            push(h, g.load);
        }

        Snapshot {
            ready: true,
            cpu,
            cores,
            mhz,
            ram_used: used,
            ram_total: m.total,
            commit_used: used + m.swap_used,
            commit_total: m.total + m.swap_total,
            gpus: self.gpus.clone(),
            nv: NvState::default(),
            disk_active: self.disk_active,
            disk_read: self.disk_read,
            disk_write: self.disk_write,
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
            }
        }
    };
    let _ = std::thread::Builder::new().name("mesures".into()).spawn(run);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_and_cores_are_readable() {
        let m = memory();
        assert!(m.total > 1 << 30 && m.available <= m.total && m.wired > 0);
        assert!(!read_cores().is_empty());
        assert!((1..=256).contains(&physical_cores()));
    }

    #[test]
    fn sees_this_process() {
        let mut s = Sampler::new();
        let snap = s.sample();
        assert!(snap.ready && snap.ram_used < snap.ram_total && snap.processes > 20 && snap.threads > snap.processes);
        assert_eq!(snap.cores.len(), s.ncpu);
        let me = std::env::current_exe().unwrap().file_name().unwrap().to_string_lossy().to_lowercase();
        let a = snap.apps.iter().find(|a| a.key == me).expect("processus courant absent");
        assert!(a.ram > 200_000);
        println!("échantillon {:.1} ms, cpu {:.0}%, {} logiciels", snap.sample_ms, snap.cpu, snap.apps.len());
        for g in &snap.gpus {
            println!("{} {:.0}% {}/{} Mo", g.name, g.load, g.used >> 20, g.dedicated >> 20);
        }
    }
}

#[allow(dead_code)]
fn physical_cores() -> usize {
    sysctl_u64("hw.physicalcpu").map_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get()), |n| n as usize)
}
