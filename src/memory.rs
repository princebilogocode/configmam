//! Ce qui occupe la mémoire, et ce qui se lance tout seul : machines virtuelles, WSL, démarrage de Windows.
//!
//! Tout se lit sans droits administrateur. Rien n'est désinstallé ni forcé : une machine virtuelle s'éteint
//! proprement ou reste allumée, et chaque réglage du démarrage peut être remis comme avant.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use windows::Management::Deployment::PackageManager;
use windows::Win32::System::Performance::PDH_HCOUNTER;
use windows::core::{HSTRING, w};
use windows_registry::{CURRENT_USER, Key, LOCAL_MACHINE, Type};

use crate::sys::{self, App, Pdh};
use crate::{installed, procs, win};

// ---------------------------------------------------------------- répartition

#[derive(Clone, Default, Debug)]
pub struct Share {
    pub total: u64,
    pub used: u64,
    /// Machines virtuelles Hyper-V allumées.
    pub vms: Vec<(String, u64)>,
    /// Mémoire de WSL, s'il tourne.
    pub wsl: Option<u64>,
    pub apps: u64,
    pub compressed: u64,
    pub kernel: u64,
}

impl Share {
    pub fn virtual_(&self) -> u64 {
        self.vms.iter().map(|v| v.1).sum::<u64>() + self.wsl.unwrap_or(0)
    }
    /// Ce que Windows ne rattache à aucun logiciel : bibliothèques partagées, pilotes, cartes graphiques.
    pub fn rest(&self) -> u64 {
        self.used.saturating_sub(self.virtual_() + self.apps + self.compressed + self.kernel)
    }
}

pub struct Probe {
    pdh: Pdh,
    kernel: Vec<Option<PDH_HCOUNTER>>,
    dynamic: Option<PDH_HCOUNTER>,
    pages: Option<PDH_HCOUNTER>,
}
// SAFETY: une requête PDH s'utilise depuis n'importe quel fil, un seul à la fois ; Probe vit derrière un Mutex.
unsafe impl Send for Probe {}

/// WSL et les bacs à sable portent un numéro, les machines de l'utilisateur un nom.
fn is_guid(n: &str) -> bool {
    n.len() == 36 && n.bytes().enumerate().all(|(i, b)| if matches!(i, 8 | 13 | 18 | 23) { b == b'-' } else { b.is_ascii_hexdigit() })
}

impl Probe {
    pub fn new() -> Self {
        let pdh = Pdh::new();
        Self {
            kernel: [
                w!("\\Memory\\Pool Paged Resident Bytes"),
                w!("\\Memory\\Pool Nonpaged Bytes"),
                w!("\\Memory\\System Driver Resident Bytes"),
                w!("\\Memory\\System Cache Resident Bytes"),
                w!("\\Memory\\Modified Page List Bytes"),
            ]
            .map(|c| pdh.add(c))
            .to_vec(),
            dynamic: pdh.add(w!("\\Hyper-V Dynamic Memory VM(*)\\Physical Memory")),
            pages: pdh.add(w!("\\Hyper-V VM Vid Partition(*)\\Physical Pages Allocated")),
            pdh,
        }
    }

    pub fn read(&mut self) -> Share {
        self.pdh.collect();
        let mut vms: Vec<(String, u64)> = Vec::new();
        let named = |n: &str| !n.trim().is_empty() && n != "_Total" && !is_guid(n);
        self.pdh.each(self.dynamic, |n, v| {
            if named(n) && v > 0.0 {
                vms.push((n.to_owned(), v as u64 * (1 << 20)));
            }
        });
        // Une machine à mémoire fixe n'a pas toujours le compteur précédent.
        self.pdh.each(self.pages, |n, v| {
            if named(n) && v > 0.0 && !vms.iter().any(|x| x.0 == n) {
                vms.push((n.to_owned(), v as u64 * 4096));
            }
        });
        vms.sort_by_key(|v| std::cmp::Reverse(v.1));
        #[cfg(debug_assertions)]
        vms.retain(|v| crate::essai::visible(&v.0));

        let mut s = Share { vms, ..Default::default() };
        for p in sys::processes() {
            match p.name.to_ascii_lowercase().as_str() {
                "vmmemwsl" => s.wsl = Some(s.wsl.unwrap_or(0) + p.ram),
                // Déjà comptée sous le nom de la machine.
                "vmmem" if !s.vms.is_empty() => {}
                "memory compression" => s.compressed += p.ram,
                _ => s.apps += p.ram,
            }
        }
        s.kernel = self.kernel.clone().into_iter().map(|c| self.pdh.one(c) as u64).sum();
        let m = sys::memory();
        s.total = m.ullTotalPhys;
        s.used = m.ullTotalPhys - m.ullAvailPhys;
        s
    }
}

pub fn used() -> u64 {
    let m = sys::memory();
    m.ullTotalPhys - m.ullAvailPhys
}

// ---------------------------------------------------------------- machines virtuelles et WSL

/// Tâche confiée à l'instance administrateur.
#[derive(Serialize, Deserialize, Debug, PartialEq)]
enum Order {
    Vm(String, VmAct),
    Startup(String, String, bool),
}

#[derive(Clone, Copy, Serialize, Deserialize, Debug, PartialEq)]
pub enum VmAct {
    /// Éteindre ; vrai pour retirer aussi le démarrage automatique.
    Stop(bool),
    Start,
    /// Remettre le démarrage automatique.
    Auto,
}

fn elevated(o: &Order) -> Result<u32, String> {
    let j = serde_json::to_vec(o).map_err(|e| e.to_string())?;
    win::elevated(&format!("--memoire {}", j.iter().map(|b| format!("{b:02x}")).collect::<String>()))
}

fn decode(hex: &str) -> Option<Order> {
    let b: Option<Vec<u8>> = (0..hex.len() / 2).map(|i| u8::from_str_radix(hex.get(2 * i..2 * i + 2)?, 16).ok()).collect();
    serde_json::from_slice(&b?).ok()
}

/// Exécuté par l'instance administrateur.
pub fn run_elevated(hex: &str) -> i32 {
    match decode(hex) {
        Some(Order::Vm(name, act)) => vm_script(&name, act),
        Some(Order::Startup(list, name, on)) => {
            // Seulement une entrée qui existe vraiment pour toute la machine.
            let known = machine_entries().iter().any(|e| matches!(&e.src, Src::Approved { list: l, value, .. } if *l == list && *value == name));
            if known && approve(LOCAL_MACHINE, &list, &name, on).is_ok() { 0 } else { 1 }
        }
        None => 1,
    }
}

/// Le nom passe par l'environnement, jamais dans le texte du script. Les compteurs de Windows
/// remplacent quelques caractères : on compare aussi le nom sous cette forme.
const VM_SCRIPT: &str = r#"
try { Import-Module "$PSHOME\Modules\Hyper-V" -ErrorAction Stop } catch { exit 4 }
function Plain($n) { $n -replace '\(','[' -replace '\)',']' -replace '[#/\\]','_' }
try { $all = @(Get-VM -ErrorAction Stop) } catch { exit 5 }
$v = @($all | Where-Object { $_.Name -ceq $env:CONFIGMAM_VM })
if ($v.Count -eq 0) { $v = @($all | Where-Object { (Plain $_.Name) -ceq (Plain $env:CONFIGMAM_VM) }) }
if ($v.Count -ne 1) { exit 3 }
$v = $v[0]
try {
  switch ($env:CONFIGMAM_ACT) {
    'start' { Start-VM -VM $v -ErrorAction Stop }
    'auto'  { Set-VM -VM $v -AutomaticStartAction Start -ErrorAction Stop }
    'never' { Set-VM -VM $v -AutomaticStartAction Nothing -ErrorAction Stop }
  }
} catch { exit 5 }
# Hyper-V peut répondre avant d'avoir enregistré : on relit le réglage avant d'annoncer une réussite.
$want = @{ auto = 'Start'; never = 'Nothing' }[$env:CONFIGMAM_ACT]
if ($want) {
  for ($i = 0; $i -lt 20 -and "$((Get-VM -Id $v.Id).AutomaticStartAction)" -ne $want; $i++) { Start-Sleep -Milliseconds 500 }
  if ("$((Get-VM -Id $v.Id).AutomaticStartAction)" -ne $want) { exit 5 }
}
if ($env:CONFIGMAM_ACT -in 'stop','never') {
  try { Stop-VM -VM $v -Confirm:$false -ErrorAction Stop } catch { }
  $s = "$((Get-VM -Id $v.Id).State)"
  if ($s -ne 'Off') { exit 6 }
}
exit 0
"#;

/// Dossiers de Windows et System32 donnés par le système : une variable d'environnement peut être modifiée
/// par n'importe quel programme de l'utilisateur, et ne doit pas choisir ce qui tourne en administrateur.
fn system_dirs() -> Option<(String, String)> {
    use windows::Win32::System::SystemInformation::{GetSystemDirectoryW, GetSystemWindowsDirectoryW};
    let read = |f: &dyn Fn(&mut [u16]) -> u32| {
        let mut b = [0u16; 260];
        let n = f(&mut b) as usize;
        (n > 0 && n < b.len()).then(|| String::from_utf16_lossy(&b[..n]))
    };
    // SAFETY: les deux appels écrivent au plus la taille du tampon transmis.
    Some((read(&|b| unsafe { GetSystemWindowsDirectoryW(Some(b)) })?, read(&|b| unsafe { GetSystemDirectoryW(Some(b)) })?))
}

/// Le nom de ce PC, donné par le système lui aussi : sans lui, Hyper-V ne trouve aucune machine.
fn computer() -> Option<String> {
    use windows::Win32::System::SystemInformation::{ComputerNameNetBIOS, GetComputerNameExW};
    let (mut b, mut n) = ([0u16; 64], 64);
    // SAFETY: `n` annonce la taille du tampon, puis reçoit la longueur écrite.
    unsafe { GetComputerNameExW(ComputerNameNetBIOS, Some(windows::core::PWSTR(b.as_mut_ptr())), &mut n) }.ok()?;
    Some(String::from_utf16_lossy(&b[..n as usize]))
}

fn powershell(script: &str) -> Option<std::process::Command> {
    let (root, system) = system_dirs()?;
    let ps = format!("{system}\\WindowsPowerShell\\v1.0");
    let mut c = win::hidden(format!("{ps}\\powershell.exe"));
    // Environnement vide : rien ne se charge depuis les dossiers ou les réglages de l'utilisateur.
    c.args(["-NoProfile", "-NonInteractive", "-Command", script])
        .current_dir(&system)
        .env_clear()
        .env("SystemRoot", &root)
        .env("windir", &root)
        .env("COMPUTERNAME", computer()?)
        .env("PSModulePath", format!("{ps}\\Modules"));
    Some(c)
}

fn vm_script(name: &str, act: VmAct) -> i32 {
    let Some(mut c) = powershell(VM_SCRIPT) else { return 1 };
    c.env("CONFIGMAM_VM", name)
        .env("CONFIGMAM_ACT", match act {
            VmAct::Stop(false) => "stop",
            VmAct::Stop(true) => "never",
            VmAct::Start => "start",
            VmAct::Auto => "auto",
        })
        .status()
        .ok()
        .and_then(|s| s.code())
        .unwrap_or(1)
}

pub fn vm(name: &str, act: VmAct) -> Result<(), String> {
    let code = elevated(&Order::Vm(name.to_owned(), act)).map_err(|e| format!("Rien n'a changé. {e}"))?;
    let mut off = turned_off();
    let old = off.iter().position(|o| o.name == name).map(|i| off.remove(i));
    let never = old.as_ref().is_some_and(|o| o.never);
    match (act, code) {
        (VmAct::Stop(n), 0) => off.push(Off { name: name.to_owned(), never: n || never }),
        // Le réglage a changé mais la machine tourne encore.
        (VmAct::Stop(true), 6) => off.push(Off { name: name.to_owned(), never: true }),
        (VmAct::Auto, 0) => off.push(Off { name: name.to_owned(), never: false }),
        // Supprimée ou renommée depuis.
        (_, 3) => {}
        _ => off.extend(old),
    }
    remember(&off);
    match (act, code) {
        (_, 0) => Ok(()),
        (_, 3) => Err("Windows ne trouve plus cette machine virtuelle.".into()),
        (_, 4) => Err("Les outils Hyper-V de Windows ne sont pas installés sur ce PC.".into()),
        (VmAct::Stop(n), 6) => Err(format!(
            "Elle ne s'est pas éteinte, et configmam ne la force pas pour ne rien abîmer. Éteins-la depuis son propre système.{}",
            if n { "\n\nElle ne démarrera plus avec Windows." } else { "" }
        )),
        _ => Err("Windows a refusé cette opération.".into()),
    }
}

/// Machine éteinte depuis configmam : Windows ne donne la liste complète qu'aux administrateurs.
#[derive(Clone, Debug, PartialEq)]
pub struct Off {
    pub name: String,
    /// configmam lui a retiré le démarrage automatique.
    pub never: bool,
}

const SETTINGS: &str = "Software\\configmam";

pub fn turned_off() -> Vec<Off> {
    let v = CURRENT_USER.open(SETTINGS).and_then(|k| k.get_multi_string("machines")).unwrap_or_default();
    v.iter().filter_map(|l| l.split_once('|')).map(|(f, n)| Off { name: n.to_owned(), never: f == "n" }).collect()
}

fn remember(v: &[Off]) {
    let Ok(k) = CURRENT_USER.create(SETTINGS) else { return };
    let l: Vec<String> = v.iter().map(|o| format!("{}|{}", if o.never { "n" } else { "" }, o.name)).collect();
    let _ = if l.is_empty() { k.remove_value("machines") } else { k.set_multi_string("machines", &l.iter().map(String::as_str).collect::<Vec<_>>()) };
}

pub fn stop_wsl() -> Result<(), String> {
    let (_, system) = system_dirs().ok_or("Dossier de Windows introuvable.")?;
    let s = win::hidden(format!("{system}\\wsl.exe")).arg("--shutdown").status().map_err(|e| e.to_string())?;
    if s.success() { Ok(()) } else { Err("WSL n'a pas répondu à la demande d'arrêt.".into()) }
}

// ---------------------------------------------------------------- démarrage de Windows

#[derive(Clone, Debug, PartialEq)]
enum Src {
    /// Registre ou dossier Démarrage : l'interrupteur est celui du Gestionnaire des tâches.
    Approved { machine: bool, list: String, value: String },
    /// Application du Microsoft Store.
    Store { family: String, task: String },
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub on: bool,
    /// Vrai si l'entrée vaut pour tous les comptes du PC : Windows demande une autorisation.
    pub admin: bool,
    /// Protège le PC, ou imposé par une règle de l'entreprise.
    pub locked: bool,
    pub exe: Option<Arc<PathBuf>>,
    src: Src,
}

impl Entry {
    pub fn key(&self) -> String {
        format!("{:?}", self.src)
    }
    /// Mémoire occupée en ce moment par ce logiciel et les programmes de son dossier.
    pub fn ram(&self, apps: &[App]) -> u64 {
        let dir = match &self.src {
            Src::Store { .. } => None,
            _ => self.exe.as_deref().and_then(|e| procs::own_dir(e)),
        };
        apps.iter()
            .filter(|a| {
                let Some(p) = a.path.as_deref() else { return false };
                match (&self.src, &dir, &self.exe) {
                    (Src::Store { family, .. }, ..) => in_package(p, family),
                    (_, Some(d), _) => procs::within(p, d),
                    (_, None, Some(e)) => p.as_os_str().eq_ignore_ascii_case(e.as_os_str()),
                    _ => false,
                }
            })
            .map(|a| a.ram)
            .sum()
    }
}

/// « OpenAI.Codex_2p2n » possède « ...\WindowsApps\OpenAI.Codex_26.1.0_x64__2p2n\app\x.exe ».
fn in_package(p: &Path, family: &str) -> bool {
    let Some((name, id)) = family.to_lowercase().rsplit_once('_').map(|(a, b)| (format!("{a}_"), format!("__{b}"))) else { return false };
    p.components().any(|c| {
        let c = c.as_os_str().to_string_lossy().to_lowercase();
        c.starts_with(&name) && c.ends_with(&id)
    })
}

const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN32: &str = r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Run";
const STORE: &str = r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\SystemAppData";

/// Premier octet impair : désactivé. Sans valeur, Windows lance le logiciel.
fn allowed(b: Option<&[u8]>) -> bool {
    b.and_then(|b| b.first()).is_none_or(|x| x & 1 == 0)
}

fn is_approved(root: &Key, list: &str, value: &str) -> bool {
    let v = root.open(format!("{APPROVED}\\{list}")).and_then(|k| k.get_value(value));
    allowed(v.as_deref().ok())
}

fn filetime() -> u64 {
    let d = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    (d.as_nanos() / 100) as u64 + 116_444_736_000_000_000
}

fn approve(root: &Key, list: &str, value: &str, on: bool) -> windows::core::Result<()> {
    let mut b = [0u8; 12];
    b[0] = if on { 2 } else { 3 };
    if !on {
        b[4..].copy_from_slice(&filetime().to_le_bytes());
    }
    root.create(format!("{APPROVED}\\{list}"))?.set_bytes(value, Type::Bytes, &b)
}

/// Programmes qui en lancent un autre : leur nom n'apprend rien.
fn is_host(exe: &Path) -> bool {
    let n = exe.file_stem().unwrap_or_default().to_string_lossy().to_lowercase();
    ["wscript", "cscript", "cmd", "powershell", "pwsh", "rundll32", "conhost", "mshta", "explorer"].contains(&n.as_str())
}

fn entry(machine: bool, list: &str, value: &str, fallback: &str, exe: Option<PathBuf>) -> Entry {
    let exe = exe.filter(|e| e.is_file() && !is_host(e));
    let security = value.eq_ignore_ascii_case("SecurityHealth");
    let name = if security { "Sécurité Windows".into() } else { exe.as_deref().and_then(sys::description).unwrap_or_else(|| fallback.to_owned()) };
    let root = if machine { LOCAL_MACHINE } else { CURRENT_USER };
    Entry {
        name,
        on: is_approved(root, list, value),
        admin: machine,
        locked: security,
        exe: exe.map(Arc::new),
        src: Src::Approved { machine, list: list.into(), value: value.into() },
    }
}

fn from_run(machine: bool, key: &str, list: &str, out: &mut Vec<Entry>) {
    let root = if machine { LOCAL_MACHINE } else { CURRENT_USER };
    let Ok(k) = root.open(key) else { return };
    let Ok(values) = k.values() else { return };
    for (name, _) in values {
        let Ok(command) = k.get_string(&name) else { continue };
        if name.is_empty() || command.trim().is_empty() {
            continue;
        }
        let exe = PathBuf::from(installed::split_command(&command).0);
        out.push(entry(machine, list, &name, &name, Some(exe)));
    }
}

/// Programme visé par un raccourci.
fn target(link: &Path) -> Option<PathBuf> {
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, IPersistFile, STGM_READ};
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    use windows::core::Interface;
    // SAFETY: appels COM classiques ; le tampon est dimensionné et terminé par zéro.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        l.cast::<IPersistFile>().ok()?.Load(&HSTRING::from(link), STGM_READ).ok()?;
        let mut b = [0u16; 1024];
        l.GetPath(&mut b, std::ptr::null_mut(), 0).ok()?;
        let s = String::from_utf16_lossy(&b[..b.iter().position(|c| *c == 0)?]);
        (!s.is_empty()).then(|| PathBuf::from(s))
    }
}

fn from_folder(machine: bool, out: &mut Vec<Entry>) {
    let Ok(base) = std::env::var(if machine { "ProgramData" } else { "APPDATA" }) else { return };
    let dir = Path::new(&base).join(r"Microsoft\Windows\Start Menu\Programs\Startup");
    for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = f.path();
        let file = f.file_name().to_string_lossy().into_owned();
        if !p.is_file() || file.eq_ignore_ascii_case("desktop.ini") {
            continue;
        }
        let stem = p.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let link = p.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk"));
        let exe = if link { target(&p) } else { Some(p.clone()).filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"))) };
        let mut e = entry(machine, "StartupFolder", &file, &stem, exe);
        if link {
            // Le raccourci porte le nom choisi par le logiciel.
            e.name = stem;
        }
        out.push(e);
    }
}

fn machine_entries() -> Vec<Entry> {
    let mut v = Vec::new();
    from_run(true, RUN, "Run", &mut v);
    from_run(true, RUN32, "Run32", &mut v);
    from_folder(true, &mut v);
    v
}

/// Programme annoncé par l'application du Store pour son lancement au démarrage.
fn startup_exe(manifest: &str) -> Option<&str> {
    let i = manifest.find("\"windows.startupTask\"")?;
    let tag = &manifest[manifest[..i].rfind('<')?..];
    let tag = &tag[..tag.find('>')?];
    tag.split("Executable=\"").nth(1)?.split('"').next()
}

fn from_store(out: &mut Vec<Entry>) {
    let (Ok(root), Ok(m)) = (CURRENT_USER.open(STORE), PackageManager::new()) else { return };
    for family in root.keys().into_iter().flatten() {
        let Ok(k) = root.open(&family) else { continue };
        for task in k.keys().into_iter().flatten() {
            let Ok(state) = k.open(&task).and_then(|t| t.get_u32("State")) else { continue };
            let Some(p) = m
                .FindPackagesByUserSecurityIdPackageFamilyName(&HSTRING::new(), &HSTRING::from(&family))
                .ok()
                .and_then(|v| v.into_iter().next())
            else {
                continue;
            };
            let name = p.DisplayName().map(|s| s.to_string()).unwrap_or_default();
            if name.is_empty() || name.starts_with("ms-resource") {
                continue;
            }
            let exe = p.InstalledPath().ok().map(|d| PathBuf::from(d.to_string())).and_then(|d| {
                let m = std::fs::read_to_string(d.join("AppxManifest.xml")).ok()?;
                Some(d.join(startup_exe(&m)?.replace('/', "\\")))
            });
            out.push(Entry {
                name,
                // 0 et 1 : désactivé, 2 : activé, 3 et 4 : décidé par une règle.
                on: matches!(state, 2 | 4),
                admin: false,
                locked: state > 2,
                exe: exe.filter(|e| e.is_file()).map(Arc::new),
                src: Src::Store { family: family.clone(), task },
            });
        }
    }
}

/// Tout ce qui se lance avec Windows, activé d'abord.
pub fn startup() -> Vec<Entry> {
    let mut v = machine_entries();
    from_run(false, RUN, "Run", &mut v);
    from_folder(false, &mut v);
    from_store(&mut v);
    #[cfg(debug_assertions)]
    v.retain(|e| crate::essai::visible(&e.name));
    v.sort_by(|a, b| b.on.cmp(&a.on).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    v
}

fn state(e: &Entry) -> bool {
    match &e.src {
        Src::Approved { machine, list, value } => is_approved(if *machine { LOCAL_MACHINE } else { CURRENT_USER }, list, value),
        Src::Store { family, task } => {
            CURRENT_USER.open(format!("{STORE}\\{family}\\{task}")).and_then(|k| k.get_u32("State")).is_ok_and(|s| matches!(s, 2 | 4))
        }
    }
}

/// Active ou désactive, puis relit le réglage de Windows.
pub fn set_startup(e: &Entry, on: bool) -> Result<(), String> {
    if e.locked {
        return Err("Ce réglage est protégé.".into());
    }
    let done = match &e.src {
        Src::Approved { machine: false, list, value } => approve(CURRENT_USER, list, value, on).map_err(|e| e.message()),
        Src::Approved { list, value, .. } => elevated(&Order::Startup(list.clone(), value.clone(), on)).map(|_| ()),
        Src::Store { family, task } => CURRENT_USER
            .options()
            .read()
            .write()
            .open(format!("{STORE}\\{family}\\{task}"))
            .and_then(|k| k.set_u32("State", if on { 2 } else { 1 }))
            .map_err(|e| e.message()),
    };
    done.map_err(|m| format!("Rien n'a changé. {m}"))?;
    if state(e) == on { Ok(()) } else { Err("Windows n'a pas gardé ce réglage.".into()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_states() {
        assert!(is_guid("5027E494-BF0F-43B6-95BE-DC452FBB22BB") && !is_guid("Debian") && !is_guid(""));
        assert!(allowed(None) && allowed(Some(&[2, 0])) && allowed(Some(&[6, 0])) && !allowed(Some(&[3, 0])));
        let p = Path::new(r"C:\Program Files\WindowsApps\OpenAI.Codex_26.1.0_x64__2p2nqs\app\ChatGPT.exe");
        assert!(in_package(p, "OpenAI.Codex_2p2nqs") && !in_package(p, "OpenAI.Cod_2p2nqs") && !in_package(p, "OpenAI.Codex_other"));
        let m = r#"<a Executable="no.exe"/><uap5:Extension Category="windows.startupTask" Executable="app/ChatGPT.exe" EntryPoint="x"><b/>"#;
        assert_eq!(startup_exe(m), Some("app/ChatGPT.exe"));
        assert_eq!(startup_exe(r#"<x Category="windows.startupTask"><y Executable="z.exe"/>"#), None);
    }

    #[test]
    fn orders_survive_the_command_line() {
        let o = Order::Vm("Été \"2\" & $(x)".into(), VmAct::Stop(true));
        let hex: String = serde_json::to_vec(&o).unwrap().iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(decode(&hex), Some(o));
        assert_eq!((decode("zz"), decode("é")), (None, None));
        // une entrée inconnue est refusée avant toute écriture
        let o = Order::Startup("Run".into(), "configmam-inconnu".into(), false);
        let hex: String = serde_json::to_vec(&o).unwrap().iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(run_elevated(&hex), 1);
    }

    /// Les outils Hyper-V se chargent sans rien reprendre de l'environnement de l'utilisateur.
    #[test]
    fn clean_shell_still_works() {
        let (root, system) = system_dirs().unwrap();
        assert!(Path::new(&system).starts_with(&root) && Path::new(&system).join("wsl.exe").parent().unwrap().is_dir());
        let o = powershell("if ($env:USERPROFILE -or $env:Path -like '*Users*') { 'fuite' }; if (-not $env:COMPUTERNAME) { 'sans nom' }; if (Test-Path \"$PSHOME\\Modules\\Hyper-V\") { Import-Module \"$PSHOME\\Modules\\Hyper-V\" -ErrorAction Stop; (Get-Command Stop-VM).Source } else { 'Hyper-V' }")
            .unwrap()
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), "Hyper-V", "{}", String::from_utf8_lossy(&o.stderr));
    }

    #[test]
    fn parts_never_exceed_the_total() {
        let mut p = Probe::new();
        let t = std::time::Instant::now();
        let s = p.read();
        println!("{s:?}\nreste {} Mo, lu en {:?}", s.rest() >> 20, t.elapsed());
        assert!(s.apps > 0 && s.kernel > 50 << 20 && s.used < s.total);
        assert!(s.virtual_() + s.apps + s.compressed + s.kernel <= s.used + (512 << 20));
    }

    /// Inscrit un faux logiciel au démarrage, le désactive, le réactive, puis efface tout.
    #[test]
    fn switches_a_fake_entry() {
        const V: &str = "configmam-essai-memoire";
        let run = CURRENT_USER.create(RUN).unwrap();
        run.set_string(V, r"C:\Windows\System32\cmd.exe /c rem").unwrap();
        let find = || startup().into_iter().find(|e| e.name == V).expect("entrée absente");
        let e = find();
        let r = (e.on, set_startup(&e, false), find().on, set_startup(&e, true), find().on);
        let _ = run.remove_value(V);
        let _ = CURRENT_USER.create(format!("{APPROVED}\\Run")).unwrap().remove_value(V);
        assert_eq!(r, (true, Ok(()), false, Ok(()), true));
        for e in startup() {
            println!("{} {:?} admin={} {:?}", if e.on { "oui" } else { "non" }, e.name, e.admin, e.exe);
        }
    }
}
