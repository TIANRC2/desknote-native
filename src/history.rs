//! In-memory clipboard history (last 5 copies) and delivery to the foreground window.

use std::sync::{LazyLock, Mutex};
use std::thread::sleep;
use std::time::Duration;
pub use desknote_core::history::HistoryEntry;
use desknote_core::history::{build_steps, own_sequence};

use crate::attachments::AttachmentStore;
use crate::clipboard::{ClipFile, ClipboardSegment, clip_dir, write_clipboard, write_clipboard_in};
use crate::hotkeys;

const PASTE_SETTLE: Duration = Duration::from_millis(15);
const STEP_GAP: Duration = Duration::from_millis(150);

/// 系统剪贴板仍是本应用最后写入的内容时，返回对应的原始记录。
pub fn own_entry() -> Option<HistoryEntry> {
    let current = crate::clipboard::current_sequence();
    if !own_sequence(current, crate::clipboard::written_sequence()) {
        return None;
    }
    latest()
}

static HISTORY: LazyLock<Mutex<Vec<HistoryEntry>>> = LazyLock::new(Default::default);
static SELF_PASTE: LazyLock<Mutex<Option<HistoryEntry>>> = LazyLock::new(Default::default);
static BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn remember(
    html: &str,
    text: &str,
    images: &[String],
    files: &[ClipFile],
    segments: &[ClipboardSegment],
) {
    desknote_core::history::remember(&mut HISTORY.lock().unwrap(), html, text, images, files, segments);
}

pub fn latest() -> Option<HistoryEntry> {
    HISTORY.lock().unwrap().first().cloned()
}

pub fn entries() -> Vec<HistoryEntry> {
    HISTORY.lock().unwrap().clone()
}

pub fn clear() {
    HISTORY.lock().unwrap().clear();
}

pub fn referenced_keys() -> Vec<String> {
    let mut keys = Vec::new();
    for entry in entries() {
        for src in &entry.images {
            if let Some(key) = src.strip_prefix("attachment://") {
                if crate::attachments::valid_key_text(key) {
                    keys.push(key.to_string());
                }
            }
        }
        for file in &entry.files {
            if crate::attachments::valid_key_text(&file.file) {
                keys.push(file.file.clone());
            }
        }
    }
    keys
}

pub fn request_self_paste(entry: HistoryEntry) {
    *SELF_PASTE.lock().unwrap() = Some(entry);
}

pub fn take_self_paste() -> Option<HistoryEntry> {
    SELF_PASTE.lock().unwrap().take()
}

/// Paste the newest history entry into the foreground window via simulated Ctrl+V.
pub fn deliver_to_foreground() -> Result<(), String> {
    let target = hotkeys::foreground_pid();
    if target == 0 {
        return Err("找不到目标窗口".to_string());
    }
    let Some(entry) = latest() else {
        return Err("没有可粘贴的内容".to_string());
    };
    if target == std::process::id() {
        request_self_paste(entry);
        return Ok(());
    }
    match deliver_entry_to_pid(&entry, target) {
        Ok(()) => Ok(()),
        Err(_) => fallback_after_failed_paste(&entry),
    }
}

/// Fallback when synthetic paste failed; without Accessibility, prompt the user and say why.
fn fallback_after_failed_paste(entry: &HistoryEntry) -> Result<(), String> {
    if !hotkeys::can_synthesize_paste() {
        #[cfg(target_os = "macos")]
        crate::settings::request_accessibility_prompt();
        let result = fallback_clipboard(entry);
        if result.is_ok() {
            crate::hud::status("需要辅助功能权限，已复制到剪贴板");
        }
        return result;
    }
    fallback_clipboard(entry)
}

pub fn deliver_entry_to_target(
    entry: &HistoryEntry,
    target: Option<(isize, u32)>,
) -> Result<(), String> {
    let Some((hwnd, pid)) = target else {
        return fallback_clipboard(entry);
    };
    if pid == std::process::id() {
        request_self_paste(entry.clone());
        return Ok(());
    }
    if hotkeys::foreground_pid() != pid {
        hotkeys::activate_target((hwnd, pid));
        sleep(Duration::from_millis(140));
    }
    if hotkeys::foreground_pid() != pid {
        return fallback_clipboard(entry);
    }
    match deliver_entry_to_pid(entry, pid) {
        Ok(()) => Ok(()),
        Err(_) => fallback_after_failed_paste(entry),
    }
}

fn fallback_clipboard(entry: &HistoryEntry) -> Result<(), String> {
    let store = AttachmentStore::load();
    match write_clipboard(&store, &entry.html, &entry.text, &entry.images, &entry.files)? {
        true => {
            crate::hud::status("已复制到剪贴板");
            Ok(())
        }
        false => {
            let error = "有附件不可用，未完整复制";
            crate::hud::status(error);
            Err(error.to_string())
        }
    }
}

fn deliver_entry_to_pid(entry: &HistoryEntry, target: u32) -> Result<(), String> {
    if !hotkeys::can_synthesize_paste() {
        return Err("未获得辅助功能权限".to_string());
    }
    if BUSY.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return Ok(());
    }
    let result = (|| -> Result<(), String> {
        crate::hud::status("正在粘贴…");
        if !hotkeys::wait_modifiers_released() {
            crate::hud::status("粘贴已取消");
            return Err("粘贴已取消".to_string());
        }
        if hotkeys::foreground_pid() != target {
            crate::hud::status("粘贴已取消");
            return Err("粘贴已取消".to_string());
        }
        let store = AttachmentStore::load();
        let steps = build_steps(entry);
        let total = steps.len();
        for (index, step) in steps.iter().enumerate() {
            if index > 0 {
                sleep(STEP_GAP);
                if hotkeys::foreground_pid() != target {
                    crate::hud::status("粘贴已取消");
                    return Err("粘贴已取消".to_string());
                }
            }
            if total > 1 {
                crate::hud::status(&format!("正在粘贴 {}/{}…", index + 1, total));
            }
            let dir = clip_dir().join(format!("step{}", index + 1));
            let complete = match write_clipboard_in(
                &store,
                &dir,
                &step.html,
                &step.text,
                &step.images,
                &step.files,
            ) {
                Ok(complete) => complete,
                Err(_) => {
                    crate::hud::status("粘贴失败：剪贴板被占用");
                    return Err("剪贴板被占用".to_string());
                }
            };
            if !complete {
                crate::hud::status("粘贴失败：有附件不可用");
                return Err("有附件不可用".to_string());
            }
            sleep(PASTE_SETTLE);
            hotkeys::send_ctrl_v();
        }
        crate::hud::status("粘贴完成");
        Ok(())
    })();
    BUSY.store(false, std::sync::atomic::Ordering::SeqCst);
    result
}
