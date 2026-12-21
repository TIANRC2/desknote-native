//! macOS clipboard via NSPasteboard: file URLs, HTML, plain text and PNG/TIFF image data.

use std::io::Cursor;
use std::path::{Path, PathBuf};

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{
    NSPasteboard, NSPasteboardItem, NSPasteboardType, NSPasteboardTypeFileURL,
    NSPasteboardTypeHTML, NSPasteboardTypePNG, NSPasteboardTypeString, NSPasteboardTypeTIFF,
    NSPasteboardWriting,
};
use objc2_foundation::{NSArray, NSData, NSString, NSURL};


fn t_html() -> &'static NSPasteboardType {
    unsafe { NSPasteboardTypeHTML }
}
fn t_string() -> &'static NSPasteboardType {
    unsafe { NSPasteboardTypeString }
}
fn t_file_url() -> &'static NSPasteboardType {
    unsafe { NSPasteboardTypeFileURL }
}
fn t_png() -> &'static NSPasteboardType {
    unsafe { NSPasteboardTypePNG }
}
fn t_tiff() -> &'static NSPasteboardType {
    unsafe { NSPasteboardTypeTIFF }
}

pub fn current_sequence() -> u32 {
    NSPasteboard::generalPasteboard().changeCount().max(0) as u32
}

fn file_url_string(path: &Path) -> Retained<NSString> {
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    url.absoluteString()
        .unwrap_or_else(|| NSString::from_str(""))
}

fn png_bytes(path: &Path) -> Option<Vec<u8>> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp") {
        return None;
    }
    let image = image::open(path).ok()?;
    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

/// Writes one rich-text item first (if any), then one file item per image/attachment.
pub fn write_formats(
    html: &str,
    text: &str,
    images: &[String],
    image_paths: &[Option<PathBuf>],
    file_paths: &[PathBuf],
) -> Result<(), String> {
    let pasteboard = NSPasteboard::generalPasteboard();
    pasteboard.clearContents();

    let mut items: Vec<Retained<NSPasteboardItem>> = Vec::new();
    let text_item = NSPasteboardItem::new();
    let mut has_text_item = false;
    if !html.trim().is_empty() {
        let localized = super::localize_images(html, images, image_paths);
        let data = NSData::with_bytes(localized.as_bytes());
        if text_item.setData_forType(&data, t_html()) {
            has_text_item = true;
        }
    }
    if !text.is_empty() {
        let string = NSString::from_str(&text.replace("\r\n", "\n"));
        if text_item.setString_forType(&string, t_string()) {
            has_text_item = true;
        }
    }
    if has_text_item {
        items.push(text_item);
    }

    let paths = image_paths
        .iter()
        .flatten()
        .cloned()
        .chain(file_paths.iter().cloned());
    for path in paths {
        let item = NSPasteboardItem::new();
        item.setString_forType(&file_url_string(&path), t_file_url());
        // 图片额外附 PNG 数据，聊天窗口、浏览器等目标可直接当图片粘贴
        if let Some(png) = png_bytes(&path) {
            let data = NSData::with_bytes(&png);
            item.setData_forType(&data, t_png());
        }
        items.push(item);
    }
    if items.is_empty() {
        return Ok(());
    }
    let objects: Vec<&ProtocolObject<dyn NSPasteboardWriting>> = items
        .iter()
        .map(|item| ProtocolObject::from_ref(&**item))
        .collect();
    if pasteboard.writeObjects(&NSArray::from_slice(&objects)) {
        Ok(())
    } else {
        Err("写入系统剪贴板失败".to_string())
    }
}

pub fn read_html() -> Option<String> {
    let pasteboard = NSPasteboard::generalPasteboard();
    pasteboard
        .stringForType(t_html())
        .map(|string| string.to_string())
}

pub fn read_text() -> Option<String> {
    let pasteboard = NSPasteboard::generalPasteboard();
    pasteboard
        .stringForType(t_string())
        .map(|string| string.to_string())
}

fn url_path(string: &NSString) -> Option<PathBuf> {
    let url = NSURL::URLWithString(string)?;
    url.path().map(|path| PathBuf::from(path.to_string()))
}

pub fn read_files() -> Vec<PathBuf> {
    let pasteboard = NSPasteboard::generalPasteboard();
    let Some(items) = pasteboard.pasteboardItems() else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    for item in items.iter() {
        if let Some(url) = item.stringForType(t_file_url()) {
            if let Some(path) = url_path(&url) {
                paths.push(path);
            }
        }
    }
    paths
}

/// Image data on the pasteboard as PNG bytes (TIFF is converted when needed).
pub fn read_image() -> Option<Vec<u8>> {
    let pasteboard = NSPasteboard::generalPasteboard();
    if let Some(data) = pasteboard.dataForType(t_png()) {
        return Some(data.to_vec());
    }
    let data = pasteboard.dataForType(t_tiff())?;
    let image = image::load_from_memory_with_format(&data.to_vec(), image::ImageFormat::Tiff).ok()?;
    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_url_string_escapes_spaces() {
        let url = file_url_string(Path::new("/tmp/a b.txt"));
        assert_eq!(url.to_string(), "file:///tmp/a%20b.txt");
        let back = url_path(&url).unwrap();
        assert_eq!(back, PathBuf::from("/tmp/a b.txt"));
    }
}
