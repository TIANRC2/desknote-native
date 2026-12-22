//! 可录制的便笺窗口快捷键（与三个全局热键一起展示在「更多 → 快捷键」面板里）。
//! 组合键统一存成 `Ctrl+Shift+O` 这种跨平台写法，展示时由 hotkeys::display 按平台转换。

use std::sync::{LazyLock, Mutex};

use eframe::egui::{Key, Modifiers};

use crate::settings;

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

fn initial() -> Vec<(ShortcutAction, String)> {
    let map = settings::load();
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

static COMBOS: LazyLock<Mutex<Vec<(ShortcutAction, String)>>> = LazyLock::new(|| Mutex::new(initial()));

pub fn reload() {
    let fresh = initial();
    *COMBOS.lock().unwrap() = fresh;
}

pub fn combos() -> Vec<(ShortcutAction, String)> {
    COMBOS.lock().unwrap().clone()
}

/// 保存一个新的便笺快捷键；组合写法非法时返回错误。
pub fn set(action: ShortcutAction, combo: &str) -> Result<(), String> {
    if parse(combo).is_none() {
        return Err("无法识别快捷键".to_string());
    }
    {
        let mut list = COMBOS.lock().unwrap();
        for (item, existing) in list.iter_mut() {
            if *item == action {
                let old = std::mem::replace(existing, combo.to_string());
                drop(list);
                if let Err(error) = settings::set(action.setting_key(), Some(combo)) {
                    if let Some(entry) = COMBOS.lock().unwrap().iter_mut().find(|(item, _)| *item == action) {
                        entry.1 = old;
                    }
                    return Err(error);
                }
                return Ok(());
            }
        }
    }
    Err("未知的快捷键".to_string())
}

/// 返回按修饰键数量降序排列的快捷键（Ctrl+Shift+O 先于 Ctrl+O 匹配、消费）。
pub fn ordered() -> Vec<(ShortcutAction, Modifiers, Key)> {
    let list = combos();
    let mut parsed: Vec<(ShortcutAction, Modifiers, Key, u32)> = list
        .into_iter()
        .filter_map(|(action, combo)| {
            let (modifiers, key) = parse(&combo)?;
            let specificity = modifiers.command as u32 + modifiers.alt as u32 + modifiers.shift as u32;
            Some((action, modifiers, key, specificity))
        })
        .collect();
    parsed.sort_by(|a, b| b.3.cmp(&a.3));
    parsed.into_iter().map(|(action, modifiers, key, _)| (action, modifiers, key)).collect()
}

fn parse_key(name: &str) -> Option<Key> {
    let mut chars = name.chars();
    if let (Some(single), None) = (chars.next(), chars.next()) {
        if single.is_ascii_alphabetic() {
            let upper = single.to_ascii_uppercase();
            return Some(match upper {
                'A' => Key::A, 'B' => Key::B, 'C' => Key::C, 'D' => Key::D,
                'E' => Key::E, 'F' => Key::F, 'G' => Key::G, 'H' => Key::H,
                'I' => Key::I, 'J' => Key::J, 'K' => Key::K, 'L' => Key::L,
                'M' => Key::M, 'N' => Key::N, 'O' => Key::O, 'P' => Key::P,
                'Q' => Key::Q, 'R' => Key::R, 'S' => Key::S, 'T' => Key::T,
                'U' => Key::U, 'V' => Key::V, 'W' => Key::W, 'X' => Key::X,
                'Y' => Key::Y, 'Z' => Key::Z,
                _ => return None,
            });
        }
        if single.is_ascii_digit() {
            return Some(match single {
                '0' => Key::Num0, '1' => Key::Num1, '2' => Key::Num2, '3' => Key::Num3,
                '4' => Key::Num4, '5' => Key::Num5, '6' => Key::Num6, '7' => Key::Num7,
                '8' => Key::Num8, '9' => Key::Num9,
                _ => return None,
            });
        }
    }
    if let Some(number) = name.strip_prefix('f').and_then(|rest| rest.parse::<u32>().ok()) {
        if (1..=24).contains(&number) {
            return Some(match number {
                1 => Key::F1, 2 => Key::F2, 3 => Key::F3, 4 => Key::F4,
                5 => Key::F5, 6 => Key::F6, 7 => Key::F7, 8 => Key::F8,
                9 => Key::F9, 10 => Key::F10, 11 => Key::F11, 12 => Key::F12,
                13 => Key::F13, 14 => Key::F14, 15 => Key::F15, 16 => Key::F16,
                17 => Key::F17, 18 => Key::F18, 19 => Key::F19, 20 => Key::F20,
                21 => Key::F21, 22 => Key::F22, 23 => Key::F23, 24 => Key::F24,
                _ => return None,
            });
        }
    }
    Some(match name {
        "=" | "equals" => Key::Equals,
        "+" | "plus" => Key::Plus,
        "-" | "minus" => Key::Minus,
        "space" => Key::Space,
        "enter" | "return" => Key::Enter,
        "tab" => Key::Tab,
        "backspace" => Key::Backspace,
        "delete" | "del" => Key::Delete,
        "escape" | "esc" => Key::Escape,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "up" => Key::ArrowUp,
        "down" => Key::ArrowDown,
        "left" => Key::ArrowLeft,
        "right" => Key::ArrowRight,
        _ => return None,
    })
}

pub fn parse(combo: &str) -> Option<(Modifiers, Key)> {
    let mut modifiers = Modifiers::default();
    let mut key = None;
    for part in combo.split('+').map(str::trim).filter(|part| !part.is_empty()) {
        let lower = part.to_ascii_lowercase();
        match lower.as_str() {
            "ctrl" | "control" | "cmd" | "command" | "meta" | "super" => modifiers.command = true,
            "alt" | "option" => modifiers.alt = true,
            "shift" => modifiers.shift = true,
            _ => {
                if key.is_some() {
                    return None;
                }
                key = Some(parse_key(&lower)?);
            }
        }
    }
    if !modifiers.command && !modifiers.alt && !modifiers.shift {
        return None;
    }
    Some((modifiers, key?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_orders_defaults() {
        assert!(parse("Ctrl+Shift+O").is_some());
        assert!(parse("Ctrl+=").is_some());
        assert!(parse("Ctrl+-").is_some());
        assert!(parse("Ctrl+0").is_some());
        assert!(parse("A").is_none());
        assert!(parse("Ctrl+").is_none());
        let ordered = ordered();
        assert_eq!(ordered.len(), ShortcutAction::ALL.len());
        // Ctrl+Shift+O 必须排在 Ctrl+O 前面
        let shift_o = ordered.iter().position(|(a, _, _)| *a == ShortcutAction::OpenOverview).unwrap();
        let open = ordered.iter().position(|(a, _, _)| *a == ShortcutAction::Open).unwrap();
        assert!(shift_o < open);
    }
}
