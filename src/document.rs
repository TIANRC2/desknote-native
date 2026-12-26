//! Adapter between the legacy rich editor and the shared, UI-independent document.
use std::collections::BTreeSet;
use std::ops::{Deref, DerefMut};

pub use core::{Cell, FindMatch, Marks, Media, Paragraph, parse_html, segments_from_html};
use desknote_core::document as core;
use egui_richedit::{Edit, Fragment, Mark, Model, Position, Selection};

type Point = Position<usize>;
type Range = (Point, Point);
type CoreRange = (core::Position, core::Position);

fn pos(p: &Point) -> core::Position {
    core::Position::new(p.paragraph, p.offset)
}

fn point(p: core::Position) -> Point {
    Point::new(p.paragraph, p.offset)
}

fn selection(s: &Selection<usize>) -> core::Selection {
    core::Selection {
        anchor: pos(&s.anchor),
        focus: pos(&s.focus),
    }
}

pub(crate) fn ranges(items: &[Range]) -> Vec<CoreRange> {
    items.iter().map(|(a, b)| (pos(a), pos(b))).collect()
}

pub(crate) fn editor_ranges(items: Vec<CoreRange>) -> Vec<Range> {
    items
        .into_iter()
        .map(|(a, b)| (point(a), point(b)))
        .collect()
}

pub fn core_mark(mark: Mark) -> core::Mark {
    match mark {
        Mark::Bold => core::Mark::Bold,
        Mark::Italic => core::Mark::Italic,
        Mark::Underline => core::Mark::Underline,
        Mark::Strike => core::Mark::Strike,
    }
}

pub fn canonical_range(from: &Point, to: &Point) -> Option<Range> {
    core::canonical_range(&pos(from), &pos(to)).map(|(a, b)| (point(a), point(b)))
}

pub fn range_contains(from: &Point, to: &Point, p: &Point) -> bool {
    core::range_contains(&pos(from), &pos(to), &pos(p))
}

pub fn merge_ranges(items: Vec<Range>) -> Vec<Range> {
    editor_ranges(core::merge_ranges(ranges(&items)))
}

pub fn exclude_range(items: &[Range], cut: &Range) -> Vec<Range> {
    editor_ranges(core::exclude_range(
        &ranges(items),
        &(pos(&cut.0), pos(&cut.1)),
    ))
}

pub struct NoteDoc(core::NoteDoc);

impl Deref for NoteDoc {
    type Target = core::NoteDoc;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl DerefMut for NoteDoc {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl NoteDoc {
    pub fn from_html(html: &str) -> Self {
        Self(core::NoteDoc::from_html(html))
    }
    pub fn empty() -> Self {
        Self(core::NoteDoc::empty())
    }
    pub fn end_position(&self) -> Point {
        point(self.0.end_position())
    }
    pub fn caret_at_start(&self) -> Selection<usize> {
        Selection::caret(Point::new(0, 0))
    }
    pub fn clamp(&self, p: &Point) -> Point {
        point(self.0.clamp(&pos(p)))
    }
    pub fn ranges_with_selection(
        &self,
        s: Option<&Selection<usize>>,
        extras: &[Range],
    ) -> Vec<Range> {
        editor_ranges(
            self.0
                .ranges_with_selection(s.map(selection).as_ref(), &ranges(extras)),
        )
    }
    pub fn multi_selection_info(
        &self,
        s: Option<&Selection<usize>>,
        extras: &[Range],
        media: &BTreeSet<(usize, usize)>,
    ) -> (usize, usize, usize) {
        self.0
            .multi_selection_info(s.map(selection).as_ref(), &ranges(extras), media)
    }
    pub fn range_has_text(&self, a: &Point, b: &Point) -> bool {
        self.0.range_has_text(&pos(a), &pos(b))
    }
    pub fn multi_content(
        &self,
        items: &[Range],
        media: &BTreeSet<(usize, usize)>,
    ) -> Option<(String, String)> {
        self.0.multi_content(&ranges(items), media)
    }
    pub fn delete_multi(
        &mut self,
        items: &[Range],
        media: &BTreeSet<(usize, usize)>,
    ) -> Option<Point> {
        self.0.delete_multi(&ranges(items), media).map(point)
    }
    pub fn remove_range(&mut self, a: &Point, b: &Point) -> bool {
        self.0.remove_range(&pos(a), &pos(b))
    }
    pub fn insert_html(&mut self, s: &Selection<usize>, html: &str) -> Option<Point> {
        self.0.insert_html(&selection(s), html).map(point)
    }
    pub fn insert_media(&mut self, s: &Selection<usize>, media: Media) -> Option<Point> {
        self.0.insert_media(&selection(s), media).map(point)
    }
}

impl Model for NoteDoc {
    type Paragraph = usize;

    fn text(&self, p: &usize) -> Option<String> {
        self.0.text(p)
    }
    fn next(&self, p: &usize) -> Option<usize> {
        p.checked_add(1).filter(|n| *n < self.paragraph_count())
    }
    fn previous(&self, p: &usize) -> Option<usize> {
        p.checked_sub(1)
    }
    fn first(&self) -> Option<usize> {
        (self.paragraph_count() > 0).then_some(0)
    }
    fn last(&self) -> Option<usize> {
        self.paragraph_count().checked_sub(1)
    }
    fn marked(&self, a: &Point, b: &Point, mark: Mark) -> Option<bool> {
        self.0.marked(&pos(a), &pos(b), core_mark(mark))
    }
    fn fragment(&self, a: &Point, b: &Point) -> Option<Fragment> {
        self.0.fragment(&pos(a), &pos(b)).map(Fragment::new)
    }
    fn html(&self, fragment: &Fragment) -> Option<String> {
        Some(core::serialize_html(fragment.get::<Vec<Paragraph>>()?))
    }
    fn fragment_from_html(&self, html: &str) -> Option<Fragment> {
        let mut paragraphs = parse_html(html);
        if paragraphs.is_empty() {
            paragraphs.push(Paragraph::default());
        }
        Some(Fragment::new(paragraphs))
    }
    fn paste_fragment(&mut self, at: &Point, fragment: &Fragment, new_step: bool) -> Option<Point> {
        self.0
            .paste_fragment(&pos(at), fragment.get::<Vec<Paragraph>>()?, new_step)
            .map(point)
    }
    fn apply(&mut self, edit: Edit<'_, usize>, new_step: bool) -> Option<Point> {
        let edit = match edit {
            Edit::Replace { from, to, text } => core::Edit::Replace {
                from: pos(&from),
                to: pos(&to),
                text,
            },
            Edit::Split { at } => core::Edit::Split { at: pos(&at) },
            Edit::Format { from, to, mark, on } => core::Edit::Format {
                from: pos(&from),
                to: pos(&to),
                mark: core_mark(mark),
                on,
            },
            Edit::Set { .. } => return None,
        };
        self.0.apply(edit, new_step).map(point)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_editor_preserves_styled_media_and_groups_undo() {
        let mut doc = NoteDoc::from_html("<p>原文</p>");
        let fragment = doc
            .fragment_from_html(
                r#"<p><strong>甲😀</strong><img src="0123456789abcdef"></p><p>乙</p>"#,
            )
            .unwrap();
        let end = doc
            .paste_fragment(&Point::new(0, 1), &fragment, true)
            .unwrap();
        assert_eq!(end, Point::new(1, 1));
        let from = Point::new(0, 1);
        let to = Point::new(0, 3);
        assert_eq!(doc.marked(&from, &to, Mark::Bold), Some(true));
        doc.apply(
            Edit::Format {
                from: from.clone(),
                to,
                mark: Mark::Underline,
                on: true,
            },
            false,
        )
        .unwrap();
        let copied = doc.fragment(&from, &end).unwrap();
        let html = doc.html(&copied).unwrap();
        assert!(html.contains("<u>"));
        assert!(html.contains("attachment://0123456789abcdef"));
        assert_eq!(doc.text(&1).as_deref(), Some("乙文"));
        assert!(doc.undo());
        assert_eq!(doc.to_html(), "<p>原文</p>");
        assert!(!doc.undo());
    }
}
