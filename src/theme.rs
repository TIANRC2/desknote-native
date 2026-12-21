//! 深浅色主题，存储在 settings.json 的 `desknote.theme`（system / light / dark）。

use std::sync::atomic::{AtomicU8, Ordering};

use eframe::egui::{self, Context, Stroke, Theme, ThemePreference};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    System,
    Light,
    Dark,
}

static MODE: AtomicU8 = AtomicU8::new(0);

impl Mode {
    fn code(self) -> u8 {
        match self {
            Mode::System => 0,
            Mode::Light => 1,
            Mode::Dark => 2,
        }
    }

    fn from_code(value: u8) -> Self {
        match value {
            1 => Mode::Light,
            2 => Mode::Dark,
            _ => Mode::System,
        }
    }
}

pub fn mode() -> Mode {
    Mode::from_code(MODE.load(Ordering::Relaxed))
}

pub fn init(ctx: &Context) {
    let mode = parse_mode(crate::settings::theme_mode().as_deref());
    MODE.store(mode.code(), Ordering::Relaxed);
    apply(ctx, mode);
}

fn parse_mode(value: Option<&str>) -> Mode {
    match value {
        Some("light") => Mode::Light,
        Some("dark") => Mode::Dark,
        _ => Mode::System,
    }
}

pub fn set_mode(ctx: &Context, mode: Mode) {
    MODE.store(mode.code(), Ordering::Relaxed);
    apply(ctx, mode);
    ctx.request_repaint();
}

/// 每帧调用：跟随系统时，系统切换深色/浅色后同步配色。
pub fn sync(ctx: &Context) {
    let mode = mode();
    let dark = resolve_dark(ctx, mode);
    let want = if dark { Theme::Dark } else { Theme::Light };
    if crate::ui::is_dark() != dark || ctx.theme() != want {
        apply(ctx, mode);
        ctx.request_repaint();
    }
}

fn resolve_dark(ctx: &Context, mode: Mode) -> bool {
    match mode {
        Mode::Light => false,
        Mode::Dark => true,
        Mode::System => ctx
            .system_theme()
            .map(|theme| theme == Theme::Dark)
            .or_else(system_dark_registry)
            .unwrap_or(false),
    }
}

// 首帧输入尚未带上系统主题时的兜底。
#[cfg(target_os = "windows")]
fn system_dark_registry() -> Option<bool> {
    use windows::core::w;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    let mut value: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut value as *mut u32 as *mut core::ffi::c_void),
            Some(&mut size),
        )
    };
    (status.0 == 0).then_some(value == 0)
}

#[cfg(target_os = "macos")]
fn system_dark_registry() -> Option<bool> {
    use objc2_foundation::{NSUserDefaults, NSString};
    let style = NSUserDefaults::standardUserDefaults()
        .stringForKey(&NSString::from_str("AppleInterfaceStyle"))?;
    Some(style.to_string() == "Dark")
}

fn apply(ctx: &Context, mode: Mode) {
    let dark = resolve_dark(ctx, mode);
    crate::ui::set_dark(false);
    ctx.set_visuals_of(Theme::Light, make_visuals(false));
    crate::ui::set_dark(true);
    ctx.set_visuals_of(Theme::Dark, make_visuals(true));
    crate::ui::set_dark(dark);
    let preference = match mode {
        Mode::System if ctx.system_theme().is_some() => ThemePreference::System,
        _ if dark => ThemePreference::Dark,
        _ => ThemePreference::Light,
    };
    ctx.set_theme(preference);
}

fn make_visuals(dark: bool) -> egui::Visuals {
    let mut visuals = if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    visuals.panel_fill = crate::ui::canvas();
    visuals.window_fill = crate::ui::surface();
    visuals.extreme_bg_color = crate::ui::field();
    visuals.override_text_color = Some(crate::ui::ink());
    visuals.selection.bg_fill = crate::ui::alpha(crate::ui::accent(), 56);
    visuals.selection.stroke = Stroke::new(1.0, crate::ui::accent());
    visuals.widgets.noninteractive.bg_fill = crate::ui::surface();
    visuals.widgets.inactive.bg_fill = crate::ui::card();
    visuals.hyperlink_color = crate::ui::accent();
    visuals.text_cursor.stroke = Stroke::new(2.0, crate::ui::ink());
    visuals
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_theme_mode_with_system_default() {
        assert_eq!(parse_mode(Some("light")), Mode::Light);
        assert_eq!(parse_mode(Some("dark")), Mode::Dark);
        assert_eq!(parse_mode(Some("system")), Mode::System);
        assert_eq!(parse_mode(None), Mode::System);
        for mode in [Mode::System, Mode::Light, Mode::Dark] {
            assert_eq!(Mode::from_code(mode.code()), mode);
        }
    }
}
