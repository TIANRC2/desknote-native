//! Native AppKit controls overlaid on top of the egui view (macOS only).
//!
//! egui 自绘的按钮无法变成系统控件：`ui::circle_button` / `pill_button` / `switch` /
//! `segmented` 等辅助函数在 macOS 上改为在对应位置放一个真正的 NSButton / NSSwitch /
//! NSSegmentedControl，点击后由 AppKit 回调把点击事件交还给 egui 控件。

use eframe::egui::{self, Id, Rect};

use crate::ui::{CircleStyle, Icon, PillStyle};

/// Whether native controls are available on this platform.
pub const ENABLED: bool = cfg!(target_os = "macos");

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub enum Control {
    /// Glisse 的 Toolbar 分组玻璃胶囊 / Glass 背景 → NSGlassEffectView。
    GlassGroup {
        corner: f32,
    },
    Icon {
        icon: Icon,
        style: CircleStyle,
        enabled: bool,
    },
    ToolbarIcon {
        icon: Icon,
        enabled: bool,
    },
    Pill {
        label: String,
        style: PillStyle,
        enabled: bool,
    },
    Switch {
        on: bool,
    },
    Segmented {
        labels: Vec<String>,
        selected: usize,
    },
    /// 设置页的快捷键录制按钮（显示组合键或「按下快捷键…」）。
    Hotkey {
        label: String,
    },
}

#[cfg(target_os = "macos")]
#[path = "platform/native_mac.rs"]
mod imp;

#[cfg(target_os = "macos")]
pub fn begin(ctx: &egui::Context, frame: Option<&eframe::Frame>) {
    imp::begin(ctx, frame);
}

#[cfg(not(target_os = "macos"))]
pub fn begin(_ctx: &egui::Context, _frame: Option<&eframe::Frame>) {}

#[cfg(target_os = "macos")]
pub fn end() {
    imp::end();
}

#[cfg(not(target_os = "macos"))]
pub fn end() {}

#[cfg(target_os = "macos")]
pub fn register(ctx: &egui::Context, id: Id, rect: Rect, control: Control) {
    imp::register(ctx, id, rect, control);
}

#[cfg(not(target_os = "macos"))]
pub fn register(_ctx: &egui::Context, _id: Id, _rect: Rect, _control: Control) {}

/// Consumes a pending native click for `id`; returns the payload (segment index for segmented controls).
#[cfg(target_os = "macos")]
pub fn take_click(id: Id) -> Option<usize> {
    imp::take_click(id)
}

#[cfg(not(target_os = "macos"))]
pub fn take_click(_id: Id) -> Option<usize> {
    None
}

/// Marks an egui response as clicked by a native control.
pub fn force_clicked(mut response: egui::Response) -> egui::Response {
    response.flags |= egui::response::Flags::FAKE_PRIMARY_CLICKED;
    response
}
