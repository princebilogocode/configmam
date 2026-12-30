//! Dicter une demande. Le micro et la transcription sont ceux de configmam, lancé à côté : tout reste sur le PC.

use serde_json::Value;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;

#[derive(Clone, PartialEq, Debug)]
pub enum Heard {
    /// Le micro est ouvert.
    Open,
    /// Une phrase est finie, elle se transcrit.
    Writing,
    /// Volume, de 0 à 1.
    Level(f32),
    Text(String),
    Over(Option<String>),
}
pub struct Voice {
    child: Child,
    rx: mpsc::Receiver<Heard>,
    pub open: bool,
    pub writing: bool,
    pub level: f32,
}
impl Drop for Voice {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
fn line(l: &str) -> Option<Heard> {
    let v: Value = serde_json::from_str(l).ok()?;
    Some(if let Some(t) = v["texte"].as_str() {
        Heard::Text(crate::style::clean(t).trim().to_owned())
    } else if let Some(n) = v["niveau"].as_f64() {
        Heard::Level(n as f32)
    } else if let Some(e) = v["erreur"].as_str() {
        Heard::Over(Some(e.to_owned()))
    } else if v["etat"] == "ecoute" {
        Heard::Open
    } else if v["etat"] == "transcrit" {
        Heard::Writing
    } else {
        return None;
    })
}
impl Voice {
    /// `lang` : « fr », « en »… ou « auto ».
    pub fn start(lang: &str) -> Result<Voice, String> {
        let app = crate::host::app().ok_or("La dictée a besoin de l'application configmam, à côté de cet outil.")?;
        let mut c = Command::new(app);
        c.args(["--cstudio-dictee", lang]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x0800_0000);
        }
        let mut child = c.spawn().map_err(|e| format!("La dictée ne démarre pas : {e}"))?;
        let out = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for l in BufReader::new(out).lines().map_while(Result::ok) {
                if let Some(h) = line(&l)
                    && tx.send(h).is_err()
                {
                    return;
                }
            }
            let _ = tx.send(Heard::Over(None));
        });
        Ok(Voice { child, rx, open: false, writing: false, level: 0.0 })
    }
    pub fn next(&mut self) -> Option<Heard> {
        let h = self.rx.try_recv().ok()?;
        match &h {
            Heard::Open => (self.open, self.writing) = (true, false),
            Heard::Writing => self.writing = true,
            Heard::Level(n) => self.level = *n,
            _ => {}
        }
        Some(h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_understood() {
        assert_eq!(line(r#"{"texte":" Ajoute un test. "}"#), Some(Heard::Text("Ajoute un test.".into())));
        assert_eq!((line(r#"{"etat":"ecoute"}"#), line(r#"{"niveau":0.5}"#), line("bruit")), (Some(Heard::Open), Some(Heard::Level(0.5)), None));
        assert_eq!(line(r#"{"erreur":"Aucun micro."}"#), Some(Heard::Over(Some("Aucun micro.".into()))));
    }
}
