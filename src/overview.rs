//! All-notes overview window: scans the configured save directory.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use eframe::egui::text::{LayoutJob, TextFormat, TextWrapping};
use eframe::egui::{
    self, Align, Align2, Color32, ColorImage, CornerRadius, FontFamily, FontId, Id, Modifiers, Pos2,
    Rect, ScrollArea, Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui,
    pos2, vec2,
};

use crate::attachments::{AttachmentStore, open_path, reveal_path};
use crate::document::{Cell, Media, parse_html};
use crate::settings;
use crate::ui::{self, Icon, PillStyle};

const PREVIEW_BYTES: usize = 256 * 1024;
const MAX_NOTES: usize = 200;
const CARD_WIDTH: f32 = 220.0;
const CARD_HEIGHT: f32 = 150.0;
const HEAD_HEIGHT: f32 = 28.0;
const COL_GAP: f32 = 32.0;
const ROW_GAP: f32 = 26.0;

pub enum OverviewAction {
    NewNote,
    OpenNote(PathBuf),
    DeleteNotes(Vec<PathBuf>),
}

struct NoteEntry {
    path: PathBuf,
    title: String,
    created: SystemTime,
    preview: String,
    first_image: Option<String>,
}

#[derive(Clone)]
enum MenuKind {
    More,
    Card(PathBuf),
    Background,
}

struct OverviewPopup {
    pos: Pos2,
    kind: MenuKind,
    opened: f64,
}

pub struct Overview {
    dir: Option<PathBuf>,
    entries: Vec<NoteEntry>,
    query: String,
    error: Option<String>,
    delete_targets: Option<Vec<PathBuf>>,
    should_close: bool,
    loaded: bool,
    store: AttachmentStore,
    textures: HashMap<String, Option<TextureHandle>>,
    selecting: bool,
    selected: BTreeSet<PathBuf>,
    marquee: Option<(Pos2, Pos2)>,
    card_rects: Vec<(PathBuf, Rect)>,
    was_focused: bool,
    popup: Option<OverviewPopup>,
    focus_search: bool,
    empty_action_clicked: bool,
}

impl Overview {
    pub fn new() -> Self {
        Self {
            dir: None,
            entries: Vec::new(),
            query: String::new(),
            error: None,
            delete_targets: None,
            should_close: false,
            loaded: false,
            store: AttachmentStore::load(),
            textures: HashMap::new(),
            selecting: false,
            selected: BTreeSet::new(),
            marquee: None,
            card_rects: Vec::new(),
            was_focused: false,
            popup: None,
            focus_search: false,
            empty_action_clicked: false,
        }
    }

    fn draw_empty(
        &mut self,
        ui: &mut Ui,
        screen: Rect,
        icon: Icon,
        title: &str,
        body: &str,
        action: Option<(&str, PillStyle)>,
        top_pad: f32,
    ) -> f32 {
        let painter = ui.painter().clone();
        let cx = screen.center().x;
        let mut y = screen.min.y + 76.0 + top_pad;
        let icon_rect = Rect::from_center_size(pos2(cx, y + 34.0), vec2(68.0, 68.0));
        painter.rect_filled(icon_rect, CornerRadius::same(20), ui::card());
        ui::paint_icon(
            &painter,
            icon_rect.center(),
            30.0,
            icon,
            ui::ink3(),
            1.9,
        );
        y += 68.0 + 20.0;
        painter.text(
            pos2(cx, y + 11.0),
            Align2::CENTER_CENTER,
            title,
            FontId::new(17.0, FontFamily::Name("bold".into())),
            ui::ink(),
        );
        y += 22.0 + 8.0;
        let mut job = LayoutJob::default();
        job.wrap = TextWrapping {
            max_width: 380.0,
            ..Default::default()
        };
        job.halign = Align::Center;
        let mut format = TextFormat::simple(FontId::proportional(13.5), ui::ink2());
        format.line_height = Some(13.5 * 1.7);
        job.append(body, 0.0, format);
        let galley = painter.layout_job(job);
        let height = galley.size().y;
        painter.galley(pos2(cx - galley.size().x / 2.0, y), galley, ui::ink2());
        y += height + 22.0;
        if let Some((label, style)) = action {
            let w = (ui::text_width(ui, label, FontId::proportional(14.0)) + 30.0).max(68.0);
            let rect = Rect::from_min_size(pos2(cx - w / 2.0, y), vec2(w, 34.0));
            if ui::pill_button(ui, Id::unique(("overview-empty-action", label)), rect, label, style, true)
                .clicked()
            {
                self.empty_action_clicked = true;
            }
            y += 34.0;
        }
        y
    }

    fn draw_path_pill(&self, painter: &egui::Painter, ui: &Ui, screen: Rect, y: f32, path: &str) {
        let font = FontId::proportional(12.5);
        let text_w = ui::text_width(ui, path, font.clone());
        let w = (text_w + 15.0 + 7.0 + 24.0).min(460.0);
        let cx = screen.center().x;
        let rect = Rect::from_min_size(pos2(cx - w / 2.0, y + 14.0), vec2(w, 30.0));
        painter.rect_filled(rect, CornerRadius::same(8), ui::card());
        ui::paint_icon(
            painter,
            pos2(rect.min.x + 11.0 + 7.5, rect.center().y),
            15.0,
            Icon::Folder,
            ui::ink2(),
            1.8,
        );
        let galley = fit_text(
            painter,
            path,
            (rect.width() - 11.0 - 15.0 - 7.0 - 11.0).max(20.0),
            font,
            ui::ink2(),
        );
        painter.galley(
            pos2(rect.min.x + 11.0 + 15.0 + 7.0, rect.center().y - galley.size().y / 2.0),
            galley,
            ui::ink2(),
        );
    }

    fn reload(&mut self) {
        self.loaded = true;
        self.delete_targets = None;
        self.marquee = None;
        self.card_rects.clear();
        self.textures.clear();
        self.dir = settings::save_dir();
        self.entries.clear();
        self.error = None;
        let Some(dir) = self.dir.clone() else {
            self.selected.clear();
            return;
        };
        match scan_notes(&dir) {
            Ok(entries) => {
                self.entries = entries;
                let existing: BTreeSet<PathBuf> =
                    self.entries.iter().map(|entry| entry.path.clone()).collect();
                self.selected.retain(|path| existing.contains(path));
            }
            Err(error) => self.error = Some(error),
        }
    }

    pub fn should_close(&self) -> bool {
        self.should_close
    }

    fn image_texture(&mut self, ctx: &egui::Context, src: &str) -> Option<TextureHandle> {
        if !self.textures.contains_key(src) {
            let handle = self
                .store
                .load_thumbnail(src, 360, 140)
                .map(|(image, size)| {
                    let color = ColorImage::from_rgba_unmultiplied(size, image.as_raw());
                    ctx.load_texture(
                        format!("overview-{src}"),
                        color,
                        TextureOptions::LINEAR,
                    )
                });
            self.textures.insert(src.to_string(), handle);
        }
        self.textures.get(src).cloned().flatten()
    }

    fn choose_dir(&mut self) {
        if let Some(dir) = rfd::FileDialog::new().pick_folder() {
            let value = dir.to_string_lossy().into_owned();
            match settings::set("desknote.saveDir", Some(&value)) {
                Ok(()) => self.reload(),
                Err(error) => self.error = Some(error),
            }
        }
    }

    fn reveal_dir(&self) {
        if let Some(dir) = &self.dir {
            let _ = open_path(dir);
        }
    }

    pub fn ui(&mut self, ui: &mut Ui) -> Vec<OverviewAction> {
        let focused = ui.input(|input| input.viewport().focused.unwrap_or(false));
        if !self.loaded {
            self.reload();
            self.was_focused = focused;
        } else if focused && !self.was_focused {
            self.reload();
            self.was_focused = focused;
        } else {
            self.was_focused = focused;
        }
        if ui.ctx().input(|input| input.viewport().close_requested()) {
            self.should_close = true;
        }
        let now = ui.ctx().input(|input| input.time);
        if self.popup.is_none() {
            if ui
                .ctx()
                .input_mut(|input| input.consume_key(Modifiers::default(), egui::Key::Escape))
            {
                if self.selecting {
                    self.selecting = false;
                    self.selected.clear();
                    self.marquee = None;
                } else {
                    self.should_close = true;
                }
            }
        }
        if ui
            .ctx()
            .input_mut(|input| input.consume_key(Modifiers::COMMAND, egui::Key::F))
        {
            self.focus_search = true;
        }
        let mut actions = Vec::new();
        let mut refresh = false;
        let screen = ui.ctx().content_rect();

        let needle = self.query.trim().to_lowercase();
        let visible: Vec<usize> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| {
                needle.is_empty()
                    || entry.title.to_lowercase().contains(&needle)
                    || entry.preview.to_lowercase().contains(&needle)
            })
            .map(|(index, _)| index)
            .collect();
        let searching = !needle.is_empty();

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(ui::canvas()))
            .show(ui, |ui| {
                let painter = ui.painter().clone();
                if let Some(error) = self.error.clone() {
                    self.draw_empty(
                        ui,
                        screen,
                        Icon::Folder,
                        "读不到这个文件夹",
                        &error,
                        Some(("重试", PillStyle::Filled)),
                        74.0,
                    );
                    if self.empty_action_clicked {
                        self.empty_action_clicked = false;
                        refresh = true;
                    }
                } else if self.dir.is_none() {
                    self.draw_empty(
                        ui,
                        screen,
                        Icon::Folder,
                        "还没有设置保存位置",
                        "Desknote Native 把每篇便笺保存成普通 HTML 文件。选择一个文件夹作为默认保存位置，这里就会列出其中的所有便笺。",
                        Some(("选择文件夹…", PillStyle::Filled)),
                        74.0,
                    );
                    if self.empty_action_clicked {
                        self.empty_action_clicked = false;
                        self.choose_dir();
                    }
                } else if self.entries.is_empty() {
                    let y = self.draw_empty(
                        ui,
                        screen,
                        Icon::Folder,
                        "这个文件夹里还没有便笺",
                        "新建的便笺会保存到这个文件夹，并自动出现在这里。",
                        None,
                        74.0,
                    );
                    let dir = self.dir.clone().unwrap_or_default();
                    self.draw_path_pill(&painter, ui, screen, y, &dir.to_string_lossy());
                } else if visible.is_empty() {
                    self.draw_empty(
                        ui,
                        screen,
                        Icon::Search,
                        "没有匹配的便笺",
                        "换个关键词试试，或清空搜索。搜索会同时匹配标题和正文。",
                        Some(("清空搜索", PillStyle::Glass)),
                        48.0,
                    );
                    if self.empty_action_clicked {
                        self.empty_action_clicked = false;
                        self.query.clear();
                    }
                } else {
                ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let full_w = ui.available_width();
                        let page_pad = 32.0;
                        ui.add_space(76.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            ui.add_space(page_pad);
                            ui.vertical(|ui| {
                                let width = (full_w - 2.0 * page_pad).max(CARD_WIDTH);
                                let cols = (((width + COL_GAP) / (CARD_WIDTH + COL_GAP)).floor()
                                    as usize)
                                    .max(1);
                                let rows = visible.len().div_ceil(cols);
                                let row_pitch = HEAD_HEIGHT + CARD_HEIGHT + ROW_GAP;
                                let total_height =
                                    rows as f32 * row_pitch - ROW_GAP + 12.0;
                                let (grid_rect, _) = ui.allocate_exact_size(
                                    vec2(width, total_height),
                                    Sense::hover(),
                                );
                                let old_cards = std::mem::take(&mut self.card_rects);
                                let pointer = ui.input(|input| input.pointer.hover_pos());
                                let ctrl = ui.input(|input| input.modifiers.ctrl || input.modifiers.command);
                                let clip = ui.clip_rect();
                                let painter = ui.painter().clone();
                                let mut opened_menu_this_frame = false;

                                for (slot, index) in visible.iter().enumerate() {
                                    let entry = &self.entries[*index];
                                    let path = entry.path.clone();
                                    let title = entry.title.clone();
                                    let preview = entry.preview.clone();
                                    let created = entry.created;
                                    let first_image = entry.first_image.clone();
                                    let col = slot % cols;
                                    let row = slot / cols;
                                    let x = grid_rect.min.x + col as f32 * (CARD_WIDTH + COL_GAP);
                                    let y = grid_rect.min.y + row as f32 * row_pitch;
                                    let head_rect = Rect::from_min_size(
                                        pos2(x, y),
                                        vec2(CARD_WIDTH, 20.0),
                                    );
                                    let card_rect = Rect::from_min_size(
                                        pos2(x, y + HEAD_HEIGHT),
                                        vec2(CARD_WIDTH, CARD_HEIGHT),
                                    );
                                    self.card_rects.push((
                                        path.clone(),
                                        Rect::from_min_max(head_rect.min, card_rect.max),
                                    ));

                                    let selected = self.selected.contains(&path);
                                    let menu_open = self
                                        .popup
                                        .as_ref()
                                        .is_some_and(|popup| matches!(&popup.kind, MenuKind::Card(p) if *p == path));
                                    let hovered = pointer.is_some_and(|p| {
                                        Rect::from_min_max(head_rect.min, card_rect.max).contains(p)
                                    });
                                    let card_response = ui.interact(
                                        Rect::from_min_max(head_rect.min, card_rect.max),
                                        ui.scope_id().with(("overview-card", &path)),
                                        Sense::click(),
                                    );

                                    let has_check = self.selecting || selected;
                                    let title_x = head_rect.min.x + 2.0 + if has_check { 24.0 } else { 0.0 };
                                    let when = format_when(created);
                                    let when_w = ui::text_width(&*ui, &when, FontId::proportional(11.5));
                                    let title_max = (head_rect.max.x - 2.0 - title_x - when_w - 8.0).max(20.0);
                                    let title_color = if hovered || menu_open {
                                        ui::accent()
                                    } else {
                                        ui::ink()
                                    };
                                    let title_galley = fit_text(
                                        &painter,
                                        &title,
                                        title_max,
                                        FontId::new(14.0, FontFamily::Name("bold".into())),
                                        title_color,
                                    );
                                    painter.galley(
                                        pos2(title_x, head_rect.center().y - title_galley.size().y / 2.0),
                                        title_galley,
                                        title_color,
                                    );
                                    if !(hovered || menu_open) {
                                        painter.text(
                                            pos2(head_rect.max.x - 2.0, head_rect.center().y),
                                            Align2::RIGHT_CENTER,
                                            &when,
                                            FontId::proportional(11.5),
                                            ui::ink3(),
                                        );
                                    }

                                    // Preview card
                                    let visual = if hovered && !self.selecting && !menu_open {
                                        card_rect.translate(vec2(0.0, -2.0))
                                    } else {
                                        card_rect
                                    };
                                    if hovered && !menu_open && !self.selecting {
                                        ui::shadow(
                                            &painter,
                                            visual,
                                            10.0,
                                            [0, 10],
                                            24,
                                            0,
                                            ui::hover_shadow(),
                                        );
                                    }
                                    painter.rect_filled(visual, CornerRadius::same(10), ui::surface());
                                    if selected {
                                        painter.rect_stroke(
                                            card_rect.expand(4.0),
                                            CornerRadius::same(14),
                                            Stroke::new(6.0, ui::alpha(ui::accent(), 31)),
                                            StrokeKind::Middle,
                                        );
                                        painter.rect_stroke(
                                            visual,
                                            CornerRadius::same(10),
                                            Stroke::new(2.0, ui::accent()),
                                            StrokeKind::Outside,
                                        );
                                    } else if hovered && !menu_open && !self.selecting {
                                        painter.rect_stroke(
                                            visual,
                                            CornerRadius::same(10),
                                            Stroke::new(1.0, ui::alpha(ui::accent(), 87)),
                                            StrokeKind::Outside,
                                        );
                                    } else {
                                        painter.rect_stroke(
                                            visual,
                                            CornerRadius::same(10),
                                            Stroke::new(1.0, ui::hair()),
                                            StrokeKind::Outside,
                                        );
                                    }

                                    let inner = visual.shrink2(vec2(16.0, 0.0));
                                    let inner_top = visual.min.y + 12.0;
                                    let inner_bottom = visual.max.y;
                                    let body_clip =
                                        Rect::from_min_max(pos2(inner.min.x, inner_top), pos2(inner.max.x, inner_bottom));
                                    let body_painter = painter.with_clip_rect(body_clip.intersect(clip));
                                    let text = if preview.trim().is_empty() && first_image.is_none() {
                                        "（空便笺）".to_string()
                                    } else {
                                        preview.clone()
                                    };
                                    let mut job = LayoutJob::default();
                                    job.wrap = TextWrapping {
                                        max_width: inner.width(),
                                        ..Default::default()
                                    };
                                    let mut format = TextFormat::simple(
                                        FontId::proportional(12.2),
                                        if text == "（空便笺）" { ui::ink3() } else { ui::ink() },
                                    );
                                    format.line_height = Some(12.2 * 1.45);
                                    job.append(&text, 0.0, format);
                                    let body = body_painter.layout_job(job);
                                    let body_h = body.size().y;
                                    body_painter.galley(pos2(inner.min.x, inner_top), body, ui::ink());

                                    if let Some(src) = &first_image {
                                        let img_top = inner_top + body_h + 3.0;
                                        if img_top < visual.max.y - 4.0 {
                                            let image_rect = Rect::from_min_size(
                                                pos2(inner.min.x, img_top),
                                                vec2(inner.width(), 72.0),
                                            );
                                            let image_rect = image_rect.intersect(visual);
                                            painter.rect_filled(
                                                image_rect,
                                                CornerRadius::same(6),
                                                ui::card(),
                                            );
                                            if card_rect.intersects(clip) {
                                                if let Some(texture) =
                                                    self.image_texture(ui.ctx(), src)
                                                {
                                                    let [tw, th] = texture.size();
                                                    if tw > 0 && th > 0 {
                                                        let scale = (image_rect.width() / tw as f32)
                                                            .min(image_rect.height() / th as f32);
                                                        let size = vec2(
                                                            tw as f32 * scale,
                                                            th as f32 * scale,
                                                        );
                                                        let target = Rect::from_center_size(
                                                            image_rect.center(),
                                                            size,
                                                        );
                                                        painter.image(
                                                            texture.id(),
                                                            target,
                                                            Rect::from_min_max(
                                                                Pos2::ZERO,
                                                                pos2(1.0, 1.0),
                                                            ),
                                                            Color32::WHITE,
                                                        );
                                                    }
                                                }
                                            }
                                            painter.rect_stroke(
                                                image_rect,
                                                CornerRadius::same(6),
                                                Stroke::new(1.0, ui::alpha(ui::ink(), 18)),
                                                StrokeKind::Inside,
                                            );
                                        }
                                    }

                                    // Bottom fade to hint at more content
                                    let fade_h = 38.0;
                                    let fade_top = visual.max.y - fade_h;
                                    let strips = 16;
                                    for i in 0..strips {
                                        let t0 = i as f32 / strips as f32;
                                        let t1 = (i + 1) as f32 / strips as f32;
                                        let a = (t1 * t1 * 255.0) as u8;
                                        painter.rect_filled(
                                            Rect::from_min_max(
                                                pos2(visual.min.x + 1.0, fade_top + fade_h * t0),
                                                pos2(visual.max.x - 1.0, fade_top + fade_h * t1),
                                            ),
                                            CornerRadius::ZERO,
                                            ui::alpha(ui::surface(), a),
                                        );
                                    }

                                    // Check circle
                                    if has_check {
                                        let center = pos2(head_rect.min.x + 11.0, head_rect.center().y);
                                        if selected {
                                            ui::shadow(
                                                &painter,
                                                Rect::from_center_size(center, vec2(18.0, 18.0)),
                                                9.0,
                                                [0, 1],
                                                3,
                                                0,
                                                ui::alpha(ui::accent(), 60),
                                            );
                                            painter.circle_filled(center, 9.0, ui::accent());
                                            ui::paint_icon(
                                                &painter,
                                                center,
                                                13.0,
                                                Icon::Check,
                                                Color32::WHITE,
                                                2.0,
                                            );
                                        } else {
                                            ui::shadow(
                                                &painter,
                                                Rect::from_center_size(center, vec2(18.0, 18.0)),
                                                9.0,
                                                [0, 1],
                                                3,
                                                0,
                                                Color32::from_black_alpha(26),
                                            );
                                            painter.circle_filled(center, 9.0, ui::surface());
                                            painter.circle_stroke(
                                                center,
                                                8.5,
                                                Stroke::new(1.2, ui::alpha(ui::ink(), 36)),
                                            );
                                        }
                                    }

                                    // Hover delete button (top-right of the card wrap)
                                    if !self.selecting && (hovered || menu_open) {
                                        let delete_rect = Rect::from_min_size(
                                            pos2(head_rect.max.x - 22.0, head_rect.min.y - 2.0),
                                            vec2(22.0, 20.0),
                                        );
                                        let delete_response = ui.interact(
                                            delete_rect,
                                            ui.scope_id().with(("overview-delete", &path)),
                                            Sense::click(),
                                        );
                                        if delete_response.hovered() {
                                            painter.rect_filled(
                                                delete_rect,
                                                CornerRadius::same(5),
                                                Color32::from_rgba_unmultiplied(255, 59, 48, 20),
                                            );
                                        }
                                        ui::paint_icon(
                                            &painter,
                                            delete_rect.center(),
                                            15.0,
                                            Icon::Trash,
                                            if delete_response.hovered() {
                                                Color32::from_rgb(255, 59, 48)
                                            } else {
                                                ui::ink3()
                                            },
                                            1.8,
                                        );
                                        if delete_response.clicked() {
                                            self.delete_targets = Some(vec![path.clone()]);
                                        }
                                    }

                                    if !self.selecting && self.popup.is_none() {
                                        if card_response.clicked() {
                                            if ctrl {
                                                if !self.selected.remove(&path) {
                                                    self.selected.insert(path.clone());
                                                }
                                            } else {
                                                actions.push(OverviewAction::OpenNote(path.clone()));
                                            }
                                        }
                                        if card_response.secondary_clicked() {
                                            if let Some(pos) = card_response.interact_pointer_pos()
                                            {
                                                self.popup = Some(OverviewPopup {
                                                    pos,
                                                    kind: MenuKind::Card(path.clone()),
                                                    opened: now,
                                                });
                                                opened_menu_this_frame = true;
                                            }
                                        }
                                    }
                                }

                                if self.selecting {
                                    // 覆盖整个视口：卡片下方的空白行也能起拖框选
                                    let overlay = ui.interact(
                                        ui.clip_rect(),
                                        ui.scope_id().with("overview-select-overlay"),
                                        Sense::click_and_drag(),
                                    );
                                    if overlay.hovered() || overlay.dragged() {
                                        ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
                                    }
                                    if overlay.drag_started() {
                                        if let Some(point) = overlay.interact_pointer_pos() {
                                            self.marquee = Some((point, point));
                                        }
                                    }
                                    if overlay.dragged() {
                                        if let (Some(point), Some((_, end))) =
                                            (overlay.interact_pointer_pos(), self.marquee.as_mut())
                                        {
                                            *end = point;
                                        }
                                    }
                                    if overlay.drag_stopped() {
                                        if let Some((start, end)) = self.marquee.take() {
                                            let rect = Rect::from_two_pos(start, end);
                                            let mut next = if ui.input(|i| i.modifiers.ctrl) {
                                                self.selected.clone()
                                            } else {
                                                BTreeSet::new()
                                            };
                                            for (path, card) in &self.card_rects {
                                                if card.intersects(rect) {
                                                    next.insert(path.clone());
                                                }
                                            }
                                            self.selected = next;
                                        }
                                    }
                                    if overlay.clicked() {
                                        if let Some(point) = overlay.interact_pointer_pos() {
                                            if let Some((path, _)) = self
                                                .card_rects
                                                .iter()
                                                .find(|(_, rect)| rect.contains(point))
                                            {
                                                let path = path.clone();
                                                if !self.selected.remove(&path) {
                                                    self.selected.insert(path);
                                                }
                                            } else if !ui.input(|i| i.modifiers.ctrl) {
                                                self.selected.clear();
                                            }
                                        }
                                    }
                                    if overlay.secondary_clicked() && self.popup.is_none() {
                                        if let Some(point) = overlay.interact_pointer_pos() {
                                            let kind = self
                                                .card_rects
                                                .iter()
                                                .find(|(_, rect)| rect.contains(point))
                                                .map(|(path, _)| MenuKind::Card(path.clone()))
                                                .unwrap_or(MenuKind::Background);
                                            self.popup = Some(OverviewPopup {
                                                pos: point,
                                                kind,
                                                opened: now,
                                            });
                                        }
                                    }
                                } else if !opened_menu_this_frame && self.popup.is_none() {
                                    // Background right click: use previous frame's card rects.
                                    if ui.input(|input| {
                                        input.pointer.secondary_clicked()
                                    }) {
                                        if let Some(point) =
                                            ui.input(|input| input.pointer.interact_pos())
                                        {
                                            // 覆盖整个视口：空白行同样能右键打开背景菜单
                                            if clip.contains(point)
                                                && !old_cards
                                                    .iter()
                                                    .any(|(_, rect)| rect.contains(point))
                                            {
                                                self.popup = Some(OverviewPopup {
                                                    pos: point,
                                                    kind: MenuKind::Background,
                                                    opened: now,
                                                });
                                            }
                                        }
                                    }
                                }

                                if let Some((start, end)) = self.marquee {
                                    let rect = Rect::from_two_pos(start, end);
                                    painter.rect_filled(
                                        rect,
                                        CornerRadius::same(4),
                                        ui::alpha(ui::accent(), 24),
                                    );
                                    painter.rect_stroke(
                                        rect,
                                        CornerRadius::same(4),
                                        Stroke::new(1.0, ui::alpha(ui::accent(), 128)),
                                        StrokeKind::Inside,
                                    );
                                }
                                ui.add_space(30.0);
                            });
                        });
                    });
                }

                if self.dir.is_some() {
                    let label = if searching {
                        format!("{} / {} 篇", visible.len(), self.entries.len())
                    } else {
                        format!("{} 篇便笺", self.entries.len())
                    };
                    painter.text(
                        pos2(screen.max.x - 20.0, screen.max.y - 12.0),
                        Align2::RIGHT_BOTTOM,
                        label,
                        FontId::proportional(13.0),
                        ui::ink2(),
                    );
                }
                ui.scope_builder(egui::UiBuilder::new().max_rect(screen), |ui| {
                    self.show_topbar(ui, screen, now, &mut refresh, &mut actions);
                });
            });

        // Popup menu
        if let Some(popup) = self.popup.take() {
            let rows = match &popup.kind {
                MenuKind::More => vec![ui::MenuRow::Item(ui::MenuEntry {
                    label: "在资源管理器中打开".to_string(),
                    hint: None,
                    icon: None,
                    destructive: false,
                    enabled: self.dir.is_some(),
                })],
                MenuKind::Background => {
                    let mut rows = vec![ui::MenuRow::Item(ui::MenuEntry {
                        label: "刷新".to_string(),
                        hint: None,
                        icon: None,
                        destructive: false,
                        enabled: true,
                    })];
                    if self.dir.is_some() {
                        rows.push(ui::MenuRow::Separator);
                        rows.push(ui::MenuRow::Item(ui::MenuEntry {
                            label: "在资源管理器中打开".to_string(),
                            hint: None,
                            icon: None,
                            destructive: false,
                            enabled: true,
                        }));
                    }
                    rows
                }
                MenuKind::Card(path) => {
                    let multi = self.selected.contains(path) && self.selected.len() > 1;
                    let delete_label = if multi {
                        format!("删除所选 {} 篇", self.selected.len())
                    } else {
                        "删除".to_string()
                    };
                    vec![
                        ui::MenuRow::Item(ui::MenuEntry {
                            label: "打开".to_string(),
                            hint: None,
                            icon: None,
                            destructive: false,
                            enabled: true,
                        }),
                        ui::MenuRow::Item(ui::MenuEntry {
                            label: "在资源管理器中显示".to_string(),
                            hint: None,
                            icon: None,
                            destructive: false,
                            enabled: true,
                        }),
                        ui::MenuRow::Separator,
                        ui::MenuRow::Item(ui::MenuEntry {
                            label: delete_label,
                            hint: None,
                            icon: None,
                            destructive: true,
                            enabled: true,
                        }),
                    ]
                }
            };
            let outcome = ui::popup_menu(
                ui.ctx(),
                Id::unique("overview-popup"),
                popup.pos,
                &rows,
                220.0,
            );
            match outcome {
                ui::MenuOutcome::Open => self.popup = Some(popup),
                ui::MenuOutcome::Reopen(pos) => {
                    let kind = self
                        .card_rects
                        .iter()
                        .find(|(_, rect)| rect.contains(pos))
                        .map(|(path, _)| MenuKind::Card(path.clone()))
                        .unwrap_or(MenuKind::Background);
                    self.popup = Some(OverviewPopup {
                        pos,
                        kind,
                        opened: now,
                    });
                }
                ui::MenuOutcome::Dismissed => {
                    if (now - popup.opened).abs() < 0.0001 {
                        self.popup = Some(popup);
                    }
                }
                ui::MenuOutcome::Chosen(index) => match &popup.kind {
                    MenuKind::More => {
                        if index == 0 {
                            self.reveal_dir();
                        }
                    }
                    MenuKind::Background => {
                        if index == 0 {
                            refresh = true;
                        } else if index == 2 {
                            self.reveal_dir();
                        }
                    }
                    MenuKind::Card(path) => match index {
                        0 => actions.push(OverviewAction::OpenNote(path.clone())),
                        1 => {
                            let _ = reveal_path(path);
                        }
                        3 => {
                            let targets = if self.selected.contains(path)
                                && self.selected.len() > 1
                            {
                                self.selected.iter().cloned().collect()
                            } else {
                                vec![path.clone()]
                            };
                            self.delete_targets = Some(targets);
                        }
                        _ => {}
                    },
                },
            }
        }

        if let Some(targets) = self.delete_targets.clone() {
            let body = if targets.len() == 1 {
                let name = targets[0]
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                format!("确定删除「{name}」吗？本地文件也会一起删除，且无法恢复。")
            } else {
                format!(
                    "确定删除选中的 {} 篇便笺吗？本地文件也会一起删除，且无法恢复。",
                    targets.len()
                )
            };
            let choice = ui::confirm_modal(
                ui.ctx(),
                Id::unique("overview-delete-confirm"),
                "删除便笺",
                &body,
                &[("取消", PillStyle::Glass), ("删除", PillStyle::Destructive)],
                true,
            );
            if let Some(index) = choice {
                self.delete_targets = None;
                if index == 1 {
                    let mut failed = None;
                    let mut removed = Vec::new();
                    for target in &targets {
                        if let Err(error) = fs::remove_file(target) {
                            if target.exists() {
                                failed = Some(error.to_string());
                            } else {
                                removed.push(target.clone());
                            }
                        } else {
                            removed.push(target.clone());
                        }
                    }
                    if !removed.is_empty() {
                        actions.push(OverviewAction::DeleteNotes(removed));
                    }
                    if let Some(error) = failed {
                        self.error = Some(error);
                    }
                    if targets.len() > 1 {
                        self.selecting = false;
                    }
                    self.selected.clear();
                    self.reload();
                }
            }
        }

        if refresh {
            self.reload();
        }
        actions
    }

    fn show_topbar(
        &mut self,
        ui: &mut Ui,
        screen: Rect,
        now: f64,
        refresh: &mut bool,
        actions: &mut Vec<OverviewAction>,
    ) {
        let painter = ui.painter().clone();
        let top = screen.min.y + 14.0;
        let h = 36.0;
        let interactive = self.popup.is_none();
        let new_rect = Rect::from_min_size(pos2(screen.min.x + 16.0, top), vec2(h, h));
        if ui::circle_button(
            ui,
            Id::unique("overview-new"),
            new_rect,
            Icon::NewWindow,
            ui::CircleStyle::Glass,
            interactive,
        )
        .clicked()
        {
            actions.push(OverviewAction::NewNote);
        }
        if self.dir.is_some() {
            let title_w = ui::text_width(
                ui,
                "全部便笺",
                FontId::new(16.0, FontFamily::Name("bold".into())),
            );
            let search_x = new_rect.max.x + 8.0;
            let search_w = 286.0_f32.min(
                (screen.center().x - title_w / 2.0 - 12.0 - search_x).max(80.0),
            );
            let search_rect = Rect::from_min_size(pos2(search_x, top), vec2(search_w, h));
            ui::search_field(
                ui,
                Id::unique("overview-search"),
                search_rect,
                &mut self.query,
                "搜索标题和内容",
                "",
                &mut self.focus_search,
            );
        }
        painter.text(
            pos2(screen.center().x, top + h / 2.0),
            Align2::CENTER_CENTER,
            "全部便笺",
            FontId::new(16.0, FontFamily::Name("bold".into())),
            ui::ink(),
        );

        let mut right = screen.max.x - 16.0;
        let more_rect =
            Rect::from_min_size(pos2(right - 36.0, top), vec2(36.0, 36.0));
        if ui::circle_button(
            ui,
            Id::unique("overview-more"),
            more_rect,
            Icon::More,
            ui::CircleStyle::Glass,
            interactive,
        )
        .clicked()
        {
            self.popup = Some(OverviewPopup {
                pos: pos2(more_rect.max.x - 200.0, more_rect.max.y + 6.0),
                kind: MenuKind::More,
                opened: now,
            });
        }
        right -= 36.0 + 8.0;
        let refresh_rect =
            Rect::from_min_size(pos2(right - 36.0, top), vec2(36.0, 36.0));
        if ui::circle_button(
            ui,
            Id::unique("overview-refresh"),
            refresh_rect,
            Icon::Refresh,
            ui::CircleStyle::Glass,
            interactive,
        )
        .clicked()
        {
            *refresh = true;
        }
        right -= 36.0 + 8.0;
        if !self.entries.is_empty() {
            let label = if self.selecting { "完成" } else { "选择" };
            let w = ui::text_width(ui, label, FontId::proportional(14.0)) + 30.0;
            let rect = Rect::from_min_size(pos2(right - w, top + 1.0), vec2(w, 34.0));
            let style = if self.selecting {
                PillStyle::BlueTint
            } else {
                PillStyle::Glass
            };
            if ui::pill_button(ui, Id::unique("overview-select"), rect, label, style, interactive)
                .clicked()
            {
                if self.selecting {
                    self.selecting = false;
                    self.selected.clear();
                    self.marquee = None;
                } else {
                    self.selecting = true;
                }
            }
            right -= w + 8.0;
        }
        if !self.selected.is_empty() {
            let label = format!("删除 {} 篇", self.selected.len());
            let w = ui::text_width(ui, &label, FontId::proportional(14.0)) + 30.0;
            let rect = Rect::from_min_size(pos2(right - w, top + 1.0), vec2(w, 34.0));
            if ui::pill_button(
                ui,
                Id::unique("overview-delete-selected"),
                rect,
                &label,
                PillStyle::Destructive,
                interactive,
            )
            .clicked()
            {
                self.delete_targets = Some(self.selected.iter().cloned().collect());
            }
        }
    }
}

fn fit_text(
    painter: &egui::Painter,
    text: &str,
    max_width: f32,
    font: FontId,
    color: Color32,
) -> std::sync::Arc<egui::Galley> {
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

fn scan_notes(dir: &Path) -> Result<Vec<NoteEntry>, String> {
    let mut entries = Vec::new();
    let read_dir = fs::read_dir(dir).map_err(|e| e.to_string())?;
    for item in read_dir.flatten() {
        let path = item.path();
        if !path.is_file() {
            continue;
        }
        let is_html = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| {
                ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm")
            });
        if !is_html {
            continue;
        }
        let Ok(file) = fs::File::open(&path) else {
            continue;
        };
        let mut bytes = Vec::with_capacity(PREVIEW_BYTES);
        let mut reader = file.take(PREVIEW_BYTES as u64);
        if reader.read_to_end(&mut bytes).is_err() {
            continue;
        }
        let html = String::from_utf8_lossy(&bytes);
        let paragraphs = parse_html(&html);
        let preview = preview_text_paragraphs(&paragraphs);
        let first_image = paragraphs.iter().find_map(|paragraph| {
            paragraph.cells.iter().find_map(|cell| match cell {
                Cell::Media(Media::Image { src, .. }, _) => Some(src.clone()),
                _ => None,
            })
        });
        let title = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let created = item
            .metadata()
            .ok()
            .and_then(|meta| meta.created().or_else(|_| meta.modified()).ok())
            .unwrap_or(UNIX_EPOCH);
        entries.push(NoteEntry {
            path,
            title,
            created,
            preview,
            first_image,
        });
    }
    entries.sort_by(|a, b| b.created.cmp(&a.created));
    entries.truncate(MAX_NOTES);
    Ok(entries)
}

#[cfg(test)]
fn preview_text(html: &str) -> String {
    preview_text_paragraphs(&parse_html(html))
}

fn preview_text_paragraphs(paragraphs: &[crate::document::Paragraph]) -> String {
    let mut lines = Vec::new();
    for paragraph in paragraphs {
        let mut line = String::new();
        for cell in &paragraph.cells {
            match cell {
                Cell::Text('\n', _, _) => line.push(' '),
                Cell::Text(c, _, _) => line.push(*c),
                Cell::Media(Media::Image { .. }, _) => {}
                Cell::Media(Media::File { name, .. }, _) => {
                    line.push_str(name);
                }
            }
        }
        let line = line.trim();
        if !line.is_empty() {
            lines.push(line.to_string());
        }
    }
    let text = lines.join("\n");
    text.chars().take(320).collect()
}

fn local_time(time: SystemTime) -> Option<chrono::DateTime<chrono::Local>> {
    Some(chrono::DateTime::<chrono::Local>::from(time))
}

fn same_day(a: &chrono::DateTime<chrono::Local>, b: &chrono::DateTime<chrono::Local>) -> bool {
    use chrono::Datelike;
    a.year() == b.year() && a.month() == b.month() && a.day() == b.day()
}

fn format_when(time: SystemTime) -> String {
    use chrono::{Datelike, Timelike};
    let Some(date) = local_time(time) else {
        return String::new();
    };
    let now_time = SystemTime::now();
    let now = local_time(now_time).unwrap_or(date);
    if same_day(&date, &now) {
        return format!("今天 {:02}:{:02}", date.hour(), date.minute());
    }
    if let Some(yesterday) =
        local_time(now_time.checked_sub(Duration::from_secs(86400)).unwrap_or(now_time))
    {
        if same_day(&date, &yesterday) {
            return format!("昨天 {:02}:{:02}", date.hour(), date.minute());
        }
    }
    if date.year() == now.year() {
        format!("{}-{:02}", date.month(), date.day())
    } else {
        format!("{}-{}-{:02}", date.year(), date.month(), date.day())
    }
}

#[cfg(test)]
fn format_time(time: SystemTime) -> String {
    use chrono::{Datelike, Timelike};
    let Some(local) = local_time(time) else {
        return String::new();
    };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        local.year(), local.month(), local.day(), local.hour(), local.minute()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_text_flattens_marks_and_media() {
        let html = "<p>你好 <strong>世界</strong><br>第二行</p><p><img src=\"attachment://0123456789abcdef\"><span class=\"note-file\" data-file=\"0123456789abcdef\" data-name=\"a.log\">a.log</span></p>";
        assert_eq!(preview_text(html), "你好 世界 第二行\na.log");
    }

    #[test]
    fn scan_notes_finds_html_only() {
        let dir = std::env::temp_dir().join(format!("desknote-overview-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("便笺A.html"), "<p>正文 A</p>").unwrap();
        fs::write(dir.join("便笺B.htm"), "<p>正文 B</p>").unwrap();
        fs::write(dir.join("忽略.txt"), "not a note").unwrap();
        fs::create_dir_all(dir.join("子目录.html")).unwrap();
        let entries = scan_notes(&dir).unwrap();
        assert_eq!(entries.len(), 2);
        assert!(entries.iter().any(|e| e.title == "便笺A" && e.preview == "正文 A"));
        assert!(entries.iter().any(|e| e.title == "便笺B" && e.preview == "正文 B"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn scan_notes_remembers_first_image() {
        let dir = std::env::temp_dir().join(format!(
            "desknote-overview-image-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("图.html"),
            "<p>a</p><p><img src=\"attachment://0123456789abcdef\"></p>",
        )
        .unwrap();
        let entries = scan_notes(&dir).unwrap();
        assert_eq!(
            entries[0].first_image.as_deref(),
            Some("attachment://0123456789abcdef")
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn format_time_is_local_datetime() {
        let text = format_time(UNIX_EPOCH + Duration::from_secs(1_700_000_000));
        assert_eq!(text.len(), 16);
        assert!(text.contains('-') && text.contains(':'));
    }

    #[test]
    fn format_when_is_relative() {
        let now = SystemTime::now();
        let text = format_when(now);
        assert!(text.starts_with("今天 ") || text.starts_with("昨天 "));
    }

    #[test]
    fn marquee_can_start_below_card_grid() {
        let ctx = egui::Context::default();
        let mut overview = Overview::new();
        overview.loaded = true;
        overview.dir = Some(std::env::temp_dir());
        let path = std::env::temp_dir().join("便笺.html");
        overview.entries = vec![NoteEntry {
            path: path.clone(),
            title: "便笺".into(),
            created: SystemTime::now(),
            preview: "正文".into(),
            first_image: None,
        }];
        overview.selecting = true;
        let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(900.0, 700.0));
        let run = |overview: &mut Overview, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                overview.ui(ui);
            });
            out.textures_delta.clear();
        };
        let button = |pos: Pos2, pressed: bool| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::default(),
        };
        run(&mut overview, vec![]);
        run(&mut overview, vec![]);
        let card = overview.card_rects[0].1;
        let start = pos2(card.center().x, card.max.y + 120.0);
        let end = card.center();
        run(&mut overview, vec![egui::Event::PointerMoved(start)]);
        run(
            &mut overview,
            vec![egui::Event::PointerMoved(start), button(start, true)],
        );
        run(
            &mut overview,
            vec![egui::Event::PointerMoved(pos2(
                (start.x + end.x) / 2.0,
                (start.y + end.y) / 2.0,
            ))],
        );
        run(&mut overview, vec![egui::Event::PointerMoved(end)]);
        assert!(overview.marquee.is_some());
        run(
            &mut overview,
            vec![egui::Event::PointerMoved(end), button(end, false)],
        );
        assert!(overview.selected.contains(&path));
    }
}
