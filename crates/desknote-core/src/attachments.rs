//! DeskNote attachment caches and v0.6.13 reference indexes.
//! Each platform supplies its data root. No UI callbacks or process settings here.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use base64::Engine;
use serde_json::{Map, Value};

const HASH_SEED: u64 = 0xcbf2_9ce4_8422_2325;
const REF_PREFIX: &str = "attachment://";
const LINK_PREFIX: &str = "link-";
const PROGRESS_STEP: u64 = 8 * 1024 * 1024;
const FILE_LIMIT: u64 = 1024 * 1024 * 1024;
const IMAGE_LIMIT: u64 = 50 * 1024 * 1024;

#[derive(Clone)]
pub struct PreparedFile {
    path: PathBuf,
    pub name: String,
    pub mime: String,
    pub size: u64,
    pub reference: bool,
    is_image: bool,
    as_file: bool,
}

static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);

// Multiple windows have separate stores. Serialize read/modify/replace in this
// process and always merge into the current file, never a window's old snapshot.
static INDEX_LOCK: Mutex<()> = Mutex::new(());
static CACHE_COMMIT: Mutex<()> = Mutex::new(());

#[derive(Default)]
struct Index {
    notes: BTreeMap<String, BTreeMap<String, u32>>,
    links: HashMap<String, PathBuf>,
    other: Map<String, Value>,
}

impl Index {
    fn read(path: &Path) -> Result<Self, String> {
        if path.as_os_str().is_empty() {
            return Err("附件存储不可用".into());
        }
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !path.is_symlink() => {
                return Ok(Self::default());
            }
            Err(e) => return Err(format!("读取附件索引失败：{e}")),
        };
        let mut other: Map<String, Value> =
            serde_json::from_slice(&bytes).map_err(|e| format!("附件索引损坏：{e}"))?;
        let notes = other
            .remove("notes")
            .map(serde_json::from_value)
            .transpose()
            .map_err(|e| format!("便笺引用损坏：{e}"))?
            .unwrap_or_default();
        let links = other
            .remove("links")
            .map(serde_json::from_value)
            .transpose()
            .map_err(|e| format!("附件链接损坏：{e}"))?
            .unwrap_or_default();
        let index = Self {
            notes,
            links,
            other,
        };
        if index
            .notes
            .values()
            .flat_map(|note| note.keys())
            .any(|key| !is_reference_key(key))
            || index.links.keys().any(|key| !is_link_key(key))
        {
            return Err("附件索引含有无效的引用键".into());
        }
        Ok(index)
    }

    // A referenced original may itself be located in a user-selected cache
    // and have a hash-shaped name. Conservatively keep names across volumes.
    fn protected_links(&self) -> BTreeSet<String> {
        self.links
            .values()
            .flat_map(|path| [Some(path.clone()), path.canonicalize().ok()])
            .flatten()
            .filter_map(|path| path.file_name()?.to_str().map(str::to_owned))
            .collect()
    }

    fn save(&self, path: &Path) -> Result<(), String> {
        let mut root = self.other.clone();
        root.insert(
            "notes".into(),
            serde_json::to_value(&self.notes).map_err(|e| e.to_string())?,
        );
        if !self.links.is_empty() {
            root.insert(
                "links".into(),
                serde_json::to_value(&self.links).map_err(|e| e.to_string())?,
            );
        }
        let bytes = serde_json::to_vec(&root).map_err(|e| e.to_string())?;
        let dir = path.parent().ok_or("找不到附件索引目录")?;
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let (tmp, mut file) = create_temp(dir)?;
        let write = file.write_all(&bytes).and_then(|_| file.sync_all());
        drop(file);
        if let Err(e) = write.and_then(|_| fs::rename(&tmp, path)) {
            let _ = fs::remove_file(tmp);
            return Err(format!("写入附件索引失败：{e}"));
        }
        Ok(())
    }
}

pub struct AttachmentStore {
    cache_dir: PathBuf,
    index_path: PathBuf,
    links: Mutex<HashMap<String, PathBuf>>,
}

impl AttachmentStore {
    /// Reads only this profile. Missing files are fine, corrupt ones are not.
    pub fn open(data_dir: &Path) -> Result<Self, String> {
        if !data_dir.is_absolute() {
            return Err("应用数据目录必须为绝对路径".into());
        }
        let settings = match fs::read(data_dir.join("settings.json")) {
            Ok(bytes) => crate::settings::parse(&bytes).map_err(|e| format!("设置损坏：{e}"))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Map::new(),
            Err(e) => return Err(format!("读取设置失败：{e}")),
        };
        let cache_dir =
            crate::settings::cache_dir(&settings).unwrap_or_else(|| data_dir.join("files"));
        if !cache_dir.is_absolute() {
            return Err("缓存目录必须为绝对路径".into());
        }
        let index_path = data_dir.join("attachments.json");
        let links = Mutex::new(Index::read(&index_path)?.links);
        Ok(Self {
            cache_dir,
            index_path,
            links,
        })
    }

    /// Used only by the infallible legacy UI constructor; no filesystem writes.
    pub fn unavailable() -> Self {
        Self {
            cache_dir: PathBuf::new(),
            index_path: PathBuf::new(),
            links: Mutex::default(),
        }
    }

    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    /// The caller pauses imports first and persists the new location in
    /// save_settings. Failed verification or settings writes leave the old
    /// cache intact. Other windows must refresh their stores after success.
    pub fn migrate_cache_dir(
        &mut self,
        to: &Path,
        save_settings: impl FnOnce() -> Result<(), String>,
    ) -> Result<usize, String> {
        let _guard = INDEX_LOCK.lock().unwrap();
        let index = Index::read(&self.index_path)?;
        let moved = move_cache(&self.cache_dir, to, &index.protected_links(), save_settings)?;
        self.cache_dir = to.to_path_buf();
        Ok(moved)
    }

    pub fn resolve_key(&self, key: &str) -> Option<PathBuf> {
        if !is_reference_key(key) || self.cache_dir.as_os_str().is_empty() {
            return None;
        }
        let path = if is_link_key(key) {
            let mut links = self.links.lock().unwrap();
            if !links.contains_key(key) {
                *links = Index::read(&self.index_path).ok()?.links;
            }
            links.get(key)?.clone()
        } else {
            self.cache_dir.join(key)
        };
        path.is_file().then_some(path)
    }

    pub fn resolve(&self, src: &str) -> Option<PathBuf> {
        self.resolve_key(src.strip_prefix(REF_PREFIX)?)
    }

    /// Record which attachments a saved note references, in the same index the
    /// Tauri version reads and cleans up against.
    pub fn sync_note(&mut self, note_path: &Path, html: &str) -> Result<(), String> {
        let key = note_path
            .to_string_lossy()
            .replace('/', "\\")
            .to_lowercase();
        let refs = count_refs(html);

        let _guard = INDEX_LOCK.lock().unwrap();
        let mut index = Index::read(&self.index_path)?;
        if refs.is_empty() {
            if index.notes.remove(&key).is_none() {
                return Ok(());
            }
        } else if index.notes.get(&key) != Some(&refs) {
            index.notes.insert(key, refs);
        } else {
            return Ok(());
        }
        index.save(&self.index_path)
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

        let _guard = INDEX_LOCK.lock().unwrap();
        let mut index = Index::read(&self.index_path)?;
        let mut suffix = 1;
        let mut key = base.clone();
        while let Some(existing) = index.links.get(&key) {
            if existing == path {
                return Ok(key);
            }
            key = format!("{base}-{suffix}");
            suffix += 1;
        }
        index.links.insert(key.clone(), path.to_path_buf());
        index.save(&self.index_path)?;
        *self.links.lock().unwrap() = index.links;
        Ok(key)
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
        if self.cache_dir.as_os_str().is_empty() {
            return Err("附件存储不可用".into());
        }
        fs::create_dir_all(&self.cache_dir).map_err(|e| e.to_string())?;
        let (tmp, mut file) = create_temp(&self.cache_dir)?;
        let result = file.write_all(bytes).map_err(|e| e.to_string());
        drop(file);
        let result = result.and_then(|_| {
            commit_temp(
                &self.cache_dir,
                &tmp,
                hash_bytes(HASH_SEED, bytes),
                bytes.len() as u64,
            )
        });
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    }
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

/// Check a dropped path before showing its placeholder card.
pub fn prepare_import(path: &Path, as_file: bool, reference: bool) -> Result<PreparedFile, String> {
    let meta = fs::metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("只能添加文件".to_string());
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "文件".to_string());
    let mut head = [0u8; 1024];
    let read = fs::File::open(path)
        .and_then(|mut file| file.read(&mut head))
        .unwrap_or(0);
    let head = &head[..read];
    let mime = mime_of(head, &name);
    let size = meta.len();
    if !reference {
        if size > FILE_LIMIT {
            return Err("单独保存的附件最大 1 GB".to_string());
        }
        if size > IMAGE_LIMIT && mime.starts_with("image/") && !as_file {
            return Err("单独保存的图片最大 50 MB".to_string());
        }
    }
    Ok(PreparedFile {
        path: path.to_path_buf(),
        name,
        mime,
        size,
        reference,
        is_image: image::guess_format(head).is_ok(),
        as_file,
    })
}

/// Reference mode: register the original path and show it directly.
pub fn link_media(
    store: &AttachmentStore,
    prepared: &PreparedFile,
) -> Result<crate::document::Media, String> {
    let key = store.link_file(&prepared.path)?;
    if prepared.mime.starts_with("image/") && (prepared.size <= IMAGE_LIMIT || !prepared.as_file) {
        return Ok(crate::document::Media::Image {
            src: format!("{REF_PREFIX}{key}"),
            alt: String::new(),
        });
    }
    Ok(crate::document::Media::File {
        file: key,
        name: prepared.name.clone(),
        mime: prepared.mime.clone(),
        size: prepared.size,
    })
}

/// Blocking copy for a platform worker. The UI owns routing and cancellation.
pub fn import_media(
    cache_dir: &Path,
    prepared: &PreparedFile,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<crate::document::Media, String> {
    if prepared.reference {
        return Err("引用模式请使用 link_media".into());
    }
    let key = import_prepared_streamed(cache_dir, prepared, progress)?;
    Ok(cached_media(key, prepared))
}

fn cached_media(key: String, prepared: &PreparedFile) -> crate::document::Media {
    if prepared.is_image && prepared.size <= IMAGE_LIMIT {
        crate::document::Media::Image {
            src: format!("{REF_PREFIX}{key}"),
            alt: String::new(),
        }
    } else {
        crate::document::Media::File {
            file: key,
            name: prepared.name.clone(),
            mime: prepared.mime.clone(),
            size: prepared.size,
        }
    }
}

// 边读边写临时文件，顺便算出内容哈希；完成后按内容键归档
fn import_prepared_streamed(
    cache_dir: &Path,
    prepared: &PreparedFile,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<String, String> {
    if cache_dir.as_os_str().is_empty() {
        return Err("附件存储不可用".into());
    }
    fs::create_dir_all(cache_dir).map_err(|e| e.to_string())?;
    let mut source = fs::File::open(&prepared.path).map_err(|e| e.to_string())?;
    let total = source
        .metadata()
        .map(|meta| meta.len())
        .unwrap_or(prepared.size);
    let (temp_path, mut target) = create_temp(cache_dir)?;
    let written = (|| -> Result<(u64, u64), String> {
        let mut hash = HASH_SEED;
        let mut len = 0u64;
        let mut reported = 0u64;
        progress(0, total);
        let mut buffer = vec![0u8; 1 << 20];
        loop {
            let read = source.read(&mut buffer).map_err(|e| e.to_string())?;
            if read == 0 {
                break;
            }
            hash = hash_bytes(hash, &buffer[..read]);
            target
                .write_all(&buffer[..read])
                .map_err(|e| e.to_string())?;
            len += read as u64;
            if len - reported >= PROGRESS_STEP || len == total {
                progress(len, total);
                reported = len;
            }
        }
        if len != reported {
            progress(len, total);
        }
        Ok((hash, len))
    })();
    drop(target);
    let (hash, len) = match written {
        Ok(value) => value,
        Err(error) => {
            let _ = fs::remove_file(&temp_path);
            return Err(error);
        }
    };
    match commit_temp(cache_dir, &temp_path, hash, len) {
        Ok(key) => Ok(key),
        Err(error) => {
            let _ = fs::remove_file(&temp_path);
            Err(error)
        }
    }
}

fn create_temp(dir: &Path) -> Result<(PathBuf, fs::File), String> {
    for _ in 0..32 {
        let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!(".import-{id}"));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.to_string()),
        }
    }
    Err("无法创建附件临时文件".to_string())
}

// 把临时文件按内容键改名归档；同键同内容复用，不同内容换后缀，绝不覆盖
fn commit_temp(dir: &Path, temp: &Path, hash: u64, len: u64) -> Result<String, String> {
    let _guard = CACHE_COMMIT.lock().unwrap();
    let base = format!("{hash:016x}");
    let mut key = base.clone();
    let mut suffix = 1;
    loop {
        let target = dir.join(&key);
        if !target.try_exists().map_err(|e| e.to_string())? && !target.is_symlink() {
            fs::rename(temp, &target).map_err(|e| e.to_string())?;
            return Ok(key);
        }
        if !target.is_symlink() && same_file(&target, temp, len) {
            let _ = fs::remove_file(temp);
            return Ok(key);
        }
        key = format!("{base}-{suffix}");
        suffix += 1;
    }
}

// 逐块比对，重名的大文件也不会整份读进内存
fn same_file(a: &Path, b: &Path, len: u64) -> bool {
    let same_size = [a, b].into_iter().all(|path| {
        fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() == len)
    });
    if !same_size {
        return false;
    }
    let (Ok(mut a), Ok(mut b)) = (fs::File::open(a), fs::File::open(b)) else {
        return false;
    };
    let mut left = vec![0u8; 1 << 20];
    let mut right = vec![0u8; 1 << 20];
    let mut offset = 0u64;
    while offset < len {
        let size = ((len - offset) as usize).min(left.len());
        if a.read_exact(&mut left[..size]).is_err() || b.read_exact(&mut right[..size]).is_err() {
            return false;
        }
        if left[..size] != right[..size] {
            return false;
        }
        offset += size as u64;
    }
    true
}

/// Compatibility entry for the existing desktop settings page. Native callers
/// use AttachmentStore::migrate_cache_dir to commit settings before pruning.
pub fn migrate_cache_dir(from: &Path, to: &Path) -> Result<usize, String> {
    move_cache(from, to, &BTreeSet::new(), || Ok(()))
}

fn move_cache(
    from: &Path,
    to: &Path,
    protected: &BTreeSet<String>,
    save_settings: impl FnOnce() -> Result<(), String>,
) -> Result<usize, String> {
    if !from.is_absolute() || !to.is_absolute() {
        return Err("缓存目录必须为绝对路径".into());
    }
    if same_dir(from, to) {
        save_settings()?;
        return Ok(0);
    }
    let _guard = CACHE_COMMIT.lock().unwrap();
    fs::create_dir_all(to).map_err(|e| e.to_string())?;
    let entries = match fs::read_dir(from) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            save_settings()?;
            return Ok(0);
        }
        Err(e) => return Err(format!("读取缓存位置失败：{e}")),
    };
    let mut copies = Vec::new();
    let mut moved = 0;
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if !entry.file_type().map_err(|e| e.to_string())?.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !valid_key_text(name) {
            continue;
        }
        let dest = to.join(name);
        let size = entry.metadata().map_err(|e| e.to_string())?.len();
        if !dest.try_exists().map_err(|e| e.to_string())? {
            // create_new also rejects a dangling symlink or concurrent writer.
            let mut source = fs::File::open(&path).map_err(|e| e.to_string())?;
            let mut target = fs::File::create_new(&dest).map_err(|e| e.to_string())?;
            let copied = std::io::copy(&mut source, &mut target).and_then(|_| target.sync_all());
            drop(target);
            if let Err(e) = copied {
                let _ = fs::remove_file(&dest);
                return Err(format!("复制缓存失败：{e}"));
            }
            moved += 1;
        }
        if !same_file(&path, &dest, size) {
            return Err(format!("目标位置已有同名但内容不同的文件：{name}"));
        }
        if !protected.contains(name) {
            copies.push((path, dest, size));
        }
    }
    save_settings()?;
    for (path, dest, size) in copies {
        if same_file(&path, &dest, size) {
            let _ = fs::remove_file(path);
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
    // Legacy keys are lowercased and use backslashes, even on macOS. Do not
    // infer deletion from an ambiguous POSIX path or inaccessible volume.
    if !cfg!(windows) && key.contains('\\') {
        return false;
    }
    let path = Path::new(key);
    matches!(path.try_exists(), Ok(false)) && path.parent().is_some_and(|parent| parent.is_dir())
}

pub fn cleanup_now(store: &mut AttachmentStore, keep: &[String]) -> Result<usize, String> {
    cleanup(store, keep, Some(Duration::from_secs(300)))
}

pub fn cleanup_on_exit(data_dir: &Path) -> Result<usize, String> {
    if !data_dir.join("attachments.json").is_file() {
        return Ok(0);
    }
    let store = AttachmentStore::open(data_dir)?;
    cleanup(&store, &[], None)
}

fn cleanup(
    store: &AttachmentStore,
    keep: &[String],
    min_age: Option<Duration>,
) -> Result<usize, String> {
    let _guard = INDEX_LOCK.lock().unwrap();
    let mut index = Index::read(&store.index_path)?;
    let before = index.notes.len();
    index.notes.retain(|key, _| !note_gone(key));
    if index.notes.len() != before {
        index.save(&store.index_path)?;
    }
    let mut referenced = index.protected_links();
    for refs in index.notes.values() {
        referenced.extend(refs.keys().cloned());
    }
    referenced.extend(keep.iter().cloned());
    Ok(cleanup_files(store, &referenced, min_age))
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
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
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
                .is_none_or(|age| age < min_age);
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
    count_refs(html)
        .into_keys()
        .filter(|k| valid_key_text(k))
        .collect()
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

fn hash_bytes(mut hash: u64, bytes: &[u8]) -> u64 {
    for &byte in bytes {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn content_hash(bytes: &[u8]) -> String {
    format!("{:016x}", hash_bytes(HASH_SEED, bytes))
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
    use std::io::Cursor;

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
        let dir =
            std::env::temp_dir().join(format!("desknote-native-link-test-{}", std::process::id()));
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
        let dir =
            std::env::temp_dir().join(format!("desknote-native-index-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut store = AttachmentStore {
            cache_dir: dir.join("files"),
            links: Mutex::new(HashMap::new()),
            index_path: dir.join("attachments.json"),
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
    fn streamed_import_reports_progress_and_commits_temp() {
        let dir = std::env::temp_dir().join(format!(
            "desknote-native-stream-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("大文件.bin");
        let len = PROGRESS_STEP + 1;
        fs::write(&source, vec![7u8; len as usize]).unwrap();
        let prepared = PreparedFile {
            path: source.clone(),
            name: "大文件.bin".to_string(),
            mime: "application/octet-stream".to_string(),
            size: len,
            reference: false,
            is_image: false,
            as_file: false,
        };
        let cache = dir.join("cache");
        let mut reports = Vec::new();
        let key = import_prepared_streamed(&cache, &prepared, &mut |done, total| {
            reports.push((done, total));
        })
        .unwrap();
        assert_eq!(reports.first(), Some(&(0, len)));
        assert!(
            reports
                .iter()
                .any(|&(done, total)| done == len && total == len)
        );
        assert!(reports.windows(2).all(|pair| pair[0].0 <= pair[1].0));
        assert_eq!(key, content_hash(&vec![7u8; len as usize]));
        assert!(cache.join(&key).is_file());
        assert_eq!(
            fs::read_dir(&cache).unwrap().count(),
            1,
            "临时文件应已被归档或清理"
        );
        let again = import_prepared_streamed(&cache, &prepared, &mut |_, _| {}).unwrap();
        assert_eq!(again, key);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn incremental_hash_matches_one_shot() {
        let bytes: Vec<u8> = (0..=255).collect();
        let split = hash_bytes(HASH_SEED, &bytes[..100]);
        let joined = hash_bytes(split, &bytes[100..]);
        assert_eq!(joined, hash_bytes(HASH_SEED, &bytes));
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

    fn profile(label: &str) -> PathBuf {
        let name = format!(
            "desknote-{label}-{}-{}",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        );
        let dir = std::env::temp_dir().join(name);
        fs::create_dir(&dir).unwrap();
        dir
    }

    #[test]
    fn two_windows_merge_notes_and_links_without_losing_unknown_fields() {
        let dir = profile("multi");
        let index = dir.join("attachments.json");
        fs::write(&index, r#"{"notes":{},"legacy":{"keep":true}}"#).unwrap();
        let mut a = AttachmentStore::open(&dir).unwrap();
        let mut b = AttachmentStore::open(&dir).unwrap();
        let first = dir.join("中文 A.html");
        let second = dir.join("中文 B.html");
        let original = dir.join("记录.log");
        fs::write(&original, b"test").unwrap();
        let key = a.link_file(&original).unwrap();
        assert_eq!(b.resolve_key(&key), Some(original));
        a.sync_note(&first, &format!(r#"<span data-file="{key}"></span>"#))
            .unwrap();
        b.sync_note(&second, r#"<img src="attachment://0123456789abcdef">"#)
            .unwrap();
        let merged = Index::read(&index).unwrap();
        assert_eq!(merged.notes.len(), 2);
        assert_eq!(merged.other["legacy"]["keep"], true);
        a.sync_note(&first, "").unwrap();
        let saved = Index::read(&index).unwrap();
        assert_eq!(saved.notes.len(), 1);
        assert_eq!(saved.notes.values().next().unwrap()["0123456789abcdef"], 1);
        assert_eq!(merged.links, saved.links);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn corrupt_profile_cannot_overwrite_index_or_clean_cache() {
        let dir = profile("bad-index");
        let mut store = AttachmentStore::open(&dir).unwrap();
        let key = store.import_bytes(b"retain").unwrap();
        let file = store.resolve_key(&key).unwrap();
        let index = dir.join("attachments.json");
        for bad in [
            "{",
            r#"{"notes":{"old":"invalid"}}"#,
            r#"{"links":{"link-xyz":"test"}}"#,
        ] {
            fs::write(&index, bad).unwrap();
            assert!(AttachmentStore::open(&dir).is_err());
            assert!(store.sync_note(&dir.join("a.htm"), "").is_err());
            assert!(store.link_file(&file).is_err());
            assert!(cleanup_on_exit(&dir).is_err());
            assert_eq!(fs::read_to_string(&index).unwrap(), bad);
            assert_eq!(fs::read(&file).unwrap(), b"retain");
        }
        fs::write(&index, r#"{"notes":{}}"#).unwrap();
        fs::write(dir.join("settings.json"), "{").unwrap();
        assert!(AttachmentStore::open(&dir).is_err());
        assert!(cleanup_on_exit(&dir).is_err());
        assert!(file.is_file());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn failed_index_replace_discards_only_its_own_temporary_file() {
        let dir = profile("write");
        let blocked = dir.join("attachments.json");
        fs::create_dir(&blocked).unwrap();
        fs::write(blocked.join("retain"), "old").unwrap();
        assert!(Index::default().save(&blocked).is_err());
        assert_eq!(fs::read_to_string(blocked.join("retain")).unwrap(), "old");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn migration_keeps_old_data_on_conflict_or_settings_failure_and_allows_retry() {
        let dir = profile("migrate");
        let mut store = AttachmentStore::open(&dir).unwrap();
        let old = store.cache_dir().to_owned();
        let key = store.import_bytes(b"source").unwrap();
        let dest = dir.join("新 Cache");
        fs::create_dir(&dest).unwrap();
        fs::write(dest.join(&key), "other").unwrap();
        assert!(
            store
                .migrate_cache_dir(&dest, || panic!("must not switch on conflict"))
                .is_err()
        );
        assert_eq!(fs::read(dest.join(&key)).unwrap(), b"other");
        fs::remove_file(dest.join(&key)).unwrap();
        assert!(
            store
                .migrate_cache_dir(&dest, || Err("read-only settings".into()))
                .is_err()
        );
        assert_eq!(store.cache_dir(), old);
        assert_eq!(fs::read(old.join(&key)).unwrap(), b"source");
        store
            .migrate_cache_dir(&dest, || {
                assert!(old.join(&key).exists() && dest.join(&key).exists());
                let settings = serde_json::json!({"desknote.cacheDir": dest});
                fs::write(dir.join("settings.json"), format!("\u{feff}{settings}")).unwrap();
                Ok(())
            })
            .unwrap();
        assert!(!old.join(&key).exists());
        let reopened = AttachmentStore::open(&dir).unwrap();
        assert_eq!(reopened.cache_dir(), dest);
        assert_eq!(
            fs::read(reopened.resolve_key(&key).unwrap()).unwrap(),
            b"source"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn cleanup_respects_five_minutes_and_never_removes_link_originals() {
        let dir = profile("cleanup");
        let mut store = AttachmentStore::open(&dir).unwrap();
        let fresh = store.import_bytes(b"new").unwrap();
        let original = store.cache_dir().join("0123456789abcdef");
        fs::write(&original, "keep").unwrap();
        let link = store.link_file(&original).unwrap();
        assert_eq!(cleanup_now(&mut store, &[]).unwrap(), 0);
        assert_eq!(cleanup_on_exit(&dir).unwrap(), 1);
        assert_eq!(store.resolve_key(&fresh), None);
        store
            .migrate_cache_dir(&dir.join("other"), || Ok(()))
            .unwrap();
        assert_eq!(store.resolve_key(&link), Some(original));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn prepared_import_chooses_file_or_reference_and_rejects_stale_paths() {
        let dir = profile("import");
        let store = AttachmentStore::open(&dir).unwrap();
        let input = dir.join("A&B.log");
        fs::write(&input, b"sample").unwrap();
        let copy = prepare_import(&input, true, false).unwrap();
        let link = prepare_import(&input, true, true).unwrap();
        assert!(import_media(store.cache_dir(), &link, &mut |_, _| {}).is_err());
        let result = import_media(store.cache_dir(), &copy, &mut |_, _| {}).unwrap();
        let crate::document::Media::File {
            file,
            name,
            mime,
            size,
        } = result
        else {
            panic!()
        };
        assert_eq!(file, content_hash(b"sample"));
        assert_eq!(name, "A&B.log");
        assert_eq!(mime, "text/plain");
        assert_eq!(size, 6);
        let crate::document::Media::File { file, .. } = link_media(&store, &link).unwrap() else {
            panic!()
        };
        assert_eq!(store.resolve_key(&file), Some(input.clone()));
        fs::remove_file(&input).unwrap();
        assert_eq!(store.resolve_key(&file), None);
        assert!(import_media(store.cache_dir(), &copy, &mut |_, _| {}).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}
