//! Auto-add copied screenshots/text/files into the latest note and remove
//! entries once that clipboard content is pasted somewhere.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{HGLOBAL, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::DataExchange::{
    CloseClipboard, GetClipboardData, GetClipboardSequenceNumber, IsClipboardFormatAvailable,
    OpenClipboard,
};
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VIRTUAL_KEY, VK_C, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
    VK_SNAPSHOT, VK_V,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, KBDLLHOOKSTRUCT, LLKHF_INJECTED, MSG,
    SetWindowsHookExW, TranslateMessage, WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN,
    WM_SYSKEYUP,
};

use crate::attachments::{prepare_import, link_media, AttachmentStore};
use crate::document::Media;
use crate::settings;

const CF_DIB: u32 = 8;
const CF_DIBV5: u32 = 17;
const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;
const RECORD_LIMIT: usize = 20;

static ENABLED_IMAGE: AtomicBool = AtomicBool::new(true);
static ENABLED_TEXT: AtomicBool = AtomicBool::new(true);
static ENABLED_FILE: AtomicBool = AtomicBool::new(true);
static LAST_SEQ: AtomicU32 = AtomicU32::new(0);
static READY: AtomicBool = AtomicBool::new(false);
static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static LATEST_TARGET: AtomicU64 = AtomicU64::new(1);
static PASTE_PENDING: AtomicBool = AtomicBool::new(false);
static SELF_PASTE_AT: AtomicU64 = AtomicU64::new(0);
static V_DOWN: AtomicBool = AtomicBool::new(false);
static APP_V_DOWN: AtomicBool = AtomicBool::new(false);
static CTRL_DOWN: AtomicBool = AtomicBool::new(false);
static SHIFT_DOWN: AtomicBool = AtomicBool::new(false);
static ALT_DOWN: AtomicBool = AtomicBool::new(false);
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
    reload_settings();
    *CTX.lock().unwrap() = Some(ctx.clone());
    install_paste_hook(ctx.clone());
    std::thread::spawn(move || loop {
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
        sleep(Duration::from_millis(50));
    });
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
            let Some((width, height, rgb)) = decode_dib(&mut dib) else {
                return;
            };
            let hash = image_fingerprint(width, height, rgb);
            if just_consumed(hash) {
                return;
            }
            if let Some(record) = take_matching(hash) {
                if history {
                    consume_record(record, sequence);
                } else {
                    put_back(record, sequence);
                }
                return;
            }
            if history {
                return;
            }
            if duplicate(target, hash) {
                return;
            }
            let Some(bytes) = encode_png(width, height, rgb) else {
                return;
            };
            let store = AttachmentStore::load();
            let Ok(key) = store.import_bytes(&bytes) else {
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
                if history {
                    consume_record(record, sequence);
                } else {
                    put_back(record, sequence);
                }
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
                if history {
                    consume_record(record, sequence);
                } else {
                    put_back(record, sequence);
                }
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
    let sequence = unsafe { GetClipboardSequenceNumber() };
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
    let current = unsafe { GetClipboardSequenceNumber() };
    LAST_SEQ.store(current, Ordering::Relaxed);
    Some((content, current))
}

fn consume_on_paste() {
    if RECORDS.lock().unwrap().is_empty() {
        return;
    }
    let _guard = crate::clipboard::io_lock();
    let sequence = unsafe { GetClipboardSequenceNumber() };
    if sequence != 0 && sequence == LAST_CONSUMED_SEQ.load(Ordering::Relaxed) {
        return;
    }
    let quick = {
        let records = RECORDS.lock().unwrap();
        records.iter().rposition(|record| record.sequence == sequence)
    };
    let index = match quick {
        Some(index) => Some(index),
        None => {
            let Some(mut content) = read_content() else {
                return;
            };
            LAST_SEQ.store(unsafe { GetClipboardSequenceNumber() }, Ordering::Relaxed);
            let hash = match &mut content {
                Content::Image(dib) => decode_dib(dib)
                    .map(|(w, h, rgb)| image_fingerprint(w, h, rgb))
                    .unwrap_or_else(|| fingerprint(dib)),
                Content::Text(text) => text_fingerprint(text),
                Content::Files(paths) => files_fingerprint(paths),
            };
            let records = RECORDS.lock().unwrap();
            records.iter().rposition(|record| record.hash == hash)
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
    unsafe { OpenClipboard(None) }.ok()?;
    let result = (|| {
        let image = if unsafe { IsClipboardFormatAvailable(CF_DIB) }.is_ok() {
            Some(CF_DIB)
        } else if unsafe { IsClipboardFormatAvailable(CF_DIBV5) }.is_ok() {
            Some(CF_DIBV5)
        } else {
            None
        };
        if let Some(format) = image {
            return read_handle(format).map(Content::Image);
        }
        if unsafe { IsClipboardFormatAvailable(CF_HDROP) }.is_ok() {
            return read_handle(CF_HDROP)
                .and_then(|bytes| decode_dropfiles(&bytes))
                .map(Content::Files);
        }
        if unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT) }.is_ok() {
            return read_handle(CF_UNICODETEXT).map(|bytes| Content::Text(decode_text(&bytes)));
        }
        None
    })();
    let _ = unsafe { CloseClipboard() };
    result
}

fn read_handle(format: u32) -> Option<Vec<u8>> {
    let handle = unsafe { GetClipboardData(format) }.ok()?;
    let hglobal = HGLOBAL(handle.0);
    let pointer = unsafe { GlobalLock(hglobal) };
    if pointer.is_null() {
        return None;
    }
    let bytes =
        unsafe { std::slice::from_raw_parts(pointer.cast::<u8>(), GlobalSize(hglobal)) }.to_vec();
    let _ = unsafe { GlobalUnlock(hglobal) };
    Some(bytes)
}

fn decode_text(bytes: &[u8]) -> String {
    let wide: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .take_while(|&unit| unit != 0)
        .collect();
    String::from_utf16_lossy(&wide)
        .replace("\r\n", "\n")
        .replace('\r', "\n")
}

fn decode_dropfiles(bytes: &[u8]) -> Option<Vec<PathBuf>> {
    let u32_at = |offset: usize| -> Option<u32> {
        Some(u32::from_le_bytes(
            bytes.get(offset..offset + 4)?.try_into().ok()?,
        ))
    };
    let header = u32_at(0)? as usize;
    let wide = u32_at(16)? != 0;
    let data = bytes.get(header..)?;
    let mut paths = Vec::new();
    if wide {
        let units: Vec<u16> = data
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        for part in units.split(|&unit| unit == 0) {
            if part.is_empty() {
                break;
            }
            paths.push(PathBuf::from(String::from_utf16_lossy(part)));
        }
    } else {
        for part in data.split(|&byte| byte == 0) {
            if part.is_empty() {
                break;
            }
            paths.push(PathBuf::from(String::from_utf8_lossy(part).into_owned()));
        }
    }
    (!paths.is_empty()).then_some(paths)
}

fn install_paste_hook(ctx: eframe::egui::Context) {
    std::thread::spawn(move || unsafe {
        let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(paste_hook), None, 0);
        if hook.is_err() {
            return;
        }
        let mut msg = MSG::default();
        loop {
            let result = GetMessageW(&mut msg, None, 0, 0);
            if result.0 <= 0 {
                break;
            }
            let _ = TranslateMessage(&msg);
            let _ = DispatchMessageW(&msg);
        }
        drop(ctx);
    });
}

unsafe extern "system" fn paste_hook(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code >= 0 {
        let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let message = wparam.0 as u32;
        let down = message == WM_KEYDOWN || message == WM_SYSKEYDOWN;
        let up = message == WM_KEYUP || message == WM_SYSKEYUP;
        let vk = info.vkCode;
        let injected = info.flags.0 & LLKHF_INJECTED.0 != 0;
        // 钩子回调里直接跟踪修饰键，比在某次按键回调中查询异步键状态可靠
        match vk {
            0xA2 | 0xA3 | 0x11 => CTRL_DOWN.store(down, Ordering::Relaxed),
            0xA0 | 0xA1 | 0x10 => SHIFT_DOWN.store(down, Ordering::Relaxed),
            0xA4 | 0xA5 | 0x12 => ALT_DOWN.store(down, Ordering::Relaxed),
            0x5B | 0x5C => WIN_DOWN.store(down, Ordering::Relaxed),
            _ => {}
        }
        let ctrl = CTRL_DOWN.load(Ordering::Relaxed);
        let shift = SHIFT_DOWN.load(Ordering::Relaxed);
        let alt = ALT_DOWN.load(Ordering::Relaxed);
        let win = WIN_DOWN.load(Ordering::Relaxed);
        if vk == VK_V.0 as u32 {
            if down {
                let first = !V_DOWN.swap(true, Ordering::SeqCst);
                if !injected {
                    // Win+V 打开剪贴板历史：之后的历史粘贴没有 Ctrl+V
                    if win && !ctrl && !alt {
                        HISTORY_AT.store(now_ms(), Ordering::Relaxed);
                    }
                    if first && ctrl && !shift && !alt && !win {
                        PASTE_PENDING.store(true, Ordering::SeqCst);
                        if crate::hotkeys::foreground_pid() == std::process::id() {
                            SELF_PASTE_AT.store(now_ms(), Ordering::Relaxed);
                        }
                    }
                }
            } else if up {
                V_DOWN.store(false, Ordering::SeqCst);
            }
        }
        // 打开 Win+V 又取消后紧接着复制/截图：这次变化是新内容，不是历史粘贴
        if down && (vk == VK_C.0 as u32 || vk == VK_SNAPSHOT.0 as u32) && !injected {
            if vk == VK_SNAPSHOT.0 as u32 || (ctrl && !alt && !win) {
                HISTORY_AT.store(0, Ordering::Relaxed);
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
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
    let v_state = unsafe { GetAsyncKeyState(VK_V.0 as i32) };
    let v_down = v_state < 0;
    let was_down = APP_V_DOWN.swap(v_down, Ordering::SeqCst);
    let ctrl = key_down(VK_CONTROL);
    let shift = key_down(VK_SHIFT);
    let alt = key_down(VK_MENU);
    let win = key_down(VK_LWIN) || key_down(VK_RWIN);
    if v_down && !was_down && ctrl && !shift && !alt && !win {
        hit = true;
    }
    hit
}

fn key_down(key: VIRTUAL_KEY) -> bool {
    unsafe { GetAsyncKeyState(key.0 as i32) < 0 }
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

fn decode_dib(dib: &mut [u8]) -> Option<(u32, u32, &[u8])> {
    if dib.len() < 40 {
        return None;
    }
    let u16_at = |offset: usize| -> Option<u16> {
        Some(u16::from_le_bytes(
            dib.get(offset..offset + 2)?.try_into().ok()?,
        ))
    };
    let u32_at = |offset: usize| -> Option<u32> {
        Some(u32::from_le_bytes(
            dib.get(offset..offset + 4)?.try_into().ok()?,
        ))
    };
    let i32_at = |offset: usize| -> Option<i32> {
        Some(i32::from_le_bytes(
            dib.get(offset..offset + 4)?.try_into().ok()?,
        ))
    };
    let header = u32_at(0)? as usize;
    let width = i32_at(4)?;
    let raw_height = i32_at(8)?;
    let bits = u16_at(14)?;
    let compression = u32_at(16)?;
    if header < 40 || header > dib.len() || width <= 0 || raw_height == 0 {
        return None;
    }
    if bits != 24 && bits != 32 {
        return None;
    }
    let top_down = raw_height < 0;
    let height = raw_height.unsigned_abs();
    let width = width as u32;
    let mut start = header;
    let masks = match compression {
        0 => None,
        3 | 6 => {
            let count = if compression == 6 { 4 } else { 3 };
            let offset = if header >= 52 { 40 } else { header };
            if header == 40 {
                start += count * 4;
            }
            Some((u32_at(offset)?, u32_at(offset + 4)?, u32_at(offset + 8)?))
        }
        _ => return None,
    };
    if masks.is_some() && bits != 32 {
        return None;
    }
    let stride = ((width as usize * bits as usize + 31) / 32) * 4;
    let end = start.checked_add(stride.checked_mul(height as usize)?)?;
    if end > dib.len() {
        return None;
    }
    if !top_down {
        for y in 0..height as usize / 2 {
            let (front, back) = dib[start..end].split_at_mut((height as usize - 1 - y) * stride);
            front[y * stride..][..stride].swap_with_slice(&mut back[..stride]);
        }
    }
    for y in 0..height as usize {
        let row = start + y * stride;
        for x in 0..width as usize {
            let pixel = &dib[row + x * (bits as usize / 8)..];
            let (r, g, b) = match masks {
                Some((red, green, blue)) => {
                    let value = u32::from_le_bytes(pixel[..4].try_into().ok()?);
                    (
                        channel(value, red),
                        channel(value, green),
                        channel(value, blue),
                    )
                }
                None => (pixel[2], pixel[1], pixel[0]),
            };
            let out = (y * width as usize + x) * 3;
            dib[out] = r;
            dib[out + 1] = g;
            dib[out + 2] = b;
        }
    }
    Some((width, height, &dib[..width as usize * height as usize * 3]))
}

fn channel(value: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let max = mask >> shift;
    (((value & mask) >> shift) * 255 / max) as u8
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

    fn header(width: i32, height: i32, bits: u16, compression: u32) -> Vec<u8> {
        let mut out = vec![0u8; 40];
        out[0..4].copy_from_slice(&40u32.to_le_bytes());
        out[4..8].copy_from_slice(&width.to_le_bytes());
        out[8..12].copy_from_slice(&height.to_le_bytes());
        out[12..14].copy_from_slice(&1u16.to_le_bytes());
        out[14..16].copy_from_slice(&bits.to_le_bytes());
        out[16..20].copy_from_slice(&compression.to_le_bytes());
        out
    }

    #[test]
    fn dib_decodes_and_png_round_trips() {
        let mut dib = header(2, 2, 24, 0);
        dib.extend_from_slice(&[0, 0, 255, 255, 0, 0, 0, 0]);
        dib.extend_from_slice(&[0, 255, 0, 255, 255, 255, 0, 0]);
        let (width, height, rgb) = decode_dib(&mut dib).unwrap();
        assert_eq!((width, height), (2, 2));
        assert_eq!(rgb, vec![0, 255, 0, 255, 255, 255, 255, 0, 0, 0, 0, 255]);
        let png = encode_png(width, height, rgb).unwrap();
        assert_eq!(&png[1..4], b"PNG");
        let decoded = image::load_from_memory(&png).unwrap().to_rgb8();
        assert_eq!(decoded.as_raw(), rgb);
    }

    #[test]
    fn dropfiles_yields_paths() {
        let mut bytes = vec![0u8; 20];
        bytes[0..4].copy_from_slice(&20u32.to_le_bytes());
        bytes[16..20].copy_from_slice(&1i32.to_le_bytes());
        for unit in r"C:\Temp\a.txt".encode_utf16().chain([0, 0]) {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        assert_eq!(
            decode_dropfiles(&bytes),
            Some(vec![PathBuf::from(r"C:\Temp\a.txt")])
        );
    }

    #[test]
    fn fingerprints_normalize_text() {
        assert_eq!(text_fingerprint("a\r\nb\rc"), text_fingerprint("a\nb\nc"));
        assert_ne!(files_fingerprint(&[PathBuf::from("a")]), files_fingerprint(&[PathBuf::from("b")]));
    }
}
