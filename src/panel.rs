//! Clipboard history panel window (Ctrl+Alt+Shift+B), a deferred egui viewport
//! that can appear independently of the main window.

use std::sync::{LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use eframe::egui::{
    pos2, vec2, Align, Align2, Color32, CornerRadius, FontId, Label, Layout, RichText, ScrollArea,
    Sense, Stroke, StrokeKind, Ui, ViewportBuilder, ViewportCommand, ViewportId,
};
use windows::Win32::Foundation::POINT;
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetGUIThreadInfo, GetSystemMetrics, GUITHREADINFO, SM_CXSCREEN, SM_CYSCREEN,
};

use crate::history;

const WIDTH: i32 = 240;
const HEIGHT: i32 = 360;
const GAP: i32 = 8;

pub enum PanelAction {
    Hide,
    Paste(usize),
}

static ACTIONS: LazyLock<Mutex<Vec<PanelAction>>> = LazyLock::new(Default::default);
static POSITION: LazyLock<Mutex<(i32, i32)>> = LazyLock::new(|| Mutex::new((0, 0)));

pub fn viewport_id() -> ViewportId {
    ViewportId::from_hash_of("clipboard-panel")
}

pub fn builder(visible: bool, position: Option<(i32, i32)>) -> ViewportBuilder {
    let mut builder = ViewportBuilder::default()
        .with_title("剪贴板")
        .with_inner_size([WIDTH as f32, HEIGHT as f32])
        .with_min_inner_size([WIDTH as f32, HEIGHT as f32])
        .with_decorations(false)
        .with_resizable(false)
        .with_always_on_top()
        .with_taskbar(false)
        .with_active(false)
        .with_has_shadow(true)
        .with_visible(visible);
    if let Some((left, top)) = position {
        builder = builder.with_position(pos2(left as f32, top as f32));
    }
    builder
}

pub fn take_actions() -> Vec<PanelAction> {
    std::mem::take(&mut *ACTIONS.lock().unwrap())
}

pub struct ClipboardPanel {
    pub shown: bool,
    pub target: Option<(isize, u32)>,
    anchor_pid: u32,
    mouse_down: bool,
}

impl ClipboardPanel {
    pub fn new() -> Self {
        Self {
            shown: false,
            target: None,
            anchor_pid: 0,
            mouse_down: false,
        }
    }

    pub fn position(&self) -> (i32, i32) {
        *POSITION.lock().unwrap()
    }

    pub fn show(
        &mut self,
        ctx: &eframe::egui::Context,
        target: Option<(isize, u32)>,
        anchor_pid: u32,
        thread: u32,
    ) {
        let (left, top) = anchor_position(thread).unwrap_or((48, 120));
        *POSITION.lock().unwrap() = (left, top);
        self.target = target;
        self.anchor_pid = anchor_pid;
        self.shown = true;
        self.mouse_down = false;
        ctx.request_repaint();
    }

    pub fn hide(&mut self, ctx: &eframe::egui::Context) {
        self.shown = false;
        self.target = None;
        // 不显示时不再调用 show_viewport_deferred，egui 会关闭这个窗口并释放资源。
        ctx.request_repaint();
    }

    pub fn poll_dismiss(&mut self, ctx: &eframe::egui::Context) {
        if !self.shown {
            self.mouse_down = false;
            return;
        }
        let own = std::process::id();
        let foreground = crate::hotkeys::foreground_pid();
        if self.anchor_pid != 0
            && foreground != 0
            && foreground != own
            && foreground != self.anchor_pid
        {
            self.hide(ctx);
            return;
        }
        let down = unsafe {
            GetAsyncKeyState(VK_LBUTTON.0 as i32) < 0 || GetAsyncKeyState(VK_RBUTTON.0 as i32) < 0
        };
        if !self.mouse_down && down {
            if let Some(point) = cursor_point() {
                let (left, top) = *POSITION.lock().unwrap();
                if point.x < left
                    || point.x >= left + WIDTH
                    || point.y < top
                    || point.y >= top + HEIGHT
                {
                    self.hide(ctx);
                    return;
                }
            }
        }
        self.mouse_down = down;
    }
}

fn anchor_position(thread: u32) -> Option<(i32, i32)> {
    let point = caret_point(thread).or_else(cursor_point)?;
    let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    let screen_h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    Some(anchored(point, WIDTH, HEIGHT, 0, 0, screen_w, screen_h))
}

/// Deferred viewport UI callback; runs on the panel viewport's own passes.
pub fn deferred_ui(ui: &mut Ui) {
    if let Some(rect) = ui.ctx().input(|input| input.viewport().outer_rect) {
        *POSITION.lock().unwrap() = (rect.left().round() as i32, rect.top().round() as i32);
    }
    if let Some(action) = draw(ui) {
        ACTIONS.lock().unwrap().push(action);
        ui.ctx().request_repaint();
    }
}

fn draw(ui: &mut Ui) -> Option<PanelAction> {
    let items = history::entries();
    let mut action: Option<PanelAction> = None;
    let mut hide = false;
    let mut clear = false;

    eframe::egui::Panel::top("panel-head").show(ui, |ui| {
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            let drag = ui.add(
                Label::new(RichText::new("剪贴板").strong().size(15.0))
                    .sense(Sense::click_and_drag()),
            );
            if drag.drag_started() {
                ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add(eframe::egui::Button::new(RichText::new("×").size(16.0)).frame(false))
                    .clicked()
                {
                    hide = true;
                }
            });
        });
        ui.add_space(2.0);
    });

    eframe::egui::Panel::bottom("panel-foot").show(ui, |ui| {
        ui.add_space(2.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui
                .add_enabled(!items.is_empty(), eframe::egui::Button::new("清空"))
                .clicked()
            {
                clear = true;
            }
        });
        ui.add_space(2.0);
    });

    eframe::egui::CentralPanel::default()
        .frame(eframe::egui::Frame::new().fill(Color32::from_rgb(247, 248, 251)))
        .show(ui, |ui| {
            if items.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space(60.0);
                    ui.label(
                        RichText::new("还没有内容")
                            .strong()
                            .color(Color32::from_rgb(32, 33, 36)),
                    );
                    ui.add_space(8.0);
                    let copy = crate::hotkeys::copy_hotkey();
                    ui.label(
                        RichText::new(format!(
                            "在便笺里选中文字、图片或文件，按 {copy} 复制"
                        ))
                        .small()
                        .weak(),
                    );
                });
                return;
            }
            ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for (index, entry) in items.iter().enumerate() {
                        let (rect, response) = ui.allocate_exact_size(
                            vec2(ui.available_width(), 50.0),
                            Sense::click(),
                        );
                        let hovered = response.hovered();
                        let painter = ui.painter().clone();
                        painter.rect_filled(
                            rect,
                            CornerRadius::same(8),
                            if hovered {
                                Color32::from_rgb(235, 240, 250)
                            } else {
                                Color32::from_rgb(255, 255, 255)
                            },
                        );
                        painter.rect_stroke(
                            rect,
                            CornerRadius::same(8),
                            Stroke::new(
                                1.0,
                                if hovered {
                                    Color32::from_rgb(11, 99, 246)
                                } else {
                                    Color32::from_rgb(230, 232, 236)
                                },
                            ),
                            StrokeKind::Inside,
                        );
                        let preview = if entry.preview.trim().is_empty() {
                            "图片".to_string()
                        } else {
                            entry.preview.replace('\n', " ")
                        };
                        let text_rect = eframe::egui::Rect::from_min_size(
                            rect.min + vec2(9.0, 6.0),
                            vec2(rect.width() - 18.0, 20.0),
                        );
                        let galley = fit_text(
                            &painter,
                            &preview,
                            text_rect.width(),
                            FontId::proportional(13.0),
                            Color32::from_rgb(32, 33, 36),
                        );
                        painter.with_clip_rect(text_rect).galley(
                            text_rect.min,
                            galley,
                            Color32::from_rgb(32, 33, 36),
                        );
                        let mut meta = ago(entry.at);
                        if !entry.images.is_empty() {
                            meta.push_str(&format!(" · {} 张图片", entry.images.len()));
                        }
                        if !entry.files.is_empty() {
                            meta.push_str(&format!(" · {} 个文件", entry.files.len()));
                        }
                        painter.text(
                            pos2(rect.min.x + 9.0, rect.max.y - 7.0),
                            Align2::LEFT_BOTTOM,
                            meta,
                            FontId::proportional(11.0),
                            Color32::from_rgb(130, 132, 138),
                        );
                        if response.clicked() {
                            action = Some(PanelAction::Paste(index));
                        }
                    }
                });
        });

    if clear {
        history::clear();
    }
    if action.is_none() && hide {
        action = Some(PanelAction::Hide);
    }
    action
}

fn fit_text(
    painter: &eframe::egui::Painter,
    text: &str,
    max_width: f32,
    font: FontId,
    color: Color32,
) -> std::sync::Arc<eframe::egui::Galley> {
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

fn ago(at: u64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let seconds = now.saturating_sub(at) / 1000;
    if seconds < 60 {
        "刚刚".to_string()
    } else if seconds < 3600 {
        format!("{} 分钟前", seconds / 60)
    } else if seconds < 86400 {
        format!("{} 小时前", seconds / 3600)
    } else {
        format!("{} 天前", seconds / 86400)
    }
}

fn caret_point(thread: u32) -> Option<POINT> {
    if thread == 0 {
        return None;
    }
    let mut info = GUITHREADINFO {
        cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetGUIThreadInfo(thread, &mut info) }.is_err()
        || info.hwndCaret.0.is_null()
        || (info.rcCaret.right == 0 && info.rcCaret.bottom == 0)
    {
        return None;
    }
    let mut point = POINT {
        x: info.rcCaret.right,
        y: info.rcCaret.bottom,
    };
    unsafe { ClientToScreen(info.hwndCaret, &mut point) }
        .as_bool()
        .then_some(point)
}

fn cursor_point() -> Option<POINT> {
    let mut point = POINT::default();
    unsafe { GetCursorPos(&mut point) }.is_ok().then_some(point)
}

fn anchored(
    point: POINT,
    width: i32,
    height: i32,
    left_bound: i32,
    top_bound: i32,
    right_bound: i32,
    bottom_bound: i32,
) -> (i32, i32) {
    let mut top = point.y + GAP;
    if top + height > bottom_bound {
        top = point.y - height - GAP;
    }
    let left = point.x.min(right_bound - width).max(left_bound);
    let top = top.min(bottom_bound - height).max(top_bound);
    (left, top)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anchored_matches_original_rules() {
        assert_eq!(
            anchored(POINT { x: 100, y: 100 }, 240, 360, 0, 0, 1920, 1080),
            (100, 108)
        );
        assert_eq!(
            anchored(POINT { x: 100, y: 900 }, 240, 360, 0, 0, 1920, 1080),
            (100, 532)
        );
        assert_eq!(
            anchored(POINT { x: 1900, y: 100 }, 240, 360, 0, 0, 1920, 1080),
            (1680, 108)
        );
        assert_eq!(
            anchored(POINT { x: -10, y: -10 }, 320, 360, 0, 0, 1920, 1080),
            (0, 0)
        );
    }
}
