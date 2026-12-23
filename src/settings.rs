//! Application settings stored in the per-user app data directory (`settings.json`),
//! preserving unknown keys written by the Tauri version.

use std::fs;
use std::path::PathBuf;

#[cfg(target_os = "windows")]
#[path = "platform/settings_win.rs"]
mod imp;
#[cfg(target_os = "macos")]
#[path = "platform/settings_mac.rs"]
mod imp;

pub fn data_dir() -> Option<PathBuf> {
    imp::data_dir()
}

fn settings_path() -> Option<PathBuf> {
    Some(imp::data_dir()?.join("settings.json"))
}

pub fn load() -> serde_json::Map<String, serde_json::Value> {
    settings_path()
        .and_then(|path| fs::read(path).ok())
        .and_then(|bytes| {
            let text = String::from_utf8_lossy(&bytes);
            let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
            serde_json::from_str::<serde_json::Value>(text).ok()
        })
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default()
}

pub fn set(key: &str, value: Option<&str>) -> Result<(), String> {
    let Some(path) = settings_path() else {
        return Err("找不到应用数据目录".to_string());
    };
    let mut map = load();
    apply(&mut map, key, value);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let bytes = serde_json::to_vec_pretty(&serde_json::Value::Object(map))
        .map_err(|e| e.to_string())?;
    let temp = path.with_extension("json.tmp");
    fs::write(&temp, bytes).map_err(|e| e.to_string())?;
    fs::rename(&temp, &path).map_err(|e| e.to_string())
}

fn apply(
    map: &mut serde_json::Map<String, serde_json::Value>,
    key: &str,
    value: Option<&str>,
) {
    match value {
        Some(value) if !value.is_empty() => {
            map.insert(
                key.to_string(),
                serde_json::Value::String(value.to_string()),
            );
        }
        _ => {
            map.remove(key);
        }
    }
}

pub fn close_background() -> bool {
    load()
        .get("desknote.closeBehavior")
        .and_then(|value| value.as_str())
        .is_none_or(|value| value != "quit")
}

pub fn reference_attachments() -> bool {
    load()
        .get("desknote.attachmentMode")
        .and_then(|value| value.as_str())
        == Some("reference")
}

pub fn cache_dir() -> Option<PathBuf> {
    let dir = load()
        .get("desknote.cacheDir")?
        .as_str()?
        .trim()
        .to_string();
    (!dir.is_empty()).then(|| PathBuf::from(dir))
}

pub fn default_cache_dir() -> PathBuf {
    imp::data_dir().unwrap_or_default().join("files")
}

pub fn collapse_on_top() -> bool {
    load()
        .get("desknote.collapseOnTop")
        .and_then(|value| value.as_str())
        .is_none_or(|value| value != "off")
}

pub fn delete_on_paste() -> bool {
    load()
        .get("desknote.deleteOnPaste")
        .and_then(|value| value.as_str())
        == Some("on")
}

pub fn autostart_enabled() -> bool {
    imp::autostart_enabled()
}

pub fn set_autostart(enabled: bool) -> Result<(), String> {
    imp::set_autostart(enabled)
}

#[cfg(target_os = "macos")]
pub fn accessibility_trusted() -> bool {
    imp::accessibility_trusted()
}

#[cfg(target_os = "macos")]
pub fn open_accessibility_settings() {
    imp::open_accessibility_settings()
}

#[cfg(target_os = "macos")]
pub fn request_accessibility_prompt() {
    imp::request_accessibility_prompt();
}

#[cfg(target_os = "macos")]
pub fn input_monitoring_trusted() -> bool {
    imp::input_monitoring_trusted()
}

#[cfg(target_os = "macos")]
pub fn request_input_monitoring() {
    imp::request_input_monitoring()
}

#[cfg(target_os = "macos")]
pub fn open_input_monitoring_settings() {
    imp::open_input_monitoring_settings()
}

pub fn save_dir() -> Option<PathBuf> {
    let dir = load()
        .get("desknote.saveDir")?
        .as_str()?
        .trim()
        .to_string();
    (!dir.is_empty()).then(|| PathBuf::from(dir))
}

pub fn theme_mode() -> Option<String> {
    load()
        .get("desknote.theme")
        .and_then(|value| value.as_str())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_preserves_other_keys_and_clears_empty() {
        let mut map = serde_json::Map::new();
        map.insert(
            "desknote.hotkey.show".to_string(),
            serde_json::Value::String("Ctrl+Alt+Shift+N".to_string()),
        );
        apply(&mut map, "desknote.saveDir", Some(r"D:\Notes"));
        assert_eq!(map["desknote.saveDir"], r"D:\Notes");
        assert_eq!(map["desknote.hotkey.show"], "Ctrl+Alt+Shift+N");
        apply(&mut map, "desknote.saveDir", None);
        assert!(!map.contains_key("desknote.saveDir"));
        apply(&mut map, "desknote.saveDir", Some(""));
        assert!(!map.contains_key("desknote.saveDir"));
        assert_eq!(map.len(), 1);
    }
}
