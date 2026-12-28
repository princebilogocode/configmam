//! Fiche technique d'un Mac, lue une seule fois au démarrage (system_profiler, sysctl, ioreg).

use serde_json::Value;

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
#[allow(dead_code)] // champ commun avec la version Windows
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

fn run(program: &str, args: &[&str]) -> String {
    std::process::Command::new(program).args(args).output().ok().map_or_else(String::new, |o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
}

/// Débit mémoire publié par Apple pour cette puce (Go/s).
fn apple_bandwidth(cpu: &str) -> Option<f32> {
    let c = cpu.to_lowercase();
    let chip = c.strip_prefix("apple ").unwrap_or(&c);
    let table: &[(&str, f32)] = &[
        ("m1 ultra", 800.0), ("m1 max", 400.0), ("m1 pro", 200.0), ("m1", 68.0),
        ("m2 ultra", 800.0), ("m2 max", 400.0), ("m2 pro", 200.0), ("m2", 100.0),
        ("m3 ultra", 800.0), ("m3 max", 400.0), ("m3 pro", 150.0), ("m3", 100.0),
        ("m4 max", 546.0), ("m4 pro", 273.0), ("m4", 120.0),
        ("m5 max", 546.0), ("m5 pro", 273.0), ("m5", 150.0),
    ];
    table.iter().find(|(k, _)| chip.starts_with(k)).map(|(_, v)| *v)
}

/// Fréquence maximale publiée pour les cœurs performants ; macOS ne l'expose pas.
fn apple_mhz(cpu: &str) -> Option<u32> {
    let c = cpu.to_lowercase();
    let table: &[(&str, u32)] = &[("m1", 3200), ("m2", 3500), ("m3", 4050), ("m4", 4410), ("m5", 4500)];
    table.iter().find(|(k, _)| c.contains(k)).map(|(_, v)| *v)
}


pub fn read() -> Hw {
    let m = sys::memory();
    let mut h = Hw { ram_total: m.total, ..Default::default() };
    let prof = run("/usr/sbin/system_profiler", &["SPHardwareDataType", "SPStorageDataType", "-json"]);
    let v: Value = serde_json::from_str(&prof).unwrap_or_default();
    let hw = &v["SPHardwareDataType"][0];
    let chip = hw["chip_type"].as_str().or_else(|| hw["cpu_type"].as_str()).unwrap_or("");
    let machine = hw["machine_name"].as_str().unwrap_or("");
    let model_id = hw["machine_model"].as_str().unwrap_or("");
    h.model = match (machine.is_empty(), model_id.is_empty()) {
        (false, false) => format!("{machine} ({model_id})"),
        (false, true) => machine.to_owned(),
        (true, false) => model_id.to_owned(),
        _ => run("/usr/sbin/sysctl", &["-n", "hw.model"]),
    };
    h.cpu = if chip.is_empty() { run("/usr/sbin/sysctl", &["-n", "machdep.cpu.brand_string"]) } else { chip.to_owned() };
    h.cores = run("/usr/sbin/sysctl", &["-n", "hw.physicalcpu"]).parse().unwrap_or(0);
    h.threads = run("/usr/sbin/sysctl", &["-n", "hw.logicalcpu"]).parse().unwrap_or(0);
    h.l3_kb = run("/usr/sbin/sysctl", &["-n", "hw.l3cachesize"]).parse().unwrap_or(0);
    h.cpu_mhz = run("/usr/sbin/sysctl", &["-n", "hw.cpufrequency_max"])
        .parse::<u64>()
        .ok()
        .map(|x| (x / 1_000_000) as u32)
        .filter(|x| *x > 0)
        .or_else(|| apple_mhz(&h.cpu))
        .unwrap_or(0);
    h.board = if hw["platform_UUID"].as_str().is_some() { format!("Apple {}", model_id) } else { "Apple".into() };
    h.bios = hw["boot_rom_version"].as_str().unwrap_or("").to_owned();
    let ver = run("/usr/bin/sw_vers", &["-productVersion"]);
    h.os = format!("macOS {ver} ({})", std::env::consts::ARCH);

    // Mémoire unifiée vendue avec la puce : une seule « barrette » logique.
    if let Some(bw) = apple_bandwidth(&h.cpu) {
        let kind = if h.cpu.to_lowercase().starts_with("apple m1") { "LPDDR4X" } else { "LPDDR5" };
        h.sticks.push(Stick {
            size: m.total,
            mts: (bw * 1000.0 / 8.0) as u32,
            kind,
            maker: "Apple".into(),
            slot: "Mémoire unifiée".into(),
        });
    }

    // Graphismes : nom, mémoire, type.
    h.gpus = sys::list_gpus()
        .into_iter()
        .map(|g| {
            let bw = apple_bandwidth(&h.cpu).unwrap_or(0.0);
            let mut driver = "Metal".to_owned();
            if !g.is_discrete() && bw > 0.0 {
                driver += ", mémoire partagée avec le processeur";
            }
            GpuInfo {
                discrete: g.is_discrete(),
                nvidia: g.is_nvidia(),
                bandwidth: if g.is_discrete() { g.dedicated as f32 / 1e9 * 3.0 } else { bw },
                vram: g.dedicated,
                driver,
                name: g.name,
                ..Default::default()
            }
        })
        .collect();

    // Stockage : disques physiques et volumes montés utiles.
    if let Some(arr) = v["SPStorageDataType"].as_array() {
        let mut seen: std::collections::HashSet<String> = Default::default();
        for s in arr {
            let mp = s["mount_point"].as_str().unwrap_or("");
            let bsd = s["bsd_name"].as_str().unwrap_or("");
            let size = s["size_in_bytes"].as_u64().unwrap_or(0);
            let free = s["free_space_in_bytes"].as_u64().unwrap_or(0);
            let drive = &s["physical_drive"];
            let dev = drive["device_name"].as_str().unwrap_or("");
            let internal = drive["is_internal_disk"].as_str() == Some("yes");
            let medium = drive["medium_type"].as_str().unwrap_or("");
            let image = dev == "Disk Image" || drive["protocol"].as_str() == Some("Disk Image");
            if !dev.is_empty() && !image && seen.insert(dev.to_owned()) {
                h.disks.push(Disk {
                    name: dev.to_owned(),
                    size,
                    kind: match medium {
                        "ssd" => "SSD".into(),
                        "rotational" => "Disque dur".into(),
                        x => x.to_owned(),
                    },
                });
            }
            // Le volume système et les volumes externes ; les instantanés et images disque sont ignorés.
            let useful = mp == "/" || (mp.starts_with("/Volumes/") && s["writable"].as_str() == Some("yes"));
            if useful && size > 0 {
                h.volumes.push(Volume { letter: mp.to_owned(), size, free });
            }
            let _ = (bsd, internal);
        }
        // Un volume système ne doit pas masquer un volume externe de même point de montage.
        h.volumes.sort_by(|a, b| a.letter.cmp(&b.letter));
        h.volumes.dedup_by(|a, b| a.letter == b.letter);
    }

    // Batterie, s'il y en a une.
    let batt = run("/usr/bin/pmset", &["-g", "batt"]);
    h.battery = batt.lines().next().and_then(|_| {
        batt.split_once('%').and_then(|(before, _)| {
            let n = before.rsplit(|c: char| !c.is_ascii_digit()).next()?.parse::<u32>().ok()?;
            Some(format!("{n} %"))
        })
    });
    h
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_this_mac() {
        let h = super::read();
        assert!(!h.cpu.is_empty() && h.cores > 0 && h.threads >= h.cores);
        assert!(h.ram_total > 1 << 30 && !h.volumes.is_empty() && !h.os.is_empty());
        println!("{} | {} {}c/{}t {}MHz", h.model, h.cpu, h.cores, h.threads, h.cpu_mhz);
        println!("{} | {} | BIOS {} | batterie {:?}", h.os, h.board, h.bios, h.battery);
        for s in &h.sticks {
            println!("RAM {} {} {} MT/s {} {}", s.size >> 30, s.kind, s.mts, s.maker, s.slot);
        }
        println!("débit RAM {:.0} Go/s", h.ram_bandwidth());
        for g in &h.gpus {
            println!("GPU {} {}Mo pilote {} {:.0}Go/s mesuré={}", g.name, g.vram >> 20, g.driver, g.bandwidth, g.measured);
        }
        for d in &h.disks {
            println!("disque {} {} {}", d.name, d.size / 1_000_000_000, d.kind);
        }
    }
}
