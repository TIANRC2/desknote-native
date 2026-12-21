#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]

mod annotate;
mod app;
mod attachments;
mod autoadd;
mod clipboard;
mod deletepaste;
mod document;
mod hud;
mod native;
mod instance;
mod history;
mod hotkeys;
mod overview;
mod panel;
mod settings;
mod shortcuts;
mod theme;
mod tray;
mod ui;
#[cfg(target_os = "windows")]
mod update;
#[cfg(target_os = "macos")]
#[path = "platform/update_mac.rs"]
mod update;

fn main() -> eframe::Result {
    if matches!(instance::start(), instance::StartResult::Secondary) {
        return Ok(());
    }
    let autostart = std::env::args().any(|arg| arg == "--autostart");
    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_inner_size([1040.0, 860.0])
        .with_min_inner_size([640.0, 480.0])
        .with_title("Desknote Native")
        .with_visible(false);
    if let Some(icon) = app::window_icon() {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        centered: true,
        ..Default::default()
    };
    eframe::run_native(
        "Desknote Native",
        options,
        Box::new(move |cc| Ok(Box::new(app::NativeApp::new(cc, autostart)))),
    )
}
