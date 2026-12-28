//! Auto-add copied screenshots/text/files into the latest note and remove
//! entries once that clipboard content is pasted somewhere.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(target_os = "windows")]
#[path = "platform/autoadd_win.rs"]
mod imp;
#[cfg(target_os = "macos")]
#[path = "platform/autoadd_mac.rs"]
mod imp;

use crate::attachments::{prepare_import, link_media, AttachmentStore};
use crate::document::Media;
use crate::settings;

const RECORD_LIMIT: usize = 20;
/// 同一次复制里剪贴板可能被源程序重复写入；这段时间内相同内容仍算同一次复制。
const SAME_COPY_WINDOW: Duration = Duration::from_secs(3);

static ENABLED_IMAGE: AtomicBool = AtomicBool::new(true);
static ENABLED_TEXT: AtomicBool = AtomicBool::new(true);
static ENABLED_FILE: AtomicBool = AtomicBool::new(true);
static LAST_SEQ: AtomicU32 = AtomicU32::new(0);
static READY: AtomicBool = AtomicBool::new(false);
static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static LATEST_TARGET: AtomicU64 = AtomicU64::new(1);
static PASTE_PENDING: AtomicBool = AtomicBool::new(false);
static SELF_PASTE_AT: AtomicU64 = AtomicU64::new(0);
#[allow(dead_code)]
static V_DOWN: AtomicBool = AtomicBool::new(false);
static APP_V_DOWN: AtomicBool = AtomicBool::new(false);
#[allow(dead_code)]
static CTRL_DOWN: AtomicBool = AtomicBool::new(false);
#[allow(dead_code)]
static SHIFT_DOWN: AtomicBool = AtomicBool::new(false);
#[allow(dead_code)]
static ALT_DOWN: AtomicBool = AtomicBool::new(false);
#[allow(dead_code)]
static WIN_DOWN: AtomicBool = AtomicBool::new(false);
static LAST_CONTENT: LazyLock<Mutex<Option<(u64, u64)>>> = LazyLock::new(Default::default);
static RECORDS: LazyLock<Mutex<Vec<Record>>> = LazyLock::new(Default::default);
static EVENTS: LazyLock<Mutex<Vec<AutoAddEvent>>> = LazyLock::new(Default::default);
static LAST_CONSUMED_SEQ: AtomicU32 = AtomicU32::new(0);
static HISTORY_AT: AtomicU64 = AtomicU64::new(0);
static JUST_CONSUMED: LazyLock<Mutex<Option<(u64, Instant)>>> = LazyLock::new(Default::default);
static CTX: LazyLock<Mutex<Option<eframe::egui::Context>>> = LazyLock::new(Default::default);

pub enum AutoContent {
    Text(String),
    Image(String),
    Media(Vec<Media>),
}

pub enum AutoAddEvent {
    Add {
        target: u64,
        id: u64,
        content: AutoContent,
    },
    Consume {
        target: u64,
        id: u64,
    },
}

struct Record {
    id: u64,
    hash: u64,
    target: u64,
    sequence: u32,
    active: bool,
    at: Instant,
}

enum Content {
    Image(Vec<u8>),
    Text(String),
    Files(Vec<PathBuf>),
}

pub fn load_flags() -> (bool, bool, bool) {
    let map = settings::load();
    let legacy = map
        .get("desknote.autoAdd")
        .and_then(|value| value.as_str())
        .map(|value| value != "off");
    let read = |key: &str| {
        map.get(key)
            .and_then(|value| value.as_str())
            .map(|value| value != "off")
            .or(legacy)
            .unwrap_or(true)
    };
    (
        read("desknote.autoAddImage"),
        read("desknote.autoAddText"),
        read("desknote.autoAddFile"),
    )
}

pub fn reload_settings() {
    let (image, text, file) = load_flags();
    ENABLED_IMAGE.store(image, Ordering::Relaxed);
    ENABLED_TEXT.store(text, Ordering::Relaxed);
    ENABLED_FILE.store(file, Ordering::Relaxed);
}

pub fn set_target(id: u64) {
    LATEST_TARGET.store(id, Ordering::Relaxed);
}

pub fn target() -> u64 {
    LATEST_TARGET.load(Ordering::Relaxed)
}

pub fn take_events() -> Vec<AutoAddEvent> {
    std::mem::take(&mut *EVENTS.lock().unwrap())
}

fn wake() {
    if let Some(ctx) = CTX.lock().unwrap().as_ref() {
        ctx.request_repaint();
    }
}

pub fn start(ctx: eframe::egui::Context) {
    imp::start(ctx);
}

/// One 50 ms iteration of the clipboard polling thread; shared by both platforms.
fn poll_tick() {
    if PASTE_PENDING.swap(false, Ordering::SeqCst) {
        consume_on_paste();
        if crate::hotkeys::foreground_pid() != std::process::id() {
            crate::deletepaste::consume_on_global_paste();
        }
    }
    let self_paste_at = SELF_PASTE_AT.load(Ordering::Relaxed);
    if self_paste_at != 0 {
        if now_ms().saturating_sub(self_paste_at) <= 500 {
            wake();
        } else {
            SELF_PASTE_AT.store(0, Ordering::Relaxed);
        }
    }
    poll();
}

fn poll() {
    let Some((content, sequence)) = take_new_content() else {
        return;
    };
    let history = take_history();
    let target = LATEST_TARGET.load(Ordering::Relaxed);
    let mut pending_jobs = Vec::new();
    let mut assigned_id = None;
    let (content, hash) = match content {
        Content::Image(mut dib) => {
            if !ENABLED_IMAGE.load(Ordering::Relaxed) {
                return;
            }
            let Some((width, height, rgb)) = imp::decode_image(&mut dib) else {
                return;
            };
            let hash = image_fingerprint(width, height, &rgb);
            if just_consumed(hash) {
                return;
            }
            if let Some(record) = take_matching(hash) {
                handle_matching(record, sequence, history);
                return;
            }
            if history {
                return;
            }
            if duplicate(target, hash) {
                return;
            }
            let Some(bytes) = encode_png(width, height, &rgb) else {
                return;
            };
            let store = AttachmentStore::load();
            let Ok(key) = store.import_bytes(&bytes, "image.png") else {
                return;
            };
            let src = format!("attachment://{key}");
            (
                AutoContent::Image(src),
                hash,
            )
        }
        Content::Text(text) => {
            if !ENABLED_TEXT.load(Ordering::Relaxed)
                || text.trim().is_empty()
                || crate::hotkeys::foreground_pid() == std::process::id()
            {
                return;
            }
            let hash = text_fingerprint(&text);
            if just_consumed(hash) {
                return;
            }
            if let Some(record) = take_matching(hash) {
                handle_matching(record, sequence, history);
                return;
            }
            if history {
                return;
            }
            if duplicate(target, hash) {
                return;
            }
            (AutoContent::Text(text), hash)
        }
        Content::Files(paths) => {
            if !ENABLED_FILE.load(Ordering::Relaxed) {
                return;
            }
            let hash = files_fingerprint(&paths);
            if just_consumed(hash) {
                return;
            }
            if let Some(record) = take_matching(hash) {
                handle_matching(record, sequence, history);
                return;
            }
            if history {
                return;
            }
            if duplicate(target, hash) {
                return;
            }
            let prepared: Vec<_> = paths
                .iter()
                .filter_map(|path| prepare_import(path, true).ok())
                .collect();
            if prepared.is_empty() {
                return;
            }
            let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            assigned_id = Some(id);
            let store = AttachmentStore::load();
            let mut items = Vec::new();
            for (index, prepared) in prepared.into_iter().enumerate() {
                if prepared.reference {
                    if let Ok(media) = link_media(&store, &prepared) {
                        items.push(media);
                    }
                    continue;
                }
                // 复制的文件先显示文件名占位；后台导入完成后按 token 回填
                let token = format!("pending/{id}/{index}");
                items.push(Media::File {
                    file: token.clone(),
                    name: prepared.name.clone(),
                    mime: prepared.mime.clone(),
                    size: prepared.size,
                });
                pending_jobs.push((token, prepared));
            }
            if items.is_empty() {
                return;
            }
            (AutoContent::Media(items), hash)
        }
    };
    let id = assigned_id.unwrap_or_else(|| NEXT_ID.fetch_add(1, Ordering::Relaxed));
    remember(id, hash, sequence, target);
    EVENTS.lock().unwrap().push(AutoAddEvent::Add {
        target,
        id,
        content,
    });
    wake();
    if !pending_jobs.is_empty() {
        let cache_dir = AttachmentStore::load().cache_dir().to_path_buf();
        crate::attachments::spawn_background_imports(target, pending_jobs, cache_dir);
    }
}

fn take_new_content() -> Option<(Content, u32)> {
    let _guard = crate::clipboard::io_lock();
    let sequence = imp::sequence();
    let previous = LAST_SEQ.swap(sequence, Ordering::Relaxed);
    if !READY.swap(true, Ordering::Relaxed)
        || sequence == previous
        || sequence == crate::clipboard::written_sequence()
    {
        return None;
    }
    if !ENABLED_IMAGE.load(Ordering::Relaxed)
        && !ENABLED_TEXT.load(Ordering::Relaxed)
        && !ENABLED_FILE.load(Ordering::Relaxed)
    {
        return None;
    }
    let content = read_content()?;
    let current = imp::sequence();
    LAST_SEQ.store(current, Ordering::Relaxed);
    Some((content, current))
}

/// 便笺端撤回某个自动条目后调用：丢弃对应记录，
/// 并让该内容短时间内不会因为仍在剪贴板而被重新自动添加。
pub fn forget(id: u64) {
    let record = {
        let mut records = RECORDS.lock().unwrap();
        let Some(index) = records.iter().position(|record| record.id == id) else {
            return;
        };
        records.remove(index)
    };
    *JUST_CONSUMED.lock().unwrap() = Some((record.hash, Instant::now()));
    let mut last = LAST_CONTENT.lock().unwrap();
    if last.as_ref().is_some_and(|(target, hash)| {
        *target == record.target && *hash == record.hash
    }) {
        *last = None;
    }
}

pub fn consume_on_paste() {
    if !RECORDS.lock().unwrap().iter().any(|record| record.active) {
        return;
    }
    let _guard = crate::clipboard::io_lock();
    let sequence = imp::sequence();
    if sequence != 0
        && (sequence == LAST_CONSUMED_SEQ.load(Ordering::Relaxed)
            || sequence == crate::clipboard::written_sequence())
    {
        return;
    }
    let quick = {
        let records = RECORDS.lock().unwrap();
        records
            .iter()
            .rposition(|record| record.active && record.sequence == sequence)
    };
    let index = match quick {
        Some(index) => Some(index),
        None => {
            let Some(mut content) = read_content() else {
                return;
            };
            LAST_SEQ.store(imp::sequence(), Ordering::Relaxed);
            let hash = match &mut content {
                Content::Image(dib) => imp::decode_image(dib)
                    .map(|(w, h, rgb)| image_fingerprint(w, h, &rgb))
                    .unwrap_or_else(|| fingerprint(dib)),
                Content::Text(text) => text_fingerprint(text),
                Content::Files(paths) => files_fingerprint(paths),
            };
            let records = RECORDS.lock().unwrap();
            records
                .iter()
                .rposition(|record| record.active && record.hash == hash)
        }
    };
    let Some(index) = index else { return };
    let record = {
        let mut records = RECORDS.lock().unwrap();
        if index >= records.len() {
            return;
        }
        records.remove(index)
    };
    consume_record(record, sequence);
}

fn consume_record(record: Record, sequence: u32) {
    *JUST_CONSUMED.lock().unwrap() = Some((record.hash, Instant::now()));
    if sequence != 0 {
        LAST_CONSUMED_SEQ.store(sequence, Ordering::Relaxed);
    }
    {
        let mut last = LAST_CONTENT.lock().unwrap();
        if last.as_ref().is_some_and(|(target, hash)| {
            *target == record.target && *hash == record.hash
        }) {
            *last = None;
        }
    }
    EVENTS.lock().unwrap().push(AutoAddEvent::Consume {
        target: record.target,
        id: record.id,
    });
    wake();
}

fn read_content() -> Option<Content> {
    imp::read_content()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 本应用便笺里刚按下的 Ctrl+V；只有极短时间内的这一次有效。
pub fn take_self_paste_key() -> bool {
    let at = SELF_PASTE_AT.swap(0, Ordering::SeqCst);
    let mut hit = at != 0 && now_ms().saturating_sub(at) <= 500;
    // 帧内兜底：键盘输入事件即使被 egui-winit 消费也会触发重绘，此时再查一次键状态
    let (v_down, ctrl, shift, alt, win) = imp::key_state();
    let was_down = APP_V_DOWN.swap(v_down, Ordering::SeqCst);
    if v_down && !was_down && ctrl && !shift && !alt && !win {
        hit = true;
    }
    hit
}

// 取走“刚打开过 Win+V”的标记：只对紧接着的一次剪贴板变化生效
fn take_history() -> bool {
    let now = now_ms();
    let at = HISTORY_AT.swap(0, Ordering::Relaxed);
    at != 0 && now.saturating_sub(at) < 30_000
}

fn just_consumed(hash: u64) -> bool {
    JUST_CONSUMED
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|(previous, at)| *previous == hash && at.elapsed() < Duration::from_secs(3))
}

fn take_matching(hash: u64) -> Option<Record> {
    let mut records = RECORDS.lock().unwrap();
    let index = records.iter().rposition(|record| record.hash == hash)?;
    Some(records.remove(index))
}

/// 剪贴板又出现与已有自动条目相同的内容：
/// 同一次复制内重复写入时继续可被粘贴消费；过一段时间后再复制，说明这份内容已保存，
/// 转为普通内容，后续粘贴不再删除它。
fn handle_matching(mut record: Record, sequence: u32, history: bool) {
    if history && record.active {
        consume_record(record, sequence);
        return;
    }
    if record.at.elapsed() > SAME_COPY_WINDOW {
        record.active = false;
    }
    put_back(record, sequence);
}

fn put_back(mut record: Record, sequence: u32) {
    record.sequence = sequence;
    let mut records = RECORDS.lock().unwrap();
    records.push(record);
    if records.len() > RECORD_LIMIT {
        records.remove(0);
    }
}

fn duplicate(target: u64, hash: u64) -> bool {
    let mut last = LAST_CONTENT.lock().unwrap();
    let same = last
        .as_ref()
        .is_some_and(|(previous_target, previous_hash)| {
            *previous_target == target && *previous_hash == hash
        });
    if !same {
        *last = Some((target, hash));
    }
    same
}

fn remember(id: u64, hash: u64, sequence: u32, target: u64) {
    let mut records = RECORDS.lock().unwrap();
    records.push(Record {
        id,
        hash,
        target,
        sequence,
        active: true,
        at: Instant::now(),
    });
    if records.len() > RECORD_LIMIT {
        records.remove(0);
    }
}

fn fingerprint(bytes: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

fn image_fingerprint(width: u32, height: u32, rgb: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    width.hash(&mut hasher);
    height.hash(&mut hasher);
    rgb.hash(&mut hasher);
    hasher.finish()
}

fn text_fingerprint(text: &str) -> u64 {
    fingerprint(text.replace("\r\n", "\n").replace('\r', "\n").as_bytes())
}

fn files_fingerprint(paths: &[PathBuf]) -> u64 {
    let mut hasher = DefaultHasher::new();
    "files".hash(&mut hasher);
    paths.hash(&mut hasher);
    hasher.finish()
}

fn encode_png(width: u32, height: u32, rgb: &[u8]) -> Option<Vec<u8>> {
    let image = image::RgbImage::from_raw(width, height, rgb.to_vec())?;
    let mut out = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(image)
        .write_to(&mut out, image::ImageFormat::Png)
        .ok()?;
    Some(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprints_normalize_text() {
        assert_eq!(text_fingerprint("a\r\nb\rc"), text_fingerprint("a\nb\nc"));
        assert_ne!(files_fingerprint(&[PathBuf::from("a")]), files_fingerprint(&[PathBuf::from("b")]));
    }

    #[test]
    fn recopy_settles_old_entry_but_keeps_recent_one() {
        let old = Record {
            id: 1,
            hash: 11,
            target: 1,
            sequence: 1,
            active: true,
            at: Instant::now() - Duration::from_secs(5),
        };
        handle_matching(old, 2, false);
        let records = RECORDS.lock().unwrap();
        assert_eq!(records.len(), 1);
        assert!(!records[0].active);
        assert_eq!(records[0].sequence, 2);
        drop(records);
        RECORDS.lock().unwrap().clear();

        let recent = Record {
            id: 2,
            hash: 12,
            target: 1,
            sequence: 3,
            active: true,
            at: Instant::now(),
        };
        handle_matching(recent, 4, false);
        let records = RECORDS.lock().unwrap();
        assert!(records[0].active);
        assert_eq!(records[0].sequence, 4);
        drop(records);
        RECORDS.lock().unwrap().clear();
    }

    #[test]
    fn forget_drops_record_and_blocks_readd() {
        remember(42, 7, 1, 1);
        *LAST_CONTENT.lock().unwrap() = Some((1, 7));
        forget(42);
        let records = RECORDS.lock().unwrap();
        assert!(!records.iter().any(|record| record.id == 42));
        drop(records);
        assert!(LAST_CONTENT.lock().unwrap().is_none());
        assert!(just_consumed(7));
        forget(43);
    }
}
