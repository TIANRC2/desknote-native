//! AppKit native controls overlaid on the egui/winit view.
//!
//! Each `ui::*` control helper registers a spec in the active viewport; at the end of
//! that viewport's pass we reconcile real NSButton / NSSwitch / NSSegmentedControl
//! subviews over the matching egui rects. Clicks are routed back to egui by widget Id.

use std::cell::RefCell;
use std::collections::HashMap;

use eframe::egui::{self, Context, Id, Rect};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol};
use objc2::{define_class, msg_send, sel, AllocAnyThread};
use objc2_app_kit::{
    NSApplication, NSBezelStyle, NSButton, NSColor, NSControl, NSControlBorderShape,
    NSControlStateValueOff, NSControlStateValueOn, NSCellImagePosition, NSGlassEffectView,
    NSGlassEffectViewStyle, NSImage, NSScreen, NSSegmentStyle, NSSegmentSwitchTracking,
    NSSegmentedControl, NSSwitch, NSView,
};
use objc2_foundation::{MainThreadMarker, NSInteger, NSPoint, NSRect, NSSize, NSString};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::native::Control;
use crate::ui::{CircleStyle, Icon, PillStyle};

#[derive(Default)]
struct TargetIvars;

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "DesknoteNativeControlTarget"]
    #[ivars = TargetIvars]
    struct ControlTarget;

    impl ControlTarget {
        #[unsafe(method(controlClicked:))]
        fn control_clicked(&self, sender: &NSControl) {
            let tag = sender.tag();
            let payload = STATE.with(|state| {
                let state = state.borrow();
                let Some(&(_, kind)) = state.tags.get(&tag) else {
                    return 0;
                };
                if kind == KIND_SEGMENTED {
                    let seg: &NSSegmentedControl =
                        unsafe { &*(sender as *const NSControl as *const NSSegmentedControl) };
                    seg.selectedSegment().max(0) as usize
                } else {
                    0
                }
            });
            action(tag, payload);
        }
    }

    unsafe impl NSObjectProtocol for ControlTarget {}
);

const KIND_ICON: u8 = 0;
const KIND_PILL: u8 = 1;
const KIND_SWITCH: u8 = 2;
const KIND_SEGMENTED: u8 = 3;
const KIND_GLASS: u8 = 4;
const KIND_HOTKEY: u8 = 5;

struct Entry {
    id: Id,
    kind: u8,
    control: Retained<NSView>,
    tag: NSInteger,
}

struct Active {
    view: usize,
    specs: Vec<(Id, Rect, Control)>,
}

#[derive(Default)]
struct State {
    views: HashMap<usize, Vec<Entry>>,
    stack: Vec<Active>,
    tags: HashMap<NSInteger, (Id, u8)>,
    next_tag: NSInteger,
    clicks: Vec<(Id, usize)>,
    target: Option<usize>,
    last_ctx: Option<Context>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

fn kind_of(control: &Control) -> u8 {
    match control {
        Control::GlassGroup { .. } => KIND_GLASS,
        Control::Icon { .. } | Control::ToolbarIcon { .. } => KIND_ICON,
        Control::Pill { .. } => KIND_PILL,
        Control::Switch { .. } => KIND_SWITCH,
        Control::Segmented { .. } => KIND_SEGMENTED,
        Control::Hotkey { .. } => KIND_HOTKEY,
    }
}

pub fn begin(ctx: &egui::Context, frame: Option<&eframe::Frame>) {
    let from_frame = frame.and_then(|frame| {
        let handle = frame.window_handle().ok()?;
        match handle.as_raw() {
            RawWindowHandle::AppKit(native) => Some(native.ns_view.as_ptr() as usize),
            _ => None,
        }
    });
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.last_ctx = Some(ctx.clone());
        let view = from_frame.or_else(|| view_for_ctx(ctx));
        if let Some(view) = view {
            state.stack.push(Active {
                view,
                specs: Vec::new(),
            });
        }
    });
}

/// Maps a child viewport to its NSView by matching the viewport's screen rect with NSWindow frames.
fn view_for_ctx(ctx: &egui::Context) -> Option<usize> {
    let outer = ctx.input(|input| input.viewport().outer_rect)?;
    let inner = ctx.input(|input| input.viewport().inner_rect);
    let mtm = MainThreadMarker::new()?;
    let screen_h = NSScreen::mainScreen(mtm)?.frame().size.height;
    let app = NSApplication::sharedApplication(mtm);
    let mut best: Option<(f64, usize)> = None;
    for window in app.windows().iter() {
        let frame = window.frame();
        let Some(content) = window.contentView() else {
            continue;
        };
        let commit = |score: f64, best: &mut Option<(f64, usize)>| {
            if score <= 6.0 && best.is_none_or(|(old, _)| score < old) {
                *best = Some((score, Retained::as_ptr(&content) as *const NSView as usize));
            }
        };
        // 外层窗口框（含标题栏）
        let top = screen_h - frame.origin.y - frame.size.height;
        let outer_score = (frame.origin.x - outer.min.x as f64).abs()
            + (top - outer.min.y as f64).abs()
            + (frame.size.width - outer.width() as f64).abs()
            + (frame.size.height - outer.height() as f64).abs();
        commit(outer_score, &mut best);
        // 内容区（不含标题栏）与 inner_rect 比较
        if let Some(inner) = inner {
            let content_h = content.bounds().size.height;
            let content_w = content.bounds().size.width;
            let content_top = screen_h - frame.origin.y - content_h;
            let inner_score = (frame.origin.x - inner.min.x as f64).abs()
                + (content_top - inner.min.y as f64).abs()
                + (content_w - inner.width() as f64).abs()
                + (content_h - inner.height() as f64).abs();
            commit(inner_score, &mut best);
        }
    }
    best.map(|(_, view)| view)
}

pub fn register(ctx: &Context, id: Id, rect: Rect, control: Control) {
    let _ = ctx;
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        if let Some(active) = state.stack.last_mut() {
            active.specs.retain(|(existing, _, _)| *existing != id);
            active.specs.push((id, rect, control));
        }
    });
}

pub fn end() {
    let Some(active) = STATE.with(|state| state.borrow_mut().stack.pop()) else {
        return;
    };
    STATE.with(|state| sync(&mut state.borrow_mut(), &active));
}

pub fn take_click(id: Id) -> Option<usize> {
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        let index = state.clicks.iter().position(|(clicked, _)| *clicked == id)?;
        let (_, payload) = state.clicks.remove(index);
        Some(payload)
    })
}

fn target_ptr(state: &mut State) -> usize {
    if let Some(ptr) = state.target {
        return ptr;
    }
    let target = ControlTarget::alloc().set_ivars(TargetIvars);
    let target: Retained<ControlTarget> = unsafe { msg_send![super(target), init] };
    let ptr = Retained::as_ptr(&target) as usize;
    // 与进程同生命周期，不需要释放
    std::mem::forget(target);
    state.target = Some(ptr);
    ptr
}

fn action(tag: NSInteger, payload: usize) {
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        if let Some(&(id, _)) = state.tags.get(&tag) {
            state.clicks.push((id, payload));
        }
        if let Some(ctx) = state.last_ctx.as_ref() {
            ctx.request_repaint();
        }
    });
}

fn wire(control: &NSControl, tag: NSInteger, target: usize) {
    control.setTag(tag);
    unsafe {
        let any = &*(target as *const AnyObject);
        control.setTarget(Some(any));
        control.setAction(Some(sel!(controlClicked:)));
    }
}

fn symbol_name(icon: Icon) -> &'static str {
    match icon {
        Icon::NewWindow => "plus.square.on.square",
        Icon::Folder => "folder",
        Icon::Save => "square.and.arrow.down",
        Icon::Grid => "square.grid.2x2",
        Icon::Search => "magnifyingglass",
        Icon::More => "ellipsis",
        Icon::Trash => "trash",
        Icon::Close => "xmark",
        Icon::Gear => "gearshape",
        Icon::Pencil => "pencil",
        Icon::Check => "checkmark",
        Icon::Rect => "rectangle",
        Icon::Ellipse => "oval",
        Icon::Arrow => "arrow.up.right",
        Icon::File => "doc",
        Icon::Clock => "clock",
        Icon::Refresh => "arrow.clockwise",
        Icon::Note => "note.text",
        Icon::Download => "arrow.down.circle",
    }
}

fn tooltip(icon: Icon) -> &'static str {
    match icon {
        Icon::NewWindow => "新窗口",
        Icon::Folder => "打开",
        Icon::Save => "保存",
        Icon::Grid => "全部便笺",
        Icon::Search => "查找",
        Icon::More => "更多",
        Icon::Trash => "删除便笺",
        Icon::Close => "关闭",
        Icon::Gear => "设置",
        _ => "",
    }
}

fn symbol_image(icon: Icon) -> Option<Retained<NSImage>> {
    let name = NSString::from_str(symbol_name(icon));
    NSImage::imageWithSystemSymbolName_accessibilityDescription(&name, None)
}

/// 给按钮底色染上系统强调色（删除=红、主操作=蓝/accent、警示=黄）。
fn tint_button(button: &NSButton, red: bool, accent: bool, yellow: bool) {
    if red {
        // 原版 glisse 的 destructive 是 #ff383c；这里调暗并留一点透明度，和暗色玻璃底更协调
        let red = NSColor::colorWithSRGBRed_green_blue_alpha(0.68, 0.12, 0.14, 0.78);
        button.setBezelColor(Some(&red));
        let ink = NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.92);
        button.setContentTintColor(Some(&ink));
    } else if accent {
        button.setBezelColor(Some(&NSColor::controlAccentColor()));
        button.setContentTintColor(Some(&NSColor::whiteColor()));
    } else if yellow {
        button.setBezelColor(Some(&NSColor::systemYellowColor()));
        button.setContentTintColor(Some(&NSColor::blackColor()));
    } else {
        button.setBezelColor(None);
        button.setContentTintColor(None);
    }
}

fn create_view(control: &Control, mtm: MainThreadMarker, target: usize, tag: NSInteger) -> Option<Retained<NSView>> {
    match control {
        Control::Icon { icon, style, enabled } => {
            let button = NSButton::new(mtm);
            button.setBezelStyle(NSBezelStyle::Glass);
            button.setBorderShape(NSControlBorderShape::Circle);
            button.setEnabled(*enabled);
            button.setTitle(&NSString::from_str(""));
            if let Some(image) = symbol_image(*icon) {
                button.setImage(Some(&image));
            }
            button.setImagePosition(NSCellImagePosition::ImageOnly);
            let tip = tooltip(*icon);
            if !tip.is_empty() {
                button.setToolTip(Some(&NSString::from_str(tip)));
            }
            let (red, accent, yellow) = match style {
                CircleStyle::Red => (true, false, false),
                CircleStyle::Blue => (false, true, false),
                CircleStyle::Yellow => (false, false, true),
                CircleStyle::Glass => (false, false, false),
            };
            tint_button(&button, red, accent, yellow);
            wire(&button, tag, target);
            Some(unsafe { Retained::cast_unchecked(button) })
        }
        Control::ToolbarIcon { icon, enabled } => {
            if !enabled {
                return None;
            }
            let button = NSButton::new(mtm);
            button.setBordered(false);
            button.setEnabled(*enabled);
            button.setTitle(&NSString::from_str(""));
            if let Some(image) = symbol_image(*icon) {
                button.setImage(Some(&image));
            }
            button.setImagePosition(NSCellImagePosition::ImageOnly);
            wire(&button, tag, target);
            Some(unsafe { Retained::cast_unchecked(button) })
        }
        Control::Pill {
            label,
            style,
            enabled,
        } => {
            if !enabled {
                return None;
            }
            let button = NSButton::new(mtm);
            button.setTitle(&NSString::from_str(label));
            let (bezel, red, accent, yellow) = match style {
                PillStyle::Glass => (NSBezelStyle::Glass, false, false, false),
                PillStyle::Filled => (NSBezelStyle::Push, false, true, false),
                PillStyle::Destructive => (NSBezelStyle::Glass, true, false, false),
                PillStyle::BlueTint => (NSBezelStyle::Glass, false, true, false),
                PillStyle::Yellow => (NSBezelStyle::Glass, false, false, true),
            };
            button.setBezelStyle(bezel);
            button.setBorderShape(NSControlBorderShape::Capsule);
            button.setEnabled(*enabled);
            tint_button(&button, red, accent, yellow);
            wire(&button, tag, target);
            Some(unsafe { Retained::cast_unchecked(button) })
        }
        Control::GlassGroup { .. } => {
            let glass = NSGlassEffectView::new(mtm);
            glass.setStyle(NSGlassEffectViewStyle::Regular);
            glass.setCornerRadius(0.0);
            Some(unsafe { Retained::cast_unchecked(glass) })
        }
        Control::Hotkey { label } => {
            let button = NSButton::new(mtm);
            button.setBezelStyle(NSBezelStyle::Glass);
            button.setBorderShape(NSControlBorderShape::Capsule);
            button.setTitle(&NSString::from_str(label));
            wire(&button, tag, target);
            Some(unsafe { Retained::cast_unchecked(button) })
        }
        Control::Switch { on } => {
            let switch = NSSwitch::new(mtm);
            switch.setState(if *on { NSControlStateValueOn } else { NSControlStateValueOff });
            wire(&switch, tag, target);
            Some(unsafe { Retained::cast_unchecked(switch) })
        }
        Control::Segmented { labels, selected } => {
            let seg = NSSegmentedControl::new(mtm);
            seg.setSegmentCount(labels.len() as NSInteger);
            for (index, label) in labels.iter().enumerate() {
                seg.setLabel_forSegment(&NSString::from_str(label), index as NSInteger);
            }
            seg.setBorderShape(NSControlBorderShape::Capsule);
            seg.setTrackingMode(NSSegmentSwitchTracking::SelectOne);
            seg.setSegmentStyle(NSSegmentStyle::Rounded);
            seg.setSelectedSegment(*selected as NSInteger);
            wire(&seg, tag, target);
            Some(unsafe { Retained::cast_unchecked(seg) })
        }
    }
}

fn update_view(view: &NSView, control: &Control) {
    let ptr = view as *const NSView as *const NSControl;
    unsafe {
        match control {
            Control::Pill { label, enabled, .. } => {
                let button: &NSButton = &*(ptr as *const NSButton);
                button.setTitle(&NSString::from_str(label));
                button.setEnabled(*enabled);
            }
            Control::Icon {
                icon,
                style,
                enabled,
            } => {
                let button: &NSButton = &*(ptr as *const NSButton);
                if let Some(image) = symbol_image(*icon) {
                    button.setImage(Some(&image));
                }
                button.setEnabled(*enabled);
                let (red, accent, yellow) = match style {
                    CircleStyle::Red => (true, false, false),
                    CircleStyle::Blue => (false, true, false),
                    CircleStyle::Yellow => (false, false, true),
                    CircleStyle::Glass => (false, false, false),
                };
                tint_button(button, red, accent, yellow);
            }
            Control::ToolbarIcon { enabled, .. } => {
                let button: &NSButton = &*(ptr as *const NSButton);
                button.setEnabled(*enabled);
            }
            Control::Switch { on } => {
                let switch: &NSSwitch = &*(ptr as *const NSSwitch);
                switch.setState(if *on { NSControlStateValueOn } else { NSControlStateValueOff });
            }
            Control::Segmented { selected, .. } => {
                let seg: &NSSegmentedControl = &*(ptr as *const NSSegmentedControl);
                seg.setSelectedSegment(*selected as NSInteger);
            }
            Control::Hotkey { label } => {
                let button: &NSButton = &*(ptr as *const NSButton);
                button.setTitle(&NSString::from_str(label));
            }
            Control::GlassGroup { corner } => {
                let glass: &NSGlassEffectView = &*(view as *const NSView as *const NSGlassEffectView);
                glass.setCornerRadius(corner.max(0.0) as f64);
            }
        }
    }
}

fn sync(state: &mut State, active: &Active) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let view: &NSView = unsafe { &*(active.view as *const NSView) };
    let height = view.bounds().size.height;
    // winit 的 WinitView 是 flipped 视图（原点左上、y 向下）；非 flipped 视图才需要翻转。
    let flipped = view.isFlipped();
    let frame_for = |rect: Rect| NSRect {
        origin: NSPoint {
            x: rect.min.x as f64,
            y: if flipped {
                rect.min.y as f64
            } else {
                height - rect.max.y as f64
            },
        },
        size: NSSize {
            width: rect.width() as f64,
            height: rect.height() as f64,
        },
    };
    let target = target_ptr(state);
    let entries = state.views.entry(active.view).or_default();
    // 移除本帧不再存在的控件
    let mut kept = Vec::with_capacity(entries.len());
    for entry in entries.drain(..) {
        let matches = active
            .specs
            .iter()
            .find(|(id, _, control)| *id == entry.id && kind_of(control) == entry.kind);
        if let Some((_, rect, control)) = matches {
            entry.control.setFrame(frame_for(*rect));
            update_view(&entry.control, control);
            kept.push(entry);
        } else {
            state.tags.remove(&entry.tag);
            entry.control.removeFromSuperview();
        }
    }
    *entries = kept;
    // 新增控件
    for (id, rect, control) in &active.specs {
        let kind = kind_of(control);
        if entries.iter().any(|entry| entry.id == *id && entry.kind == kind) {
            continue;
        }
        let tag = state.next_tag;
        state.next_tag += 1;
        let Some(view_control) = create_view(control, mtm, target, tag) else {
            continue;
        };
        view_control.setFrame(frame_for(*rect));
        update_view(&view_control, control);
        view.addSubview(&view_control);
        state.tags.insert(tag, (*id, kind));
        entries.push(Entry {
            id: *id,
            kind,
            control: view_control,
            tag,
        });
    }
}
