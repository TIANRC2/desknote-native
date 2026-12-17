//! Native Desknote window: toolbar, rich-text note area and HTML file I/O.

use std::collections::HashMap;
use std::fs;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui::text::{LayoutJob, TextWrapping};
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, Event, FontData, FontDefinitions, FontFamily,
    FontId, Id, Key, Layout, Modifiers, Pos2, Rect, RichText, ScrollArea, Sense, Stroke, pos2,
    StrokeKind, TextEdit, TextFormat, TextureHandle, TextureOptions, Ui, ViewportCommand,
};
use egui_richedit::{Clipboard, Laid, Mark, Model, ParagraphJob, Position, RichEdit, Selection};

use crate::annotate::{Annotation, ShapeKind, Tool};
use crate::attachments::{
    media_from_color_image, media_from_path, open_path, reveal_path, AttachmentStore,
};
use crate::document::{Cell, FindMatch, Marks, Media, NoteDoc};
use crate::overview::{Overview, OverviewAction};
use crate::settings;

const UNTITLED: &str = "无标题便笺";
const TEXT_SIZE: f32 = 16.0;
const LINE_HEIGHT: f32 = 25.0;
const IMAGE_BOX_W: f32 = 200.0;
const IMAGE_BOX_H: f32 = 128.0;
const FILE_BOX_H: f32 = 46.0;
// Invisible unbreakable "MM" / "MMMMMMM" atoms reserve the media box in the text flow.
const IMAGE_ATOM: &str = "MM";
const IMAGE_ATOM_FONT: f32 = 105.0;
const FILE_ATOM: &str = "MMMMMMM";
const FILE_ATOM_FONT: f32 = 28.0;

#[derive(Clone, Copy)]
enum Action {
    NewWindow,
    Open,
    OpenOverview,
    OpenSettings,
    Save,
    Undo,
    Redo,
    Toggle(Mark),
    DeleteNote,
    ToggleCollapse,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    OpenFind,
    Cut,
    Copy,
    SelectAll,
}

#[derive(Clone, Copy)]
enum Pending {
    Open,
    Close,
}

struct ViewerState {
    sources: Vec<(String, String, usize, usize)>,
    index: usize,
    texture: Option<TextureHandle>,
    failed: bool,
    zoom: f32,
    pan: egui::Vec2,
    editing: bool,
    tool: Tool,
    color: Color32,
    annotations: Vec<Annotation>,
    history: Vec<Vec<Annotation>>,
    future: Vec<Vec<Annotation>>,
    draft: Option<Annotation>,
}

impl ViewerState {
    fn new(sources: Vec<(String, String, usize, usize)>, index: usize) -> Self {
        Self {
            sources,
            index,
            texture: None,
            failed: false,
            zoom: 1.0,
            pan: egui::Vec2::ZERO,
            editing: false,
            tool: Tool::Pen,
            color: Color32::from_rgb(17, 17, 17),
            annotations: Vec::new(),
            history: Vec::new(),
            future: Vec::new(),
            draft: None,
        }
    }

    fn reset(&mut self) {
        self.texture = None;
        self.failed = false;
        self.zoom = 1.0;
        self.pan = egui::Vec2::ZERO;
        self.editing = false;
        self.annotations.clear();
        self.history.clear();
        self.future.clear();
        self.draft = None;
    }

    fn origin(&self) -> (usize, usize) {
        let source = &self.sources[self.index];
        (source.2, source.3)
    }

    fn push_history(&mut self) {
        self.history.push(self.annotations.clone());
        self.future.clear();
    }

    fn cancel_edit(&mut self) {
        self.editing = false;
        self.annotations.clear();
        self.history.clear();
        self.future.clear();
        self.draft = None;
    }

    fn annotation_color(&self) -> Color32 {
        if self.tool == Tool::Highlighter {
            Color32::from_rgba_unmultiplied(255, 214, 10, 110)
        } else {
            self.color
        }
    }

    fn start_annotation(&mut self, point: Pos2) {
        self.draft = Some(match self.tool {
            Tool::Pen | Tool::Highlighter => {
                Annotation::freehand(self.tool, self.annotation_color(), point)
            }
            Tool::Rect => Annotation::shape(ShapeKind::Rect, self.color, point),
            Tool::Ellipse => Annotation::shape(ShapeKind::Ellipse, self.color, point),
            Tool::Arrow => Annotation::shape(ShapeKind::Arrow, self.color, point),
        });
    }

    fn extend_annotation(&mut self, point: Pos2) {
        let Some(draft) = self.draft.as_mut() else {
            return;
        };
        match draft {
            Annotation::Freehand { points, .. } => {
                if points.last().is_none_or(|last| last.distance(point) > 0.002) {
                    points.push(point);
                }
            }
            Annotation::Shape { end, .. } => *end = point,
        }
    }

    fn commit_annotation(&mut self) {
        if let Some(draft) = self.draft.take() {
            self.push_history();
            self.annotations.push(draft);
        }
    }
}

#[derive(Clone, Copy)]
enum MediaMenuAction {
    Open,
    Reveal,
    CopyPath,
}

pub struct DesknoteApp {
    doc: NoteDoc,
    editor: RichEdit<usize>,
    path: Option<PathBuf>,
    title: String,
    saved_html: String,
    saved_title: String,
    dirty: bool,
    confirm: Option<Pending>,
    message: Option<String>,
    force_close: bool,
    changed: bool,
    store: AttachmentStore,
    textures: HashMap<String, Option<TextureHandle>>,
    viewer: Option<ViewerState>,
    new_window_request: bool,
    open_overview_request: bool,
    should_close: bool,
    instance_id: u64,
    settings_open: bool,
    settings_save_dir: String,
    settings_error: Option<String>,
    settings_close_background: bool,
    settings_auto_image: bool,
    settings_auto_text: bool,
    settings_auto_file: bool,
    settings_hotkeys: crate::hotkeys::Hotkeys,
    recording_hotkey: Option<usize>,
    settings_attachment_reference: bool,
    settings_cache_dir: String,
    settings_cache_status: Option<String>,
    settings_delete_on_paste: bool,
    settings_autostart: bool,
    focus_pending: bool,
    is_root: bool,
    quit_requested: bool,
    zoom: f32,
    find_open: bool,
    find_query: String,
    find_matches: Vec<FindMatch>,
    find_index: usize,
    find_focus_pending: bool,
    find_scroll_pending: bool,
    collapsed: bool,
    expanded_size: Option<egui::Vec2>,
    expanded_maximized: bool,
    delete_confirm: bool,
    title_editing: bool,
    title_draft: String,
    title_focus_pending: bool,
}

impl DesknoteApp {
    fn new_window(_ctx: &egui::Context, initial: Option<PathBuf>, is_root: bool) -> Self {
        static NEXT_INSTANCE: AtomicU64 = AtomicU64::new(1);
        let instance_id = NEXT_INSTANCE.fetch_add(1, Ordering::Relaxed);
        let doc = NoteDoc::empty();
        let saved_html = doc.to_html();
        let mut editor: RichEdit<usize> = RichEdit::new(Id::unique(("note-editor", instance_id)))
            .with_clipboard(&crate::clipboard::SYSTEM_CLIPBOARD);
        editor.select(doc.caret_at_start());
        let mut app = Self {
            doc,
            editor,
            path: None,
            title: UNTITLED.to_string(),
            saved_html,
            saved_title: UNTITLED.to_string(),
            dirty: false,
            confirm: None,
            message: None,
            force_close: false,
            changed: false,
            store: AttachmentStore::load(),
            textures: HashMap::new(),
            viewer: None,
            new_window_request: false,
            open_overview_request: false,
            should_close: false,
            instance_id,
            settings_open: false,
            settings_save_dir: String::new(),
            settings_error: None,
            settings_close_background: true,
            settings_auto_image: true,
            settings_auto_text: true,
            settings_auto_file: true,
            settings_hotkeys: crate::hotkeys::Hotkeys::default(),
            recording_hotkey: None,
            settings_attachment_reference: false,
            settings_cache_dir: String::new(),
            settings_cache_status: None,
            settings_delete_on_paste: false,
            settings_autostart: false,
            focus_pending: false,
            is_root,
            quit_requested: false,
            zoom: 1.0,
            find_open: false,
            find_query: String::new(),
            find_matches: Vec::new(),
            find_index: 0,
            find_focus_pending: false,
            find_scroll_pending: false,
            collapsed: false,
            expanded_size: None,
            expanded_maximized: false,
            delete_confirm: false,
            title_editing: false,
            title_draft: String::new(),
            title_focus_pending: false,
        };
        if let Some(path) = initial.filter(|path| path.is_file()) {
            app.load_note_path(&path);
        }
        app
    }

    fn take_new_window_request(&mut self) -> bool {
        std::mem::take(&mut self.new_window_request)
    }

    fn take_open_overview_request(&mut self) -> bool {
        std::mem::take(&mut self.open_overview_request)
    }

    pub fn note_path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn instance_id(&self) -> u64 {
        self.instance_id
    }

    pub fn apply_auto_add(&mut self, id: u64, content: crate::autoadd::AutoContent) {
        let added = match content {
            crate::autoadd::AutoContent::Text(text) => self.doc.append_auto_text(id, &text),
            crate::autoadd::AutoContent::Image(src) => self.doc.append_auto_image(
                id,
                Media::Image {
                    src,
                    alt: String::new(),
                },
            ),
            crate::autoadd::AutoContent::Media(items) => self.doc.append_auto_media(id, items),
        };
        if added {
            self.restore_after_doc_change();
            self.changed = true;
        }
    }

    fn register_pending_delete(&self, from: &Position<usize>, to: &Position<usize>) {
        let html = self.doc.to_html();
        crate::deletepaste::register(
            self.instance_id,
            from.clone(),
            to.clone(),
            crate::deletepaste::doc_hash(&html),
        );
    }

    pub fn apply_paste_delete(
        &mut self,
        from: Position<usize>,
        to: Position<usize>,
        expected_hash: u64,
    ) {
        if crate::deletepaste::doc_hash(&self.doc.to_html()) != expected_hash {
            return;
        }
        if self.doc.remove_range(&from, &to) {
            self.restore_after_doc_change();
            self.changed = true;
        }
    }

    pub fn apply_auto_consume(&mut self, id: u64) {
        if self.doc.remove_auto(id) {
            self.restore_after_doc_change();
            self.changed = true;
        }
    }

    fn restore_after_doc_change(&mut self) {
        let selection = self.editor.selection().cloned();
        self.editor.document_replaced();
        if let Some(sel) = selection {
            let anchor = self.doc.clamp(&sel.anchor);
            let focus = self.doc.clamp(&sel.focus);
            self.editor.select(Selection { anchor, focus });
        }
    }

    fn request_quit(&mut self) {
        self.quit_requested = true;
    }

    fn request_overview(&mut self) {
        self.open_overview_request = true;
    }

    fn hide_on_close(&self) -> bool {
        self.is_root
            && !self.quit_requested
            && settings::close_background()
            && crate::tray::is_ready()
    }

    fn recompute_dirty(&mut self) {
        self.dirty = self.doc.to_html() != self.saved_html || self.title != self.saved_title;
    }

    fn refresh_find(&mut self) {
        if !self.find_open {
            self.find_matches.clear();
            self.find_index = 0;
            return;
        }
        let matches = self.doc.find_matches(&self.find_query);
        if matches != self.find_matches {
            self.find_matches = matches;
            self.find_index = 0;
            self.find_scroll_pending = true;
        }
        if self.find_index >= self.find_matches.len() {
            self.find_index = 0;
        }
    }

    fn step_find(&mut self, delta: isize) {
        if self.find_matches.is_empty() {
            self.find_index = 0;
            return;
        }
        let len = self.find_matches.len() as isize;
        self.find_index = (self.find_index as isize + delta).rem_euclid(len) as usize;
        self.find_scroll_pending = true;
    }

    fn close_find(&mut self) {
        self.find_open = false;
        self.find_query.clear();
        self.find_matches.clear();
        self.find_index = 0;
        self.find_scroll_pending = false;
    }

    fn start_title_edit(&mut self) {
        self.title_draft = self.title.clone();
        self.title_editing = true;
        self.title_focus_pending = true;
    }

    fn commit_title(&mut self) {
        if !self.title_editing {
            return;
        }
        self.title_editing = false;
        let draft = self.title_draft.trim();
        let display: String = draft
            .strip_suffix(".html")
            .or_else(|| draft.strip_suffix(".htm"))
            .unwrap_or(draft)
            .trim()
            .chars()
            .map(|c| {
                if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                    '_'
                } else {
                    c
                }
            })
            .collect();
        let display = display.trim();
        if display.is_empty() || display == self.title {
            return;
        }
        if let Some(path) = self.path.clone() {
            let ext = path
                .extension()
                .map(|e| e.to_string_lossy().into_owned())
                .unwrap_or_else(|| "html".to_string());
            let new_path = path.with_file_name(format!("{display}.{ext}"));
            if new_path != path {
                if new_path.exists() {
                    self.message = Some(format!("同名便笺已存在：{}", new_path.display()));
                    return;
                }
                let html = self.doc.to_html();
                if let Err(error) = fs::rename(&path, &new_path) {
                    self.message = Some(format!("重命名失败：{error}"));
                    return;
                }
                let _ = self.store.sync_note(&path, "");
                let _ = self.store.sync_note(&new_path, &html);
                self.path = Some(new_path);
            }
            self.title = display.to_string();
            self.saved_title = self.title.clone();
            self.dirty = self.doc.to_html() != self.saved_html;
        } else {
            self.title = display.to_string();
            self.dirty = true;
        }
    }

    fn delete_note(&mut self) {
        if let Some(path) = self.path.clone() {
            if let Err(error) = fs::remove_file(&path) {
                if path.exists() {
                    self.message = Some(format!("删除失败：{error}"));
                    return;
                }
            }
            let _ = self.store.sync_note(&path, "");
        }
        self.new_note();
        self.message = Some("已删除便笺".to_string());
    }

    fn toggle_collapse(&mut self, ctx: &egui::Context) {
        if !self.collapsed {
            let info = ctx.input(|input| input.viewport().clone());
            self.expanded_size = info.inner_rect.map(|rect| rect.size());
            self.expanded_maximized = info.maximized.unwrap_or(false);
            if self.expanded_maximized {
                ctx.send_viewport_cmd(ViewportCommand::Maximized(false));
            }
            ctx.send_viewport_cmd(ViewportCommand::Decorations(false));
            ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(egui::vec2(200.0, 120.0)));
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(egui::vec2(220.0, 150.0)));
            self.collapsed = true;
        } else {
            ctx.send_viewport_cmd(ViewportCommand::Decorations(true));
            if let Some(size) = self.expanded_size.take() {
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
            }
            ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(egui::vec2(640.0, 480.0)));
            if self.expanded_maximized {
                ctx.send_viewport_cmd(ViewportCommand::Maximized(true));
            }
            self.collapsed = false;
        }
        ctx.request_repaint();
    }

    fn new_note(&mut self) {
        self.close_find();
        self.title_editing = false;
        self.textures.clear();
        self.doc = NoteDoc::empty();
        self.path = None;
        self.title = UNTITLED.to_string();
        self.saved_html = self.doc.to_html();
        self.saved_title = self.title.clone();
        self.dirty = false;
        self.message = None;
        self.editor.document_replaced();
        self.editor.select(self.doc.caret_at_start());
    }

    fn open_note(&mut self) {
        let mut dialog = rfd::FileDialog::new()
            .add_filter("网页便笺", &["html", "htm"])
            .add_filter("所有文件", &["*"]);
        if let Some(path) = &self.path {
            if let Some(dir) = path.parent() {
                dialog = dialog.set_directory(dir);
            }
        }
        let Some(path) = dialog.pick_file() else {
            return;
        };
        self.load_note_path(&path);
    }

    fn load_note_path(&mut self, path: &Path) {
        match fs::read_to_string(path) {
            Ok(html) => {
                self.close_find();
                self.title_editing = false;
                self.textures.clear();
                self.doc = NoteDoc::from_html(&html);
                self.title = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| UNTITLED.to_string());
                self.path = Some(path.to_path_buf());
                self.saved_html = self.doc.to_html();
                self.saved_title = self.title.clone();
                self.dirty = false;
                self.message = None;
                if let Err(error) = self.store.sync_note(path, &self.saved_html.clone()) {
                    self.message = Some(format!("附件索引更新失败：{error}"));
                }
                self.editor.document_replaced();
                self.editor.select(self.doc.caret_at_start());
            }
            Err(error) => self.message = Some(format!("打开失败：{error}")),
        }
    }

    fn save_note(&mut self) -> bool {
        let content = self.doc.to_html();
        let target = if let Some(path) = &self.path {
            let desired_name = safe_note_name(&self.title);
            let new_path = path
                .parent()
                .map(|dir| dir.join(&desired_name))
                .unwrap_or_else(|| PathBuf::from(&desired_name));
            let same = path
                .file_name()
                .map(|n| n.to_string_lossy().eq_ignore_ascii_case(&desired_name))
                .unwrap_or(false);
            if !same && new_path.exists() {
                self.message = Some(format!("同名便笺已存在：{}", new_path.display()));
                return false;
            }
            Some((new_path, Some(path.clone())))
        } else {
            let name = safe_note_name(&self.title);
            let save_dir = load_save_dir();
            if let Some(dir) = &save_dir {
                let direct = dir.join(&name);
                if !direct.exists() {
                    return self.write_saved(&direct, &content, None);
                }
            }
            let mut dialog = rfd::FileDialog::new()
                .add_filter("网页便笺", &["html", "htm"])
                .set_file_name(&name);
            if let Some(dir) = &save_dir {
                if dir.is_dir() {
                    dialog = dialog.set_directory(dir);
                }
            }
            match dialog.save_file() {
                Some(path) => Some((ensure_html_extension(path), None)),
                None => return false,
            }
        };

        let Some((new_path, old_path)) = target else {
            return false;
        };
        self.write_saved(&new_path, &content, old_path)
    }

    fn write_saved(
        &mut self,
        new_path: &Path,
        content: &str,
        old_path: Option<PathBuf>,
    ) -> bool {
        if let Err(error) = fs::write(new_path, content) {
            self.message = Some(format!("保存失败：{error}"));
            return false;
        }
        if let Some(old) = old_path {
            let same = old
                .file_name()
                .zip(new_path.file_name())
                .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b));
            if !same || old != new_path {
                let _ = fs::remove_file(&old);
            }
        }
        let index_error = self.store.sync_note(new_path, content).err();
        self.path = Some(new_path.to_path_buf());
        self.title = new_path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| UNTITLED.to_string());
        self.saved_html = content.to_string();
        self.saved_title = self.title.clone();
        self.dirty = false;
        self.message = Some(match index_error {
            Some(error) => format!("已保存（附件索引更新失败：{error}）"),
            None => "已保存".to_string(),
        });
        true
    }

    fn undo_or_redo(&mut self, redo: bool) -> bool {
        let selection = self.editor.selection().cloned();
        let changed = if redo { self.doc.redo() } else { self.doc.undo() };
        if changed {
            self.editor.document_replaced();
            if let Some(sel) = selection {
                let anchor = self.doc.clamp(&sel.anchor);
                let focus = self.doc.clamp(&sel.focus);
                self.editor.select(Selection { anchor, focus });
            }
        }
        changed
    }

    fn handle_media_events(&mut self, ui: &mut Ui) -> bool {
        let mut pasted_images = Vec::new();
        if self.editor.has_focus(ui.ctx()) {
            ui.input_mut(|input| {
                input.events.retain(|event| match event {
                    Event::PasteImage(image) => {
                        pasted_images.push(image.clone());
                        false
                    }
                    _ => true,
                });
            });
        }
        let dropped = ui.input(|input| input.raw.dropped_files.clone());
        if pasted_images.is_empty() && dropped.is_empty() {
            return false;
        }
        let mut changed = false;
        for image in pasted_images {
            match media_from_color_image(&self.store, &image) {
                Ok(media) => changed |= self.insert_media(media),
                Err(error) => self.message = Some(format!("粘贴图片失败：{error}")),
            }
        }
        for file in dropped {
            let path = file.path().to_path_buf();
            if !path.is_file() {
                continue;
            }
            match media_from_path(&self.store, &path) {
                Ok(media) => changed |= self.insert_media(media),
                Err(error) => self.message = Some(format!("导入文件失败：{error}")),
            }
        }
        changed
    }

    fn insert_media(&mut self, media: Media) -> bool {
        let selection = self
            .editor
            .selection()
            .cloned()
            .unwrap_or_else(|| self.doc.caret_at_start());
        let Some(position) = self.doc.insert_media(&selection, media) else {
            return false;
        };
        self.editor.document_replaced();
        self.editor.select(Selection::caret(position));
        true
    }

    fn image_texture(&mut self, ctx: &egui::Context, src: &str) -> Option<TextureHandle> {
        if !self.textures.contains_key(src) {
            let scale = ctx.pixels_per_point().clamp(1.0, 2.0);
            let zoom = if self.collapsed { self.zoom * 0.7 } else { self.zoom };
            let max_w = (IMAGE_BOX_W * zoom * scale).round() as u32;
            let max_h = (IMAGE_BOX_H * zoom * scale).round() as u32;
            let handle = self
                .store
                .load_thumbnail(src, max_w, max_h)
                .map(|(image, size)| {
                    let color = egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw());
                    ctx.load_texture(src.to_string(), color, TextureOptions::LINEAR)
                });
            self.textures.insert(src.to_string(), handle);
        }
        self.textures.get(src).cloned().flatten()
    }

    fn media_path(&self, media: &Media) -> Option<PathBuf> {
        match media {
            Media::Image { src, .. } => self.store.resolve(src),
            Media::File { file, .. } => self.store.resolve_key(file),
        }
    }

    fn open_media_file(&mut self, media: &Media) {
        match self.media_path(media) {
            Some(path) => {
                if let Err(error) = open_path(&path) {
                    self.message = Some(error);
                }
            }
            None => self.message = Some("找不到附件文件".to_string()),
        }
    }

    fn reveal_media(&mut self, media: &Media) {
        match self.media_path(media) {
            Some(path) => {
                if let Err(error) = reveal_path(&path) {
                    self.message = Some(error);
                }
            }
            None => self.message = Some("找不到附件文件".to_string()),
        }
    }

    fn collect_image_sources(&self) -> Vec<(String, String, usize, usize)> {
        let mut out = Vec::new();
        for p in 0..self.doc.paragraph_count() {
            let Some(cells) = self.doc.paragraph_cells(p) else {
                continue;
            };
            for (offset, cell) in cells.iter().enumerate() {
                if let Cell::Media(Media::Image { src, alt }, _) = cell {
                    out.push((src.clone(), alt.clone(), p, offset));
                }
            }
        }
        out
    }

    fn open_viewer_for(&mut self, src: &str, paragraph: usize, offset: usize) {
        let sources = self.collect_image_sources();
        if sources.is_empty() {
            return;
        }
        let index = sources
            .iter()
            .position(|(candidate, _, p, o)| {
                candidate == src && *p == paragraph && *o == offset
            })
            .or_else(|| sources.iter().position(|(candidate, _, _, _)| candidate == src))
            .unwrap_or(0);
        self.viewer = Some(ViewerState::new(sources, index));
    }

    fn save_annotated_image(
        &self,
        src: &str,
        annotations: &[Annotation],
    ) -> Result<String, String> {
        let (mut image, _) = self
            .store
            .load_full(src, 4096)
            .ok_or_else(|| "无法读取原图".to_string())?;
        crate::annotate::rasterize(&mut image, annotations);
        let png = crate::annotate::encode_png(&image)?;
        let key = self.store.import_bytes(&png)?;
        Ok(format!("attachment://{key}"))
    }

    fn show_viewer(&mut self, ui: &mut Ui) {
        let Some(mut viewer) = self.viewer.take() else {
            return;
        };
        let ctx = ui.ctx().clone();
        let screen = ctx.content_rect();
        let (esc, prev, next) = ctx.input_mut(|input| {
            (
                input.consume_key(Modifiers::default(), Key::Escape),
                input.consume_key(Modifiers::default(), Key::ArrowLeft),
                input.consume_key(Modifiers::default(), Key::ArrowRight),
            )
        });
        let mut close = false;
        if esc {
            if viewer.editing {
                viewer.cancel_edit();
            } else {
                close = true;
            }
        }
        if !viewer.editing {
            if prev && viewer.index > 0 {
                viewer.index -= 1;
                viewer.reset();
            }
            if next && viewer.index + 1 < viewer.sources.len() {
                viewer.index += 1;
                viewer.reset();
            }
        }
        if viewer.texture.is_none() && !viewer.failed {
            let src = viewer.sources[viewer.index].0.clone();
            let max_side = ctx.input(|input| input.max_texture_side).min(2048) as u32;
            match self.store.load_full(&src, max_side) {
                Some((image, size)) => {
                    let color = egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw());
                    viewer.texture = Some(ctx.load_texture(
                        format!("viewer-{}", viewer.index),
                        color,
                        TextureOptions::LINEAR,
                    ));
                }
                None => viewer.failed = true,
            }
        }

        let mut prev_clicked = false;
        let mut next_clicked = false;
        let mut save_annotation = false;
        egui::Area::new(Id::unique(("image-viewer", self.instance_id)))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .show(&ctx, |ui| {
                ui.set_min_size(screen.size());
                ui.set_max_size(screen.size());
                let painter = ui.painter().clone();
                painter.rect_filled(screen, CornerRadius::ZERO, Color32::from_black_alpha(238));
                let response = ui.interact(
                    screen,
                    Id::unique(("viewer-canvas", self.instance_id)),
                    Sense::click_and_drag(),
                );
                if !viewer.editing {
                    if response.dragged() {
                        viewer.pan += response.drag_delta();
                    }
                    if response.double_clicked() {
                        viewer.zoom = 1.0;
                        viewer.pan = egui::Vec2::ZERO;
                    }
                }
                if response.hovered() {
                    let scroll = ui.input(|input| input.smooth_scroll_delta.y);
                    if scroll != 0.0 {
                        viewer.zoom = (viewer.zoom * (1.0 + scroll * 0.0015)).clamp(0.2, 16.0);
                    }
                    if !viewer.editing {
                        ui.ctx().set_cursor_icon(if response.dragged() {
                            egui::CursorIcon::Grabbing
                        } else {
                            egui::CursorIcon::Grab
                        });
                    }
                }
                let content_area = Rect::from_min_max(
                    screen.min + egui::vec2(0.0, 44.0),
                    screen.max
                        - egui::vec2(0.0, if viewer.editing { 96.0 } else { 28.0 }),
                );
                let image_rect = viewer.texture.as_ref().and_then(|texture| {
                    let [tw, th] = texture.size();
                    if tw == 0 || th == 0 {
                        return None;
                    }
                    let fit = (content_area.width() / tw as f32)
                        .min(content_area.height() / th as f32)
                        .min(1.0);
                    let scale = fit * viewer.zoom;
                    let size = egui::vec2(tw as f32 * scale, th as f32 * scale);
                    Some(Rect::from_center_size(content_area.center() + viewer.pan, size))
                });
                if let (Some(texture), Some(rect)) = (&viewer.texture, image_rect) {
                    painter.image(
                        texture.id(),
                        rect,
                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                        Color32::WHITE,
                    );
                    for annotation in &viewer.annotations {
                        crate::annotate::paint(&painter, rect, annotation);
                    }
                    if let Some(draft) = &viewer.draft {
                        crate::annotate::paint(&painter, rect, draft);
                    }
                } else if viewer.failed {
                    painter.text(
                        content_area.center(),
                        Align2::CENTER_CENTER,
                        "图片无法加载",
                        FontId::proportional(16.0),
                        Color32::WHITE,
                    );
                } else {
                    painter.text(
                        content_area.center(),
                        Align2::CENTER_CENTER,
                        "正在加载…",
                        FontId::proportional(16.0),
                        Color32::WHITE,
                    );
                }
                if viewer.editing {
                    if let Some(rect) = image_rect {
                        let area = ui.interact(
                            rect,
                            Id::unique(("viewer-annotate", self.instance_id)),
                            Sense::click_and_drag(),
                        );
                        let normalize = |pos: Pos2| {
                            Pos2::new(
                                ((pos.x - rect.min.x) / rect.width()).clamp(0.0, 1.0),
                                ((pos.y - rect.min.y) / rect.height()).clamp(0.0, 1.0),
                            )
                        };
                        if area.drag_started() {
                            if let Some(pos) = area.interact_pointer_pos() {
                                viewer.start_annotation(normalize(pos));
                            }
                        }
                        if area.dragged() {
                            if let Some(pos) = area.interact_pointer_pos() {
                                viewer.extend_annotation(normalize(pos));
                            }
                        }
                        if area.drag_stopped() {
                            viewer.commit_annotation();
                        }
                        if area.clicked() {
                            if let Some(pos) = area.interact_pointer_pos() {
                                viewer.start_annotation(normalize(pos));
                                viewer.commit_annotation();
                            }
                        }
                    }
                }
                painter.text(
                    Pos2::new(screen.center().x, screen.min.y + 16.0),
                    Align2::CENTER_TOP,
                    format!(
                        "{} / {}   {:.0}%",
                        viewer.index + 1,
                        viewer.sources.len(),
                        viewer.zoom * 100.0
                    ),
                    FontId::proportional(14.0),
                    Color32::WHITE,
                );
                painter.text(
                    Pos2::new(screen.center().x, screen.max.y - 12.0),
                    Align2::CENTER_BOTTOM,
                    if viewer.editing {
                        "拖动标注 · 滚轮缩放 · Esc 取消"
                    } else {
                        "滚轮缩放 · 拖动平移 · ← / → 切换 · Esc 关闭"
                    },
                    FontId::proportional(13.0),
                    Color32::from_white_alpha(190),
                );
                let button_fill = Color32::from_black_alpha(110);
                let toolbar_fill = Color32::from_rgb(38, 38, 44);
                let top = screen.min.y + 10.0;
                let edit_label = if viewer.editing { "完成标注" } else { "编辑" };
                if ui
                    .put(
                        Rect::from_min_size(
                            Pos2::new(screen.min.x + 16.0, top),
                            egui::vec2(84.0, 28.0),
                        ),
                        egui::Button::new(RichText::new(edit_label).color(Color32::WHITE))
                            .fill(if viewer.editing {
                                Color32::from_rgb(11, 99, 246)
                            } else {
                                button_fill
                            }),
                    )
                    .clicked()
                {
                    if viewer.editing {
                        if viewer.annotations.is_empty() {
                            viewer.cancel_edit();
                        } else {
                            save_annotation = true;
                        }
                    } else {
                        viewer.editing = true;
                        viewer.draft = None;
                    }
                }
                if !viewer.editing {
                    if ui
                        .put(
                            Rect::from_min_size(
                                Pos2::new(screen.min.x + 220.0, top),
                                egui::vec2(64.0, 28.0),
                            ),
                            egui::Button::new(RichText::new("上一张").color(Color32::WHITE))
                                .fill(button_fill),
                        )
                        .clicked()
                    {
                        prev_clicked = true;
                    }
                    if ui
                        .put(
                            Rect::from_min_size(
                                Pos2::new(screen.min.x + 290.0, top),
                                egui::vec2(64.0, 28.0),
                            ),
                            egui::Button::new(RichText::new("下一张").color(Color32::WHITE))
                                .fill(button_fill),
                        )
                        .clicked()
                    {
                        next_clicked = true;
                    }
                }
                let close_label = if viewer.editing { "取消" } else { "关闭" };
                if ui
                    .put(
                        Rect::from_min_size(
                            Pos2::new(screen.max.x - 76.0, top),
                            egui::vec2(64.0, 28.0),
                        ),
                        egui::Button::new(RichText::new(close_label).color(Color32::WHITE))
                            .fill(button_fill),
                    )
                    .clicked()
                {
                    if viewer.editing {
                        viewer.cancel_edit();
                    } else {
                        close = true;
                    }
                }
                if viewer.editing {
                    let y = screen.max.y - 68.0;
                    let mut x = screen.center().x - 316.0;
                    let tools = [
                        ("画笔", Tool::Pen),
                        ("荧光", Tool::Highlighter),
                        ("矩形", Tool::Rect),
                        ("椭圆", Tool::Ellipse),
                        ("箭头", Tool::Arrow),
                    ];
                    for (label, tool) in tools {
                        let active = viewer.tool == tool;
                        if ui
                            .put(
                                Rect::from_min_size(pos2(x, y), egui::vec2(58.0, 28.0)),
                                egui::Button::new(label).fill(if active {
                                    Color32::from_rgb(11, 99, 246)
                                } else {
                                    toolbar_fill
                                }),
                            )
                            .clicked()
                        {
                            viewer.tool = tool;
                        }
                        x += 62.0;
                    }
                    x += 6.0;
                    let colors = [
                        Color32::from_rgb(17, 17, 17),
                        Color32::from_rgb(255, 59, 48),
                        Color32::from_rgb(255, 149, 0),
                        Color32::from_rgb(52, 199, 89),
                        Color32::from_rgb(0, 122, 255),
                    ];
                    for color in colors {
                        let active = viewer.color == color;
                        if ui
                            .put(
                                Rect::from_min_size(pos2(x, y + 3.0), egui::vec2(22.0, 22.0)),
                                egui::Button::new("").fill(color).stroke(Stroke::new(
                                    if active { 2.0 } else { 1.0 },
                                    if active {
                                        Color32::WHITE
                                    } else {
                                        Color32::from_white_alpha(60)
                                    },
                                )),
                            )
                            .clicked()
                        {
                            viewer.color = color;
                        }
                        x += 26.0;
                    }
                    x += 8.0;
                    let can_undo = !viewer.history.is_empty();
                    let can_redo = !viewer.future.is_empty();
                    let can_clear = !viewer.annotations.is_empty();
                    if ui
                        .put(
                            Rect::from_min_size(pos2(x, y), egui::vec2(52.0, 28.0)),
                            egui::Button::new(RichText::new("撤销").color(if can_undo {
                                Color32::WHITE
                            } else {
                                Color32::from_white_alpha(90)
                            }))
                            .fill(toolbar_fill),
                        )
                        .clicked()
                        && can_undo
                    {
                        viewer.future.push(viewer.annotations.clone());
                        if let Some(previous) = viewer.history.pop() {
                            viewer.annotations = previous;
                        }
                    }
                    x += 56.0;
                    if ui
                        .put(
                            Rect::from_min_size(pos2(x, y), egui::vec2(52.0, 28.0)),
                            egui::Button::new(RichText::new("重做").color(if can_redo {
                                Color32::WHITE
                            } else {
                                Color32::from_white_alpha(90)
                            }))
                            .fill(toolbar_fill),
                        )
                        .clicked()
                        && can_redo
                    {
                        viewer.history.push(viewer.annotations.clone());
                        if let Some(next) = viewer.future.pop() {
                            viewer.annotations = next;
                        }
                    }
                    x += 56.0;
                    if ui
                        .put(
                            Rect::from_min_size(pos2(x, y), egui::vec2(52.0, 28.0)),
                            egui::Button::new(RichText::new("清空").color(if can_clear {
                                Color32::WHITE
                            } else {
                                Color32::from_white_alpha(90)
                            }))
                            .fill(toolbar_fill),
                        )
                        .clicked()
                        && can_clear
                    {
                        viewer.push_history();
                        viewer.annotations.clear();
                    }
                }
            });
        if prev_clicked && viewer.index > 0 {
            viewer.index -= 1;
            viewer.reset();
        }
        if next_clicked && viewer.index + 1 < viewer.sources.len() {
            viewer.index += 1;
            viewer.reset();
        }
        if save_annotation {
            let (paragraph, offset) = viewer.origin();
            let old_src = viewer.sources[viewer.index].0.clone();
            match self.save_annotated_image(&old_src, &viewer.annotations) {
                Ok(new_src) => {
                    if self.doc.replace_image_src(paragraph, offset, &new_src) {
                        self.editor.document_replaced();
                        self.textures.remove(&old_src);
                        viewer.sources[viewer.index].0 = new_src;
                        viewer.reset();
                        self.changed = true;
                        self.recompute_dirty();
                        self.message = Some("标注已保存".to_string());
                    } else {
                        self.message = Some("保存标注失败：找不到图片".to_string());
                    }
                }
                Err(error) => self.message = Some(format!("保存标注失败：{error}")),
            }
        }
        if !close {
            self.viewer = Some(viewer);
        }
    }

    fn draw_paragraph(
        &mut self,
        ui: &mut Ui,
        index: usize,
        width: f32,
        ink: Color32,
        matches: &[FindMatch],
    ) {
        let cells: Vec<Cell> = self
            .doc
            .paragraph_cells(index)
            .unwrap_or(&[])
            .to_vec();
        let scale = if self.collapsed { self.zoom * 0.7 } else { self.zoom };
        let text_size = TEXT_SIZE * scale;
        let line_height = LINE_HEIGHT * scale;
        let para_matches: Vec<(usize, usize, bool)> = matches
            .iter()
            .enumerate()
            .filter(|(_, m)| m.paragraph == index)
            .map(|(i, m)| (m.start, m.end, i == self.find_index))
            .collect();
        let highlight_at = |offset: usize| -> u8 {
            for (start, end, active) in &para_matches {
                if *start <= offset && offset < *end {
                    return if *active { 2 } else { 1 };
                }
            }
            0
        };
        let mut job = ParagraphJob::new(LayoutJob {
            wrap: TextWrapping {
                max_width: width,
                ..Default::default()
            },
            ..Default::default()
        });
        let mut media_cells: Vec<(usize, Media)> = Vec::new();
        let mut i = 0;
        while i < cells.len() {
            match &cells[i] {
                Cell::Media(media, _) => {
                    media_cells.push((i, media.clone()));
                    match media {
                        Media::Image { .. } => job.atom(
                            IMAGE_ATOM,
                            1,
                            atom_format(IMAGE_ATOM_FONT * scale, IMAGE_BOX_H * scale),
                        ),
                        Media::File { .. } => job.atom(
                            FILE_ATOM,
                            1,
                            atom_format(FILE_ATOM_FONT * scale, FILE_BOX_H * scale),
                        ),
                    }
                    i += 1;
                }
                Cell::Text(_, marks, _) => {
                    let marks = *marks;
                    let highlight = highlight_at(i);
                    let mut run = String::new();
                    while i < cells.len() {
                        match &cells[i] {
                            Cell::Text(c, m, _) if *m == marks && highlight_at(i) == highlight => {
                                run.push(*c);
                                i += 1;
                            }
                            _ => break,
                        }
                    }
                    let mut format = text_format(marks, ink, text_size, line_height);
                    match highlight {
                        1 => format.background = Color32::from_rgb(255, 235, 150),
                        2 => format.background = Color32::from_rgb(255, 190, 80),
                        _ => {}
                    }
                    job.text(&run, format);
                }
            }
        }
        if job.is_empty() {
            job.atom(
                " ",
                0,
                text_format(Marks::default(), ink, text_size, line_height),
            );
        }
        let (job, map) = job.into_parts();
        let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
        let height = galley.size().y.max(line_height);
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(width, height), Sense::click_and_drag());
        let origin = rect.min;
        if self.find_scroll_pending {
            if let Some(active) = matches.get(self.find_index) {
                if active.paragraph == index {
                    if let Some(target) = galley_range_rect(&galley, active.start, active.end) {
                        let target = target.translate(origin.to_vec2());
                        ui.scroll_to_rect(
                            target.expand2(egui::vec2(0.0, 80.0)),
                            Some(Align::Center),
                        );
                    }
                    self.find_scroll_pending = false;
                }
            }
        }
        let atom_rects: Vec<(Rect, Media, usize)> = media_cells
            .into_iter()
            .filter_map(|(offset, media)| {
                let start = map.to_galley(offset);
                let end = map.to_galley(offset + 1);
                galley_range_rect(&galley, start, end)
                    .map(|r| (r.translate(origin.to_vec2()), media, offset))
            })
            .collect();
        let laid = Laid {
            galley,
            map,
            origin,
        };
        self.editor.paragraph(ui, &response, &index, laid);
        let mut menu_action: Option<Action> = None;
        let has_selection = self
            .editor
            .selection()
            .is_some_and(|selection| !selection.is_caret());
        response.context_menu(|ui| {
            if ui
                .add_enabled(has_selection, egui::Button::new("剪切    Ctrl+X"))
                .clicked()
            {
                menu_action = Some(Action::Cut);
                ui.close();
            }
            if ui
                .add_enabled(has_selection, egui::Button::new("复制    Ctrl+C"))
                .clicked()
            {
                menu_action = Some(Action::Copy);
                ui.close();
            }
            ui.separator();
            if ui.button("全选    Ctrl+A").clicked() {
                menu_action = Some(Action::SelectAll);
                ui.close();
            }
        });
        let selection = self.editor.selection().cloned();
        for (atom_rect, media, offset) in atom_rects {
            self.paint_media(ui, atom_rect, &media, index, offset, selection.as_ref());
            let media_response = ui
                .interact(
                    atom_rect,
                    ui.scope_id().with(("media", index, offset)),
                    Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if media_response.clicked() {
                match &media {
                    Media::Image { src, .. } => self.open_viewer_for(src, index, offset),
                    Media::File { .. } => self.open_media_file(&media),
                }
            }
            let mut menu_action: Option<MediaMenuAction> = None;
            media_response.context_menu(|ui| {
                if ui.button("打开").clicked() {
                    menu_action = Some(MediaMenuAction::Open);
                    ui.close();
                }
                if ui.button("在资源管理器中显示").clicked() {
                    menu_action = Some(MediaMenuAction::Reveal);
                    ui.close();
                }
                if matches!(media, Media::File { .. }) && ui.button("复制路径").clicked() {
                    menu_action = Some(MediaMenuAction::CopyPath);
                    ui.close();
                }
            });
            if let Some(action) = menu_action {
                match action {
                    MediaMenuAction::Open => match &media {
                        Media::Image { src, .. } => self.open_viewer_for(src, index, offset),
                        Media::File { .. } => self.open_media_file(&media),
                    },
                    MediaMenuAction::Reveal => self.reveal_media(&media),
                    MediaMenuAction::CopyPath => match self.media_path(&media) {
                        Some(path) => {
                            ui.ctx().copy_text(path.to_string_lossy().into_owned());
                            self.message = Some("已复制路径".to_string());
                        }
                        None => self.message = Some("找不到附件文件".to_string()),
                    },
                }
            }
        }
        if let Some(action) = menu_action {
            self.run_action(ui, action);
        }
    }

    fn paint_media(
        &mut self,
        ui: &Ui,
        rect: Rect,
        media: &Media,
        paragraph: usize,
        offset: usize,
        selection: Option<&Selection<usize>>,
    ) {
        if rect.width() <= 1.0 || rect.height() <= 1.0 {
            return;
        }
        let ctx = ui.ctx().clone();
        let painter = ui.painter();
        let selected = selection.is_some_and(|sel| position_selected(sel, paragraph, offset));
        match media {
            Media::Image { src, alt } => {
                let background = Color32::from_rgb(244, 244, 246);
                painter.rect_filled(rect, CornerRadius::same(6), background);
                painter.rect_stroke(
                    rect,
                    CornerRadius::same(6),
                    Stroke::new(1.0, Color32::from_black_alpha(18)),
                    StrokeKind::Inside,
                );
                let inner = rect.shrink(3.0);
                if let Some(texture) = self.image_texture(&ctx, src) {
                    let [tw, th] = texture.size();
                    if tw > 0 && th > 0 {
                        let scale = (inner.width() / tw as f32).min(inner.height() / th as f32);
                        let size = egui::vec2(tw as f32 * scale, th as f32 * scale);
                        let image_rect = Rect::from_center_size(inner.center(), size);
                        painter.image(
                            texture.id(),
                            image_rect,
                            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    }
                } else {
                    let label = if alt.is_empty() {
                        "图片无法加载"
                    } else {
                        alt.as_str()
                    };
                    painter.text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        label,
                        FontId::proportional(13.0),
                        Color32::from_gray(110),
                    );
                }
                if selected {
                    painter.rect_stroke(
                        rect.expand(1.0),
                        CornerRadius::same(7),
                        Stroke::new(2.0, Color32::from_rgb(11, 99, 246)),
                        StrokeKind::Outside,
                    );
                }
            }
            Media::File { name, size, .. } => {
                let card = rect.shrink(2.0);
                painter.rect_filled(card, CornerRadius::same(6), Color32::from_rgb(245, 246, 248));
                painter.rect_stroke(
                    card,
                    CornerRadius::same(6),
                    Stroke::new(1.0, Color32::from_rgb(224, 226, 232)),
                    StrokeKind::Inside,
                );
                let badge_width = 34.0_f32.min((card.width() * 0.28).max(20.0));
                let badge = Rect::from_min_size(
                    card.min + egui::vec2(4.0, 4.0),
                    egui::vec2(badge_width, (card.height() - 8.0).max(12.0)),
                );
                painter.rect_filled(
                    badge,
                    CornerRadius::same(4),
                    Color32::from_rgb(11, 99, 246),
                );
                let ext = name
                    .rsplit_once('.')
                    .map(|(_, ext)| ext.to_ascii_uppercase())
                    .unwrap_or_else(|| "FILE".to_string());
                let ext: String = ext.chars().take(4).collect();
                painter.text(
                    badge.center(),
                    Align2::CENTER_CENTER,
                    ext,
                    FontId::proportional(10.0),
                    Color32::WHITE,
                );
                let text_x = badge.max.x + 8.0;
                let max_width = (card.max.x - text_x - 8.0).max(16.0);
                let name_galley = fit_text(
                    painter,
                    name,
                    max_width,
                    FontId::proportional(13.0),
                    Color32::from_rgb(32, 33, 36),
                );
                painter.galley(
                    Pos2::new(text_x, card.min.y + 4.0),
                    name_galley,
                    Color32::from_rgb(32, 33, 36),
                );
                painter.text(
                    Pos2::new(text_x, card.max.y - 3.0),
                    Align2::LEFT_BOTTOM,
                    format_size(*size),
                    FontId::proportional(11.0),
                    Color32::from_gray(120),
                );
            }
        }
    }

    fn copy_selection_now(&mut self, ui: &Ui, register_delete: bool) {
        let Some(selection) = self.editor.selection().cloned() else {
            return;
        };
        if selection.is_caret() {
            return;
        }
        let anchor = (selection.anchor.paragraph, selection.anchor.offset);
        let focus = (selection.focus.paragraph, selection.focus.offset);
        let (from, to) = if anchor <= focus {
            (selection.anchor, selection.focus)
        } else {
            (selection.focus, selection.anchor)
        };
        let Some(text) = self.doc.selected_text(&from, &to) else {
            return;
        };
        let Some(fragment) = self.doc.fragment(&from, &to) else {
            return;
        };
        let Some(html) = self.doc.html(&fragment) else {
            return;
        };
        crate::clipboard::SYSTEM_CLIPBOARD.put(ui.ctx(), &text, Some(&html));
        if register_delete {
            self.register_pending_delete(&from, &to);
        }
        self.message = Some("已复制".to_string());
    }

    fn cut_selection_now(&mut self, ui: &Ui) {
        self.copy_selection_now(ui, false);
        let Some(selection) = self.editor.selection().cloned() else {
            return;
        };
        if selection.is_caret() {
            return;
        }
        let anchor = (selection.anchor.paragraph, selection.anchor.offset);
        let focus = (selection.focus.paragraph, selection.focus.offset);
        let (from, to) = if anchor <= focus {
            (selection.anchor, selection.focus)
        } else {
            (selection.focus, selection.anchor)
        };
        if self.doc.remove_range(&from, &to) {
            self.restore_after_doc_change();
            self.changed = true;
            self.message = Some("已剪切".to_string());
        }
    }

    fn select_all(&mut self) {
        self.editor.select(Selection {
            anchor: self.doc.caret_at_start().anchor,
            focus: self.doc.end_position(),
        });
    }

    fn paste_history_entry(&mut self, entry: &crate::history::HistoryEntry) {
        let selection = self
            .editor
            .selection()
            .cloned()
            .unwrap_or_else(|| self.doc.caret_at_start());
        if let Some(position) = self.doc.insert_html(&selection, &entry.html) {
            self.editor.document_replaced();
            self.editor.select(Selection::caret(position));
            self.changed = true;
        }
    }

    fn run_action(&mut self, ui: &Ui, action: Action) {
        match action {
            Action::NewWindow => {
                self.new_window_request = true;
            }
            Action::OpenOverview => {
                self.open_overview_request = true;
            }
            Action::OpenSettings => {
                self.settings_save_dir = crate::settings::save_dir()
                    .map(|dir| dir.to_string_lossy().into_owned())
                    .unwrap_or_default();
                self.settings_error = None;
                self.settings_close_background = settings::close_background();
                let (image, text, file) = crate::autoadd::load_flags();
                self.settings_auto_image = image;
                self.settings_auto_text = text;
                self.settings_auto_file = file;
                self.settings_hotkeys = crate::hotkeys::load();
                self.recording_hotkey = None;
                self.settings_attachment_reference = settings::reference_attachments();
                self.settings_cache_dir = settings::cache_dir()
                    .map(|dir| dir.to_string_lossy().into_owned())
                    .unwrap_or_default();
                self.settings_cache_status = None;
                self.settings_delete_on_paste = settings::delete_on_paste();
                self.settings_autostart = settings::autostart_enabled();
                self.settings_open = true;
            }
            Action::Open => {
                if self.dirty {
                    self.confirm = Some(Pending::Open);
                } else {
                    self.open_note();
                }
            }
            Action::Save => {
                self.save_note();
            }
            Action::Undo => {
                if self.undo_or_redo(false) {
                    self.recompute_dirty();
                }
            }
            Action::Redo => {
                if self.undo_or_redo(true) {
                    self.recompute_dirty();
                }
            }
            Action::Toggle(mark) => {
                if self.editor.toggle(&mut self.doc, mark) {
                    self.changed = true;
                }
            }
            Action::DeleteNote => {
                self.delete_confirm = true;
            }
            Action::ToggleCollapse => {
                self.toggle_collapse(ui.ctx());
            }
            Action::ZoomIn => {
                self.zoom = clamp_zoom(self.zoom + 0.1);
            }
            Action::ZoomOut => {
                self.zoom = clamp_zoom(self.zoom - 0.1);
            }
            Action::ZoomReset => {
                self.zoom = 1.0;
            }
            Action::OpenFind => {
                self.find_open = true;
                self.find_focus_pending = true;
                self.find_scroll_pending = true;
                self.refresh_find();
            }
            Action::Cut => {
                self.cut_selection_now(ui);
            }
            Action::Copy => {
                self.copy_selection_now(ui, true);
            }
            Action::SelectAll => {
                self.select_all();
            }
        }
        ui.ctx().request_repaint();
    }

    fn stop_hotkey_recording(&mut self) {
        if self.recording_hotkey.take().is_some() {
            crate::hotkeys::set_paused(false);
        }
    }

    fn capture_hotkey(&mut self, ui: &Ui) {
        let Some(index) = self.recording_hotkey else {
            return;
        };
        let events = ui.input(|input| input.events.clone());
        let mut chosen = None;
        let mut cancel = false;
        for event in events {
            if let Event::Key {
                key,
                physical_key,
                modifiers,
                pressed: true,
                repeat: false,
                ..
            } = event
            {
                if key == Key::Escape {
                    cancel = true;
                    break;
                }
                if let Some(combo) = combo_name(key, physical_key, modifiers) {
                    chosen = Some(combo);
                    break;
                }
            }
        }
        if cancel || chosen.is_some() {
            self.recording_hotkey = None;
            crate::hotkeys::set_paused(false);
        }
        if let Some(combo) = chosen {
            match index {
                0 => self.settings_hotkeys.copy = combo,
                1 => self.settings_hotkeys.paste = combo,
                2 => self.settings_hotkeys.open = combo,
                _ => self.settings_hotkeys.show = combo,
            }
        }
    }

    fn show_settings(&mut self, ui: &Ui) {
        if !self.settings_open {
            return;
        }
        self.capture_hotkey(ui);
        let current_cache_dir = self.store.cache_dir().to_path_buf();
        let mut pick_save = false;
        let mut clear_save = false;
        let mut pick_cache = false;
        let mut reset_cache = false;
        let mut cleanup = false;
        let mut save = false;
        let mut close = false;
        let mut start_recording: Option<usize> = None;
        let labels = ["复制", "粘贴", "打开剪贴栏", "显示便笺"];
        let values = [
            self.settings_hotkeys.copy.clone(),
            self.settings_hotkeys.paste.clone(),
            self.settings_hotkeys.open.clone(),
            self.settings_hotkeys.show.clone(),
        ];
        let recording = self.recording_hotkey;
        egui::Modal::new(Id::unique(("settings", self.instance_id))).show(ui.ctx(), |ui| {
            ui.set_width(500.0);
            ui.heading("设置");
            ui.add_space(6.0);
            egui::ScrollArea::vertical()
                .max_height(600.0)
                .show(ui, |ui| {
                    ui.label(RichText::new("快捷键").strong());
                    ui.add_space(4.0);
                    for (index, label) in labels.iter().enumerate() {
                        ui.horizontal(|ui| {
                            ui.add_sized([110.0, 24.0], egui::Label::new(*label));
                            let text = if recording == Some(index) {
                                "按下快捷键…".to_string()
                            } else {
                                values[index].clone()
                            };
                            if ui
                                .add_sized(
                                    [220.0, 26.0],
                                    egui::Button::new(text).selected(recording == Some(index)),
                                )
                                .clicked()
                            {
                                start_recording = Some(index);
                            }
                        });
                    }
                    ui.label(
                        RichText::new("点击后按下新的组合，至少带 Ctrl、Alt 或 Shift；Esc 取消。")
                            .small()
                            .weak(),
                    );

                    ui.add_space(12.0);
                    ui.label(RichText::new("新便笺默认保存目录").strong());
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.add(
                            TextEdit::singleline(&mut self.settings_save_dir)
                                .desired_width(300.0)
                                .hint_text("未设置，保存时弹出选择框"),
                        );
                        if ui.button("选择…").clicked() {
                            pick_save = true;
                        }
                        if ui.button("清空").clicked() {
                            clear_save = true;
                        }
                    });

                    ui.add_space(12.0);
                    ui.label(RichText::new("关闭主窗口时").strong());
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if ui
                            .selectable_label(self.settings_close_background, "后台运行（托盘）")
                            .clicked()
                        {
                            self.settings_close_background = true;
                        }
                        if ui
                            .selectable_label(!self.settings_close_background, "退出程序")
                            .clicked()
                        {
                            self.settings_close_background = false;
                        }
                    });

                    ui.add_space(12.0);
                    ui.label(RichText::new("自动添加到最近便笺").strong());
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut self.settings_auto_image, "截图");
                        ui.checkbox(&mut self.settings_auto_text, "文字");
                        ui.checkbox(&mut self.settings_auto_file, "文件");
                    });

                    ui.add_space(12.0);
                    ui.label(RichText::new("复制与启动").strong());
                    ui.add_space(4.0);
                    ui.checkbox(&mut self.settings_delete_on_paste, "粘贴后删除原文");
                    ui.label(
                        RichText::new("在便笺里复制内容，到其他应用粘贴后自动删除便笺里的原文。")
                            .small()
                            .weak(),
                    );
                    let autostart_before = self.settings_autostart;
                    if ui
                        .checkbox(&mut self.settings_autostart, "开机自启（登录后驻留托盘）")
                        .changed()
                    {
                        match settings::set_autostart(self.settings_autostart) {
                            Ok(()) => self.settings_error = None,
                            Err(error) => {
                                self.settings_autostart = autostart_before;
                                self.settings_error = Some(format!("设置开机自启失败：{error}"));
                            }
                        }
                    }

                    ui.add_space(12.0);
                    ui.label(RichText::new("附件保存方式").strong());
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if ui
                            .selectable_label(!self.settings_attachment_reference, "单独保存")
                            .clicked()
                        {
                            self.settings_attachment_reference = false;
                        }
                        if ui
                            .selectable_label(self.settings_attachment_reference, "引用原文件")
                            .clicked()
                        {
                            self.settings_attachment_reference = true;
                        }
                    });

                    ui.add_space(12.0);
                    ui.label(RichText::new("附件缓存位置").strong());
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(format!("当前：{}", current_cache_dir.display()))
                            .small()
                            .weak(),
                    );
                    if !self.settings_cache_dir.trim().is_empty() {
                        ui.label(
                            RichText::new(format!(
                                "保存后迁移到：{}",
                                self.settings_cache_dir.trim()
                            ))
                            .small(),
                        );
                    }
                    ui.horizontal(|ui| {
                        if ui.button("选择…").clicked() {
                            pick_cache = true;
                        }
                        if ui.button("恢复默认").clicked() {
                            reset_cache = true;
                        }
                        if ui.button("立即清理").clicked() {
                            cleanup = true;
                        }
                    });
                    if let Some(status) = &self.settings_cache_status {
                        ui.label(RichText::new(status).small().weak());
                    }

                    if let Some(error) = &self.settings_error {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(error)
                                .color(Color32::from_rgb(196, 50, 43))
                                .small(),
                        );
                    }
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new(format!("Desknote 原生版 {}", env!("CARGO_PKG_VERSION")))
                            .small()
                            .weak(),
                    );
                });
            ui.add_space(10.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("取消").clicked() {
                    close = true;
                }
                if ui.button("保存").clicked() {
                    save = true;
                }
            });
        });
        if let Some(index) = start_recording {
            if self.recording_hotkey != Some(index) {
                self.stop_hotkey_recording();
                self.recording_hotkey = Some(index);
                crate::hotkeys::set_paused(true);
            }
        }
        if pick_save {
            if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                self.settings_save_dir = dir.to_string_lossy().into_owned();
            }
        }
        if clear_save {
            self.settings_save_dir.clear();
        }
        if pick_cache {
            if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                self.settings_cache_dir = dir.to_string_lossy().into_owned();
                self.settings_cache_status = None;
            }
        }
        if reset_cache {
            self.settings_cache_dir.clear();
            self.settings_cache_status = None;
        }
        if cleanup {
            let mut keep = crate::attachments::referenced_keys(&self.doc.to_html());
            keep.extend(crate::history::referenced_keys());
            let fresh = crate::attachments::AttachmentStore::load();
            match crate::attachments::cleanup_now(&fresh, &keep) {
                Ok(0) => self.settings_cache_status = Some("没有可清理的文件".to_string()),
                Ok(count) => {
                    self.settings_cache_status =
                        Some(format!("已清理 {count} 个无引用文件"));
                }
                Err(error) => self.settings_error = Some(error),
            }
        }
        if save {
            self.stop_hotkey_recording();
            if let Err(error) = crate::hotkeys::validate(&self.settings_hotkeys) {
                self.settings_error = Some(error);
                return;
            }
            let cache_draft = self.settings_cache_dir.trim().to_string();
            let target_cache = if cache_draft.is_empty() {
                settings::default_cache_dir()
            } else {
                PathBuf::from(&cache_draft)
            };
            if let Err(error) =
                crate::attachments::migrate_cache_dir(&current_cache_dir, &target_cache)
            {
                self.settings_error = Some(format!("迁移缓存失败：{error}"));
                return;
            }
            let value = self.settings_save_dir.trim().to_string();
            let behavior = if self.settings_close_background {
                "background"
            } else {
                "quit"
            };
            let mode = if self.settings_attachment_reference {
                "reference"
            } else {
                "copy"
            };
            let result = settings::set(
                "desknote.saveDir",
                (!value.is_empty()).then_some(value.as_str()),
            )
            .and_then(|()| settings::set("desknote.closeBehavior", Some(behavior)))
            .and_then(|()| {
                settings::set(
                    "desknote.autoAddImage",
                    Some(if self.settings_auto_image { "on" } else { "off" }),
                )
            })
            .and_then(|()| {
                settings::set(
                    "desknote.autoAddText",
                    Some(if self.settings_auto_text { "on" } else { "off" }),
                )
            })
            .and_then(|()| {
                settings::set(
                    "desknote.autoAddFile",
                    Some(if self.settings_auto_file { "on" } else { "off" }),
                )
            })
            .and_then(|()| {
                settings::set(
                    "desknote.deleteOnPaste",
                    Some(if self.settings_delete_on_paste { "on" } else { "off" }),
                )
            })
            .and_then(|()| settings::set("desknote.attachmentMode", Some(mode)))
            .and_then(|()| {
                settings::set(
                    "desknote.cacheDir",
                    (!cache_draft.is_empty()).then_some(cache_draft.as_str()),
                )
            })
            .and_then(|()| settings::set("desknote.hotkey.copy", Some(&self.settings_hotkeys.copy)))
            .and_then(|()| settings::set("desknote.hotkey.paste", Some(&self.settings_hotkeys.paste)))
            .and_then(|()| settings::set("desknote.hotkey.open", Some(&self.settings_hotkeys.open)))
            .and_then(|()| settings::set("desknote.hotkey.show", Some(&self.settings_hotkeys.show)));
            match result {
                Ok(()) => {
                    let _ = crate::hotkeys::apply(self.settings_hotkeys.clone());
                    crate::autoadd::reload_settings();
                    self.store = AttachmentStore::load();
                    self.settings_open = false;
                    self.settings_error = None;
                    self.message = Some("设置已保存".to_string());
                }
                Err(error) => self.settings_error = Some(format!("保存失败：{error}")),
            }
        }
        if close {
            self.stop_hotkey_recording();
            self.settings_open = false;
            self.settings_error = None;
        }
    }

    fn show_delete_confirm(&mut self, ui: &Ui) {
        if !self.delete_confirm {
            return;
        }
        let mut choice: Option<bool> = None;
        egui::Modal::new(Id::unique(("delete-note-confirm", self.instance_id))).show(
            ui.ctx(),
            |ui| {
                ui.set_width(340.0);
                ui.heading("删除便笺");
                ui.add_space(6.0);
                if self.path.is_some() {
                    ui.label("确定删除这个便笺吗？本地文件也会一起删除，且无法恢复。");
                } else {
                    ui.label("确定删除这个便笺吗？内容无法恢复。");
                }
                ui.add_space(12.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("取消").clicked() {
                        choice = Some(false);
                    }
                    let delete_button =
                        egui::Button::new(RichText::new("删除").color(Color32::WHITE))
                            .fill(Color32::from_rgb(225, 72, 62));
                    if ui.add(delete_button).clicked() {
                        choice = Some(true);
                    }
                });
            },
        );
        if let Some(confirm) = choice {
            self.delete_confirm = false;
            if confirm {
                self.delete_note();
            }
        }
    }

    fn show_confirm(&mut self, ui: &Ui) {
        let Some(pending) = self.confirm else {
            return;
        };
        let mut choice: Option<bool> = None;
        egui::Modal::new(Id::unique(("unsaved-confirm", self.instance_id))).show(ui.ctx(), |ui| {
            ui.set_width(300.0);
            ui.heading("有未保存的修改");
            ui.add_space(6.0);
            ui.label("继续操作会丢弃当前便笺的修改。");
            ui.add_space(12.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("取消").clicked() {
                    choice = Some(false);
                }
                if ui.button("放弃修改").clicked() {
                    choice = Some(true);
                }
            });
        });
        if let Some(discard) = choice {
            self.confirm = None;
            if discard {
                match pending {
                    Pending::Open => {
                        self.open_note();
                    }
                    Pending::Close => {
                        self.dirty = false;
                        if self.hide_on_close() {
                            self.doc = NoteDoc::from_html(&self.saved_html.clone());
                            self.editor.document_replaced();
                            self.editor.select(self.doc.caret_at_start());
                            self.textures.clear();
                            ui.ctx().send_viewport_cmd(ViewportCommand::Visible(false));
                        } else {
                            self.force_close = true;
                            self.should_close = true;
                            ui.ctx().send_viewport_cmd(ViewportCommand::Close);
                        }
                    }
                }
            }
        }
    }
}

impl DesknoteApp {
    fn ui_window(&mut self, ui: &mut Ui) {
        let close_requested = ui.ctx().input(|i| i.viewport().close_requested());
        if close_requested {
            if self.dirty && !self.force_close {
                ui.ctx().send_viewport_cmd(ViewportCommand::CancelClose);
                self.viewer = None;
                self.confirm = Some(Pending::Close);
            } else if self.hide_on_close() {
                ui.ctx().send_viewport_cmd(ViewportCommand::CancelClose);
                ui.ctx().send_viewport_cmd(ViewportCommand::Visible(false));
            } else {
                self.should_close = true;
            }
        }
        if self.viewer.is_some() {
            self.show_viewer(ui);
            return;
        }
        let focused = self.editor.has_focus(ui.ctx());
        if focused && crate::hotkeys::copy_requested() && crate::hotkeys::take_copy() {
            self.copy_selection_now(ui, true);
        }
        if focused {
            if let Some(entry) = crate::history::take_self_paste() {
                self.paste_history_entry(&entry);
            }
        }
        let mut actions: Vec<Action> = Vec::new();
        let editor_focused = self.editor.has_focus(ui.ctx());
        let dialog_open =
            self.settings_open || self.confirm.is_some() || self.delete_confirm;
        ui.input_mut(|input| {
            if dialog_open {
                return;
            }
            let shift = Modifiers {
                command: true,
                shift: true,
                ..Default::default()
            };
            // 更具体的组合键先匹配，否则 Ctrl+Shift+O 会被 Ctrl+O 吃掉
            if input.consume_key(shift, Key::O) {
                actions.push(Action::OpenOverview);
            }
            if input.consume_key(shift, Key::M) {
                actions.push(Action::ToggleCollapse);
            }
            if input.consume_key(Modifiers::COMMAND, Key::S) {
                actions.push(Action::Save);
            }
            if input.consume_key(Modifiers::COMMAND, Key::O) {
                actions.push(Action::Open);
            }
            if input.consume_key(Modifiers::COMMAND, Key::N) {
                actions.push(Action::NewWindow);
            }
            if input.consume_key(Modifiers::COMMAND, Key::F) {
                if self.collapsed {
                    actions.push(Action::ToggleCollapse);
                }
                actions.push(Action::OpenFind);
            }
            if input.consume_key(Modifiers::COMMAND, Key::Plus)
                || input.consume_key(Modifiers::COMMAND, Key::Equals)
            {
                actions.push(Action::ZoomIn);
            }
            if input.consume_key(Modifiers::COMMAND, Key::Minus) {
                actions.push(Action::ZoomOut);
            }
            if input.consume_key(Modifiers::COMMAND, Key::Num0) {
                actions.push(Action::ZoomReset);
            }
            if self.find_open {
                let find_focused = ui.ctx().memory(|memory| {
                    memory.has_focus(Id::unique(("find-input", self.instance_id)))
                });
                if input.consume_key(Modifiers::default(), Key::Escape) {
                    self.close_find();
                } else if find_focused && input.consume_key(shift, Key::Enter) {
                    self.step_find(-1);
                } else if find_focused && input.consume_key(Modifiers::default(), Key::Enter) {
                    self.step_find(1);
                }
            }
            if editor_focused {
                if input.consume_key(shift, Key::Z)
                    || input.consume_key(Modifiers::COMMAND, Key::Y)
                {
                    actions.push(Action::Redo);
                } else if input.consume_key(Modifiers::COMMAND, Key::Z) {
                    actions.push(Action::Undo);
                }
            }
        });
        if !dialog_open && !self.viewer.is_some() {
            let zoom_delta = ui.input(|input| input.zoom_delta());
            if (zoom_delta - 1.0).abs() > 0.001 {
                self.zoom = clamp_zoom(self.zoom * zoom_delta);
            }
        }

        if self.handle_media_events(ui) {
            self.changed = true;
        }

        let selection_info = self
            .editor
            .selection()
            .cloned()
            .map(|selection| self.doc.selection_info(&selection))
            .unwrap_or((0, 0, 0));
        let mut selection_parts = Vec::new();
        if selection_info.0 > 0 {
            selection_parts.push(format!("{} 个字符", selection_info.0));
        }
        if selection_info.1 > 0 {
            selection_parts.push(format!("{} 张图片", selection_info.1));
        }
        if selection_info.2 > 0 {
            selection_parts.push(format!("{} 个文件", selection_info.2));
        }
        let selection_label = if selection_parts.is_empty() {
            String::new()
        } else {
            format!("选中 {}", selection_parts.join(" · "))
        };

        let mut title_commit = false;
        let mut title_cancel = false;
        if self.collapsed {
            egui::Panel::top("collapse-grip")
                .frame(egui::Frame::NONE)
                .show(ui, |ui| {
                    let (_, response) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), 14.0),
                        Sense::click_and_drag(),
                    );
                    if response.drag_started() {
                        ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
                    }
                });
        } else {
            egui::Panel::top("toolbar").show(ui, |ui| {
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    if self.title_editing {
                        let response = ui.add(
                            TextEdit::singleline(&mut self.title_draft)
                                .id(Id::unique(("title-edit", self.instance_id)))
                                .frame(egui::Frame::NONE)
                                .font(FontId::proportional(17.0))
                                .desired_width(200.0),
                        );
                        if self.title_focus_pending {
                            response.request_focus();
                            self.title_focus_pending = false;
                        }
                        if ui.input(|input| input.key_pressed(Key::Escape)) {
                            title_cancel = true;
                        } else if ui.input(|input| input.key_pressed(Key::Enter))
                            || response.lost_focus()
                        {
                            title_commit = true;
                        }
                    } else {
                        let response = ui.add(
                            egui::Label::new(RichText::new(&self.title).size(17.0).strong())
                                .sense(Sense::click()),
                        );
                        if response.double_clicked() {
                            self.start_title_edit();
                        }
                        response.on_hover_text("双击重命名");
                    }
                    ui.separator();
                    if ui
                        .button("新窗口")
                        .on_hover_text("新建窗口 (Ctrl+N)")
                        .clicked()
                    {
                        actions.push(Action::NewWindow);
                    }
                    if ui.button("打开").on_hover_text("打开 (Ctrl+O)").clicked() {
                        actions.push(Action::Open);
                    }
                    if ui.button("保存").on_hover_text("保存 (Ctrl+S)").clicked() {
                        actions.push(Action::Save);
                    }
                    if ui.button("全部便笺").clicked() {
                        actions.push(Action::OpenOverview);
                    }
                    ui.separator();
                    let bold = self.editor.marked(&self.doc, Mark::Bold) == Some(true);
                    if ui.selectable_label(bold, RichText::new("B").strong()).clicked() {
                        actions.push(Action::Toggle(Mark::Bold));
                    }
                    let italic = self.editor.marked(&self.doc, Mark::Italic) == Some(true);
                    if ui
                        .selectable_label(italic, RichText::new("I").italics())
                        .clicked()
                    {
                        actions.push(Action::Toggle(Mark::Italic));
                    }
                    let underline = self.editor.marked(&self.doc, Mark::Underline) == Some(true);
                    if ui
                        .selectable_label(underline, RichText::new("U").underline())
                        .clicked()
                    {
                        actions.push(Action::Toggle(Mark::Underline));
                    }
                    let strike = self.editor.marked(&self.doc, Mark::Strike) == Some(true);
                    if ui
                        .selectable_label(strike, RichText::new("S").strikethrough())
                        .clicked()
                    {
                        actions.push(Action::Toggle(Mark::Strike));
                    }
                    ui.separator();
                    if ui.button("撤销").clicked() {
                        actions.push(Action::Undo);
                    }
                    if ui.button("重做").clicked() {
                        actions.push(Action::Redo);
                    }
                    ui.separator();
                    if self.find_open {
                        let response = ui.add(
                            TextEdit::singleline(&mut self.find_query)
                                .id(Id::unique(("find-input", self.instance_id)))
                                .hint_text("查找")
                                .desired_width(150.0),
                        );
                        if self.find_focus_pending {
                            response.request_focus();
                            self.find_focus_pending = false;
                        }
                        if response.changed() {
                            self.find_matches = self.doc.find_matches(&self.find_query);
                            self.find_index = 0;
                            self.find_scroll_pending = true;
                        }
                        let count = if self.find_query.is_empty() {
                            String::new()
                        } else if self.find_matches.is_empty() {
                            "无结果".to_string()
                        } else {
                            format!("{}/{}", self.find_index + 1, self.find_matches.len())
                        };
                        ui.label(RichText::new(count).small().weak());
                        if ui.button("↑").on_hover_text("上一个 (Shift+Enter)").clicked() {
                            self.step_find(-1);
                        }
                        if ui.button("↓").on_hover_text("下一个 (Enter)").clicked() {
                            self.step_find(1);
                        }
                        if ui.button("×").on_hover_text("关闭查找 (Esc)").clicked() {
                            self.close_find();
                        }
                    } else if ui
                        .button("查找")
                        .on_hover_text("查找 (Ctrl+F)")
                        .clicked()
                    {
                        actions.push(Action::OpenFind);
                    }
                    ui.separator();
                    if ui.button("−").on_hover_text("缩小 (Ctrl+-)").clicked() {
                        actions.push(Action::ZoomOut);
                    }
                    if ui
                        .button(format!("{:.0}%", self.zoom * 100.0))
                        .on_hover_text("重置缩放 (Ctrl+0)")
                        .clicked()
                    {
                        actions.push(Action::ZoomReset);
                    }
                    if ui.button("+").on_hover_text("放大 (Ctrl+=)").clicked() {
                        actions.push(Action::ZoomIn);
                    }
                    if ui
                        .button("收纳")
                        .on_hover_text("收纳窗口 (Ctrl+Shift+M)")
                        .clicked()
                    {
                        actions.push(Action::ToggleCollapse);
                    }
                    if ui.button("设置").clicked() {
                        actions.push(Action::OpenSettings);
                    }
                    let delete_button = egui::Button::new(
                        RichText::new("删除").color(Color32::WHITE),
                    )
                    .fill(Color32::from_rgb(225, 72, 62));
                    if ui
                        .add(delete_button)
                        .on_hover_text("删除便笺")
                        .clicked()
                    {
                        actions.push(Action::DeleteNote);
                    }
                });
                ui.add_space(4.0);
            });
        }
        if title_cancel {
            self.title_editing = false;
        }
        if title_commit {
            self.commit_title();
        }

        if !self.collapsed {
            egui::Panel::bottom("status").show(ui, |ui| {
                ui.horizontal(|ui| {
                    let file = self
                        .path
                        .as_ref()
                        .and_then(|p| p.file_name())
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "尚未保存".to_string());
                    ui.label(RichText::new(file).small());
                    if self.dirty {
                        ui.label(
                            RichText::new("● 未保存")
                                .small()
                                .color(Color32::from_rgb(196, 50, 43)),
                        );
                    } else {
                        ui.label(RichText::new("已保存").small().weak());
                    }
                    if !selection_label.is_empty() {
                        ui.separator();
                        ui.label(
                            RichText::new(&selection_label)
                                .small()
                                .color(Color32::from_rgb(60, 60, 66)),
                        );
                    }
                    if let Some(message) = &self.message {
                        ui.separator();
                        ui.label(RichText::new(message).small());
                    }
                });
            });
        }

        let ink = Color32::from_rgb(32, 33, 36);
        let matches = if self.find_open {
            self.find_matches.clone()
        } else {
            Vec::new()
        };
        egui::CentralPanel::default().show(ui, |ui| {
            ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if !self.settings_open
                        && self.confirm.is_none()
                        && !self.delete_confirm
                        && self.viewer.is_none()
                    {
                        let seq_before = crate::clipboard::written_sequence();
                        let selection_before = self.editor.selection().cloned();
                        let input_changed = self.editor.input(ui, &mut self.doc);
                        self.changed |= input_changed;
                        if !input_changed
                            && crate::clipboard::written_sequence() != seq_before
                        {
                            if let Some(selection) = selection_before {
                                if !selection.is_caret() {
                                    let anchor =
                                        (selection.anchor.paragraph, selection.anchor.offset);
                                    let focus =
                                        (selection.focus.paragraph, selection.focus.offset);
                                    let (from, to) = if anchor <= focus {
                                        (selection.anchor, selection.focus)
                                    } else {
                                        (selection.focus, selection.anchor)
                                    };
                                    self.register_pending_delete(&from, &to);
                                }
                            }
                        }
                    }

                    ui.add_space(if self.collapsed { 8.0 } else { 16.0 });
                    ui.horizontal(|ui| {
                        let pad = if self.collapsed { 12.0 } else { 24.0 };
                        ui.add_space(pad);
                        ui.vertical(|ui| {
                            let width = (ui.available_width() - pad).max(if self.collapsed {
                                80.0
                            } else {
                                120.0
                            });
                            let count = self.doc.paragraph_count();
                            for index in 0..count {
                                self.draw_paragraph(ui, index, width, ink, &matches);
                                ui.add_space(if self.collapsed { 2.0 } else { 4.0 });
                            }
                            ui.add_space(80.0);
                        });
                    });
                });
        });

        if self.find_open {
            self.refresh_find();
        }

        if !self.collapsed
            && !selection_label.is_empty()
            && self.editor.has_focus(ui.ctx())
        {
            egui::Area::new(Id::unique(("selection-pill", self.instance_id)))
                .anchor(Align2::CENTER_BOTTOM, [0.0, -18.0])
                .order(egui::Order::Foreground)
                .show(ui.ctx(), |ui| {
                    egui::Frame::new()
                        .fill(Color32::from_rgba_unmultiplied(255, 255, 255, 240))
                        .corner_radius(CornerRadius::same(16))
                        .inner_margin(egui::Margin::symmetric(14, 7))
                        .stroke(Stroke::new(1.0, Color32::from_black_alpha(18)))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(&selection_label)
                                    .size(12.5)
                                    .color(Color32::from_rgb(60, 60, 66)),
                            );
                        });
                });
        }

        if self.changed {
            self.changed = false;
            self.recompute_dirty();
        }
        for action in actions {
            self.run_action(ui, action);
        }
        self.show_settings(ui);
        self.show_confirm(ui);
        self.show_delete_confirm(ui);
        if self.viewer.is_some() {
            self.show_viewer(ui);
        }
    }
}

pub struct NativeApp {
    windows: Vec<(egui::ViewportId, egui::ViewportBuilder, DesknoteApp)>,
    overview: Option<(egui::ViewportId, egui::ViewportBuilder, Overview)>,
    focus_overview: bool,
    next_window: u64,
    tray: Option<crate::tray::AppTray>,
    tray_init: bool,
    hotkeys_started: bool,
    autoadd_started: bool,
    pending_tray_spawn: bool,
    panel: crate::panel::ClipboardPanel,
    last_foreign: Option<(isize, u32)>,
    hide_on_start: bool,
    icon: Option<egui::IconData>,
}

impl NativeApp {
    pub fn new(cc: &eframe::CreationContext<'_>, autostart: bool) -> Self {
        setup_fonts(&cc.egui_ctx);
        let ctx = &cc.egui_ctx;
        crate::instance::set_context(ctx.clone());
        crate::deletepaste::set_context(ctx.clone());
        ctx.set_visuals(egui::Visuals::light());
        let mut style = (*ctx.style_of(egui::Theme::Light)).clone();
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(10.0, 4.0);
        ctx.set_style_of(egui::Theme::Light, style);

        let initial = std::env::args_os()
            .skip(1)
            .map(PathBuf::from)
            .find(|path| path.is_file());
        let icon = window_icon();
        let root = DesknoteApp::new_window(ctx, initial, true);
        crate::autoadd::set_target(root.instance_id());
        let panel = crate::panel::ClipboardPanel::new();
        Self {
            windows: vec![(
                egui::ViewportId::ROOT,
                egui::ViewportBuilder::default(),
                root,
            )],
            overview: None,
            focus_overview: false,
            next_window: 1,
            tray: None,
            tray_init: false,
            hotkeys_started: false,
            autoadd_started: false,
            pending_tray_spawn: false,
            panel,
            last_foreign: None,
            hide_on_start: autostart,
            icon,
        }
    }

    fn spawn_window(&mut self, ctx: &egui::Context, initial: Option<PathBuf>) {
        let n = self.next_window;
        self.next_window += 1;
        let id = egui::ViewportId::from_hash_of(("note-window", n));
        let offset = 24.0 * (self.windows.len() as f32 - 1.0).min(8.0);
        let mut builder = egui::ViewportBuilder::default()
            .with_inner_size([1040.0, 860.0])
            .with_min_inner_size([640.0, 480.0])
            .with_title("Desknote")
            .with_position(egui::pos2(120.0 + offset, 80.0 + offset));
        if let Some(icon) = self.icon.clone() {
            builder = builder.with_icon(icon);
        }
        let mut window = DesknoteApp::new_window(ctx, initial, false);
        window.focus_pending = true;
        crate::autoadd::set_target(window.instance_id());
        self.windows.push((id, builder, window));
    }

    fn open_note_window(&mut self, ctx: &egui::Context, path: PathBuf) {
        let target = path.to_string_lossy().to_lowercase();
        for (id, _, window) in &self.windows {
            if let Some(existing) = window.note_path() {
                if existing.to_string_lossy().to_lowercase() == target {
                    ctx.send_viewport_cmd_to(*id, ViewportCommand::Focus);
                    return;
                }
            }
        }
        self.spawn_window(ctx, Some(path));
    }

    fn ensure_tray(&mut self, ctx: &egui::Context) {
        if self.tray_init {
            return;
        }
        self.tray_init = true;
        match crate::tray::AppTray::create(ctx) {
            Ok(tray) => self.tray = Some(tray),
            Err(error) => eprintln!("tray init failed: {error}"),
        }
    }

    fn show_root(&self, ctx: &egui::Context) {
        ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, ViewportCommand::Visible(true));
        ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, ViewportCommand::Focus);
        ctx.request_repaint();
    }

    fn toggle_panel(&mut self, ctx: &egui::Context) {
        if self.panel.shown {
            self.panel.hide(ctx);
            return;
        }
        let own = std::process::id();
        let fg = crate::hotkeys::foreground_window();
        let target = match fg {
            Some((hwnd, pid, _)) if pid != own => Some((hwnd, pid)),
            _ => self.last_foreign,
        };
        let (anchor_pid, thread) = fg.map(|(_, pid, thread)| (pid, thread)).unwrap_or((0, 0));
        self.panel.show(ctx, target, anchor_pid, thread);
    }

    fn process_tray(&mut self, ctx: &egui::Context) {
        for command in crate::tray::take_commands() {
            match command {
                crate::tray::TrayCommand::Show => self.show_root(ctx),
                crate::tray::TrayCommand::NewWindow => {
                    self.show_root(ctx);
                    self.pending_tray_spawn = true;
                }
                crate::tray::TrayCommand::Overview => {
                    self.show_root(ctx);
                    self.windows[0].2.request_overview();
                }
                crate::tray::TrayCommand::Quit => {
                    self.show_root(ctx);
                    self.windows[0].2.request_quit();
                    ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, ViewportCommand::Close);
                }
            }
        }
    }

    fn process_hotkeys(&mut self, ctx: &egui::Context) {
        for command in crate::hotkeys::take_commands() {
            match command {
                crate::hotkeys::HotkeyCommand::Show => self.show_root(ctx),
                crate::hotkeys::HotkeyCommand::Open => self.toggle_panel(ctx),
                crate::hotkeys::HotkeyCommand::Copy => ctx.request_repaint(),
                crate::hotkeys::HotkeyCommand::Paste => {
                    if crate::hotkeys::foreground_pid() == std::process::id() {
                        if let Some(entry) = crate::history::latest() {
                            crate::history::request_self_paste(entry);
                        }
                    } else {
                        std::thread::spawn(|| {
                            if let Err(error) = crate::history::deliver_to_foreground() {
                                eprintln!("paste failed: {error}");
                            }
                        });
                    }
                    ctx.request_repaint();
                }
            }
        }
    }

    fn process_auto_add(&mut self, ctx: &egui::Context) {
        let events = crate::autoadd::take_events();
        if events.is_empty() {
            return;
        }
        for event in events {
            match event {
                crate::autoadd::AutoAddEvent::Add {
                    target,
                    id,
                    content,
                } => {
                    if let Some((_, _, window)) = self
                        .windows
                        .iter_mut()
                        .find(|(_, _, window)| window.instance_id() == target)
                    {
                        window.apply_auto_add(id, content);
                    } else if let Some((_, _, root)) = self.windows.first_mut() {
                        root.apply_auto_add(id, content);
                    }
                }
                crate::autoadd::AutoAddEvent::Consume { target, id } => {
                    if let Some((_, _, window)) = self
                        .windows
                        .iter_mut()
                        .find(|(_, _, window)| window.instance_id() == target)
                    {
                        window.apply_auto_consume(id);
                    }
                }
            }
        }
        ctx.request_repaint();
    }

    fn show_overview(&mut self, ctx: &egui::Context) {
        let Some((id, builder, mut overview)) = self.overview.take() else {
            return;
        };
        let mut closed = false;
        let actions = ctx.show_viewport_immediate(id, builder.clone(), |ui, _| {
            let actions = overview.ui(ui);
            if overview.should_close() {
                closed = true;
            }
            actions
        });
        if !closed {
            self.overview = Some((id, builder, overview));
        }
        if self.focus_overview {
            self.focus_overview = false;
            ctx.send_viewport_cmd_to(id, ViewportCommand::Focus);
        }
        for action in actions {
            match action {
                OverviewAction::OpenNote(path) => self.open_note_window(ctx, path),
            }
        }
    }
}

impl eframe::App for NativeApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.ensure_tray(ctx);
        if self.hide_on_start {
            self.hide_on_start = false;
            ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, ViewportCommand::Visible(false));
        }
        if !self.hotkeys_started {
            self.hotkeys_started = true;
            crate::hotkeys::start(ctx.clone());
        }
        if !self.autoadd_started {
            self.autoadd_started = true;
            crate::autoadd::start(ctx.clone());
        }
        self.process_tray(ctx);
        self.process_hotkeys(ctx);
        self.process_auto_add(ctx);
        for message in crate::instance::take_messages() {
            let mut opened = false;
            let has_autostart = message.iter().any(|arg| arg == "--autostart");
            for arg in &message {
                if arg == "--autostart" {
                    continue;
                }
                let path = PathBuf::from(arg);
                if path.is_file() {
                    self.open_note_window(ctx, path);
                    opened = true;
                }
            }
            if !opened && !has_autostart {
                self.show_root(ctx);
            }
        }
        for event in crate::deletepaste::take_events() {
            if let Some((_, _, window)) = self
                .windows
                .iter_mut()
                .find(|(_, _, window)| window.instance_id() == event.window_id)
            {
                window.apply_paste_delete(event.from, event.to, event.doc_hash);
            }
        }
        if let Some((hwnd, pid, _)) = crate::hotkeys::foreground_window() {
            if pid != std::process::id() && pid != 0 {
                self.last_foreign = Some((hwnd, pid));
            }
        }
        if self.panel.shown {
            self.panel.poll_dismiss(ctx);
            ctx.request_repaint_after(Duration::from_millis(80));
        }
        for action in crate::panel::take_actions() {
            match action {
                crate::panel::PanelAction::Hide => self.panel.hide(ctx),
                crate::panel::PanelAction::Paste(index) => {
                    let target = self.panel.target;
                    let entry = crate::history::entries().get(index).cloned();
                    self.panel.hide(ctx);
                    if let Some(entry) = entry {
                        std::thread::spawn(move || {
                            if let Err(error) =
                                crate::history::deliver_entry_to_target(&entry, target)
                            {
                                eprintln!("panel paste failed: {error}");
                            }
                        });
                    }
                }
            }
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.ensure_tray(&ctx);
        let mut spawn = usize::from(self.pending_tray_spawn);
        self.pending_tray_spawn = false;
        let mut remove = Vec::new();

        self.windows[0].2.ui_window(ui);
        if self.windows[0].2.take_new_window_request() {
            spawn += 1;
        }
        if self.windows[0].2.take_open_overview_request() {
            if let Some((id, _, _)) = &self.overview {
                ctx.send_viewport_cmd_to(*id, ViewportCommand::Focus);
            } else {
                let id = egui::ViewportId::from_hash_of("overview-window");
                let builder = egui::ViewportBuilder::default()
                    .with_inner_size([900.0, 640.0])
                    .with_min_inner_size([520.0, 360.0])
                    .with_title("全部便笺");
                self.overview = Some((id, builder, Overview::new()));
                self.focus_overview = true;
            }
        }

        for index in 1..self.windows.len() {
            let id = self.windows[index].0;
            let builder = self.windows[index].1.clone();
            let mut closed = false;
            let focus = self.windows[index].2.focus_pending;
            let window = &mut self.windows[index].2;
            window.focus_pending = false;
            ctx.show_viewport_immediate(id, builder, |ui, _| {
                window.ui_window(ui);
                if focus {
                    ui.ctx().send_viewport_cmd(ViewportCommand::Focus);
                }
                if window.should_close {
                    closed = true;
                }
            });
            if window.take_new_window_request() {
                spawn += 1;
            }
            if closed {
                remove.push(index);
            }
        }
        let root_id = self.windows[0].2.instance_id();
        for index in remove.into_iter().rev() {
            let (_, _, window) = self.windows.remove(index);
            if crate::autoadd::target() == window.instance_id() {
                crate::autoadd::set_target(root_id);
            }
        }
        for _ in 0..spawn {
            self.spawn_window(&ctx, None);
        }
        self.show_overview(&ctx);
        // 剪贴栏只在显示时创建窗口，隐藏时让 egui 关闭它，省掉常驻的隐藏窗口。
        if self.panel.shown {
            let position = Some(self.panel.position());
            ctx.show_viewport_deferred(
                crate::panel::viewport_id(),
                crate::panel::builder(true, position),
                |ui, _| crate::panel::deferred_ui(ui),
            );
        }
        // 没有便笺窗口拿到焦点时，全局复制请求作废，避免以后切回窗口时误复制
        if crate::hotkeys::copy_requested() {
            let _ = crate::hotkeys::take_copy();
        }
    }
}

pub fn window_icon() -> Option<egui::IconData> {
    let image = image::load_from_memory(include_bytes!("../../app/src-tauri/icons/icon.png"))
        .ok()?
        .to_rgba8();
    Some(egui::IconData {
        rgba: image.as_raw().clone(),
        width: image.width(),
        height: image.height(),
    })
}

fn clamp_zoom(value: f32) -> f32 {
    (value.clamp(0.4, 3.0) * 10.0).round() / 10.0
}

fn text_format(marks: Marks, ink: Color32, size: f32, line_height: f32) -> TextFormat {
    let family = if marks.bold() {
        FontFamily::Name("bold".into())
    } else {
        FontFamily::Proportional
    };
    let mut format = TextFormat::simple(FontId::new(size, family), ink);
    format.line_height = Some(line_height);
    format.italics = marks.italic();
    if marks.underline() {
        format.underline = Stroke::new(1.0, ink);
    }
    if marks.strike() {
        format.strikethrough = Stroke::new(1.0, ink);
    }
    format
}

fn atom_format(font_size: f32, line_height: f32) -> TextFormat {
    let mut format = TextFormat::simple(
        FontId::new(font_size, FontFamily::Proportional),
        Color32::TRANSPARENT,
    );
    format.line_height = Some(line_height);
    format
}

fn galley_range_rect(galley: &egui::Galley, start: usize, end: usize) -> Option<Rect> {
    let mut chars = 0usize;
    let mut result: Option<Rect> = None;
    for placed in &galley.rows {
        let row_len = placed.glyphs.len();
        let row_start = chars;
        let row_end = chars + row_len;
        if row_len > 0 && row_end > start && row_start < end {
            let local_start = start.saturating_sub(row_start).min(row_len);
            let local_end = end.saturating_sub(row_start).min(row_len);
            if local_start < local_end {
                let first = &placed.glyphs[local_start];
                let last = &placed.glyphs[local_end - 1];
                let x0 = placed.pos.x + first.pos.x;
                let x1 = placed.pos.x + last.pos.x + last.advance_width;
                let y0 = placed.pos.y;
                let y1 = placed.pos.y + placed.row.size.y;
                let rect = Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x1, y1));
                result = Some(result.map_or(rect, |old| old.union(rect)));
            }
        }
        if row_end >= end {
            break;
        }
        chars = row_end + if placed.ends_with_newline { 1 } else { 0 };
    }
    result
}

fn position_selected(selection: &Selection<usize>, paragraph: usize, offset: usize) -> bool {
    if selection.is_caret() {
        return false;
    }
    let anchor = (selection.anchor.paragraph, selection.anchor.offset);
    let focus = (selection.focus.paragraph, selection.focus.offset);
    let (low, high) = if anchor <= focus {
        (anchor, focus)
    } else {
        (focus, anchor)
    };
    let pos = (paragraph, offset);
    low <= pos && pos < high
}

fn fit_text(
    painter: &egui::Painter,
    text: &str,
    max_width: f32,
    font: FontId,
    color: Color32,
) -> Arc<egui::Galley> {
    let mut shown = text.to_string();
    loop {
        let galley = painter.layout_no_wrap(shown.clone(), font.clone(), color);
        if galley.size().x <= max_width || shown.chars().count() <= 1 {
            return galley;
        }
        let count = shown.trim_end_matches('…').chars().count().saturating_sub(1);
        shown = format!("{}…", text.chars().take(count).collect::<String>());
    }
}

fn combo_name(
    key: Key,
    physical_key: Option<Key>,
    modifiers: Modifiers,
) -> Option<String> {
    let key = physical_key.unwrap_or(key);
    let name = match key {
        Key::A => "A", Key::B => "B", Key::C => "C", Key::D => "D", Key::E => "E",
        Key::F => "F", Key::G => "G", Key::H => "H", Key::I => "I", Key::J => "J",
        Key::K => "K", Key::L => "L", Key::M => "M", Key::N => "N", Key::O => "O",
        Key::P => "P", Key::Q => "Q", Key::R => "R", Key::S => "S", Key::T => "T",
        Key::U => "U", Key::V => "V", Key::W => "W", Key::X => "X", Key::Y => "Y",
        Key::Z => "Z",
        Key::Num0 => "0", Key::Num1 => "1", Key::Num2 => "2", Key::Num3 => "3",
        Key::Num4 => "4", Key::Num5 => "5", Key::Num6 => "6", Key::Num7 => "7",
        Key::Num8 => "8", Key::Num9 => "9",
        Key::F1 => "F1", Key::F2 => "F2", Key::F3 => "F3", Key::F4 => "F4",
        Key::F5 => "F5", Key::F6 => "F6", Key::F7 => "F7", Key::F8 => "F8",
        Key::F9 => "F9", Key::F10 => "F10", Key::F11 => "F11", Key::F12 => "F12",
        Key::F13 => "F13", Key::F14 => "F14", Key::F15 => "F15", Key::F16 => "F16",
        Key::F17 => "F17", Key::F18 => "F18", Key::F19 => "F19", Key::F20 => "F20",
        Key::F21 => "F21", Key::F22 => "F22", Key::F23 => "F23", Key::F24 => "F24",
        _ => return None,
    };
    let mut parts = Vec::new();
    if modifiers.ctrl || modifiers.command {
        parts.push("Ctrl".to_string());
    }
    if modifiers.alt {
        parts.push("Alt".to_string());
    }
    if modifiers.shift {
        parts.push("Shift".to_string());
    }
    if parts.is_empty() {
        return None;
    }
    parts.push(name.to_string());
    Some(parts.join("+"))
}

fn format_size(size: u64) -> String {
    if size < 1024 {
        format!("{size} B")
    } else if size < 1024 * 1024 {
        format!("{:.1} KB", size as f64 / 1024.0)
    } else {
        format!("{:.1} MB", size as f64 / (1024.0 * 1024.0))
    }
}

fn setup_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let mut proportional = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();

    if let Some(font) = map_font(r"C:\Windows\Fonts\msyh.ttc") {
        fonts.font_data.insert("msyh".to_string(), Arc::new(font));
        proportional.insert(0, "msyh".to_string());
    }
    fonts
        .families
        .insert(FontFamily::Proportional, proportional.clone());

    let mut bold_family = proportional.clone();
    if let Some(font) = map_font(r"C:\Windows\Fonts\msyhbd.ttc") {
        fonts
            .font_data
            .insert("msyh-bold".to_string(), Arc::new(font));
        bold_family.insert(0, "msyh-bold".to_string());
    }
    fonts
        .families
        .insert(FontFamily::Name("bold".into()), bold_family);

    if let Some(mono) = fonts.families.get(&FontFamily::Monospace).cloned() {
        let mut mono = mono;
        if fonts.font_data.contains_key("msyh") {
            mono.push("msyh".to_string());
        }
        fonts.families.insert(FontFamily::Monospace, mono);
    }
    ctx.set_fonts(fonts);
}

// System CJK fonts are ~20 MB each; mapping them keeps untouched glyph pages out of private memory.
fn map_font(path: &str) -> Option<FontData> {
    let file = fs::File::open(path).ok()?;
    let map = unsafe { memmap2::Mmap::map(&file).ok()? };
    Some(FontData::from_blob(Arc::new(map), 0))
}

fn load_save_dir() -> Option<PathBuf> {
    settings::save_dir()
}

fn safe_note_name(title: &str) -> String {
    let mut title = title.trim().to_string();
    if title.is_empty() {
        title = UNTITLED.to_string();
    }
    for bad in ['\\', '/', ':', '*', '?', '"', '<', '>', '|'] {
        title = title.replace(bad, "_");
    }
    if title.to_ascii_lowercase().ends_with(".html") {
        title
    } else {
        format!("{title}.html")
    }
}

fn ensure_html_extension(mut path: PathBuf) -> PathBuf {
    let has_ext = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("html") || e.eq_ignore_ascii_case("htm"));
    if !has_ext {
        let mut name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| UNTITLED.to_string());
        name.push_str(".html");
        path.set_file_name(name);
    }
    path
}
