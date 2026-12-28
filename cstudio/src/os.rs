//! Ce que le moteur demande à Windows : mémoire, priorité, lectures sans tampon.

use std::ffi::c_void;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use windows::Win32::Foundation::{ERROR_HANDLE_EOF, HANDLE};
use windows::Win32::Storage::FileSystem::ReadFile;
use windows::Win32::System::IO::{OVERLAPPED, OVERLAPPED_0, OVERLAPPED_0_0};
use windows::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree};
use windows::Win32::System::SystemInformation::{GetLogicalProcessorInformation, GlobalMemoryStatusEx, MEMORYSTATUSEX, RelationProcessorCore, SYSTEM_LOGICAL_PROCESSOR_INFORMATION};
use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};

pub const PAGE: usize = 4096;

/// La poignée qui garde les enfants liés à ce processus (travail Windows).
pub type Bound = std::os::windows::io::OwnedHandle;

/// La date du jour, selon les quelques codes que demandent les gabarits de dialogue.
pub fn today(format: &str) -> String {
    // SAFETY: aucun paramètre.
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    const M: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    let m = M[(t.wMonth as usize).clamp(1, 12) - 1];
    format
        .replace("%Y", &t.wYear.to_string())
        .replace("%m", &format!("{:02}", t.wMonth))
        .replace("%d", &format!("{:02}", t.wDay))
        .replace("%B", m)
        .replace("%b", &m[..3])
        .replace("%H", &format!("{:02}", t.wHour))
        .replace("%M", &format!("{:02}", t.wMinute))
}

pub fn background_priority() {
    // SAFETY: agit sur le fil courant ; un refus est sans conséquence.
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

/// Les programmes lancés d'ici s'arrêtent avec celui-ci, même après un plantage. Garder la valeur rendue.
pub fn kill_children_on_exit() -> Option<Bound> {
    // SAFETY: pseudo-poignée toujours valable.
    job(unsafe { windows::Win32::System::Threading::GetCurrentProcess() })
}

/// Lie un programme à la poignée rendue : il s'arrête quand elle se ferme, même si nous sommes tués.
pub fn bind(c: &std::process::Child) -> Option<Bound> {
    use std::os::windows::io::AsRawHandle;
    job(windows::Win32::Foundation::HANDLE(c.as_raw_handle()))
}

fn job(process: windows::Win32::Foundation::HANDLE) -> Option<Bound> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows::Win32::System::JobObjects::*;
    let mut i = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    i.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: objet neuf, structure dimensionnée ; l'objet appartient ensuite à OwnedHandle.
    unsafe {
        let j = CreateJobObjectW(None, None).ok()?;
        let own = OwnedHandle::from_raw_handle(j.0);
        SetInformationJobObject(j, JobObjectExtendedLimitInformation, (&raw const i).cast(), size_of_val(&i) as u32).ok()?;
        AssignProcessToJobObject(j, process).ok()?;
        Some(own)
    }
}

/// Clé secrète tirée du générateur de Windows.
pub fn secret() -> Result<String, String> {
    use windows::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};
    let mut b = [0u8; 32];
    // SAFETY: tampon de la taille annoncée par la tranche.
    unsafe { BCryptGenRandom(None, &mut b, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }.ok().map_err(|e| e.message())?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// Lit à une position donnée sans déplacer la position du fichier.
pub fn read_at(f: &std::fs::File, b: &mut [u8], at: u64) -> std::io::Result<usize> {
    use std::os::windows::fs::FileExt;
    f.seek_read(b, at)
}

/// Écrit à une position donnée sans déplacer la position du fichier.
pub fn write_at(f: &std::fs::File, b: &[u8], at: u64) -> std::io::Result<usize> {
    use std::os::windows::fs::FileExt;
    f.seek_write(b, at)
}

/// Lance sans fenêtre noire, et laisse la priorité aux autres logiciels.
pub fn quiet(c: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    c.creation_flags(0x0800_0000 | 0x0000_4000); // CREATE_NO_WINDOW, BELOW_NORMAL_PRIORITY_CLASS
}

/// (mémoire disponible, mémoire totale) en octets.
pub fn memory() -> (u64, u64) {
    let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: structure dimensionnée ci-dessus.
    match unsafe { GlobalMemoryStatusEx(&mut m) } {
        // Sans fichier d'échange suffisant, une réservation échoue même s'il reste de la mémoire physique.
        Ok(()) => (m.ullAvailPhys.min(m.ullAvailPageFile), m.ullTotalPhys),
        Err(_) => (0, 0),
    }
}

pub fn physical_cores() -> usize {
    let logical = std::thread::available_parallelism().map_or(4, |n| n.get());
    let size = size_of::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION>();
    let mut v = vec![SYSTEM_LOGICAL_PROCESSOR_INFORMATION::default(); 1024];
    let mut len = (v.len() * size) as u32;
    // SAFETY: `len` annonce la taille réelle du tampon.
    if unsafe { GetLogicalProcessorInformation(Some(v.as_mut_ptr()), &mut len) }.is_err() {
        return logical.div_ceil(2);
    }
    v[..len as usize / size].iter().filter(|i| i.Relationship == RelationProcessorCore).count().clamp(1, logical)
}

/// Zone de mémoire alignée sur une page, rendue à Windows dès qu'elle est libérée.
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
        // SAFETY: demande une zone neuve.
        let p = unsafe { VirtualAlloc(None, len, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) }.cast::<u8>();
        (!p.is_null()).then_some(Region { p, len })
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
        // SAFETY: zone réservée, remplie de zéros par Windows.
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
        // SAFETY: adresse rendue par VirtualAlloc.
        unsafe {
            let _ = VirtualFree(self.p.cast::<c_void>(), 0, MEM_RELEASE);
        }
    }
}

/// Fichier lu sans passer par le cache de Windows : la lecture d'un gros modèle ne chasse rien de la mémoire.
pub struct Direct(std::fs::File);
impl Direct {
    pub fn open(p: &Path) -> std::io::Result<Direct> {
        // FILE_FLAG_NO_BUFFERING
        std::fs::OpenOptions::new().read(true).custom_flags(0x2000_0000).open(p).map(Direct)
    }
    /// Lit `buf.len()` octets ; position, taille et adresse sont des multiples de 4096. La fin du fichier peut couper court.
    pub fn read(&self, at: u64, buf: &mut [u8]) -> std::io::Result<usize> {
        debug_assert!(at % PAGE as u64 == 0 && buf.len() % PAGE == 0 && buf.as_ptr() as usize % PAGE == 0);
        let mut done = 0;
        while done < buf.len() {
            let pos = at + done as u64;
            let mut o = OVERLAPPED {
                Anonymous: OVERLAPPED_0 { Anonymous: OVERLAPPED_0_0 { Offset: pos as u32, OffsetHigh: (pos >> 32) as u32 } },
                ..Default::default()
            };
            let mut n = 0;
            // SAFETY: fichier synchrone, tampon et structure vivants pendant l'appel.
            match unsafe { ReadFile(HANDLE(self.0.as_raw_handle()), Some(&mut buf[done..]), Some(&mut n), Some(&mut o)) } {
                Err(e) if e.code() == ERROR_HANDLE_EOF.to_hresult() => break,
                Err(e) => return Err(std::io::Error::other(e.message())),
                Ok(()) if n == 0 => break,
                Ok(()) => done += n as usize,
            }
            if n as usize % PAGE != 0 {
                break; // fin du fichier
            }
        }
        Ok(done)
    }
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
}
