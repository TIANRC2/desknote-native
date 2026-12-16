mod app;
mod attachments;
mod autoadd;
mod clipboard;
mod document;
mod history;
mod hotkeys;
mod overview;
mod panel;
mod settings;
mod tray;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([1040.0, 860.0])
            .with_min_inner_size([640.0, 480.0])
            .with_title("Desknote"),
        centered: true,
        ..Default::default()
    };
    eframe::run_native(
        "Desknote",
        options,
        Box::new(|cc| Ok(Box::new(app::NativeApp::new(cc)))),
    )
}
