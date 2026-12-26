//! Legacy editor and platform callbacks for deferred selection removal.
use std::sync::{LazyLock, Mutex};

pub use desknote_core::deletepaste::doc_hash;
use desknote_core::deletepaste::{CutEvent as Source, PendingDelete};
use egui_richedit::Position;

static PENDING: LazyLock<Mutex<Option<PendingDelete>>> = LazyLock::new(Default::default);
static EVENTS: LazyLock<Mutex<Vec<CutEvent>>> = LazyLock::new(Default::default);
static CTX: LazyLock<Mutex<Option<eframe::egui::Context>>> = LazyLock::new(Default::default);

#[derive(Clone)]
pub struct CutEvent {
    pub window_id: u64,
    pub ranges: Vec<(Position<usize>, Position<usize>)>,
    pub media: Vec<(usize, usize)>,
    pub doc_hash: u64,
}

pub fn set_context(ctx: eframe::egui::Context) {
    *CTX.lock().unwrap() = Some(ctx);
}

pub fn register(
    window_id: u64,
    ranges: Vec<(Position<usize>, Position<usize>)>,
    media: Vec<(usize, usize)>,
    doc_hash: u64,
) {
    if !crate::settings::delete_on_paste() {
        return;
    }
    let source = Source {
        window_id,
        ranges: crate::document::ranges(&ranges),
        media,
        doc_hash,
    };
    if let Some(pending) = PendingDelete::new(source, crate::clipboard::written_sequence()) {
        *PENDING.lock().unwrap() = Some(pending);
    }
}

pub fn consume_on_global_paste() {
    let Some(pending) = PENDING.lock().unwrap().take() else {
        return;
    };
    let Some(source) = pending.consume(crate::clipboard::current_sequence()) else {
        return;
    };
    EVENTS.lock().unwrap().push(CutEvent {
        window_id: source.window_id,
        ranges: crate::document::editor_ranges(source.ranges),
        media: source.media,
        doc_hash: source.doc_hash,
    });
    if let Some(ctx) = CTX.lock().unwrap().as_ref() {
        ctx.request_repaint();
    }
}

pub fn take_events() -> Vec<CutEvent> {
    std::mem::take(&mut *EVENTS.lock().unwrap())
}
