//! All-notes overview window: scans the configured save directory.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Id, Modifiers, RichText, ScrollArea, Sense,
    Stroke, StrokeKind, TextEdit, Ui, ViewportCommand,
};
use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};

use crate::attachments::{open_path, reveal_path};
use crate::document::{Cell, Media, parse_html};
use crate::settings;

const PREVIEW_BYTES: usize = 256 * 1024;
const MAX_NOTES: usize = 200;
const CARD_WIDTH: f32 = 240.0;
const CARD_HEIGHT: f32 = 150.0;

pub enum OverviewAction {
    OpenNote(PathBuf),
}

struct NoteEntry {
    path: PathBuf,
    title: String,
    modified: SystemTime,
    preview: String,
}

pub struct Overview {
    dir: Option<PathBuf>,
    entries: Vec<NoteEntry>,
    query: String,
    error: Option<String>,
    delete_target: Option<PathBuf>,
    should_close: bool,
    loaded: bool,
}

impl Overview {
    pub fn new() -> Self {
        Self {
            dir: None,
            entries: Vec::new(),
            query: String::new(),
            error: None,
            delete_target: None,
            should_close: false,
            loaded: false,
        }
    }

    fn reload(&mut self) {
        self.loaded = true;
        self.query.clear();
        self.delete_target = None;
        self.dir = settings::save_dir();
        self.entries.clear();
        self.error = None;
        let Some(dir) = self.dir.clone() else {
            return;
        };
        match scan_notes(&dir) {
            Ok(entries) => self.entries = entries,
            Err(error) => self.error = Some(error),
        }
    }

    pub fn should_close(&self) -> bool {
        self.should_close
    }

    pub fn ui(&mut self, ui: &mut Ui) -> Vec<OverviewAction> {
        if !self.loaded {
            self.reload();
        }
        if ui.ctx().input(|input| input.viewport().close_requested()) {
            self.should_close = true;
        }
        if ui
            .ctx()
            .input_mut(|input| input.consume_key(Modifiers::default(), egui::Key::Escape))
        {
            self.should_close = true;
        }
        let mut actions = Vec::new();
        let mut close = false;
        let mut refresh = false;

        egui::Panel::top("overview-toolbar").show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("全部便笺").strong().size(16.0));
                ui.add_space(8.0);
                ui.add(
                    TextEdit::singleline(&mut self.query)
                        .hint_text("搜索标题或正文")
                        .desired_width(260.0),
                );
                if ui.button("刷新").clicked() {
                    refresh = true;
                }
                if ui.button("关闭").clicked() {
                    close = true;
                }
            });
            ui.add_space(4.0);
        });

        egui::CentralPanel::default().show(ui, |ui| {
            if let Some(error) = &self.error {
                ui.label(
                    RichText::new(format!("读取便笺失败：{error}"))
                        .color(Color32::from_rgb(196, 50, 43)),
                );
                return;
            }
            let Some(dir) = &self.dir else {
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
                    ui.add_space(10.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(12.0, 12.0);
                        for index in &visible {
                            let entry = &self.entries[*index];
                            let (rect, response) = ui.allocate_exact_size(
                                egui::vec2(CARD_WIDTH, CARD_HEIGHT),
                                Sense::click(),
                            );
                            let hovered = response.hovered();
                            let painter = ui.painter().clone();
                            painter.rect_filled(
                                rect,
                                CornerRadius::same(10),
                                Color32::from_rgb(255, 255, 255),
                            );
                            let border = if hovered {
                                Color32::from_rgb(11, 99, 246)
                            } else {
                                Color32::from_rgb(227, 228, 232)
                            };
                            painter.rect_stroke(
                                rect,
                                CornerRadius::same(10),
                                Stroke::new(1.0, border),
                                StrokeKind::Inside,
                            );
                            let inner = rect.shrink(12.0);
                            let clipped = painter.with_clip_rect(inner);
                            let title_galley = clipped.layout(
                                entry.title.clone(),
                                FontId::proportional(15.0),
                                Color32::from_rgb(32, 33, 36),
                                inner.width(),
                            );
                            clipped.galley(
                                inner.min,
                                title_galley,
                                Color32::from_rgb(32, 33, 36),
                            );
                            let body_top = inner.min.y + 26.0;
                            let body_clip = egui::Rect::from_min_max(
                                egui::pos2(inner.min.x, body_top),
                                egui::pos2(inner.max.x, inner.max.y - 18.0),
                            );
                            let body_painter = painter.with_clip_rect(body_clip);
                            let preview = if entry.preview.trim().is_empty() {
                                "（空便笺）".to_string()
                            } else {
                                entry.preview.clone()
                            };
                            let body = body_painter.layout(
                                preview,
                                FontId::proportional(13.0),
                                Color32::from_rgb(107, 107, 112),
                                inner.width(),
                            );
                            body_painter.galley(
                                egui::pos2(inner.min.x, body_top),
                                body,
                                Color32::from_rgb(107, 107, 112),
                            );
                            painter.text(
                                egui::pos2(inner.min.x, inner.max.y),
                                Align2::LEFT_BOTTOM,
                                format_time(entry.modified),
                                FontId::proportional(11.0),
                                Color32::from_rgb(154, 154, 160),
                            );

                            let delete_rect = egui::Rect::from_min_size(
                                egui::pos2(rect.max.x - 26.0, rect.min.y + 6.0),
                                egui::vec2(20.0, 20.0),
                            );
                            let delete_response = ui.interact(
                                delete_rect,
                                ui.scope_id().with(("overview-delete", &entry.path)),
                                Sense::click(),
                            );
                            let delete_hover = delete_response.hovered();
                            if hovered || delete_hover {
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
                            }
                            if delete_response.clicked() {
                                self.delete_target = Some(entry.path.clone());
                            } else if response.clicked()
                                && !delete_rect.contains(
                                    response.interact_pointer_pos().unwrap_or(egui::Pos2::ZERO),
                                )
                            {
                                actions.push(OverviewAction::OpenNote(entry.path.clone()));
                            }
                            if response.secondary_clicked() {
                                response.context_menu(|ui| {
                                    if ui.button("打开").clicked() {
                                        actions.push(OverviewAction::OpenNote(entry.path.clone()));
                                        ui.close();
                                    }
                                    if ui.button("在资源管理器中显示").clicked() {
                                        let _ = reveal_path(&entry.path);
                                        ui.close();
                                    }
                                    if ui.button("用默认应用打开").clicked() {
                                        let _ = open_path(&entry.path);
                                        ui.close();
                                    }
                                });
                            }
                        }
                    });
                    ui.add_space(12.0);
                });
        });

        if let Some(target) = self.delete_target.clone() {
            let mut choice: Option<bool> = None;
            egui::Modal::new(Id::unique("overview-delete-confirm")).show(ui.ctx(), |ui| {
                ui.set_width(320.0);
                ui.heading("删除便笺？");
                ui.add_space(6.0);
                let name = target
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                ui.label(format!("将永久删除「{name}」。"));
                ui.add_space(12.0);
                ui.with_layout(
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                        if ui.button("取消").clicked() {
                            choice = Some(false);
                        }
                        if ui.button("删除").clicked() {
                            choice = Some(true);
                        }
                    },
                );
            });
            if let Some(confirm) = choice {
                self.delete_target = None;
                if confirm {
                    if let Err(error) = fs::remove_file(&target) {
                        self.error = Some(error.to_string());
                    } else {
                        self.reload();
                    }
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
        let preview = preview_text(&html);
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
        });
    }
    entries.sort_by(|a, b| b.modified.cmp(&a.modified));
    entries.truncate(MAX_NOTES);
    Ok(entries)
}

fn preview_text(html: &str) -> String {
    let mut lines = Vec::new();
    for paragraph in parse_html(html) {
        let mut line = String::new();
        for cell in paragraph.cells {
            match cell {
                Cell::Text('\n', _, _) => line.push(' '),
                Cell::Text(c, _, _) => line.push(c),
                Cell::Media(Media::Image { .. }, _) => line.push_str("[图片]"),
                Cell::Media(Media::File { name, .. }, _) => {
                    line.push_str("[附件] ");
                    line.push_str(&name);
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

fn format_time(time: SystemTime) -> String {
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
            return String::new();
        }
    }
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
    fn format_time_is_local_datetime() {
        let text = format_time(UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000));
        assert_eq!(text.len(), 16);
        assert!(text.contains('-') && text.contains(':'));
    }
}
