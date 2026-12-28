//! Native Desknote window: toolbar, rich-text note area and HTML file I/O.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use eframe::egui::text::{LayoutJob, TextWrapping};
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, Event, FontData, FontDefinitions, FontFamily,
    FontId, Id, Key, Layout, Modifiers, Pos2, Rect, RichText, ScrollArea, Sense, Stroke, pos2,
    StrokeKind, TextEdit, TextFormat, TextureHandle, TextureOptions, Ui, ViewportCommand, vec2,
};
use egui::text::{CCursor, CCursorRange};
use egui::text_selection::visuals::paint_text_cursor;
use egui_richedit::{Laid, Mark, OffsetMap, ParagraphJob, Position, RichEdit, Selection};

use crate::annotate::{Annotation, ShapeKind, Tool};
use crate::attachments::{
    link_media, media_from_color_image, open_attachment_file, prepare_import,
    spawn_background_imports, AttachmentEvent, AttachmentStore,
};
use crate::document::{
    canonical_range, exclude_range, merge_ranges, range_contains, Cell, FindMatch, Marks, Media,
    NoteDoc,
};
use crate::overview::{Overview, OverviewAction};
use crate::settings;
use crate::update;
use crate::ui::{self, Icon, PillStyle};

const UNTITLED: &str = "无标题便笺";
const TEXT_SIZE: f32 = 16.0;
const LINE_HEIGHT: f32 = 25.0;
const IMAGE_BOX_W: f32 = 200.0;
const IMAGE_BOX_H: f32 = 128.0;
const FILE_FONT: f32 = 13.5;
const FILE_CHIP_H: f32 = 28.0;
static NEXT_PASTE: AtomicU64 = AtomicU64::new(1);

#[derive(Clone)]
enum PopupKind {
    TopMore,
    EditorMenu,
    FileMenu(Media),
    UpdateDock,
}

struct PopupState {
    pos: Pos2,
    kind: PopupKind,
    opened: f64,
}

struct ImeState {
    text: String,
    cursor: usize,
    active: Option<(usize, usize)>,
    had_range: bool,
}

struct ParagraphGeom {
    index: usize,
    rect: Rect,
    origin: Pos2,
    galley: Arc<egui::Galley>,
    map: OffsetMap,
    atoms: Vec<(Rect, usize)>,
}

struct MarqueeState {
    start: Pos2,
    current: Pos2,
    scroll_start: egui::Vec2,
    additive: bool,
}

#[derive(Clone, Copy)]
enum Action {
    NewWindow,
    OpenShortcuts,
    Open,
    OpenOverview,
    OpenSettings,
    Save,
    Undo,
    Redo,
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum HotkeyTarget {
    Global(usize),
    App(usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pending {
    Open,
    Close,
    UpdateInstall,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SaveWait {
    Save,
    Close,
    Quit,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum QuitOutcome {
    Cancel,
    Done,
}

const VIEWER_STROKE_WIDTHS: [f32; 4] = [0.0025, 0.004, 0.0065, 0.0095];
const VIEWER_DOCK_BOTTOM: f32 = 18.0;

struct TextDraft {
    pos: Pos2,
    value: String,
    focus_pending: bool,
}

/// 查看器关闭期间后台截取底层界面并做静态模糊，缓存起来供打开时立即使用。
static VIEWER_BG_CAPTURE: LazyLock<Mutex<Option<(u64, egui::ColorImage)>>> = LazyLock::new(Default::default);

/// 每 STEP 个物理像素只取中心一个采样点，再在小图上做一轮轻量盒式模糊；
/// 真正铺满全屏的平滑插值交给 GPU 线性过滤，CPU 只处理一两万个点。
fn blur_color_image(image: &egui::ColorImage) -> egui::ColorImage {
    const STEP: usize = 16;
    const RADIUS: usize = 2;
    let [w, h] = image.size;
    if w == 0 || h == 0 {
        return image.clone();
    }
    let sw = w.div_ceil(STEP);
    let sh = h.div_ceil(STEP);
    let mut buf = vec![[0f32; 3]; sw * sh];
    for sy in 0..sh {
        let y = (sy * STEP + STEP / 2).min(h - 1);
        for sx in 0..sw {
            let x = (sx * STEP + STEP / 2).min(w - 1);
            let p = image.pixels[y * w + x];
            buf[sy * sw + sx] = [p.r() as f32, p.g() as f32, p.b() as f32];
        }
    }
    let mut temp = vec![[0f32; 3]; sw * sh];
    for y in 0..sh {
        for x in 0..sw {
            let mut sum = [0f32; 3];
            let mut n = 0.0f32;
            for dx in x.saturating_sub(RADIUS)..=(x + RADIUS).min(sw - 1) {
                let p = buf[y * sw + dx];
                for c in 0..3 {
                    sum[c] += p[c];
                }
                n += 1.0;
            }
            temp[y * sw + x] = [sum[0] / n, sum[1] / n, sum[2] / n];
        }
    }
    for y in 0..sh {
        for x in 0..sw {
            let mut sum = [0f32; 3];
            let mut n = 0.0f32;
            for dy in y.saturating_sub(RADIUS)..=(y + RADIUS).min(sh - 1) {
                let p = temp[dy * sw + x];
                for c in 0..3 {
                    sum[c] += p[c];
                }
                n += 1.0;
            }
            buf[y * sw + x] = [sum[0] / n, sum[1] / n, sum[2] / n];
        }
    }
    let pixels = buf
        .into_iter()
        .map(|rgb| {
            Color32::from_rgb(
                rgb[0].round().clamp(0.0, 255.0) as u8,
                rgb[1].round().clamp(0.0, 255.0) as u8,
                rgb[2].round().clamp(0.0, 255.0) as u8,
            )
        })
        .collect();
    egui::ColorImage::new([sw, sh], pixels)
}

struct ViewerState {
    sources: Vec<(String, String, usize, usize)>,
    index: usize,
    texture: Option<TextureHandle>,
    background: Option<TextureHandle>,
    failed: bool,
    zoom: f32,
    pan: egui::Vec2,
    editing: bool,
    space_down: bool,
    tool: Tool,
    color: Color32,
    stroke_level: usize,
    annotations: Vec<Annotation>,
    history: Vec<Vec<Annotation>>,
    future: Vec<Vec<Annotation>>,
    draft: Option<Annotation>,
    text_draft: Option<TextDraft>,
    eraser_base: Option<Vec<Annotation>>,
    eraser_path: Vec<Pos2>,
    menu: Option<Pos2>,
}

impl ViewerState {
    fn new(sources: Vec<(String, String, usize, usize)>, index: usize) -> Self {
        Self {
            sources,
            index,
            texture: None,
            background: None,
            failed: false,
            zoom: 1.0,
            pan: egui::Vec2::ZERO,
            editing: false,
            space_down: false,
            tool: Tool::Pen,
            color: Color32::from_rgb(17, 17, 17),
            stroke_level: 1,
            annotations: Vec::new(),
            history: Vec::new(),
            future: Vec::new(),
            draft: None,
            text_draft: None,
            eraser_base: None,
            eraser_path: Vec::new(),
            menu: None,
        }
    }

    fn reset(&mut self) {
        self.texture = None;
        self.failed = false;
        self.zoom = 1.0;
        self.pan = egui::Vec2::ZERO;
        self.editing = false;
        self.space_down = false;
        self.annotations.clear();
        self.history.clear();
        self.future.clear();
        self.draft = None;
        self.text_draft = None;
        self.eraser_base = None;
        self.eraser_path.clear();
        self.menu = None;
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
        self.space_down = false;
        self.annotations.clear();
        self.history.clear();
        self.future.clear();
        self.draft = None;
        self.text_draft = None;
        self.eraser_base = None;
        self.eraser_path.clear();
    }

    fn annotation_color(&self) -> Color32 {
        if self.tool == Tool::Highlighter {
            Color32::from_rgba_unmultiplied(255, 214, 10, 110)
        } else {
            self.color
        }
    }

    fn stroke_width(&self) -> f32 {
        VIEWER_STROKE_WIDTHS[self.stroke_level.min(VIEWER_STROKE_WIDTHS.len() - 1)]
    }

    fn highlighter_width(&self) -> f32 {
        (self.stroke_width() * 5.5).max(0.014)
    }

    fn text_size(&self) -> f32 {
        0.016 + self.stroke_width() * 4.0
    }

    fn eraser_radius(&self) -> f32 {
        (self.stroke_width() * 5.5).max(0.014)
    }

    fn start_annotation(&mut self, point: Pos2) {
        let width = self.stroke_width();
        self.draft = Some(match self.tool {
            Tool::Pen => Annotation::freehand(
                Tool::Pen,
                self.annotation_color(),
                point,
                width,
            ),
            Tool::Highlighter => Annotation::freehand(
                Tool::Highlighter,
                self.annotation_color(),
                point,
                self.highlighter_width(),
            ),
            Tool::Rect => Annotation::shape(ShapeKind::Rect, self.color, point, width),
            Tool::Ellipse => Annotation::shape(ShapeKind::Ellipse, self.color, point, width),
            Tool::Arrow => Annotation::shape(ShapeKind::Arrow, self.color, point, width),
            Tool::Eraser | Tool::Text => return,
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
            Annotation::Text { .. } => {}
        }
    }

    fn commit_annotation(&mut self) {
        if let Some(draft) = self.draft.take() {
            self.push_history();
            self.annotations.push(draft);
        }
    }

    fn start_text_draft(&mut self, pos: Pos2) {
        self.text_draft = Some(TextDraft {
            pos,
            value: String::new(),
            focus_pending: true,
        });
    }

    fn commit_text_draft(&mut self) {
        if let Some(draft) = self.text_draft.take() {
            let text = draft.value.trim().to_string();
            if !text.is_empty() {
                self.push_history();
                self.annotations.push(Annotation::text(
                    draft.pos,
                    text,
                    self.color,
                    self.text_size(),
                ));
            }
        }
    }

    fn start_eraser(&mut self, point: Pos2) {
        self.eraser_base = Some(self.annotations.clone());
        self.eraser_path = vec![point];
    }

    fn extend_eraser(&mut self, point: Pos2, y_scale: f32) {
        let radius = self.eraser_radius();
        let Some(base) = self.eraser_base.as_ref() else {
            return;
        };
        if self
            .eraser_path
            .last()
            .is_some_and(|last| last.distance(point) <= 0.0015)
        {
            return;
        }
        self.eraser_path.push(point);
        self.annotations = crate::annotate::erase_annotations(
            base,
            &self.eraser_path,
            radius,
            y_scale,
        );
    }

    fn finish_eraser(&mut self) {
        if let Some(base) = self.eraser_base.take() {
            self.eraser_path.clear();
            if self.annotations != base {
                self.history.push(base);
                self.future.clear();
            } else {
                self.annotations = base;
            }
        }
    }

    fn select_tool(&mut self, tool: Tool) {
        self.commit_text_draft();
        self.finish_eraser();
        self.draft = None;
        self.tool = tool;
    }
}

pub struct DesknoteApp {
    doc: NoteDoc,
    editor: RichEdit<usize>,
    path: Option<PathBuf>,
    title: String,
    saved_html: String,
    dirty: bool,
    confirm: Option<Pending>,
    message: Option<String>,
    force_close: bool,
    quit_outcome: Option<QuitOutcome>,
    changed: bool,
    store: AttachmentStore,
    textures: HashMap<String, Option<TextureHandle>>,
    viewer: Option<ViewerState>,
    new_window_request: bool,
    open_overview_request: bool,
    should_close: bool,
    install_request: bool,
    instance_id: u64,
    settings_open: bool,
    shortcuts_open: bool,
    shortcuts_error: Option<String>,
    settings_save_dir: String,
    settings_error: Option<String>,
    settings_close_background: bool,
    settings_auto_image: bool,
    settings_auto_text: bool,
    settings_auto_file: bool,
    settings_hotkeys: crate::hotkeys::Hotkeys,
    recording_hotkey: Option<HotkeyTarget>,
    settings_attachment_reference: bool,
    settings_cache_dir: String,
    settings_cache_status: Option<String>,
    settings_delete_on_paste: bool,
    settings_collapse_on_top: bool,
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
    select_all_keep_scroll: bool,
    collapsed: bool,
    expanded_size: Option<egui::Vec2>,
    expanded_maximized: bool,
    delete_confirm: bool,
    title_editing: bool,
    title_draft: String,
    title_focus_pending: bool,
    popup: Option<PopupState>,
    ime: Option<ImeState>,
    ime_activity: f64,
    ime_ignore_commit: bool,
    ime_interrupt: bool,
    window_focused: bool,
    last_message: Option<String>,
    message_time: f64,
    layout: Vec<ParagraphGeom>,
    marquee: Option<MarqueeState>,
    selected_media: BTreeSet<(usize, usize)>,
    extra_ranges: Vec<(Position<usize>, Position<usize>)>,
    media_anchor: Option<(usize, usize)>,
    selection_click: bool,
    pending: HashMap<String, f32>,
    pending_failed: bool,
    save_wait: Option<SaveWait>,
    blur_cache: Option<TextureHandle>,
    blur_requested_at: Option<f64>,
    blur_stale: bool,
    blur_changed_at: Option<f64>,
    ctx: egui::Context,
}

impl DesknoteApp {
    fn new_window(ctx: &egui::Context, initial: Option<PathBuf>, is_root: bool) -> Self {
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
            dirty: false,
            confirm: None,
            message: None,
            force_close: false,
            quit_outcome: None,
            changed: false,
            store: AttachmentStore::load(),
            textures: HashMap::new(),
            viewer: None,
            blur_cache: None,
            blur_requested_at: None,
            blur_stale: true,
            blur_changed_at: None,
            new_window_request: false,
            open_overview_request: false,
            should_close: false,
            install_request: false,
            instance_id,
            settings_open: false,
            shortcuts_open: false,
            shortcuts_error: None,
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
            settings_collapse_on_top: true,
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
            select_all_keep_scroll: false,
            collapsed: false,
            expanded_size: None,
            expanded_maximized: false,
            delete_confirm: false,
            title_editing: false,
            title_draft: String::new(),
            title_focus_pending: false,
            popup: None,
            ime: None,
            ime_activity: 0.0,
            ime_ignore_commit: false,
            ime_interrupt: false,
            window_focused: true,
            last_message: None,
            message_time: 0.0,
            layout: Vec::new(),
            marquee: None,
            selected_media: BTreeSet::new(),
            extra_ranges: Vec::new(),
            media_anchor: None,
            selection_click: false,
            pending: HashMap::new(),
            pending_failed: false,
            save_wait: None,
            ctx: ctx.clone(),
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

    fn take_install_request(&mut self) -> bool {
        std::mem::take(&mut self.install_request)
    }

    pub fn note_path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn instance_id(&self) -> u64 {
        self.instance_id
    }

    pub fn apply_auto_add(&mut self, id: u64, content: crate::autoadd::AutoContent) -> bool {
        let placeholder_tokens: Vec<String> = match &content {
            crate::autoadd::AutoContent::Media(items) => items
                .iter()
                .filter_map(|media| match media {
                    Media::File { file, .. } if file.starts_with("pending/") => Some(file.clone()),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        // 自动内容用后即移除，所以只插在光标处（选区终点），不覆盖已有选区
        let at = self.editor.selection().map_or_else(
            || self.doc.end_position(),
            |selection| self.doc.clamp(&selection.focus),
        );
        let added = match content {
            crate::autoadd::AutoContent::Text(text) => self.doc.insert_auto_text(id, &text, &at),
            crate::autoadd::AutoContent::Image(src) => self.doc.insert_auto_image(
                id,
                Media::Image {
                    src,
                    alt: String::new(),
                },
                &at,
            ),
            crate::autoadd::AutoContent::Media(items) => {
                self.doc.insert_auto_media(id, items, &at)
            }
        };
        if let Some(position) = added {
            for token in placeholder_tokens {
                self.pending.insert(token, 0.0);
            }
            self.restore_after_doc_change();
            self.editor.select(Selection::caret(position));
            self.changed = true;
            return true;
        }
        false
    }

    fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub fn apply_import_progress(&mut self, token: &str, ratio: f32) {
        if let Some(progress) = self.pending.get_mut(token) {
            *progress = ratio.clamp(0.0, 1.0);
        }
    }

    pub fn apply_import_done(
        &mut self,
        token: String,
        result: Result<Media, String>,
    ) {
        let tracked = self.pending.remove(&token).is_some();
        let changed = match result {
            Ok(media) => self.doc.complete_media_token(&token, Some(media)),
            Err(error) => {
                if tracked {
                    let message = if token.starts_with("pending/paste/") {
                        format!("附件导入失败：{error}")
                    } else {
                        "有附件保存失败，未加入便笺".to_string()
                    };
                    crate::hud::status(&message);
                    self.message = Some(message);
                }
                if tracked && self.save_wait.is_some() {
                    self.pending_failed = true;
                }
                self.doc.complete_media_token(&token, None)
            }
        };
        if changed {
            self.restore_after_doc_change();
        }
        if tracked || changed {
            self.changed = true;
        }
        if self.pending.is_empty() {
            self.finish_pending_save();
        }
    }

    fn request_save(&mut self, intent: SaveWait) {
        if self.pending.is_empty() {
            self.perform_save(intent);
            return;
        }
        if self.save_wait.is_none() {
            self.pending_failed = false;
            if intent == SaveWait::Save {
                self.message = Some("附件保存中，完成后会保存".to_string());
            }
        }
        let merged = match (self.save_wait, intent) {
            (Some(SaveWait::Quit), _) | (_, SaveWait::Quit) => SaveWait::Quit,
            (Some(SaveWait::Close), _) | (_, SaveWait::Close) => SaveWait::Close,
            _ => SaveWait::Save,
        };
        self.save_wait = Some(merged);
    }

    fn perform_save(&mut self, intent: SaveWait) {
        self.save_wait = None;
        self.pending_failed = false;
        match intent {
            SaveWait::Save => {
                self.save_note();
            }
            SaveWait::Close => {
                self.confirm = None;
                let ctx = self.ctx.clone();
                if self.save_note() {
                    self.finish_close(&ctx);
                }
            }
            SaveWait::Quit => {
                self.confirm = None;
                if self.save_note() {
                    self.force_close = true;
                    self.dirty = false;
                    self.quit_outcome = Some(QuitOutcome::Done);
                } else {
                    self.quit_outcome = Some(QuitOutcome::Cancel);
                }
            }
        }
    }

    fn finish_pending_save(&mut self) {
        if !self.pending.is_empty() {
            return;
        }
        let Some(intent) = self.save_wait.take() else {
            return;
        };
        if self.pending_failed {
            self.pending_failed = false;
            return;
        }
        self.perform_save(intent);
    }

    fn clear_multi_selection(&mut self) {
        self.selected_media.clear();
        self.extra_ranges.clear();
        self.media_anchor = None;
    }

    fn selection_ranges(&self) -> Vec<(Position<usize>, Position<usize>)> {
        self.doc
            .ranges_with_selection(self.editor.selection(), &self.extra_ranges)
    }

    fn register_pending_delete(&self) {
        let ranges = self.selection_ranges();
        let media: Vec<(usize, usize)> = self.selected_media.iter().copied().collect();
        if ranges.is_empty() && media.is_empty() {
            return;
        }
        let html = self.doc.to_html();
        crate::deletepaste::register(
            self.instance_id,
            ranges,
            media,
            crate::deletepaste::doc_hash(&html),
        );
    }

    pub fn apply_paste_delete(
        &mut self,
        ranges: Vec<(Position<usize>, Position<usize>)>,
        media: Vec<(usize, usize)>,
        expected_hash: u64,
    ) {
        if crate::deletepaste::doc_hash(&self.doc.to_html()) != expected_hash {
            return;
        }
        let media: BTreeSet<(usize, usize)> = media.into_iter().collect();
        if let Some(pos) = self.doc.delete_multi(&ranges, &media) {
            self.clear_multi_selection();
            self.editor.document_replaced();
            self.editor
                .select(Selection::caret(self.doc.clamp(&pos)));
            self.changed = true;
        }
    }

    pub fn apply_auto_consume(&mut self, id: u64) -> Option<Position<usize>> {
        let removed = self.doc.remove_auto(id)?;
        self.restore_after_doc_change();
        self.changed = true;
        Some(removed)
    }

    fn restore_after_doc_change(&mut self) {
        self.clear_multi_selection();
        let selection = self.editor.selection().cloned();
        self.editor.document_replaced();
        if let Some(sel) = selection {
            let anchor = self.doc.clamp(&sel.anchor);
            let focus = self.doc.clamp(&sel.focus);
            self.editor.select(Selection { anchor, focus });
        }
    }

    fn click_image_selection(&mut self, pos: (usize, usize), ctrl: bool, shift: bool) {
        self.selection_click = true;
        if ctrl {
            if !self.selected_media.remove(&pos) {
                self.selected_media.insert(pos);
            }
            self.media_anchor = Some(pos);
        } else if shift
            && !self.selected_media.is_empty()
            && self
                .media_anchor
                .is_some_and(|anchor| self.selected_media.contains(&anchor))
        {
            let all = self.doc.image_positions();
            let anchor = self.media_anchor.unwrap();
            let start = all.iter().position(|p| *p == anchor);
            let end = all.iter().position(|p| *p == pos);
            if let (Some(a), Some(b)) = (start, end) {
                let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                for p in &all[lo..=hi] {
                    self.selected_media.insert(*p);
                }
            } else {
                self.selected_media.clear();
                self.selected_media.insert(pos);
                self.media_anchor = Some(pos);
            }
        } else {
            self.selected_media.clear();
            self.selected_media.insert(pos);
            self.media_anchor = Some(pos);
        }
        self.extra_ranges.clear();
        if let Some(&(paragraph, offset)) = self.selected_media.iter().next() {
            self.editor
                .select(Selection::caret(Position::new(paragraph, offset)));
        }
    }

    fn delete_multi_selection(&mut self) -> bool {
        let ranges = self.selection_ranges();
        let media = self.selected_media.clone();
        let Some(pos) = self.doc.delete_multi(&ranges, &media) else {
            return false;
        };
        self.clear_multi_selection();
        self.editor.document_replaced();
        self.editor
            .select(Selection::caret(self.doc.clamp(&pos)));
        self.changed = true;
        true
    }

    fn media_at_point(&self, point: Pos2) -> Option<(usize, usize, Media)> {
        for geom in &self.layout {
            for &(rect, offset) in &geom.atoms {
                if rect.contains(point) {
                    let cell = self
                        .doc
                        .paragraph_cells(geom.index)
                        .and_then(|cells| cells.get(offset))?;
                    if let Cell::Media(media, _) = cell {
                        return Some((geom.index, offset, media.clone()));
                    }
                }
            }
        }
        None
    }

    fn apply_plain_marquee(
        &mut self,
        range: Option<(Position<usize>, Position<usize>)>,
        media_hits: Vec<(usize, usize)>,
    ) {
        self.clear_multi_selection();
        self.selected_media.extend(media_hits);
        self.media_anchor = self.selected_media.iter().next().copied();
        if let Some((from, to)) = range {
            self.editor.select(Selection { anchor: from, focus: to });
        } else if let Some(&(paragraph, offset)) = self.selected_media.iter().next() {
            self.editor
                .select(Selection::caret(Position::new(paragraph, offset)));
        }
    }

    fn apply_additive_marquee(
        &mut self,
        range: Option<(Position<usize>, Position<usize>)>,
        media_hits: Vec<(usize, usize)>,
    ) {
        let previous = self
            .editor
            .selection()
            .and_then(|selection| canonical_range(&selection.anchor, &selection.focus));
        self.selected_media.extend(media_hits);
        if let Some((from, to)) = range {
            let mut extras = self.extra_ranges.clone();
            if let Some(previous) = previous {
                extras.push(previous);
            }
            let extras = merge_ranges(extras);
            self.extra_ranges = merge_ranges(exclude_range(
                &extras,
                &(from.clone(), to.clone()),
            ));
            self.editor.select(Selection { anchor: from, focus: to });
        }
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

    fn is_blank_clean(&self) -> bool {
        self.path.is_none()
            && !self.dirty
            && !self.changed
            && !self.has_pending()
            && !self.collapsed
            && self.doc.to_html() == self.saved_html
            && is_default_untitled(&self.title)
    }

    fn recompute_dirty(&mut self) {
        self.blur_stale = true;
        self.blur_changed_at = Some(self.ctx.input(|input| input.time));

        self.dirty = self.doc.to_html() != self.saved_html || self.has_pending();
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

    fn handle_marquee(
        &mut self,
        ui: &Ui,
        response: Option<egui::Response>,
        additive_layer: bool,
        scroll_offset: egui::Vec2,
        clip: Rect,
    ) {
        let Some(response) = response else {
            self.marquee = None;
            return;
        };
        let pointer = response
            .interact_pointer_pos()
            .or_else(|| ui.input(|input| input.pointer.latest_pos()));
        if response.drag_started() {
            let start = ui
                .input(|input| input.pointer.press_origin())
                .or(pointer);
            if let Some(start) = start {
                let current = pointer.unwrap_or(start);
                let additive = additive_layer
                    || ui.input(|input| input.modifiers.ctrl || input.modifiers.command);
                self.marquee = Some(MarqueeState {
                    start,
                    current,
                    scroll_start: scroll_offset,
                    additive,
                });
            }
        }
        if response.dragged() {
            if let (Some(marquee), Some(point)) = (self.marquee.as_mut(), pointer) {
                marquee.current = point;
            }
        }
        if response.drag_stopped() {
            if let Some(marquee) = self.marquee.take() {
                // Esc 中止拖动时按钮仍按着，此时不要应用选区
                if ui.input(|input| !input.pointer.primary_down()) {
                    let end = pointer.unwrap_or(marquee.current);
                    let start = marquee.start - (scroll_offset - marquee.scroll_start);
                    let rect = Rect::from_two_pos(start, end);
                    let (media_hits, range) = marquee_hit(&self.layout, &self.doc, rect);
                    if !media_hits.is_empty() || range.is_some() {
                        if marquee.additive {
                            self.apply_additive_marquee(range, media_hits);
                        } else {
                            self.apply_plain_marquee(range, media_hits);
                        }
                    }
                }
            }
        } else if response.clicked() {
            let point = ui
                .input(|input| input.pointer.press_origin())
                .or(pointer);
            if let Some(point) = point {
                if additive_layer {
                    let mods = ui.input(|input| input.modifiers);
                    if let Some((paragraph, offset, media)) = self.media_at_point(point) {
                        match media {
                            Media::Image { .. } => {
                                self.click_image_selection((paragraph, offset), true, mods.shift);
                            }
                            Media::File { .. } => {
                                self.clear_multi_selection();
                                self.open_media_file(&media);
                            }
                        }
                    } else if let Some(selection) = self.caret_selection_at(point) {
                        self.clear_multi_selection();
                        self.editor.select(selection);
                    }
                } else if let Some(selection) = self.caret_selection_at(point) {
                    self.clear_multi_selection();
                    self.editor.select(selection);
                }
            }
        }
        let Some(marquee) = &self.marquee else {
            return;
        };
        if !response.dragged() {
            self.marquee = None;
            return;
        }
        let start = marquee.start - (scroll_offset - marquee.scroll_start);
        let rect = Rect::from_two_pos(start, marquee.current);
        let painter = ui.ctx().layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            Id::unique(("page-marquee-paint", self.instance_id)),
        ));
        let painter = painter.with_clip_rect(clip);
        painter.rect_filled(
            rect,
            CornerRadius::same(2),
            ui::alpha(ui::accent(), 24),
        );
        painter.rect_stroke(
            rect,
            CornerRadius::same(2),
            Stroke::new(1.0, ui::accent()),
            StrokeKind::Inside,
        );
    }

    fn caret_selection_at(&self, point: Pos2) -> Option<Selection<usize>> {
        let mut chosen: Option<(f32, &ParagraphGeom)> = None;
        for geom in &self.layout {
            let bounds = Rect::from_min_size(geom.origin, geom.galley.rect.size());
            let dy = if point.y < bounds.top() {
                bounds.top() - point.y
            } else if point.y > bounds.bottom() {
                point.y - bounds.bottom()
            } else {
                0.0
            };
            if dy == 0.0 {
                chosen = Some((0.0, geom));
                break;
            }
            if chosen.is_none_or(|(best, _)| dy < best) {
                chosen = Some((dy, geom));
            }
        }
        let (_, geom) = chosen?;
        let bounds = Rect::from_min_size(geom.origin, geom.galley.rect.size());
        let y = point.y.clamp(bounds.top(), bounds.bottom());
        let cursor = geom
            .galley
            .cursor_from_pos(egui::vec2(point.x - geom.origin.x, y - geom.origin.y));
        Some(Selection::caret(Position::new(
            geom.index,
            geom.map.to_model(cursor.index.0),
        )))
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
        let display = draft
            .strip_suffix(".html")
            .or_else(|| draft.strip_suffix(".htm"))
            .unwrap_or(draft)
            .trim();
        if display.chars().any(|c| "\\/:*?\"<>|".contains(c)) {
            self.message = Some("标题里不能有 \\ / : * ? \" < > |".to_string());
            return;
        }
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
            self.recompute_dirty();
        } else {
            self.title = display.to_string();
            self.recompute_dirty();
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
            let level = if settings::collapse_on_top() {
                egui::WindowLevel::AlwaysOnTop
            } else {
                egui::WindowLevel::Normal
            };
            ctx.send_viewport_cmd(ViewportCommand::WindowLevel(level));
            self.collapsed = true;
        } else {
            ctx.send_viewport_cmd(ViewportCommand::Decorations(true));
            if let Some(size) = self.expanded_size.take() {
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
            }
            ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(egui::vec2(640.0, 480.0)));
            ctx.send_viewport_cmd(ViewportCommand::WindowLevel(egui::WindowLevel::Normal));
            if self.expanded_maximized {
                ctx.send_viewport_cmd(ViewportCommand::Maximized(true));
            }
            self.collapsed = false;
        }
        ctx.request_repaint();
    }

    fn clear_ime(&mut self) {
        self.ime = None;
        self.ime_activity = 0.0;
        self.ime_ignore_commit = false;
        self.ime_interrupt = false;
    }

    fn cancel_ime(&mut self) {
        if self.ime.take().is_some() {
            self.ime_ignore_commit = true;
            self.ime_interrupt = true;
        }
    }

    fn marks_at_selection(&self, selection: &Selection<usize>) -> Marks {
        let current = self.editor.selection();
        let is_current = current.is_some_and(|current| {
            current.anchor.paragraph == selection.anchor.paragraph
                && current.anchor.offset == selection.anchor.offset
                && current.focus.paragraph == selection.focus.paragraph
                && current.focus.offset == selection.focus.offset
        });
        let mut marks = Marks::default();
        if is_current {
            for mark in [Mark::Bold, Mark::Italic, Mark::Underline, Mark::Strike] {
                if self.editor.marked(&self.doc, mark) == Some(true) {
                    marks.set(mark, true);
                }
            }
            return marks;
        }
        let anchor = (selection.anchor.paragraph, selection.anchor.offset);
        let focus = (selection.focus.paragraph, selection.focus.offset);
        let start = if anchor <= focus {
            selection.anchor.clone()
        } else {
            selection.focus.clone()
        };
        if let Some(cells) = self.doc.paragraph_cells(start.paragraph) {
            let idx = if start.offset > 0 {
                (start.offset - 1).min(cells.len().saturating_sub(1))
            } else {
                0
            };
            if let Some(Cell::Text(_, cell_marks, _)) = cells.get(idx) {
                marks = *cell_marks;
            }
        }
        marks
    }

    /// Insert text (IME commit / clicked-away preedit) replacing the selection,
    /// keeping the surrounding marks so it matches normal typing.
    fn insert_committed_text(&mut self, selection: &Selection<usize>, text: &str) -> bool {
        if text.is_empty() {
            return false;
        }
        let marks = self.marks_at_selection(selection);
        let mut body = String::new();
        for ch in text.chars() {
            match ch {
                '&' => body.push_str("&amp;"),
                '<' => body.push_str("&lt;"),
                '>' => body.push_str("&gt;"),
                '\r' => {}
                '\n' => body.push_str("<br>"),
                _ => body.push(ch),
            }
        }
        if marks.strike() {
            body = format!("<s>{body}</s>");
        }
        if marks.underline() {
            body = format!("<u>{body}</u>");
        }
        if marks.italic() {
            body = format!("<em>{body}</em>");
        }
        if marks.bold() {
            body = format!("<strong>{body}</strong>");
        }
        let html = format!("<p>{body}</p>");
        let Some(position) = self.doc.insert_html(selection, &html) else {
            return false;
        };
        self.editor.document_replaced();
        self.editor.select(Selection::caret(position));
        self.changed = true;
        true
    }

    fn delete_surrounding(&mut self, before_chars: usize, after_chars: usize) -> bool {
        if before_chars == 0 && after_chars == 0 {
            return false;
        }
        let Some(selection) = self.editor.selection().cloned() else {
            return false;
        };
        let anchor = (selection.anchor.paragraph, selection.anchor.offset);
        let focus = (selection.focus.paragraph, selection.focus.offset);
        let (mut from, mut to) = if anchor <= focus {
            (selection.anchor.clone(), selection.focus.clone())
        } else {
            (selection.focus.clone(), selection.anchor.clone())
        };
        let mut remaining = before_chars;
        while remaining > 0 {
            if from.offset > 0 {
                from.offset -= 1;
                remaining -= 1;
            } else if from.paragraph > 0 {
                from.paragraph -= 1;
                from.offset = self
                    .doc
                    .paragraph_cells(from.paragraph)
                    .map(|cells| cells.len())
                    .unwrap_or(0);
                if from.offset > 0 {
                    from.offset -= 1;
                }
                remaining -= 1;
            } else {
                break;
            }
        }
        let mut remaining = after_chars;
        while remaining > 0 {
            let len = self
                .doc
                .paragraph_cells(to.paragraph)
                .map(|cells| cells.len())
                .unwrap_or(0);
            if to.offset < len {
                to.offset += 1;
                remaining -= 1;
            } else if to.paragraph + 1 < self.doc.paragraph_count() {
                to.paragraph += 1;
                to.offset = 0;
                let next_len = self
                    .doc
                    .paragraph_cells(to.paragraph)
                    .map(|cells| cells.len())
                    .unwrap_or(0);
                if next_len > 0 {
                    to.offset = 1;
                }
                remaining -= 1;
            } else {
                break;
            }
        }
        if (from.paragraph, from.offset) >= (to.paragraph, to.offset) {
            return false;
        }
        if self.doc.remove_range(&from, &to) {
            self.editor.document_replaced();
            self.editor.select(Selection::caret(from));
            self.changed = true;
            true
        } else {
            false
        }
    }

    fn commit_ime_on_click(&mut self) {
        let Some(state) = self.ime.take() else {
            return;
        };
        if state.text.is_empty() {
            return;
        }
        let selection = self
            .editor
            .selection()
            .cloned()
            .unwrap_or_else(|| self.doc.caret_at_start());
        if self.insert_committed_text(&selection, &state.text) {
            self.ime_ignore_commit = true;
            self.ime_interrupt = true;
        }
    }

    fn new_note(&mut self) {
        self.close_find();
        self.clear_ime();
        self.title_editing = false;
        self.textures.clear();
        self.doc = NoteDoc::empty();
        self.path = None;
        self.title = next_untitled(&taken_untitled_names(&[]));
        self.saved_html = self.doc.to_html();
        self.dirty = false;
        self.message = None;
        self.pending.clear();
        self.pending_failed = false;
        self.save_wait = None;
        self.clear_multi_selection();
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
                self.clear_ime();
                self.title_editing = false;
                self.textures.clear();
                self.doc = NoteDoc::from_html(&html);
                self.title = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| UNTITLED.to_string());
                self.path = Some(path.to_path_buf());
                self.saved_html = self.doc.to_html();
                self.dirty = false;
                self.message = None;
                self.pending.clear();
                self.pending_failed = false;
                self.save_wait = None;
                if let Err(error) = self.store.sync_note(path, &self.saved_html.clone()) {
                    self.message = Some(format!("附件索引更新失败：{error}"));
                }
                self.clear_multi_selection();
                self.editor.document_replaced();
                self.editor.select(self.doc.caret_at_start());
            }
            Err(error) => self.message = Some(format!("打开失败：{error}")),
        }
    }

    fn save_note(&mut self) -> bool {
        if self.has_pending() {
            self.request_save(SaveWait::Save);
            return false;
        }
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
            self.clear_multi_selection();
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
        if !pasted_images.is_empty() {
            crate::autoadd::consume_on_paste();
        }
        let mut changed = false;
        for image in pasted_images {
            match media_from_color_image(&self.store, &image) {
                Ok(media) => changed |= self.insert_media(media),
                Err(error) => self.message = Some(format!("粘贴图片失败：{error}")),
            }
        }
        let mut jobs = Vec::new();
        let seq = NEXT_PASTE.fetch_add(1, Ordering::Relaxed);
        for (index, file) in dropped.into_iter().enumerate() {
            let path = file.path().to_path_buf();
            if !path.is_file() {
                continue;
            }
            let prepared = match prepare_import(&path, false) {
                Ok(prepared) => prepared,
                Err(error) => {
                    self.message = Some(format!("导入文件失败：{error}"));
                    continue;
                }
            };
            if prepared.reference {
                match link_media(&self.store, &prepared) {
                    Ok(media) => changed |= self.insert_media(media),
                    Err(error) => self.message = Some(format!("导入文件失败：{error}")),
                }
                continue;
            }
            let token = format!("pending/paste/{seq}/{index}");
            let placeholder = Media::File {
                file: token.clone(),
                name: prepared.name.clone(),
                mime: prepared.mime.clone(),
                size: prepared.size,
            };
            if self.insert_media(placeholder) {
                self.pending.insert(token.clone(), 0.0);
                jobs.push((token, prepared));
                changed = true;
            }
        }
        if !jobs.is_empty() {
            spawn_background_imports(
                self.instance_id,
                jobs,
                self.store.cache_dir().to_path_buf(),
            );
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
        self.clear_multi_selection();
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

    fn open_media_file(&mut self, media: &Media) {
        let result = match media {
            Media::File { file, name, .. } => {
                open_attachment_file(&self.store, file, name)
            }
            Media::Image { src, .. } => self
                .store
                .resolve(src)
                .ok_or_else(|| "找不到附件文件".to_string())
                .and_then(|path| crate::attachments::open_path(&path)),
        };
        if let Err(error) = result {
            self.message = Some(error);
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
        let mut viewer = ViewerState::new(sources, index);
        viewer.background = self.blur_cache.clone();
        self.viewer = Some(viewer);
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
        let key = self.store.import_bytes(&png, "annotated.png")?;
        Ok(format!("attachment://{key}"))
    }

    /// 取走本窗口后台截图的模糊结果；查看器关闭时按需（启动/内容变更后防抖）重新截一张。
    fn poll_blur_capture(&mut self, ctx: &egui::Context) {
        let incoming = VIEWER_BG_CAPTURE.lock().unwrap().take();
        if let Some((id, image)) = incoming {
            if id == self.instance_id {
                self.blur_requested_at = None;
                self.blur_cache = Some(ctx.load_texture(
                    format!("blur-cache-{}", self.instance_id),
                    image,
                    TextureOptions::LINEAR,
                ));
                self.blur_stale = false;
                if let Some(viewer) = self.viewer.as_mut() {
                    viewer.background = self.blur_cache.clone();
                }
            } else {
                let mut slot = VIEWER_BG_CAPTURE.lock().unwrap();
                if slot.is_none() {
                    *slot = Some((id, image));
                }
            }
        }
        let now = ctx.input(|input| input.time);
        if let Some(requested) = self.blur_requested_at {
            if now - requested > 0.8 {
                self.blur_requested_at = None;
            }
        }
        if self.viewer.is_none()
            && (self.blur_cache.is_none() || self.blur_stale)
            && self.blur_requested_at.is_none()
        {
            let changed_at = self.blur_changed_at.unwrap_or(0.0);
            if self.blur_stale && self.blur_cache.is_some() && now - changed_at < 0.3 {
                ctx.request_repaint_after(Duration::from_millis(200));
                return;
            }
            self.blur_requested_at = Some(now);
            let id = self.instance_id;
            let repaint_ctx = ctx.clone();
            let callback = egui::ScreenshotCallback::new(move |image: Arc<egui::ColorImage>| {
                let blurred = blur_color_image(&image);
                *VIEWER_BG_CAPTURE.lock().unwrap() = Some((id, blurred));
                repaint_ctx.request_repaint();
            });
            ctx.send_viewport_cmd(ViewportCommand::Screenshot(callback));
        }
    }

    fn show_viewer(&mut self, ui: &mut Ui) {
        let Some(mut viewer) = self.viewer.take() else {
            return;
        };
        let ctx = ui.ctx().clone();
        let screen = ctx.content_rect();
        let (dock_single_row, dock_max_w, dock_h) = viewer_dock_metrics(screen.width());
        let has_text_input = viewer.text_draft.is_some();
        viewer.space_down = !has_text_input && ctx.input(|input| input.key_down(Key::Space));
        let (esc, prev, next, copy_key) = ctx.input_mut(|input| {
            let esc = input.consume_key(Modifiers::default(), Key::Escape);
            if has_text_input {
                (esc, false, false, false)
            } else {
                (
                    esc,
                    input.consume_key(Modifiers::default(), Key::ArrowLeft),
                    input.consume_key(Modifiers::default(), Key::ArrowRight),
                    input.consume_key(Modifiers::COMMAND, Key::C),
                )
            }
        });
        let mut close = false;
        let mut copy_image_now = copy_key;
        if esc {
            if viewer.menu.is_some() {
                viewer.menu = None;
            } else if viewer.text_draft.is_some() {
                viewer.text_draft = None;
            } else if viewer.editing {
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

        let mut save_annotation = false;
        egui::Area::new(Id::unique(("image-viewer", self.instance_id)))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .show(&ctx, |ui| {
                ui.set_min_size(screen.size());
                ui.set_max_size(screen.size());
                let painter = ui.painter().clone();
                if let Some(background) = viewer.background.as_ref() {
                    painter.image(
                        background.id(),
                        screen,
                        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                        Color32::WHITE,
                    );
                    painter.rect_filled(screen, CornerRadius::ZERO, Color32::from_black_alpha(120));
                } else {
                    painter.rect_filled(screen, CornerRadius::ZERO, Color32::from_black_alpha(184));
                }
                let response = ui.interact(
                    screen,
                    Id::unique(("viewer-canvas", self.instance_id)),
                    Sense::click_and_drag(),
                );
                if response.secondary_clicked() {
                    if let Some(pos) = response.interact_pointer_pos() {
                        viewer.menu = Some(pos);
                    }
                }
                if (!viewer.editing || viewer.space_down) && response.dragged() {
                    viewer.pan += response.drag_delta();
                }
                if !viewer.editing && response.double_clicked() {
                    viewer.zoom = 1.0;
                    viewer.pan = egui::Vec2::ZERO;
                }
                let (scroll_y, zoom_delta) = ui.input(|input| {
                    (input.smooth_scroll_delta.y, input.zoom_delta())
                });
                let zoom_factor = if (zoom_delta - 1.0).abs() > 0.001 {
                    zoom_delta
                } else if scroll_y != 0.0 {
                    1.0 + scroll_y * 0.0015
                } else {
                    1.0
                };
                if (zoom_factor - 1.0).abs() > 0.0001 {
                    viewer.zoom = (viewer.zoom * zoom_factor).clamp(0.2, 16.0);
                }
                if !viewer.editing || viewer.space_down {
                    ui.ctx().set_cursor_icon(if response.dragged() {
                        egui::CursorIcon::Grabbing
                    } else {
                        egui::CursorIcon::Grab
                    });
                }
                let mut content_area = screen.shrink(32.0);
                if viewer.editing {
                    let reserve = dock_h + VIEWER_DOCK_BOTTOM + 18.0;
                    content_area.max.y = (content_area.max.y - reserve)
                        .max(content_area.min.y + 96.0);
                }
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
                // 点击图片以外的空白区域关闭查看器（标注编辑中或菜单打开时不触发）
                if !viewer.editing
                    && viewer.menu.is_none()
                    && response.clicked()
                    && !response.double_clicked()
                {
                    if let Some(pos) = response.interact_pointer_pos() {
                        let top = screen.min.y + 14.0;
                        let edit_rect = Rect::from_min_size(
                            pos2(screen.min.x + 16.0, top),
                            egui::vec2(36.0, 36.0),
                        );
                        let close_rect = Rect::from_min_size(
                            pos2(screen.max.x - 16.0 - 36.0, top),
                            egui::vec2(36.0, 36.0),
                        );
                        let on_image = image_rect.is_some_and(|rect| rect.contains(pos));
                        if !on_image && !edit_rect.contains(pos) && !close_rect.contains(pos) {
                            close = true;
                        }
                    }
                }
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
                if viewer.editing && !viewer.space_down {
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
                        let y_scale = rect.height() / rect.width().max(1.0);
                        match viewer.tool {
                            Tool::Text => {
                                if area.clicked() {
                                    if let Some(pos) = area.interact_pointer_pos() {
                                        viewer.commit_text_draft();
                                        viewer.start_text_draft(normalize(pos));
                                    }
                                }
                            }
                            Tool::Eraser => {
                                if area.drag_started() {
                                    if let Some(pos) = area.interact_pointer_pos() {
                                        viewer.start_eraser(normalize(pos));
                                    }
                                }
                                if area.dragged() {
                                    if let Some(pos) = area.interact_pointer_pos() {
                                        viewer.extend_eraser(normalize(pos), y_scale);
                                    }
                                }
                                if area.drag_stopped() {
                                    viewer.finish_eraser();
                                }
                                if area.clicked() {
                                    if let Some(pos) = area.interact_pointer_pos() {
                                        viewer.start_eraser(normalize(pos));
                                        viewer.finish_eraser();
                                    }
                                }
                            }
                            _ => {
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
                        if viewer.tool == Tool::Eraser && !viewer.space_down {
                            if let Some(pointer) = ui.input(|input| input.pointer.latest_pos()) {
                                if rect.contains(pointer) {
                                    let radius = viewer.eraser_radius() * rect.width();
                                    painter.circle_filled(
                                        pointer,
                                        radius,
                                        Color32::from_white_alpha(30),
                                    );
                                    painter.circle_stroke(
                                        pointer,
                                        radius,
                                        Stroke::new(1.5, Color32::from_white_alpha(220)),
                                    );
                                }
                            }
                        }
                    }
                }
                if viewer.editing {
                    let text_color = viewer.color;
                    let text_size = viewer.text_size();
                    let mut text_commit = false;
                    if let (Some(rect), Some(draft)) = (image_rect, viewer.text_draft.as_mut())
                    {
                        let font_size = (text_size * rect.width()).max(12.0);
                        let origin = pos2(
                            rect.min.x + draft.pos.x * rect.width(),
                            rect.min.y + draft.pos.y * rect.height(),
                        );
                        let width = 240.0_f32
                            .min((screen.max.x - 24.0 - origin.x).max(140.0));
                        let x = origin
                            .x
                            .min(screen.max.x - 16.0 - width)
                            .max(screen.min.x + 16.0);
                        let input_rect = Rect::from_min_size(
                            pos2(x, origin.y),
                            vec2(width, (font_size * 1.35 + 12.0).max(30.0)),
                        );
                        painter.rect_filled(
                            input_rect,
                            CornerRadius::same(6),
                            Color32::from_rgba_unmultiplied(255, 255, 255, 240),
                        );
                        painter.rect_stroke(
                            input_rect,
                            CornerRadius::same(6),
                            Stroke::new(1.5, ui::accent()),
                            StrokeKind::Inside,
                        );
                        let response = ui.put(
                            input_rect.shrink2(vec2(4.0, 2.0)),
                            TextEdit::singleline(&mut draft.value)
                                .id(Id::unique(("viewer-text-input", self.instance_id)))
                                .frame(egui::Frame::NONE)
                                .margin(egui::Margin::symmetric(8, 4))
                                .font(FontId::proportional(font_size))
                                .text_color(text_color)
                                .hint_text(
                                    RichText::new("输入文字")
                                        .size((font_size * 0.85).max(11.0))
                                        .color(Color32::from_gray(150)),
                                ),
                        );
                        if draft.focus_pending {
                            response.request_focus();
                            draft.focus_pending = false;
                        }
                        let enter =
                            response.has_focus() && ui.input(|input| input.key_pressed(Key::Enter));
                        if response.lost_focus() || enter {
                            text_commit = true;
                        }
                    }
                    if text_commit {
                        viewer.commit_text_draft();
                    }
                }
                let top = screen.min.y + 14.0;
                let edit_icon = if viewer.editing { Icon::Check } else { Icon::Pencil };
                let edit_style = if viewer.editing {
                    ui::CircleStyle::Blue
                } else {
                    ui::CircleStyle::Glass
                };
                let edit_rect = Rect::from_min_size(pos2(screen.min.x + 16.0, top), egui::vec2(36.0, 36.0));
                if ui::circle_button(
                    ui,
                    Id::unique(("viewer-edit", self.instance_id)),
                    edit_rect,
                    edit_icon,
                    edit_style,
                    true,
                )
                .clicked()
                {
                    if viewer.editing {
                        viewer.commit_text_draft();
                        viewer.finish_eraser();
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
                let close_rect = Rect::from_min_size(
                    pos2(screen.max.x - 16.0 - 36.0, top),
                    egui::vec2(36.0, 36.0),
                );
                if ui::circle_button(
                    ui,
                    Id::unique(("viewer-close", self.instance_id)),
                    close_rect,
                    Icon::Close,
                    ui::CircleStyle::Red,
                    true,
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
                    let dock_w = dock_max_w.min(screen.width() - 16.0);
                    let dock_rect = Rect::from_min_size(
                        pos2(
                            screen.center().x - dock_w / 2.0,
                            screen.max.y - VIEWER_DOCK_BOTTOM - dock_h,
                        ),
                        vec2(dock_w, dock_h),
                    );
                    draw_viewer_dock(
                        ui,
                        &painter,
                        self.instance_id,
                        &mut viewer,
                        dock_rect,
                        dock_single_row,
                    );
                }
            });
        if let Some(menu_pos) = viewer.menu.take() {
            let rows = [ui::MenuRow::Item(ui::MenuEntry {
                label: "复制图片".to_string(),
                hint: Some(crate::hotkeys::ctrl_label("C")),
                icon: None,
                destructive: false,
                enabled: true,
            })];
            match ui::popup_menu(
                &ctx,
                Id::unique(("viewer-menu", self.instance_id)),
                menu_pos,
                &rows,
                180.0,
            ) {
                ui::MenuOutcome::Chosen(0) => copy_image_now = true,
                ui::MenuOutcome::Open => viewer.menu = Some(menu_pos),
                ui::MenuOutcome::Reopen(pos) => viewer.menu = Some(pos),
                ui::MenuOutcome::Dismissed => {}
                _ => {}
            }
        }
        if copy_image_now && !close {
            let src = viewer.sources[viewer.index].0.clone();
            match crate::clipboard::copy_image(&src) {
                Ok(()) => self.message = Some("已复制图片".to_string()),
                Err(error) => self.message = Some(format!("复制图片失败：{error}")),
            }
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
        pad: f32,
        ink: Color32,
        matches: &[FindMatch],
    ) {
        let cells: Vec<Cell> = self
            .doc
            .paragraph_cells(index)
            .unwrap_or(&[])
            .to_vec();
        let extra_ranges = self.extra_ranges.clone();
        let selected_media = self.selected_media.clone();
        let extra_at = |offset: usize| -> bool {
            extra_ranges.iter().any(|(from, to)| {
                range_contains(from, to, &Position::new(index, offset))
            })
        };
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
        let preedit_target = self
            .ime
            .as_ref()
            .filter(|ime| !ime.text.is_empty() && self.editor.has_focus(ui.ctx()))
            .and_then(|ime| {
                let selection = self.editor.selection()?;
                let anchor = (selection.anchor.paragraph, selection.anchor.offset);
                let focus = (selection.focus.paragraph, selection.focus.offset);
                let start = if anchor <= focus { anchor } else { focus };
                let len = ime.text.chars().count();
                let cursor = ime.cursor.min(len);
                let active = ime.active.map(|(start, end)| {
                    let start = start.min(len);
                    (start, end.min(len).max(start))
                });
                Some((start.0, start.1, cursor, active))
            });
        let preedit_text = self
            .ime
            .as_ref()
            .filter(|ime| !ime.text.is_empty())
            .map(|ime| ime.text.clone())
            .unwrap_or_default();
        // Media atoms cannot be split by egui's line breaker, so re-lay out with a
        // forced break before any atom that would straddle two rows.
        let mut forced_breaks: BTreeSet<usize> = BTreeSet::new();
        let (galley, map, media_cells) = loop {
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
            if let Some((paragraph, offset, _, active)) = preedit_target {
                if paragraph == index && offset == i {
                    let marks = match &cells[i] {
                        Cell::Text(_, marks, _) => *marks,
                        _ => Marks::default(),
                    };
                    let format = text_format(marks, ink, text_size, line_height);
                    push_preedit_atoms(&mut job, &preedit_text, active, format);
                }
            }
            match &cells[i] {
                Cell::Media(media, _) => {
                    media_cells.push((i, media.clone()));
                    let atom_font = 16.0 * scale;
                    let (desired_w, height) = match media {
                        Media::Image { .. } => {
                            ((IMAGE_BOX_W + 8.0) * scale, (IMAGE_BOX_H + 8.0) * scale)
                        }
                        Media::File { name, .. } => {
                            let text_w = ui::text_width(
                                ui,
                                name,
                                FontId::new(FILE_FONT * scale, FontFamily::Proportional),
                            );
                            let chip_w = (30.0 + 6.0) * scale + text_w.min(280.0 * scale);
                            (chip_w + 6.0 * scale, (FILE_CHIP_H + 4.0) * scale)
                        }
                    };
                    let count = atom_units(ui, desired_w, atom_font, width);
                    let prefix = if forced_breaks.contains(&i) { "\n" } else { "" };
                    job.atom(
                        &format!("{prefix}{}", "M".repeat(count)),
                        1,
                        atom_format(atom_font, height),
                    );
                    i += 1;
                }
                Cell::Text(_, marks, _) => {
                    let marks = *marks;
                    let highlight = highlight_at(i);
                    let extra = extra_at(i);
                    let mut run = String::new();
                    while i < cells.len() {
                        if let Some((paragraph, offset, _, _)) = preedit_target {
                            if paragraph == index && offset == i && !run.is_empty() {
                                break;
                            }
                        }
                        match &cells[i] {
                            Cell::Text(c, m, _)
                                if *m == marks
                                    && highlight_at(i) == highlight
                                    && extra_at(i) == extra =>
                            {
                                run.push(*c);
                                i += 1;
                            }
                            _ => break,
                        }
                    }
                    let mut format = text_format(marks, ink, text_size, line_height);
                    match highlight {
                        1 => format.background = ui::find_match(),
                        2 => format.background = ui::find_active(),
                        _ if extra => format.background = ui::alpha(ui::accent(), 56),
                        _ => {}
                    }
                    job.text(&run, format);
                }
            }
        }
        if let Some((paragraph, offset, _, active)) = preedit_target {
            if paragraph == index && offset == i {
                let format = text_format(Marks::default(), ink, text_size, line_height);
                push_preedit_atoms(&mut job, &preedit_text, active, format);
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
        let mut split = false;
        for &(offset, _) in &media_cells {
            if forced_breaks.contains(&offset) {
                continue;
            }
            let start = map.to_galley(offset);
            let end = map.to_galley(offset + 1);
            if galley_atom_rows(&galley, start, end) > 1 {
                forced_breaks.insert(offset);
                split = true;
            }
        }
        if !split {
            break (galley, map, media_cells);
        }
        };
        let height = galley.size().y.max(line_height);
        // 左右留白也包进段落控件：拖到正文外侧时指针仍算在段落上，选区能到段首/段尾
        // 空段落只在行首（光标所在位置）接管拖拽，其余空白处仍交给框选
        let blank = cells
            .iter()
            .all(|cell| matches!(cell, Cell::Text('\n', ..)));
        let cursor = ui.cursor().min;
        let pointer = ui.input(|input| input.pointer.latest_pos());
        let head = Rect::from_min_max(
            cursor,
            pos2(cursor.x + pad + text_size, cursor.y + height),
        );
        let at_head = blank && pointer.is_some_and(|pos| head.contains(pos));
        // 图片/文件右侧的空白处也交给框选，不进入段落拖选
        let has_media = cells
            .iter()
            .any(|cell| matches!(cell, Cell::Media(..)));
        let after_media = has_media
            && pointer.is_some_and(|pos| {
                pos.x >= cursor.x
                    && pos.y >= cursor.y
                    && pos.y <= cursor.y + height
                    && galley.rows.iter().any(|row| {
                        let row_rect =
                            row.rect().translate(egui::vec2(cursor.x + pad, cursor.y));
                        pos.y >= row_rect.min.y
                            && pos.y <= row_rect.max.y
                            && pos.x > row_rect.max.x
                    })
            });
        let sense = if (blank && !at_head) || after_media {
            Sense::click()
        } else {
            Sense::click_and_drag()
        };
        let (rect, response) = ui.allocate_exact_size(
            egui::vec2(width + 2.0 * pad, height),
            sense,
        );
        let origin = rect.min + egui::vec2(pad, 0.0);
        let last_paragraph = index + 1 >= self.doc.paragraph_count();
        let mark_size = text_size * 0.72;
        let mark_color = ui::alpha(ui::ink2(), 190);
        let injected_newlines: BTreeSet<usize> = forced_breaks
            .iter()
            .map(|&offset| map.to_galley(offset))
            .collect();
        let mut row_chars = 0usize;
        for (row_index, row) in galley.rows.iter().enumerate() {
            let is_last_row = row_index + 1 == galley.rows.len();
            let newline_at = row_chars + row.glyphs.len();
            row_chars = newline_at + usize::from(row.ends_with_newline);
            if injected_newlines.contains(&newline_at)
                || (!row.ends_with_newline && !(is_last_row && !last_paragraph))
            {
                continue;
            }
            let (end_x, baseline) = match row.glyphs.last() {
                Some(glyph) => (
                    row.pos.x + glyph.pos.x + glyph.advance_width,
                    row.pos.y + glyph.pos.y,
                ),
                None => (row.pos.x, row.pos.y + row.size.y * 0.8),
            };
            // 直接画折返箭头，不依赖字体里的 U+21B5 字形，粗细和大小在所有主题下一致。
            let stroke = Stroke::new((text_size * 0.095).max(1.5), mark_color);
            let x0 = origin.x + end_x + mark_size * 0.28;
            let top = origin.y + baseline - mark_size * 0.62;
            let w = mark_size * 0.55;
            let h = mark_size * 0.78;
            let join_y = top + h * 0.62;
            let painter = ui.painter();
            painter.line_segment([pos2(x0 + w, top), pos2(x0 + w, join_y)], stroke);
            painter.line_segment([pos2(x0 + w, join_y), pos2(x0, join_y)], stroke);
            painter.line_segment([pos2(x0 + w * 0.34, join_y - h * 0.24), pos2(x0, join_y)], stroke);
            painter.line_segment([pos2(x0 + w * 0.34, join_y + h * 0.24), pos2(x0, join_y)], stroke);
        }
        let preedit_geom = preedit_target.and_then(|(paragraph, offset, cursor, _)| {
            if paragraph != index || preedit_text.is_empty() {
                return None;
            }
            let start = map.to_galley(offset);
            let len = preedit_text.chars().count();
            let caret_index = start + cursor.min(len);
            let start_rect = galley
                .pos_from_cursor(CCursor::new(start))
                .translate(origin.to_vec2());
            let end_rect = galley
                .pos_from_cursor(CCursor::new(caret_index))
                .translate(origin.to_vec2());
            Some((start_rect, end_rect, galley.clone()))
        });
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
        let atoms: Vec<(Rect, usize)> = atom_rects
            .iter()
            .map(|(rect, _, offset)| (*rect, *offset))
            .collect();
        self.layout.push(ParagraphGeom {
            index,
            rect,
            origin,
            galley: galley.clone(),
            map: map.clone(),
            atoms,
        });
        let laid = Laid {
            galley,
            map,
            origin,
        };
        // egui 在任何鼠标按下时都会让非悬停控件让出焦点；右键不经过段落点击逻辑，
        // 需要在绘制前恢复编辑器焦点，否则选区会消失。
        let secondary_pressed =
            ui.input(|input| input.pointer.button_pressed(egui::PointerButton::Secondary));
        if response.secondary_clicked() || (secondary_pressed && response.hovered()) {
            ui.memory_mut(|memory| {
                memory.request_focus(Id::unique(("note-editor", self.instance_id)))
            });
        }
        let selection = self.editor.painted_selection(ui.ctx()).cloned();
        // 空行没有字形，选区宽度为 0；补一小段选中底色，让换行被选中时可见。
        if blank
            && self.editor.has_focus(ui.ctx())
            && selection
                .as_ref()
                .is_some_and(|sel| position_selected(sel, index, 0) || blank_end_selected(sel, index))
        {
            ui.painter().rect_filled(
                Rect::from_min_size(origin, egui::vec2(line_height * 0.5, line_height)),
                CornerRadius::ZERO,
                ui.visuals().selection.bg_fill,
            );
        }
        self.editor.paragraph(ui, &response, &index, laid);
        if let Some((start_rect, end_rect, restore)) = preedit_geom {
            let painter = ui.painter().clone();
            // Hide the editor's caret at the preedit start, then draw it after the
            // composition text, as the IME expects.
            let strip = Rect::from_min_max(
                pos2(start_rect.center().x - 2.0, start_rect.min.y),
                pos2(start_rect.center().x + 2.0, start_rect.max.y),
            );
            painter.rect_filled(strip, CornerRadius::ZERO, ui::canvas());
            painter
                .with_clip_rect(strip)
                .galley(origin, restore, ui.visuals().text_color());
            let to_global = ui
                .ctx()
                .layer_transform_to_global(ui.layer_id())
                .unwrap_or_default();
            ui.output_mut(|output| {
                if let Some(ime) = &mut output.ime {
                    ime.cursor_rect = to_global * end_rect;
                }
            });
            let since = ui.input(|input| input.time) - self.ime_activity;
            paint_text_cursor(ui, &painter, end_rect, since);
        }
        let media_hit_rects: Vec<Rect> = atom_rects.iter().map(|(rect, _, _)| *rect).collect();
        if response.secondary_clicked() && self.popup.is_none() {
            if let Some(pos) = response.interact_pointer_pos() {
                if !media_hit_rects.iter().any(|rect| rect.contains(pos)) {
                    self.popup = Some(PopupState {
                        pos,
                        kind: PopupKind::EditorMenu,
                        opened: ui.input(|input| input.time),
                    });
                }
            }
        }
        for (atom_rect, media, offset) in atom_rects {
            let selected = selected_media.contains(&(index, offset))
                || selection
                    .as_ref()
                    .is_some_and(|sel| position_selected(sel, index, offset))
                || extra_at(offset);
            self.paint_media(ui, atom_rect, &media, selected);
            let media_response = ui
                .interact(
                    atom_rect,
                    ui.scope_id().with(("media", index, offset)),
                    Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if media_response.clicked() {
                let mods = ui.input(|input| input.modifiers);
                let ctrl = mods.ctrl || mods.command;
                let shift = mods.shift;
                match &media {
                    Media::Image { src, .. } => {
                        if ctrl || shift {
                            self.click_image_selection((index, offset), ctrl, shift);
                        } else {
                            self.clear_multi_selection();
                            self.editor
                                .select(Selection::caret(Position::new(index, offset)));
                            self.open_viewer_for(src, index, offset);
                        }
                    }
                    Media::File { file, .. } => {
                        if self.pending.contains_key(file) {
                            self.message = Some("附件还在保存，请稍候".to_string());
                        } else {
                            self.clear_multi_selection();
                            self.open_media_file(&media);
                        }
                    }
                }
            }
            if media_response.secondary_clicked() && self.popup.is_none() {
                ui.memory_mut(|memory| {
                    memory.request_focus(Id::unique(("note-editor", self.instance_id)))
                });
                if matches!(media, Media::Image { .. })
                    && !self.selected_media.contains(&(index, offset))
                {
                    self.click_image_selection((index, offset), false, false);
                }
                if let Some(pos) = media_response.interact_pointer_pos() {
                    let kind = match &media {
                        Media::File { .. } => PopupKind::FileMenu(media.clone()),
                        Media::Image { .. } => PopupKind::EditorMenu,
                    };
                    self.popup = Some(PopupState {
                        pos,
                        kind,
                        opened: ui.input(|input| input.time),
                    });
                }
            }
        }
    }

    fn paint_media(&mut self, ui: &Ui, rect: Rect, media: &Media, selected: bool) {
        if rect.width() <= 1.0 || rect.height() <= 1.0 {
            return;
        }
        let ctx = ui.ctx().clone();
        let painter = ui.painter();
        let scale = if self.collapsed {
            self.zoom * 0.7
        } else {
            self.zoom
        };
        match media {
            Media::Image { src, alt } => {
                let box_rect = rect.shrink2(egui::vec2(4.0 * scale, 4.0 * scale));
                let background = ui::card();
                painter.rect_filled(box_rect, CornerRadius::same(6), background);
                painter.rect_stroke(
                    box_rect,
                    CornerRadius::same(6),
                    Stroke::new(1.0, ui::alpha(ui::ink(), 18)),
                    StrokeKind::Inside,
                );
                if let Some(texture) = self.image_texture(&ctx, src) {
                    let [tw, th] = texture.size();
                    if tw > 0 && th > 0 {
                        let fit = (box_rect.width() / tw as f32).min(box_rect.height() / th as f32);
                        let size = egui::vec2(tw as f32 * fit, th as f32 * fit);
                        let image_rect = Rect::from_center_size(box_rect.center(), size);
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
                        box_rect.center(),
                        Align2::CENTER_CENTER,
                        label,
                        FontId::proportional(14.0),
                        ui::ink3(),
                    );
                }
                if selected {
                    painter.rect_stroke(
                        box_rect.expand(5.0 * scale),
                        CornerRadius::same(10),
                        Stroke::new(3.0 * scale, ui::alpha(ui::accent(), 33)),
                        StrokeKind::Middle,
                    );
                    painter.rect_stroke(
                        box_rect,
                        CornerRadius::same(6),
                        Stroke::new(2.0, ui::accent()),
                        StrokeKind::Outside,
                    );
                    painter.rect_filled(
                        box_rect,
                        CornerRadius::same(6),
                        ui::alpha(ui::accent(), 30),
                    );
                }
            }
            Media::File { file, name, .. } => {
                let progress = self.pending.get(file).copied();
                let chip = Rect::from_min_size(
                    pos2(rect.min.x + 3.0 * scale, rect.center().y - FILE_CHIP_H * scale / 2.0),
                    egui::vec2(
                        (rect.width() - 6.0 * scale).max(10.0),
                        FILE_CHIP_H * scale,
                    ),
                );
                painter.rect_filled(chip, CornerRadius::same(6), ui::card());
                if let Some(ratio) = progress {
                    let fill = (chip.width() * ratio.clamp(0.0, 1.0)).max(0.0);
                    if fill > 0.0 {
                        painter
                            .with_clip_rect(Rect::from_min_size(chip.min, egui::vec2(fill, chip.height())))
                            .rect_filled(
                                chip,
                                CornerRadius::same(6),
                                ui::alpha(ui::accent(), 41),
                            );
                    }
                }
                painter.rect_stroke(
                    chip,
                    CornerRadius::same(6),
                    Stroke::new(1.0, ui::alpha(ui::ink(), 18)),
                    StrokeKind::Inside,
                );
                let icon_center = pos2(chip.min.x + 17.0 * scale, chip.center().y);
                ui::paint_icon(
                    painter,
                    icon_center,
                    15.0 * scale,
                    if progress.is_some() { Icon::Clock } else { Icon::File },
                    ui::alpha(ui::ink(), 140),
                    1.8,
                );
                let text_x = chip.min.x + 30.0 * scale;
                let percent = progress.map(|ratio| format!("{}%", (ratio.clamp(0.0, 1.0) * 100.0).round() as i32));
                let percent_w = percent
                    .as_ref()
                    .map(|label| {
                        ui::text_width(ui, label, FontId::proportional(12.0 * scale)) + 6.0 * scale
                    })
                    .unwrap_or(0.0);
                let max_width = (chip.max.x - 9.0 * scale - percent_w - text_x).max(8.0);
                let galley = fit_text(
                    painter,
                    name,
                    max_width,
                    FontId::new(FILE_FONT * scale, FontFamily::Proportional),
                    ui::ink(),
                );
                let y = chip.center().y - galley.size().y / 2.0;
                painter.galley(pos2(text_x, y), galley, ui::ink());
                if let Some(label) = percent {
                    painter.text(
                        pos2(chip.max.x - 8.0 * scale, chip.center().y),
                        Align2::RIGHT_CENTER,
                        label,
                        FontId::proportional(12.0 * scale),
                        ui::accent(),
                    );
                }
                if selected {
                    painter.rect_stroke(
                        chip.expand(3.5),
                        CornerRadius::same(9),
                        Stroke::new(3.0, ui::alpha(ui::accent(), 33)),
                        StrokeKind::Middle,
                    );
                    painter.rect_stroke(
                        chip,
                        CornerRadius::same(6),
                        Stroke::new(2.0, ui::accent()),
                        StrokeKind::Outside,
                    );
                }
            }
        }
    }

    fn selection_has_pending(
        &self,
        ranges: &[(Position<usize>, Position<usize>)],
        media: &BTreeSet<(usize, usize)>,
    ) -> bool {
        if self.pending.is_empty() {
            return false;
        }
        self.doc
            .multi_content(ranges, media)
            .is_some_and(|(html, _)| html.contains("data-file=\"pending/"))
    }

    fn copy_selection_now(&mut self, _ui: &Ui, register_delete: bool) -> bool {
        let ranges = self.selection_ranges();
        let media = self.selected_media.clone();
        if ranges.is_empty() && media.is_empty() {
            return false;
        }
        let Some((html, text)) = self.doc.multi_content(&ranges, &media) else {
            return false;
        };
        if html.contains("data-file=\"pending/") {
            let error = "附件保存中，请稍后再复制";
            self.message = Some(error.to_string());
            crate::hud::status(error);
            return false;
        }
        match crate::clipboard::write_selection(&text, &html) {
            Ok(true) => {
                if register_delete {
                    self.register_pending_delete();
                }
                self.message = Some("已复制".to_string());
                true
            }
            Ok(false) => {
                let error = "有附件不可用，未完整复制";
                self.message = Some(error.to_string());
                crate::hud::status(error);
                false
            }
            Err(error) => {
                self.message = Some(format!("复制失败：{error}"));
                crate::hud::status(&format!("复制失败：{error}"));
                false
            }
        }
    }

    fn cut_selection_now(&mut self, ui: &Ui) {
        let ranges = self.selection_ranges();
        let media = self.selected_media.clone();
        if ranges.is_empty() && media.is_empty() {
            return;
        }
        if self.selection_has_pending(&ranges, &media) {
            let error = "附件保存中，剪切已取消";
            self.message = Some(error.to_string());
            crate::hud::status(error);
            return;
        }
        if !self.copy_selection_now(ui, false) {
            self.message = Some("图片或附件没有完整写进剪贴板，内容已保留".to_string());
            return;
        }
        if let Some(pos) = self.doc.delete_multi(&ranges, &media) {
            self.clear_multi_selection();
            self.editor.document_replaced();
            self.editor
                .select(Selection::caret(self.doc.clamp(&pos)));
            self.changed = true;
            self.message = Some("已剪切".to_string());
        }
    }

    fn select_all(&mut self) {
        self.clear_multi_selection();
        self.editor.select(Selection {
            anchor: self.doc.caret_at_start().anchor,
            focus: self.doc.end_position(),
        });
        self.select_all_keep_scroll = true;
    }

    fn paste_history_entry(&mut self, entry: &crate::history::HistoryEntry) {
        let selection = self
            .editor
            .selection()
            .cloned()
            .unwrap_or_else(|| self.doc.caret_at_start());
        if let Some(position) = self.doc.insert_html(&selection, &entry.html) {
            self.clear_multi_selection();
            self.editor.document_replaced();
            self.editor.select(Selection::caret(position));
            self.changed = true;
        }
    }

    fn run_action(&mut self, ui: &Ui, action: Action) {
        self.popup = None;
        match action {
            Action::NewWindow => {
                self.new_window_request = true;
            }
            Action::OpenOverview => {
                self.open_overview_request = true;
            }
            Action::OpenShortcuts => {
                self.settings_hotkeys = crate::hotkeys::load();
                crate::shortcuts::reload();
                self.recording_hotkey = None;
                self.shortcuts_error = None;
                self.shortcuts_open = true;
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
                self.settings_attachment_reference = settings::reference_attachments();
                self.settings_cache_dir = settings::cache_dir()
                    .map(|dir| dir.to_string_lossy().into_owned())
                    .unwrap_or_default();
                self.settings_cache_status = None;
                self.settings_delete_on_paste = settings::delete_on_paste();
                self.settings_collapse_on_top = settings::collapse_on_top();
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
                self.request_save(SaveWait::Save);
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
        let Some(target) = self.recording_hotkey else {
            return;
        };
        let mut chosen = None;
        let mut cancel = false;
        // 录制中直接消费按键事件：Esc 只取消录制，不会关掉整个快捷键弹窗
        ui.input_mut(|input| {
            let win = win_pressed();
            input.events.retain(|event| {
                if chosen.is_some() || cancel {
                    return true;
                }
                let Event::Key {
                    key,
                    physical_key,
                    modifiers,
                    pressed: true,
                    ..
                } = event
                else {
                    return true;
                };
                if *key == Key::Escape {
                    cancel = true;
                    return false;
                }
                if let Some(combo) = combo_name(*key, *physical_key, *modifiers, win) {
                    chosen = Some(combo);
                }
                false
            });
        });
        if cancel || chosen.is_some() {
            self.recording_hotkey = None;
            crate::hotkeys::set_paused(false);
        }
        let Some(combo) = chosen else {
            return;
        };
        if matches!(target, HotkeyTarget::App(_))
            && combo
                .split('+')
                .any(|part| part.eq_ignore_ascii_case("Win"))
        {
            self.shortcuts_error = Some("便笺快捷键不支持 Win 键".to_string());
            return;
        }
        let globals = [
            self.settings_hotkeys.paste.clone(),
            self.settings_hotkeys.open.clone(),
            self.settings_hotkeys.show.clone(),
            self.settings_hotkeys.undo_auto.clone(),
        ];
        let apps = crate::shortcuts::combos();
        let duplicate = match target {
            HotkeyTarget::Global(index) => {
                globals
                    .iter()
                    .enumerate()
                    .any(|(i, other)| i != index && other.eq_ignore_ascii_case(&combo))
                    || apps.iter().any(|(_, other)| other.eq_ignore_ascii_case(&combo))
            }
            HotkeyTarget::App(index) => {
                let action = crate::shortcuts::ShortcutAction::ALL[index];
                globals.iter().any(|other| other.eq_ignore_ascii_case(&combo))
                    || apps
                        .iter()
                        .any(|(other_action, other)| *other_action != action && other.eq_ignore_ascii_case(&combo))
            }
        };
        if duplicate {
            self.shortcuts_error = Some("快捷键不能和已有的重复".to_string());
            return;
        }
        match target {
            HotkeyTarget::Global(index) => {
                let key = match index {
                    0 => "desknote.hotkey.paste",
                    1 => "desknote.hotkey.open",
                    2 => "desknote.hotkey.show",
                    _ => "desknote.hotkey.undoAuto",
                };
                match index {
                    0 => self.settings_hotkeys.paste = combo.clone(),
                    1 => self.settings_hotkeys.open = combo.clone(),
                    2 => self.settings_hotkeys.show = combo.clone(),
                    _ => self.settings_hotkeys.undo_auto = combo.clone(),
                }
                match settings::set(key, Some(&combo)) {
                    Ok(()) => match crate::hotkeys::apply(self.settings_hotkeys.clone()) {
                        Ok(()) => self.shortcuts_error = None,
                        Err(error) => self.shortcuts_error = Some(error),
                    },
                    Err(error) => self.shortcuts_error = Some(format!("保存失败：{error}")),
                }
            }
            HotkeyTarget::App(index) => {
                let action = crate::shortcuts::ShortcutAction::ALL[index];
                match crate::shortcuts::set(action, &combo) {
                    Ok(()) => self.shortcuts_error = None,
                    Err(error) => self.shortcuts_error = Some(format!("保存失败：{error}")),
                }
            }
        }
    }

    fn show_settings(&mut self, ui: &Ui) {
        if !self.settings_open {
            return;
        }
        let ctx = ui.ctx().clone();
        let screen = ctx.content_rect();
        let width = 580.0_f32.min(screen.width() - 16.0);
        let height = (screen.height() * 2.0 / 3.0).clamp(320.0, screen.height() - 24.0);
        let mut close = false;
        let mut pick_save = false;
        let mut clear_save = false;
        let mut pick_cache = false;
        let mut reset_cache = false;
        let mut open_cache = false;
        let mut cleanup = false;
        let mut update_check = false;
        let mut update_download = false;
        let mut update_install = false;
        let update_state = update::snapshot();
        let mut changed_auto = false;
        let frame = egui::Frame::new()
            .fill(ui::surface())
            .corner_radius(ui::radius(20.0))
            .stroke(Stroke::new(1.0, ui::hair()))
            .inner_margin(egui::Margin::ZERO)
            .shadow(egui::Shadow {
                offset: [0, 20],
                blur: 48,
                spread: 0,
                color: Color32::from_black_alpha(64),
            });
        let response = egui::Modal::new(Id::unique(("settings", self.instance_id)))
            .area(
                egui::Modal::default_area(Id::unique(("settings-area", self.instance_id)))
                    .anchor(Align2::CENTER_BOTTOM, egui::vec2(0.0, -8.0)),
            )
            .backdrop_color(ui::modal_scrim())
            .frame(frame)
            .show(&ctx, |ui| {
                ui.set_width(width);
                ui.set_height(height);
                let painter = ui.painter().clone();
                let (handle_rect, _) =
                    ui.allocate_exact_size(egui::vec2(width, 11.0), Sense::hover());
                painter.rect_filled(
                    Rect::from_center_size(handle_rect.center(), egui::vec2(36.0, 5.0)),
                    CornerRadius::same(3),
                    ui::handle(),
                );
                let (header_rect, _) =
                    ui.allocate_exact_size(egui::vec2(width, 42.0), Sense::hover());
                painter.text(
                    header_rect.center(),
                    Align2::CENTER_CENTER,
                    "设置",
                    FontId::new(17.0, FontFamily::Name("bold".into())),
                    ui::ink(),
                );
                let close_rect = Rect::from_min_size(
                    pos2(header_rect.max.x - 10.0 - 32.0, header_rect.center().y - 16.0),
                    egui::vec2(32.0, 32.0),
                );
                if ui::circle_button(
                    ui,
                    Id::unique(("settings-close", self.instance_id)),
                    close_rect,
                    Icon::Close,
                    ui::CircleStyle::Glass,
                    true,
                )
                .clicked()
                {
                    close = true;
                }
                let body_h = (height - 57.0).max(120.0);
                ScrollArea::vertical()
                    .max_height(body_h)
                    .auto_shrink([false, false])
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            ui.add_space(22.0);
                            ui.vertical(|ui| {
                                let content_w = width - 44.0;
                                ui.set_width(content_w);

                                ui.add_space(6.0);
                                settings_title(ui, content_w, "外观");
                                let row = settings_row(ui, content_w, 46.0, true, "主题", None);
                                let seg_rect = Rect::from_min_size(
                                    pos2(row.max.x - 204.0, row.center().y - 16.0),
                                    egui::vec2(204.0, 32.0),
                                );
                                let selected = match crate::theme::mode() {
                                    crate::theme::Mode::System => 0,
                                    crate::theme::Mode::Light => 1,
                                    crate::theme::Mode::Dark => 2,
                                };
                                if let Some(choice) = ui::segmented(
                                    ui,
                                    Id::unique(("set-theme-mode", self.instance_id)),
                                    seg_rect,
                                    &["跟随系统", "浅色", "深色"],
                                    selected,
                                ) {
                                    let (mode, value) = match choice {
                                        0 => (crate::theme::Mode::System, "system"),
                                        1 => (crate::theme::Mode::Light, "light"),
                                        _ => (crate::theme::Mode::Dark, "dark"),
                                    };
                                    crate::theme::set_mode(&ctx, mode);
                                    if let Err(error) = settings::set("desknote.theme", Some(value)) {
                                        self.settings_error = Some(format!("保存失败：{error}"));
                                    }
                                }

                                ui.add_space(22.0);
                                settings_title(ui, content_w, "窗口");
                                let row = settings_row(ui, content_w, 46.0, true, "后台运行", None);
                                let sw = Rect::from_min_size(
                                    pos2(row.max.x - 36.0, row.center().y - 10.0),
                                    egui::vec2(36.0, 20.0),
                                );
                                let mut checked = self.settings_close_background;
                                if ui::switch(
                                    ui,
                                    Id::unique(("set-close-bg", self.instance_id)),
                                    sw,
                                    &mut checked,
                                )
                                .clicked()
                                {
                                    self.settings_close_background = checked;
                                    let value = if checked { "background" } else { "quit" };
                                    if let Err(error) = settings::set("desknote.closeBehavior", Some(value)) {
                                        self.settings_error = Some(format!("保存失败：{error}"));
                                    }
                                }
                                let row = settings_row(ui, content_w, 46.0, false, "开机自启", None);
                                let sw = Rect::from_min_size(
                                    pos2(row.max.x - 36.0, row.center().y - 10.0),
                                    egui::vec2(36.0, 20.0),
                                );
                                let before = self.settings_autostart;
                                let mut checked = self.settings_autostart;
                                if ui::switch(
                                    ui,
                                    Id::unique(("set-autostart", self.instance_id)),
                                    sw,
                                    &mut checked,
                                )
                                .clicked()
                                {
                                    self.settings_autostart = checked;
                                    match settings::set_autostart(checked) {
                                        Ok(()) => self.settings_error = None,
                                        Err(error) => {
                                            self.settings_autostart = before;
                                            self.settings_error = Some(format!("设置开机自启失败：{error}"));
                                        }
                                    }
                                }
                                let row = settings_row(ui, content_w, 46.0, false, "收纳后置顶", None);
                                let sw = Rect::from_min_size(
                                    pos2(row.max.x - 36.0, row.center().y - 10.0),
                                    egui::vec2(36.0, 20.0),
                                );
                                let mut checked = self.settings_collapse_on_top;
                                if ui::switch(
                                    ui,
                                    Id::unique(("set-collapse-top", self.instance_id)),
                                    sw,
                                    &mut checked,
                                )
                                .clicked()
                                {
                                    self.settings_collapse_on_top = checked;
                                    let value = if checked { "on" } else { "off" };
                                    if let Err(error) = settings::set("desknote.collapseOnTop", Some(value)) {
                                        self.settings_error = Some(format!("保存失败：{error}"));
                                    }
                                }

                                ui.add_space(22.0);
                                settings_title(ui, content_w, "自动添加");
                                for (i, (label, field)) in [
                                    ("截图自动添加", 0usize),
                                    ("文字自动添加", 1),
                                    ("文件自动添加", 2),
                                ]
                                .into_iter()
                                .enumerate()
                                {
                                    let row = settings_row(ui, content_w, 46.0, i == 0, label, None);
                                    let sw = Rect::from_min_size(
                                        pos2(row.max.x - 36.0, row.center().y - 10.0),
                                        egui::vec2(36.0, 20.0),
                                    );
                                    let mut checked = match field {
                                        0 => self.settings_auto_image,
                                        1 => self.settings_auto_text,
                                        _ => self.settings_auto_file,
                                    };
                                    if ui::switch(
                                        ui,
                                        Id::unique(("set-auto", self.instance_id, field)),
                                        sw,
                                        &mut checked,
                                    )
                                    .clicked()
                                    {
                                        match field {
                                            0 => self.settings_auto_image = checked,
                                            1 => self.settings_auto_text = checked,
                                            _ => self.settings_auto_file = checked,
                                        }
                                        changed_auto = true;
                                    }
                                }
                                settings_note(ui, content_w, "按 Ctrl+V 粘贴（在便笺里或其他应用都算），或从剪贴板历史里选中这条内容后，对应条目会自动从便笺移除。单独保存模式下，超过 1 GB 的文件不会自动添加。");

                                ui.add_space(22.0);
                                settings_title(ui, content_w, "复制");
                                let row = settings_row(ui, content_w, 46.0, true, "粘贴后删除原文", None);
                                let sw = Rect::from_min_size(
                                    pos2(row.max.x - 36.0, row.center().y - 10.0),
                                    egui::vec2(36.0, 20.0),
                                );
                                let mut checked = self.settings_delete_on_paste;
                                if ui::switch(
                                    ui,
                                    Id::unique(("set-delete-paste", self.instance_id)),
                                    sw,
                                    &mut checked,
                                )
                                .clicked()
                                {
                                    self.settings_delete_on_paste = checked;
                                    let value = if checked { "on" } else { "off" };
                                    if let Err(error) = settings::set("desknote.deleteOnPaste", Some(value)) {
                                        self.settings_error = Some(format!("保存失败：{error}"));
                                    }
                                }
                                settings_note(ui, content_w, "在便笺里复制内容，到其他应用粘贴后，便笺里的原内容会自动删除。");

                                ui.add_space(22.0);
                                settings_title(ui, content_w, "文件");
                                let row = settings_row(
                                    ui,
                                    content_w,
                                    46.0,
                                    true,
                                    "保存位置",
                                    if self.settings_save_dir.is_empty() {
                                        Some("每次保存时询问")
                                    } else {
                                        None
                                    },
                                );
                                let mut bx = row.max.x;
                                let choose_w = 64.0;
                                let choose_rect = Rect::from_min_size(
                                    pos2(bx - choose_w, row.center().y - 16.0),
                                    egui::vec2(choose_w, 32.0),
                                );
                                if ui::pill_button(
                                    ui,
                                    Id::unique(("set-save-choose", self.instance_id)),
                                    choose_rect,
                                    "选择…",
                                    PillStyle::Glass,
                                    true,
                                )
                                .clicked()
                                {
                                    pick_save = true;
                                }
                                bx -= choose_w + 8.0;
                                if !self.settings_save_dir.is_empty() {
                                    let reset_w = 78.0;
                                    let reset_rect = Rect::from_min_size(
                                        pos2(bx - reset_w, row.center().y - 16.0),
                                        egui::vec2(reset_w, 32.0),
                                    );
                                    if ui::pill_button(
                                        ui,
                                        Id::unique(("set-save-reset", self.instance_id)),
                                        reset_rect,
                                        "恢复默认",
                                        PillStyle::Glass,
                                        true,
                                    )
                                    .clicked()
                                    {
                                        clear_save = true;
                                    }
                                }
                                let row = settings_row(ui, content_w, 46.0, false, "附件保存方式", None);
                                let seg_rect = Rect::from_min_size(
                                    pos2(row.max.x - 168.0, row.center().y - 16.0),
                                    egui::vec2(168.0, 32.0),
                                );
                                let selected = usize::from(self.settings_attachment_reference);
                                if let Some(choice) = ui::segmented(
                                    ui,
                                    Id::unique(("set-attachment-mode", self.instance_id)),
                                    seg_rect,
                                    &["单独保存", "引用原文件"],
                                    selected,
                                ) {
                                    self.settings_attachment_reference = choice == 1;
                                    let mode = if choice == 1 { "reference" } else { "copy" };
                                    if let Err(error) = settings::set("desknote.attachmentMode", Some(mode)) {
                                        self.settings_error = Some(format!("保存失败：{error}"));
                                    }
                                }
                                let row = settings_row(
                                    ui,
                                    content_w,
                                    46.0,
                                    false,
                                    "附件缓存位置",
                                    (!self.settings_cache_dir.is_empty()).then_some("缓存在自定义文件夹"),
                                );
                                let mut bx = row.max.x;
                                let choose_rect = Rect::from_min_size(
                                    pos2(bx - choose_w, row.center().y - 16.0),
                                    egui::vec2(choose_w, 32.0),
                                );
                                if ui::pill_button(
                                    ui,
                                    Id::unique(("set-cache-choose", self.instance_id)),
                                    choose_rect,
                                    "选择…",
                                    PillStyle::Glass,
                                    true,
                                )
                                .clicked()
                                {
                                    pick_cache = true;
                                }
                                bx -= choose_w + 8.0;
                                let open_w = 84.0;
                                let open_rect = Rect::from_min_size(
                                    pos2(bx - open_w, row.center().y - 16.0),
                                    egui::vec2(open_w, 32.0),
                                );
                                if ui::pill_button(
                                    ui,
                                    Id::unique(("set-cache-open", self.instance_id)),
                                    open_rect,
                                    "打开文件夹",
                                    PillStyle::Glass,
                                    true,
                                )
                                .clicked()
                                {
                                    open_cache = true;
                                }
                                bx -= open_w + 8.0;
                                if !self.settings_cache_dir.is_empty() {
                                    let reset_w = 78.0;
                                    let reset_rect = Rect::from_min_size(
                                        pos2(bx - reset_w, row.center().y - 16.0),
                                        egui::vec2(reset_w, 32.0),
                                    );
                                    if ui::pill_button(
                                        ui,
                                        Id::unique(("set-cache-reset", self.instance_id)),
                                        reset_rect,
                                        "恢复默认",
                                        PillStyle::Glass,
                                        true,
                                    )
                                    .clicked()
                                    {
                                        reset_cache = true;
                                    }
                                }
                                let row = settings_row(ui, content_w, 46.0, false, "清理附件缓存", None);
                                let clean_rect = Rect::from_min_size(
                                    pos2(row.max.x - 78.0, row.center().y - 16.0),
                                    egui::vec2(78.0, 32.0),
                                );
                                if ui::pill_button(
                                    ui,
                                    Id::unique(("set-cache-clean", self.instance_id)),
                                    clean_rect,
                                    "立即清理",
                                    PillStyle::Glass,
                                    true,
                                )
                                .clicked()
                                {
                                    cleanup = true;
                                }
                                if !self.settings_save_dir.is_empty() {
                                    settings_path(ui, content_w, "保存位置", &self.settings_save_dir);
                                }
                                let cache_path = self.store.cache_dir().to_string_lossy().into_owned();
                                settings_path(ui, content_w, "附件缓存位置", &cache_path);
                                if let Some(status) = &self.settings_cache_status {
                                    settings_note(ui, content_w, status);
                                }
                                if let Some(error) = &self.settings_error {
                                    settings_error(ui, content_w, error);
                                }


                                #[cfg(target_os = "macos")]
                                {
                                    ui.add_space(22.0);
                                    settings_title(ui, content_w, "权限");
                                    let ax = settings::accessibility_trusted();
                                    let row = settings_row(
                                        ui,
                                        content_w,
                                        46.0,
                                        true,
                                        "辅助功能",
                                        (!ax).then_some("用于投递粘贴、剪贴栏定位输入光标"),
                                    );
                                    if !ax {
                                        let rect = Rect::from_min_size(
                                            pos2(row.max.x - 76.0, row.center().y - 16.0),
                                            egui::vec2(76.0, 32.0),
                                        );
                                        if ui::pill_button(
                                            ui,
                                            Id::unique(("set-ax-open", self.instance_id)),
                                            rect,
                                            "去授权",
                                            PillStyle::Glass,
                                            true,
                                        )
                                        .clicked()
                                        {
                                            settings::open_accessibility_settings();
                                        }
                                    }
                                    let im = settings::input_monitoring_trusted();
                                    let row = settings_row(
                                        ui,
                                        content_w,
                                        46.0,
                                        false,
                                        "输入监控",
                                        (!im).then_some("用于检测 Ctrl+V，以启用「用后即移除」"),
                                    );
                                    if !im {
                                        let rect = Rect::from_min_size(
                                            pos2(row.max.x - 76.0, row.center().y - 16.0),
                                            egui::vec2(76.0, 32.0),
                                        );
                                        if ui::pill_button(
                                            ui,
                                            Id::unique(("set-im-open", self.instance_id)),
                                            rect,
                                            "去授权",
                                            PillStyle::Glass,
                                            true,
                                        )
                                        .clicked()
                                        {
                                            settings::request_input_monitoring();
                                            settings::open_input_monitoring_settings();
                                        }
                                    }
                                    settings_note(ui, content_w, "本机自用构建没有开发者签名，重新编译后系统可能把授权当成新应用，需要在系统设置里重新勾选。");
                                }

                                ui.add_space(22.0);
                                settings_title(ui, content_w, "关于");
                                let row = settings_row(ui, content_w, 46.0, true, "版本", None);
                                if update::configured() {
                                    let update_label = match update_state.phase {
                                        update::Phase::Downloading => {
                                            format!("下载中 {}%", update_state.percent)
                                        }
                                        update::Phase::Checking => "检查中…".to_string(),
                                        update::Phase::Available => "下载更新".to_string(),
                                        update::Phase::Ready => "重启以更新".to_string(),
                                        update::Phase::Idle => "检查更新".to_string(),
                                    };
                                    let button_w = (ui::text_width(
                                        ui,
                                        &update_label,
                                        FontId::proportional(14.0),
                                    ) + 30.0)
                                        .max(84.0);
                                    let button_rect = Rect::from_min_size(
                                        pos2(row.max.x - button_w, row.center().y - 16.0),
                                        egui::vec2(button_w, 32.0),
                                    );
                                    let update_enabled = !matches!(
                                        update_state.phase,
                                        update::Phase::Checking | update::Phase::Downloading
                                    );
                                    if ui::pill_button(
                                        ui,
                                        Id::unique(("settings-update", self.instance_id)),
                                        button_rect,
                                        &update_label,
                                        PillStyle::Glass,
                                        update_enabled,
                                    )
                                    .clicked()
                                    {
                                        match update_state.phase {
                                            update::Phase::Available => update_download = true,
                                            update::Phase::Ready => update_install = true,
                                            update::Phase::Idle => update_check = true,
                                            _ => {}
                                        }
                                    }
                                    ui.painter().text(
                                        pos2(button_rect.min.x - 12.0, row.center().y),
                                        Align2::RIGHT_CENTER,
                                        env!("CARGO_PKG_VERSION"),
                                        FontId::proportional(14.0),
                                        ui::ink2(),
                                    );
                                    if let Some(error) = &update_state.error {
                                        settings_error(ui, content_w, error);
                                    } else if let Some(version) = &update_state.version {
                                        let text = if update_state.phase == update::Phase::Ready {
                                            format!("新版本 {version} 已下载，重启后完成更新")
                                        } else {
                                            format!("发现新版本 {version}")
                                        };
                                        settings_note(ui, content_w, &text);
                                    } else if update_state.checked {
                                        settings_note(ui, content_w, "已是最新版本");
                                    }
                                } else {
                                    ui.painter().text(
                                        pos2(row.max.x, row.center().y),
                                        Align2::RIGHT_CENTER,
                                        env!("CARGO_PKG_VERSION"),
                                        FontId::proportional(14.0),
                                        ui::ink2(),
                                    );
                                }
                                ui.add_space(28.0);
                            });
                        });
                    });
            });
        if response.should_close() {
            close = true;
        }
        if changed_auto {
            let keys = [
                ("desknote.autoAddImage", self.settings_auto_image),
                ("desknote.autoAddText", self.settings_auto_text),
                ("desknote.autoAddFile", self.settings_auto_file),
            ];
            for (key, on) in keys {
                if let Err(error) = settings::set(key, Some(if on { "on" } else { "off" })) {
                    self.settings_error = Some(format!("保存失败：{error}"));
                }
            }
            crate::autoadd::reload_settings();
        }
        if pick_save {
            if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                let value = dir.to_string_lossy().into_owned();
                match settings::set("desknote.saveDir", Some(&value)) {
                    Ok(()) => {
                        self.settings_save_dir = value;
                        self.settings_error = None;
                    }
                    Err(error) => self.settings_error = Some(format!("保存失败：{error}")),
                }
            }
        }
        if clear_save {
            match settings::set("desknote.saveDir", None) {
                Ok(()) => {
                    self.settings_save_dir.clear();
                    self.settings_error = None;
                }
                Err(error) => self.settings_error = Some(format!("保存失败：{error}")),
            }
        }
        if pick_cache {
            if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                if crate::attachments::has_active_imports() {
                    self.settings_error = Some("有文件正在导入，稍后再切换缓存目录".to_string());
                } else {
                    let current = self.store.cache_dir().to_path_buf();
                    let target = dir.clone();
                    match crate::attachments::migrate_cache_dir(&current, &target) {
                        Ok(_) => {
                            let value = dir.to_string_lossy().into_owned();
                            match settings::set("desknote.cacheDir", Some(&value)) {
                                Ok(()) => {
                                    self.store = AttachmentStore::load();
                                    self.settings_cache_dir = value;
                                    self.settings_cache_status =
                                        Some("缓存已迁移到新位置".to_string());
                                    self.settings_error = None;
                                }
                                Err(error) => {
                                    self.settings_error = Some(format!("保存失败：{error}"))
                                }
                            }
                        }
                        Err(error) => {
                            self.settings_error = Some(format!("迁移缓存失败：{error}"))
                        }
                    }
                }
            }
        }
        if reset_cache {
            if crate::attachments::has_active_imports() {
                self.settings_error = Some("有文件正在导入，稍后再切换缓存目录".to_string());
            } else {
                let current = self.store.cache_dir().to_path_buf();
                let target = settings::default_cache_dir();
                match crate::attachments::migrate_cache_dir(&current, &target) {
                    Ok(_) => match settings::set("desknote.cacheDir", None) {
                        Ok(()) => {
                            self.store = AttachmentStore::load();
                            self.settings_cache_dir.clear();
                            self.settings_cache_status = Some("已恢复默认缓存位置".to_string());
                            self.settings_error = None;
                        }
                        Err(error) => self.settings_error = Some(format!("保存失败：{error}")),
                    },
                    Err(error) => self.settings_error = Some(format!("迁移缓存失败：{error}")),
                }
            }
        }
        if open_cache {
            let dir = self.store.cache_dir().to_path_buf();
            let result = std::fs::create_dir_all(&dir)
                .map_err(|e| format!("无法创建缓存文件夹：{e}"))
                .and_then(|()| crate::attachments::open_path(&dir));
            match result {
                Ok(()) => self.settings_error = None,
                Err(error) => self.settings_error = Some(error),
            }
        }
        if cleanup {
            let mut keep = crate::attachments::referenced_keys(&self.doc.to_html());
            keep.extend(crate::history::referenced_keys());
            let mut fresh = crate::attachments::AttachmentStore::load();
            match crate::attachments::cleanup_now(&mut fresh, &keep) {
                Ok(0) => self.settings_cache_status = Some("没有可清理的文件".to_string()),
                Ok(count) => {
                    self.settings_cache_status = Some(format!("已清理 {count} 个无引用文件"));
                }
                Err(error) => self.settings_error = Some(error),
            }
        }
        if update_check {
            update::check();
        }
        if update_download {
            update::download();
        }
        if update_install {
            self.install_request = true;
        }
        if close {
            self.stop_hotkey_recording();
            self.settings_open = false;
            self.settings_error = None;
        }
    }

    fn show_shortcuts(&mut self, ui: &Ui) {
        if !self.shortcuts_open {
            return;
        }
        self.capture_hotkey(ui);
        let ctx = ui.ctx().clone();
        let screen = ctx.content_rect();
        let width = 540.0_f32.min(screen.width() - 16.0);
        let height = (screen.height() * 0.78).clamp(300.0, 640.0);
        let mut close = false;
        let mut start_recording: Option<HotkeyTarget> = None;
        let mut clicked_row = false;
        let recording = self.recording_hotkey;
        let global_labels = [
            "粘贴到光标处",
            "打开剪贴栏",
            "打开便笺窗口",
            "撤回自动添加内容",
        ];
        let global_values = [
            self.settings_hotkeys.paste.clone(),
            self.settings_hotkeys.open.clone(),
            self.settings_hotkeys.show.clone(),
            self.settings_hotkeys.undo_auto.clone(),
        ];
        let app_combos = crate::shortcuts::combos();
        let frame = egui::Frame::new()
            .fill(ui::surface())
            .corner_radius(ui::radius(20.0))
            .stroke(Stroke::new(1.0, ui::hair()))
            .inner_margin(egui::Margin::ZERO)
            .shadow(egui::Shadow {
                offset: [0, 20],
                blur: 48,
                spread: 0,
                color: Color32::from_black_alpha(64),
            });
        let response = egui::Modal::new(Id::unique(("shortcuts", self.instance_id)))
            .area(
                egui::Modal::default_area(Id::unique(("shortcuts-area", self.instance_id)))
                    .anchor(Align2::CENTER_BOTTOM, egui::vec2(0.0, -8.0)),
            )
            .backdrop_color(ui::modal_scrim())
            .frame(frame)
            .show(&ctx, |ui| {
                ui.set_width(width);
                ui.set_height(height);
                let painter = ui.painter().clone();
                let (handle_rect, _) =
                    ui.allocate_exact_size(egui::vec2(width, 11.0), Sense::hover());
                painter.rect_filled(
                    Rect::from_center_size(handle_rect.center(), egui::vec2(36.0, 5.0)),
                    CornerRadius::same(3),
                    ui::handle(),
                );
                let (header_rect, _) =
                    ui.allocate_exact_size(egui::vec2(width, 42.0), Sense::hover());
                painter.text(
                    header_rect.center(),
                    Align2::CENTER_CENTER,
                    "快捷键",
                    FontId::new(17.0, FontFamily::Name("bold".into())),
                    ui::ink(),
                );
                let close_rect = Rect::from_min_size(
                    pos2(header_rect.max.x - 10.0 - 32.0, header_rect.center().y - 16.0),
                    egui::vec2(32.0, 32.0),
                );
                if ui::circle_button(
                    ui,
                    Id::unique(("shortcuts-close", self.instance_id)),
                    close_rect,
                    Icon::Close,
                    ui::CircleStyle::Glass,
                    true,
                )
                .clicked()
                {
                    close = true;
                }
                let body_h = (height - 57.0).max(120.0);
                ScrollArea::vertical()
                    .max_height(body_h)
                    .auto_shrink([false, false])
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            ui.add_space(22.0);
                            ui.vertical(|ui| {
                                let content_w = width - 44.0;
                                ui.set_width(content_w);
                                ui.add_space(4.0);
                                settings_title(ui, content_w, "全局快捷键");
                                for (index, label) in global_labels.iter().enumerate() {
                                    let row = settings_row(ui, content_w, 46.0, index == 0, label, None);
                                    let field = Rect::from_min_size(
                                        pos2(row.max.x - 168.0, row.center().y - 15.0),
                                        egui::vec2(168.0, 30.0),
                                    );
                                    let target = HotkeyTarget::Global(index);
                                    let response = ui::hotkey_button(
                                        ui,
                                        Id::unique(("shortcut-global", self.instance_id, index)),
                                        field,
                                        &global_values[index],
                                        recording == Some(target),
                                    );
                                    if response.clicked() {
                                        clicked_row = true;
                                        start_recording = Some(target);
                                    }
                                    if response.hovered() {
                                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                    }
                                }
                                ui.add_space(14.0);
                                settings_title(ui, content_w, "便笺快捷键");
                                for (index, (action, combo)) in app_combos.iter().enumerate() {
                                    let row = settings_row(ui, content_w, 46.0, index == 0, action.label(), None);
                                    let field = Rect::from_min_size(
                                        pos2(row.max.x - 168.0, row.center().y - 15.0),
                                        egui::vec2(168.0, 30.0),
                                    );
                                    let target = HotkeyTarget::App(index);
                                    let response = ui::hotkey_button(
                                        ui,
                                        Id::unique(("shortcut-app", self.instance_id, index)),
                                        field,
                                        combo,
                                        recording == Some(target),
                                    );
                                    if response.clicked() {
                                        clicked_row = true;
                                        start_recording = Some(target);
                                    }
                                    if response.hovered() {
                                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                    }
                                }
                                ui.add_space(8.0);
                                if cfg!(target_os = "macos") {
                                    settings_note(ui, content_w, "点击按键后按下新的组合（至少带 ⌘、⌥、⇧ 或 Ctrl）；Esc 或点击其他区域可取消录制。");
                                } else {
                                    settings_note(ui, content_w, "点击按键后按下新的组合（至少带 Ctrl、Alt、Shift 或 Win）；Esc 或点击其他区域可取消录制。");
                                }
                                if let Some(error) = &self.shortcuts_error {
                                    settings_error(ui, content_w, error);
                                }
                                ui.add_space(24.0);
                            });
                        });
                    });
            });
        // 录制中点击弹窗其他区域（或遮罩外）：只取消录制，不关闭弹窗
        let clicked_elsewhere = ui.input(|input| input.pointer.primary_clicked());
        if self.recording_hotkey.is_some() && !clicked_row && clicked_elsewhere {
            self.stop_hotkey_recording();
            self.shortcuts_error = None;
        } else if response.should_close() {
            if self.recording_hotkey.is_some() {
                self.stop_hotkey_recording();
                self.shortcuts_error = None;
            } else {
                close = true;
            }
        }
        if let Some(target) = start_recording {
            if self.recording_hotkey != Some(target) {
                self.stop_hotkey_recording();
                self.recording_hotkey = Some(target);
                crate::hotkeys::set_paused(true);
            }
        }
        if close {
            self.stop_hotkey_recording();
            self.shortcuts_open = false;
            self.shortcuts_error = None;
        }
    }

    fn finish_close(&mut self, ctx: &egui::Context) {
        crate::prompt::clear(self.instance_id);
        self.dirty = false;
        self.pending.clear();
        self.pending_failed = false;
        self.save_wait = None;
        self.confirm = None;
        if self.hide_on_close() {
            // 关闭到后台即结束当前便签；再次打开和后台自动添加都落到新便笺
            self.new_note();
            self.textures.clear();
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
        } else {
            self.force_close = true;
            self.should_close = true;
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }

    fn show_delete_confirm(&mut self, ui: &Ui) {
        if !self.delete_confirm {
            return;
        }
        let body = if self.path.is_some() {
            "确定删除这个便笺吗？本地文件也会一起删除，且无法恢复。"
        } else {
            "确定删除这个便笺吗？内容无法恢复。"
        };
        let choice = ui::confirm_modal(
            ui.ctx(),
            Id::unique(("delete-note-confirm", self.instance_id)),
            "删除便笺",
            body,
            &[("取消", PillStyle::Glass), ("删除", PillStyle::Destructive)],
            true,
        );
        if let Some(index) = choice {
            self.delete_confirm = false;
            if index == 1 {
                self.delete_note();
            }
        }
    }

    fn show_confirm(&mut self, ui: &Ui) {
        let Some(pending) = self.confirm else {
            crate::prompt::clear(self.instance_id);
            return;
        };
        let ctx = ui.ctx().clone();
        match pending {
            Pending::Open => {
                let choice = ui::confirm_modal(
                    &ctx,
                    Id::unique(("unsaved-confirm", self.instance_id)),
                    "有未保存的修改",
                    "继续操作会丢弃当前便笺的修改。",
                    &[("取消", PillStyle::Glass), ("放弃修改", PillStyle::Destructive)],
                    true,
                );
                if let Some(index) = choice {
                    self.confirm = None;
                    if index == 1 {
                        self.open_note();
                    }
                }
            }
            Pending::Close | Pending::UpdateInstall => {
                let updating = pending == Pending::UpdateInstall;
                let has_pending = self.has_pending();
                let saving_pending = self.save_wait.is_some();
                let closing = matches!(
                    self.save_wait,
                    Some(SaveWait::Close | SaveWait::Quit)
                );
                let title = if closing || saving_pending {
                    "正在保存"
                } else if has_pending {
                    "附件还在保存"
                } else {
                    "内容尚未保存"
                };
                let body = if closing && saving_pending {
                    if updating {
                        "附件保存中，完成后会保存并更新。"
                    } else {
                        "附件保存中，完成后会保存并关闭。"
                    }
                } else if has_pending {
                    if updating {
                        "附件还在保存，确认后会等附件写完再保存并更新。"
                    } else {
                        "附件还在保存，确认后会等附件写完再保存并关闭。"
                    }
                } else if closing {
                    "正在保存…"
                } else if updating {
                    "更新会重启应用，未保存的内容会丢失。要先保存吗？"
                } else {
                    "便笺里还有未保存的内容，要先保存吗？"
                };
                let discard_label = if updating {
                    "不保存并更新"
                } else {
                    "不保存"
                };
                let save_label = if closing {
                    "保存中…"
                } else if has_pending {
                    if updating {
                        "后台保存并更新"
                    } else {
                        "后台保存并关闭"
                    }
                } else if updating {
                    "保存并更新"
                } else {
                    "保存并关闭"
                };
                let buttons = [
                    ("取消", PillStyle::Glass, true),
                    (
                        discard_label,
                        PillStyle::Destructive,
                        !(closing || saving_pending),
                    ),
                    (save_label, PillStyle::Filled, !closing),
                ];
                // 收起的小窗口放不下弹窗，改为独立视口浮在便笺外
                let choice = if self.collapsed {
                    let anchor = ui
                        .ctx()
                        .input(|input| input.viewport().outer_rect.or(input.viewport().inner_rect))
                        .unwrap_or_else(|| ui.ctx().content_rect());
                    crate::prompt::show(self.instance_id, title, body, &buttons, anchor);
                    crate::prompt::take_result(self.instance_id)
                } else {
                    crate::prompt::clear(self.instance_id);
                    ui::confirm_modal_enabled(
                        &ctx,
                        Id::unique(("unsaved-confirm", self.instance_id)),
                        title,
                        body,
                        &buttons,
                        false,
                    )
                };
                if let Some(index) = choice {
                    if index != 2 {
                        crate::prompt::clear(self.instance_id);
                    }
                    match index {
                        0 => {
                            self.confirm = None;
                            self.save_wait = None;
                            self.pending_failed = false;
                            if self.quit_requested {
                                self.quit_outcome = Some(QuitOutcome::Cancel);
                            }
                        }
                        1 => {
                            self.confirm = None;
                            self.save_wait = None;
                            self.pending_failed = false;
                            self.pending.clear();
                            if self.quit_requested {
                                self.force_close = true;
                                self.dirty = false;
                                self.quit_outcome = Some(QuitOutcome::Done);
                            } else {
                                let ctx = ctx.clone();
                                self.finish_close(&ctx);
                            }
                        }
                        2 => {
                            let intent = if self.quit_requested {
                                SaveWait::Quit
                            } else {
                                SaveWait::Close
                            };
                            self.request_save(intent);
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}

impl DesknoteApp {
    fn show_update_dock(&mut self, ui: &Ui) {
        let state = update::snapshot();
        if state.phase != update::Phase::Available
            && matches!(
                self.popup.as_ref().map(|popup| &popup.kind),
                Some(PopupKind::UpdateDock)
            )
        {
            self.popup = None;
        }
        let mut clicked_available = false;
        let mut clicked_restart = false;
        let area = egui::Area::new(Id::unique(("update-dock", self.instance_id)))
            .anchor(Align2::RIGHT_BOTTOM, [-16.0, -14.0])
            .order(egui::Order::Foreground)
            .show(ui.ctx(), |ui| match state.phase {
                update::Phase::Available => {
                    let (rect, _) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::hover());
                    if ui::circle_button(
                        ui,
                        Id::unique(("update-dock-btn", self.instance_id)),
                        rect,
                        Icon::Download,
                        ui::CircleStyle::Yellow,
                        true,
                    )
                    .clicked()
                    {
                        clicked_available = true;
                    }
                    rect
                }
                update::Phase::Downloading => {
                    let label = format!("下载中：{}%", state.percent);
                    let font = FontId::proportional(13.5);
                    let width = (ui::text_width(ui, &label, font.clone()) + 28.0).max(132.0);
                    let (rect, _) = ui.allocate_exact_size(vec2(width, 32.0), Sense::hover());
                    let painter = ui.painter().clone();
                    ui::card_shadow(&painter, rect, 16.0);
                    painter.rect_filled(rect, ui::radius(16.0), Color32::from_rgb(255, 214, 10));
                    let fill = rect.width() * state.percent as f32 / 100.0;
                    if fill > 0.0 {
                        let done = fill >= rect.width();
                        painter.with_clip_rect(rect).rect_filled(
                            Rect::from_min_size(rect.min, vec2(fill, rect.height())),
                            CornerRadius {
                                nw: 16,
                                sw: 16,
                                ne: if done { 16 } else { 0 },
                                se: if done { 16 } else { 0 },
                            },
                            Color32::from_rgb(232, 174, 0),
                        );
                    }
                    painter.text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        label,
                        font,
                        Color32::from_rgb(0x3a, 0x2b, 0x00),
                    );
                    rect
                }
                update::Phase::Ready => {
                    let label = "重启以更新";
                    let font = FontId::proportional(14.0);
                    let width = (ui::text_width(ui, label, font) + 28.0).max(132.0);
                    let (rect, _) = ui.allocate_exact_size(vec2(width, 32.0), Sense::hover());
                    if ui::pill_button(
                        ui,
                        Id::unique(("update-dock-restart", self.instance_id)),
                        rect,
                        label,
                        PillStyle::Yellow,
                        true,
                    )
                    .clicked()
                    {
                        clicked_restart = true;
                    }
                    rect
                }
                _ => Rect::NOTHING,
            });
        if clicked_restart {
            self.install_request = true;
        }
        if clicked_available {
            const MENU_W: f32 = 168.0;
            const MENU_H: f32 = 138.0;
            let button = area.inner;
            self.popup = Some(PopupState {
                pos: pos2(button.max.x - MENU_W, button.min.y - 6.0 - MENU_H),
                kind: PopupKind::UpdateDock,
                opened: ui.input(|input| input.time),
            });
        }
    }

    fn show_topbar(
        &mut self,
        ui: &mut Ui,
        screen: Rect,
        interactive: bool,
        actions: &mut Vec<Action>,
        title_commit: &mut bool,
        title_cancel: &mut bool,
    ) {
        // 图片查看器 / 设置 / 确认弹窗遮住整窗时，原生控件悬浮在 egui 画面之上会漏出来：
        // 此时整条工具栏既不注册原生控件也不画 egui 兜底。弹出菜单时 interactive 仍为 true。
        if crate::native::ENABLED && !interactive {
            return;
        }
        let now = ui.input(|input| input.time);
        let painter = ui.painter().clone();
        let top = screen.min.y + 14.0;
        let h = 36.0;
        let mut x = screen.min.x + 16.0;

        let more_rect = Rect::from_min_size(
            pos2(screen.max.x - 16.0 - h, top),
            egui::vec2(h, h),
        );
        let delete_rect = Rect::from_min_size(
            pos2(more_rect.min.x - 10.0 - h, top),
            egui::vec2(h, h),
        );
        let toolbar_right = delete_rect.min.x - 10.0;

        // 新建窗口
        let new_rect = Rect::from_min_size(pos2(x, top), egui::vec2(h, h));
        if ui::circle_button(
            ui,
            Id::unique(("tb-new", self.instance_id)),
            new_rect,
            Icon::NewWindow,
            ui::CircleStyle::Glass,
            interactive,
        )
        .clicked()
        {
            actions.push(Action::NewWindow);
        }
        x += h + 8.0;

        // 打开 / 保存 / 全部便笺
        let group_rect = Rect::from_min_size(pos2(x, top), egui::vec2(124.0, h));
        ui::paint_group(ui, &painter, group_rect);
        let group_items = [
            (Icon::Folder, Action::Open),
            (Icon::Save, Action::Save),
            (Icon::Grid, Action::OpenOverview),
        ];
        for (index, (icon, action)) in group_items.iter().enumerate() {
            let item_rect = Rect::from_min_size(
                pos2(group_rect.min.x + 4.0 + index as f32 * 40.0, group_rect.center().y - 14.0),
                egui::vec2(36.0, 28.0),
            );
            if ui::toolbar_item(
                ui,
                Id::unique(("tb-item", self.instance_id, index)),
                item_rect,
                *icon,
                interactive,
            )
            .clicked()
            {
                actions.push(*action);
            }
        }
        x += 124.0 + 8.0;

        // Title slot
        let subtitle = self.dirty.then_some("未保存");
        let bold_font = FontId::new(16.0, FontFamily::Name("bold".into()));
        let title_natural = if self.title_editing {
            210.0
        } else {
            ui::text_width(ui, &self.title, bold_font.clone()) + 8.0
        };
        let find_min = if self.find_open { 36.0 + 6.0 + 36.0 } else { 36.0 };
        let max_title = (toolbar_right - x - 8.0 - find_min).max(48.0);
        let title_w = title_natural.min(max_title);
        let slot = Rect::from_min_size(pos2(x, top), egui::vec2(title_w, h));
        if self.title_editing {
            let input_rect = Rect::from_min_size(
                pos2(slot.min.x, slot.center().y - 13.0),
                egui::vec2(title_w.min(220.0), 26.0),
            );
            painter.rect_filled(input_rect, CornerRadius::same(6), ui::alpha(ui::ink(), 15));
            let response = ui.put(
                input_rect,
                TextEdit::singleline(&mut self.title_draft)
                    .id(Id::unique(("title-edit", self.instance_id)))
                    .frame(egui::Frame::NONE)
                    .margin(egui::Margin::symmetric(6, 3))
                    .font(bold_font.clone())
                    .text_color(ui::ink())
                    .desired_width(input_rect.width()),
            );
            if self.title_focus_pending {
                response.request_focus();
                self.title_focus_pending = false;
                let mut state =
                    TextEdit::load_state(ui.ctx(), response.id).unwrap_or_default();
                state
                    .cursor
                    .set_char_range(Some(CCursorRange::select_all_str(&self.title_draft)));
                state.store(ui.ctx(), response.id);
            }
            if ui.input(|input| input.key_pressed(Key::Escape)) {
                *title_cancel = true;
            } else if ui.input(|input| input.key_pressed(Key::Enter))
                || response.lost_focus()
            {
                *title_commit = true;
            }
        } else {
            let response = ui.interact(
                slot,
                Id::unique(("tb-title", self.instance_id)),
                if interactive { Sense::click() } else { Sense::hover() },
            );
            if response.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
            }
            if response.double_clicked() {
                self.start_title_edit();
            }
            let galley = fit_text(
                &painter,
                &self.title,
                (title_w - 8.0).max(8.0),
                bold_font,
                ui::ink(),
            );
            let (title_y, sub_y) = if subtitle.is_some() {
                (slot.center().y - 6.5, slot.center().y + 9.0)
            } else {
                (slot.center().y, slot.center().y)
            };
            painter.galley(
                pos2(slot.min.x + 4.0, title_y - galley.size().y / 2.0),
                galley,
                ui::ink(),
            );
            if let Some(sub) = subtitle {
                painter.text(
                    pos2(slot.min.x + 4.0, sub_y),
                    Align2::LEFT_CENTER,
                    sub,
                    FontId::proportional(12.0),
                    ui::ink2(),
                );
            }
        }
        x += title_w + 8.0;

        // Find slot
        let find_available = (toolbar_right - x).max(0.0);
        if self.find_open {
            let field_w = (find_available - 6.0 - 36.0).clamp(36.0, 280.0);
            let field_rect =
                Rect::from_min_size(pos2(x, top), egui::vec2(field_w, h));
            let count = if self.find_query.is_empty() {
                String::new()
            } else if self.find_matches.is_empty() {
                "无结果".to_string()
            } else {
                format!("{}/{}", self.find_index + 1, self.find_matches.len())
            };
            let response = ui::search_field(
                ui,
                Id::unique(("find-input", self.instance_id)),
                field_rect,
                &mut self.find_query,
                "",
                &count,
                &mut self.find_focus_pending,
            );
            if response.changed() {
                self.find_matches = self.doc.find_matches(&self.find_query);
                self.find_index = 0;
                self.find_scroll_pending = true;
            }
            let close_rect = Rect::from_min_size(
                pos2(field_rect.max.x + 6.0, top),
                egui::vec2(h, h),
            );
            if ui::circle_button(
                ui,
                Id::unique(("find-close", self.instance_id)),
                close_rect,
                Icon::Close,
                ui::CircleStyle::Red,
                interactive,
            )
            .clicked()
            {
                self.close_find();
            }
        } else {
            let find_rect = Rect::from_min_size(pos2(x, top), egui::vec2(h, h));
            if ui::circle_button(
                ui,
                Id::unique(("find-open", self.instance_id)),
                find_rect,
                Icon::Search,
                ui::CircleStyle::Glass,
                interactive,
            )
            .clicked()
            {
                actions.push(Action::OpenFind);
            }
        }

        // Right side: delete + more
        if ui::circle_button(
            ui,
            Id::unique(("tb-delete", self.instance_id)),
            delete_rect,
            Icon::Trash,
            ui::CircleStyle::Red,
            interactive,
        )
        .clicked()
        {
            actions.push(Action::DeleteNote);
        }
        if ui::circle_button(
            ui,
            Id::unique(("tb-more", self.instance_id)),
            more_rect,
            Icon::More,
            ui::CircleStyle::Glass,
            interactive,
        )
        .clicked()
        {
            self.popup = Some(PopupState {
                pos: pos2(more_rect.max.x - 160.0, more_rect.max.y + 6.0),
                kind: PopupKind::TopMore,
                opened: now,
            });
        }

    }

    fn ui_window(&mut self, ui: &mut Ui) {
        let close_requested = ui.ctx().input(|i| i.viewport().close_requested());
        if close_requested {
            if (self.dirty || self.has_pending()) && !self.force_close {
                ui.ctx().send_viewport_cmd(ViewportCommand::CancelClose);
                self.viewer = None;
                self.confirm = Some(Pending::Close);
            } else if self.hide_on_close() {
                ui.ctx().send_viewport_cmd(ViewportCommand::CancelClose);
                self.finish_close(ui.ctx());
            } else {
                self.should_close = true;
            }
        }
        let focused = self.editor.has_focus(ui.ctx());
        let window_focused = ui.ctx().input(|input| input.focused);
        if self.window_focused && !window_focused && self.ime.is_some() {
            self.commit_ime_on_click();
        }
        self.window_focused = window_focused;
        let mut ime_events: Vec<Event> = Vec::new();
        let mut pointer_pressed = false;
        ui.ctx().input_mut(|input| {
            pointer_pressed = input.pointer.primary_pressed();
            if focused {
                input.events.retain(|event| match event {
                    Event::Ime(egui::ImeEvent::Preedit { .. })
                    | Event::Ime(egui::ImeEvent::Commit(_))
                    | Event::Ime(egui::ImeEvent::DeleteSurrounding { .. }) => {
                        ime_events.push(event.clone());
                        false
                    }
                    _ => true,
                });
            }
        });
        if focused {
            for event in ime_events {
                match event {
                    Event::Ime(egui::ImeEvent::Preedit {
                        text,
                        active_range_chars,
                    }) => {
                        if text.is_empty() {
                            self.ime = None;
                        } else {
                            self.ime_activity = ui.ctx().input(|input| input.time);
                            self.ime_ignore_commit = false;
                            let len = text.chars().count();
                            let had_range = self
                                .ime
                                .as_ref()
                                .is_some_and(|state| state.had_range)
                                || active_range_chars.is_some();
                            let cursor = match &active_range_chars {
                                Some(range) => range.end.min(len),
                                // egui-winit maps (0, 0) to None on Windows, so once an IME
                                // has been reporting ranges a missing range means position 0.
                                None if cfg!(target_os = "windows")
                                    && self
                                        .ime
                                        .as_ref()
                                        .is_some_and(|state| state.had_range) =>
                                {
                                    0
                                }
                                None => len,
                            };
                            let active = active_range_chars.as_ref().and_then(|range| {
                                let start = range.start.min(len);
                                let end = range.end.min(len);
                                (start < end).then_some((start, end))
                            });
                            match &mut self.ime {
                                Some(state) => {
                                    state.text = text;
                                    state.cursor = cursor;
                                    state.active = active;
                                    state.had_range = had_range;
                                }
                                None => {
                                    self.ime = Some(ImeState {
                                        text,
                                        cursor,
                                        active,
                                        had_range,
                                    });
                                }
                            }
                        }
                    }
                    Event::Ime(egui::ImeEvent::Commit(text)) => {
                        if self.ime_ignore_commit {
                            self.ime_ignore_commit = false;
                        } else if !text.is_empty() && text != "\n" && text != "\r" {
                            let selection = self
                                .editor
                                .selection()
                                .cloned()
                                .unwrap_or_else(|| self.doc.caret_at_start());
                            self.insert_committed_text(&selection, &text);
                        }
                        self.ime = None;
                    }
                    Event::Ime(egui::ImeEvent::DeleteSurrounding {
                        before_chars,
                        after_chars,
                    }) => {
                        self.delete_surrounding(before_chars, after_chars);
                    }
                    _ => {}
                }
            }
            if pointer_pressed {
                self.commit_ime_on_click();
            }
        } else if self.ime.is_some() {
            self.commit_ime_on_click();
        }
        if focused {
            if let Some(entry) = crate::history::take_self_paste() {
                self.paste_history_entry(&entry);
            }
        }
        let now = ui.ctx().input(|input| input.time);
        if self.message != self.last_message {
            self.last_message = self.message.clone();
            self.message_time = now;
        }
        if self.message.is_some() && now - self.message_time > 2.4 {
            self.message = None;
            self.last_message = None;
        }
        let mut actions: Vec<Action> = Vec::new();
        let editor_focused = self.editor.has_focus(ui.ctx());
        let dialog_open = self.settings_open
            || self.shortcuts_open
            || self.confirm.is_some()
            || self.delete_confirm
            || self.viewer.is_some()
            || self.popup.is_some();
        let find_focused = self.find_open
            && ui.ctx().memory(|memory| {
                memory.has_focus(Id::unique(("find-input", self.instance_id)))
            });
        let shortcut_specs = crate::shortcuts::ordered();
        ui.input_mut(|input| {
            if dialog_open {
                return;
            }
            let shift = Modifiers {
                command: true,
                shift: true,
                ..Default::default()
            };
            if self.ime.is_some() {
                if input.consume_key(Modifiers::default(), Key::Escape) {
                    self.cancel_ime();
                    return;
                }
                for (action, modifiers, key) in &shortcut_specs {
                    if matches!(
                        action,
                        crate::shortcuts::ShortcutAction::Undo | crate::shortcuts::ShortcutAction::Redo
                    ) && input.consume_key(*modifiers, *key)
                    {
                        self.cancel_ime();
                        return;
                    }
                }
            }
            // 已按修饰键数量从多到少排序，Ctrl+Shift+O 会先于 Ctrl+O 匹配
            for (action, modifiers, key) in &shortcut_specs {
                use crate::shortcuts::ShortcutAction as SA;
                let applicable = match action {
                    SA::Undo | SA::Redo | SA::Cut | SA::Copy | SA::Paste | SA::SelectAll => {
                        editor_focused
                    }
                    _ => true,
                };
                if !applicable || !input.consume_key(*modifiers, *key) {
                    continue;
                }
                match action {
                    SA::NewWindow => actions.push(Action::NewWindow),
                    SA::Open => actions.push(Action::Open),
                    SA::Save => actions.push(Action::Save),
                    SA::OpenOverview => actions.push(Action::OpenOverview),
                    SA::OpenFind => {
                        if self.collapsed {
                            actions.push(Action::ToggleCollapse);
                        }
                        actions.push(Action::OpenFind);
                    }
                    SA::ToggleCollapse => actions.push(Action::ToggleCollapse),
                    SA::ZoomIn => actions.push(Action::ZoomIn),
                    SA::ZoomOut => actions.push(Action::ZoomOut),
                    SA::ZoomReset => actions.push(Action::ZoomReset),
                    SA::Undo => actions.push(Action::Undo),
                    SA::Redo => actions.push(Action::Redo),
                    SA::Cut => {
                        input.events.retain(|event| !matches!(event, Event::Cut));
                        actions.push(Action::Cut);
                    }
                    SA::Copy => {
                        // 走统一的选区复制；去掉 egui 自带的 Copy 事件，避免编辑器再复制一遍
                        input.events.retain(|event| !matches!(event, Event::Copy));
                        actions.push(Action::Copy);
                    }
                    SA::Paste => {
                        input
                            .events
                            .retain(|event| !matches!(event, Event::Paste(_) | Event::PasteImage(_)));
                        if let Some(text) = crate::clipboard::platform_read_text() {
                            let contents = text.replace("\r\n", "\n");
                            if !contents.is_empty() {
                                input.events.push(Event::Paste(contents));
                            }
                        }
                        // shortcut: 改键后的粘贴只投递文本，纯图片剪贴板仍依赖默认 Ctrl+V
                    }
                    SA::SelectAll => actions.push(Action::SelectAll),
                }
            }
            if self.find_open {
                if input.consume_key(Modifiers::default(), Key::Escape) {
                    self.close_find();
                } else if find_focused && input.consume_key(shift, Key::Enter) {
                    self.step_find(-1);
                } else if find_focused && input.consume_key(Modifiers::default(), Key::Enter) {
                    self.step_find(1);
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

        let selection_info = self.doc.multi_selection_info(
            self.editor.selection(),
            &self.extra_ranges,
            &self.selected_media,
        );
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
        let screen = ui.ctx().content_rect();
        let overlay_blocked = self.settings_open
            || self.shortcuts_open
            || self.confirm.is_some()
            || self.delete_confirm
            || self.viewer.is_some()
            || self.popup.is_some();
        // 弹出菜单时工具栏仍保持正常可用外观（原生按钮禁用态会变得很透）；弹窗/查看器才禁用
        let toolbar_blocked = self.settings_open
            || self.shortcuts_open
            || self.confirm.is_some()
            || self.delete_confirm
            || self.viewer.is_some();
        let mut collapse_grip_hovered = None;
        if self.collapsed {
            let grip = Rect::from_min_size(screen.min, egui::vec2(screen.width(), 16.0));
            let response = ui.interact(
                grip,
                Id::unique(("collapse-grip", self.instance_id)),
                Sense::click_and_drag(),
            );
            if response.drag_started() {
                #[cfg(target_os = "windows")]
                crate::panel::drag_start();
                #[cfg(not(target_os = "windows"))]
                ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
            }
            #[cfg(target_os = "windows")]
            if response.dragged() {
                crate::panel::drag_move(ui.ctx().pixels_per_point());
            }
            #[cfg(target_os = "windows")]
            if response.drag_stopped() {
                crate::panel::drag_stop();
            }
            if response.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
            }
            collapse_grip_hovered = Some(response.hovered());
        }
        let collapse_close = self.collapsed.then(|| {
            // 圆心与点阵中心（y=8..13）同轴，右侧留 8px 与窗口圆角相称
            pos2(screen.max.x - 14.0, screen.min.y + 10.5)
        });
        let ink = ui::ink();
        let matches = if self.find_open {
            self.find_matches.clone()
        } else {
            Vec::new()
        };
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(ui::canvas()))
            .show(ui, |ui| {
                self.layout.clear();
                // 收起时把正文裁剪在顶部拖动条之下，避免滚动到顶后抢走拖动操作
                if self.collapsed {
                    ui.add_space(16.0);
                }
                let scroll_out = ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        // 空白处也参与拖拽：先登记，段落控件之后登记位于其上，会优先接住内容区点击。
                        let background = (!overlay_blocked).then(|| {
                            let mut rect = ui.clip_rect();
                            if self.collapsed {
                                rect.min.y = rect.min.y.max(screen.min.y + 16.0);
                            }
                            ui.interact(
                                rect,
                                Id::unique(("page-marquee", self.instance_id)),
                                Sense::click_and_drag(),
                            )
                        });
                        if !self.settings_open
                            && self.confirm.is_none()
                            && !self.delete_confirm
                            && self.viewer.is_none()
                            && self.popup.is_none()
                        {
                            let multi_active =
                                !self.selected_media.is_empty() || !self.extra_ranges.is_empty();
                            let can_intercept =
                                focused || (multi_active && !self.find_open && !self.title_editing);
                            let can_self_paste = focused
                                && !self.find_open
                                && !self.title_editing;
                            let paste_key = can_self_paste
                                && crate::autoadd::take_self_paste_key()
                                && crate::hotkeys::foreground_pid() == std::process::id();
                            let has_paste_event = ui.ctx().input(|input| {
                                input
                                    .events
                                    .iter()
                                    .any(|event| matches!(event, Event::Paste(_)))
                            });
                            let own_entry = if can_self_paste
                                && (paste_key || has_paste_event)
                                && crate::hotkeys::foreground_pid() == std::process::id()
                            {
                                crate::history::own_entry()
                            } else {
                                None
                            };
                            let mut pasted_entry = None;
                            let (want_cut, want_copy, want_delete_multi) = if can_intercept {
                                ui.ctx().input_mut(|input| {
                                    let mut cut = false;
                                    let mut copy = false;
                                    let mut delete_multi = false;
                                    input.events.retain(|event| match event {
                                        Event::Cut => {
                                            cut = true;
                                            false
                                        }
                                        Event::Copy if multi_active => {
                                            copy = true;
                                            false
                                        }
                                        Event::Paste(_) if own_entry.is_some() => {
                                            pasted_entry = own_entry.clone();
                                            false
                                        }
                                        Event::Key { key, pressed: true, .. }
                                            if multi_active
                                                && matches!(key, Key::Backspace | Key::Delete) =>
                                        {
                                            delete_multi = true;
                                            false
                                        }
                                        _ => true,
                                    });
                                    (cut, copy, delete_multi)
                                })
                            } else {
                                (false, false, false)
                            };
                            let seq_before = crate::clipboard::written_sequence();
                            let selection_before = self.editor.selection().cloned();
                            let input_changed = self.editor.input(ui, &mut self.doc);
                            self.changed |= input_changed;
                            let selection_changed =
                                self.editor.selection().cloned() != selection_before;
                            if input_changed || selection_changed {
                                self.clear_multi_selection();
                            }
                            if want_cut {
                                self.cut_selection_now(ui);
                            } else if want_delete_multi {
                                self.delete_multi_selection();
                            } else if want_copy {
                                self.copy_selection_now(ui, true);
                            }
                            if let Some(entry) = pasted_entry {
                                self.paste_history_entry(&entry);
                            } else if paste_key {
                                // 纯图片/文件复制没有文字，egui 不会发出 Paste 事件。
                                if let Some(entry) = own_entry.filter(|entry| entry.media_only()) {
                                    self.paste_history_entry(&entry);
                                }
                            }
                            if can_self_paste && (paste_key || has_paste_event) {
                                // 便笺内粘贴不依赖全局键盘钩子，直接移除对应的自动添加条目
                                crate::autoadd::consume_on_paste();
                            }
                            if !input_changed
                                && !want_cut
                                && !want_delete_multi
                                && !want_copy
                                && crate::clipboard::written_sequence() != seq_before
                                && crate::clipboard::last_write_complete()
                            {
                                if let Some(selection) = selection_before {
                                    if !selection.is_caret() {
                                        self.register_pending_delete();
                                    }
                                }
                            }
                        } else if self.popup.as_ref().is_some_and(|popup| {
                            matches!(popup.kind, PopupKind::EditorMenu | PopupKind::FileMenu(_))
                        }) {
                            // 右键菜单打开时编辑器不注册控件，焦点会因“控件消失”被清掉，
                            // 选区随之不再绘制；这里保持注册并在点击菜单时恢复焦点。
                            let id = Id::unique(("note-editor", self.instance_id));
                            ui.interact(ui.clip_rect(), id, Sense::focusable_noninteractive());
                            ui.memory_mut(|memory| memory.request_focus(id));
                        }

                        let collapsed = self.collapsed;
                        let full_w = ui.available_width();
                        let page_pad = if collapsed {
                            // 与左上角点阵最左侧外缘（圆心 8px - 半径 1.5px）对齐
                            6.5
                        } else if screen.width() <= 720.0 {
                            22.0
                        } else {
                            48.0
                        };
                        ui.add_space(if collapsed { 0.0 } else { 68.0 });
                        let inner_w = (full_w - 2.0 * page_pad).max(if collapsed {
                            80.0
                        } else {
                            120.0
                        });
                        let count = self.doc.paragraph_count();
                        // 段落与段内换行行距一致：复制/自动添加的文字用段内换行，手动回车是分段，
                        // 这里去掉段落间额外空隙，否则两种换行看起来行距不同。
                        let item_spacing_y = ui.spacing().item_spacing.y;
                        ui.spacing_mut().item_spacing.y = 0.0;
                        let selection_before_draw = self.editor.selection().cloned();
                        self.selection_click = false;
                        for index in 0..count {
                            self.draw_paragraph(ui, index, inner_w, page_pad, ink, &matches);
                        }
                        // 段落里的鼠标点击/拖选发生在 editor.input 之后，这里补上清理
                        if self.editor.selection().cloned() != selection_before_draw
                            && !self.selection_click
                        {
                            self.clear_multi_selection();
                        }
                        ui.spacing_mut().item_spacing.y = item_spacing_y;
                        ui.add_space(if collapsed { 14.5 } else { 64.0 });
                        let additive_overlay = (!overlay_blocked
                            && (ui.input(|input| input.modifiers.ctrl || input.modifiers.command)
                                || self.marquee.is_some()))
                        .then(|| {
                            let mut rect = ui.clip_rect();
                            if self.collapsed {
                                rect.min.y = rect.min.y.max(screen.min.y + 14.5);
                            }
                            ui.interact(
                                rect,
                                Id::unique(("page-marquee-additive", self.instance_id)),
                                Sense::click_and_drag(),
                            )
                        });
                        // 空白区域右键：与段落一致地打开编辑器菜单并保留焦点
                        let secondary_pressed = ui.input(|input| {
                            input.pointer.button_pressed(egui::PointerButton::Secondary)
                        });
                        let blank_layer = [additive_overlay.as_ref(), background.as_ref()]
                            .into_iter()
                            .flatten()
                            .find(|response| {
                                (secondary_pressed && response.hovered())
                                    || response.secondary_clicked()
                            });
                        if let Some(response) = blank_layer {
                            ui.memory_mut(|memory| {
                                memory.request_focus(Id::unique(("note-editor", self.instance_id)))
                            });
                            if response.secondary_clicked() && self.popup.is_none() {
                                if let Some(pos) = response.interact_pointer_pos() {
                                    self.popup = Some(PopupState {
                                        pos,
                                        kind: PopupKind::EditorMenu,
                                        opened: ui.input(|input| input.time),
                                    });
                                }
                            }
                        }

                        if self.select_all_keep_scroll {
                            self.select_all_keep_scroll = false;
                            // egui_richedit 全选后会把末尾光标滚进视口；用当前视口覆盖该滚动目标，保持原位
                            ui.scroll_to_rect(ui.clip_rect(), None);
                        }
                        (background, additive_overlay)
                    });
                let scroll_offset = scroll_out.state.unclamped_offset();
                let content_clip = scroll_out.inner_rect;
                let (background_response, additive_response) = scroll_out.inner;
                let additive_active = additive_response.as_ref().is_some_and(|response| {
                    response.drag_started()
                        || response.dragged()
                        || response.drag_stopped()
                        || response.clicked()
                });
                let (marquee_response, additive_layer) = if additive_active {
                    (additive_response, true)
                } else {
                    (background_response, false)
                };
                if !self.collapsed {
                    ui.scope_builder(egui::UiBuilder::new().max_rect(screen), |ui| {
                        self.show_topbar(
                            ui,
                            screen,
                            !toolbar_blocked,
                            &mut actions,
                            &mut title_commit,
                            &mut title_cancel,
                        );
                    });
                }
                self.handle_marquee(
                    ui,
                    marquee_response,
                    additive_layer,
                    scroll_offset,
                    content_clip,
                );
            });
        if let Some(hovered) = collapse_grip_hovered {
            let painter = ui.painter();
            let color = if hovered { ui::ink2() } else { ui::ink3() };
            // 首个点落在 8px 圆角半径的圆心处，与窗口圆角同心对齐
            let origin = pos2(screen.min.x + 8.0, screen.min.y + 8.0);
            for (dx, dy) in [(0.0, 0.0), (4.0, 0.0), (8.0, 0.0), (0.0, 5.0), (4.0, 5.0), (8.0, 5.0)] {
                painter.circle_filled(pos2(origin.x + dx, origin.y + dy), 1.5, color);
            }
        }
        if self.collapsed {
            let painter = ui.painter();
            let font = FontId::new(13.0, FontFamily::Name("bold".into()));
            let galley = fit_text(painter, &self.title, (screen.width() - 48.0).max(24.0), font, ui::ink());
            painter.galley(
                pos2(
                    screen.center().x - galley.size().x / 2.0,
                    screen.min.y + 10.5 - galley.size().y / 2.0,
                ),
                galley,
                ui::ink(),
            );
        }
        if let Some(center) = collapse_close {
            let hit = Rect::from_center_size(center, egui::vec2(20.0, 20.0));
            let response = ui.interact(hit, Id::unique(("collapse-close", self.instance_id)), Sense::click());
            let hovered = response.hovered();
            let painter = ui.painter();
            let fill = if hovered {
                Color32::from_rgb(255, 86, 90)
            } else {
                ui::DANGER
            };
            painter.circle_filled(center, 6.0, fill);
            ui::paint_icon(painter, center, 7.0, ui::Icon::Close, Color32::WHITE, 1.7);
            if hovered {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if response.clicked() {
                if self.dirty || self.has_pending() {
                    self.viewer = None;
                    self.confirm = Some(Pending::Close);
                } else {
                    self.finish_close(ui.ctx());
                }
            }
        }
        // 便签名输入框在本帧绘制时才会产生提交/取消标记，需在绘制后处理
        if title_cancel {
            self.title_editing = false;
        }
        if title_commit {
            self.commit_title();
        }
        if self.ime_interrupt {
            ui.output_mut(|output| {
                if let Some(ime) = &mut output.ime {
                    ime.should_interrupt_composition = true;
                }
            });
            self.ime_interrupt = false;
        }

        if self.find_open {
            self.refresh_find();
        }

        if !self.collapsed
            && !selection_label.is_empty()
            && (self.editor.has_focus(ui.ctx())
                || ((!self.selected_media.is_empty() || !self.extra_ranges.is_empty())
                    && !self.title_editing
                    && !self.find_open))
            && self.viewer.is_none()
        {
            egui::Area::new(Id::unique(("selection-pill", self.instance_id)))
                .anchor(Align2::RIGHT_BOTTOM, [-16.0, -14.0])
                .order(egui::Order::Foreground)
                .interactable(false)
                .show(ui.ctx(), |ui| {
                    egui::Frame::new()
                        .fill(ui::glass(235))
                        .corner_radius(CornerRadius::same(13))
                        .inner_margin(egui::Margin::symmetric(11, 5))
                        .stroke(Stroke::new(1.0, ui::alpha(ui::ink(), 18)))
                        .shadow(egui::Shadow {
                            offset: [0, 2],
                            blur: 8,
                            spread: 0,
                            color: Color32::from_black_alpha(18),
                        })
                        .show(ui, |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&selection_label)
                                        .size(12.5)
                                        .color(ui::ink2()),
                                )
                                .wrap_mode(egui::TextWrapMode::Extend),
                            );
                        });
                });
        }

        if !self.collapsed && !overlay_blocked {
            if let Some(message) = self.message.clone() {
                egui::Area::new(Id::unique(("toast", self.instance_id)))
                    .anchor(Align2::CENTER_BOTTOM, [0.0, -16.0])
                    .order(egui::Order::Foreground)
                    .interactable(false)
                    .show(ui.ctx(), |ui| {
                        egui::Frame::new()
                            .fill(Color32::from_rgba_unmultiplied(32, 33, 36, 220))
                            .corner_radius(CornerRadius::same(13))
                            .inner_margin(egui::Margin::symmetric(12, 6))
                            .show(ui, |ui| {
                                ui.label(RichText::new(message).size(13.5).color(Color32::WHITE));
                            });
                    });
                let elapsed = now - self.message_time;
                ui.ctx()
                    .request_repaint_after(Duration::from_secs_f32((2.4 - elapsed).max(0.0) as f32));
            }
        }

        let dock_blocked = self.collapsed
            || self.settings_open
            || self.shortcuts_open
            || self.confirm.is_some()
            || self.delete_confirm
            || self.viewer.is_some()
            || self
                .popup
                .as_ref()
                .is_some_and(|popup| !matches!(&popup.kind, PopupKind::UpdateDock));
        if !dock_blocked {
            self.show_update_dock(ui);
        }

        // Popup menu (topbar more / editor context / file chip context)
        if let Some(popup) = self.popup.take() {
            let has_selection = self
                .editor
                .selection()
                .is_some_and(|selection| !selection.is_caret())
                || !self.selected_media.is_empty()
                || !self.extra_ranges.is_empty();
            let (rows, width) = match &popup.kind {
                PopupKind::TopMore => (
                    vec![
                        ui::MenuRow::Item(ui::MenuEntry {
                            label: "快捷键".to_string(),
                            hint: None,
                            icon: Some(Icon::Note),
                            destructive: false,
                            enabled: true,
                        }),
                        ui::MenuRow::Item(ui::MenuEntry {
                            label: "设置".to_string(),
                            hint: None,
                            icon: Some(Icon::Gear),
                            destructive: false,
                            enabled: true,
                        }),
                    ],
                    160.0,
                ),
                PopupKind::EditorMenu => (
                    vec![
                        ui::MenuRow::Item(ui::MenuEntry {
                            label: "剪切".to_string(),
                            hint: Some(crate::hotkeys::ctrl_label("X")),
                            icon: None,
                            destructive: false,
                            enabled: has_selection,
                        }),
                        ui::MenuRow::Item(ui::MenuEntry {
                            label: "复制".to_string(),
                            hint: Some(crate::hotkeys::ctrl_label("C")),
                            icon: None,
                            destructive: false,
                            enabled: has_selection,
                        }),
                        ui::MenuRow::Separator,
                        ui::MenuRow::Item(ui::MenuEntry {
                            label: "全选".to_string(),
                            hint: Some(crate::hotkeys::ctrl_label("A")),
                            icon: None,
                            destructive: false,
                            enabled: true,
                        }),
                    ],
                    210.0,
                ),
                PopupKind::UpdateDock => (
                    vec![
                        ui::MenuRow::Item(ui::MenuEntry {
                            label: "新版本可用".to_string(),
                            hint: None,
                            icon: None,
                            destructive: false,
                            enabled: false,
                        }),
                        ui::MenuRow::Separator,
                        ui::MenuRow::Item(ui::MenuEntry {
                            label: "更新".to_string(),
                            hint: None,
                            icon: None,
                            destructive: false,
                            enabled: true,
                        }),
                        ui::MenuRow::Item(ui::MenuEntry {
                            label: "忽略".to_string(),
                            hint: None,
                            icon: None,
                            destructive: false,
                            enabled: true,
                        }),
                    ],
                    160.0,
                ),
                PopupKind::FileMenu(_) => (
                    vec![
                        ui::MenuRow::Item(ui::MenuEntry {
                            label: "使用默认应用打开".to_string(),
                            hint: None,
                            icon: None,
                            destructive: false,
                            enabled: true,
                        }),
                        ui::MenuRow::Separator,
                        ui::MenuRow::Item(ui::MenuEntry {
                            label: "剪切".to_string(),
                            hint: Some(crate::hotkeys::ctrl_label("X")),
                            icon: None,
                            destructive: false,
                            enabled: has_selection,
                        }),
                        ui::MenuRow::Item(ui::MenuEntry {
                            label: "复制".to_string(),
                            hint: Some(crate::hotkeys::ctrl_label("C")),
                            icon: None,
                            destructive: false,
                            enabled: has_selection,
                        }),
                        ui::MenuRow::Separator,
                        ui::MenuRow::Item(ui::MenuEntry {
                            label: "全选".to_string(),
                            hint: Some(crate::hotkeys::ctrl_label("A")),
                            icon: None,
                            destructive: false,
                            enabled: true,
                        }),
                    ],
                    230.0,
                ),
            };
            let outcome = ui::popup_menu(
                ui.ctx(),
                Id::unique(("popup-menu", self.instance_id)),
                popup.pos,
                &rows,
                width,
            );
            match outcome {
                ui::MenuOutcome::Open => self.popup = Some(popup),
                ui::MenuOutcome::Reopen(pos) => {
                    self.popup = Some(PopupState {
                        pos,
                        kind: popup.kind,
                        opened: now,
                    });
                }
                ui::MenuOutcome::Dismissed => {
                    if (now - popup.opened).abs() < 0.0001 {
                        self.popup = Some(popup);
                    }
                }
                ui::MenuOutcome::Chosen(index) => match &popup.kind {
                    PopupKind::TopMore => match index {
                        0 => actions.push(Action::OpenShortcuts),
                        _ => actions.push(Action::OpenSettings),
                    },
                    PopupKind::UpdateDock => match index {
                        2 => update::download(),
                        3 => update::ignore(),
                        _ => {}
                    },
                    PopupKind::EditorMenu => match index {
                        0 => actions.push(Action::Cut),
                        1 => actions.push(Action::Copy),
                        3 => actions.push(Action::SelectAll),
                        _ => {}
                    },
                    PopupKind::FileMenu(media) => match index {
                        0 => self.open_media_file(media),
                        2 => actions.push(Action::Cut),
                        3 => actions.push(Action::Copy),
                        5 => actions.push(Action::SelectAll),
                        _ => {}
                    },
                },
            }
        }

        if self.ime.is_some() && !actions.is_empty() {
            self.commit_ime_on_click();
        }
        if self.changed {
            self.changed = false;
            self.recompute_dirty();
        }
        for action in actions {
            self.run_action(ui, action);
        }
        self.show_settings(ui);
        self.show_shortcuts(ui);
        self.show_confirm(ui);
        self.show_delete_confirm(ui);
        let ui_ctx = ui.ctx().clone();
        self.poll_blur_capture(&ui_ctx);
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
    last_active: Option<u64>,
    last_auto_add: Option<u64>,
    auto_undo_used: bool,
    hide_on_start: bool,
    icon: Option<egui::IconData>,
    quit_active: bool,
    quit_install: bool,
    quit_queue: Vec<u64>,
}

impl NativeApp {
    pub fn new(cc: &eframe::CreationContext<'_>, autostart: bool) -> Self {
        setup_fonts(&cc.egui_ctx);
        let ctx = &cc.egui_ctx;
        crate::instance::set_context(ctx.clone());
        crate::deletepaste::set_context(ctx.clone());
        crate::attachments::set_context(ctx.clone());
        crate::hud::start(ctx);
        update::start(ctx.clone());
        crate::theme::init(ctx);
        for theme in [egui::Theme::Light, egui::Theme::Dark] {
            let mut style = (*ctx.style_of(theme)).clone();
            style.spacing.item_spacing = egui::vec2(8.0, 6.0);
            style.spacing.button_padding = egui::vec2(10.0, 4.0);
            ctx.set_style_of(theme, style);
        }

        let initial = std::env::args_os()
            .skip(1)
            .map(PathBuf::from)
            .find(|path| path.is_file());
        let icon = window_icon();
        let mut root = DesknoteApp::new_window(ctx, initial, true);
        if root.path.is_none() {
            root.title = next_untitled(&taken_untitled_names(&[]));
        }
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
            last_active: None,
            last_auto_add: None,
            auto_undo_used: false,
            hide_on_start: autostart,
            icon,
            quit_active: false,
            quit_install: false,
            quit_queue: Vec::new(),
        }
    }

    fn spawn_window(&mut self, ctx: &egui::Context, initial: Option<PathBuf>) {
        let n = self.next_window;
        self.next_window += 1;
        let id = egui::ViewportId::from_hash_of(("note-window", n));
        let offset = 24.0 * (self.windows.len() as f32 - 1.0).min(8.0);
        let mut builder = egui::ViewportBuilder::default()
            .with_inner_size([780.0, 645.0])
            .with_min_inner_size([640.0, 480.0])
            .with_title("Desknote Native")
                .with_position(egui::pos2(120.0 + offset, 80.0 + offset));
        if let Some(icon) = self.icon.clone() {
            builder = builder.with_icon(icon);
        }
        let mut window = DesknoteApp::new_window(ctx, initial, false);
        if window.path.is_none() {
            window.title = self.fresh_untitled_title(None);
        }
        window.focus_pending = true;
        crate::autoadd::set_target(window.instance_id());
        self.windows.push((id, builder, window));
    }

    fn fresh_untitled_title(&self, skip: Option<usize>) -> String {
        let open: Vec<String> = self
            .windows
            .iter()
            .enumerate()
            .filter(|(index, _)| Some(*index) != skip)
            .map(|(_, (_, _, window))| window.title.clone())
            .collect();
        next_untitled(&taken_untitled_names(&open))
    }

    fn open_note_window(&mut self, ctx: &egui::Context, path: PathBuf) {
        let target = path.to_string_lossy().to_lowercase();
        for (id, _, window) in &self.windows {
            if let Some(existing) = window.note_path() {
                if existing.to_string_lossy().to_lowercase() == target {
                    // 主窗口可能藏在托盘或最小化，只发 Focus 不会显示出来
                    ctx.send_viewport_cmd_to(*id, ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd_to(*id, ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd_to(*id, ViewportCommand::Focus);
                    ctx.request_repaint();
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
        #[cfg(target_os = "macos")]
        crate::tray::install_reopen_handler(ctx);
        match crate::tray::AppTray::create(ctx) {
            Ok(tray) => self.tray = Some(tray),
            Err(error) => eprintln!("tray init failed: {error}"),
        }
    }

    fn show_root(&self, ctx: &egui::Context) {
        self.show_viewport(ctx, egui::ViewportId::ROOT);
    }

    fn show_latest(&self, ctx: &egui::Context) {
        let ids: Vec<_> = self
            .windows
            .iter()
            .map(|(id, _, window)| (*id, window.instance_id()))
            .collect();
        self.show_viewport(ctx, latest_target(&ids, self.last_active));
    }

    fn show_viewport(&self, ctx: &egui::Context, id: egui::ViewportId) {
        ctx.send_viewport_cmd_to(id, ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd_to(id, ViewportCommand::Visible(true));
        ctx.send_viewport_cmd_to(id, ViewportCommand::Focus);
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
                crate::tray::TrayCommand::Show => self.show_latest(ctx),
                crate::tray::TrayCommand::NewWindow => {
                    self.show_root(ctx);
                    self.pending_tray_spawn = true;
                }
                crate::tray::TrayCommand::Overview => {
                    if let Some((id, _, _)) = &self.overview {
                        self.show_viewport(ctx, *id);
                    } else {
                        self.show_root(ctx);
                        self.windows[0].2.request_overview();
                    }
                }
                crate::tray::TrayCommand::Quit => {
                    self.start_quit(ctx);
                }
            }
        }
    }

    fn start_quit(&mut self, ctx: &egui::Context) {
        self.begin_quit(ctx, false);
    }

    fn start_update_install(&mut self, ctx: &egui::Context) {
        if self.quit_active || update::snapshot().phase != update::Phase::Ready {
            return;
        }
        self.begin_quit(ctx, true);
    }

    fn begin_quit(&mut self, ctx: &egui::Context, install: bool) {
        if self.quit_active {
            return;
        }
        self.quit_install = install;
        self.quit_active = true;
        let windows: Vec<(u64, egui::ViewportId)> = self
            .windows
            .iter()
            .map(|(id, _, window)| (window.instance_id(), *id))
            .collect();
        let root_id = self.windows[0].2.instance_id();
        let order = quit_order(&windows, self.last_active, root_id);
        let pending = if install {
            Pending::UpdateInstall
        } else {
            Pending::Close
        };
        self.quit_queue.clear();
        for (id, viewport) in order {
            let Some(window) = self
                .windows
                .iter_mut()
                .map(|(_, _, window)| window)
                .find(|window| window.instance_id() == id)
            else {
                continue;
            };
            window.quit_outcome = None;
            window.quit_requested = true;
            if (window.dirty || window.has_pending()) && !window.force_close {
                window.confirm = Some(pending);
                self.quit_queue.push(id);
                ctx.send_viewport_cmd_to(viewport, ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd_to(viewport, ViewportCommand::Visible(true));
            }
        }
        let Some(&first) = self.quit_queue.first() else {
            self.finish_quit(ctx);
            return;
        };
        if let Some((viewport, _, _)) = self
            .windows
            .iter()
            .find(|(_, _, window)| window.instance_id() == first)
        {
            self.show_viewport(ctx, *viewport);
        }
    }

    fn finish_quit(&mut self, ctx: &egui::Context) {
        self.quit_active = false;
        self.quit_queue.clear();
        if self.quit_install {
            self.launch_update_install(ctx);
            return;
        }
        let root_viewport = self.windows[0].0;
        for (_, _, window) in &mut self.windows {
            window.confirm = None;
            window.quit_requested = true;
            window.force_close = true;
            window.dirty = false;
            if !window.is_root {
                window.should_close = true;
            }
        }
        ctx.send_viewport_cmd_to(root_viewport, ViewportCommand::Close);
        ctx.request_repaint();
    }

    fn cancel_quit(&mut self, ctx: &egui::Context) {
        self.quit_active = false;
        self.quit_install = false;
        self.quit_queue.clear();
        for (_, _, window) in &mut self.windows {
            window.quit_requested = false;
            window.quit_outcome = None;
            if window
                .confirm
                .is_some_and(|pending| matches!(pending, Pending::Close | Pending::UpdateInstall))
            {
                window.confirm = None;
            }
        }
        ctx.request_repaint();
    }

    fn launch_update_install(&mut self, ctx: &egui::Context) {
        self.quit_active = false;
        self.quit_install = false;
        if let Err(error) = update::install() {
            for (_, _, window) in &mut self.windows {
                window.quit_requested = false;
                window.quit_outcome = None;
                window.confirm = None;
                window.force_close = false;
                window.should_close = false;
            }
            let message = format!("安装更新失败：{error}");
            if let Some((_, _, root)) = self.windows.first_mut() {
                root.message = Some(message.clone());
                root.last_message = None;
            }
            crate::hud::status(&message);
            ctx.request_repaint();
        }
    }

    fn process_quit_outcome(&mut self, ctx: &egui::Context) {
        if !self.quit_active {
            return;
        }
        if self
            .windows
            .iter()
            .any(|(_, _, window)| window.quit_outcome == Some(QuitOutcome::Cancel))
        {
            self.cancel_quit(ctx);
            return;
        }
        let mut confirmed = Vec::new();
        for (_, _, window) in &mut self.windows {
            if window.quit_outcome.take() == Some(QuitOutcome::Done) {
                window.confirm = None;
                window.force_close = true;
                window.dirty = false;
                if !window.is_root {
                    window.should_close = true;
                }
                confirmed.push(window.instance_id());
            }
        }
        let present: Vec<u64> = self
            .windows
            .iter()
            .map(|(_, _, window)| window.instance_id())
            .collect();
        let before = self.quit_queue.len();
        self.quit_queue
            .retain(|id| present.contains(id) && !confirmed.contains(id));
        let changed = self.quit_queue.len() != before;
        if self.quit_queue.is_empty() {
            if changed {
                self.finish_quit(ctx);
            }
            return;
        }
        if changed {
            let next = self.quit_queue[0];
            if let Some((viewport, _, _)) = self
                .windows
                .iter()
                .find(|(_, _, window)| window.instance_id() == next)
            {
                self.show_viewport(ctx, *viewport);
            }
        }
    }

    fn process_hotkeys(&mut self, ctx: &egui::Context) {
        for command in crate::hotkeys::take_commands() {
            match command {
                crate::hotkeys::HotkeyCommand::Show => self.show_latest(ctx),
                crate::hotkeys::HotkeyCommand::Open => self.toggle_panel(ctx),
                crate::hotkeys::HotkeyCommand::Paste => {
                    if crate::hotkeys::foreground_pid() == std::process::id() {
                        if let Some(entry) = crate::history::latest() {
                            crate::history::request_self_paste(entry);
                        } else {
                            crate::hud::status("没有可粘贴的内容");
                        }
                    } else {
                        std::thread::spawn(|| {
                            if let Err(error) = crate::history::deliver_to_foreground() {
                                crate::hud::status(&error);
                            }
                        });
                    }
                    ctx.request_repaint();
                }
                crate::hotkeys::HotkeyCommand::UndoAuto => {
                    // 只绑定最近一次自动添加；没有新复制时连按不会再删更早的条目
                    let removed = match self.last_auto_add {
                        Some(id) if !self.auto_undo_used => {
                            self.auto_undo_used = true;
                            let removed = self.windows.iter_mut().any(|(_, _, window)| {
                                let Some(position) = window.apply_auto_consume(id) else {
                                    return false;
                                };
                                window
                                    .editor
                                    .select(Selection::caret(window.doc.clamp(&position)));
                                true
                            });
                            crate::autoadd::forget(id);
                            removed
                        }
                        _ => false,
                    };
                    crate::hud::status(if removed {
                        "已撤回最近一次自动添加"
                    } else {
                        "没有可撤回的自动添加"
                    });
                    ctx.request_repaint();
                }
            }
        }
    }

    fn process_attachment_events(&mut self) {
        let events = crate::attachments::take_events();
        if events.is_empty() {
            return;
        }
        for event in events {
            let target = match &event {
                AttachmentEvent::Progress { target, .. } => *target,
                AttachmentEvent::Done { target, .. } => *target,
            };
            let index = self
                .windows
                .iter()
                .position(|(_, _, window)| window.instance_id() == target)
                .or_else(|| (!self.windows.is_empty()).then_some(0));
            let Some(index) = index else {
                continue;
            };
            match event {
                AttachmentEvent::Progress { token, ratio, .. } => {
                    self.windows[index]
                        .2
                        .apply_import_progress(&token, ratio);
                }
                AttachmentEvent::Done { token, result, .. } => {
                    self.windows[index].2.apply_import_done(token, result);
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
                    let index = self
                        .windows
                        .iter()
                        .position(|(_, _, window)| window.instance_id() == target)
                        .or_else(|| (!self.windows.is_empty()).then_some(0));
                    if let Some(index) = index {
                        if self.windows[index].2.apply_auto_add(id, content) {
                            self.last_auto_add = Some(id);
                            self.auto_undo_used = false;
                        }
                    }
                }
                crate::autoadd::AutoAddEvent::Consume { target, id } => {
                    if let Some((_, _, window)) = self
                        .windows
                        .iter_mut()
                        .find(|(_, _, window)| window.instance_id() == target)
                    {
                        let _ = window.apply_auto_consume(id);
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
        if id == egui::ViewportId::ROOT {
            self.overview = Some((id, builder, overview));
            return;
        }
        let mut closed = false;
        let actions = ctx.show_viewport_immediate(id, builder.clone(), |ui, _| {
            crate::native::begin(ui.ctx(), None);
            let actions = overview.ui(ui);
            if overview.should_close() {
                closed = true;
            }
            crate::native::end();
            actions
        });
        self.finish_overview_frame(ctx, id, builder, overview, actions, closed);
    }

    fn show_overview_root(&mut self, ui: &mut Ui) {
        let Some((id, builder, mut overview)) = self.overview.take() else {
            return;
        };
        let ctx = ui.ctx().clone();
        if ctx.input(|input| input.viewport().close_requested())
            && self.windows[0].2.hide_on_close()
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
        }
        let actions = overview.ui(ui);
        let closed = overview.should_close();
        self.finish_overview_frame(&ctx, id, builder, overview, actions, closed);
    }

    fn finish_overview_frame(
        &mut self,
        ctx: &egui::Context,
        id: egui::ViewportId,
        builder: egui::ViewportBuilder,
        overview: Overview,
        actions: Vec<OverviewAction>,
        closed: bool,
    ) {
        if closed {
            if id == egui::ViewportId::ROOT {
                ctx.send_viewport_cmd_to(id, ViewportCommand::Title("Desknote Native".into()));
                self.windows[0].2.finish_close(ctx);
            }
        } else {
            self.overview = Some((id, builder, overview));
        }
        if self.focus_overview {
            self.focus_overview = false;
            ctx.send_viewport_cmd_to(id, ViewportCommand::Focus);
        }
        for action in actions {
            match action {
                OverviewAction::NewNote => self.spawn_window(ctx, None),
                OverviewAction::OpenNote(path) => self.open_note_window(ctx, path),
                OverviewAction::DeleteNotes(paths) => self.handle_deleted_notes(&paths),
            }
        }
    }

    fn handle_overview_request(&mut self, ctx: &egui::Context, source: Option<u64>) -> bool {
        if let Some((id, _, _)) = &self.overview {
            self.show_viewport(ctx, *id);
            return false;
        }
        if let Some(index) = source.and_then(|id| {
            self.windows
                .iter()
                .position(|(_, _, window)| window.instance_id() == id)
        }) {
            if self.windows[index].2.is_blank_clean() {
                if index == 0 {
                    ctx.send_viewport_cmd_to(
                        egui::ViewportId::ROOT,
                        ViewportCommand::Title("全部便笺".into()),
                    );
                    self.overview = Some((
                        egui::ViewportId::ROOT,
                        egui::ViewportBuilder::default(),
                        Overview::new(),
                    ));
                    self.focus_overview = false;
                    ctx.request_repaint();
                    return false;
                }
                let (id, builder, window) = self.windows.remove(index);
                let root_id = self.windows[0].2.instance_id();
                if crate::autoadd::target() == window.instance_id() {
                    crate::autoadd::set_target(root_id);
                }
                ctx.send_viewport_cmd_to(id, ViewportCommand::Title("全部便笺".into()));
                self.overview = Some((id, builder.with_title("全部便笺"), Overview::new()));
                self.focus_overview = true;
                ctx.request_repaint();
                return true;
            }
        }
        let id = egui::ViewportId::from_hash_of("overview-window");
        let builder = egui::ViewportBuilder::default()
            .with_inner_size([780.0, 540.0])
            .with_min_inner_size([640.0, 480.0])
            .with_title("全部便笺");
        self.overview = Some((id, builder, Overview::new()));
        self.focus_overview = true;
        false
    }

    fn handle_deleted_notes(&mut self, paths: &[PathBuf]) {
        for path in paths {
            let target = path.to_string_lossy().to_lowercase();
            for index in 0..self.windows.len() {
                let same = self.windows[index]
                    .2
                    .note_path()
                    .is_some_and(|open| open.to_string_lossy().to_lowercase() == target);
                if !same {
                    continue;
                }
                let title = self.fresh_untitled_title(Some(index));
                let window = &mut self.windows[index].2;
                let _ = window.store.sync_note(path, "");
                if window.is_root {
                    // 主窗口不关闭，原地清空成新便笺
                    window.new_note();
                    window.title = title;
                    window.quit_requested = false;
                } else {
                    // 其他便笺窗口直接关闭，未保存修改也丢弃（与原版一致）
                    window.confirm = None;
                    window.force_close = true;
                    window.dirty = false;
                    window.should_close = true;
                }
            }
        }
    }
}

impl eframe::App for NativeApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        crate::theme::sync(ctx);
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
        self.process_attachment_events();
        crate::hud::schedule(ctx);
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
                self.show_latest(ctx);
            }
        }
        for event in crate::deletepaste::take_events() {
            if let Some((_, _, window)) = self
                .windows
                .iter_mut()
                .find(|(_, _, window)| window.instance_id() == event.window_id)
            {
                window.apply_paste_delete(event.ranges, event.media, event.doc_hash);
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
                                crate::hud::status(&error);
                            }
                        });
                    }
                }
            }
        }
    }

    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        crate::native::begin(&ctx, Some(frame));
        crate::theme::sync(&ctx);
        self.ensure_tray(&ctx);
        let mut spawn = usize::from(self.pending_tray_spawn);
        self.pending_tray_spawn = false;
        let mut remove = Vec::new();
        let mut install_request = false;
        let mut overview_request: Option<u64> = None;

        let root_overview = self
            .overview
            .as_ref()
            .is_some_and(|(id, _, _)| *id == egui::ViewportId::ROOT);
        if root_overview {
            self.show_overview_root(ui);
        } else {
            self.windows[0].2.ui_window(ui);
            if self.windows[0].2.window_focused {
                self.last_active = Some(self.windows[0].2.instance_id());
            }
            if self.windows[0].2.take_new_window_request() {
                spawn += 1;
            }
            if self.windows[0].2.take_install_request() {
                install_request = true;
            }
            if self.windows[0].2.take_open_overview_request() {
                overview_request = Some(self.windows[0].2.instance_id());
            }
        }

        for index in 1..self.windows.len() {
            let id = self.windows[index].0;
            let builder = self.windows[index].1.clone();
            let instance_id = self.windows[index].2.instance_id();
            let mut closed = false;
            let mut focused = false;
            let focus = self.windows[index].2.focus_pending;
            let window = &mut self.windows[index].2;
            window.focus_pending = false;
            ctx.show_viewport_immediate(id, builder, |ui, _| {
                crate::native::begin(ui.ctx(), None);
                window.ui_window(ui);
                focused = window.window_focused;
                if focus {
                    ui.ctx().send_viewport_cmd(ViewportCommand::Focus);
                }
                if window.should_close {
                    closed = true;
                }
                crate::native::end();
            });
            if focused {
                self.last_active = Some(instance_id);
            }
            if window.take_new_window_request() {
                spawn += 1;
            }
            if window.take_install_request() {
                install_request = true;
            }
            if window.take_open_overview_request() {
                overview_request.get_or_insert(instance_id);
            }
            if closed {
                remove.push(index);
            }
        }
        self.process_quit_outcome(&ctx);
        if install_request {
            self.start_update_install(&ctx);
        }
        let root_id = self.windows[0].2.instance_id();
        for index in remove.into_iter().rev() {
            let (_, _, window) = self.windows.remove(index);
            crate::prompt::clear(window.instance_id());
            if crate::autoadd::target() == window.instance_id() {
                crate::autoadd::set_target(root_id);
            }
        }
        let defer_overview = overview_request
            .is_some_and(|source| self.handle_overview_request(&ctx, Some(source)));
        for _ in 0..spawn {
            self.spawn_window(&ctx, None);
        }
        if !defer_overview {
            self.show_overview(&ctx);
        }
        // 剪贴栏只在显示时创建窗口，隐藏时让 egui 关闭它，省掉常驻的隐藏窗口。
        // macOS 的剪贴栏是自己创建的 AppKit NSPanel，不需要 egui 视口。
        if self.panel.shown && !crate::panel::NATIVE_WINDOW {
            let position = Some(self.panel.position());
            ctx.show_viewport_deferred(
                crate::panel::viewport_id(),
                crate::panel::builder(true, position),
                |ui, _| {
                    crate::native::begin(ui.ctx(), None);
                    crate::panel::deferred_ui(ui);
                    crate::native::end();
                },
            );
        }
        if crate::hud::is_visible() {
            crate::hud::deferred(&ctx);
        }
        crate::prompt::deferred(&ctx);
        crate::native::end();
    }

    #[cfg(target_os = "windows")]
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if let Err(error) = crate::attachments::cleanup_on_exit() {
            eprintln!("附件清理失败: {error}");
        }
    }

    #[cfg(target_os = "macos")]
    fn on_exit(&mut self) {
        if let Err(error) = crate::attachments::cleanup_on_exit() {
            eprintln!("附件清理失败: {error}");
        }
    }
}

fn latest_target(windows: &[(egui::ViewportId, u64)], last_active: Option<u64>) -> egui::ViewportId {
    windows
        .iter()
        .find(|(_, id)| Some(*id) == last_active)
        .or_else(|| windows.last())
        .map_or(egui::ViewportId::ROOT, |(id, _)| *id)
}

/// 退出确认顺序：当前窗口最先，其余窗口按打开顺序，主窗口最后。
fn quit_order(
    windows: &[(u64, egui::ViewportId)],
    active: Option<u64>,
    root: u64,
) -> Vec<(u64, egui::ViewportId)> {
    let mut order = windows.to_vec();
    order.sort_by_key(|(id, _)| {
        if Some(*id) == active {
            0
        } else if *id == root {
            2
        } else {
            1
        }
    });
    order
}

pub fn window_icon() -> Option<egui::IconData> {
    let image = image::load_from_memory(include_bytes!("../assets/icons/icon.png"))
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

fn settings_title(ui: &mut Ui, width: f32, text: &str) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 22.0), Sense::hover());
    ui.painter().text(
        pos2(rect.min.x, rect.min.y + 12.0),
        Align2::LEFT_CENTER,
        text,
        FontId::new(13.0, FontFamily::Name("bold".into())),
        ui::ink2(),
    );
}

fn settings_row(
    ui: &mut Ui,
    width: f32,
    height: f32,
    first: bool,
    label: &str,
    hint: Option<&str>,
) -> Rect {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), Sense::hover());
    let painter = ui.painter().clone();
    if !first {
        painter.line_segment(
            [
                pos2(rect.min.x, rect.min.y + 0.5),
                pos2(rect.max.x, rect.min.y + 0.5),
            ],
            Stroke::new(1.0, ui::hair()),
        );
    }
    if let Some(hint) = hint {
        painter.text(
            pos2(rect.min.x, rect.center().y - 7.0),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(14.0),
            ui::ink(),
        );
        painter.text(
            pos2(rect.min.x, rect.center().y + 9.0),
            Align2::LEFT_CENTER,
            hint,
            FontId::proportional(12.0),
            ui::ink3(),
        );
    } else {
        painter.text(
            pos2(rect.min.x, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(14.0),
            ui::ink(),
        );
    }
    rect
}

fn settings_note(ui: &mut Ui, width: f32, text: &str) {
    ui.add_space(8.0);
    ui.allocate_ui_with_layout(
        egui::vec2(width, 0.0),
        Layout::top_down(Align::LEFT),
        |ui| {
            ui.set_width(width);
            ui.add(egui::Label::new(RichText::new(text).size(12.5).color(ui::ink2())).wrap());
        },
    );
}

fn settings_error(ui: &mut Ui, width: f32, text: &str) {
    ui.add_space(6.0);
    ui.allocate_ui_with_layout(
        egui::vec2(width, 0.0),
        Layout::top_down(Align::LEFT),
        |ui| {
            ui.set_width(width);
            ui.add(
                egui::Label::new(
                    RichText::new(text)
                        .size(12.5)
                        .color(ui::danger_text()),
                )
                .wrap(),
            );
        },
    );
}

fn settings_path(ui: &mut Ui, width: f32, label: &str, path: &str) {
    ui.add_space(8.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 20.0), Sense::hover());
    let painter = ui.painter().clone();
    painter.text(
        pos2(rect.min.x, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::new(12.0, FontFamily::Name("bold".into())),
        ui::ink2(),
    );
    let label_w = ui::text_width(ui, label, FontId::new(12.0, FontFamily::Name("bold".into())));
    let max_w = (width - label_w - 6.0).max(20.0);
    let galley = fit_text(
        &painter,
        path,
        max_w,
        FontId::proportional(12.0),
        ui::ink3(),
    );
    painter.galley(
        pos2(rect.min.x + label_w + 6.0, rect.center().y - galley.size().y / 2.0),
        galley,
        ui::ink3(),
    );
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

fn push_preedit_atoms(
    job: &mut ParagraphJob,
    text: &str,
    active: Option<(usize, usize)>,
    base: TextFormat,
) {
    let chars: Vec<char> = text.chars().collect();
    let len = chars.len();
    let (a, b) = active
        .map(|(start, end)| (start.min(len), end.min(len).max(start.min(len))))
        .unwrap_or((0, 0));
    for (start, end, is_active) in [(0, a, false), (a, b, true), (b, len, false)] {
        if start >= end {
            continue;
        }
        let segment: String = chars[start..end].iter().collect();
        let mut format = base.clone();
        format.underline = Stroke::new(if is_active { 2.0 } else { 1.5 }, ui::accent());
        if is_active {
            format.background = ui::alpha(ui::accent(), 58);
        }
        job.atom(&segment, 0, format);
    }
}

fn atom_units(ui: &Ui, width: f32, font_size: f32, max_width: f32) -> usize {
    let m_width = ui.fonts_mut(|fonts| {
        fonts
            .layout_no_wrap(
                "M".to_string(),
                FontId::new(font_size, FontFamily::Proportional),
                Color32::BLACK,
            )
            .size()
            .x
    });
    if m_width <= 0.0 {
        return 1;
    }
    let count = (width / m_width).ceil().max(1.0) as usize;
    let fit = (max_width / m_width).floor() as usize;
    if fit >= 1 { count.min(fit) } else { count }
}

/// How many galley rows the character range `start..end` covers.
fn galley_atom_rows(galley: &egui::Galley, start: usize, end: usize) -> usize {
    let mut chars = 0usize;
    let mut rows = 0usize;
    for placed in &galley.rows {
        let row_len = placed.glyphs.len();
        let row_start = chars;
        let row_end = chars + row_len;
        if row_len > 0 && row_end > start && row_start < end {
            rows += 1;
        }
        if row_end >= end {
            break;
        }
        chars = row_end + usize::from(placed.ends_with_newline);
    }
    rows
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

#[cfg(test)]
fn marquee_selection(
    layout: &[ParagraphGeom],
    doc: &NoteDoc,
    rect: Rect,
) -> Option<Selection<usize>> {
    let (media, range) = marquee_hit(layout, doc, rect);
    if let Some((from, to)) = range {
        Some(Selection {
            anchor: from,
            focus: to,
        })
    } else {
        media
            .first()
            .map(|&(paragraph, offset)| Selection::caret(Position::new(paragraph, offset)))
    }
}

fn marquee_hit(
    layout: &[ParagraphGeom],
    doc: &NoteDoc,
    rect: Rect,
) -> (Vec<(usize, usize)>, Option<(Position<usize>, Position<usize>)>) {
    let mut lo: Option<Position<usize>> = None;
    let mut hi: Option<Position<usize>> = None;
    let mut media = Vec::new();
    for geom in layout {
        let Some(cells) = doc.paragraph_cells(geom.index) else {
            continue;
        };
        let blank = cells
            .iter()
            .all(|cell| matches!(cell, Cell::Text('\n', ..)));
        if blank {
            // Empty/newline-only lines have no glyphs to intersect horizontally;
            // use the paragraph's full line box so the marquee can select them.
            if geom.rect.intersects(rect) {
                let start = Position::new(geom.index, 0);
                let end = if !cells.is_empty() {
                    Position::new(geom.index, cells.len())
                } else if geom.index + 1 < doc.paragraph_count() {
                    Position::new(geom.index + 1, 0)
                } else {
                    Position::new(geom.index, 0)
                };
                extend_span(&mut lo, &mut hi, start, end);
            }
        } else {
            let mut cumulative = 0usize;
            for row in &geom.galley.rows {
                let row_rect = row.rect().translate(geom.origin.to_vec2());
                if row_rect.intersects(rect) {
                    let inter = row_rect.intersect(rect);
                    let left = row.char_at(inter.left() - row_rect.left()).0;
                    let right = row.char_at(inter.right() - row_rect.left()).0;
                    extend_span(
                        &mut lo,
                        &mut hi,
                        Position::new(geom.index, geom.map.to_model(cumulative + left)),
                        Position::new(geom.index, geom.map.to_model(cumulative + right)),
                    );
                }
                cumulative += row.glyphs.len() + usize::from(row.ends_with_newline);
            }
        }
        for &(atom_rect, offset) in &geom.atoms {
            if atom_rect.intersects(rect) {
                media.push((geom.index, offset));
            }
        }
    }
    // A trailing empty paragraph has no following position to anchor past it;
    // select the break before it instead so the line is still selectable.
    if let (Some(l), Some(h)) = (&lo, &hi)
        && l == h
        && h.paragraph > 0
        && doc.paragraph_cells(h.paragraph).is_some_and(|cells| cells.is_empty())
    {
        let prev_len = doc.paragraph_cells(h.paragraph - 1).map_or(0, |cells| cells.len());
        lo = Some(Position::new(h.paragraph - 1, prev_len));
    }
    let range = match (lo, hi) {
        (Some(lo), Some(hi)) if lo != hi && doc.range_has_text(&lo, &hi) => Some((lo, hi)),
        _ => None,
    };
    (media, range)
}

fn extend_span(
    lo: &mut Option<Position<usize>>,
    hi: &mut Option<Position<usize>>,
    a: Position<usize>,
    b: Position<usize>,
) {
    for p in [a, b] {
        let key = (p.paragraph, p.offset);
        if lo
            .as_ref()
            .is_none_or(|cur| key < (cur.paragraph, cur.offset))
        {
            *lo = Some(p.clone());
        }
        if hi
            .as_ref()
            .is_none_or(|cur| key > (cur.paragraph, cur.offset))
        {
            *hi = Some(p);
        }
    }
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

/// A selection ending at the start of a blank line covers that line visually,
/// since the line has no characters of its own for the half-open range to hit.
fn blank_end_selected(selection: &Selection<usize>, paragraph: usize) -> bool {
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
    let pos = (paragraph, 0);
    low < pos && pos == high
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

fn viewer_dock_metrics(screen_width: f32) -> (bool, f32, f32) {
    if screen_width >= 968.0 {
        (true, 944.0, 82.0)
    } else {
        (false, 520.0, 120.0)
    }
}

fn paint_viewer_tool_icon(
    painter: &egui::Painter,
    center: Pos2,
    tool: Tool,
    color: Color32,
    size: f32,
) {
    let s = size / 16.0;
    let p = |x: f32, y: f32| pos2(center.x + (x - 8.0) * s, center.y + (y - 8.0) * s);
    match tool {
        Tool::Pen => ui::paint_icon(painter, center, size, Icon::Pencil, color, 1.9),
        Tool::Rect => ui::paint_icon(painter, center, size, Icon::Rect, color, 1.9),
        Tool::Ellipse => ui::paint_icon(painter, center, size, Icon::Ellipse, color, 1.9),
        Tool::Arrow => ui::paint_icon(painter, center, size, Icon::Arrow, color, 1.9),
        Tool::Highlighter => {
            painter.line_segment([p(3.0, 13.0), p(5.8, 5.4)], Stroke::new(2.2, color));
            painter.line_segment([p(6.9, 4.8), p(11.2, 12.0)], Stroke::new(2.2, color));
            painter.line_segment(
                [p(5.8, 5.4), p(6.9, 4.8)],
                Stroke::new(1.7, color),
            );
            painter.line_segment(
                [p(2.4, 14.0), p(13.2, 14.0)],
                Stroke::new(2.4, Color32::from_rgb(255, 214, 10)),
            );
        }
        Tool::Eraser => {
            let a = p(3.4, 11.0);
            let b = p(10.0, 4.4);
            let c = p(12.8, 6.8);
            let d = p(6.2, 13.4);
            let stroke = Stroke::new(1.9, color);
            painter.line_segment([a, b], stroke);
            painter.line_segment([b, c], stroke);
            painter.line_segment([c, d], stroke);
            painter.line_segment([d, a], stroke);
            painter.line_segment([p(6.4, 8.2), p(9.2, 10.4)], Stroke::new(1.6, color));
        }
        Tool::Text => {
            painter.line_segment([p(3.4, 4.4), p(12.6, 4.4)], Stroke::new(2.1, color));
            painter.line_segment([p(8.0, 4.4), p(8.0, 13.4)], Stroke::new(2.1, color));
            painter.line_segment([p(6.0, 13.4), p(10.0, 13.4)], Stroke::new(1.7, color));
        }
    }
}

fn draw_viewer_tool_button(
    ui: &mut Ui,
    painter: &egui::Painter,
    owner: u64,
    index: usize,
    rect: Rect,
    viewer: &mut ViewerState,
    tool: Tool,
    label: &str,
    icon_size: f32,
    label_size: f32,
) {
    let response = ui.interact(
        rect,
        Id::unique(("viewer-tool", owner, index)),
        Sense::click(),
    );
    let active = viewer.tool == tool;
    if active {
        painter.rect_filled(rect, ui::radius(14.0), ui::accent());
    } else if response.hovered() {
        painter.rect_filled(rect, ui::radius(14.0), Color32::from_white_alpha(16));
    }
    let fg = if active {
        Color32::WHITE
    } else {
        Color32::from_rgb(226, 227, 232)
    };
    paint_viewer_tool_icon(
        painter,
        pos2(rect.center().x, rect.min.y + rect.height() * 0.34),
        tool,
        fg,
        icon_size,
    );
    painter.text(
        pos2(rect.center().x, rect.min.y + rect.height() * 0.76),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(label_size),
        if active {
            Color32::WHITE
        } else {
            Color32::from_rgb(166, 167, 176)
        },
    );
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if response.clicked() {
        viewer.select_tool(tool);
    }
}

fn draw_viewer_color_button(
    ui: &mut Ui,
    painter: &egui::Painter,
    owner: u64,
    index: usize,
    center: Pos2,
    color: Color32,
    viewer: &mut ViewerState,
) {
    let rect = Rect::from_center_size(center, vec2(32.0, 32.0));
    let response = ui.interact(
        rect,
        Id::unique(("viewer-color", owner, index)),
        Sense::click(),
    );
    let active = viewer.tool != Tool::Eraser && viewer.color == color;
    if active || response.hovered() {
        painter.circle_stroke(
            center,
            14.5,
            Stroke::new(
                if active { 2.2 } else { 1.2 },
                if active {
                    Color32::WHITE
                } else {
                    Color32::from_white_alpha(100)
                },
            ),
        );
    }
    painter.circle_filled(center, 11.0, color);
    painter.circle_stroke(
        center,
        11.0,
        Stroke::new(1.0, Color32::from_white_alpha(46)),
    );
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if response.clicked() {
        viewer.commit_text_draft();
        viewer.color = color;
    }
}

fn draw_viewer_thickness_button(
    ui: &mut Ui,
    painter: &egui::Painter,
    owner: u64,
    index: usize,
    rect: Rect,
    viewer: &mut ViewerState,
) {
    let response = ui.interact(
        rect,
        Id::unique(("viewer-thickness", owner, index)),
        Sense::click(),
    );
    let active = viewer.stroke_level == index;
    let hovered = response.hovered();
    if active {
        painter.rect_filled(rect, ui::radius(10.0), ui::accent());
    } else if hovered {
        painter.rect_filled(rect, ui::radius(10.0), Color32::from_white_alpha(16));
    }
    let radii = [2.5, 4.0, 5.5, 7.0];
    painter.circle_filled(
        rect.center(),
        radii[index.min(radii.len() - 1)],
        if active {
            Color32::WHITE
        } else if hovered {
            Color32::WHITE
        } else {
            Color32::from_rgb(196, 198, 208)
        },
    );
    let labels = ["细", "中", "粗", "特粗"];
    let response = response.on_hover_text(format!("画笔粗细：{}", labels[index.min(3)]));
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if response.clicked() {
        viewer.commit_text_draft();
        viewer.stroke_level = index;
    }
}

fn draw_viewer_action_button(
    ui: &mut Ui,
    painter: &egui::Painter,
    owner: u64,
    index: usize,
    rect: Rect,
    label: &str,
    font_size: f32,
    viewer: &mut ViewerState,
) {
    let enabled = match index {
        0 => !viewer.history.is_empty(),
        1 => !viewer.future.is_empty(),
        _ => !viewer.annotations.is_empty(),
    };
    let response = ui.interact(
        rect,
        Id::unique(("viewer-action", owner, index)),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let hover = enabled && response.hovered();
    if hover {
        painter.rect_filled(
            rect,
            ui::radius(11.0),
            if index == 2 {
                Color32::from_rgba_unmultiplied(255, 59, 48, 45)
            } else {
                Color32::from_white_alpha(16)
            },
        );
    }
    let color = if !enabled {
        Color32::from_white_alpha(70)
    } else if index == 2 {
        Color32::from_rgb(255, 145, 145)
    } else {
        Color32::from_rgb(236, 236, 240)
    };
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(font_size),
        color,
    );
    if hover {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if response.clicked() && enabled {
        viewer.commit_text_draft();
        match index {
            0 => {
                viewer.future.push(viewer.annotations.clone());
                if let Some(previous) = viewer.history.pop() {
                    viewer.annotations = previous;
                }
            }
            1 => {
                viewer.history.push(viewer.annotations.clone());
                if let Some(next) = viewer.future.pop() {
                    viewer.annotations = next;
                }
            }
            _ => {
                viewer.push_history();
                viewer.annotations.clear();
            }
        }
    }
}

fn draw_viewer_dock(
    ui: &mut Ui,
    painter: &egui::Painter,
    owner: u64,
    viewer: &mut ViewerState,
    dock_rect: Rect,
    single_row: bool,
) {
    ui::shadow(
        painter,
        dock_rect,
        24.0,
        [0, 11],
        30,
        0,
        Color32::from_black_alpha(95),
    );
    painter.rect_filled(dock_rect, ui::radius(24.0), Color32::from_rgb(24, 25, 29));
    painter.rect_stroke(
        dock_rect,
        ui::radius(24.0),
        Stroke::new(1.0, Color32::from_white_alpha(18)),
        StrokeKind::Inside,
    );

    let tools = [
        (Tool::Pen, "画笔"),
        (Tool::Highlighter, "荧光"),
        (Tool::Eraser, "橡皮"),
        (Tool::Rect, "矩形"),
        (Tool::Ellipse, "椭圆"),
        (Tool::Arrow, "箭头"),
        (Tool::Text, "文字"),
    ];
    let colors = [
        Color32::from_rgb(17, 17, 17),
        Color32::from_rgb(255, 59, 48),
        Color32::from_rgb(255, 149, 0),
        Color32::from_rgb(52, 199, 89),
        Color32::from_rgb(0, 122, 255),
    ];
    let actions = ["撤销", "重做", "清空"];

    if single_row {
        let tool_w = 46.0;
        let tool_h = 58.0;
        let tool_sep = 20.0;
        let group_sep = 24.0;
        let thickness_cell = 30.0;
        let color_cell = 32.0;
        let action_w = 62.0;
        let action_h = 34.0;
        let tools_w = tools.len() as f32 * tool_w + 2.0 * tool_sep;
        let thickness_w = VIEWER_STROKE_WIDTHS.len() as f32 * thickness_cell;
        let colors_w = colors.len() as f32 * color_cell;
        let actions_w = actions.len() as f32 * action_w;
        let total = tools_w
            + group_sep
            + thickness_w
            + group_sep
            + colors_w
            + group_sep
            + actions_w;
        let top = dock_rect.min.y + (dock_rect.height() - tool_h) / 2.0;
        let mut x = dock_rect.center().x - total / 2.0;
        for (index, (tool, label)) in tools.iter().enumerate() {
            if index == 3 || index == 6 {
                let sx = x + tool_sep / 2.0;
                painter.line_segment(
                    [pos2(sx, top + 8.0), pos2(sx, top + tool_h - 8.0)],
                    Stroke::new(1.0, Color32::from_white_alpha(24)),
                );
                x += tool_sep;
            }
            let rect = Rect::from_min_size(pos2(x, top), vec2(tool_w, tool_h));
            draw_viewer_tool_button(
                ui, painter, owner, index, rect, viewer, *tool, label, 24.0, 12.0,
            );
            x += tool_w;
        }
        let sep_y0 = dock_rect.min.y + 18.0;
        let sep_y1 = dock_rect.max.y - 18.0;
        let cy = dock_rect.center().y;
        painter.line_segment(
            [pos2(x + group_sep / 2.0, sep_y0), pos2(x + group_sep / 2.0, sep_y1)],
            Stroke::new(1.0, Color32::from_white_alpha(24)),
        );
        x += group_sep;
        for index in 0..VIEWER_STROKE_WIDTHS.len() {
            let rect = Rect::from_min_size(
                pos2(x + (thickness_cell - 28.0) / 2.0, cy - 18.0),
                vec2(28.0, 36.0),
            );
            draw_viewer_thickness_button(ui, painter, owner, index, rect, viewer);
            x += thickness_cell;
        }
        painter.line_segment(
            [pos2(x + group_sep / 2.0, sep_y0), pos2(x + group_sep / 2.0, sep_y1)],
            Stroke::new(1.0, Color32::from_white_alpha(24)),
        );
        x += group_sep;
        for (index, color) in colors.iter().enumerate() {
            draw_viewer_color_button(
                ui,
                painter,
                owner,
                index,
                pos2(x + color_cell / 2.0, cy),
                *color,
                viewer,
            );
            x += color_cell;
        }
        painter.line_segment(
            [pos2(x + group_sep / 2.0, sep_y0), pos2(x + group_sep / 2.0, sep_y1)],
            Stroke::new(1.0, Color32::from_white_alpha(24)),
        );
        x += group_sep;
        for (index, label) in actions.iter().enumerate() {
            let rect = Rect::from_min_size(
                pos2(x, cy - action_h / 2.0),
                vec2(action_w, action_h),
            );
            draw_viewer_action_button(ui, painter, owner, index, rect, label, 14.0, viewer);
            x += action_w;
        }
    } else {
        let tool_w = 46.0;
        let tool_h = 58.0;
        let tool_sep = 18.0;
        let tools_w = tools.len() as f32 * tool_w + 2.0 * tool_sep;
        let top = dock_rect.min.y + 10.0;
        let mut x = dock_rect.center().x - tools_w / 2.0;
        for (index, (tool, label)) in tools.iter().enumerate() {
            if index == 3 || index == 6 {
                let sx = x + tool_sep / 2.0;
                painter.line_segment(
                    [pos2(sx, top + 8.0), pos2(sx, top + tool_h - 8.0)],
                    Stroke::new(1.0, Color32::from_white_alpha(24)),
                );
                x += tool_sep;
            }
            let rect = Rect::from_min_size(pos2(x, top), vec2(tool_w, tool_h));
            draw_viewer_tool_button(
                ui, painter, owner, index, rect, viewer, *tool, label, 24.0, 12.0,
            );
            x += tool_w;
        }
        let row2_y = dock_rect.min.y + 95.0;
        let mut cx = dock_rect.min.x + 20.0;
        for (index, color) in colors.iter().enumerate() {
            draw_viewer_color_button(
                ui,
                painter,
                owner,
                index,
                pos2(cx + 16.0, row2_y),
                *color,
                viewer,
            );
            cx += 32.0;
        }
        painter.line_segment(
            [
                pos2(dock_rect.min.x + 190.0, row2_y - 16.0),
                pos2(dock_rect.min.x + 190.0, row2_y + 16.0),
            ],
            Stroke::new(1.0, Color32::from_white_alpha(24)),
        );
        let mut tx = dock_rect.min.x + 200.0;
        for index in 0..VIEWER_STROKE_WIDTHS.len() {
            let rect = Rect::from_min_size(pos2(tx, row2_y - 18.0), vec2(28.0, 36.0));
            draw_viewer_thickness_button(ui, painter, owner, index, rect, viewer);
            tx += 28.0;
        }
        painter.line_segment(
            [
                pos2(dock_rect.min.x + 324.0, row2_y - 16.0),
                pos2(dock_rect.min.x + 324.0, row2_y + 16.0),
            ],
            Stroke::new(1.0, Color32::from_white_alpha(24)),
        );
        let action_w = 56.0;
        let action_h = 34.0;
        let mut ax = dock_rect.min.x + 332.0;
        for (index, label) in actions.iter().enumerate() {
            let rect = Rect::from_min_size(
                pos2(ax, row2_y - action_h / 2.0),
                vec2(action_w, action_h),
            );
            draw_viewer_action_button(ui, painter, owner, index, rect, label, 13.5, viewer);
            ax += action_w;
        }
    }
}

#[cfg(target_os = "windows")]
fn win_pressed() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LWIN, VK_RWIN};
    unsafe {
        GetAsyncKeyState(VK_LWIN.0 as i32) < 0 || GetAsyncKeyState(VK_RWIN.0 as i32) < 0
    }
}

#[cfg(not(target_os = "windows"))]
fn win_pressed() -> bool {
    false
}

fn combo_name(
    key: Key,
    physical_key: Option<Key>,
    modifiers: Modifiers,
    win: bool,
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
    if win {
        parts.push("Win".to_string());
    }
    if parts.is_empty() {
        return None;
    }
    parts.push(name.to_string());
    Some(parts.join("+"))
}


fn setup_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let mut proportional = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();

    if let Some(font) = regular_font() {
        fonts.font_data.insert("msyh".to_string(), Arc::new(font));
        proportional.insert(0, "msyh".to_string());
    }
    fonts
        .families
        .insert(FontFamily::Proportional, proportional.clone());

    let mut bold_family = proportional.clone();
    if let Some(font) = bold_font() {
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

#[cfg(target_os = "windows")]
fn regular_font() -> Option<FontData> {
    map_font_index(Path::new(r"C:\Windows\Fonts\msyh.ttc"), 0)
}

#[cfg(target_os = "windows")]
fn bold_font() -> Option<FontData> {
    map_font_index(Path::new(r"C:\Windows\Fonts\msyhbd.ttc"), 0)
}

/// macOS 26 的 PingFang 系统字体位于 AssetsV2；找不到时退回 Hiragino / STHeiti。
#[cfg(target_os = "macos")]
fn pingfang_path() -> Option<PathBuf> {
    let direct = PathBuf::from("/System/Library/Fonts/PingFang.ttc");
    if direct.exists() {
        return Some(direct);
    }
    let root = Path::new("/System/Library/AssetsV2/com_apple_MobileAsset_Font8");
    for entry in fs::read_dir(root).ok()?.flatten() {
        let candidate = entry.path().join("AssetData").join("PingFang.ttc");
        if candidate.exists() {
            return Some(candidate);
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn regular_font() -> Option<FontData> {
    if let Some(path) = pingfang_path() {
        // PingFang.ttc 第 4 个 face（index 3）是 PingFangSC-Regular
        if let Some(font) = map_font_index(&path, 3) {
            return Some(font);
        }
    }
    [
        "/System/Library/Fonts/Hiragino Sans GB.ttc",
        "/System/Library/Fonts/STHeiti Light.ttc",
        "/Library/Fonts/Arial Unicode.ttf",
        "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
    ]
    .iter()
    .find_map(|path| map_font_index(Path::new(path), 0))
}

#[cfg(target_os = "macos")]
fn bold_font() -> Option<FontData> {
    if let Some(path) = pingfang_path() {
        // index 11 是 PingFangSC-Semibold
        if let Some(font) = map_font_index(&path, 11) {
            return Some(font);
        }
    }
    [
        "/System/Library/Fonts/STHeiti Medium.ttc",
        "/System/Library/Fonts/Hiragino Sans GB.ttc",
    ]
    .iter()
    .find_map(|path| map_font_index(Path::new(path), 0))
}

// System CJK fonts are ~20 MB each; mapping them keeps untouched glyph pages out of private memory.
fn map_font_index(path: &Path, index: u32) -> Option<FontData> {
    let file = fs::File::open(path).ok()?;
    let map = unsafe { memmap2::Mmap::map(&file).ok()? };
    Some(FontData::from_blob(Arc::new(map), index))
}

fn load_save_dir() -> Option<PathBuf> {
    settings::save_dir()
}

/// 窗口里已有或保存目录里已有的名字；用于新便笺的 Windows 风格重名编号。
fn taken_untitled_names(open_titles: &[String]) -> Vec<String> {
    let mut taken = open_titles.to_vec();
    if let Some(dir) = load_save_dir() {
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file() {
                    if let Some(stem) = path.file_stem() {
                        taken.push(stem.to_string_lossy().into_owned());
                    }
                }
            }
        }
    }
    taken
}

fn is_default_untitled(title: &str) -> bool {
    title == UNTITLED
        || title
            .strip_prefix(&format!("{UNTITLED} ("))
            .and_then(|rest| rest.strip_suffix(')'))
            .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
}

fn next_untitled(taken: &[String]) -> String {
    let mut title = UNTITLED.to_string();
    let mut n = 2;
    while taken
        .iter()
        .any(|name| name.to_lowercase() == title.to_lowercase())
    {
        title = format!("{UNTITLED} ({n})");
        n += 1;
    }
    title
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_paragraph_head_drags_normal_selection_body_starts_marquee() {
        let ctx = egui::Context::default();
        let mut app = DesknoteApp::new_window(&ctx, None, false);
        app.doc = NoteDoc::from_html("<p>abc</p><p></p><p>def</p>");
        let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0));
        let run = |app: &mut DesknoteApp, events: Vec<Event>| {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| app.ui_window(ui));
            out.textures_delta.clear();
        };
        run(&mut app, vec![]);
        run(&mut app, vec![]);
        let head = app.layout[1].origin + egui::vec2(2.0, 10.0);
        let body = app.layout[1].origin + egui::vec2(100.0, 10.0);
        let target = app.layout[2].origin + egui::vec2(120.0, 10.0);
        let mods = Modifiers::default();
        let button = |pos: Pos2, pressed: bool| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: mods,
        };
        // 点击空行仍把光标放到空行
        run(&mut app, vec![Event::PointerMoved(body)]);
        run(&mut app, vec![Event::PointerMoved(body), button(body, true)]);
        run(&mut app, vec![Event::PointerMoved(body), button(body, false)]);
        let selection = app.editor.selection().unwrap();
        assert_eq!((selection.anchor.paragraph, selection.anchor.offset), (1, 0));
        assert_eq!((selection.focus.paragraph, selection.focus.offset), (1, 0));
        // 从空行首部起拖触发常规选区
        run(&mut app, vec![Event::PointerMoved(head)]);
        run(&mut app, vec![Event::PointerMoved(head), button(head, true)]);
        run(&mut app, vec![Event::PointerMoved(head + (target - head) * 0.5)]);
        run(&mut app, vec![Event::PointerMoved(target)]);
        run(&mut app, vec![Event::PointerMoved(target), button(target, false)]);
        assert!(app.marquee.is_none());
        let selection = app.editor.selection().unwrap();
        assert_eq!((selection.anchor.paragraph, selection.anchor.offset), (1, 0));
        assert_eq!((selection.focus.paragraph, selection.focus.offset), (2, 3));
        // 从空行其余空白处起拖仍触发框选
        run(&mut app, vec![Event::PointerMoved(body)]);
        run(&mut app, vec![Event::PointerMoved(body), button(body, true)]);
        run(&mut app, vec![Event::PointerMoved(body + (target - body) * 0.5)]);
        run(&mut app, vec![Event::PointerMoved(target)]);
        assert!(app.marquee.is_some());
        run(&mut app, vec![Event::PointerMoved(target), button(target, false)]);
    }

    #[test]
    fn drag_after_media_starts_marquee() {
        let ctx = egui::Context::default();
        let mut app = DesknoteApp::new_window(&ctx, None, false);
        app.doc = NoteDoc::from_html(
            "<p><img src=\"attachment://0123456789abcdef\"></p><p>abc</p>",
        );
        let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0));
        let run = |app: &mut DesknoteApp, events: Vec<Event>| {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| app.ui_window(ui));
            out.textures_delta.clear();
        };
        run(&mut app, vec![]);
        run(&mut app, vec![]);
        let after = app.layout[0].origin + egui::vec2(300.0, 10.0);
        let target = app.layout[1].origin + egui::vec2(30.0, 10.0);
        let mods = Modifiers::default();
        let button = |pos: Pos2, pressed: bool| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: mods,
        };
        run(&mut app, vec![Event::PointerMoved(after)]);
        run(&mut app, vec![Event::PointerMoved(after), button(after, true)]);
        run(&mut app, vec![Event::PointerMoved(after + (target - after) * 0.5)]);
        run(&mut app, vec![Event::PointerMoved(target)]);
        assert!(app.marquee.is_some());
        run(&mut app, vec![Event::PointerMoved(target), button(target, false)]);
    }

    #[test]
    fn marquee_selects_blank_lines() {
        let ctx = egui::Context::default();
        let mut app = DesknoteApp::new_window(&ctx, None, false);
        app.doc = NoteDoc::from_html("<p>abc</p><p></p><p>def</p>");
        let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0));
        let run = |app: &mut DesknoteApp| {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| app.ui_window(ui));
            out.textures_delta.clear();
        };
        run(&mut app);
        run(&mut app);
        let blank = app.layout[1].rect;
        let hit = marquee_selection(&app.layout, &app.doc, blank.shrink(2.0)).unwrap();
        assert_eq!((hit.anchor.paragraph, hit.anchor.offset), (1, 0));
        assert_eq!((hit.focus.paragraph, hit.focus.offset), (2, 0));
        // 连同上一行文字一起框选时，空行仍被包含在选区内
        let both = Rect::from_min_max(app.layout[0].rect.min, blank.max);
        let hit = marquee_selection(&app.layout, &app.doc, both.shrink(2.0)).unwrap();
        assert_eq!((hit.anchor.paragraph, hit.anchor.offset), (0, 0));
        assert_eq!((hit.focus.paragraph, hit.focus.offset), (2, 0));
        assert!(position_selected(&hit, 1, 0));
        // 文末空行也能单独框选
        app.doc = NoteDoc::from_html("<p>abc</p><p></p>");
        run(&mut app);
        run(&mut app);
        let hit = marquee_selection(&app.layout, &app.doc, app.layout[1].rect.shrink(2.0)).unwrap();
        assert_eq!((hit.anchor.paragraph, hit.anchor.offset), (0, 3));
        assert_eq!((hit.focus.paragraph, hit.focus.offset), (1, 0));
        assert!(blank_end_selected(&hit, 1));
    }

    #[test]
    fn latest_target_prefers_last_active_and_falls_back_to_newest() {
        let other = egui::ViewportId::from_hash_of("note-window");
        let ids = [(egui::ViewportId::ROOT, 1), (other, 2)];
        assert_eq!(latest_target(&ids, Some(2)), other);
        assert_eq!(latest_target(&ids, Some(1)), egui::ViewportId::ROOT);
        assert_eq!(latest_target(&ids, Some(9)), other);
        assert_eq!(latest_target(&ids, None), other);
        assert_eq!(latest_target(&[], Some(1)), egui::ViewportId::ROOT);
    }

    #[test]
    fn quit_order_starts_from_active_window_and_ends_with_root() {
        let other = egui::ViewportId::from_hash_of("note-window");
        let windows = [
            (1, egui::ViewportId::ROOT),
            (2, other),
            (3, egui::ViewportId::from_hash_of("note-window-2")),
        ];
        let ids = |order: Vec<(u64, egui::ViewportId)>| order.into_iter().map(|(id, _)| id).collect::<Vec<_>>();
        assert_eq!(ids(quit_order(&windows, Some(3), 1)), vec![3, 2, 1]);
        assert_eq!(ids(quit_order(&windows, Some(1), 1)), vec![1, 2, 3]);
        assert_eq!(ids(quit_order(&windows, None, 1)), vec![2, 3, 1]);
    }

    #[test]
    fn next_untitled_numbers_duplicates_like_windows() {
        assert_eq!(next_untitled(&[]), UNTITLED);
        assert_eq!(next_untitled(&["无标题便笺".to_string()]), "无标题便笺 (2)");
        assert_eq!(
            next_untitled(&["无标题便笺".to_string(), "无标题便笺 (2)".to_string()]),
            "无标题便笺 (3)"
        );
    }

    #[test]
    fn blank_clean_only_for_untouched_untitled_notes() {
        let ctx = egui::Context::default();
        let mut app = DesknoteApp::new_window(&ctx, None, false);
        assert!(app.is_blank_clean());
        app.title = next_untitled(&[UNTITLED.to_string()]);
        assert!(app.is_blank_clean());
        app.title = "我的便笺".to_string();
        assert!(!app.is_blank_clean());
        app.title = UNTITLED.to_string();
        app.dirty = true;
        assert!(!app.is_blank_clean());
        app.dirty = false;
        app.doc = NoteDoc::from_html("<p>内容</p>");
        assert!(!app.is_blank_clean());
        app.doc = NoteDoc::empty();
        app.path = Some(PathBuf::from("note.html"));
        assert!(!app.is_blank_clean());
    }

    #[test]
    fn title_rename_rejects_invalid_chars_and_untitled_stays_clean() {
        let ctx = egui::Context::default();
        let mut app = DesknoteApp::new_window(&ctx, None, false);
        app.title_draft = "a/b".to_string();
        app.title_editing = true;
        app.commit_title();
        assert_eq!(app.title, UNTITLED);
        assert!(app.message.as_deref().is_some_and(|m| m.contains("不能有")));
        app.title_draft = "新名字".to_string();
        app.title_editing = true;
        app.commit_title();
        assert_eq!(app.title, "新名字");
        assert!(!app.dirty);
    }

    #[test]
    fn cross_paragraph_drag_selection_has_no_stale_highlight() {
        let ctx = egui::Context::default();
        let mut app = DesknoteApp::new_window(&ctx, None, false);
        app.doc = NoteDoc::from_html(
            "<p>first paragraph text</p><p>second paragraph text</p><p>third paragraph text</p>",
        );
        let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0));
        let texts = [
            "first paragraph text",
            "second paragraph text",
            "third paragraph text",
        ];
        let mut base: HashMap<String, Vec<usize>> = HashMap::new();
        let mut t = 0.0;
        let mut run = |app: &mut DesknoteApp, events: Vec<Event>| {
            t += 0.016;
            // Painting uses the selection frozen at the start of the frame;
            // pointer updates made while paragraphs paint show on the next one.
            let sel = app.editor.selection().cloned();
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                time: Some(t),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| app.ui_window(ui));
            for (index, text) in texts.iter().enumerate() {
                let galley = out
                    .shapes
                    .iter()
                    .find_map(|clipped| match &clipped.shape {
                        egui::epaint::Shape::Text(shape) if shape.galley.job.text == *text => {
                            Some(shape.galley.clone())
                        }
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("no text shape for {text}"));
                let lens: Vec<usize> = galley
                    .rows
                    .iter()
                    .map(|row| row.row.visuals.mesh.indices.len())
                    .collect();
                let expected = {
                    let sel = sel.as_ref();
                    match sel {
                        Some(selection) if !selection.is_caret() => {
                            let a = (selection.anchor.paragraph, selection.anchor.offset);
                            let f = (selection.focus.paragraph, selection.focus.offset);
                            let len = text.chars().count();
                            if a.0 == index && f.0 == index {
                                a.1 != f.1
                            } else if a.0 == index {
                                if a.0 < f.0 { a.1 < len } else { a.1 > 0 }
                            } else if f.0 == index {
                                if a.0 < f.0 { f.1 > 0 } else { f.1 < len }
                            } else {
                                index > a.0.min(f.0) && index < a.0.max(f.0)
                            }
                        }
                        _ => false,
                    }
                };
                match base.get(*text) {
                    Some(base_lens) => {
                        let painted = lens
                            .iter()
                            .zip(base_lens)
                            .any(|(now, base)| now > base);
                        assert_eq!(
                            painted, expected,
                            "frame {t} paragraph {index} sel={sel:?} lens={lens:?} base={base_lens:?}"
                        );
                    }
                    None => {
                        assert!(!expected);
                        base.insert((*text).to_string(), lens);
                    }
                }
            }
            out.textures_delta.clear();
        };
        run(&mut app, vec![]);
        run(&mut app, vec![]);
        let p0 = app.layout[0].origin + egui::vec2(20.0, 10.0);
        let p1 = app.layout[1].origin + egui::vec2(30.0, 10.0);
        let p2 = app.layout[2].origin + egui::vec2(40.0, 10.0);
        let mods = Modifiers::default();
        let button = |pos: Pos2, pressed: bool| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: mods,
        };
        // 向下拖选：跨入第二段的那一帧，第三段不能出现整段误高亮
        run(&mut app, vec![Event::PointerMoved(p0)]);
        run(&mut app, vec![Event::PointerMoved(p0), button(p0, true)]);
        run(&mut app, vec![Event::PointerMoved(p0 + egui::vec2(60.0, 0.0))]);
        run(&mut app, vec![]);
        run(&mut app, vec![Event::PointerMoved(p0 + egui::vec2(60.0, 20.0))]);
        run(&mut app, vec![Event::PointerMoved(p1)]);
        run(&mut app, vec![]);
        run(&mut app, vec![Event::PointerMoved(p1 + egui::vec2(30.0, 0.0))]);
        run(&mut app, vec![Event::PointerMoved(p2)]);
        run(&mut app, vec![]);
        run(&mut app, vec![Event::PointerMoved(p2 + egui::vec2(50.0, 0.0)), button(p2, false)]);
        run(&mut app, vec![]);
        // 向上拖选同样不能污染选区外的段落
        let p2b = app.layout[2].origin + egui::vec2(150.0, 10.0);
        run(&mut app, vec![Event::PointerMoved(p2b)]);
        run(&mut app, vec![Event::PointerMoved(p2b), button(p2b, true)]);
        run(&mut app, vec![Event::PointerMoved(p1 + egui::vec2(150.0, 10.0))]);
        run(&mut app, vec![]);
        run(&mut app, vec![Event::PointerMoved(p0 + egui::vec2(100.0, 10.0))]);
        run(&mut app, vec![Event::PointerMoved(p0 + egui::vec2(100.0, 10.0)), button(p0, false)]);
        run(&mut app, vec![]);
    }

    #[test]
    fn overriding_scroll_target_keeps_viewport_position() {
        let ctx = egui::Context::default();
        let mut offset = 0.0;
        for frame in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0))),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                let mut area = ScrollArea::vertical();
                if frame == 0 {
                    area = area.vertical_scroll_offset(300.0);
                }
                let out = area.show(ui, |ui| {
                    for line in 0..200 {
                        ui.label(format!("row {line}"));
                    }
                    if frame == 1 {
                        // 模拟 egui_richedit 把文末光标滚进视口后，再用当前视口覆盖滚动目标
                        let far_below = Rect::from_min_size(
                            ui.min_rect().min + egui::vec2(0.0, 5000.0),
                            egui::vec2(10.0, 10.0),
                        );
                        ui.scroll_to_rect(far_below, None);
                        ui.scroll_to_rect(ui.clip_rect(), None);
                    }
                });
                offset = out.state.unclamped_offset().y;
            });
            output.textures_delta.clear();
        }
        assert_eq!(offset, 300.0);
    }

    #[test]
    fn preedit_atoms_split_active_range() {
        let mut job = ParagraphJob::new(LayoutJob::default());
        let base = text_format(Marks::default(), Color32::BLACK, 16.0, 25.0);
        push_preedit_atoms(&mut job, "ni'hao", Some((2, 4)), base);
        let job = job.layout_job();
        assert_eq!(job.text, "ni'hao");
        assert_eq!(job.sections.len(), 3);
        assert_eq!(job.sections[1].format.background, ui::alpha(ui::accent(), 58));
        assert_eq!(job.sections[0].format.background, Color32::TRANSPARENT);
    }

    #[test]
    fn preedit_atoms_without_active_range_stay_one_run() {
        let mut job = ParagraphJob::new(LayoutJob::default());
        let base = text_format(Marks::default(), Color32::BLACK, 16.0, 25.0);
        push_preedit_atoms(&mut job, "shi", None, base);
        assert_eq!(job.layout_job().text, "shi");
        assert_eq!(job.layout_job().sections.len(), 1);
    }

    #[test]
    fn mouse_selection_clears_media_highlight() {
        let ctx = egui::Context::default();
        let mut app = DesknoteApp::new_window(&ctx, None, false);
        app.doc = NoteDoc::from_html(
            "<p><img src=\"attachment://0123456789abcdef\"></p><p>abc</p>",
        );
        let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0));
        let run = |app: &mut DesknoteApp, events: Vec<Event>| {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| app.ui_window(ui));
            out.textures_delta.clear();
        };
        run(&mut app, vec![]);
        run(&mut app, vec![]);
        app.selected_media.insert((0, 0));
        app.extra_ranges
            .push((Position::new(1, 0), Position::new(1, 1)));
        app.editor.select(Selection::caret(Position::new(0, 0)));
        let target = app.layout[1].origin + egui::vec2(5.0, 10.0);
        let button = |pressed: bool| Event::PointerButton {
            pos: target,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::default(),
        };
        run(&mut app, vec![Event::PointerMoved(target)]);
        run(&mut app, vec![Event::PointerMoved(target), button(true)]);
        run(&mut app, vec![Event::PointerMoved(target), button(false)]);
        assert!(app.selected_media.is_empty());
        assert!(app.extra_ranges.is_empty());
    }

    #[test]
    fn image_multi_selection_supports_ctrl_toggle_and_shift_range() {
        let ctx = egui::Context::default();
        let mut app = DesknoteApp::new_window(&ctx, None, false);
        app.doc = NoteDoc::from_html(
            "<p><img src=\"attachment://0123456789abcdef\"><img src=\"attachment://fedcba9876543210\"><img src=\"attachment://1111111111111111\"></p>",
        );
        app.click_image_selection((0, 0), false, false);
        assert_eq!(app.selected_media.iter().copied().collect::<Vec<_>>(), vec![(0, 0)]);
        app.click_image_selection((0, 2), true, false);
        assert_eq!(
            app.selected_media.iter().copied().collect::<Vec<_>>(),
            vec![(0, 0), (0, 2)]
        );
        app.click_image_selection((0, 1), false, true);
        assert_eq!(
            app.selected_media.iter().copied().collect::<Vec<_>>(),
            vec![(0, 0), (0, 1), (0, 2)]
        );
        app.click_image_selection((0, 0), true, false);
        assert_eq!(
            app.selected_media.iter().copied().collect::<Vec<_>>(),
            vec![(0, 1), (0, 2)]
        );
    }

    #[test]
    fn auto_add_inserts_at_caret_and_moves_caret_after_content() {
        let ctx = egui::Context::default();
        let mut app = DesknoteApp::new_window(&ctx, None, false);
        app.doc = NoteDoc::from_html("<p>旧内容</p>");
        app.editor.select(Selection::caret(Position::new(0, 1)));
        assert!(app.apply_auto_add(
            1,
            crate::autoadd::AutoContent::Text("新内容".to_string()),
        ));
        assert_eq!(
            app.editor.selection().map(|sel| sel.focus.clone()),
            Some(Position::new(1, 3))
        );
        assert_eq!(app.doc.to_html(), "<p>旧</p><p>新内容</p><p>内容</p>");
        assert!(app.apply_auto_add(
            2,
            crate::autoadd::AutoContent::Image(
                "attachment://0123456789abcdef".to_string(),
            ),
        ));
        assert_eq!(
            app.editor.selection().map(|sel| sel.focus.clone()),
            Some(Position::new(2, 1))
        );
        assert_eq!(
            app.doc.to_html(),
            "<p>旧</p><p>新内容</p><p><img src=\"attachment://0123456789abcdef\"></p><p>内容</p>"
        );

        // 有选区时插入到光标（focus）处，不删除选区里用户原有内容
        app.doc = NoteDoc::from_html("<p>旧内容</p>");
        app.editor.select(Selection {
            anchor: Position::new(0, 0),
            focus: Position::new(0, 1),
        });
        assert!(app.apply_auto_add(
            3,
            crate::autoadd::AutoContent::Text("新".to_string()),
        ));
        assert_eq!(app.doc.to_html(), "<p>旧</p><p>新</p><p>内容</p>");
        assert_eq!(
            app.editor.selection().map(|sel| sel.focus.clone()),
            Some(Position::new(1, 1))
        );
    }

    #[test]
    fn additive_marquee_keeps_previous_primary_as_extra_range() {
        let ctx = egui::Context::default();
        let mut app = DesknoteApp::new_window(&ctx, None, false);
        app.doc = NoteDoc::from_html("<p>abcdefgh</p>");
        app.editor.select(Selection {
            anchor: Position::new(0, 0),
            focus: Position::new(0, 2),
        });
        app.apply_additive_marquee(
            Some((Position::new(0, 3), Position::new(0, 5))),
            Vec::new(),
        );
        assert_eq!(app.extra_ranges, vec![(Position::new(0, 0), Position::new(0, 2))]);
        app.apply_additive_marquee(
            Some((Position::new(0, 0), Position::new(0, 1))),
            Vec::new(),
        );
        assert_eq!(
            app.extra_ranges,
            vec![
                (Position::new(0, 1), Position::new(0, 2)),
                (Position::new(0, 3), Position::new(0, 5)),
            ]
        );
        app.apply_additive_marquee(None, vec![(0, 2)]);
        assert!(app.selected_media.contains(&(0, 2)));
        assert!(!app.extra_ranges.is_empty());
        app.apply_plain_marquee(None, vec![(0, 1)]);
        assert!(app.extra_ranges.is_empty());
        assert_eq!(app.selected_media.iter().copied().collect::<Vec<_>>(), vec![(0, 1)]);
    }

    #[test]
    fn hotkey_combo_supports_win_modifier() {
        let modifiers = Modifiers {
            alt: true,
            ..Default::default()
        };
        let combo = combo_name(Key::A, None, modifiers, true).unwrap();
        assert_eq!(combo, "Alt+Win+A");
        assert_eq!(
            combo_name(Key::A, None, Modifiers::COMMAND, false).unwrap(),
            "Ctrl+A"
        );
        assert!(combo_name(Key::ArrowLeft, None, Modifiers::COMMAND, false).is_none());
    }

    #[test]
    fn marquee_selects_rows_inside_rect_only() {
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(Default::default(), |_ui| {
            let mut job = ParagraphJob::new(LayoutJob {
                wrap: TextWrapping {
                    max_width: 200.0,
                    ..Default::default()
                },
                ..Default::default()
            });
            job.text(
                "hello world",
                text_format(Marks::default(), Color32::BLACK, 16.0, 25.0),
            );
            let (job, map) = job.into_parts();
            let galley = ctx.fonts_mut(|fonts| fonts.layout_job(job));
            let origin = pos2(100.0, 100.0);
            let geom = ParagraphGeom {
                index: 0,
                rect: Rect::from_min_size(origin, galley.rect.size()),
                origin,
                galley: galley.clone(),
                map,
                atoms: Vec::new(),
            };
            let doc = NoteDoc::from_html("<p>hello world</p>");
            let row_rect = galley.rows[0].rect().translate(origin.to_vec2());
            let hit = marquee_selection(
                std::slice::from_ref(&geom),
                &doc,
                row_rect.expand(2.0),
            )
            .unwrap();
            assert_eq!(hit.anchor, Position::new(0, 0));
            assert_eq!(hit.focus, Position::new(0, 11));
            assert!(
                marquee_selection(
                    std::slice::from_ref(&geom),
                    &doc,
                    Rect::from_min_size(
                        origin + egui::vec2(0.0, 100.0),
                        egui::vec2(50.0, 20.0),
                    ),
                )
                .is_none()
            );
        });
        output.textures_delta.clear();
    }
    #[test]
    fn blur_color_image_keeps_flat_color_and_smooths_edges() {
        let flat = egui::ColorImage::filled([32, 16], Color32::from_rgb(10, 20, 30));
        let blurred = blur_color_image(&flat);
        assert_eq!(blurred.size, [2, 1]);
        assert!(blurred.pixels.iter().all(|p| (p.r() as i32 - 10).abs() <= 1
            && (p.g() as i32 - 20).abs() <= 1
            && (p.b() as i32 - 30).abs() <= 1));
        let mut split = egui::ColorImage::filled([64, 16], Color32::BLACK);
        for y in 0..16 {
            for x in 32..64 {
                split.pixels[y * 64 + x] = Color32::WHITE;
            }
        }
        let blurred = blur_color_image(&split);
        let left = blurred.pixels[0].r();
        let right = blurred.pixels[blurred.size[0] - 1].r();
        assert!(left < right, "blurred halves should keep contrast: {left} vs {right}");
    }

}
