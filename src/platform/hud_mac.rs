use objc2_app_kit::NSScreen;
use objc2_foundation::MainThreadMarker;

/// Main display size in points; falls back to a common laptop size off the main thread.
pub fn screen_size() -> (f32, f32) {
    MainThreadMarker::new()
        .and_then(NSScreen::mainScreen)
        .map(|screen| {
            let frame = screen.frame();
            (frame.size.width as f32, frame.size.height as f32)
        })
        .unwrap_or((1440.0, 900.0))
}
