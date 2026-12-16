//! Attachment cache and image loading compatible with the Tauri/WebView2 version.
//! Content-addressed blobs live in `%LOCALAPPDATA%\com.desknote.app\files` (or
//! the configured cache directory); `attachments.json` maps `link-*` keys to
//! original file paths.

use std::collections::HashMap;
use std::fs;
use std::io::Cursor;
use std::path::PathBuf;

use base64::Engine;

const HASH_SEED: u64 = 0xcbf2_9ce4_8422_2325;
const REF_PREFIX: &str = "attachment://";

pub struct AttachmentStore {
    cache_dir: PathBuf,
    links: HashMap<String, PathBuf>,
}

impl AttachmentStore {
    pub fn load() -> Self {
        let base = app_data_dir();
        let settings = base
            .as_ref()
            .and_then(|dir| fs::read(dir.join("settings.json")).ok())
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
        let configured = settings
            .as_ref()
            .and_then(|s| s.get("desknote.cacheDir"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let cache_dir = configured
            .unwrap_or_else(|| base.clone().unwrap_or_default().join("files"));
        let links = base
            .as_ref()
            .and_then(|dir| fs::read(dir.join("attachments.json")).ok())
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .and_then(|value| value.get("links").cloned())
            .and_then(|links| links.as_object().cloned())
            .map(|map| {
                map.into_iter()
                    .filter_map(|(key, path)| Some((key, PathBuf::from(path.as_str()?))))
                    .collect()
            })
            .unwrap_or_default();
        Self { cache_dir, links }
    }

    pub fn resolve(&self, src: &str) -> Option<PathBuf> {
        let key = src.strip_prefix(REF_PREFIX)?;
        if !valid_key_text(key) {
            return None;
        }
        if let Some(path) = self.links.get(key) {
            return path.is_file().then(|| path.clone());
        }
        let path = self.cache_dir.join(key);
        path.is_file().then_some(path)
    }

    pub fn read_source(&self, src: &str) -> Result<Vec<u8>, String> {
        if let Some(rest) = src.strip_prefix("data:") {
            let (_, payload) = rest
                .split_once(',')
                .ok_or_else(|| "无效的 data URI".to_string())?;
            return base64::engine::general_purpose::STANDARD
                .decode(payload.trim())
                .map_err(|e| e.to_string());
        }
        let path = self
            .resolve(src)
            .ok_or_else(|| "找不到附件文件".to_string())?;
        fs::read(path).map_err(|e| e.to_string())
    }

    /// Decode an image source and shrink it to fit the thumbnail box (in pixels).
    pub fn load_thumbnail(
        &self,
        src: &str,
        max_width: u32,
        max_height: u32,
    ) -> Option<(image::RgbaImage, [usize; 2])> {
        let bytes = self.read_source(src).ok()?;
        let image = image::load_from_memory(&bytes).ok()?;
        let (width, height) = (image.width(), image.height());
        let thumb = if width <= max_width && height <= max_height {
            image.to_rgba8()
        } else {
            image.thumbnail(max_width, max_height).to_rgba8()
        };
        let size = [thumb.width() as usize, thumb.height() as usize];
        Some((thumb, size))
    }

    /// Store bytes by content hash, sharing blobs with the existing cache format.
    pub fn import_bytes(&self, bytes: &[u8]) -> Result<String, String> {
        fs::create_dir_all(&self.cache_dir).map_err(|e| e.to_string())?;
        let hash = content_hash(bytes);
        let mut key = hash.clone();
        let mut suffix = 1;
        loop {
            let path = self.cache_dir.join(&key);
            if path.exists() {
                let same =
                    path.is_file() && fs::read(&path).map(|stored| stored == bytes).unwrap_or(false);
                if same {
                    return Ok(key);
                }
                key = format!("{hash}-{suffix}");
                suffix += 1;
                continue;
            }
            fs::write(&path, bytes).map_err(|e| e.to_string())?;
            return Ok(key);
        }
    }
}

fn app_data_dir() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(base).join("com.desknote.app"))
}

fn is_image_bytes(bytes: &[u8]) -> bool {
    image::guess_format(bytes).is_ok()
}

pub fn mime_of(bytes: &[u8], name: &str) -> String {
    if let Ok(format) = image::guess_format(bytes) {
        return format.to_mime_type().to_string();
    }
    if bytes.starts_with(b"%PDF") {
        return "application/pdf".to_string();
    }
    match name
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .as_deref()
    {
        Some("txt") | Some("log") => "text/plain".to_string(),
        Some("json") => "application/json".to_string(),
        Some("csv") => "text/csv".to_string(),
        Some("svg") => "image/svg+xml".to_string(),
        _ => "application/octet-stream".to_string(),
    }
}

/// Import a dropped path as either an inline image or a file card.
pub fn media_from_path(
    store: &AttachmentStore,
    path: &std::path::Path,
) -> Result<crate::document::Media, String> {
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "文件".to_string());
    let is_image = is_image_bytes(&bytes);
    let mime = mime_of(&bytes, &name);
    let len = bytes.len() as u64;
    let key = store.import_bytes(&bytes)?;
    if is_image {
        Ok(crate::document::Media::Image {
            src: format!("{REF_PREFIX}{key}"),
            alt: String::new(),
        })
    } else {
        Ok(crate::document::Media::File {
            file: key,
            name,
            mime,
            size: len,
        })
    }
}

/// Encode a pasted egui image as PNG and import it as an attachment.
pub fn media_from_color_image(
    store: &AttachmentStore,
    image: &eframe::egui::ColorImage,
) -> Result<crate::document::Media, String> {
    let [width, height] = image.size;
    let mut rgba = Vec::with_capacity(width * height * 4);
    for pixel in &image.pixels {
        rgba.extend_from_slice(&pixel.to_srgba_unmultiplied());
    }
    let buffer = image::RgbaImage::from_raw(width as u32, height as u32, rgba)
        .ok_or_else(|| "图片尺寸无效".to_string())?;
    let mut cursor = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(buffer)
        .write_to(&mut cursor, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    let key = store.import_bytes(cursor.get_ref())?;
    Ok(crate::document::Media::Image {
        src: format!("{REF_PREFIX}{key}"),
        alt: String::new(),
    })
}

fn content_hash(bytes: &[u8]) -> String {
    let mut hash = HASH_SEED;
    for byte in bytes {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

pub fn valid_key_text(key: &str) -> bool {
    let (hash, suffix) = match key.split_once('-') {
        Some((hash, suffix)) => (hash, Some(suffix)),
        None => (key, None),
    };
    hash.len() == 16
        && hash.chars().all(|c| c.is_ascii_hexdigit())
        && suffix
            .map(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
            .unwrap_or(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_matches_existing_cache_format() {
        assert_eq!(content_hash(b""), "cbf29ce484222325");
        assert!(valid_key_text("0123456789abcdef"));
        assert!(valid_key_text("0123456789abcdef-2"));
        assert!(!valid_key_text("link-0123456789abcdef"));
        assert!(!valid_key_text("../0123456789abcdef"));
    }

    #[test]
    fn import_dedupes_and_thumbnail_loads() {
        let dir = std::env::temp_dir().join(format!("desknote-native-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let store = AttachmentStore {
            cache_dir: dir.clone(),
            links: HashMap::new(),
        };
        let key1 = store.import_bytes(b"hello").unwrap();
        let key2 = store.import_bytes(b"hello").unwrap();
        assert_eq!(key1, key2);
        assert!(dir.join(&key1).is_file());

        let image = image::RgbaImage::from_pixel(4, 2, image::Rgba([255, 0, 0, 255]));
        let mut cursor = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut cursor, image::ImageFormat::Png)
            .unwrap();
        let key = store.import_bytes(cursor.get_ref()).unwrap();
        let src = format!("{REF_PREFIX}{key}");
        let (thumb, size) = store.load_thumbnail(&src, 200, 128).unwrap();
        assert_eq!(size, [4, 2]);
        assert_eq!(thumb.get_pixel(0, 0).0, [255, 0, 0, 255]);
        let _ = fs::remove_dir_all(&dir);
    }
}
