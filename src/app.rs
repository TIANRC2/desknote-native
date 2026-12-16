//! Native Desknote window: toolbar, rich-text note area and HTML file I/O.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui::{
    self, Align, Color32, FontData, FontDefinitions, FontFamily, FontId, Id, Key, Layout, Modifiers,
    RichText, ScrollArea, Sense, Stroke, TextEdit, TextFormat, Ui, ViewportCommand,
};
use eframe::egui::text::{LayoutJob, TextWrapping};
use egui_richedit::{Laid, Mark, ParagraphJob, RichEdit, Selection};

use crate::document::{Cell, Marks, Media, NoteDoc};

const UNTITLED: &str = "无标题便笺";
const TEXT_SIZE: f32 = 16.0;
const LINE_HEIGHT: f32 = 25.0;

#[derive(Clone, Copy)]
enum Action {
    New,
    Open,
    Save,
    Undo,
    Redo,
    Toggle(Mark),
}

#[derive(Clone, Copy)]
enum Pending {
    New,
    Open,
    Close,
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
}

impl DesknoteApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        setup_fonts(&cc.egui_ctx);
        let ctx = &cc.egui_ctx;
        ctx.set_visuals(egui::Visuals::light());
        let mut style = (*ctx.style_of(egui::Theme::Light)).clone();
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(10.0, 4.0);
        ctx.set_style_of(egui::Theme::Light, style);

        let doc = NoteDoc::empty();
        let saved_html = doc.to_html();
        let mut editor = RichEdit::new(Id::unique("note-editor"));
        editor.select(doc.caret_at_start());
        Self {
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
        }
    }

    fn recompute_dirty(&mut self) {
        self.dirty = self.doc.to_html() != self.saved_html || self.title != self.saved_title;
    }

    fn new_note(&mut self) {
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
        match fs::read_to_string(&path) {
            Ok(html) => {
                self.doc = NoteDoc::from_html(&html);
                self.title = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| UNTITLED.to_string());
                self.path = Some(path);
                self.saved_html = self.doc.to_html();
                self.saved_title = self.title.clone();
                self.dirty = false;
                self.message = None;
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
        self.path = Some(new_path.to_path_buf());
        self.title = new_path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| UNTITLED.to_string());
        self.saved_html = content.to_string();
        self.saved_title = self.title.clone();
        self.dirty = false;
        self.message = Some("已保存".to_string());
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

    fn run_action(&mut self, ui: &Ui, action: Action) {
        match action {
            Action::New => {
                if self.dirty {
                    self.confirm = Some(Pending::New);
                } else {
                    self.new_note();
                }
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
        }
        ui.ctx().request_repaint();
    }

    fn show_confirm(&mut self, ui: &Ui) {
        let Some(pending) = self.confirm else {
            return;
        };
        let mut choice: Option<bool> = None;
        egui::Modal::new(Id::unique("unsaved-confirm")).show(ui.ctx(), |ui| {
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
                    Pending::New => self.new_note(),
                    Pending::Open => {
                        self.open_note();
                    }
                    Pending::Close => {
                        self.dirty = false;
                        self.force_close = true;
                        ui.ctx().send_viewport_cmd(ViewportCommand::Close);
                    }
                }
            }
        }
    }
}

impl eframe::App for DesknoteApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        if ui.ctx().input(|i| i.viewport().close_requested())
            && self.dirty
            && !self.force_close
        {
            ui.ctx().send_viewport_cmd(ViewportCommand::CancelClose);
            self.confirm = Some(Pending::Close);
        }

        let mut actions: Vec<Action> = Vec::new();
        let editor_focused = self.editor.has_focus(ui.ctx());
        ui.input_mut(|input| {
            if input.consume_key(Modifiers::COMMAND, Key::S) {
                actions.push(Action::Save);
            }
            if input.consume_key(Modifiers::COMMAND, Key::O) {
                actions.push(Action::Open);
            }
            if input.consume_key(Modifiers::COMMAND, Key::N) {
                actions.push(Action::New);
            }
            if editor_focused {
                let shift = Modifiers {
                    command: true,
                    shift: true,
                    ..Default::default()
                };
                if input.consume_key(shift, Key::Z)
                    || input.consume_key(Modifiers::COMMAND, Key::Y)
                {
                    actions.push(Action::Redo);
                } else if input.consume_key(Modifiers::COMMAND, Key::Z) {
                    actions.push(Action::Undo);
                }
            }
        });

        egui::Panel::top("toolbar").show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let title_response = ui.add(
                    TextEdit::singleline(&mut self.title)
                        .frame(egui::Frame::NONE)
                        .font(FontId::proportional(17.0))
                        .desired_width(220.0),
                );
                if title_response.changed() {
                    self.changed = true;
                }
                ui.separator();
                if ui.button("新建").clicked() {
                    actions.push(Action::New);
                }
                if ui.button("打开").clicked() {
                    actions.push(Action::Open);
                }
                if ui.button("保存").clicked() {
                    actions.push(Action::Save);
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
            });
            ui.add_space(4.0);
        });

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
                if let Some(message) = &self.message {
                    ui.separator();
                    ui.label(RichText::new(message).small());
                }
            });
        });

        let ink = Color32::from_rgb(32, 33, 36);
        egui::CentralPanel::default().show(ui, |ui| {
            ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    self.changed |= self.editor.input(ui, &mut self.doc);

                    ui.add_space(16.0);
                    ui.horizontal(|ui| {
                        ui.add_space(24.0);
                        ui.vertical(|ui| {
                            let width = (ui.available_width() - 24.0).max(120.0);
                            let count = self.doc.paragraph_count();
                            for index in 0..count {
                                let mut job = ParagraphJob::new(LayoutJob {
                                    wrap: TextWrapping {
                                        max_width: width,
                                        ..Default::default()
                                    },
                                    ..Default::default()
                                });
                                let cells = self
                                    .doc
                                    .paragraph_cells(index)
                                    .unwrap_or(&[]);
                                let mut i = 0;
                                while i < cells.len() {
                                    match &cells[i] {
                                        Cell::Media(media) => {
                                            job.atom(&media.label(), 1, media_format(media));
                                            i += 1;
                                        }
                                        Cell::Text(_, marks) => {
                                            let marks = *marks;
                                            let mut run = String::new();
                                            while i < cells.len() {
                                                match &cells[i] {
                                                    Cell::Text(c, m) if *m == marks => {
                                                        run.push(*c);
                                                        i += 1;
                                                    }
                                                    _ => break,
                                                }
                                            }
                                            job.text(&run, text_format(marks, ink));
                                        }
                                    }
                                }
                                if job.is_empty() {
                                    job.atom(" ", 0, text_format(Marks::default(), ink));
                                }
                                let (job, map) = job.into_parts();
                                let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
                                let height = galley.size().y.max(LINE_HEIGHT);
                                let (rect, response) = ui.allocate_exact_size(
                                    egui::vec2(width, height),
                                    Sense::click_and_drag(),
                                );
                                let laid = Laid {
                                    galley,
                                    map,
                                    origin: rect.min,
                                };
                                self.editor.paragraph(ui, &response, &index, laid);
                                ui.add_space(4.0);
                            }
                            ui.add_space(80.0);
                        });
                    });
                });
        });

        if self.changed {
            self.changed = false;
            self.recompute_dirty();
        }
        for action in actions {
            self.run_action(ui, action);
        }
        self.show_confirm(ui);
    }
}

fn text_format(marks: Marks, ink: Color32) -> TextFormat {
    let family = if marks.bold() {
        FontFamily::Name("bold".into())
    } else {
        FontFamily::Proportional
    };
    let mut format = TextFormat::simple(FontId::new(TEXT_SIZE, family), ink);
    format.line_height = Some(LINE_HEIGHT);
    format.italics = marks.italic();
    if marks.underline() {
        format.underline = Stroke::new(1.0, ink);
    }
    if marks.strike() {
        format.strikethrough = Stroke::new(1.0, ink);
    }
    format
}

fn media_format(media: &Media) -> TextFormat {
    let ink = match media {
        Media::Image { .. } => Color32::from_rgb(11, 99, 246),
        Media::File { .. } => Color32::from_rgb(70, 70, 76),
    };
    let mut format = TextFormat::simple(FontId::new(TEXT_SIZE, FontFamily::Proportional), ink);
    format.line_height = Some(LINE_HEIGHT);
    format.background = Color32::from_rgb(238, 240, 244);
    format.expand_bg = 2.0;
    format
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
    let base = std::env::var_os("LOCALAPPDATA")?;
    let path = PathBuf::from(base)
        .join("com.desknote.app")
        .join("settings.json");
    let bytes = fs::read(path).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let dir = value.get("desknote.saveDir")?.as_str()?.trim();
    (!dir.is_empty()).then(|| PathBuf::from(dir))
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
