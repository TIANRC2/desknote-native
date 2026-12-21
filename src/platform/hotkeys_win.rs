//! Win32 global hotkeys registered with RegisterHotKey on a dedicated message loop.

use std::sync::atomic::Ordering;
use std::thread::sleep;
use std::time::Duration;

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, HOT_KEY_MODIFIERS, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS,
    KEYBDINPUT, KEYEVENTF_KEYUP, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN,
    RegisterHotKey, SendInput, UnregisterHotKey, VIRTUAL_KEY, VK_CONTROL, VK_MENU, VK_SHIFT, VK_V,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowThreadProcessId, MSG, PM_REMOVE, PeekMessageW,
    SetForegroundWindow, WM_HOTKEY,
};

use super::*;

const COPY_ID: i32 = 0x0D5C;
const PASTE_ID: i32 = 0x0D5D;
const OPEN_ID: i32 = 0x0D5E;
const SHOW_ID: i32 = 0x0D5F;

pub fn valid(value: &str) -> bool {
    parse_hotkey(value).is_some()
}

pub fn start(ctx: eframe::egui::Context) {
    *DESIRED.lock().unwrap() = Some(load());
    std::thread::spawn(move || unsafe {
        let mut registered: Option<Hotkeys> = None;
        loop {
            let desired = if PAUSED.load(Ordering::SeqCst) {
                None
            } else {
                DESIRED.lock().unwrap().clone()
            };
            if registered != desired {
                let _ = UnregisterHotKey(None, COPY_ID);
                let _ = UnregisterHotKey(None, PASTE_ID);
                let _ = UnregisterHotKey(None, OPEN_ID);
                let _ = UnregisterHotKey(None, SHOW_ID);
                registered = None;
                if let Some(wanted) = &desired {
                    let entries = [
                        (COPY_ID, wanted.copy.as_str(), "复制"),
                        (PASTE_ID, wanted.paste.as_str(), "粘贴"),
                        (OPEN_ID, wanted.open.as_str(), "打开剪贴栏"),
                        (SHOW_ID, wanted.show.as_str(), "显示便笺"),
                    ];
                    // Keep labels aligned with the original Tauri messages.
                    for (id, value, label) in entries {
                        match parse_hotkey(value) {
                            Some((modifiers, key)) => {
                                if RegisterHotKey(None, id, modifiers, key).is_err() {
                                    crate::hud::status(&format!(
                                        "{label}快捷键 {value} 注册失败"
                                    ));
                                }
                            }
                            None => crate::hud::status(&format!(
                                "无效的{label}快捷键：{value}"
                            )),
                        }
                    }
                    registered = Some(wanted.clone());
                }
            }
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message != WM_HOTKEY || PAUSED.load(Ordering::SeqCst) {
                    continue;
                }
                let command = match msg.wParam.0 as i32 {
                    COPY_ID => Some(HotkeyCommand::Copy),
                    PASTE_ID => Some(HotkeyCommand::Paste),
                    OPEN_ID => Some(HotkeyCommand::Open),
                    SHOW_ID => Some(HotkeyCommand::Show),
                    _ => None,
                };
                if let Some(command) = command {
                    push(command);
                    ctx.request_repaint();
                }
            }
            sleep(Duration::from_millis(25));
        }
    });
}

fn parse_hotkey(value: &str) -> Option<(HOT_KEY_MODIFIERS, u32)> {
    let mut modifiers = 0u32;
    let mut key = None;
    for part in value
        .split('+')
        .map(str::trim)
        .filter(|part| !part.is_empty())
    {
        let lower = part.to_ascii_lowercase();
        match lower.as_str() {
            "ctrl" | "control" => modifiers |= MOD_CONTROL.0,
            "alt" => modifiers |= MOD_ALT.0,
            "shift" => modifiers |= MOD_SHIFT.0,
            "win" | "meta" | "super" => modifiers |= MOD_WIN.0,
            _ => {
                if key.is_some() {
                    return None;
                }
                key = Some(key_code(&lower)?);
            }
        }
    }
    if modifiers == 0 {
        return None;
    }
    Some((HOT_KEY_MODIFIERS(modifiers | MOD_NOREPEAT.0), key?))
}

fn key_code(name: &str) -> Option<u32> {
    let mut chars = name.chars();
    if let (Some(single), None) = (chars.next(), chars.next()) {
        let upper = single.to_ascii_uppercase();
        if upper.is_ascii_alphanumeric() {
            return Some(upper as u32);
        }
    }
    if let Some(number) = name
        .strip_prefix('f')
        .and_then(|rest| rest.parse::<u32>().ok())
    {
        if (1..=24).contains(&number) {
            return Some(0x70 + number - 1);
        }
    }
    Some(match name {
        "space" => 0x20,
        "enter" | "return" => 0x0D,
        "tab" => 0x09,
        "backspace" => 0x08,
        "delete" | "del" => 0x2E,
        "escape" | "esc" => 0x1B,
        "home" => 0x24,
        "end" => 0x23,
        "pageup" => 0x21,
        "pagedown" => 0x22,
        "up" => 0x26,
        "down" => 0x28,
        "left" => 0x25,
        "right" => 0x27,
        _ => return None,
    })
}

pub fn foreground_window() -> Option<(isize, u32, u32)> {
    unsafe {
        let window = GetForegroundWindow();
        if window.0.is_null() {
            return None;
        }
        let mut pid = 0u32;
        let thread = GetWindowThreadProcessId(window, Some(&mut pid as *mut u32));
        (pid != 0).then_some((window.0 as isize, pid, thread))
    }
}

pub fn wait_modifiers_released() -> bool {
    for _ in 0..100 {
        let released = [VK_CONTROL, VK_MENU, VK_SHIFT]
            .iter()
            .all(|key| unsafe { GetAsyncKeyState(key.0 as i32) } >= 0);
        if released {
            return true;
        }
        sleep(Duration::from_millis(20));
    }
    false
}

pub fn send_ctrl_v() {
    let inputs = [
        key_input(VK_CONTROL, false),
        key_input(VK_V, false),
        key_input(VK_V, true),
        key_input(VK_CONTROL, true),
    ];
    unsafe {
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

pub fn can_synthesize_paste() -> bool {
    true
}

pub fn display(value: &str) -> String {
    value.to_string()
}

pub fn ctrl_label(key: &str) -> String {
    format!("Ctrl+{key}")
}

pub fn activate_target(target: (isize, u32)) {
    unsafe {
        let window = HWND(target.0 as *mut core::ffi::c_void);
        let _ = SetForegroundWindow(window);
    }
}

fn key_input(key: VIRTUAL_KEY, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: key,
                wScan: 0,
                dwFlags: if up {
                    KEYEVENTF_KEYUP
                } else {
                    KEYBD_EVENT_FLAGS(0)
                },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_default_hotkeys() {
        assert!(parse_hotkey(DEFAULT_COPY).is_some());
        assert!(parse_hotkey(DEFAULT_PASTE).is_some());
        assert!(parse_hotkey(DEFAULT_SHOW).is_some());
        assert!(parse_hotkey("Ctrl+Shift+F12").is_some());
        assert!(parse_hotkey("A").is_none());
        assert!(parse_hotkey("Ctrl+").is_none());
        assert_eq!(key_code("a"), Some(b'A' as u32));
        assert_eq!(key_code("f1"), Some(0x70));
    }
}
