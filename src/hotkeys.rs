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

#[derive(Clone, Copy, Debug)]
pub enum HotkeyCommand {
    Paste,
    Open,
    Show,
}

/// Marker written into synthesized events so the paste detector ignores our own Cmd+V.
#[cfg(target_os = "macos")]
pub(crate) const SYNTH_MARK: i64 = 0x4445_534B;

static COMMANDS: LazyLock<Mutex<Vec<HotkeyCommand>>> = LazyLock::new(Default::default);
static DESIRED: LazyLock<Mutex<Option<Hotkeys>>> = LazyLock::new(Default::default);
static PAUSED: AtomicBool = AtomicBool::new(false);

pub fn take_commands() -> Vec<HotkeyCommand> {
    std::mem::take(&mut *COMMANDS.lock().unwrap())
}

fn push(command: HotkeyCommand) {
    COMMANDS.lock().unwrap().push(command);
}

pub use desknote_core::settings::Hotkeys;
#[cfg(all(test, windows))]
use desknote_core::settings::{DEFAULT_PASTE, DEFAULT_SHOW};

pub fn load() -> Hotkeys {
    desknote_core::settings::hotkeys(&settings::load())
}

pub fn validate(hotkeys: &Hotkeys) -> Result<(), String> {
    let values = [&hotkeys.paste, &hotkeys.open, &hotkeys.show];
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
