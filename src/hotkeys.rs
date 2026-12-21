//! Global hotkeys: Win32 RegisterHotKey on Windows, global-hotkey (Carbon) on macOS.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};

use crate::settings;

#[cfg(target_os = "windows")]
#[path = "platform/hotkeys_win.rs"]
mod imp;
#[cfg(target_os = "macos")]
#[path = "platform/hotkeys_mac.rs"]
mod imp;

pub const DEFAULT_COPY: &str = "Ctrl+Alt+Shift+C";
pub const DEFAULT_PASTE: &str = "Ctrl+Alt+Shift+V";
pub const DEFAULT_OPEN: &str = "Ctrl+Alt+Shift+B";
pub const DEFAULT_SHOW: &str = "Ctrl+Alt+Shift+N";

#[derive(Clone, Copy, Debug)]
pub enum HotkeyCommand {
    Copy,
    Paste,
    Open,
    Show,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hotkeys {
    pub copy: String,
    pub paste: String,
    pub open: String,
    pub show: String,
}

impl Default for Hotkeys {
    fn default() -> Self {
        Self {
            copy: DEFAULT_COPY.to_string(),
            paste: DEFAULT_PASTE.to_string(),
            open: DEFAULT_OPEN.to_string(),
            show: DEFAULT_SHOW.to_string(),
        }
    }
}

/// Marker written into synthesized events so the paste detector ignores our own Cmd+V.
#[cfg(target_os = "macos")]
pub(crate) const SYNTH_MARK: i64 = 0x4445_534B;

static COMMANDS: LazyLock<Mutex<Vec<HotkeyCommand>>> = LazyLock::new(Default::default);
static COPY_REQUESTED: AtomicBool = AtomicBool::new(false);
static DESIRED: LazyLock<Mutex<Option<Hotkeys>>> = LazyLock::new(Default::default);
static PAUSED: AtomicBool = AtomicBool::new(false);

pub fn take_commands() -> Vec<HotkeyCommand> {
    std::mem::take(&mut *COMMANDS.lock().unwrap())
}

fn push(command: HotkeyCommand) {
    if matches!(command, HotkeyCommand::Copy) {
        COPY_REQUESTED.store(true, Ordering::SeqCst);
    }
    COMMANDS.lock().unwrap().push(command);
}

pub fn copy_requested() -> bool {
    COPY_REQUESTED.load(Ordering::SeqCst)
}

pub fn take_copy() -> bool {
    COPY_REQUESTED.swap(false, Ordering::SeqCst)
}

fn setting(key: &str, default: &str) -> String {
    settings::load()
        .get(key)
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(default)
        .to_string()
}

pub fn copy_hotkey() -> String {
    setting("desknote.hotkey.copy", DEFAULT_COPY)
}

pub fn load() -> Hotkeys {
    let map = settings::load();
    let read = |key: &str, default: &str| {
        map.get(key)
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(default)
            .to_string()
    };
    Hotkeys {
        copy: read("desknote.hotkey.copy", DEFAULT_COPY),
        paste: read("desknote.hotkey.paste", DEFAULT_PASTE),
        open: read("desknote.hotkey.open", DEFAULT_OPEN),
        show: read("desknote.hotkey.show", DEFAULT_SHOW),
    }
}

pub fn validate(hotkeys: &Hotkeys) -> Result<(), String> {
    let values = [&hotkeys.copy, &hotkeys.paste, &hotkeys.open, &hotkeys.show];
    for value in values {
        if !imp::valid(value) {
            return Err(format!("无法识别快捷键：{value}"));
        }
    }
    for i in 0..values.len() {
        for j in i + 1..values.len() {
            if values[i].eq_ignore_ascii_case(values[j]) {
                return Err("快捷键不能重复".to_string());
            }
        }
    }
    Ok(())
}

pub fn apply(hotkeys: Hotkeys) -> Result<(), String> {
    validate(&hotkeys)?;
    *DESIRED.lock().unwrap() = Some(hotkeys);
    Ok(())
}

pub fn set_paused(paused: bool) {
    PAUSED.store(paused, Ordering::SeqCst);
}

pub fn start(ctx: eframe::egui::Context) {
    imp::start(ctx);
}

pub fn foreground_window() -> Option<(isize, u32, u32)> {
    imp::foreground_window()
}

pub fn foreground_pid() -> u32 {
    foreground_window().map(|(_, pid, _)| pid).unwrap_or(0)
}

pub fn wait_modifiers_released() -> bool {
    imp::wait_modifiers_released()
}

pub fn send_ctrl_v() {
    imp::send_ctrl_v()
}

pub fn activate_target(target: (isize, u32)) {
    imp::activate_target(target);
}

/// Whether the OS allows synthesizing paste keystrokes (Windows always; macOS needs Accessibility).
pub fn can_synthesize_paste() -> bool {
    imp::can_synthesize_paste()
}

/// User-facing hotkey string (⌘/⌥/⇧ glyphs on macOS, Ctrl/Alt/Shift on Windows).
pub fn display(value: &str) -> String {
    imp::display(value)
}

/// In-app shortcut hint such as `Ctrl+C` / `⌘C`.
pub fn ctrl_label(key: &str) -> String {
    imp::ctrl_label(key)
}
