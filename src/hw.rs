//! Fiche technique de la machine, lue une seule fois au démarrage (WMI, DXGI, NVML).

use serde::Deserialize;
use wmi::WMIConnection;

use crate::sys;

#[derive(Default, Clone)]
pub struct Hw {
    pub model: String,
    pub cpu: String,
    pub cores: u32,
    pub threads: u32,
    pub cpu_mhz: u32,
    pub l3_kb: u32,
    pub ram_total: u64,
    pub sticks: Vec<Stick>,
    pub board: String,
    pub bios: String,
    pub os: String,
    pub gpus: Vec<GpuInfo>,
    pub disks: Vec<Disk>,
    pub volumes: Vec<Volume>,
    pub battery: Option<String>,
}

#[derive(Default, Clone)]
pub struct Stick {
    pub size: u64,
    pub mts: u32,
    pub kind: &'static str,
    pub maker: String,
    pub slot: String,
}

#[derive(Default, Clone)]
pub struct GpuInfo {
    pub name: String,
    pub vram: u64,
    pub driver: String,
    pub discrete: bool,
    pub nvidia: bool,
    /// Débit mémoire en Go/s, et s'il a été mesuré via le pilote.
    pub bandwidth: f32,
    pub measured: bool,
    /// Version « Compute Capability » CUDA.
    pub cuda: Option<(i32, i32)>,
}

#[derive(Default, Clone)]
pub struct Disk {
    pub name: String,
    pub size: u64,
    pub kind: String,
}

#[derive(Default, Clone)]
pub struct Volume {
    pub letter: String,
    pub size: u64,
    pub free: u64,
}

impl Hw {
    /// Débit théorique de la RAM en Go/s : 8 octets par transfert et par canal.
    pub fn ram_bandwidth(&self) -> f32 {
        let mts = self.sticks.iter().map(|s| s.mts).filter(|m| *m > 0).min().unwrap_or(2666);
        let channels = self.sticks.len().clamp(1, 2);
        mts as f32 * 8.0 * channels as f32 / 1000.0
    }
    pub fn best_gpu(&self) -> Option<&GpuInfo> {
        self.gpus.iter().filter(|g| g.discrete).max_by_key(|g| g.vram)
    }
}

macro_rules! wmi_struct {
    ($n:ident, $rename:literal, { $($(#[$m:meta])* $f:ident : $t:ty),* $(,)? }) => {
        #[derive(Deserialize, Default)]
        #[serde(rename = $rename, rename_all = "PascalCase", default)]
        struct $n { $($(#[$m])* $f: Option<$t>),* }
    };
}
wmi_struct!(WCpu, "Win32_Processor", { name: String, number_of_cores: u32, number_of_logical_processors: u32, max_clock_speed: u32, #[serde(rename = "L3CacheSize")] l3_cache_size: u32 });
wmi_struct!(WSys, "Win32_ComputerSystem", { manufacturer: String, model: String });
wmi_struct!(WBoard, "Win32_BaseBoard", { manufacturer: String, product: String });
wmi_struct!(WBios, "Win32_BIOS", { #[serde(rename = "SMBIOSBIOSVersion")] version: String });
wmi_struct!(WOs, "Win32_OperatingSystem", { caption: String, build_number: String, #[serde(rename = "OSArchitecture")] arch: String });
wmi_struct!(WMem, "Win32_PhysicalMemory", { capacity: u64, configured_clock_speed: u32, speed: u32, #[serde(rename = "SMBIOSMemoryType")] kind: u32, manufacturer: String, device_locator: String });
wmi_struct!(WVideo, "Win32_VideoController", { name: String, driver_version: String });
wmi_struct!(WVol, "Win32_LogicalDisk", { #[serde(rename = "DeviceID")] id: String, size: u64, free_space: u64, drive_type: u32 });
wmi_struct!(WBat, "Win32_Battery", { estimated_charge_remaining: u16 });
wmi_struct!(WDisk, "MSFT_PhysicalDisk", { friendly_name: String, size: u64, media_type: u16, bus_type: u16 });
wmi_struct!(WDrive, "Win32_DiskDrive", { model: String, size: u64 });

fn t(s: Option<String>) -> String {
    s.unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ")
}

fn mem_kind(k: u32) -> &'static str {
    match k {
        24 => "DDR3",
        26 => "DDR4",
        27 | 28 | 29 | 30 => "LPDDR",
        34 => "DDR5",
        35 => "LPDDR5",
        _ => "",
    }
}

/// Débit mémoire publié pour les cartes que NVML ne couvre pas (Go/s).
fn known_bandwidth(name: &str) -> f32 {
    const T: &[(&str, f32)] = &[
        ("9070", 645.0), ("9060", 320.0), ("7900 XTX", 960.0), ("7900", 800.0), ("7800", 624.0),
        ("7700", 432.0), ("7600", 288.0), ("6950", 576.0), ("6900", 512.0), ("6800", 512.0),
        ("6750", 432.0), ("6700", 384.0), ("6650", 280.0), ("6600", 224.0), ("5700", 448.0),
        ("B580", 456.0), ("B570", 380.0), ("A770", 560.0), ("A750", 512.0), ("A580", 512.0), ("A380", 186.0),
    ];
    T.iter().find(|(k, _)| name.contains(k)).map_or(150.0, |x| x.1)
}

pub fn read() -> Hw {
    let mut h = Hw { ram_total: sys::memory().ullTotalPhys, ..Default::default() };
    let mut videos: Vec<WVideo> = Vec::new();

    if let Ok(c) = WMIConnection::new() {
        if let Some(x) = c.query::<WCpu>().ok().and_then(|v| v.into_iter().next()) {
            h.cpu = t(x.name).replace("(R)", "").replace("(TM)", "");
            h.cores = x.number_of_cores.unwrap_or(0);
            h.threads = x.number_of_logical_processors.unwrap_or(0);
            h.cpu_mhz = x.max_clock_speed.unwrap_or(0);
            h.l3_kb = x.l3_cache_size.unwrap_or(0);
        }
        if let Some(x) = c.query::<WSys>().ok().and_then(|v| v.into_iter().next()) {
            let (a, b) = (t(x.manufacturer), t(x.model));
            h.model = if b.starts_with(&a) { b } else { format!("{a} {b}") };
        }
        if let Some(x) = c.query::<WBoard>().ok().and_then(|v| v.into_iter().next()) {
            h.board = format!("{} {}", t(x.manufacturer), t(x.product));
        }
        if let Some(x) = c.query::<WBios>().ok().and_then(|v| v.into_iter().next()) {
            h.bios = t(x.version);
        }
        if let Some(x) = c.query::<WOs>().ok().and_then(|v| v.into_iter().next()) {
            h.os = format!("{} (build {}, {})", t(x.caption).replace("Microsoft ", ""), t(x.build_number), t(x.arch));
        }
        h.sticks = c
            .query::<WMem>()
            .unwrap_or_default()
            .into_iter()
            .map(|m| Stick {
                size: m.capacity.unwrap_or(0),
                mts: m.configured_clock_speed.filter(|x| *x > 0).or(m.speed).unwrap_or(0),
                kind: mem_kind(m.kind.unwrap_or(0)),
                maker: t(m.manufacturer),
                slot: t(m.device_locator),
            })
            .collect();
        videos = c.query::<WVideo>().unwrap_or_default();
        h.volumes = c
            .query::<WVol>()
            .unwrap_or_default()
            .into_iter()
            .filter(|v| v.drive_type == Some(3) && v.size.unwrap_or(0) > 0)
            .map(|v| Volume { letter: t(v.id), size: v.size.unwrap_or(0), free: v.free_space.unwrap_or(0) })
            .collect();
        h.battery = c
            .query::<WBat>()
            .ok()
            .and_then(|v| v.into_iter().next())
            .and_then(|b| b.estimated_charge_remaining)
            .map(|p| format!("{p} %"));
    }

    let modern: Vec<WDisk> = WMIConnection::with_namespace_path("ROOT\\Microsoft\\Windows\\Storage")
        .and_then(|c| c.query())
        .unwrap_or_default();
    h.disks = modern
        .into_iter()
        .map(|d| Disk {
            name: t(d.friendly_name),
            size: d.size.unwrap_or(0),
            kind: match (d.media_type, d.bus_type) {
                (_, Some(17)) => "SSD NVMe".into(),
                (_, Some(7)) => "USB".into(),
                (Some(4), _) => "SSD".into(),
                (Some(3), _) => "Disque dur".into(),
                _ => String::new(),
            },
        })
        .collect();
    if h.disks.is_empty()
        && let Ok(c) = WMIConnection::new()
    {
        h.disks = c
            .query::<WDrive>()
            .unwrap_or_default()
            .into_iter()
            .map(|d| Disk { name: t(d.model), size: d.size.unwrap_or(0), kind: String::new() })
            .collect();
    }

    let gpus = sys::list_gpus();
    let nvml = gpus.iter().any(|g| g.is_nvidia()).then(|| nvml_wrapper::Nvml::init().ok()).flatten();
    h.gpus = gpus
        .into_iter()
        .map(|g| {
            let driver = videos
                .iter()
                .find(|v| v.name.as_deref().map(str::trim) == Some(g.name.trim()))
                .and_then(|v| v.driver_version.clone())
                .unwrap_or_default();
            let mut i = GpuInfo {
                discrete: g.is_discrete(),
                nvidia: g.is_nvidia(),
                bandwidth: known_bandwidth(&g.name),
                vram: g.dedicated,
                driver,
                name: g.name,
                ..Default::default()
            };
            if i.nvidia && let Some(n) = &nvml {
                if let Ok(v) = n.sys_driver_version() {
                    i.driver = v;
                }
                for k in 0..n.device_count().unwrap_or(0) {
                    let Ok(d) = n.device_by_index(k) else { continue };
                    if !d.name().is_ok_and(|x| i.name.contains(&x) || x.contains(&i.name)) {
                        continue;
                    }
                    if let Ok(m) = d.memory_info() {
                        i.vram = i.vram.max(m.total);
                    }
                    if let (Ok(mhz), Ok(bits)) =
                        (d.max_clock_info(nvml_wrapper::enum_wrappers::device::Clock::Memory), d.memory_bus_width())
                    {
                        // NVML donne la moitié du débit par broche, d'où le facteur 2.
                        i.bandwidth = mhz as f32 * 2.0 * bits as f32 / 8000.0;
                        i.measured = true;
                    }
                    i.cuda = d.cuda_compute_capability().ok().map(|c| (c.major, c.minor));
                    break;
                }
            }
            i
        })
        .collect();
    h
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_this_machine() {
        let h = super::read();
        assert!(!h.cpu.is_empty() && h.cores > 0 && h.threads >= h.cores);
        assert!(h.ram_total > 1 << 30 && !h.volumes.is_empty() && !h.os.is_empty());
        println!("{} | {} {}c/{}t {}MHz L3 {}", h.model, h.cpu, h.cores, h.threads, h.cpu_mhz, h.l3_kb);
        println!("{} | {} | BIOS {} | batterie {:?}", h.os, h.board, h.bios, h.battery);
        for s in &h.sticks {
            println!("RAM {} {} {} MT/s {} {}", s.size >> 30, s.kind, s.mts, s.maker, s.slot);
        }
        println!("débit RAM {:.0} Go/s", h.ram_bandwidth());
        for g in &h.gpus {
            println!("GPU {} {}Mo pilote {} {:.0}Go/s mesuré={} cuda={:?}", g.name, g.vram >> 20, g.driver, g.bandwidth, g.measured, g.cuda);
        }
        for d in &h.disks {
            println!("disque {} {} {}", d.name, d.size / 1_000_000_000, d.kind);
        }
    }
}
