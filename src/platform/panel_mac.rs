//! macOS clipboard history panel: our own AppKit `NSPanel` (non-activating,
//! floating, built with native controls) — no winit/egui viewport involved.

use std::cell::RefCell;

use eframe::egui;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, Sel};
use objc2::{define_class, msg_send, sel, AllocAnyThread};
use objc2_app_kit::{
    NSButton, NSButtonCell, NSColor, NSControl, NSControlBorderShape, NSFont, NSGlassEffectView,
    NSGlassEffectViewStyle, NSImage, NSLineBreakMode, NSPanel, NSScreen, NSTextAlignment,
    NSTextField, NSView, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_foundation::{MainThreadMarker, NSPoint, NSRect, NSSize, NSString};

use super::*;

const PANEL_WIDTH: f64 = WIDTH as f64;
/// 固定和旧版剪贴栏一致的 360pt 高度，最多完整显示 5 条历史。
const PANEL_HEIGHT: f64 = HEIGHT as f64;
const ROW_HEIGHT: f64 = 46.0;
const ROW_GAP: f64 = 6.0;
const HEADER_H: f64 = 46.0;

#[derive(Default)]
struct TargetIvars;

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "DesknotePanelTarget"]
    #[ivars = TargetIvars]
    struct PanelTarget;

    impl PanelTarget {
        #[unsafe(method(rowClicked:))]
        fn row_clicked(&self, sender: &NSButton) {
            let index = sender.tag().max(0) as usize;
            push_action(PanelAction::Paste(index));
        }

        #[unsafe(method(closeClicked:))]
        fn close_clicked(&self, _sender: &NSButton) {
            push_action(PanelAction::Hide);
        }

        #[unsafe(method(clearClicked:))]
        fn clear_clicked(&self, _sender: &NSButton) {
            // 清空后直接收起面板：在按钮自身的 action 里销毁正在响应的按钮不安全
            crate::history::clear();
            push_action(PanelAction::Hide);
        }
    }

    unsafe impl NSObjectProtocol for PanelTarget {}
);

struct State {
    window: Option<Retained<NSPanel>>,
    glass: Option<Retained<NSGlassEffectView>>,
    rows: Vec<Retained<NSButton>>,
    empty_labels: Vec<Retained<NSTextField>>,
    title: Option<Retained<NSTextField>>,
    close: Option<Retained<NSButton>>,
    clear: Option<Retained<NSButton>>,
    target: Option<usize>,
    ctx: Option<egui::Context>,
    height: f64,
}

impl Default for State {
    fn default() -> Self {
        Self {
            window: None,
            glass: None,
            rows: Vec::new(),
            empty_labels: Vec::new(),
            title: None,
            close: None,
            clear: None,
            target: None,
            ctx: None,
            height: PANEL_HEIGHT,
        }
    }
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

fn request_repaint() {
    STATE.with(|cell| {
        if let Some(ctx) = cell.borrow().ctx.as_ref() {
            ctx.request_repaint();
        }
    });
}

fn push_action(action: PanelAction) {
    ACTIONS.lock().unwrap().push(action);
    request_repaint();
}

fn target_ptr(state: &mut State) -> usize {
    if let Some(ptr) = state.target {
        return ptr;
    }
    let target = PanelTarget::alloc().set_ivars(TargetIvars);
    let target: Retained<PanelTarget> = unsafe { msg_send![super(target), init] };
    let ptr = Retained::as_ptr(&target) as usize;
    std::mem::forget(target);
    state.target = Some(ptr);
    ptr
}

unsafe fn wire(control: &NSControl, target: usize, action: Sel) {
    let any = unsafe { &*(target as *const AnyObject) };
    unsafe {
        control.setTarget(Some(any));
        control.setAction(Some(action));
    }
}

fn ns_view<T: objc2::Message>(object: &Retained<T>) -> &NSView {
    unsafe { &*(Retained::as_ptr(object) as *const NSView) }
}

fn frame_from_top(left: f64, top: f64, width: f64, height: f64, panel_h: f64) -> NSRect {
    NSRect {
        origin: NSPoint {
            x: left,
            y: panel_h - top - height,
        },
        size: NSSize { width, height },
    }
}

fn main_screen_size() -> (f64, f64) {
    MainThreadMarker::new()
        .and_then(NSScreen::mainScreen)
        .map(|screen| {
            let frame = screen.frame();
            (frame.size.width, frame.size.height)
        })
        .unwrap_or((1440.0, 900.0))
}

pub fn cursor_point() -> Option<(i32, i32)> {
    let location = objc2_app_kit::NSEvent::mouseLocation();
    let (_, screen_h) = main_screen_size();
    Some((
        location.x.round() as i32,
        (screen_h - location.y).round() as i32,
    ))
}

fn label(text: &str, size: f64, mtm: MainThreadMarker) -> Retained<NSTextField> {
    let field = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    field.setFont(Some(&NSFont::systemFontOfSize(size)));
    field
}

fn symbol_image(name: &str) -> Option<Retained<NSImage>> {
    NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str(name), None)
}

fn tint_red(button: &NSButton) {
    let red = NSColor::colorWithSRGBRed_green_blue_alpha(0.68, 0.12, 0.14, 0.78);
    button.setBezelColor(Some(&red));
    let ink = NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.92);
    button.setContentTintColor(Some(&ink));
}

fn ensure_window(state: &mut State, mtm: MainThreadMarker) {
    if state.window.is_some() {
        return;
    }
    let target = target_ptr(state);
    let panel = NSPanel::new(mtm);
    panel.setStyleMask(NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel);
    panel.setLevel(objc2_app_kit::NSFloatingWindowLevel);
    panel.setFloatingPanel(true);
    panel.setBecomesKeyOnlyIfNeeded(true);
    panel.setWorksWhenModal(true);
    panel.setHidesOnDeactivate(false);
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::Stationary,
    );
    panel.setMovableByWindowBackground(true);
    panel.setHasShadow(true);
    panel.setOpaque(false);
    panel.setBackgroundColor(Some(&NSColor::clearColor()));

    let glass = NSGlassEffectView::new(mtm);
    glass.setStyle(NSGlassEffectViewStyle::Regular);
    glass.setCornerRadius(18.0);
    glass.setFrame(NSRect {
        origin: NSPoint { x: 0.0, y: 0.0 },
        size: NSSize {
            width: PANEL_WIDTH,
            height: state.height,
        },
    });
    panel.setContentView(Some(ns_view(&glass)));

    let title = label("剪贴板", 15.0, mtm);
    title.setTextColor(Some(&NSColor::labelColor()));
    title.setFrame(frame_from_top(16.0, 12.0, 140.0, 22.0, state.height));
    ns_view(&glass).addSubview(ns_view(&title));

    let close = NSButton::new(mtm);
    close.setBezelStyle(objc2_app_kit::NSBezelStyle::Glass);
    close.setBorderShape(NSControlBorderShape::Circle);
    close.setTitle(&NSString::from_str(""));
    if let Some(image) = symbol_image("xmark") {
        close.setImage(Some(&image));
    }
    close.setImagePosition(objc2_app_kit::NSCellImagePosition::ImageOnly);
    close.setFrame(frame_from_top(PANEL_WIDTH - 16.0 - 32.0, 10.0, 32.0, 32.0, state.height));
    close.setTag(-1);
    unsafe { wire(&close, target, sel!(closeClicked:)) };
    ns_view(&glass).addSubview(ns_view(&close));
    state.title = Some(title);
    state.close = Some(close);

    let clear = NSButton::new(mtm);
    clear.setBezelStyle(objc2_app_kit::NSBezelStyle::Glass);
    clear.setBorderShape(NSControlBorderShape::Capsule);
    clear.setTitle(&NSString::from_str("清空"));
    clear.setFont(Some(&NSFont::systemFontOfSize(13.0)));
    tint_red(&clear);
    clear.setTag(-2);
    unsafe { wire(&clear, target, sel!(clearClicked:)) };
    ns_view(&glass).addSubview(ns_view(&clear));
    state.clear = Some(clear);

    state.glass = Some(glass);
    state.window = Some(panel);
}

fn rebuild(state: &mut State, mtm: MainThreadMarker) {
    ensure_window(state, mtm);
    let Some(glass) = state.glass.clone() else {
        return;
    };
    let Some(window) = state.window.clone() else {
        return;
    };
    let Some(clear) = state.clear.clone() else {
        return;
    };
    let title_label = state.title.clone();
    let close_button = state.close.clone();
    let target = target_ptr(state);

    for row in state.rows.drain(..) {
        ns_view(&row).removeFromSuperview();
    }
    for item in state.empty_labels.drain(..) {
        ns_view(&item).removeFromSuperview();
    }
    let items = history::entries();
    let height = PANEL_HEIGHT;
    state.height = height;

    window.setContentSize(NSSize {
        width: PANEL_WIDTH,
        height,
    });
    glass.setFrame(NSRect {
        origin: NSPoint { x: 0.0, y: 0.0 },
        size: NSSize {
            width: PANEL_WIDTH,
            height,
        },
    });
    let glass_view = ns_view(&glass);
    // 面板高度随行数/空状态变化，顶部标题和关闭钮必须每帧按新高度重新定位
    if let Some(title) = title_label {
        title.setFrame(frame_from_top(16.0, 12.0, 140.0, 22.0, height));
    }
    if let Some(close) = close_button {
        close.setFrame(frame_from_top(PANEL_WIDTH - 16.0 - 32.0, 10.0, 32.0, 32.0, height));
    }
    clear.setFrame(frame_from_top(
        PANEL_WIDTH - 16.0 - 68.0,
        height - 12.0 - 30.0,
        68.0,
        30.0,
        height,
    ));
    clear.setEnabled(!items.is_empty());

    if items.is_empty() {
        let heading = label("还没有内容", 14.0, mtm);
        heading.setAlignment(NSTextAlignment::Center);
        heading.setTextColor(Some(&NSColor::secondaryLabelColor()));
        heading.setFrame(frame_from_top(16.0, 146.0, PANEL_WIDTH - 32.0, 22.0, height));
        glass_view.addSubview(ns_view(&heading));
        state.empty_labels.push(heading);

        let hint = label("在便笺中选中文字、图片或文件，\n按 ⌘C 加入剪贴板历史。", 12.0, mtm);
        hint.setAlignment(NSTextAlignment::Center);
        hint.setTextColor(Some(&NSColor::tertiaryLabelColor()));
        if let Some(cell) = hint.cell() {
            let cell: &NSButtonCell = unsafe { &*(Retained::as_ptr(&cell) as *const NSButtonCell) };
            cell.setWraps(true);
        }
        hint.setFrame(frame_from_top(16.0, 176.0, PANEL_WIDTH - 32.0, 44.0, height));
        glass_view.addSubview(ns_view(&hint));
        state.empty_labels.push(hint);
        return;
    }

    for (index, entry) in items.iter().enumerate() {
        let preview = if entry.preview.trim().is_empty() {
            "图片".to_string()
        } else {
            entry.preview.replace('\n', " ")
        };
        let preview: String = preview.chars().take(80).collect();
        let title = format!("{preview}\n{}", ago(entry.at));
        let button = NSButton::new(mtm);
        button.setBezelStyle(objc2_app_kit::NSBezelStyle::Glass);
        button.setBorderShape(NSControlBorderShape::RoundedRectangle);
        button.setTitle(&NSString::from_str(&title));
        button.setFont(Some(&NSFont::systemFontOfSize(12.5)));
        if let Some(cell) = button.cell() {
            let cell: &NSButtonCell = unsafe { &*(Retained::as_ptr(&cell) as *const NSButtonCell) };
            cell.setWraps(true);
            cell.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            cell.setAlignment(NSTextAlignment::Left);
        }
        let top = HEADER_H + index as f64 * (ROW_HEIGHT + ROW_GAP);
        button.setFrame(frame_from_top(14.0, top, PANEL_WIDTH - 28.0, ROW_HEIGHT, height));
        button.setTag(index as isize);
        unsafe { wire(&button, target, sel!(rowClicked:)) };
        glass_view.addSubview(ns_view(&button));
        state.rows.push(button);
    }
}

fn anchor_for(height: f64) -> (i32, i32) {
    let point = cursor_point().unwrap_or((60, 140));
    let (screen_w, screen_h) = main_screen_size();
    anchored(
        point,
        WIDTH,
        height.round() as i32,
        0,
        0,
        screen_w as i32,
        screen_h as i32,
    )
}

pub fn show(ctx: &egui::Context) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let height = STATE.with(|cell| {
        let mut state = cell.borrow_mut();
        state.ctx = Some(ctx.clone());
        rebuild(&mut state, mtm);
        state.height
    });
    let (left, top) = anchor_for(height);
    let (_, screen_h) = main_screen_size();
    let frame = NSRect {
        origin: NSPoint {
            x: left as f64,
            y: screen_h - top as f64 - height,
        },
        size: NSSize {
            width: PANEL_WIDTH,
            height,
        },
    };
    STATE.with(|cell| {
        if let Some(window) = cell.borrow().window.as_ref() {
            window.setFrame_display(frame, false);
            window.orderFrontRegardless();
        }
    });
}

pub fn hide() {
    STATE.with(|cell| {
        if let Some(window) = cell.borrow().window.as_ref() {
            window.orderOut(None);
        }
    });
}

pub fn mouse_down() -> bool {
    objc2_app_kit::NSEvent::pressedMouseButtons() != 0
}

pub fn point_in_panel(x: i32, y: i32) -> bool {
    STATE.with(|cell| {
        let state = cell.borrow();
        let Some(window) = state.window.as_ref() else {
            return false;
        };
        let frame = window.frame();
        let (_, screen_h) = main_screen_size();
        let top = screen_h - frame.origin.y - frame.size.height;
        let left = frame.origin.x;
        x as f64 >= left
            && (x as f64) < left + frame.size.width
            && y as f64 >= top
            && (y as f64) < top + frame.size.height
    })
}

// 兼容 panel.rs 共享路径里 macOS 未走到的辅助函数
#[allow(dead_code)]
pub fn anchor_position(_thread: u32) -> Option<(i32, i32)> {
    None
}

pub fn ensure_no_activate() {}

pub fn drag_start() {}

pub fn drag_move(_scale: f32) {}

pub fn drag_stop() {}
