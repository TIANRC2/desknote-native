//! Deferred removal of a selection copied by the user, independent of auto-add.
use crate::document::{NoteDoc, Position};
use crate::history::own_sequence;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

/// In-process content check only. Two distinct notes can have identical HTML.
pub fn doc_hash(html: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    html.hash(&mut hasher);
    hasher.finish()
}

pub struct CutEvent {
    pub window_id: u64,
    pub ranges: Vec<(Position, Position)>,
    pub media: Vec<(usize, usize)>,
    pub doc_hash: u64,
}

pub struct PendingDelete {
    source: CutEvent,
    sequence: u32,
}

impl PendingDelete {
    /// Register only after a complete copy with deletion enabled.
    pub fn new(source: CutEvent, written_sequence: u32) -> Option<Self> {
        if written_sequence == 0 || (source.ranges.is_empty() && source.media.is_empty()) {
            return None;
        }
        Some(Self {
            source,
            sequence: written_sequence,
        })
    }

    /// A real external paste consumes the pending request even on mismatch.
    pub fn consume(self, current_sequence: u32) -> Option<CutEvent> {
        own_sequence(current_sequence, self.sequence).then_some(self.source)
    }
}

impl CutEvent {
    /// Recheck after delivery to the UI thread. Invalidate requests when the
    /// window loads a different document, even if its contents are identical.
    pub fn apply(self, window_id: u64, doc: &mut NoteDoc) -> Option<Position> {
        if window_id != self.window_id || doc_hash(&doc.to_html()) != self.doc_hash {
            return None;
        }
        doc.delete_multi(&self.ranges, &self.media.into_iter().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn copied(doc: &NoteDoc) -> CutEvent {
        CutEvent {
            window_id: 7,
            ranges: vec![(Position::new(0, 1), Position::new(0, 3))],
            media: vec![(0, 4)],
            doc_hash: doc_hash(&doc.to_html()),
        }
    }

    #[test]
    fn doc_hash_changes_with_content() {
        assert_eq!(doc_hash("<p>a</p>"), doc_hash("<p>a</p>"));
        assert_ne!(doc_hash("<p>a</p>"), doc_hash("<p>b</p>"));
    }

    #[test]
    fn rejects_empty_selection_and_missing_or_replaced_clipboard() {
        let doc = NoteDoc::from_html("<p>abcd</p>");
        let empty = CutEvent {
            ranges: vec![],
            media: vec![],
            ..copied(&doc)
        };
        assert!(PendingDelete::new(empty, 11).is_none());
        assert!(PendingDelete::new(copied(&doc), 0).is_none());
        for current in [0, 12] {
            let pending = PendingDelete::new(copied(&doc), 11).unwrap();
            assert!(pending.consume(current).is_none());
        }
    }

    #[test]
    fn rechecks_window_and_content_after_paste() {
        let mut doc = NoteDoc::from_html("<p>abcd</p>");
        let event = || {
            PendingDelete::new(copied(&doc), 11)
                .unwrap()
                .consume(11)
                .unwrap()
        };
        let other_window = event();
        let edited = event();
        assert!(other_window.apply(8, &mut doc).is_none());
        assert_eq!(doc.to_html(), "<p>abcd</p>");
        let mut changed = NoteDoc::from_html("<p>abXd</p>");
        assert!(edited.apply(7, &mut changed).is_none());
        assert_eq!(changed.to_html(), "<p>abXd</p>");
    }

    #[test]
    fn copied_text_and_media_are_removed_in_one_undo_step() {
        let mut doc =
            NoteDoc::from_html(r#"<p>甲😀乙丙<img src="attachment://0123456789abcdef"></p>"#);
        let original = doc.to_html();
        for media_only in [false, true] {
            let mut source = copied(&doc);
            if media_only {
                source.ranges.clear();
            }
            let event = PendingDelete::new(source, 11).unwrap().consume(11).unwrap();
            assert_eq!(
                event.apply(7, &mut doc),
                Some(Position::new(0, if media_only { 4 } else { 1 }))
            );
            assert_eq!(
                doc.to_html(),
                if media_only {
                    "<p>甲😀乙丙</p>"
                } else {
                    "<p>甲丙</p>"
                }
            );
            assert!(doc.undo());
            assert_eq!(doc.to_html(), original);
        }
    }
}
