//! System clipboard formats shared with the Tauri version: file list,
//! HTML fragment and plain text (Win32 on Windows, NSPasteboard on macOS).

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use base64::Engine;
use egui_richedit::Clipboard;

use crate::attachments::{AttachmentStore, mime_of};
use crate::document::{Cell, Media, parse_html};

#[cfg(target_os = "windows")]
#[path = "platform/clipboard_win.rs"]
mod imp;
#[cfg(target_os = "macos")]
#[path = "platform/clipboard_mac.rs"]
mod imp;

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
    // 纯文本再带 HTML 会让 Word 走 HTML 粘贴，套用自己的段落样式产生多余缩进；
    // 只给纯文本，Word 就会按记事本同样的纯文本路径粘贴。
    let html = if is_plain_text_only(html) { "" } else { html };
    let _guard = io_lock();
    imp::write_formats(html, text, images, image_paths, file_paths)?;
    WRITTEN_SEQ.store(imp::current_sequence(), Ordering::Relaxed);
    Ok(())
}

fn is_plain_text_only(html: &str) -> bool {
    if html.contains("<p></p>") {
        return false;
    }
    let mut rest = html;
    loop {
        if let Some(after) = rest
            .strip_prefix("<p>")
            .or_else(|| rest.strip_prefix("</p>"))
            .or_else(|| rest.strip_prefix("<br>"))
        {
            rest = after;
            continue;
        }
        let Some(next) = rest.find('<') else {
            return true;
        };
        if next == 0 {
            return false;
        }
        rest = &rest[next..];
    }
}

pub(crate) fn current_sequence() -> u32 {
    imp::current_sequence()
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

fn read_html() -> Option<String> {
    imp::read_html()
}

#[cfg(target_os = "macos")]
pub(crate) fn platform_read_image() -> Option<Vec<u8>> {
    imp::read_image()
}

#[cfg(target_os = "macos")]
pub(crate) fn platform_read_files() -> Vec<PathBuf> {
    imp::read_files()
}

#[cfg(target_os = "macos")]
pub(crate) fn platform_read_text() -> Option<String> {
    imp::read_text()
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn detects_plain_text_only_html() {
        assert!(is_plain_text_only("<p>第一行</p><p>第二行</p>"));
        assert!(is_plain_text_only("<p>未闭合 &amp; 转义</p>"));
        assert!(!is_plain_text_only("<p><strong>粗体</strong></p>"));
        assert!(!is_plain_text_only("<p>a<img src=\"attachment://0123456789abcdef\"></p>"));
        assert!(!is_plain_text_only("<p>a</p><p></p><p>b</p>"));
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
