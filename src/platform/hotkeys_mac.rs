//! macOS global hotkeys via global-hotkey (Carbon), foreground app via NSWorkspace,
//! synthetic Cmd+V via CGEvent.

use std::sync::atomic::Ordering;
use std::thread::sleep;
use std::time::Duration;

use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use objc2_app_kit::{
    NSApplicationActivationOptions, NSRunningApplication, NSWorkspace,
};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventSource, CGEventSourceStateID, CGEventTapLocation,
};

use super::*;

/// 便笺记的是 Windows 习惯的 `Ctrl+...`；macOS 上把主修饰键统一映射到 Command。
fn normalize(value: &str) -> String {
    let parts: Vec<String> = value
        .split('+')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(|part| match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" | "win" | "super" | "meta" | "cmd" | "command" => "Cmd".to_string(),
            "alt" | "option" => "Alt".to_string(),
            "shift" => "Shift".to_string(),
            _ => part.to_string(),
        })
        .collect();
    parts.join("+")
}

fn parse_hotkey(value: &str) -> Option<HotKey> {
    let normalized: HotKey = normalize(value).parse().ok()?;
    (!normalized.mods.is_empty()).then_some(normalized)
}

pub fn valid(value: &str) -> bool {
    parse_hotkey(value).is_some()
}

pub fn start(ctx: eframe::egui::Context) {
    *DESIRED.lock().unwrap() = Some(load());
    let manager = match GlobalHotKeyManager::new() {
        Ok(manager) => manager,
        Err(error) => {
            crate::hud::status(&format!("全局热键不可用：{error}"));
            return;
        }
    };
    std::thread::spawn(move || {
        let mut registered: Option<Hotkeys> = None;
        let mut bound: Vec<(HotKey, HotkeyCommand)> = Vec::new();
        loop {
            let desired = if PAUSED.load(Ordering::SeqCst) {
                None
            } else {
                DESIRED.lock().unwrap().clone()
            };
            if registered != desired {
                for (hotkey, _) in bound.drain(..) {
                    let _ = manager.unregister(hotkey);
                }
                if let Some(wanted) = &desired {
                    let entries = [
                        (HotkeyCommand::Copy, wanted.copy.as_str(), "复制"),
                        (HotkeyCommand::Paste, wanted.paste.as_str(), "粘贴"),
                        (HotkeyCommand::Open, wanted.open.as_str(), "打开剪贴栏"),
                        (HotkeyCommand::Show, wanted.show.as_str(), "显示便笺"),
                    ];
                    for (command, value, label) in entries {
                        match parse_hotkey(value) {
                            Some(hotkey) => {
                                if manager.register(hotkey).is_err() {
                                    crate::hud::status(&format!(
                                        "{label}快捷键 {value} 注册失败"
                                    ));
                                } else {
                                    bound.push((hotkey, command));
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
            while let Ok(event) = GlobalHotKeyEvent::receiver().try_recv() {
                if event.state != HotKeyState::Pressed || PAUSED.load(Ordering::SeqCst) {
                    continue;
                }
                if let Some((_, command)) = bound.iter().find(|(hotkey, _)| hotkey.id() == event.id)
                {
                    push(*command);
                    ctx.request_repaint();
                }
            }
            sleep(Duration::from_millis(25));
        }
    });
}

pub fn foreground_window() -> Option<(isize, u32, u32)> {
    let app = NSWorkspace::sharedWorkspace().frontmostApplication()?;
    let pid = app.processIdentifier();
    (pid > 0).then_some((0, pid as u32, 0))
}

pub fn can_synthesize_paste() -> bool {
    unsafe { objc2_application_services::AXIsProcessTrusted() }
}

pub fn display(value: &str) -> String {
    value
        .split('+')
        .map(|part| match part.trim().to_ascii_lowercase().as_str() {
            "ctrl" | "control" | "cmd" | "command" | "win" | "meta" | "super" => "⌘",
            "alt" | "option" => "⌥",
            "shift" => "⇧",
            "enter" | "return" => "↩",
            "backspace" => "⌫",
            "delete" | "del" | "escape" | "esc" => "⎋",
            _ => part.trim(),
        })
        .collect::<Vec<_>>()
        .join("+")
}

pub fn ctrl_label(key: &str) -> String {
    format!("⌘{key}")
}

pub fn activate_target(target: (isize, u32)) {
    let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(target.1 as i32)
    else {
        return;
    };
    #[allow(deprecated)]
    let _ = app.activateWithOptions(NSApplicationActivationOptions::ActivateIgnoringOtherApps);
}

pub fn wait_modifiers_released() -> bool {
    let held = CGEventFlags::MaskShift
        | CGEventFlags::MaskControl
        | CGEventFlags::MaskAlternate
        | CGEventFlags::MaskCommand;
    for _ in 0..100 {
        let flags = CGEventSource::flags_state(CGEventSourceStateID::CombinedSessionState);
        if !flags.intersects(held) {
            return true;
        }
        sleep(Duration::from_millis(20));
    }
    false
}

pub fn send_ctrl_v() {
    let Some(source) = CGEventSource::new(CGEventSourceStateID::CombinedSessionState) else {
        return;
    };
    const KEY_V: u16 = 0x09;
    for key_down in [true, false] {
        if let Some(event) = CGEvent::new_keyboard_event(Some(&source), KEY_V, key_down) {
            CGEvent::set_flags(Some(&event), CGEventFlags::MaskCommand);
            CGEvent::set_integer_value_field(
                Some(&event),
                CGEventField::EventSourceUserData,
                crate::hotkeys::SYNTH_MARK,
            );
            CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use global_hotkey::hotkey::Modifiers;

    #[test]
    fn parses_default_hotkeys_as_command_on_macos() {
        let parsed = parse_hotkey("Ctrl+Alt+Shift+C").unwrap();
        assert!(parsed.mods.contains(Modifiers::META));
        assert!(parsed.mods.contains(Modifiers::ALT));
        assert!(parsed.mods.contains(Modifiers::SHIFT));
        assert!(parse_hotkey("Ctrl+Alt+Shift+V").is_some());
        assert!(parse_hotkey("Cmd+Shift+F12").is_some());
        assert!(parse_hotkey("A").is_none());
        assert!(parse_hotkey("Ctrl+").is_none());
    }
}
