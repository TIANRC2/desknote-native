//! In-memory clipboard history (last 5 copies) and delivery to the foreground window.

use std::sync::{LazyLock, Mutex};
use std::thread::sleep;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::attachments::AttachmentStore;
use crate::clipboard::{ClipFile, clip_dir, write_clipboard, write_clipboard_in};
use crate::hotkeys;

const LIMIT: usize = 5;
const PASTE_SETTLE: Duration = Duration::from_millis(15);
const STEP_GAP: Duration = Duration::from_millis(150);

#[derive(Clone, Debug)]
pub struct HistoryEntry {
    pub html: String,
    pub text: String,
    pub preview: String,
    pub images: Vec<String>,
    pub files: Vec<ClipFile>,
    pub at: u64,
}

static HISTORY: LazyLock<Mutex<Vec<HistoryEntry>>> = LazyLock::new(Default::default);
static SELF_PASTE: LazyLock<Mutex<Option<HistoryEntry>>> = LazyLock::new(Default::default);
static BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn remember(html: &str, text: &str, images: &[String], files: &[ClipFile]) {
    let preview = if text.trim().is_empty() {
        if !images.is_empty() {
            format!("[{} 张图片]", images.len())
        } else if !files.is_empty() {
            files
                .iter()
                .map(|file| file.name.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        } else {
            String::new()
        }
    } else {
        text.chars().take(120).collect()
    };
    let entry = HistoryEntry {
        html: html.to_string(),
        text: text.to_string(),
        preview,
        images: images.to_vec(),
        files: files.to_vec(),
        at: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0),
    };
    let mut list = HISTORY.lock().unwrap();
    list.retain(|item| {
        item.html != entry.html
            || item.text != entry.text
            || item.images != entry.images
            || item.files != entry.files
    });
    list.insert(0, entry);
    list.truncate(LIMIT);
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
    deliver_entry_to_pid(&entry, target)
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
        unsafe {
            let window = windows::Win32::Foundation::HWND(hwnd as *mut core::ffi::c_void);
            let _ = windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow(window);
        }
        sleep(Duration::from_millis(140));
    }
    if hotkeys::foreground_pid() != pid {
        return fallback_clipboard(entry);
    }
    match deliver_entry_to_pid(entry, pid) {
        Ok(()) => Ok(()),
        Err(_) => fallback_clipboard(entry),
    }
}

fn fallback_clipboard(entry: &HistoryEntry) -> Result<(), String> {
    let store = AttachmentStore::load();
    write_clipboard(&store, &entry.html, &entry.text, &entry.images, &entry.files)
}

fn deliver_entry_to_pid(entry: &HistoryEntry, target: u32) -> Result<(), String> {
    if BUSY.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return Ok(());
    }
    let result = (|| -> Result<(), String> {
        if !hotkeys::wait_modifiers_released() {
            return Err("粘贴已取消".to_string());
        }
        if hotkeys::foreground_pid() != target {
            return Err("粘贴已取消".to_string());
        }
        let store = AttachmentStore::load();
        let steps = build_steps(entry);
        for (index, (html, text, images, files)) in steps.iter().enumerate() {
            if index > 0 {
                sleep(STEP_GAP);
                if hotkeys::foreground_pid() != target {
                    return Err("粘贴已取消".to_string());
                }
            }
            let dir = clip_dir().join(format!("step{}", index + 1));
            write_clipboard_in(&store, &dir, html, text, images, files)?;
            sleep(PASTE_SETTLE);
            hotkeys::send_ctrl_v();
        }
        Ok(())
    })();
    BUSY.store(false, std::sync::atomic::Ordering::SeqCst);
    result
}

type Step = (String, String, Vec<String>, Vec<ClipFile>);

fn build_steps(entry: &HistoryEntry) -> Vec<Step> {
    let media_html = media_only_html(&entry.images, &entry.files);
    let has_media = !entry.images.is_empty() || !entry.files.is_empty();
    let has_text = !entry.text.trim().is_empty();
    if has_media && has_text {
        vec![
            (
                media_html,
                String::new(),
                entry.images.clone(),
                entry.files.clone(),
            ),
            (String::new(), entry.text.clone(), Vec::new(), Vec::new()),
        ]
    } else if has_media {
        vec![(
            media_html,
            String::new(),
            entry.images.clone(),
            entry.files.clone(),
        )]
    } else {
        vec![(
            entry.html.clone(),
            entry.text.clone(),
            Vec::new(),
            Vec::new(),
        )]
    }
}

fn media_only_html(images: &[String], files: &[ClipFile]) -> String {
    let mut out = String::new();
    for src in images {
        out.push_str(&format!("<p><img src=\"{src}\"></p>"));
    }
    for file in files {
        out.push_str(&format!(
            "<p><span class=\"note-file\" data-file=\"{}\" data-name=\"{}\">{}</span></p>",
            escape_html(&file.file),
            escape_html(&file.name),
            escape_html(&file.name)
        ));
    }
    out
}

fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_steps_splits_media_and_text() {
        let entry = HistoryEntry {
            html: "<p>hi</p>".to_string(),
            text: "hi".to_string(),
            preview: "hi".to_string(),
            images: vec!["attachment://0123456789abcdef".to_string()],
            files: vec![],
            at: 0,
        };
        let steps = build_steps(&entry);
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].2.len(), 1);
        assert_eq!(steps[1].1, "hi");
        let text_only = HistoryEntry {
            images: vec![],
            files: vec![],
            ..entry
        };
        assert_eq!(build_steps(&text_only).len(), 1);
    }
}
