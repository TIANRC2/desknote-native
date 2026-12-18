//! Clipboard history panel window (Ctrl+Alt+Shift+B), a deferred egui viewport
//! that can appear independently of the main window.

use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use eframe::egui::text::{LayoutJob, TextFormat, TextWrapping};
use eframe::egui::{
    pos2, vec2, Align2, Color32, CornerRadius, FontFamily, FontId, Id, Painter, Rect,
    ScrollArea, Sense, Stroke, StrokeKind, Ui, ViewportBuilder, ViewportId,
};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetCursorPos, GetGUIThreadInfo, GetSystemMetrics, GetWindowLongPtrW,
    GetWindowRect, GetWindowThreadProcessId, IsWindow, SetWindowLongPtrW, SetWindowPos,
    GWL_EXSTYLE, GUITHREADINFO, MA_NOACTIVATE, SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE,
    SWP_NOSIZE, SWP_NOZORDER, WM_MOUSEACTIVATE, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};

use crate::history;
use crate::ui::{self, Icon};

const WIDTH: i32 = 240;
const HEIGHT: i32 = 360;
const GAP: i32 = 8;

pub enum PanelAction {
    Hide,
    Paste(usize),
}

static ACTIONS: LazyLock<Mutex<Vec<PanelAction>>> = LazyLock::new(Default::default);
static POSITION: LazyLock<Mutex<(i32, i32)>> = LazyLock::new(|| Mutex::new((0, 0)));
static NO_ACTIVATE_HWND: AtomicIsize = AtomicIsize::new(0);
// 手动拖动：记录按下时的鼠标屏幕坐标和窗口左上角（物理像素）
static DRAG: LazyLock<Mutex<Option<(i32, i32, i32, i32)>>> = LazyLock::new(Default::default);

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
    ensure_no_activate();
    if let Some(rect) = ui.ctx().input(|input| input.viewport().outer_rect) {
        *POSITION.lock().unwrap() = (rect.left().round() as i32, rect.top().round() as i32);
    }
    if let Some(action) = draw(ui) {
        ACTIONS.lock().unwrap().push(action);
        ui.ctx().request_repaint();
    }
}

// egui/winit 的窗口点击或拖动时默认会激活并抢走前台焦点；改成不可激活浮层，
// 点击、拖动和 StartDrag 都不再让其他应用的输入框失焦（同原版剪贴板面板）。
fn ensure_no_activate() {
    let cached = HWND(NO_ACTIVATE_HWND.load(Ordering::Relaxed) as *mut core::ffi::c_void);
    if !cached.0.is_null() && unsafe { IsWindow(Some(cached)) }.as_bool() {
        return;
    }
    // 按标题找本进程的面板窗口；winit 不暴露 HWND，同名窗口可能属于别的剪贴板工具
    let mut after = HWND::default();
    let hwnd = loop {
        let Ok(candidate) =
            (unsafe { FindWindowExW(None, Some(after), PCWSTR::null(), w!("剪贴板")) })
        else {
            return;
        };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(candidate, Some(&mut pid)) };
        if pid == std::process::id() {
            break candidate;
        }
        after = candidate;
    };
    NO_ACTIVATE_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let next = (style & !(WS_EX_APPWINDOW.0 as isize))
            | (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) as isize;
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next);
        let _ = SetWindowSubclass(hwnd, Some(no_activate), 1, 0);
    }
}

// 鼠标点击只落到面板上，不激活窗口、不把键盘焦点从原来的应用抢走
unsafe extern "system" fn no_activate(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    if msg == WM_MOUSEACTIVATE {
        return LRESULT(MA_NOACTIVATE as isize);
    }
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

fn panel_hwnd() -> Option<HWND> {
    let hwnd = HWND(NO_ACTIVATE_HWND.load(Ordering::Relaxed) as *mut core::ffi::c_void);
    (!hwnd.0.is_null()).then_some(hwnd)
}

// egui 的 StartDrag 要求窗口有焦点，不可激活面板永远不满足；直接自己移动窗口
fn drag_start() {
    let Some(hwnd) = panel_hwnd() else {
        return;
    };
    let mut cursor = POINT::default();
    let mut rect = RECT::default();
    unsafe {
        let _ = GetCursorPos(&mut cursor);
        let _ = GetWindowRect(hwnd, &mut rect);
    }
    *DRAG.lock().unwrap() = Some((cursor.x, cursor.y, rect.left, rect.top));
}

fn drag_move(scale: f32) {
    let Some((sx, sy, left, top)) = *DRAG.lock().unwrap() else {
        return;
    };
    let Some(hwnd) = panel_hwnd() else {
        return;
    };
    let mut cursor = POINT::default();
    if unsafe { GetCursorPos(&mut cursor) }.is_err() {
        return;
    }
    let (x, y) = (left + cursor.x - sx, top + cursor.y - sy);
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            None,
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    *POSITION.lock().unwrap() = ((x as f32 / scale).round() as i32, (y as f32 / scale).round() as i32);
}

fn draw(ui: &mut Ui) -> Option<PanelAction> {
    let items = history::entries();
    let mut action: Option<PanelAction> = None;
    let mut hide = false;
    let mut clear = false;
    let screen = ui.ctx().content_rect();
    let bg = Color32::from_rgb(0xf4, 0xf5, 0xf8);

    eframe::egui::CentralPanel::default()
        .frame(eframe::egui::Frame::new().fill(bg))
        .show(ui, |ui| {
            if items.is_empty() {
                let painter = ui.painter().clone();
                let cx = screen.center().x;
                let mut y = screen.center().y - 70.0;
                let icon_rect = Rect::from_center_size(pos2(cx, y + 24.0), vec2(48.0, 48.0));
                painter.rect_filled(
                    icon_rect,
                    CornerRadius::same(14),
                    Color32::from_rgba_unmultiplied(255, 255, 255, 150),
                );
                painter.rect_stroke(
                    icon_rect,
                    CornerRadius::same(14),
                    Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 200)),
                    StrokeKind::Inside,
                );
                ui::paint_icon(
                    &painter,
                    icon_rect.center(),
                    26.0,
                    Icon::Note,
                    ui::INK3,
                    1.8,
                );
                y += 48.0 + 10.0;
                painter.text(
                    pos2(cx, y + 7.0),
                    Align2::CENTER_CENTER,
                    "还没有内容",
                    FontId::proportional(14.5),
                    ui::INK2,
                );
                y += 14.0 + 10.0;
                let line1 = "在便笺里选中文字、图片或文件，按";
                let line_h = 12.5 * 1.7;
                painter.text(
                    pos2(cx, y + line_h / 2.0),
                    Align2::CENTER_CENTER,
                    line1,
                    FontId::proportional(12.5),
                    ui::INK3,
                );
                y += line_h + 2.0;
                let copy = crate::hotkeys::copy_hotkey();
                let parts: Vec<&str> = copy.split('+').collect();
                let widths: Vec<f32> = parts.iter().map(|p| ui::keycap_width(ui, p)).collect();
                let caps_w: f32 =
                    widths.iter().sum::<f32>() + 3.0 * parts.len().saturating_sub(1) as f32;
                let tail = " 复制";
                let tail_w = ui::text_width(ui, tail, FontId::proportional(12.5));
                let mut x = cx - (caps_w + tail_w) / 2.0;
                for (part, w) in parts.iter().zip(widths) {
                    let cap = Rect::from_min_size(pos2(x, y + (line_h - 20.0) / 2.0), vec2(w, 20.0));
                    ui::keycap(&painter, cap, part);
                    x += w + 3.0;
                }
                painter.text(
                    pos2(x, y + line_h / 2.0),
                    Align2::LEFT_CENTER,
                    tail,
                    FontId::proportional(12.5),
                    ui::INK3,
                );
                return;
            }
            ScrollArea::vertical()
                .auto_shrink([false, false])
                .scroll_bar_visibility(eframe::egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                .show(ui, |ui| {
                    let full_w = ui.available_width();
                    ui.add_space(46.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        ui.add_space(14.0);
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 7.0;
                            let item_w = (full_w - 28.0).max(80.0);
                            ui.set_width(item_w);
                            let text_font = FontId::proportional(13.5);
                            let meta_font = FontId::proportional(11.5);
                            for (index, entry) in items.iter().enumerate() {
                                let preview = if entry.preview.trim().is_empty() {
                                    "图片".to_string()
                                } else {
                                    entry.preview.replace('\n', " ")
                                };
                                let probe = ui.painter().clone();
                                let text = layout_clamped(
                                    &probe,
                                    &preview,
                                    item_w - 18.0,
                                    text_font.clone(),
                                    ui::INK,
                                    13.5 * 1.45,
                                    2,
                                );
                                let meta = ago(entry.at);
                                let meta_h = 15.0;
                                let height = 9.0 + text.size().y + 2.0 + meta_h + 9.0;
                                let (rect, response) =
                                    ui.allocate_exact_size(vec2(item_w, height), Sense::click());
                                let painter = ui.painter().clone();
                                let hovered = response.hovered();
                                ui::shadow(
                                    &painter,
                                    rect,
                                    11.0,
                                    [0, 1],
                                    2,
                                    0,
                                    Color32::from_black_alpha(10),
                                );
                                painter.rect_filled(
                                    rect,
                                    CornerRadius::same(11),
                                    if hovered {
                                        Color32::from_rgba_unmultiplied(255, 255, 255, 225)
                                    } else {
                                        Color32::from_rgba_unmultiplied(255, 255, 255, 185)
                                    },
                                );
                                painter.rect_stroke(
                                    rect,
                                    CornerRadius::same(11),
                                    Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 110)),
                                    StrokeKind::Inside,
                                );
                                let text_h = text.size().y;
                                painter.galley(rect.min + vec2(9.0, 9.0), text, ui::INK);
                                painter.text(
                                    pos2(rect.min.x + 9.0, rect.min.y + 9.0 + text_h + 2.0),
                                    Align2::LEFT_TOP,
                                    meta,
                                    meta_font.clone(),
                                    ui::INK3,
                                );
                                if response.hovered() {
                                    ui.ctx().set_cursor_icon(eframe::egui::CursorIcon::PointingHand);
                                }
                                if response.clicked() {
                                    action = Some(PanelAction::Paste(index));
                                }
                            }
                            ui.add_space(40.0);
                        });
                    });
                });
        });

    // Floating header: grip + title on the left, round close button on the right.
    let painter = ui.painter().clone();
    let header_center_y = screen.min.y + 26.0;
    let grip_rect = Rect::from_min_size(pos2(screen.min.x + 12.0, header_center_y - 9.0), vec2(18.0, 18.0));
    let titlebar_rect = Rect::from_min_max(
        pos2(screen.min.x + 10.0, screen.min.y + 12.0),
        pos2(screen.min.x + 110.0, screen.min.y + 40.0),
    );
    let drag = ui.interact(
        titlebar_rect,
        Id::unique("panel-drag"),
        Sense::click_and_drag(),
    );
    if drag.drag_started() {
        drag_start();
    }
    if drag.dragged() {
        drag_move(ui.ctx().pixels_per_point());
    }
    if drag.drag_stopped() {
        *DRAG.lock().unwrap() = None;
    }
    if drag.hovered() {
        ui.ctx().set_cursor_icon(eframe::egui::CursorIcon::Grab);
    }
    let grip_color = if drag.hovered() { ui::INK2 } else { ui::INK3 };
    for (col, row) in [(0.0, 0.0), (4.0, 0.0), (0.0, 5.0), (4.0, 5.0), (0.0, 10.0), (4.0, 10.0)] {
        painter.circle_filled(
            pos2(grip_rect.min.x + 5.0 + col, grip_rect.min.y + 4.0 + row),
            1.5,
            grip_color,
        );
    }
    painter.text(
        pos2(screen.min.x + 34.0, header_center_y),
        Align2::LEFT_CENTER,
        "剪贴板",
        FontId::new(15.5, FontFamily::Name("bold".into())),
        ui::INK,
    );
    let close_rect = Rect::from_min_size(
        pos2(screen.max.x - 16.0 - 32.0, screen.min.y + 10.0),
        vec2(32.0, 32.0),
    );
    if ui::circle_button(
        ui,
        Id::unique("panel-close"),
        close_rect,
        Icon::Close,
        ui::CircleStyle::Glass,
        true,
    )
    .clicked()
    {
        hide = true;
    }

    // Floating clear button at bottom-right.
    let label = "清空";
    let w = ui::text_width(ui, label, FontId::proportional(14.0)) + 28.0;
    let clear_rect = Rect::from_min_size(
        pos2(screen.max.x - 16.0 - w, screen.max.y - 12.0 - 30.0),
        vec2(w, 30.0),
    );
    let enabled = !items.is_empty();
    let clear_response = ui.interact(
        clear_rect,
        Id::unique("panel-clear"),
        if enabled { Sense::click() } else { Sense::hover() },
    );
    let hovered = enabled && clear_response.hovered();
    let fill = if !enabled {
        Color32::from_rgba_unmultiplied(255, 59, 48, 90)
    } else if hovered {
        Color32::from_rgb(255, 86, 90)
    } else {
        Color32::from_rgba_unmultiplied(255, 59, 48, 235)
    };
    if enabled {
        ui::card_shadow(&painter, clear_rect, 14.0);
    }
    painter.rect_filled(clear_rect, CornerRadius::same(14), fill);
    painter.text(
        clear_rect.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(14.0),
        Color32::WHITE,
    );
    if hovered {
        ui.ctx().set_cursor_icon(eframe::egui::CursorIcon::PointingHand);
    }
    if enabled && clear_response.clicked() {
        clear = true;
    }

    if clear {
        history::clear();
    }
    if action.is_none() && hide {
        action = Some(PanelAction::Hide);
    }
    action
}

fn layout_clamped(
    painter: &Painter,
    text: &str,
    width: f32,
    font: FontId,
    color: Color32,
    line_height: f32,
    max_rows: usize,
) -> std::sync::Arc<eframe::egui::Galley> {
    let layout = |value: &str| {
        let mut job = LayoutJob::default();
        job.wrap = TextWrapping {
            max_width: width,
            ..Default::default()
        };
        let mut format = TextFormat::simple(font.clone(), color);
        format.line_height = Some(line_height);
        job.append(value, 0.0, format);
        painter.layout_job(job)
    };
    let full = layout(text);
    if full.rows.len() <= max_rows {
        return full;
    }
    let chars: Vec<char> = text.chars().collect();
    let mut lo = 0usize;
    let mut hi = chars.len();
    while lo < hi {
        let mid = (lo + hi + 1) / 2;
        let candidate: String = chars[..mid].iter().collect::<String>() + "…";
        if layout(&candidate).rows.len() <= max_rows {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let clipped: String = chars[..lo].iter().collect::<String>() + "…";
    layout(&clipped)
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
