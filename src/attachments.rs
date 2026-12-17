//! Attachment cache and image loading compatible with the Tauri/WebView2 version.
//! Content-addressed blobs live in `%LOCALAPPDATA%\com.desknote.app\files` (or
//! the configured cache directory); `attachments.json` maps `link-*` keys to
//! original file paths.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use base64::Engine;
use windows::core::{HSTRING, w};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

const HASH_SEED: u64 = 0xcbf2_9ce4_8422_2325;
const REF_PREFIX: &str = "attachment://";
const LINK_PREFIX: &str = "link-";

pub struct AttachmentStore {
    cache_dir: PathBuf,
    links: Mutex<HashMap<String, PathBuf>>,
    index_path: PathBuf,
    notes: BTreeMap<String, BTreeMap<String, u32>>,
}

impl AttachmentStore {
    pub fn load() -> Self {
        let base = app_data_dir();
        let settings = crate::settings::load();
        let configured = settings
            .get("desknote.cacheDir")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let cache_dir = configured
            .unwrap_or_else(|| base.clone().unwrap_or_default().join("files"));
        let index_path = base
            .as_ref()
            .map(|dir| dir.join("attachments.json"))
            .unwrap_or_default();
        let index = base
            .as_ref()
            .and_then(|dir| fs::read(dir.join("attachments.json")).ok())
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
        let links = index
            .as_ref()
            .and_then(|value| value.get("links").cloned())
            .and_then(|links| links.as_object().cloned())
            .map(|map| {
                map.into_iter()
                    .filter_map(|(key, path)| Some((key, PathBuf::from(path.as_str()?))))
                    .collect()
            })
            .unwrap_or_default();
        let notes = index
            .as_ref()
            .and_then(|value| value.get("notes").cloned())
            .and_then(|notes| notes.as_object().cloned())
            .map(|map| {
                map.into_iter()
                    .filter_map(|(note, refs)| {
                        let refs = refs.as_object()?;
                        let counts = refs
                            .iter()
                            .filter_map(|(key, count)| {
                                Some((key.clone(), count.as_u64()? as u32))
                            })
                            .collect();
                        Some((note, counts))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self {
            cache_dir,
            links: Mutex::new(links),
            index_path,
            notes,
        }
    }

    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    pub fn resolve_key(&self, key: &str) -> Option<PathBuf> {
        if !is_reference_key(key) {
            return None;
        }
        if let Some(path) = self.links.lock().unwrap().get(key).cloned() {
            return path.is_file().then_some(path);
        }
        let path = self.cache_dir.join(key);
        path.is_file().then_some(path)
    }

    pub fn resolve(&self, src: &str) -> Option<PathBuf> {
        self.resolve_key(src.strip_prefix(REF_PREFIX)?)
    }

    /// Record which attachments a saved note references, in the same index the
    /// Tauri version reads and cleans up against.
    pub fn sync_note(&mut self, note_path: &Path, html: &str) -> Result<(), String> {
        let key = note_path.to_string_lossy().replace('/', "\\").to_lowercase();
        let refs = count_refs(html);
        if self.notes.get(&key) == Some(&refs) {
            return Ok(());
        }
        if refs.is_empty() {
            self.notes.remove(&key);
        } else {
            self.notes.insert(key, refs);
        }
        self.save_index()
    }

    fn save_index(&self) -> Result<(), String> {
        let links = self.links.lock().unwrap().clone();
        self.save_index_with_links(&links)
    }

    // 去掉已经不存在的便笺；父目录也找不到时可能只是移动硬盘没插，先保留引用
    fn reconcile_notes(&mut self) -> Result<(), String> {
        let gone: Vec<String> = self
            .notes
            .keys()
            .filter(|key| note_gone(key))
            .cloned()
            .collect();
        if gone.is_empty() {
            return Ok(());
        }
        for key in gone {
            self.notes.remove(&key);
        }
        self.save_index()
    }

    fn save_index_with_links(&self, links: &HashMap<String, PathBuf>) -> Result<(), String> {
        let notes: serde_json::Map<String, serde_json::Value> = self
            .notes
            .iter()
            .map(|(note, refs)| {
                let refs: serde_json::Map<String, serde_json::Value> = refs
                    .iter()
                    .map(|(key, count)| (key.clone(), serde_json::Value::from(*count)))
                    .collect();
                (note.clone(), serde_json::Value::Object(refs))
            })
            .collect();
        let mut root = serde_json::Map::new();
        root.insert("notes".to_string(), serde_json::Value::Object(notes));
        if !links.is_empty() {
            let links: serde_json::Map<String, serde_json::Value> = links
                .iter()
                .map(|(key, path)| {
                    (
                        key.clone(),
                        serde_json::Value::String(path.to_string_lossy().into_owned()),
                    )
                })
                .collect();
            root.insert("links".to_string(), serde_json::Value::Object(links));
        }
        if let Some(parent) = self.index_path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let bytes = serde_json::to_vec(&serde_json::Value::Object(root))
            .map_err(|e| e.to_string())?;
        let temp = self.index_path.with_extension("json.tmp");
        fs::write(&temp, bytes).map_err(|e| e.to_string())?;
        fs::rename(&temp, &self.index_path).map_err(|e| e.to_string())
    }

    /// Register an original file path as `link-*` reference (reference mode).
    pub fn link_file(&self, path: &Path) -> Result<String, String> {
        if !path.is_absolute() || !path.is_file() {
            return Err("找不到原文件".to_string());
        }
        let base = format!(
            "{LINK_PREFIX}{}",
            content_hash(path.as_os_str().as_encoded_bytes())
        );
        let mut links = self.links.lock().unwrap();
        let mut key = base.clone();
        let mut suffix = 1;
        loop {
            if let Some(existing) = links.get(&key) {
                if existing == path {
                    return Ok(key);
                }
                key = format!("{base}-{suffix}");
                suffix += 1;
                continue;
            }
            links.insert(key.clone(), path.to_path_buf());
            let result = self.save_index_with_links(&links);
            if let Err(error) = result {
                links.remove(&key);
                return Err(error);
            }
            return Ok(key);
        }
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

    pub fn load_full(&self, src: &str, max_dim: u32) -> Option<(image::RgbaImage, [usize; 2])> {
        let bytes = self.read_source(src).ok()?;
        let image = image::load_from_memory(&bytes).ok()?;
        let scaled = if image.width() > max_dim || image.height() > max_dim {
            image.resize(max_dim, max_dim, image::imageops::FilterType::Triangle)
        } else {
            image
        };
        let rgba = scaled.to_rgba8();
        let size = [rgba.width() as usize, rgba.height() as usize];
        Some((rgba, size))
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
    media_from_path_inner(store, path, false)
}

pub fn media_from_path_as_file(
    store: &AttachmentStore,
    path: &std::path::Path,
) -> Result<crate::document::Media, String> {
    media_from_path_inner(store, path, true)
}

fn media_from_path_inner(
    store: &AttachmentStore,
    path: &std::path::Path,
    allow_large_image_as_file: bool,
) -> Result<crate::document::Media, String> {
    let meta = fs::metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("只能添加文件".to_string());
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "文件".to_string());
    let mut head = [0u8; 1024];
    let read = {
        use std::io::Read;
        fs::File::open(path)
            .and_then(|mut file| file.read(&mut head))
            .unwrap_or(0)
    };
    let mime = mime_of(&head[..read], &name);
    let size = meta.len();
    if crate::settings::reference_attachments() {
        let key = store.link_file(path)?;
        if mime.starts_with("image/") && (size <= 50 * 1024 * 1024 || !allow_large_image_as_file) {
            return Ok(crate::document::Media::Image {
                src: format!("{REF_PREFIX}{key}"),
                alt: String::new(),
            });
        }
        return Ok(crate::document::Media::File {
            file: key,
            name,
            mime,
            size,
        });
    }
    if size > 1024 * 1024 * 1024 {
        return Err("单独保存的附件最大 1 GB".to_string());
    }
    if size > 50 * 1024 * 1024 && mime.starts_with("image/") && !allow_large_image_as_file {
        return Err("单独保存的图片最大 50 MB".to_string());
    }
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    let key = store.import_bytes(&bytes)?;
    if mime.starts_with("image/")
        && size <= 50 * 1024 * 1024
        && is_image_bytes(&bytes)
    {
        Ok(crate::document::Media::Image {
            src: format!("{REF_PREFIX}{key}"),
            alt: String::new(),
        })
    } else {
        Ok(crate::document::Media::File {
            file: key,
            name,
            mime,
            size,
        })
    }
}

/// Copy content-addressed blobs to a new cache directory, then remove them from the old one.
pub fn migrate_cache_dir(from: &Path, to: &Path) -> Result<usize, String> {
    if same_dir(from, to) {
        return Ok(0);
    }
    fs::create_dir_all(to).map_err(|e| e.to_string())?;
    let mut moved = 0;
    if let Ok(entries) = fs::read_dir(from) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if !valid_key_text(name) {
                continue;
            }
            let dest = to.join(name);
            if dest.exists() {
                if !dest.is_file() {
                    return Err(format!("缓存位置里已有同名文件夹：{name}"));
                }
                let same = fs::read(&dest)
                    .ok()
                    .zip(fs::read(&path).ok())
                    .is_some_and(|(a, b)| a == b);
                if !same {
                    return Err(format!("目标位置已有同名但内容不同的文件：{name}"));
                }
                continue;
            }
            fs::copy(&path, &dest).map_err(|e| format!("复制缓存失败：{e}"))?;
            moved += 1;
        }
    }
    if let Ok(entries) = fs::read_dir(from) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if valid_key_text(name) {
                let _ = fs::remove_file(&path);
            }
        }
    }
    Ok(moved)
}

fn same_dir(a: &Path, b: &Path) -> bool {
    if let (Ok(a), Ok(b)) = (fs::canonicalize(a), fs::canonicalize(b)) {
        return a
            .to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy());
    }
    a.to_string_lossy()
        .replace('/', "\\")
        .eq_ignore_ascii_case(&b.to_string_lossy().replace('/', "\\"))
}

fn note_gone(key: &str) -> bool {
    let path = Path::new(key);
    if path.is_file() {
        return false;
    }
    path.parent().map(|parent| parent.exists()).unwrap_or(false)
}

/// 设置页“立即清理”：保留当前编辑器未保存附件和剪贴板历史，清掉 5 分钟前的无引用缓存。
pub fn cleanup_now(store: &mut AttachmentStore, keep: &[String]) -> Result<usize, String> {
    store.reconcile_notes()?;
    let mut referenced = BTreeSet::new();
    for refs in store.notes.values() {
        referenced.extend(refs.keys().cloned());
    }
    referenced.extend(keep.iter().cloned());
    Ok(cleanup_files(store, &referenced, Some(Duration::from_secs(300))))
}

/// 退出时调用：按索引整理失效便笺，再删除没有任何便笺引用的缓存。
pub fn cleanup_on_exit() -> Result<usize, String> {
    let base = app_data_dir().ok_or_else(|| "找不到应用数据目录".to_string())?;
    let index_path = base.join("attachments.json");
    if !index_path.is_file() {
        return Ok(0);
    }
    let bytes = fs::read(&index_path).map_err(|e| e.to_string())?;
    serde_json::from_slice::<serde_json::Value>(&bytes).map_err(|e| e.to_string())?;
    let mut store = AttachmentStore::load();
    store.reconcile_notes()?;
    let referenced: BTreeSet<String> = store
        .notes
        .values()
        .flat_map(|refs| refs.keys().cloned())
        .collect();
    Ok(cleanup_files(&store, &referenced, None))
}

fn cleanup_files(
    store: &AttachmentStore,
    referenced: &BTreeSet<String>,
    min_age: Option<Duration>,
) -> usize {
    let mut deleted = 0;
    let now = SystemTime::now();
    let Ok(entries) = fs::read_dir(&store.cache_dir) else {
        return 0;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !valid_key_text(name) || referenced.contains(name) {
            continue;
        }
        if let Some(min_age) = min_age {
            let fresh = entry
                .metadata()
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|modified| now.duration_since(modified).ok())
                .is_some_and(|age| age < min_age);
            if fresh {
                continue;
            }
        }
        if fs::remove_file(&path).is_ok() {
            deleted += 1;
        }
    }
    deleted
}

pub fn referenced_keys(html: &str) -> Vec<String> {
    count_refs(html).into_keys().filter(|k| valid_key_text(k)).collect()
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

pub fn open_path(path: &Path) -> Result<(), String> {
    let path = HSTRING::from(path.to_string_lossy().into_owned());
    let result = unsafe { ShellExecuteW(None, w!("open"), &path, None, None, SW_SHOWNORMAL) };
    if result.0 as isize > 32 {
        Ok(())
    } else {
        Err("无法用默认应用打开文件".to_string())
    }
}

/// 打开附件：引用附件直接用原路径；缓存附件先复制到带原文件名/扩展名的临时文件。
pub fn open_attachment_file(
    store: &AttachmentStore,
    file: &str,
    name: &str,
) -> Result<(), String> {
    if is_link_key(file) {
        let path = store
            .resolve_key(file)
            .ok_or_else(|| "找不到原文件".to_string())?;
        return open_path(&path);
    }
    let source = store
        .resolve_key(file)
        .ok_or_else(|| "附件不存在或已被清理".to_string())?;
    let dir = std::env::temp_dir().join("desknote-open").join(file);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let target = dir.join(crate::clipboard::safe_file_name(name));
    fs::copy(&source, &target).map_err(|e| e.to_string())?;
    open_path(&target)
}

pub fn reveal_path(path: &Path) -> Result<(), String> {
    let params = HSTRING::from(format!("/select,\"{}\"", path.display()));
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            w!("explorer.exe"),
            &params,
            None,
            SW_SHOWNORMAL,
        )
    };
    if result.0 as isize > 32 {
        Ok(())
    } else {
        Err("无法在资源管理器中显示".to_string())
    }
}

fn count_refs(html: &str) -> BTreeMap<String, u32> {
    let mut refs = BTreeMap::new();
    count_mark(html, "data-file=\"", &mut refs);
    count_mark(html, REF_PREFIX, &mut refs);
    refs
}

fn count_mark(html: &str, mark: &str, refs: &mut BTreeMap<String, u32>) {
    let mut rest = html;
    while let Some(start) = rest.find(mark) {
        rest = &rest[start + mark.len()..];
        let end = rest
            .find(|c: char| c == '"' || c == '?' || c == ' ')
            .unwrap_or(rest.len());
        let key = &rest[..end];
        if is_reference_key(key) {
            *refs.entry(key.to_string()).or_insert(0) += 1;
        }
        rest = &rest[end..];
    }
}

pub fn is_link_key(key: &str) -> bool {
    key.strip_prefix(LINK_PREFIX).is_some_and(valid_key_text)
}

pub fn is_reference_key(key: &str) -> bool {
    valid_key_text(key) || is_link_key(key)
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
        assert!(is_link_key("link-0123456789abcdef"));
        assert!(is_reference_key("link-0123456789abcdef-2"));
        assert!(!valid_key_text("../0123456789abcdef"));
    }

    #[test]
    fn import_dedupes_and_thumbnail_loads() {
        let dir = std::env::temp_dir().join(format!("desknote-native-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let store = AttachmentStore {
            cache_dir: dir.clone(),
            links: Mutex::new(HashMap::new()),
            index_path: dir.join("attachments.json"),
            notes: BTreeMap::new(),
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
    #[test]
    fn resolves_cached_and_linked_keys() {
        let dir = std::env::temp_dir().join(format!(
            "desknote-native-link-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("files")).unwrap();
        let cache_key = "0123456789abcdef";
        fs::write(dir.join("files").join(cache_key), b"x").unwrap();
        let linked = dir.join("原文件.log");
        fs::write(&linked, b"y").unwrap();
        let link_key = "link-fedcba9876543210";
        let mut links = HashMap::new();
        links.insert(link_key.to_string(), linked.clone());
        let store = AttachmentStore {
            cache_dir: dir.join("files"),
            links: Mutex::new(links),
            index_path: dir.join("attachments.json"),
            notes: BTreeMap::new(),
        };
        assert_eq!(
            store.resolve_key(cache_key),
            Some(dir.join("files").join(cache_key))
        );
        assert_eq!(store.resolve_key(link_key), Some(linked));
        assert_eq!(
            store.resolve(&format!("{REF_PREFIX}{link_key}")),
            Some(dir.join("原文件.log"))
        );
        assert_eq!(store.resolve(&format!("{REF_PREFIX}../x")), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sync_note_writes_reference_counts() {
        let dir = std::env::temp_dir().join(format!(
            "desknote-native-index-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut store = AttachmentStore {
            cache_dir: dir.join("files"),
            links: Mutex::new(HashMap::new()),
            index_path: dir.join("attachments.json"),
            notes: BTreeMap::new(),
        };
        let note = PathBuf::from(r"D:\Notes\测试.html");
        let key = "0123456789abcdef";
        let html = format!(
            r#"<p><img src="attachment://{key}"><span class="note-file" data-file="{key}" data-name="a">a</span></p>"#
        );
        store.sync_note(&note, &html).unwrap();
        let saved: serde_json::Value =
            serde_json::from_slice(&fs::read(&store.index_path).unwrap()).unwrap();
        assert_eq!(
            saved["notes"][r"d:\notes\测试.html"][key],
            serde_json::Value::from(2)
        );
        store.sync_note(&note, "<p></p>").unwrap();
        let saved: serde_json::Value =
            serde_json::from_slice(&fs::read(&store.index_path).unwrap()).unwrap();
        assert!(saved["notes"].as_object().unwrap().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn link_file_registers_and_resolves_original_path() {
        let dir = std::env::temp_dir().join(format!(
            "desknote-native-linkfile-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("files")).unwrap();
        let original = dir.join("报告.log");
        fs::write(&original, b"log").unwrap();
        let store = AttachmentStore {
            cache_dir: dir.join("files"),
            links: Mutex::new(HashMap::new()),
            index_path: dir.join("attachments.json"),
            notes: BTreeMap::new(),
        };
        let key = store.link_file(&original).unwrap();
        assert!(key.starts_with("link-"));
        assert_eq!(store.resolve_key(&key), Some(original.clone()));
        let saved: serde_json::Value =
            serde_json::from_slice(&fs::read(&store.index_path).unwrap()).unwrap();
        assert_eq!(saved["links"][&key], original.to_string_lossy().as_ref());
        assert_eq!(store.link_file(&original).unwrap(), key);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn migrate_cache_moves_hash_files_and_keeps_user_files() {
        let dir = std::env::temp_dir().join(format!(
            "desknote-native-migrate-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let from = dir.join("old");
        let to = dir.join("new");
        fs::create_dir_all(&from).unwrap();
        fs::write(from.join("0123456789abcdef"), b"blob").unwrap();
        fs::write(from.join("我的笔记.txt"), b"user").unwrap();
        let moved = migrate_cache_dir(&from, &to).unwrap();
        assert_eq!(moved, 1);
        assert!(to.join("0123456789abcdef").is_file());
        assert!(!from.join("0123456789abcdef").exists());
        assert!(from.join("我的笔记.txt").is_file());
        let _ = fs::remove_dir_all(&dir);
    }

}
