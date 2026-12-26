//! Lossless handling of existing settings, including unknown keys.
use std::path::PathBuf;
pub type Settings = serde_json::Map<String, serde_json::Value>;

pub fn parse(bytes: &[u8]) -> serde_json::Result<Settings> {
    serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes))
}

pub fn apply(map: &mut serde_json::Map<String, serde_json::Value>, key: &str, value: Option<&str>) {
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

pub fn close_background(map: &Settings) -> bool {
    map.get("desknote.closeBehavior")
        .and_then(|value| value.as_str())
        .is_none_or(|value| value != "quit")
}

pub fn reference_attachments(map: &Settings) -> bool {
    map.get("desknote.attachmentMode")
        .and_then(|value| value.as_str())
        == Some("reference")
}

pub fn cache_dir(map: &Settings) -> Option<PathBuf> {
    let dir = map.get("desknote.cacheDir")?.as_str()?.trim().to_string();
    (!dir.is_empty()).then(|| PathBuf::from(dir))
}

pub fn collapse_on_top(map: &Settings) -> bool {
    map.get("desknote.collapseOnTop")
        .and_then(|value| value.as_str())
        .is_none_or(|value| value != "off")
}

pub fn delete_on_paste(map: &Settings) -> bool {
    map.get("desknote.deleteOnPaste")
        .and_then(|value| value.as_str())
        == Some("on")
}

pub fn save_dir(map: &Settings) -> Option<PathBuf> {
    let dir = map.get("desknote.saveDir")?.as_str()?.trim().to_string();
    (!dir.is_empty()).then(|| PathBuf::from(dir))
}

pub fn theme_mode(map: &Settings) -> Option<String> {
    map.get("desknote.theme")
        .and_then(|value| value.as_str())
        .map(str::to_string)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ShortcutAction {
    NewWindow,
    Open,
    Save,
    OpenOverview,
    OpenFind,
    ToggleCollapse,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
}

impl ShortcutAction {
    pub const ALL: [ShortcutAction; 15] = [
        ShortcutAction::NewWindow,
        ShortcutAction::Open,
        ShortcutAction::Save,
        ShortcutAction::OpenOverview,
        ShortcutAction::OpenFind,
        ShortcutAction::ToggleCollapse,
        ShortcutAction::ZoomIn,
        ShortcutAction::ZoomOut,
        ShortcutAction::ZoomReset,
        ShortcutAction::Undo,
        ShortcutAction::Redo,
        ShortcutAction::Cut,
        ShortcutAction::Copy,
        ShortcutAction::Paste,
        ShortcutAction::SelectAll,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ShortcutAction::NewWindow => "新建窗口",
            ShortcutAction::Open => "打开便笺",
            ShortcutAction::Save => "保存便笺",
            ShortcutAction::OpenOverview => "全部便笺",
            ShortcutAction::OpenFind => "查找",
            ShortcutAction::ToggleCollapse => "收纳 / 展开窗口",
            ShortcutAction::ZoomIn => "放大",
            ShortcutAction::ZoomOut => "缩小",
            ShortcutAction::ZoomReset => "缩放恢复 100%",
            ShortcutAction::Undo => "撤销",
            ShortcutAction::Redo => "重做",
            ShortcutAction::Cut => "剪切",
            ShortcutAction::Copy => "复制",
            ShortcutAction::Paste => "粘贴",
            ShortcutAction::SelectAll => "全选",
        }
    }

    pub fn setting_key(self) -> &'static str {
        match self {
            ShortcutAction::NewWindow => "desknote.shortcut.newWindow",
            ShortcutAction::Open => "desknote.shortcut.open",
            ShortcutAction::Save => "desknote.shortcut.save",
            ShortcutAction::OpenOverview => "desknote.shortcut.overview",
            ShortcutAction::OpenFind => "desknote.shortcut.find",
            ShortcutAction::ToggleCollapse => "desknote.shortcut.collapse",
            ShortcutAction::ZoomIn => "desknote.shortcut.zoomIn",
            ShortcutAction::ZoomOut => "desknote.shortcut.zoomOut",
            ShortcutAction::ZoomReset => "desknote.shortcut.zoomReset",
            ShortcutAction::Undo => "desknote.shortcut.undo",
            ShortcutAction::Redo => "desknote.shortcut.redo",
            ShortcutAction::Cut => "desknote.shortcut.cut",
            ShortcutAction::Copy => "desknote.shortcut.copy",
            ShortcutAction::Paste => "desknote.shortcut.paste",
            ShortcutAction::SelectAll => "desknote.shortcut.selectAll",
        }
    }

    pub fn default_combo(self) -> &'static str {
        match self {
            ShortcutAction::NewWindow => "Ctrl+N",
            ShortcutAction::Open => "Ctrl+O",
            ShortcutAction::Save => "Ctrl+S",
            ShortcutAction::OpenOverview => "Ctrl+Shift+O",
            ShortcutAction::OpenFind => "Ctrl+F",
            ShortcutAction::ToggleCollapse => "Ctrl+Shift+M",
            ShortcutAction::ZoomIn => "Ctrl+=",
            ShortcutAction::ZoomOut => "Ctrl+-",
            ShortcutAction::ZoomReset => "Ctrl+0",
            ShortcutAction::Undo => "Ctrl+Z",
            ShortcutAction::Redo => "Ctrl+Shift+Z",
            ShortcutAction::Cut => "Ctrl+X",
            ShortcutAction::Copy => "Ctrl+C",
            ShortcutAction::Paste => "Ctrl+V",
            ShortcutAction::SelectAll => "Ctrl+A",
        }
    }
}

pub fn shortcuts(map: &Settings) -> Vec<(ShortcutAction, String)> {
    ShortcutAction::ALL
        .iter()
        .map(|&action| {
            let combo = map
                .get(action.setting_key())
                .and_then(|value| value.as_str())
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .unwrap_or(action.default_combo())
                .to_string();
            (action, combo)
        })
        .collect()
}

pub const DEFAULT_PASTE: &str = "Ctrl+Alt+Shift+V";
pub const DEFAULT_OPEN: &str = "Ctrl+Alt+Shift+B";
pub const DEFAULT_SHOW: &str = "Ctrl+Alt+Shift+N";

#[derive(Clone, Debug, PartialEq)]
pub struct Hotkeys {
    pub paste: String,
    pub open: String,
    pub show: String,
}

impl Default for Hotkeys {
    fn default() -> Self {
        Self {
            paste: DEFAULT_PASTE.to_string(),
            open: DEFAULT_OPEN.to_string(),
            show: DEFAULT_SHOW.to_string(),
        }
    }
}

pub fn hotkeys(map: &Settings) -> Hotkeys {
    let read = |key: &str, default: &str| {
        map.get(key)
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(default)
            .to_string()
    };
    Hotkeys {
        paste: read("desknote.hotkey.paste", DEFAULT_PASTE),
        open: read("desknote.hotkey.open", DEFAULT_OPEN),
        show: read("desknote.hotkey.show", DEFAULT_SHOW),
    }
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

    #[test]
    fn old_profile_preserves_unknown_fields_and_all_bindings() {
        let profile = r#"{"extra":{"legacy":true},"desknote.hotkey.open":"Alt+B","desknote.shortcut.save":"Ctrl+Shift+S","desknote.cacheDir":" /Volumes/卷 A "}"#;
        let mut map = parse(format!("\u{feff}{profile}").as_bytes()).unwrap();
        assert_eq!(hotkeys(&map).open, "Alt+B");
        assert_eq!(hotkeys(&map).show, DEFAULT_SHOW);
        assert_eq!(shortcuts(&map).len(), 15);
        assert!(shortcuts(&map).contains(&(ShortcutAction::Save, "Ctrl+Shift+S".into())));
        assert_eq!(cache_dir(&map), Some(PathBuf::from("/Volumes/卷 A")));
        apply(&mut map, "desknote.deleteOnPaste", Some("on"));
        let restored = parse(&serde_json::to_vec(&map).unwrap()).unwrap();
        assert_eq!(restored, map);
        assert!(delete_on_paste(&restored));
        assert_eq!(restored["extra"]["legacy"], true);
        assert!(parse(b"{bad").is_err());
    }
}
