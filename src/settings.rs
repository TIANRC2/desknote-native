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
        .and_then(|bytes| desknote_core::settings::parse(&bytes).ok())
        .unwrap_or_default()
}

pub fn set(key: &str, value: Option<&str>) -> Result<(), String> {
    let Some(path) = settings_path() else {
        return Err("找不到应用数据目录".to_string());
    };
    // Never replace an unreadable settings file with a map of defaults.
    let mut map = match fs::read(&path) {
        Ok(bytes) => desknote_core::settings::parse(&bytes).map_err(|e| e.to_string())?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !path.is_symlink() => Default::default(),
        Err(e) => return Err(e.to_string()),
    };
    desknote_core::settings::apply(&mut map, key, value);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let bytes = serde_json::to_vec_pretty(&serde_json::Value::Object(map))
        .map_err(|e| e.to_string())?;
    let temp = path.with_extension("json.tmp");
    fs::write(&temp, bytes).map_err(|e| e.to_string())?;
    fs::rename(&temp, &path).map_err(|e| e.to_string())
}

pub fn close_background() -> bool {
    desknote_core::settings::close_background(&load())
}

pub fn reference_attachments() -> bool {
    desknote_core::settings::reference_attachments(&load())
}

pub fn cache_dir() -> Option<PathBuf> {
    desknote_core::settings::cache_dir(&load())
}

pub fn default_cache_dir() -> PathBuf {
    imp::data_dir().unwrap_or_default().join("files")
}

pub fn collapse_on_top() -> bool {
    desknote_core::settings::collapse_on_top(&load())
}

pub fn delete_on_paste() -> bool {
    desknote_core::settings::delete_on_paste(&load())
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
    desknote_core::settings::save_dir(&load())
}

pub fn theme_mode() -> Option<String> {
    desknote_core::settings::theme_mode(&load())
}
