//! Ce que le moteur demande à macOS, iOS et Android : mémoire, priorité, lectures sans tampon.

use std::io::Read;
use std::path::Path;
#[cfg(target_vendor = "apple")]
use std::sync::OnceLock;

pub const PAGE: usize = 4096;

/// Ici, aucun mécanisme ne lie les enfants au processus père ; rien à garder.
pub struct Bound;

/// La date du jour, selon les quelques codes que demandent les gabarits de dialogue.
pub fn today(format: &str) -> String {
    const M: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    let now = unsafe { libc::time(std::ptr::null_mut()) };
    let mut t: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: `t` est un emplacement valide et `now` vit pendant l'appel.
    if unsafe { libc::localtime_r(&now, &mut t) }.is_null() {
        return format.to_owned();
    }
    let m = M[(t.tm_mon as usize).clamp(0, 11)];
    format
        .replace("%Y", &(t.tm_year + 1900).to_string())
        .replace("%m", &format!("{:02}", t.tm_mon + 1))
        .replace("%d", &format!("{:02}", t.tm_mday))
        .replace("%B", m)
        .replace("%b", &m[..3])
        .replace("%H", &format!("{:02}", t.tm_hour))
        .replace("%M", &format!("{:02}", t.tm_min))
}

/// Baisse la priorité du fil courant sans bloquer l'interface.
pub fn background_priority() {
    // SAFETY: agit sur le fil courant ; un refus est sans conséquence.
    unsafe {
        #[cfg(target_vendor = "apple")]
        let _ = libc::setpriority(libc::PRIO_DARWIN_THREAD, 0, libc::PRIO_DARWIN_BG);
        // Sous Linux, 0 désigne le fil courant.
        #[cfg(not(target_vendor = "apple"))]
        let _ = libc::setpriority(libc::PRIO_PROCESS, 0, 10);
    }
}

/// Pas de travail par processus : les enfants ne sont pas liés.
pub fn kill_children_on_exit() -> Option<Bound> {
    None
}

/// Idem : aucun lien à créer.
pub fn bind(_c: &std::process::Child) -> Option<Bound> {
    None
}

/// Clé secrète tirée du générateur du système.
pub fn secret() -> Result<String, String> {
    let mut b = [0u8; 32];
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).map_err(|e| format!("générateur aléatoire : {e}"))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// Sans effet ici : les processus lancés n'ouvrent pas de fenêtre.
pub fn quiet(_c: &mut std::process::Command) {}

#[cfg(target_vendor = "apple")]
fn sysctl_u64(name: &str) -> Option<u64> {
    let c = std::ffi::CString::new(name).ok()?;
    let mut v = 0u64;
    let mut n = size_of::<u64>();
    // SAFETY: le tampon a la taille annoncée par `n`.
    let r = unsafe { libc::sysctlbyname(c.as_ptr(), (&raw mut v).cast(), &mut n, std::ptr::null_mut(), 0) };
    (r == 0).then_some(v)
}

#[cfg(target_vendor = "apple")]
fn sysctl_u32(name: &str) -> Option<u32> {
    let c = std::ffi::CString::new(name).ok()?;
    let mut v = 0u32;
    let mut n = size_of::<u32>();
    // SAFETY: le tampon a la taille annoncée par `n`.
    let r = unsafe { libc::sysctlbyname(c.as_ptr(), (&raw mut v).cast(), &mut n, std::ptr::null_mut(), 0) };
    (r == 0).then_some(v)
}

/// Le port de l'hôte Mach, gardé une fois pour toutes : chaque appel en créerait un nouveau droit d'envoi.
#[cfg(target_vendor = "apple")]
#[allow(deprecated)]
fn host_port() -> libc::mach_port_t {
    static HOST: OnceLock<libc::mach_port_t> = OnceLock::new();
    *HOST.get_or_init(|| unsafe { libc::mach_host_self() })
}

/// (mémoire disponible, mémoire totale) en octets.
#[cfg(not(target_vendor = "apple"))]
pub fn memory() -> (u64, u64) {
    let t = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let of = |k: &str| t.lines().find_map(|l| l.strip_prefix(k)?.trim().strip_suffix("kB")?.trim().parse::<u64>().ok()).unwrap_or(0) << 10;
    (of("MemAvailable:"), of("MemTotal:"))
}

/// (mémoire disponible, mémoire totale) en octets. iOS arrête une application qui dépasse sa part : c'est elle qui compte.
#[cfg(target_os = "ios")]
pub fn memory() -> (u64, u64) {
    unsafe extern "C" {
        fn os_proc_available_memory() -> usize;
    }
    // SAFETY: fonction du système, sans paramètre (iOS 13 et suivants). Le simulateur rend zéro.
    let mine = unsafe { os_proc_available_memory() } as u64;
    let (free, total) = whole();
    (if mine == 0 { free } else { mine }, total)
}

/// (mémoire disponible, mémoire totale) en octets.
#[cfg(target_os = "macos")]
pub fn memory() -> (u64, u64) {
    whole()
}

#[cfg(target_vendor = "apple")]
fn whole() -> (u64, u64) {
    let total = sysctl_u64("hw.memsize").unwrap_or(0);
    let mut st: libc::vm_statistics64 = unsafe { std::mem::zeroed() };
    let mut count = libc::HOST_VM_INFO64_COUNT;
    // SAFETY: structure et compteur valides, selon l'API Mach.
    let r = unsafe { libc::host_statistics64(host_port(), libc::HOST_VM_INFO64, (&raw mut st).cast(), &mut count) };
    if r != libc::KERN_SUCCESS {
        return (0, total);
    }
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    let page = if page > 0 { page as u64 } else { PAGE as u64 };
    // Les pages inactives et spéculatives sont récupérables par l'allocateur ; les pages libres le sont déjà.
    let free = (st.free_count as u64 + st.inactive_count as u64 + st.speculative_count as u64).saturating_mul(page);
    (free.min(total), total)
}

/// Tous les cœurs : mesuré sur une puce Helio G99 (deux rapides, six économes), les huit vont plus vite que les rapides seuls.
#[cfg(not(target_vendor = "apple"))]
pub fn physical_cores() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get())
}

#[cfg(target_os = "ios")]
pub fn physical_cores() -> usize {
    // Deux cœurs rapides et quatre économes sur la plupart des iPhone.
    let n = sysctl_u32("hw.physicalcpu").unwrap_or(4) as usize;
    n.clamp(1, 4)
}

#[cfg(target_os = "macos")]
pub fn physical_cores() -> usize {
    sysctl_u32("hw.physicalcpu").map_or_else(|| std::thread::available_parallelism().map_or(4, |n| n.get()), |n| n as usize).max(1)
}

/// Zone de mémoire alignée sur une page, rendue au système dès qu'elle est libérée.
pub struct Region {
    p: *mut u8,
    len: usize,
}
// SAFETY: une zone n'a qu'un propriétaire ; le partage suit les règles de `&` et `&mut`.
unsafe impl Send for Region {}
unsafe impl Sync for Region {}
impl Region {
    pub fn new(len: usize) -> Option<Region> {
        let len = len.max(1).next_multiple_of(PAGE);
        // SAFETY: demande une zone anonyme neuve, initialisée à zéro par le noyau.
        let p = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANON, -1, 0) };
        if p == libc::MAP_FAILED {
            return None;
        }
        Some(Region { p: p.cast(), len })
    }
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    pub fn ptr(&self) -> *mut u8 {
        self.p
    }
}
impl std::ops::Deref for Region {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        // SAFETY: zone réservée, remplie de zéros par le noyau.
        unsafe { std::slice::from_raw_parts(self.p, self.len) }
    }
}
impl std::ops::DerefMut for Region {
    fn deref_mut(&mut self) -> &mut [u8] {
        // SAFETY: idem, accès exclusif.
        unsafe { std::slice::from_raw_parts_mut(self.p, self.len) }
    }
}
impl Drop for Region {
    fn drop(&mut self) {
        // SAFETY: adresse et longueur rendues par mmap.
        unsafe {
            libc::munmap(self.p.cast(), self.len);
        }
    }
}

/// Fichier lu sans passer par le cache système : la lecture d'un gros modèle ne chasse rien de la mémoire.
pub struct Direct(std::fs::File);
impl Direct {
    pub fn open(p: &Path) -> std::io::Result<Direct> {
        use std::os::unix::io::AsRawFd;
        let f = std::fs::File::open(p)?;
        // SAFETY: descripteur vivant ; F_NOCACHE est propre aux fichiers ordinaires.
        #[cfg(target_vendor = "apple")]
        if unsafe { libc::fcntl(f.as_raw_fd(), libc::F_NOCACHE, 1) } == -1 {
            return Err(std::io::Error::last_os_error());
        }
        #[cfg(not(target_vendor = "apple"))]
        unsafe {
            libc::posix_fadvise(f.as_raw_fd(), 0, 0, libc::POSIX_FADV_RANDOM);
        }
        Ok(Direct(f))
    }
    /// Lit `buf.len()` octets ; position, taille et adresse sont des multiples de 4096. La fin du fichier peut couper court.
    pub fn read(&self, at: u64, buf: &mut [u8]) -> std::io::Result<usize> {
        use std::os::unix::fs::FileExt;
        debug_assert!(at % PAGE as u64 == 0 && buf.len() % PAGE == 0 && buf.as_ptr() as usize % PAGE == 0);
        let mut done = 0;
        while done < buf.len() {
            let n = self.0.read_at(&mut buf[done..], at + done as u64)?;
            if n == 0 {
                break;
            }
            done += n;
            if n % PAGE != 0 {
                break; // fin du fichier
            }
        }
        // Ce passage est copié dans notre mémoire : le système peut oublier la sienne.
        #[cfg(not(target_vendor = "apple"))]
        // SAFETY: descripteur vivant ; un refus est sans conséquence.
        unsafe {
            use std::os::unix::io::AsRawFd;
            libc::posix_fadvise(self.0.as_raw_fd(), at as _, done as _, libc::POSIX_FADV_DONTNEED);
        }
        Ok(done)
    }
}

/// Lit à une position donnée sans déplacer la position du fichier.
pub fn read_at(f: &std::fs::File, b: &mut [u8], at: u64) -> std::io::Result<usize> {
    use std::os::unix::fs::FileExt;
    f.read_at(b, at)
}

/// Écrit à une position donnée sans déplacer la position du fichier.
pub fn write_at(f: &std::fs::File, b: &[u8], at: u64) -> std::io::Result<usize> {
    use std::os::unix::fs::FileExt;
    f.write_at(b, at)
}

/// Débit d'un disque en Mo/s dans les conditions du moteur : lectures éparpillées de 640 Ko, six à la fois.
/// Écrit puis efface un fichier d'essai de 256 Mo dans `dir`.
pub fn disk_speed(dir: &Path) -> std::io::Result<f64> {
    use std::io::Write;
    const CHUNK: usize = 640 << 10;
    const COUNT: usize = 400;
    std::fs::create_dir_all(dir)?;
    let p = dir.join(format!("mesure-{}.tmp", std::process::id()));
    let run = || {
        let mut f = std::fs::File::create(&p)?;
        // contenu imprévisible : certains SSD compressent
        let mut x = 0x9E37_79B9_7F4A_7C15u64;
        let mut b = vec![0u8; CHUNK];
        for _ in 0..COUNT {
            for w in b.chunks_exact_mut(8) {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                w.copy_from_slice(&x.to_le_bytes());
            }
            f.write_all(&b)?;
        }
        f.sync_all()?;
        drop(f);
        let f = Direct::open(&p)?;
        let next = std::sync::atomic::AtomicUsize::new(0);
        let t = std::time::Instant::now();
        std::thread::scope(|s| {
            for _ in 0..6 {
                s.spawn(|| {
                    let Some(mut r) = Region::new(CHUNK) else { return };
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        // 149 est premier avec 400 : chaque morceau est lu une fois, dans le désordre
                        if i >= COUNT || f.read((i * 149 % COUNT * CHUNK) as u64, &mut r).is_err() {
                            return;
                        }
                    }
                });
            }
        });
        Ok((COUNT * CHUNK) as f64 / 1e6 / t.elapsed().as_secs_f64())
    };
    let r = run();
    let _ = std::fs::remove_file(&p);
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_like_a_normal_file() {
        let p = std::env::temp_dir().join(format!("cstudio-lecture-{}.bin", std::process::id()));
        let data: Vec<u8> = (0..100_000u32).map(|i| (i * 7 >> 3) as u8).collect();
        std::fs::write(&p, &data).unwrap();
        let f = Direct::open(&p).unwrap();
        let mut r = Region::new(65536).unwrap();
        assert_eq!(f.read(4096, &mut r).unwrap(), 65536);
        assert_eq!(&r[..], &data[4096..4096 + 65536]);
        assert_eq!(f.read(65536, &mut r).unwrap(), 100_000 - 65536);
        assert_eq!(&r[..100_000 - 65536], &data[65536..]);
        drop(f);
        std::fs::remove_file(p).unwrap();
        assert!((1..=512).contains(&physical_cores()) && memory().1 > 1 << 30);
    }

    #[test]
    fn date_secret_and_regions_are_usable() {
        let d = today("%Y-%m-%d %H:%M %B %b");
        assert!(!d.contains('%'), "{d}");
        let s = secret().unwrap();
        assert_eq!(s.len(), 64);
        assert!(s.bytes().all(|b| b.is_ascii_hexdigit()));
        let r = Region::new(1).unwrap();
        assert_eq!(r.len(), PAGE);
        assert!(!r.is_empty());
        assert_eq!(r.ptr() as usize % PAGE, 0);
        assert!(r.iter().all(|b| *b == 0));
    }
}
