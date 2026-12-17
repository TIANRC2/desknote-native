//! System clipboard formats shared with the Tauri version:
//! CF_HDROP (file list), CF_HTML (formatted fragment) and CF_UNICODETEXT.

use std::fs;
use std::io::Read;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread::sleep;
use std::time::Duration;

use base64::Engine;
use egui_richedit::Clipboard;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};

use crate::attachments::{AttachmentStore, mime_of};
use crate::document::{Cell, Media, parse_html};

const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;

static IO: Mutex<()> = Mutex::new(());
static WRITTEN_SEQ: AtomicU32 = AtomicU32::new(0);
static LAST_COMPLETE: AtomicBool = AtomicBool::new(true);

pub(crate) fn io_lock() -> std::sync::MutexGuard<'static, ()> {
    IO.lock().unwrap_or_else(|error| error.into_inner())
}

pub(crate) fn written_sequence() -> u32 {
    WRITTEN_SEQ.load(Ordering::Relaxed)
}

pub(crate) fn last_write_complete() -> bool {
    LAST_COMPLETE.load(Ordering::Relaxed)
}

#[derive(Clone, Debug, PartialEq)]
pub struct ClipFile {
    pub name: String,
    pub file: String,
}

/// One step of a multi-step paste, produced in document order at copy time.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClipboardSegment {
    pub html: String,
    pub text: String,
    pub images: Vec<String>,
    pub files: Vec<ClipFile>,
    pub end: bool,
}

pub struct SystemClipboard;

pub static SYSTEM_CLIPBOARD: SystemClipboard = SystemClipboard;

impl Clipboard for SystemClipboard {
    fn put(&self, _ctx: &eframe::egui::Context, text: &str, html: Option<&str>) {
        let text = text.replace('\u{FFFC}', "");
        let Some(html) = html else {
            LAST_COMPLETE.store(true, Ordering::Relaxed);
            if let Err(error) = write_formats("", &text, &[], &[], &[]) {
                eprintln!("write clipboard failed: {error}");
            }
            return;
        };
        match write_selection(&text, html) {
            Ok(true) => {}
            Ok(false) => crate::hud::status("有附件不可用，未完整复制"),
            Err(error) => {
                eprintln!("write clipboard failed: {error}");
                crate::hud::status(&format!("复制失败：{error}"));
            }
        }
    }

    fn html(&self) -> Option<String> {
        read_html()
    }
}

/// Write rich HTML plus its plain-text fallback and remember it in clipboard history.
/// Returns false when some image/attachment could not be materialized, meaning the
/// clipboard contains only a partial copy.
pub fn write_selection(text: &str, html: &str) -> Result<bool, String> {
    let text = text.replace('\u{FFFC}', "");
    let (images, files) = collect_media(html);
    let segments = crate::document::segments_from_html(html);
    let store = AttachmentStore::load();
    let complete = write_clipboard(&store, html, &text, &images, &files)?;
    crate::history::remember(html, &text, &images, &files, &segments);
    Ok(complete)
}

/// Copy a single viewer image through the same file-list + HTML pipeline as selection copy.
pub fn copy_image(src: &str) -> Result<(), String> {
    let escaped = src.replace('"', "&quot;");
    let html = format!("<p><img src=\"{escaped}\" alt=\"\"></p>");
    if !write_selection("", &html)? {
        return Err("图片没有完整写入剪贴板".to_string());
    }
    Ok(())
}

fn collect_media(html: &str) -> (Vec<String>, Vec<ClipFile>) {
    let mut images = Vec::new();
    let mut files = Vec::new();
    for paragraph in parse_html(html) {
        for cell in paragraph.cells {
            match cell {
                Cell::Media(Media::Image { src, .. }, _) => images.push(src),
                Cell::Media(Media::File { file, name, .. }, _) => {
                    files.push(ClipFile { name, file })
                }
                Cell::Text(..) => {}
            }
        }
    }
    (images, files)
}

pub fn clip_dir() -> PathBuf {
    std::env::temp_dir().join("desknote-clip")
}

pub fn write_clipboard(
    store: &AttachmentStore,
    html: &str,
    text: &str,
    images: &[String],
    files: &[ClipFile],
) -> Result<bool, String> {
    write_clipboard_in(store, &clip_dir(), html, text, images, files)
}

pub fn write_clipboard_in(
    store: &AttachmentStore,
    dir: &Path,
    html: &str,
    text: &str,
    images: &[String],
    files: &[ClipFile],
) -> Result<bool, String> {
    let needs_temp =
        !images.is_empty() || files.iter().any(|file| !crate::attachments::is_link_key(&file.file));
    let prepared = if needs_temp {
        let _ = fs::remove_dir_all(dir);
        fs::create_dir_all(dir).is_ok()
    } else {
        false
    };
    let image_paths = if prepared {
        images
            .iter()
            .enumerate()
            .map(|(index, src)| write_image(store, src, dir, index))
            .collect()
    } else {
        vec![None; images.len()]
    };
    let file_paths = write_files(store, files, prepared.then_some(dir));
    let complete = image_paths.iter().all(Option::is_some) && file_paths.len() == files.len();
    LAST_COMPLETE.store(complete, Ordering::Relaxed);
    write_formats(html, text, images, &image_paths, &file_paths)?;
    Ok(complete)
}

fn write_formats(
    html: &str,
    text: &str,
    images: &[String],
    image_paths: &[Option<PathBuf>],
    file_paths: &[PathBuf],
) -> Result<(), String> {
    let _guard = io_lock();
    let text = text.replace("\r\n", "\n").replace('\n', "\r\n");
    let paths: Vec<PathBuf> = image_paths
        .iter()
        .flatten()
        .cloned()
        .chain(file_paths.iter().cloned())
        .collect();

    unsafe {
        open_clipboard()?;
        let result = (|| -> Result<(), String> {
            EmptyClipboard().map_err(|e| e.to_string())?;
            if !paths.is_empty() {
                set_bytes(CF_HDROP, &build_dropfiles(&paths))?;
            }
            if !text.is_empty() {
                set_bytes(CF_UNICODETEXT, &utf16_bytes(&text))?;
            }
            if !html.trim().is_empty() {
                let payload = build_html_payload(&localize_images(html, images, image_paths));
                let format = register_format("HTML Format")?;
                set_bytes(format, payload.as_bytes())?;
            }
            Ok(())
        })();
        let _ = CloseClipboard();
        if result.is_ok() {
            WRITTEN_SEQ.store(GetClipboardSequenceNumber(), Ordering::Relaxed);
        }
        result
    }
}

fn write_image(
    store: &AttachmentStore,
    src: &str,
    dir: &Path,
    index: usize,
) -> Option<PathBuf> {
    let path = |ext: &str| dir.join(format!("{:02}.{}", index + 1, ext));
    if let Some(rest) = src.strip_prefix("attachment://") {
        let source = store.resolve_key(rest)?;
        let mime = head_mime(&source)?;
        let path = path(image_ext(&mime));
        fs::copy(&source, &path).ok()?;
        return Some(path);
    }
    if let Some((mime, bytes)) = parse_data_url(src) {
        let path = path(image_ext(mime));
        fs::write(&path, bytes).ok()?;
        return Some(path);
    }
    None
}

fn head_mime(path: &Path) -> Option<String> {
    let mut file = fs::File::open(path).ok()?;
    let mut head = [0u8; 1024];
    let read = file.read(&mut head).ok()?;
    Some(mime_of(&head[..read], ""))
}

fn image_ext(mime: &str) -> &'static str {
    match mime {
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "image/bmp" => "bmp",
        "image/svg+xml" => "svg",
        "image/avif" => "avif",
        _ => "png",
    }
}

fn write_files(store: &AttachmentStore, files: &[ClipFile], dir: Option<&Path>) -> Vec<PathBuf> {
    files
        .iter()
        .filter_map(|file| {
            if crate::attachments::is_link_key(&file.file) {
                return store.resolve_key(&file.file);
            }
            let dir = dir?;
            let source = store.resolve_key(&file.file)?;
            let path = unique_path(dir, &file.name);
            fs::copy(source, &path).ok()?;
            Some(path)
        })
        .collect()
}

pub(crate) fn safe_file_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_control() || r#"<>:"/\|?*"#.contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let cleaned = cleaned.trim_matches(|c| c == ' ' || c == '.').to_string();
    if cleaned.is_empty() {
        "file".to_string()
    } else {
        cleaned
    }
}

fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let name = safe_file_name(name);
    let path = dir.join(&name);
    if !path.exists() {
        return path;
    }
    let (stem, ext) = match name.rfind('.') {
        Some(index) if index > 0 => (&name[..index], &name[index..]),
        _ => (name.as_str(), ""),
    };
    let mut number = 2;
    loop {
        let path = dir.join(format!("{stem} ({number}){ext}"));
        if !path.exists() {
            return path;
        }
        number += 1;
    }
}

fn localize_images(html: &str, images: &[String], paths: &[Option<PathBuf>]) -> String {
    let mut out = html.to_string();
    for (src, path) in images.iter().zip(paths) {
        if let Some(path) = path {
            out = out.replacen(src.as_str(), &file_url(path), 1);
        }
    }
    out
}

fn file_url(path: &Path) -> String {
    let mut out = String::from("file:///");
    for byte in path.to_string_lossy().replace('\\', "/").bytes() {
        if byte == b' ' || !byte.is_ascii() {
            out.push_str(&format!("%{byte:02X}"));
        } else {
            out.push(byte as char);
        }
    }
    out
}

pub fn parse_data_url(src: &str) -> Option<(&str, Vec<u8>)> {
    let rest = src.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    let mime = meta.strip_suffix(";base64")?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .ok()?;
    Some((mime, bytes))
}

#[repr(C)]
struct DropFiles {
    p_files: u32,
    pt_x: i32,
    pt_y: i32,
    f_nc: i32,
    f_wide: i32,
}

fn build_dropfiles(paths: &[PathBuf]) -> Vec<u8> {
    let header = DropFiles {
        p_files: std::mem::size_of::<DropFiles>() as u32,
        pt_x: 0,
        pt_y: 0,
        f_nc: 0,
        f_wide: 1,
    };
    let mut wide: Vec<u16> = Vec::new();
    for path in paths {
        wide.extend(path.as_os_str().encode_wide());
        wide.push(0);
    }
    wide.push(0);
    let header_bytes = unsafe {
        std::slice::from_raw_parts(
            (&header as *const DropFiles).cast::<u8>(),
            std::mem::size_of::<DropFiles>(),
        )
    };
    let path_bytes =
        unsafe { std::slice::from_raw_parts(wide.as_ptr().cast::<u8>(), wide.len() * 2) };
    let mut out = Vec::with_capacity(header_bytes.len() + path_bytes.len());
    out.extend_from_slice(header_bytes);
    out.extend_from_slice(path_bytes);
    out
}

fn build_html_payload(fragment: &str) -> String {
    let prefix = "<html><body><!--StartFragment-->";
    let suffix = "<!--EndFragment--></body></html>";
    let header_len =
        "Version:0.9\r\nStartHTML:0000000000\r\nEndHTML:0000000000\r\nStartFragment:0000000000\r\nEndFragment:0000000000\r\n"
            .len();
    let start_html = header_len;
    let start_fragment = start_html + prefix.len();
    let end_fragment = start_fragment + fragment.len();
    let end_html = end_fragment + suffix.len();
    let header = format!(
        "Version:0.9\r\nStartHTML:{start_html:010}\r\nEndHTML:{end_html:010}\r\nStartFragment:{start_fragment:010}\r\nEndFragment:{end_fragment:010}\r\n"
    );
    debug_assert_eq!(header.len(), start_html);
    format!("{header}{prefix}{fragment}{suffix}")
}

fn read_html() -> Option<String> {
    let _guard = io_lock();
    let format = register_format("HTML Format").ok()?;
    unsafe {
        open_clipboard().ok()?;
        let result = (|| -> Option<String> {
            let handle = GetClipboardData(format).ok()?;
            let handle = HGLOBAL(handle.0);
            let size = GlobalSize(handle);
            let pointer = GlobalLock(handle);
            if pointer.is_null() || size == 0 {
                return None;
            }
            let bytes = std::slice::from_raw_parts(pointer.cast::<u8>(), size);
            let text = String::from_utf8_lossy(bytes).into_owned();
            let _ = GlobalUnlock(handle);
            extract_html_fragment(&text)
        })();
        let _ = CloseClipboard();
        result
    }
}

fn extract_html_fragment(payload: &str) -> Option<String> {
    let offset = |name: &str| -> Option<usize> {
        payload.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            (key == name).then(|| value.trim().parse::<usize>().ok())?
        })
    };
    let start = offset("StartFragment")?;
    let end = offset("EndFragment")?;
    payload.get(start..end).map(str::to_string)
}

fn utf16_bytes(value: &str) -> Vec<u8> {
    let mut wide: Vec<u16> = value.encode_utf16().collect();
    wide.push(0);
    unsafe { std::slice::from_raw_parts(wide.as_ptr().cast::<u8>(), wide.len() * 2).to_vec() }
}

fn register_format(name: &str) -> Result<u32, String> {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let format = unsafe { RegisterClipboardFormatW(PCWSTR::from_raw(wide.as_ptr())) };
    if format == 0 {
        Err("无法注册剪贴板格式".to_string())
    } else {
        Ok(format)
    }
}

fn open_clipboard() -> Result<(), String> {
    for _ in 0..10 {
        if unsafe { OpenClipboard(None) }.is_ok() {
            return Ok(());
        }
        sleep(Duration::from_millis(20));
    }
    Err("剪贴板正被其他程序占用".to_string())
}

unsafe fn set_bytes(format: u32, bytes: &[u8]) -> Result<(), String> {
    let handle: HGLOBAL = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1)) }
        .map_err(|error| error.to_string())?;
    let pointer = unsafe { GlobalLock(handle) };
    if pointer.is_null() {
        return Err("无法锁定剪贴板内存".to_string());
    }
    if !bytes.is_empty() {
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), pointer.cast::<u8>(), bytes.len());
        }
    }
    let _ = unsafe { GlobalUnlock(handle) };
    unsafe { SetClipboardData(format, Some(HANDLE(handle.0))) }
        .map_err(|error| error.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_payload_offsets_are_correct() {
        let fragment = "<p>hi <strong>there</strong></p>";
        let payload = build_html_payload(fragment);
        let offset = |name: &str| -> usize {
            payload
                .lines()
                .find(|line| line.starts_with(name))
                .unwrap()
                .split_once(':')
                .unwrap()
                .1
                .parse()
                .unwrap()
        };
        assert_eq!(&payload[offset("StartFragment")..offset("EndFragment")], fragment);
        assert_eq!(extract_html_fragment(&payload).as_deref(), Some(fragment));
    }

    #[test]
    fn dropfiles_marks_wide_and_terminates_paths() {
        let bytes = build_dropfiles(&[PathBuf::from(r"C:\Temp\01.png")]);
        assert_eq!(u32::from_le_bytes(bytes[0..4].try_into().unwrap()), 20);
        assert_eq!(i32::from_le_bytes(bytes[16..20].try_into().unwrap()), 1);
        assert_eq!(
            bytes.len(),
            20 + (r"C:\Temp\01.png".encode_utf16().count() + 2) * 2
        );
    }

    #[test]
    fn temp_file_names_are_safe_and_unique() {
        let dir = std::env::temp_dir().join("desknote-native-clip-name-test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let first = unique_path(&dir, r"..\报告.pdf");
        assert_eq!(first.file_name().unwrap(), "报告.pdf");
        fs::write(&first, b"a").unwrap();
        let second = unique_path(&dir, "报告.pdf");
        assert_eq!(second.file_name().unwrap(), "报告 (2).pdf");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn collects_images_and_files_from_html() {
        let html = concat!(
            "<p>a<img src=\"attachment://0123456789abcdef\">",
            "<span class=\"note-file\" data-file=\"fedcba9876543210\" data-name=\"a.log\">a.log</span></p>"
        );
        let (images, files) = collect_media(html);
        assert_eq!(images, vec!["attachment://0123456789abcdef".to_string()]);
        assert_eq!(
            files,
            vec![ClipFile {
                name: "a.log".to_string(),
                file: "fedcba9876543210".to_string()
            }]
        );
    }
}
