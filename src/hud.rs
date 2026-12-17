//! Brief status HUD in the bottom-right corner, shown over other applications.
//! Ported from the Tauri version's native status strip, using a deferred egui viewport.

use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Color32, FontFamily, FontId, Frame, Ui, ViewportBuilder, ViewportId, pos2,
};
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

const WIDTH: f32 = 280.0;
const HEIGHT: f32 = 40.0;
const VISIBLE: Duration = Duration::from_millis(2400);

struct HudState {
    text: String,
    until: Option<Instant>,
}

static STATE: LazyLock<Mutex<HudState>> = LazyLock::new(|| {
    Mutex::new(HudState {
        text: String::new(),
        until: None,
    })
});
static CTX: LazyLock<Mutex<Option<egui::Context>>> = LazyLock::new(|| Mutex::new(None));

pub fn start(ctx: &egui::Context) {
    *CTX.lock().unwrap() = Some(ctx.clone());
}

pub fn status(text: &str) {
    let mut state = STATE.lock().unwrap();
    state.text = text.to_string();
    state.until = Some(Instant::now() + VISIBLE);
    drop(state);
    if let Some(ctx) = CTX.lock().unwrap().as_ref() {
        ctx.request_repaint();
    }
}

pub fn viewport_id() -> ViewportId {
    ViewportId::from_hash_of("desknote-hud")
}

pub fn is_visible() -> bool {
    let state = STATE.lock().unwrap();
    state
        .until
        .is_some_and(|until| Instant::now() < until && !state.text.is_empty())
}

fn position() -> (f32, f32) {
    let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) } as f32;
    let screen_h = unsafe { GetSystemMetrics(SM_CYSCREEN) } as f32;
    (
        (screen_w - WIDTH - 24.0).max(0.0),
        (screen_h - HEIGHT - 56.0).max(0.0),
    )
}

fn builder(position: (f32, f32)) -> ViewportBuilder {
    ViewportBuilder::default()
        .with_title("")
        .with_inner_size([WIDTH, HEIGHT])
        .with_position(pos2(position.0, position.1))
        .with_decorations(false)
        .with_resizable(false)
        .with_always_on_top()
        .with_taskbar(false)
        .with_active(false)
        .with_has_shadow(false)
        .with_mouse_passthrough(true)
        .with_visible(true)
}

pub fn deferred(ctx: &egui::Context) {
    ctx.show_viewport_deferred(viewport_id(), builder(position()), |ui, _| deferred_ui(ui));
}

pub fn schedule(ctx: &egui::Context) {
    let remaining = STATE
        .lock()
        .unwrap()
        .until
        .and_then(|until| until.checked_duration_since(Instant::now()));
    if let Some(remaining) = remaining {
        ctx.request_repaint_after(remaining);
    }
}

fn truncate(
    painter: &egui::Painter,
    text: &str,
    width: f32,
    font: FontId,
    color: Color32,
) -> String {
    if painter.layout_no_wrap(text.to_string(), font.clone(), color).size().x <= width {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut lo = 0usize;
    let mut hi = chars.len();
    while lo < hi {
        let mid = (lo + hi + 1) / 2;
        let candidate: String = chars[..mid].iter().collect::<String>() + "…";
        if painter
            .layout_no_wrap(candidate, font.clone(), color)
            .size()
            .x
            <= width
        {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let mut out: String = chars[..lo].iter().collect();
    out.push('…');
    out
}

pub fn deferred_ui(ui: &mut Ui) {
    let text = STATE.lock().unwrap().text.clone();
    let bg = Color32::from_rgb(24, 24, 27);
    egui::CentralPanel::default()
        .frame(Frame::new().fill(bg))
        .show(ui, |ui| {
            let rect = ui.max_rect();
            let painter = ui.painter().clone();
            let text_font = FontId::new(12.0, FontFamily::Name("bold".into()));
            let pad = 12.0;
            let dot = 6.0;
            let gap = 8.0;
            let available = (rect.width() - pad * 2.0 - dot - gap).max(0.0);
            let shown = truncate(&painter, &text, available, text_font.clone(), Color32::WHITE);
            let galley = painter.layout_no_wrap(shown, text_font, Color32::WHITE);
            let total = dot + gap + galley.size().x;
            let start_x = rect.min.x + ((rect.width() - total) / 2.0).max(pad);
            painter.circle_filled(
                pos2(start_x + dot / 2.0, rect.center().y),
                dot / 2.0,
                Color32::from_rgb(52, 211, 153),
            );
            painter.galley(
                pos2(
                    start_x + dot + gap,
                    rect.center().y - galley.size().y / 2.0,
                ),
                galley,
                Color32::WHITE,
            );
        });
}
