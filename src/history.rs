//! In-memory clipboard history (last 5 copies) and delivery to the foreground window.

use std::sync::{LazyLock, Mutex};
use std::thread::sleep;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::attachments::AttachmentStore;
use crate::clipboard::{ClipFile, ClipboardSegment, clip_dir, write_clipboard, write_clipboard_in};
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
    pub segments: Vec<ClipboardSegment>,
    pub at: u64,
}

impl HistoryEntry {
    /// 没有文字、只有图片或文件的复制，egui 不会产生 Paste 事件。
    pub fn media_only(&self) -> bool {
        self.text.is_empty() && (!self.images.is_empty() || !self.files.is_empty())
    }
}

fn own_sequence(current: u32, written: u32) -> bool {
    current != 0 && current == written
}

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
        segments: segments.to_vec(),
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

fn build_steps(entry: &HistoryEntry) -> Vec<ClipboardSegment> {
    let steps = if entry.segments.is_empty() {
        fallback_segments(entry)
    } else {
        entry.segments.clone()
    };
    let steps: Vec<ClipboardSegment> = steps
        .into_iter()
        .filter(|step| !step.html.trim().is_empty() || !step.text.trim().is_empty())
        .collect();
    line_breaks(steps)
}

fn fallback_segments(entry: &HistoryEntry) -> Vec<ClipboardSegment> {
    vec![
        ClipboardSegment {
            html: format!(
                "{}{}",
                images_only_html(&entry.images),
                files_html(&entry.files)
            ),
            images: entry.images.clone(),
            files: entry.files.clone(),
            end: true,
            ..Default::default()
        },
        ClipboardSegment {
            html: strip_media(&entry.html),
            text: entry.text.clone(),
            end: true,
            ..Default::default()
        },
    ]
}

fn images_only_html(images: &[String]) -> String {
    images
        .iter()
        .map(|src| format!("<p><img src=\"{src}\"></p>"))
        .collect()
}

fn files_html(files: &[ClipFile]) -> String {
    files
        .iter()
        .map(|file| {
            format!(
                "<p><span class=\"note-file\">{}</span></p>",
                escape_html(&file.name)
            )
        })
        .collect()
}

fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

// 文字那一步不要再带图片和文件，否则又会被粘一遍
fn strip_media(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;

    loop {
        let next = [("<img", ">"), ("<span class=\"note-file\"", "</span>")]
            .iter()
            .filter_map(|(open, close)| rest.find(open).map(|start| (start, *close)))
            .min_by_key(|(start, _)| *start);

        let Some((start, close)) = next else {
            break;
        };
        out.push_str(&rest[..start]);
        match rest[start..].find(close) {
            Some(end) => rest = &rest[start + end + close.len()..],
            None => return out,
        }
    }

    out.push_str(rest);
    out
}

// 换行正好落在切分点上，任何一段都不带它，目标程序也不会替我们补：
// 行尾的文字段在结尾带上换行；图片/文件段按文件列表投放，只能再单独粘一个换行。
fn line_breaks(steps: Vec<ClipboardSegment>) -> Vec<ClipboardSegment> {
    let last = steps.len().saturating_sub(1);
    let mut planned = Vec::with_capacity(steps.len() * 2);
    for (index, mut step) in steps.into_iter().enumerate() {
        let media = !step.images.is_empty() || !step.files.is_empty();
        if index < last && step.end {
            if media {
                planned.push(step);
                planned.push(ClipboardSegment {
                    text: "\n".to_string(),
                    ..Default::default()
                });
                continue;
            }
            step.text.push('\n');
        }
        planned.push(step);
    }
    planned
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
            segments: vec![],
            at: 0,
        };
        let steps = build_steps(&entry);
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[0].images.len(), 1);
        assert_eq!(steps[1].text, "\n");
        assert_eq!(steps[2].text, "hi");
        let text_only = HistoryEntry {
            images: vec![],
            files: vec![],
            ..entry
        };
        assert_eq!(build_steps(&text_only).len(), 1);
    }

    #[test]
    fn build_steps_uses_document_order_segments() {
        let html = concat!(
            "<p>说明A<img src=\"attachment://0123456789abcdef\">说明B",
            "<span class=\"note-file\" data-file=\"0123456789abcdef-2\" data-name=\"report.log\" data-mime=\"text/plain\" data-size=\"1\">report.log</span>",
            "说明C</p><p>下一段</p>"
        );
        let segments = crate::document::segments_from_html(html);
        assert_eq!(segments.len(), 6);
        assert_eq!(segments[0].text, "说明A");
        assert!(!segments[0].end);
        assert_eq!(segments[1].images.len(), 1);
        assert_eq!(segments[2].text, "说明B");
        assert_eq!(segments[3].files.len(), 1);
        assert!(segments[4].end);
        assert_eq!(segments[4].text, "说明C");
        assert_eq!(segments[5].text, "下一段");
        assert!(segments[5].end);

        let entry = HistoryEntry {
            html: html.to_string(),
            text: "说明A说明B说明C\n下一段".to_string(),
            preview: String::new(),
            images: vec!["attachment://0123456789abcdef".to_string()],
            files: vec![ClipFile {
                name: "report.log".to_string(),
                file: "0123456789abcdef-2".to_string(),
            }],
            segments,
            at: 0,
        };
        let steps = build_steps(&entry);
        assert_eq!(steps.len(), 6);
        assert_eq!(steps[4].text, "说明C\n");
        assert_eq!(steps[5].text, "下一段");
        assert_eq!(steps[0].text, "说明A");
        assert_eq!(steps[1].images.len(), 1);
        assert_eq!(steps[3].files.len(), 1);
    }

    #[test]
    fn own_sequence_requires_nonzero_match() {
        assert!(own_sequence(7, 7));
        assert!(!own_sequence(7, 8));
        assert!(!own_sequence(0, 0));
    }

    #[test]
    fn media_only_detects_pure_media_copy() {
        let base = HistoryEntry {
            html: "<p><img src=\"attachment://0123456789abcdef\"></p>".to_string(),
            text: String::new(),
            preview: String::new(),
            images: vec!["attachment://0123456789abcdef".to_string()],
            files: vec![],
            segments: vec![],
            at: 0,
        };
        assert!(base.media_only());
        let mut with_text = base.clone();
        with_text.text = "说明".to_string();
        assert!(!with_text.media_only());
        let mut empty_media = base.clone();
        empty_media.images.clear();
        assert!(!empty_media.media_only());
        let mut files_only = base;
        files_only.images.clear();
        files_only.files.push(ClipFile {
            name: "a.txt".to_string(),
            file: "0123456789abcdef".to_string(),
        });
        assert!(files_only.media_only());
    }

    #[test]
    fn media_segment_adds_separate_newline_step_before_next_block() {
        let html = "<p><img src=\"attachment://0123456789abcdef\"></p><p>hello</p>";
        let segments = crate::document::segments_from_html(html);
        let entry = HistoryEntry {
            html: html.to_string(),
            text: "hello".to_string(),
            preview: String::new(),
            images: vec!["attachment://0123456789abcdef".to_string()],
            files: vec![],
            segments,
            at: 0,
        };
        let steps = build_steps(&entry);
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[0].images.len(), 1);
        assert_eq!(steps[1].text, "\n");
        assert_eq!(steps[2].text, "hello");
    }
}
