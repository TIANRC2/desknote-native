//! All-notes overview window: scans the configured save directory.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use eframe::egui::{
    self, Align, Align2, Color32, ColorImage, CornerRadius, FontId, Id, Layout, Modifiers, Pos2,
    Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, TextureHandle,
    TextureOptions, Ui, ViewportCommand, pos2, vec2,
};
use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};

use crate::attachments::{AttachmentStore, open_path, reveal_path};
use crate::document::{Cell, Media, parse_html};
use crate::settings;

const PREVIEW_BYTES: usize = 256 * 1024;
const MAX_NOTES: usize = 200;
const CARD_WIDTH: f32 = 240.0;
const CARD_HEIGHT: f32 = 150.0;
const TITLE_HEIGHT: f32 = 26.0;
const GAP: f32 = 12.0;

pub enum OverviewAction {
    OpenNote(PathBuf),
}

struct NoteEntry {
    path: PathBuf,
    title: String,
    modified: SystemTime,
    preview: String,
    first_image: Option<String>,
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
        }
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
                if self.selected.is_empty() && !self.selecting {
                    // 没有选中项时保持原样
                }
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
        let mut actions = Vec::new();
        let mut close = false;
        let mut refresh = false;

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

        egui::Panel::top("overview-toolbar").show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.add(
                    TextEdit::singleline(&mut self.query)
                        .hint_text("搜索标题和内容")
                        .desired_width(240.0),
                );
                ui.label(
                    RichText::new(format!("{} 篇便笺", visible.len()))
                        .small()
                        .weak(),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("关闭").clicked() {
                        close = true;
                    }
                    if ui.button("刷新").clicked() {
                        refresh = true;
                    }
                    if self.selecting {
                        let count = self.selected.len();
                        if ui
                            .add_enabled(
                                count > 0,
                                egui::Button::new(format!("删除 {count}")),
                            )
                            .clicked()
                        {
                            self.delete_targets =
                                Some(self.selected.iter().cloned().collect());
                        }
                        if ui.button("完成").clicked() {
                            self.selecting = false;
                            self.selected.clear();
                            self.marquee = None;
                        }
                    } else if ui.button("选择").clicked() {
                        self.selecting = true;
                        self.selected.clear();
                    }
                });
            });
            ui.add_space(6.0);
        });

        egui::CentralPanel::default().show(ui, |ui| {
            if let Some(error) = &self.error {
                ui.label(
                    RichText::new(format!("读取便笺失败：{error}"))
                        .color(Color32::from_rgb(196, 50, 43)),
                );
                return;
            }
            let Some(dir) = self.dir.clone() else {
                ui.vertical_centered(|ui| {
                    ui.add_space(60.0);
                    ui.label(RichText::new("尚未设置保存目录").size(17.0).strong());
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("请在便笺窗口的「设置」里指定新便笺的默认保存目录。").weak(),
                    );
                });
                return;
            };
            if self.entries.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space(60.0);
                    ui.label(RichText::new("这里还没有便笺").size(17.0).strong());
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(format!(
                            "保存到 {} 的便笺会自动出现在这里。",
                            dir.display()
                        ))
                        .weak(),
                    );
                });
                return;
            }
            if visible.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space(60.0);
                    ui.label(RichText::new("没有匹配的便笺").weak());
                });
                return;
            }

            ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.add_space(8.0);
                    let avail = ui.available_width();
                    let cols = (((avail + GAP) / (CARD_WIDTH + GAP)).floor() as usize).max(1);
                    let rows = visible.len().div_ceil(cols);
                    let row_height = TITLE_HEIGHT + CARD_HEIGHT + GAP;
                    let total_height = rows as f32 * row_height + 12.0;
                    let (grid_rect, bg_response) = ui.allocate_exact_size(
                        vec2(avail, total_height),
                        Sense::click_and_drag(),
                    );

                    if self.selecting {
                        if bg_response.drag_started() {
                            if let Some(point) = bg_response.interact_pointer_pos() {
                                self.marquee = Some((point, point));
                            }
                        }
                        if bg_response.dragged() {
                            if let (Some(point), Some((_, end))) =
                                (bg_response.interact_pointer_pos(), self.marquee.as_mut())
                            {
                                *end = point;
                            }
                        }
                        if bg_response.drag_stopped() {
                            if let Some((start, end)) = self.marquee.take() {
                                let rect = Rect::from_two_pos(start, end);
                                let mut next = if ui.input(|input| input.modifiers.ctrl) {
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
                    }

                    self.card_rects.clear();
                    let clip = ui.clip_rect();
                    let painter = ui.painter().clone();
                    for (slot, index) in visible.iter().enumerate() {
                        let entry = &self.entries[*index];
                        let path = entry.path.clone();
                        let title = entry.title.clone();
                        let preview = entry.preview.clone();
                        let modified = entry.modified;
                        let first_image = entry.first_image.clone();
                        let col = slot % cols;
                        let row = slot / cols;
                        let x = grid_rect.min.x + col as f32 * (CARD_WIDTH + GAP);
                        let y = grid_rect.min.y + row as f32 * row_height;
                        let title_rect =
                            Rect::from_min_size(pos2(x, y), vec2(CARD_WIDTH, TITLE_HEIGHT));
                        let card_rect = Rect::from_min_size(
                            pos2(x, y + TITLE_HEIGHT),
                            vec2(CARD_WIDTH, CARD_HEIGHT),
                        );
                        self.card_rects.push((path.clone(), card_rect));

                        let selected = self.selecting && self.selected.contains(&path);
                        let card_response = ui.interact(
                            card_rect,
                            ui.scope_id().with(("overview-card", &path)),
                            Sense::click(),
                        );
                        let hovered = card_response.hovered();

                        let title_width = CARD_WIDTH - 74.0;
                        let title_galley = painter.layout(
                            title.clone(),
                            FontId::proportional(15.0),
                            Color32::from_rgb(32, 33, 36),
                            title_width,
                        );
                        painter.with_clip_rect(title_rect).galley(
                            pos2(title_rect.min.x, title_rect.center().y - 9.0),
                            title_galley,
                            Color32::from_rgb(32, 33, 36),
                        );
                        painter.text(
                            title_rect.right_center(),
                            Align2::RIGHT_CENTER,
                            format_when(modified),
                            FontId::proportional(11.0),
                            Color32::from_rgb(154, 154, 160),
                        );

                        painter.rect_filled(
                            card_rect,
                            CornerRadius::same(10),
                            Color32::from_rgb(255, 255, 255),
                        );
                        let border = if selected {
                            Color32::from_rgb(11, 99, 246)
                        } else if hovered {
                            Color32::from_rgb(160, 195, 250)
                        } else {
                            Color32::from_rgb(227, 228, 232)
                        };
                        painter.rect_stroke(
                            card_rect,
                            CornerRadius::same(10),
                            Stroke::new(if selected { 2.0 } else { 1.0 }, border),
                            StrokeKind::Inside,
                        );

                        let inner = card_rect.shrink(12.0);
                        let image_height = if first_image.is_some() { 64.0 } else { 0.0 };
                        let body_bottom = inner.max.y - if image_height > 0.0 {
                            image_height + 8.0
                        } else {
                            0.0
                        };
                        let body_clip = Rect::from_min_max(
                            inner.min,
                            pos2(inner.max.x, body_bottom.max(inner.min.y + 12.0)),
                        );
                        let body_painter = painter.with_clip_rect(body_clip);
                        let text = if preview.trim().is_empty() {
                            "（空便笺）".to_string()
                        } else {
                            preview
                        };
                        let body = body_painter.layout(
                            text,
                            FontId::proportional(13.0),
                            Color32::from_rgb(107, 107, 112),
                            inner.width(),
                        );
                        body_painter.galley(
                            inner.min,
                            body,
                            Color32::from_rgb(107, 107, 112),
                        );

                        if let Some(src) = &first_image {
                            let image_rect = Rect::from_min_max(
                                pos2(inner.min.x, inner.max.y - image_height),
                                inner.max,
                            );
                            painter.rect_filled(
                                image_rect,
                                CornerRadius::same(6),
                                Color32::from_rgb(244, 244, 246),
                            );
                            if card_rect.intersects(clip) {
                                if let Some(texture) = self.image_texture(ui.ctx(), src) {
                                    let [tw, th] = texture.size();
                                    if tw > 0 && th > 0 {
                                        let scale = (image_rect.width() / tw as f32)
                                            .min(image_rect.height() / th as f32);
                                        let size = vec2(tw as f32 * scale, th as f32 * scale);
                                        let target =
                                            Rect::from_center_size(image_rect.center(), size);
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
                        }

                        if selected {
                            let check_center = pos2(card_rect.max.x - 16.0, card_rect.min.y + 16.0);
                            painter.circle_filled(
                                check_center,
                                10.0,
                                Color32::from_rgb(11, 99, 246),
                            );
                            painter.text(
                                check_center,
                                Align2::CENTER_CENTER,
                                "✓",
                                FontId::proportional(12.0),
                                Color32::WHITE,
                            );
                        } else if !self.selecting && (hovered || card_response.hovered()) {
                            let delete_rect = Rect::from_min_size(
                                pos2(card_rect.max.x - 26.0, card_rect.min.y + 6.0),
                                vec2(20.0, 20.0),
                            );
                            let delete_response = ui.interact(
                                delete_rect,
                                ui.scope_id().with(("overview-delete", &path)),
                                Sense::click(),
                            );
                            let delete_hover = delete_response.hovered();
                            painter.text(
                                delete_rect.center(),
                                Align2::CENTER_CENTER,
                                "×",
                                FontId::proportional(16.0),
                                if delete_hover {
                                    Color32::from_rgb(196, 50, 43)
                                } else {
                                    Color32::from_rgb(154, 154, 160)
                                },
                            );
                            if delete_response.clicked() {
                                self.delete_targets = Some(vec![path.clone()]);
                            } else if card_response.clicked() {
                                actions.push(OverviewAction::OpenNote(path.clone()));
                            }
                        } else if card_response.clicked() {
                            if self.selecting {
                                if !self.selected.remove(&path) {
                                    self.selected.insert(path.clone());
                                }
                            } else {
                                actions.push(OverviewAction::OpenNote(path.clone()));
                            }
                        }

                        card_response.context_menu(|ui| {
                            if ui.button("打开").clicked() {
                                actions.push(OverviewAction::OpenNote(path.clone()));
                                ui.close();
                            }
                            if ui.button("在资源管理器中显示").clicked() {
                                let _ = reveal_path(&path);
                                ui.close();
                            }
                            if ui.button("用默认应用打开").clicked() {
                                let _ = open_path(&path);
                                ui.close();
                            }
                            ui.separator();
                            if ui.button("删除").clicked() {
                                self.delete_targets = Some(vec![path.clone()]);
                                ui.close();
                            }
                        });
                    }

                    if let Some((start, end)) = self.marquee {
                        let rect = Rect::from_two_pos(start, end);
                        painter.rect_filled(
                            rect,
                            CornerRadius::ZERO,
                            Color32::from_rgba_unmultiplied(11, 99, 246, 30),
                        );
                        painter.rect_stroke(
                            rect,
                            CornerRadius::ZERO,
                            Stroke::new(1.0, Color32::from_rgb(11, 99, 246)),
                            StrokeKind::Inside,
                        );
                    }
                    ui.add_space(12.0);
                });
        });

        if let Some(targets) = self.delete_targets.clone() {
            let mut choice: Option<bool> = None;
            egui::Modal::new(Id::unique("overview-delete-confirm")).show(ui.ctx(), |ui| {
                ui.set_width(340.0);
                ui.heading("删除便笺？");
                ui.add_space(6.0);
                if targets.len() == 1 {
                    let name = targets[0]
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    ui.label(format!("将永久删除「{name}」。"));
                } else {
                    ui.label(format!("将永久删除选中的 {} 个便笺。", targets.len()));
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
            });
            if let Some(confirm) = choice {
                self.delete_targets = None;
                if confirm {
                    let mut failed = None;
                    for target in &targets {
                        if let Err(error) = fs::remove_file(target) {
                            if target.exists() {
                                failed = Some(error.to_string());
                            }
                        }
                    }
                    if let Some(error) = failed {
                        self.error = Some(error);
                    }
                    self.selected.clear();
                    self.reload();
                }
            }
        }

        if refresh {
            self.reload();
        }
        if close {
            ui.ctx().send_viewport_cmd(ViewportCommand::Close);
            self.should_close = true;
        }
        actions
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
        let modified = item
            .metadata()
            .and_then(|meta| meta.modified())
            .unwrap_or(UNIX_EPOCH);
        entries.push(NoteEntry {
            path,
            title,
            modified,
            preview,
            first_image,
        });
    }
    entries.sort_by(|a, b| b.modified.cmp(&a.modified));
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
                Cell::Media(Media::Image { .. }, _) => line.push_str("[图片]"),
                Cell::Media(Media::File { name, .. }, _) => {
                    line.push_str("[附件] ");
                    line.push_str(name);
                }
            }
        }
        let line = line.trim();
        if !line.is_empty() {
            lines.push(line.to_string());
        }
    }
    let text = lines.join(" ");
    text.chars().take(320).collect()
}

fn local_time(time: SystemTime) -> Option<SYSTEMTIME> {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let intervals = (since.as_secs() + 11_644_473_600) * 10_000_000
        + (since.subsec_nanos() / 100) as u64;
    let file_time = FILETIME {
        dwLowDateTime: (intervals & 0xffff_ffff) as u32,
        dwHighDateTime: (intervals >> 32) as u32,
    };
    let mut utc = SYSTEMTIME::default();
    let mut local = SYSTEMTIME::default();
    unsafe {
        if FileTimeToSystemTime(&file_time, &mut utc).is_err()
            || SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).is_err()
        {
            return None;
        }
    }
    Some(local)
}

fn same_day(a: &SYSTEMTIME, b: &SYSTEMTIME) -> bool {
    a.wYear == b.wYear && a.wMonth == b.wMonth && a.wDay == b.wDay
}

fn format_when(time: SystemTime) -> String {
    let Some(date) = local_time(time) else {
        return String::new();
    };
    let now_time = SystemTime::now();
    let now = local_time(now_time).unwrap_or(date);
    if same_day(&date, &now) {
        return format!("今天 {:02}:{:02}", date.wHour, date.wMinute);
    }
    if let Some(yesterday) =
        local_time(now_time.checked_sub(Duration::from_secs(86400)).unwrap_or(now_time))
    {
        if same_day(&date, &yesterday) {
            return format!("昨天 {:02}:{:02}", date.wHour, date.wMinute);
        }
    }
    if date.wYear == now.wYear {
        format!("{}-{:02}", date.wMonth, date.wDay)
    } else {
        format!("{}-{}-{:02}", date.wYear, date.wMonth, date.wDay)
    }
}

#[cfg(test)]
fn format_time(time: SystemTime) -> String {
    let Some(local) = local_time(time) else {
        return String::new();
    };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        local.wYear, local.wMonth, local.wDay, local.wHour, local.wMinute
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_text_flattens_marks_and_media() {
        let html = "<p>你好 <strong>世界</strong><br>第二行</p><p><img src=\"attachment://0123456789abcdef\"><span class=\"note-file\" data-file=\"0123456789abcdef\" data-name=\"a.log\">a.log</span></p>";
        assert_eq!(preview_text(html), "你好 世界 第二行 [图片][附件] a.log");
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
}
