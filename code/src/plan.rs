//! Tâches planifiées : une demande lancée à l'heure dite par le système, fenêtre fermée.

use crate::conf;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::SystemTime;

#[derive(Clone, Debug, PartialEq)]
pub enum When {
    /// Toutes les tant de minutes.
    Every(u32),
    /// Certains jours (lundi : bit 0), à une heure.
    Days(u8, u32, u32),
    Once([u32; 5]),
}
const NAMES: [[&str; 3]; 7] = [["lun", "lundi", "mon"], ["mar", "mardi", "tue"], ["mer", "mercredi", "wed"], ["jeu", "jeudi", "thu"], ["ven", "vendredi", "fri"], ["sam", "samedi", "sat"], ["dim", "dimanche", "sun"]];
fn day(t: &str) -> Option<usize> {
    NAMES.iter().position(|n| n.contains(&t))
}
fn days(t: &str) -> Option<u8> {
    match t {
        "jour" | "jours" | "day" | "daily" => return Some(127),
        "semaine" | "weekdays" => return Some(31),
        _ => {}
    }
    t.split(',').try_fold(0u8, |m, p| {
        let (a, b) = p.split_once('-').unwrap_or((p, p));
        let (a, b) = (day(a)?, day(b)?);
        let mut m = m;
        let mut i = a;
        loop {
            m |= 1 << i;
            if i == b {
                break Some(m);
            }
            i = (i + 1) % 7;
        }
    })
}
fn clock(t: &str) -> Option<(u32, u32)> {
    let (h, m) = t.split_once(':')?;
    let (h, m) = (h.parse().ok()?, (m.len() == 2).then(|| m.parse().ok())??);
    (h < 24 && m < 60).then_some((h, m))
}
fn date(t: &str) -> Option<[u32; 3]> {
    let mut p = t.split('-').map(|x| x.parse::<u32>().ok());
    let d = [p.next()??, p.next()??, p.next()??];
    let long = [31, if d[0].is_multiple_of(4) && (!d[0].is_multiple_of(100) || d[0].is_multiple_of(400)) { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    (p.next().is_none() && (2024..2200).contains(&d[0]) && (1..=12).contains(&d[1]) && d[2] >= 1 && d[2] <= long[d[1] as usize - 1]).then_some(d)
}
/// « 30m … », « 9:00 … », « lun-ven 9:00 … », « 2027-01-15 9:00 … » : quand, et la suite.
pub fn when(t: &str) -> Option<(When, &str)> {
    let cut = |t: &str| t.split_once(char::is_whitespace).map_or((t.len(), t.len()), |(a, b)| (a.len(), t.len() - b.trim_start().len()));
    let t = t.trim();
    let (a, b) = cut(t);
    let (one, rest) = (t[..a].to_lowercase(), &t[b..]);
    if let Some((h, m)) = clock(&one) {
        return Some((When::Days(127, h, m), rest));
    }
    if let Some((n, u)) = one.char_indices().last().and_then(|(i, c)| Some((one[..i].parse::<u32>().ok()?, c))) {
        let n = n.checked_mul(match u { 'm' => 1, 'h' => 60, 'j' | 'd' => 1440, _ => return None })?;
        return (5..=44_640).contains(&n).then_some((When::Every(n), rest));
    }
    let (a, b) = cut(rest);
    let (h, m) = clock(&rest[..a])?;
    let rest = &rest[b..];
    if let Some([y, o, d]) = date(&one) {
        return Some((When::Once([y, o, d, h, m]), rest));
    }
    Some((When::Days(days(&one)?, h, m), rest))
}
impl When {
    pub fn say(&self) -> String {
        match self {
            When::Every(n) if n % 1440 == 0 => format!("tous les {} jours", n / 1440).replace("tous les 1 jours", "tous les jours"),
            When::Every(n) if n % 60 == 0 => format!("toutes les {} h", n / 60).replace("toutes les 1 h", "toutes les heures"),
            When::Every(n) => format!("toutes les {n} min"),
            When::Days(127, h, m) => format!("chaque jour à {h}:{m:02}"),
            When::Days(d, h, m) => format!("{} à {h}:{m:02}", (0..7).filter(|i| d >> i & 1 == 1).map(|i| NAMES[i][1]).collect::<Vec<_>>().join(", ")),
            When::Once([y, o, d, h, m]) => format!("le {d:02}/{o:02}/{y} à {h}:{m:02}"),
        }
    }
}

/// Date civile d'un nombre de jours depuis 1970.
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, (doy - (153 * mp + 2) / 5 + 1) as u32)
}
pub fn iso(t: SystemTime) -> String {
    let s = t.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (y, m, d) = civil((s / 86_400) as i64);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", s / 3600 % 24, s / 60 % 60, s % 60)
}
/// L'heure d'ici : année, mois, jour, heure, minute.
#[cfg(windows)]
pub fn now() -> [u32; 5] {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetLocalTime(t: *mut [u16; 8]);
    }
    let mut t = [0u16; 8];
    // SAFETY: SYSTEMTIME fait huit mots de 16 bits.
    unsafe { GetLocalTime(&mut t) };
    [t[0], t[1], t[3], t[4], t[5]].map(u32::from)
}
#[cfg(not(windows))]
pub fn now() -> [u32; 5] {
    // SAFETY: structures nulles valides, remplies par le système.
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        [tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min].map(|x| x as u32)
    }
}

fn file() -> PathBuf {
    conf::dir().join("taches.json")
}
pub fn list() -> Vec<Value> {
    conf::read_json(&file()).and_then(|v| v["tasks"].as_array().cloned()).unwrap_or_default()
}
/// Une tâche peut finir pendant qu'une autre s'ajoute : une écriture à la fois.
fn change<T>(f: impl FnOnce(&mut Vec<Value>) -> T) -> Result<T, String> {
    let _one = conf::alone();
    if file().is_file() && conf::read_json(&file()).is_none() {
        return Err(format!("{} est illisible : corrige-le d'abord.", file().display()));
    }
    let mut l = list();
    let r = f(&mut l);
    conf::write(&file(), serde_json::to_string_pretty(&json!({"tasks": l})).unwrap_or_default().as_bytes()).map_err(|e| e.to_string())?;
    Ok(r)
}
fn xml(t: &str) -> String {
    t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}
/// Le programme et ses arguments, tels que le système les lancera.
fn line(id: &str) -> Vec<String> {
    let me = std::env::current_exe().unwrap_or_default();
    let exe = me.with_file_name(if cfg!(windows) { "cscode.exe" } else { "cscode" });
    let mut v = vec![if exe.is_file() { exe } else { me }.display().to_string(), "schedule".into(), "run".into(), id.into()];
    if let Some(d) = std::env::var_os("CSCODE_DOSSIER") {
        v.extend(["--dossier".into(), d.to_string_lossy().into_owned()]);
    }
    v
}
/// La tâche telle que la lit le planificateur de Windows.
fn windows(w: &When, args: &[String], [y, o, d, h, m]: [u32; 5], user: &str) -> String {
    let at = |h: u32, m: u32| format!("<StartBoundary>{y:04}-{o:02}-{d:02}T{h:02}:{m:02}:00</StartBoundary><Enabled>true</Enabled>");
    let trigger = match w {
        When::Every(n) => format!("<TimeTrigger><Repetition><Interval>PT{n}M</Interval><StopAtDurationEnd>false</StopAtDurationEnd></Repetition>{}</TimeTrigger>", at(h, m)),
        When::Days(127, h, m) => format!("<CalendarTrigger>{}<ScheduleByDay><DaysInterval>1</DaysInterval></ScheduleByDay></CalendarTrigger>", at(*h, *m)),
        When::Days(l, h, m) => {
            const D: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
            let l: String = (0..7).filter(|i| l >> i & 1 == 1).map(|i| format!("<{} />", D[i])).collect();
            format!("<CalendarTrigger>{}<ScheduleByWeek><DaysOfWeek>{l}</DaysOfWeek><WeeksInterval>1</WeeksInterval></ScheduleByWeek></CalendarTrigger>", at(*h, *m))
        }
        When::Once([y, o, d, h, m]) => format!("<TimeTrigger><StartBoundary>{y:04}-{o:02}-{d:02}T{h:02}:{m:02}:00</StartBoundary><Enabled>true</Enabled></TimeTrigger>"),
    };
    // Sans fenêtre noire à l'écran.
    let host = format!("{}\\System32\\conhost.exe", std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into()));
    let l = args.iter().map(|a| if a.contains(' ') { format!("\"{a}\"") } else { a.clone() }).collect::<Vec<_>>().join(" ");
    format!("<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n<Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\"><RegistrationInfo><Description>CStudio Code</Description></RegistrationInfo><Triggers>{trigger}</Triggers><Principals><Principal id=\"Author\"><UserId>{}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal></Principals><Settings><MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy><DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries><StopIfGoingOnBatteries>false</StopIfGoingOnBatteries><StartWhenAvailable>true</StartWhenAvailable><ExecutionTimeLimit>PT4H</ExecutionTimeLimit></Settings><Actions Context=\"Author\"><Exec><Command>{}</Command><Arguments>{}</Arguments></Exec></Actions></Task>", xml(user), xml(&host), xml(&format!("--headless {l}")))
}
/// La même pour macOS.
fn mac(label: &str, w: &When, args: &[String]) -> String {
    let at = |k: &[(&str, u32)]| format!("<dict>{}</dict>", k.iter().map(|(k, v)| format!("<key>{k}</key><integer>{v}</integer>")).collect::<String>());
    let t = match w {
        When::Every(n) => format!("<key>StartInterval</key><integer>{}</integer>", n * 60),
        When::Days(127, h, m) => format!("<key>StartCalendarInterval</key>{}", at(&[("Hour", *h), ("Minute", *m)])),
        When::Days(l, h, m) => format!("<key>StartCalendarInterval</key><array>{}</array>", (0..7).filter(|i| l >> i & 1 == 1).map(|i| at(&[("Weekday", (i + 1) % 7), ("Hour", *h), ("Minute", *m)])).collect::<String>()),
        When::Once([_, o, d, h, m]) => format!("<key>StartCalendarInterval</key>{}", at(&[("Month", *o), ("Day", *d), ("Hour", *h), ("Minute", *m)])),
    };
    format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict><key>Label</key><string>{label}</string><key>ProgramArguments</key><array>{}</array>{t}</dict></plist>\n", args.iter().map(|a| format!("<string>{}</string>", xml(a))).collect::<String>())
}
fn run_quiet(p: &str, a: &[&str]) -> Result<(), String> {
    let mut c = Command::new(p);
    c.args(a).stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    let r = c.output().map_err(|e| format!("{p} : {e}"))?;
    if r.status.success() { Ok(()) } else { Err(format!("Le système a refusé la tâche : {}", String::from_utf8_lossy(&r.stderr).trim())) }
}
fn plist(id: &str) -> (String, PathBuf) {
    let l = format!("com.iconedor.cstudio.tache.{id}");
    let f = conf::home().join("Library/LaunchAgents").join(format!("{l}.plist"));
    (l, f)
}
#[cfg(unix)]
fn space() -> String {
    // SAFETY: sans argument, ne peut pas échouer.
    format!("gui/{}", unsafe { libc::getuid() })
}
#[cfg(not(unix))]
fn space() -> String {
    String::new()
}
fn put(id: &str, w: &When) -> Result<(), String> {
    if cfg!(windows) {
        let user = [std::env::var("USERDOMAIN").unwrap_or_default(), std::env::var("USERNAME").unwrap_or_default()].join("\\");
        let t = windows(w, &line(id), now(), user.trim_start_matches('\\'));
        let f = std::env::temp_dir().join(format!("cscode-tache-{id}.xml"));
        let b: Vec<u8> = [0xFF, 0xFE].into_iter().chain(t.encode_utf16().flat_map(u16::to_le_bytes)).collect();
        std::fs::write(&f, b).map_err(|e| e.to_string())?;
        let r = run_quiet("schtasks", &["/Create", "/F", "/TN", &format!("CStudio Code\\{id}"), "/XML", &f.to_string_lossy()]);
        let _ = std::fs::remove_file(&f);
        r
    } else if cfg!(target_os = "macos") {
        let (l, f) = plist(id);
        conf::write(&f, mac(&l, w, &line(id)).as_bytes()).map_err(|e| e.to_string())?;
        run_quiet("launchctl", &["bootstrap", &space(), &f.to_string_lossy()]).inspect_err(|_| drop(std::fs::remove_file(&f)))
    } else {
        Err("Les tâches planifiées marchent sous Windows et macOS.".into())
    }
}
fn take(id: &str) -> Result<(), String> {
    if cfg!(windows) {
        run_quiet("schtasks", &["/Delete", "/F", "/TN", &format!("CStudio Code\\{id}")])
    } else {
        let (l, f) = plist(id);
        let _ = std::fs::remove_file(&f);
        run_quiet("launchctl", &["bootout", &format!("{}/{l}", space())])
    }
}

/// Ce qu'une tâche aura le droit de faire : personne ne sera là pour donner son accord.
#[derive(Default)]
pub struct Rights {
    pub mode: String,
    pub allow: Vec<String>,
    pub model: String,
}
pub fn add(w: &When, ask: &str, cwd: &std::path::Path, r: Rights) -> Result<String, String> {
    if ask.trim().is_empty() {
        return Err("Que faut-il faire ? Exemple : 9:00 relis les changements d'hier".into());
    }
    if let When::Once(t) = w
        && *t <= now()
    {
        return Err("Cette date est passée.".into());
    }
    let id = format!("{:x}", SystemTime::UNIX_EPOCH.elapsed().map_or(0, |d| d.as_millis() as u64));
    let mut env = serde_json::Map::new();
    for k in ["CSTUDIO_DOSSIER", "CONFIGMAM", "CSCODE_URL"] {
        if let Ok(v) = std::env::var(k) {
            env.insert(k.into(), v.into());
        }
    }
    put(&id, w)?;
    let t = json!({"id": id, "ask": ask.trim(), "when": w.say(), "once": matches!(w, When::Once(_)), "cwd": cwd, "mode": r.mode, "allow": r.allow, "model": r.model, "env": env});
    change(|l| l.push(t)).inspect_err(|_| drop(take(&id)))?;
    Ok(id)
}
pub fn remove(id: &str) -> Result<(), String> {
    if !list().iter().any(|t| t["id"] == id) {
        return Err(format!("Aucune tâche {id}."));
    }
    // Déjà retirée du système à la main : l'oublier quand même.
    let _ = take(id);
    change(|l| l.retain(|t| t["id"] != id))
}
/// Lancée par le système. La discussion reste dans l'historique du dossier.
pub fn run(id: &str) -> Result<(), String> {
    let Some(t) = list().into_iter().find(|t| t["id"] == id) else {
        let _ = take(id);
        return Err(format!("Aucune tâche {id}."));
    };
    let s = |k: &str| t[k].as_str().unwrap_or("");
    let mut c = Command::new(std::env::current_exe().map_err(|e| e.to_string())?);
    let name = crate::style::clip(s("ask").lines().next().unwrap_or(""), 50);
    c.args(["-p", "--output-format", "json", "--name", &name]);
    if !s("mode").is_empty() {
        c.args(["--permission-mode", s("mode")]);
    }
    if !s("model").is_empty() {
        c.args(["--model", s("model")]);
    }
    for a in t["allow"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        c.args(["--allowedTools", a]);
    }
    c.arg("--").arg(s("ask")).current_dir(s("cwd")).stdin(Stdio::null());
    c.envs(t["env"].as_object().into_iter().flatten().filter_map(|(k, v)| Some((k, v.as_str()?))));
    let last = match c.output() {
        Ok(r) => match String::from_utf8_lossy(&r.stdout).lines().rev().find_map(|l| serde_json::from_str::<Value>(l).ok().filter(|v| v["type"] == "result")) {
            Some(v) => json!({"ok": v["is_error"] != true, "text": v["result"], "session": v["session_id"], "refused": v["permission_denials"].as_array().map_or(0, Vec::len)}),
            None => json!({"ok": false, "text": String::from_utf8_lossy(&r.stderr).trim()}),
        },
        Err(e) => json!({"ok": false, "text": format!("{} : {e}", s("cwd"))}),
    };
    let ok = last["ok"] == true;
    let [y, o, d, h, m] = now();
    change(|l| {
        if let Some(x) = l.iter_mut().find(|x| x["id"] == id) {
            x["last"] = last;
            x["last"]["at"] = format!("{d:02}/{o:02}/{y} {h}:{m:02}").into();
            x["news"] = true.into();
        }
    })?;
    if t["once"] == true {
        let _ = take(id);
    }
    if ok { Ok(()) } else { Err("La tâche a échoué : cscode schedule list".into()) }
}
/// Les tâches d'ici, en clair.
pub fn table() -> String {
    let l = list();
    if l.is_empty() {
        return "Aucune tâche planifiée.".into();
    }
    l.iter().map(|t| {
        let s = |k: &str| t[k].as_str().unwrap_or("");
        let last = &t["last"];
        let end = match last["at"].as_str() {
            Some(at) => format!("\n  dernière fois : {at}, {}{}", if last["ok"] == true { "réussie" } else { "échouée" }, last["text"].as_str().and_then(|x| x.lines().find(|l| !l.trim().is_empty())).map_or(String::new(), |x| format!(" · {}", crate::style::clip(&crate::style::clean(x), 100)))),
            None => String::new(),
        };
        format!("{}  {} · {}\n  {}{}{end}", s("id"), s("when"), crate::style::clean(s("ask")), s("cwd"), if t["once"] == true && !last.is_null() { " · terminée" } else { "" })
    }).collect::<Vec<_>>().join("\n")
}
/// Ce qui s'est terminé depuis la dernière ouverture : dit une fois.
pub fn news(cwd: &std::path::Path) -> Vec<String> {
    let mine = |t: &Value| t["news"] == true && t["cwd"].as_str().is_some_and(|c| std::path::Path::new(c) == cwd);
    let l: Vec<Value> = list().into_iter().filter(mine).collect();
    if l.is_empty() {
        return vec![];
    }
    let _ = change(|l| l.iter_mut().filter(|t| mine(t)).for_each(|t| t["news"] = false.into()));
    l.iter().map(|t| {
        let (last, n) = (&t["last"], t["last"]["refused"].as_u64().unwrap_or(0));
        format!("Tâche planifiée {} le {} : {}{}. /resume pour la relire", if last["ok"] == true { "faite" } else { "échouée" }, last["at"].as_str().unwrap_or(""), crate::style::clip(&crate::style::clean(t["ask"].as_str().unwrap_or("")), 80), if n > 0 { format!(" ({n} {}, faute d'accord)", if n > 1 { "actions refusées" } else { "action refusée" }) } else { String::new() })
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        let w = |t| when(t).map(|(w, r)| (w, r.to_owned()));
        assert_eq!(w("30m vérifie les tests"), Some((When::Every(30), "vérifie les tests".into())));
        assert_eq!(w("2h x"), Some((When::Every(120), "x".into())));
        assert_eq!(w("9:05  relis tout"), Some((When::Days(127, 9, 5), "relis tout".into())));
        assert_eq!(w("lun-ven 9:00 x").unwrap().0, When::Days(31, 9, 0));
        assert_eq!(w("sam-lun 9:00 x").unwrap().0, When::Days(0b110_0001, 9, 0));
        assert_eq!(w("lun,mer 18:30 x").unwrap().0, When::Days(5, 18, 30));
        assert_eq!(w("2027-02-28 8:00 x").unwrap().0, When::Once([2027, 2, 28, 8, 0]));
        for t in ["2027-02-29 8:00 x", "1m x", "25:00 x", "9:5 x", "demain 9:00 x", "", "x", "é 9:00 x", "30é x"] {
            assert_eq!(w(t), None, "{t}");
        }
        assert_eq!(When::Days(5, 9, 0).say(), "lundi, mercredi à 9:00");
        assert_eq!(iso(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_798_588_800)), "2026-12-30T00:00:00Z");
    }
    #[test]
    fn system_files() {
        let a = ["C:\\un dossier\\cscode.exe".to_owned(), "schedule".into(), "run".into(), "1".into()];
        let x = windows(&When::Days(5, 9, 0), &a, [2026, 12, 30, 7, 5], "PC\\A&B");
        assert!(x.contains("<UserId>PC\\A&amp;B</UserId>") && x.contains("2026-12-30T09:00:00") && x.contains("<Monday /><Wednesday />") && x.contains("--headless &quot;C:\\un dossier\\cscode.exe&quot; schedule run 1"));
        let m = mac("l", &When::Days(64, 9, 0), &a);
        assert!(m.contains("<key>Weekday</key><integer>0</integer>") && m.contains("<string>schedule</string>"));
    }
}
