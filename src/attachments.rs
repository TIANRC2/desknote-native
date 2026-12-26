//! Platform data location, egui events and shell integration. Storage is shared.

use std::fs;
use std::io::Cursor;
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};

use desknote_core::attachments as shared;
pub use shared::{
    PreparedFile, cleanup_now, is_link_key, link_media, migrate_cache_dir, mime_of,
    referenced_keys, valid_key_text,
};

#[cfg(target_os = "windows")]
#[path = "platform/shell_win.rs"]
mod shell;
#[cfg(target_os = "macos")]
#[path = "platform/shell_mac.rs"]
mod shell;

const REF_PREFIX: &str = "attachment://";

/// Keep existing UI call sites independent of the platform's data location.
pub struct AttachmentStore(shared::AttachmentStore);

impl AttachmentStore {
    pub fn load() -> Self {
        let store = crate::settings::data_dir()
            .ok_or_else(|| "找不到应用数据目录".to_string())
            .and_then(|base| shared::AttachmentStore::open(&base))
            .unwrap_or_else(|error| {
                eprintln!("附件存储不可用：{error}");
                shared::AttachmentStore::unavailable()
            });
        Self(store)
    }
}

impl Deref for AttachmentStore {
    type Target = shared::AttachmentStore;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for AttachmentStore {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

pub fn prepare_import(path: &Path, as_file: bool) -> Result<PreparedFile, String> {
    shared::prepare_import(path, as_file, crate::settings::reference_attachments())
}

pub fn cleanup_on_exit() -> Result<usize, String> {
    let base = crate::settings::data_dir().ok_or_else(|| "找不到应用数据目录".to_string())?;
    shared::cleanup_on_exit(&base)
}

#[derive(Debug)]
pub enum AttachmentEvent {
    Progress {
        target: u64,
        token: String,
        ratio: f32,
    },
    Done {
        target: u64,
        token: String,
        result: Result<crate::document::Media, String>,
    },
}

static EVENTS: LazyLock<Mutex<Vec<AttachmentEvent>>> = LazyLock::new(Default::default);
static CONTEXT: LazyLock<Mutex<Option<eframe::egui::Context>>> = LazyLock::new(Default::default);
static IMPORTING: AtomicU64 = AtomicU64::new(0);

pub fn set_context(ctx: eframe::egui::Context) {
    *CONTEXT.lock().unwrap() = Some(ctx);
}

pub fn take_events() -> Vec<AttachmentEvent> {
    std::mem::take(&mut *EVENTS.lock().unwrap())
}

pub fn has_active_imports() -> bool {
    IMPORTING.load(Ordering::SeqCst) > 0
}

fn push_event(event: AttachmentEvent) {
    let context = CONTEXT.lock().unwrap().clone();
    EVENTS.lock().unwrap().push(event);
    if let Some(ctx) = context {
        ctx.request_repaint();
    }
}

struct ImportGuard;

impl Drop for ImportGuard {
    fn drop(&mut self) {
        IMPORTING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Import files into the cache on a background thread, reporting progress per token.
pub fn spawn_background_imports(
    target: u64,
    jobs: Vec<(String, PreparedFile)>,
    cache_dir: PathBuf,
) {
    if jobs.is_empty() {
        return;
    }
    IMPORTING.fetch_add(1, Ordering::SeqCst);
    let guard = ImportGuard;
    std::thread::spawn(move || {
        let _guard = guard;
        for (token, prepared) in jobs {
            let progress_token = token.clone();
            let result = shared::import_media(&cache_dir, &prepared, &mut |done, total| {
                let ratio = if total == 0 {
                    1.0
                } else {
                    (done as f64 / total as f64).clamp(0.0, 1.0) as f32
                };
                push_event(AttachmentEvent::Progress {
                    target,
                    token: progress_token.clone(),
                    ratio,
                });
            });
            push_event(AttachmentEvent::Done {
                target,
                token,
                result,
            });
        }
    });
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
    shell::open_path(path)
}

/// 打开附件：引用附件直接用原路径；缓存附件先复制到带原文件名/扩展名的临时文件。
pub fn open_attachment_file(store: &AttachmentStore, file: &str, name: &str) -> Result<(), String> {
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
    shell::reveal_path(path)
}
