//! Delete original note content after the copied payload is pasted elsewhere.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::{LazyLock, Mutex};

use egui_richedit::Position;
use windows::Win32::System::DataExchange::GetClipboardSequenceNumber;

static PENDING: LazyLock<Mutex<Option<Pending>>> = LazyLock::new(Default::default);
static EVENTS: LazyLock<Mutex<Vec<CutEvent>>> = LazyLock::new(Default::default);
static CTX: LazyLock<Mutex<Option<eframe::egui::Context>>> = LazyLock::new(Default::default);

#[derive(Clone)]
pub struct CutEvent {
    pub window_id: u64,
    pub ranges: Vec<(Position<usize>, Position<usize>)>,
    pub media: Vec<(usize, usize)>,
    pub doc_hash: u64,
}

struct Pending {
    window_id: u64,
    ranges: Vec<(Position<usize>, Position<usize>)>,
    media: Vec<(usize, usize)>,
    doc_hash: u64,
    sequence: u32,
}

pub fn set_context(ctx: eframe::egui::Context) {
    *CTX.lock().unwrap() = Some(ctx);
}

pub fn doc_hash(html: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    html.hash(&mut hasher);
    hasher.finish()
}

pub fn register(
    window_id: u64,
    ranges: Vec<(Position<usize>, Position<usize>)>,
    media: Vec<(usize, usize)>,
    doc_hash: u64,
) {
    if ranges.is_empty() && media.is_empty() {
        return;
    }
    if !crate::settings::delete_on_paste() {
        return;
    }
    let sequence = crate::clipboard::written_sequence();
    if sequence == 0 {
        return;
    }
    *PENDING.lock().unwrap() = Some(Pending {
        window_id,
        ranges,
        media,
        doc_hash,
        sequence,
    });
}

pub fn consume_on_global_paste() {
    let Some(pending) = PENDING.lock().unwrap().take() else {
        return;
    };
    let sequence = unsafe { GetClipboardSequenceNumber() };
    if sequence == 0 || sequence != pending.sequence {
        return;
    }
    EVENTS.lock().unwrap().push(CutEvent {
        window_id: pending.window_id,
        ranges: pending.ranges,
        media: pending.media,
        doc_hash: pending.doc_hash,
    });
    if let Some(ctx) = CTX.lock().unwrap().as_ref() {
        ctx.request_repaint();
    }
}

pub fn take_events() -> Vec<CutEvent> {
    std::mem::take(&mut *EVENTS.lock().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doc_hash_changes_with_content() {
        assert_eq!(doc_hash("<p>a</p>"), doc_hash("<p>a</p>"));
        assert_ne!(doc_hash("<p>a</p>"), doc_hash("<p>b</p>"));
    }
}
