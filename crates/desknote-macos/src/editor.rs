//! AppKit indexes UTF-16 units. DeskNote addresses Unicode scalars and media
//! within paragraphs. Both a paragraph separator and an attachment occupy one unit.
use desknote_core::document::{
    Cell, Marks, Media, NoteDoc, Paragraph, Position, Selection, merge_ranges,
};
use std::collections::BTreeSet;
use std::ops::Range;

fn units(cell: &Cell) -> usize {
    match cell {
        Cell::Text(ch, ..) => ch.len_utf16(),
        Cell::Media(..) => 1,
    }
}

pub fn position(doc: &NoteDoc, mut location: usize) -> Option<Position> {
    for paragraph in 0..doc.paragraph_count() {
        let cells = doc.paragraph_cells(paragraph)?;
        for (offset, cell) in cells.iter().enumerate() {
            if location == 0 {
                return Some(Position::new(paragraph, offset));
            }
            location = location.checked_sub(units(cell))?;
        }
        if location == 0 {
            return Some(Position::new(paragraph, cells.len()));
        }
        location -= 1;
    }
    None
}

pub fn location(doc: &NoteDoc, at: &Position) -> Option<usize> {
    let prefix = doc.paragraph_cells(at.paragraph)?.get(..at.offset)?;
    let mut length = at.paragraph + prefix.iter().map(units).sum::<usize>();
    for n in 0..at.paragraph {
        length += doc.paragraph_cells(n)?.iter().map(units).sum::<usize>();
    }
    Some(length)
}

fn selected(doc: &NoteDoc, span: Range<usize>) -> Option<Selection> {
    if span.start > span.end {
        return None;
    }
    Some(Selection {
        anchor: position(doc, span.start)?,
        focus: position(doc, span.end)?,
    })
}

/// The storage delegate sees the post-edit range. Repeated changes to marked text
/// refer to successive states of NSTextStorage, all before the next Rust commit.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub before: Range<usize>,
    pub after: Range<usize>,
}

impl Change {
    pub fn extend(previous: Option<Self>, after: Range<usize>, delta: isize) -> Option<Self> {
        let old_end = after.end.checked_add_signed(delta.checked_neg()?)?;
        if old_end < after.start || after.end < after.start {
            return None;
        }
        let Some(prior) = previous else {
            return Some(Self {
                before: after.start..old_end,
                after,
            });
        };
        let start = prior.before.start.min(after.start);
        let end = prior
            .before
            .end
            .checked_add(old_end.saturating_sub(prior.after.end))?;
        let new_end = after
            .end
            .checked_add(prior.after.end.saturating_sub(old_end))?;
        Some(Self {
            before: start..end,
            after: start..new_end,
        })
    }
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Clone, Copy)]
pub struct Ticket {
    window: u64,
    document: u64,
    serial: u64,
}

impl Ticket {
    fn token(self) -> String {
        format!("pending/{}/{}/{}", self.window, self.document, self.serial)
    }
}

pub struct Editor {
    doc: NoteDoc,
    next: Ticket,
    pending: BTreeSet<Ticket>,
}

impl Editor {
    pub fn new(doc: NoteDoc, window: u64, document: u64) -> Self {
        Self {
            doc,
            next: Ticket {
                window,
                document,
                serial: 0,
            },
            pending: BTreeSet::new(),
        }
    }

    pub fn document(&self) -> &NoteDoc {
        &self.doc
    }
    pub fn busy(&self) -> bool {
        !self.pending.is_empty()
    }

    /// The platform calls this only after hasMarkedText becomes false. Unlike an
    /// HTML round trip, an ordinary keystroke only replaces the committed span.
    pub fn commit(&mut self, span: Range<usize>, text: &str) -> Option<usize> {
        if text.contains('\u{fffc}') {
            return None;
        } // only managed attachments have identities
        let selection = selected(&self.doc, span.clone())?;
        let first = &selection.anchor;
        let cells = self.doc.paragraph_cells(first.paragraph)?;
        let marks = match first.offset.checked_sub(1).and_then(|i| cells.get(i)) {
            Some(Cell::Text(_, m, _)) => *m,
            _ => match cells.get(first.offset) {
                Some(Cell::Text(_, m, _)) => *m,
                _ => Marks::default(),
            },
        };
        if span.is_empty() && text.is_empty() {
            return Some(span.start);
        }
        let paragraphs: Vec<_> = text
            .split(['\n', '\u{2029}'])
            .map(|line| Paragraph {
                cells: line
                    .chars()
                    .map(|c| Cell::Text(if c == '\u{2028}' { '\n' } else { c }, marks, None))
                    .collect(),
            })
            .collect();
        let caret = self.doc.insert_paragraphs(&selection, &paragraphs)?;
        self.cancel_missing();
        location(&self.doc, &caret)
    }

    fn ranges(&self, spans: &[Range<usize>]) -> Option<Vec<(Position, Position)>> {
        let converted = spans
            .iter()
            .map(|r| {
                let s = selected(&self.doc, r.clone())?;
                Some((s.anchor, s.focus))
            })
            .collect::<Option<Vec<_>>>()?;
        Some(merge_ranges(converted))
    }

    pub fn copy(&self, spans: &[Range<usize>]) -> Option<(String, String)> {
        let content = self
            .doc
            .multi_content(&self.ranges(spans)?, &BTreeSet::new())?;
        (!content.0.contains("data-file=\"pending/")).then_some(content)
    }

    pub fn delete(&mut self, spans: &[Range<usize>]) -> Option<usize> {
        let ranges = self.ranges(spans)?;
        let caret = self.doc.delete_multi(&ranges, &BTreeSet::new())?;
        self.cancel_missing();
        location(&self.doc, &caret)
    }

    /// Only paste HTML that was copied by this session, never untrusted offsets or paths.
    pub fn paste_own(&mut self, at: Range<usize>, html: &str) -> Option<usize> {
        let selection = selected(&self.doc, at)?;
        let caret = self.doc.insert_html(&selection, html)?;
        self.cancel_missing();
        location(&self.doc, &caret)
    }

    /// After undo the old caret may now lie inside a UTF-16 surrogate pair.
    pub fn safe_caret(&self, requested: usize) -> usize {
        let end = location(&self.doc, &self.doc.end_position()).unwrap_or_default();
        let at = requested.min(end);
        if position(&self.doc, at).is_some() {
            at
        } else {
            at.saturating_sub(1)
        }
    }

    pub fn pending_location(&self, ticket: Ticket) -> Option<usize> {
        if !self.pending.contains(&ticket) {
            return None;
        }
        let token = ticket.token();
        for p in 0..self.doc.paragraph_count() {
            let cells = self.doc.paragraph_cells(p)?;
            if let Some(i) = cells.iter().position(
                |cell| matches!(cell, Cell::Media(Media::File {file,..},_) if file == &token),
            ) {
                return location(&self.doc, &Position::new(p, i));
            }
        }
        None
    }

    pub fn begin(&mut self, span: Range<usize>, name: String) -> Option<(Ticket, usize)> {
        let selection = selected(&self.doc, span)?;
        self.next.serial = self.next.serial.checked_add(1)?;
        let ticket = self.next;
        let caret = self.doc.insert_media(
            &selection,
            Media::File {
                file: ticket.token(),
                name,
                mime: String::new(),
                size: 0,
            },
        )?;
        self.cancel_missing();
        self.pending.insert(ticket);
        Some((ticket, location(&self.doc, &caret)?))
    }

    pub fn complete(&mut self, ticket: Ticket, result: Option<Media>) -> bool {
        self.pending.remove(&ticket) && self.doc.complete_media_token(&ticket.token(), result)
    }

    fn cancel_missing(&mut self) {
        self.pending.retain(|ticket| {
            let token = ticket.token();
            if self.doc.has_media_token(&token) {
                return true;
            }
            self.doc.complete_media_token(&token, None);
            false
        });
    }

    pub fn history(&mut self, redo: bool) -> bool {
        let changed = if redo {
            self.doc.redo()
        } else {
            self.doc.undo()
        };
        if changed {
            self.cancel_missing();
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pdf() -> Media {
        Media::File {
            file: "0123456789abcdef".into(),
            name: "报告.pdf".into(),
            mime: "application/pdf".into(),
            size: 111,
        }
    }

    #[test]
    fn all_utf16_boundaries_round_trip_except_inside_surrogates() {
        let doc = NoteDoc::from_html(
            "<p>中😀e\u{301}<br><img src=\"0123456789abcdef\"></p><p></p><p>👩‍💻</p>",
        );
        let mut valid = Vec::new();
        for p in 0..doc.paragraph_count() {
            for i in 0..=doc.paragraph_cells(p).unwrap().len() {
                let at = Position::new(p, i);
                let n = location(&doc, &at).unwrap();
                assert_eq!(position(&doc, n), Some(at));
                valid.push(n);
            }
        }
        assert_eq!(valid, [0, 1, 3, 4, 5, 6, 7, 8, 9, 11, 12, 14]);
        for invalid in [2, 10, 13, 15, usize::MAX] {
            assert_eq!(position(&doc, invalid), None);
        }
        assert_eq!(location(&doc, &Position::new(1, 1)), None);
    }

    #[test]
    fn marked_text_commits_once_before_import_is_applied() {
        let doc = NoteDoc::from_html("<p><strong>A</strong><img src=\"0123456789abcdef\">B</p>");
        let mut editor = Editor::new(doc, 1, 2);
        let (ticket, _) = editor.begin(3..3, "报告.pdf".into()).unwrap();
        let mut edit = None;
        for (range, delta) in [(1..2, 1), (1..4, 2), (1..8, 4), (1..3, -5)] {
            edit = Change::extend(edit, range, delta);
        }
        let change = edit.unwrap();
        assert_eq!(
            change,
            Change {
                before: 1..1,
                after: 1..3
            }
        );
        assert_eq!(editor.commit(change.before, "北京"), Some(3));
        assert!(editor.complete(ticket, Some(pdf())));
        let html = editor.document().to_html();
        assert!(html.starts_with("<p><strong>A北京</strong><img"));
        assert_eq!(html.matches("北京").count(), 1);
        assert!(html.contains("报告.pdf"));
        assert!(editor.history(false));
        assert!(editor.document().to_html().contains("报告.pdf"));
        assert!(!editor.document().to_html().contains("pending/"));
        assert_eq!(editor.document().full_text(), "AB");
        assert!(editor.history(true));
        assert_eq!(editor.document().to_html(), html);
        assert_eq!(NoteDoc::from_html(&html).to_html(), html);
    }

    #[test]
    fn cancelled_import_never_reappears_on_redo_or_another_window() {
        let mut e = Editor::new(NoteDoc::empty(), 1, 2);
        let (ticket, _) = e.begin(0..0, "a".into()).unwrap();
        assert!(e.copy(&[0..1]).is_none());
        assert!(e.history(false));
        assert!(!e.busy());
        assert!(!e.complete(ticket, Some(pdf())));
        e.history(true);
        assert_eq!(e.doc.to_html(), "<p></p>");
        for (window, doc) in [(2, 2), (1, 3)] {
            let mut other = Editor::new(NoteDoc::empty(), window, doc);
            other.begin(0..0, "other".into()).unwrap();
            assert!(!other.complete(ticket, Some(pdf())));
            assert!(other.busy());
        }
    }

    #[test]
    fn failures_and_out_of_order_results_do_not_shift_another_card() {
        let mut e = Editor::new(NoteDoc::from_html("<p>甲乙</p>"), 3, 4);
        let (a, _) = e.begin(0..0, "a".into()).unwrap();
        let (b, _) = e.begin(2..2, "b".into()).unwrap();
        assert!(e.complete(b, Some(pdf())));
        assert!(!e.complete(b, None));
        assert!(e.complete(a, None));
        assert!(!e.busy());
        assert!(e.doc.to_html().starts_with("<p>甲<span"));
        assert!(e.doc.to_html().ends_with("</span>乙</p>"));
        while e.history(false) {
            assert!(!e.doc.to_html().contains("pending/"));
        }
        while e.history(true) {
            assert!(!e.doc.to_html().contains("pending/"));
        }
    }

    #[test]
    fn disjoint_edits_are_validated_merged_and_undone_once() {
        let html = "<p>中😀<img src=\"attachment://0123456789abcdef\">文字</p><p>二三</p>";
        let mut e = Editor::new(NoteDoc::from_html(html), 1, 1);
        assert!(e.delete(&[0..1, 1..2]).is_none());
        assert_eq!(e.doc.to_html(), html);
        let selections = [5..8, 1..4, 3..4];
        let (copied, plain) = e.copy(&selections).unwrap();
        assert_eq!(copied.matches("<img").count(), 1);
        assert_eq!(plain, "😀\n字\n二");
        assert_eq!(e.delete(&selections), Some(1));
        assert_eq!(e.doc.to_html(), "<p>中文三</p>");
        assert!(e.history(false));
        assert_eq!(e.doc.to_html(), html);
        assert!(!e.history(false));
    }

    #[test]
    fn newlines_are_distinct_and_replacements_are_atomic() {
        let mut e = Editor::new(NoteDoc::from_html("<p>A</p><p>B</p>"), 1, 1);
        assert_eq!(e.commit(1..2, "甲\u{2028}乙\n\n😀"), Some(8));
        assert_eq!(e.doc.to_html(), "<p>A甲<br>乙</p><p></p><p>😀B</p>");
        assert!(e.history(false));
        assert_eq!(e.doc.to_html(), "<p>A</p><p>B</p>");
        assert!(!e.history(false));
    }

    #[test]
    fn own_clipboard_keeps_media_marks_and_undo() {
        let html = r#"<p><strong>图</strong><img src="attachment://0123456789abcdef">😀</p>"#;
        let mut e = Editor::new(NoteDoc::from_html(html), 1, 1);
        let (copy, _) = e.copy(&[0..2]).unwrap();
        assert_eq!(e.paste_own(4..4, &copy), Some(6));
        assert_eq!(e.doc.image_positions(), vec![(0, 1), (0, 4)]);
        assert_eq!(e.doc.to_html().matches("<strong>").count(), 2);
        assert!(e.history(false));
        assert_eq!(e.doc.to_html(), html);
        let (task, _) = e.begin(2..2, "abc".into()).unwrap();
        assert_eq!(e.pending_location(task), Some(2));
        assert!(e.complete(task, None));
        assert_eq!(e.safe_caret(3), 2);
        assert_eq!(e.safe_caret(usize::MAX), 4);
    }
}
