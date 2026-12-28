//! Petits réglages de l'application (thème, etc.), rangés là où chaque système les attend.

#[cfg(windows)]
pub fn get(key: &str) -> String {
    windows_registry::CURRENT_USER
        .open("Software\\configmam")
        .and_then(|k| k.get_string(key))
        .unwrap_or_default()
}

#[cfg(windows)]
pub fn set(key: &str, value: &str) {
    if let Ok(k) = windows_registry::CURRENT_USER.create("Software\\configmam") {
        let _ = k.set_string(key, value);
    }
}

#[cfg(target_os = "macos")]
fn file() -> std::path::PathBuf {
    crate::win::app_data().join("reglages.json")
}

#[cfg(target_os = "macos")]
pub fn get(key: &str) -> String {
    let v: serde_json::Value = std::fs::read(file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    v[key].as_str().unwrap_or_default().to_owned()
}

#[cfg(target_os = "macos")]
pub fn set(key: &str, value: &str) {
    let p = file();
    let mut v: serde_json::Value = std::fs::read(&p).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    if !v.is_object() {
        v = serde_json::json!({});
    }
    v[key] = serde_json::Value::from(value);
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    if let Ok(b) = serde_json::to_vec_pretty(&v) {
        let tmp = p.with_extension("tmp");
        if std::fs::write(&tmp, b).is_ok() {
            let _ = std::fs::rename(tmp, p);
        }
    }
}
