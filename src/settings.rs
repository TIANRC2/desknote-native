//! Application settings stored in `%LOCALAPPDATA%\com.desknote.app\settings.json`,
//! preserving unknown keys written by the Tauri version.

use std::fs;
use std::path::PathBuf;

fn settings_path() -> Option<PathBuf> {
    Some(
        PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
            .join("com.desknote.app")
            .join("settings.json"),
    )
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
    PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default())
        .join("com.desknote.app")
        .join("files")
}

pub fn delete_on_paste() -> bool {
    load()
        .get("desknote.deleteOnPaste")
        .and_then(|value| value.as_str())
        == Some("on")
}

const AUTOSTART_VALUE: &str = "Desknote Native";
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

pub fn autostart_enabled() -> bool {
    use windows::core::w;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
    // 直接读注册表，避免起 reg.exe 子进程卡住设置面板的打开。
    let mut size: u32 = 0;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
            w!("Desknote Native"),
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut size),
        )
    };
    status.0 == 0
}

pub fn set_autostart(enabled: bool) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let status = if enabled {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let value = format!("\"{}\" --autostart", exe.display());
        std::process::Command::new("reg")
            .args(["add", RUN_KEY, "/v", AUTOSTART_VALUE, "/t", "REG_SZ", "/d", &value, "/f"])
            .creation_flags(0x0800_0000)
            .status()
    } else {
        std::process::Command::new("reg")
            .args(["delete", RUN_KEY, "/v", AUTOSTART_VALUE, "/f"])
            .creation_flags(0x0800_0000)
            .status()
    };
    match status {
        Ok(status) if status.success() => Ok(()),
        Ok(_) => Err("更新开机自启设置失败".to_string()),
        Err(error) => Err(error.to_string()),
    }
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
