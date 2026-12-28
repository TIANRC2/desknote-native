//! Note document model: paragraphs of styled text plus inline media placeholders.
//! Reads and writes the same HTML fragment format the Tauri editor saved.

use egui_richedit::{Edit, Fragment, Mark, Model, Position, Selection};
use std::collections::{BTreeSet, HashMap};

use crate::clipboard::{ClipFile, ClipboardSegment};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Marks(u8);

impl Marks {
    const BOLD: u8 = 1;
    const ITALIC: u8 = 2;
    const UNDERLINE: u8 = 4;
    const STRIKE: u8 = 8;

    pub fn get(self, mark: Mark) -> bool {
        let bit = match mark {
            Mark::Bold => Self::BOLD,
            Mark::Italic => Self::ITALIC,
            Mark::Underline => Self::UNDERLINE,
            Mark::Strike => Self::STRIKE,
        };
        self.0 & bit != 0
    }

    pub fn set(&mut self, mark: Mark, on: bool) {
        let bit = match mark {
            Mark::Bold => Self::BOLD,
            Mark::Italic => Self::ITALIC,
            Mark::Underline => Self::UNDERLINE,
            Mark::Strike => Self::STRIKE,
        };
        if on {
            self.0 |= bit;
        } else {
            self.0 &= !bit;
        }
    }

    pub fn bold(self) -> bool {
        self.get(Mark::Bold)
    }
    pub fn italic(self) -> bool {
        self.get(Mark::Italic)
    }
    pub fn underline(self) -> bool {
        self.get(Mark::Underline)
    }
    pub fn strike(self) -> bool {
        self.get(Mark::Strike)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Media {
    Image {
        src: String,
        alt: String,
    },
    File {
        file: String,
        name: String,
        mime: String,
        size: u64,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Cell {
    Text(char, Marks, Option<u64>),
    Media(Media, Option<u64>),
}

impl Cell {
    pub fn auto_id(&self) -> Option<u64> {
        match self {
            Cell::Text(_, _, auto) | Cell::Media(_, auto) => *auto,
        }
    }

    fn without_auto(&self) -> Self {
        match self {
            Cell::Text(ch, marks, _) => Cell::Text(*ch, *marks, None),
            Cell::Media(media, _) => Cell::Media(media.clone(), None),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Paragraph {
    pub cells: Vec<Cell>,
    /// 自动添加文本切出的空行或被拆开的后半段所属的自动条目：
    /// 移除该条目时，空段落一并删除，后半段并回前一段，避免留下多余换行
    auto_joins: Vec<u64>,
}

impl Paragraph {
    fn text(&self) -> String {
        self.cells
            .iter()
            .map(|cell| match cell {
                Cell::Text(c, _, _) => *c,
                Cell::Media(_, _) => '\u{FFFC}',
            })
            .collect()
    }

    fn push_text(&mut self, text: &str, marks: Marks) {
        self.cells
            .extend(text.chars().map(|c| Cell::Text(c, marks, None)));
    }

    fn len(&self) -> usize {
        self.cells.len()
    }

    fn marks_before(&self, offset: usize) -> Marks {
        if offset == 0 {
            return Marks::default();
        }
        match self.cells.get(offset - 1) {
            Some(Cell::Text(_, marks, _)) => *marks,
            _ => Marks::default(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct NoteDoc {
    paragraphs: Vec<Paragraph>,
    undo: Vec<Vec<Paragraph>>,
    redo: Vec<Vec<Paragraph>>,
}

const UNDO_LIMIT: usize = 100;

fn spans(
    doc: &NoteDoc,
    from: &Position<usize>,
    to: &Position<usize>,
) -> Option<Vec<(usize, std::ops::Range<usize>)>> {
    if from.paragraph > to.paragraph {
        return None;
    }
    let mut out = Vec::new();
    for p in from.paragraph..=to.paragraph {
        let para = doc.paragraphs.get(p)?;
        let start = if p == from.paragraph { from.offset } else { 0 };
        let end = if p == to.paragraph {
            to.offset
        } else {
            para.len()
        };
        if start > end || end > para.len() {
            return None;
        }
        out.push((p, start..end));
    }
    Some(out)
}

fn pos_key(position: &Position<usize>) -> (usize, usize) {
    (position.paragraph, position.offset)
}

pub fn canonical_range(
    from: &Position<usize>,
    to: &Position<usize>,
) -> Option<(Position<usize>, Position<usize>)> {
    if from == to {
        return None;
    }
    if pos_key(from) <= pos_key(to) {
        Some((from.clone(), to.clone()))
    } else {
        Some((to.clone(), from.clone()))
    }
}

pub fn range_contains(
    from: &Position<usize>,
    to: &Position<usize>,
    pos: &Position<usize>,
) -> bool {
    let key = pos_key(pos);
    pos_key(from) <= key && key < pos_key(to)
}

pub fn merge_ranges(
    mut ranges: Vec<(Position<usize>, Position<usize>)>,
) -> Vec<(Position<usize>, Position<usize>)> {
    ranges.retain(|(from, to)| pos_key(from) < pos_key(to));
    ranges.sort_by(|a, b| pos_key(&a.0).cmp(&pos_key(&b.0)));
    let mut merged: Vec<(Position<usize>, Position<usize>)> = Vec::new();
    for (from, to) in ranges {
        if let Some(last) = merged.last_mut() {
            if pos_key(&from) <= pos_key(&last.1) {
                if pos_key(&to) > pos_key(&last.1) {
                    last.1 = to;
                }
                continue;
            }
        }
        merged.push((from, to));
    }
    merged
}

/// Remove the part covered by `cut` from each range (used by Ctrl additive marquee).
pub fn exclude_range(
    ranges: &[(Position<usize>, Position<usize>)],
    cut: &(Position<usize>, Position<usize>),
) -> Vec<(Position<usize>, Position<usize>)> {
    let cut_from = pos_key(&cut.0);
    let cut_to = pos_key(&cut.1);
    let mut out = Vec::new();
    for (from, to) in ranges {
        let a = pos_key(from);
        let b = pos_key(to);
        if b <= cut_from || a >= cut_to {
            out.push((from.clone(), to.clone()));
            continue;
        }
        if a < cut_from {
            out.push((from.clone(), cut.0.clone()));
        }
        if b > cut_to {
            out.push((cut.1.clone(), to.clone()));
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FindMatch {
    pub paragraph: usize,
    pub start: usize,
    pub end: usize,
}

impl NoteDoc {
    pub fn from_html(html: &str) -> Self {
        let mut paragraphs = parse_html(html);
        if paragraphs.is_empty() {
            paragraphs.push(Paragraph::default());
        }
        Self {
            paragraphs,
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }

    pub fn empty() -> Self {
        Self::from_html("")
    }

    pub fn to_html(&self) -> String {
        serialize_html(&self.paragraphs)
    }

    pub fn paragraph_count(&self) -> usize {
        self.paragraphs.len()
    }

    pub fn paragraph_cells(&self, index: usize) -> Option<&[Cell]> {
        self.paragraphs.get(index).map(|p| p.cells.as_slice())
    }

    pub fn end_position(&self) -> Position<usize> {
        let paragraph = self.paragraphs.len().saturating_sub(1);
        let offset = self.paragraphs.last().map_or(0, Paragraph::len);
        Position::new(paragraph, offset)
    }

    /// Case-insensitive text search within paragraphs, in cell offsets.
    pub fn find_matches(&self, query: &str) -> Vec<FindMatch> {
        let needle: Vec<char> = query.chars().flat_map(char::to_lowercase).collect();
        if needle.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        for (paragraph, para) in self.paragraphs.iter().enumerate() {
            let mut haystack = Vec::new();
            let mut cells = Vec::new();
            for (offset, cell) in para.cells.iter().enumerate() {
                match cell {
                    Cell::Text(c, _, _) => {
                        for lower in c.to_lowercase() {
                            haystack.push(lower);
                            cells.push(offset);
                        }
                    }
                    Cell::Media(_, _) => {
                        haystack.push('\u{FFFC}');
                        cells.push(offset);
                    }
                }
            }
            let mut i = 0;
            while i + needle.len() <= haystack.len() {
                if haystack[i..i + needle.len()] == needle[..] {
                    out.push(FindMatch {
                        paragraph,
                        start: cells[i],
                        end: cells[i + needle.len() - 1] + 1,
                    });
                    i += needle.len();
                } else {
                    i += 1;
                }
            }
        }
        out
    }

    #[allow(dead_code)]
    pub fn selection_info(&self, selection: &Selection<usize>) -> (usize, usize, usize) {
        if selection.is_caret() {
            return (0, 0, 0);
        }
        let anchor = (selection.anchor.paragraph, selection.anchor.offset);
        let focus = (selection.focus.paragraph, selection.focus.offset);
        let (from, to) = if anchor <= focus {
            (selection.anchor.clone(), selection.focus.clone())
        } else {
            (selection.focus.clone(), selection.anchor.clone())
        };
        let Some(spans) = spans(self, &from, &to) else {
            return (0, 0, 0);
        };
        let (mut chars, mut images, mut files) = (0, 0, 0);
        for (paragraph, range) in spans {
            for cell in &self.paragraphs[paragraph].cells[range] {
                match cell {
                    Cell::Text(c, _, _) if *c != '\n' && *c != '\u{FFFC}' => chars += 1,
                    Cell::Media(Media::Image { .. }, _) => images += 1,
                    Cell::Media(Media::File { .. }, _) => files += 1,
                    _ => {}
                }
            }
        }
        (chars, images, files)
    }

    pub fn ranges_with_selection(
        &self,
        selection: Option<&Selection<usize>>,
        extras: &[(Position<usize>, Position<usize>)],
    ) -> Vec<(Position<usize>, Position<usize>)> {
        let mut all = extras.to_vec();
        if let Some(selection) = selection {
            if let Some(range) = canonical_range(&selection.anchor, &selection.focus) {
                all.push(range);
            }
        }
        merge_ranges(all)
    }

    pub fn multi_selection_info(
        &self,
        selection: Option<&Selection<usize>>,
        extras: &[(Position<usize>, Position<usize>)],
        media: &BTreeSet<(usize, usize)>,
    ) -> (usize, usize, usize) {
        let ranges = self.ranges_with_selection(selection, extras);
        let mut chars = 0usize;
        let mut images = 0usize;
        let mut files = 0usize;
        let mut media_left = media.clone();
        for (from, to) in &ranges {
            let Some(spans) = spans(self, from, to) else {
                continue;
            };
            for (paragraph, range) in spans {
                for (index, cell) in self.paragraphs[paragraph].cells[range.clone()].iter().enumerate() {
                    let offset = range.start + index;
                    match cell {
                        Cell::Text(c, _, _) if *c != '\n' && *c != '\u{FFFC}' => chars += 1,
                        Cell::Media(Media::Image { .. }, _) => {
                            images += 1;
                            media_left.remove(&(paragraph, offset));
                        }
                        Cell::Media(Media::File { .. }, _) => {
                            files += 1;
                            media_left.remove(&(paragraph, offset));
                        }
                        _ => {}
                    }
                }
            }
        }
        for (paragraph, offset) in media_left {
            match self
                .paragraphs
                .get(paragraph)
                .and_then(|para| para.cells.get(offset))
            {
                Some(Cell::Media(Media::Image { .. }, _)) => images += 1,
                Some(Cell::Media(Media::File { .. }, _)) => files += 1,
                _ => {}
            }
        }
        (chars, images, files)
    }

    pub fn range_has_text(
        &self,
        from: &Position<usize>,
        to: &Position<usize>,
    ) -> bool {
        let Some(span_list) = spans(self, from, to) else {
            return false;
        };
        span_list.into_iter().any(|(paragraph, range)| {
            let cells = &self.paragraphs[paragraph].cells;
            cells[range].iter().any(|cell| {
                matches!(cell, Cell::Text(c, _, _) if *c != '\n' && *c != '\u{FFFC}')
            }) || cells
                .iter()
                .all(|cell| matches!(cell, Cell::Text('\n', ..)))
        })
    }

    pub fn image_positions(&self) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        for (paragraph, para) in self.paragraphs.iter().enumerate() {
            for (offset, cell) in para.cells.iter().enumerate() {
                if matches!(cell, Cell::Media(Media::Image { .. }, _)) {
                    out.push((paragraph, offset));
                }
            }
        }
        out
    }

    pub fn multi_content(
        &self,
        ranges: &[(Position<usize>, Position<usize>)],
        media: &BTreeSet<(usize, usize)>,
    ) -> Option<(String, String)> {
        enum Piece {
            Range(Vec<Paragraph>),
            Media(Media),
        }
        let mut items: Vec<((usize, usize), Piece)> = Vec::new();
        let mut texts: Vec<String> = Vec::new();
        for (from, to) in ranges {
            let span_list = spans(self, from, to)?;
            if from == to {
                continue;
            }
            let mut block = Vec::new();
            let mut parts = Vec::new();
            for (paragraph, range) in span_list {
                let cells: Vec<Cell> = self.paragraphs[paragraph].cells[range.clone()]
                    .iter()
                    .map(Cell::without_auto)
                    .collect();
                let mut line = String::new();
                for cell in &self.paragraphs[paragraph].cells[range] {
                    if let Cell::Text(c, _, _) = cell {
                        line.push(*c);
                    }
                }
                if !line.is_empty() {
                    parts.push(line);
                }
                block.push(Paragraph {
                    cells,
                    auto_joins: Vec::new(),
                });
            }
            let text = parts.join("\n");
            if !text.is_empty() {
                texts.push(text);
            }
            items.push(((from.paragraph, from.offset), Piece::Range(block)));
        }
        for &(paragraph, offset) in media {
            let pos = Position::new(paragraph, offset);
            if ranges.iter().any(|(from, to)| range_contains(from, to, &pos)) {
                continue;
            }
            let Some(Cell::Media(media, _)) = self
                .paragraphs
                .get(paragraph)
                .and_then(|para| para.cells.get(offset))
            else {
                continue;
            };
            items.push(((paragraph, offset), Piece::Media(media.clone())));
        }
        items.sort_by_key(|(key, _)| *key);
        let mut paragraphs = Vec::new();
        for (_, piece) in items {
            match piece {
                Piece::Range(mut block) => paragraphs.append(&mut block),
                Piece::Media(media) => paragraphs.push(Paragraph {
                    cells: vec![Cell::Media(media, None)],
                    auto_joins: Vec::new(),
                }),
            }
        }
        if paragraphs.is_empty() {
            return None;
        }
        Some((serialize_html(&paragraphs), texts.join("\n")))
    }

    pub fn delete_multi(
        &mut self,
        ranges: &[(Position<usize>, Position<usize>)],
        media: &BTreeSet<(usize, usize)>,
    ) -> Option<Position<usize>> {
        let mut deletions = Vec::new();
        for (from, to) in ranges {
            if pos_key(from) >= pos_key(to) {
                continue;
            }
            spans(self, from, to)?;
            deletions.push((from.clone(), to.clone()));
        }
        for &(paragraph, offset) in media {
            let pos = Position::new(paragraph, offset);
            if ranges.iter().any(|(from, to)| range_contains(from, to, &pos)) {
                continue;
            }
            let is_media = self
                .paragraphs
                .get(paragraph)
                .and_then(|para| para.cells.get(offset))
                .is_some_and(|cell| matches!(cell, Cell::Media(_, _)));
            if !is_media {
                continue;
            }
            deletions.push((pos, Position::new(paragraph, offset + 1)));
        }
        if deletions.is_empty() {
            return None;
        }
        deletions.sort_by(|a, b| pos_key(&b.0).cmp(&pos_key(&a.0)));
        let earliest = deletions.last()?.0.clone();
        self.snapshot();
        for (from, to) in deletions {
            if self.replace_cells(&from, &to, Vec::new(), false).is_none() {
                return None;
            }
        }
        Some(earliest)
    }

    pub fn replace_image_src(&mut self, paragraph: usize, offset: usize, new_src: &str) -> bool {
        let is_image = self
            .paragraphs
            .get(paragraph)
            .and_then(|p| p.cells.get(offset))
            .is_some_and(|cell| matches!(cell, Cell::Media(Media::Image { .. }, _)));
        if !is_image {
            return false;
        }
        self.snapshot();
        if let Some(Cell::Media(Media::Image { src, .. }, _)) =
            self.paragraphs[paragraph].cells.get_mut(offset)
        {
            *src = new_src.to_string();
        }
        true
    }

    #[allow(dead_code)]
    pub fn full_text(&self) -> String {
        self.paragraphs
            .iter()
            .map(|p| p.text().replace('\u{FFFC}', ""))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn snapshot(&mut self) {
        if self.undo.len() == UNDO_LIMIT {
            self.undo.remove(0);
        }
        self.undo.push(self.paragraphs.clone());
        self.redo.clear();
    }

    pub fn undo(&mut self) -> bool {
        let Some(previous) = self.undo.pop() else {
            return false;
        };
        self.redo.push(std::mem::replace(&mut self.paragraphs, previous));
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo.pop() else {
            return false;
        };
        self.undo.push(std::mem::replace(&mut self.paragraphs, next));
        true
    }

    /// Clamp a position into the current document (after undo/redo or reload).
    pub fn clamp(&self, position: &Position<usize>) -> Position<usize> {
        let paragraph = position.paragraph.min(self.paragraphs.len() - 1);
        let offset = position.offset.min(self.paragraphs[paragraph].len());
        Position::new(paragraph, offset)
    }

    pub fn caret_at_start(&self) -> Selection<usize> {
        Selection::caret(Position::new(0, 0))
    }

    pub fn insert_auto_text(
        &mut self,
        id: u64,
        text: &str,
        at: &Position<usize>,
    ) -> Option<Position<usize>> {
        if text.is_empty() {
            return None;
        }
        let len = self.paragraphs.get(at.paragraph)?.len();
        if at.offset > len {
            return None;
        }
        let lines: Vec<Paragraph> = text
            .split('\n')
            .map(|line| {
                let cells: Vec<Cell> = line
                    .chars()
                    .map(|ch| Cell::Text(ch, Marks::default(), Some(id)))
                    .collect();
                let mut auto_joins = Vec::new();
                if cells.is_empty() {
                    auto_joins.push(id);
                }
                Paragraph { cells, auto_joins }
            })
            .collect();
        self.snapshot();
        let paragraph = &mut self.paragraphs[at.paragraph];
        let tail = paragraph.cells.split_off(at.offset);
        let before = std::mem::take(&mut paragraph.cells);
        let outer_joins = std::mem::take(&mut paragraph.auto_joins);
        let before_nonempty = !before.is_empty();
        let tail_nonempty = !tail.is_empty();
        let line_count = lines.len();
        let mut replacement = Vec::with_capacity(line_count + 2);
        if before_nonempty {
            replacement.push(Paragraph {
                cells: before,
                auto_joins: outer_joins.clone(),
            });
        }
        let first_line = replacement.len();
        replacement.extend(lines);
        let last_line = first_line + line_count - 1;
        if tail_nonempty {
            let mut auto_joins = outer_joins;
            if before_nonempty {
                auto_joins.push(id);
            }
            replacement.push(Paragraph {
                cells: tail,
                auto_joins,
            });
        } else if !before_nonempty {
            replacement[last_line].auto_joins.extend(outer_joins);
        }
        self.paragraphs
            .splice(at.paragraph..=at.paragraph, replacement);
        let end_paragraph = at.paragraph + last_line;
        let end_offset = self.paragraphs[end_paragraph].len();
        Some(Position::new(end_paragraph, end_offset))
    }

    pub fn insert_auto_image(
        &mut self,
        id: u64,
        media: Media,
        at: &Position<usize>,
    ) -> Option<Position<usize>> {
        let len = self.paragraphs.get(at.paragraph)?.len();
        if at.offset > len {
            return None;
        }
        let cell = Cell::Media(media, Some(id));
        let empty = self.paragraphs[at.paragraph].cells.is_empty();
        let continue_row = at.offset == len
            && matches!(
                self.paragraphs[at.paragraph].cells.last(),
                Some(Cell::Media(Media::Image { .. }, _))
            );
        self.snapshot();
        if empty || continue_row {
            let paragraph = &mut self.paragraphs[at.paragraph];
            paragraph.cells.push(cell);
            return Some(Position::new(at.paragraph, paragraph.cells.len()));
        }
        let paragraph = &mut self.paragraphs[at.paragraph];
        let tail = paragraph.cells.split_off(at.offset);
        let head = std::mem::take(&mut paragraph.cells);
        let outer_joins = std::mem::take(&mut paragraph.auto_joins);
        let head_nonempty = !head.is_empty();
        let tail_nonempty = !tail.is_empty();
        let mut replacement = Vec::with_capacity(3);
        if head_nonempty {
            replacement.push(Paragraph {
                cells: head,
                auto_joins: outer_joins.clone(),
            });
        }
        let image_index = replacement.len();
        replacement.push(Paragraph {
            cells: vec![cell],
            auto_joins: Vec::new(),
        });
        if tail_nonempty {
            let mut auto_joins = outer_joins;
            if head_nonempty {
                auto_joins.push(id);
            }
            replacement.push(Paragraph {
                cells: tail,
                auto_joins,
            });
        }
        self.paragraphs
            .splice(at.paragraph..=at.paragraph, replacement);
        Some(Position::new(at.paragraph + image_index, 1))
    }

    pub fn insert_auto_media(
        &mut self,
        id: u64,
        items: Vec<Media>,
        at: &Position<usize>,
    ) -> Option<Position<usize>> {
        if items.is_empty() {
            return None;
        }
        let len = self.paragraphs.get(at.paragraph)?.len();
        if at.offset > len {
            return None;
        }
        let cells: Vec<Cell> = items
            .into_iter()
            .map(|media| Cell::Media(media, Some(id)))
            .collect();
        let count = cells.len();
        self.snapshot();
        if len == 0 {
            self.paragraphs[at.paragraph].cells = cells;
            return Some(Position::new(at.paragraph, count));
        }
        let paragraph = &mut self.paragraphs[at.paragraph];
        let tail = paragraph.cells.split_off(at.offset);
        let head = std::mem::take(&mut paragraph.cells);
        let outer_joins = std::mem::take(&mut paragraph.auto_joins);
        let head_nonempty = !head.is_empty();
        let tail_nonempty = !tail.is_empty();
        let mut replacement = Vec::with_capacity(3);
        if head_nonempty {
            replacement.push(Paragraph {
                cells: head,
                auto_joins: outer_joins.clone(),
            });
        }
        let media_index = replacement.len();
        replacement.push(Paragraph {
            cells,
            auto_joins: Vec::new(),
        });
        if tail_nonempty {
            let mut auto_joins = outer_joins;
            if head_nonempty {
                auto_joins.push(id);
            }
            replacement.push(Paragraph {
                cells: tail,
                auto_joins,
            });
        }
        self.paragraphs
            .splice(at.paragraph..=at.paragraph, replacement);
        Some(Position::new(at.paragraph + media_index, count))
    }

    pub fn remove_auto(&mut self, id: u64) -> Option<Position<usize>> {
        let earliest = self.paragraphs.iter().enumerate().find_map(|(paragraph, para)| {
            if let Some(offset) = para.cells.iter().position(|cell| cell.auto_id() == Some(id)) {
                return Some(Position::new(paragraph, offset));
            }
            para.auto_joins
                .contains(&id)
                .then_some(Position::new(paragraph, 0))
        })?;
        self.snapshot();
        let old = std::mem::take(&mut self.paragraphs);
        let mut rebuilt: Vec<Paragraph> = Vec::with_capacity(old.len());
        for mut paragraph in old {
            let had_auto = paragraph
                .cells
                .iter()
                .any(|cell| cell.auto_id() == Some(id));
            if had_auto {
                paragraph.cells.retain(|cell| cell.auto_id() != Some(id));
            }
            let tagged = paragraph.auto_joins.contains(&id);
            if tagged {
                paragraph.auto_joins.retain(|tag| *tag != id);
            }
            let empty = paragraph.cells.is_empty();
            if (had_auto || tagged) && empty {
                continue;
            }
            if tagged {
                if let Some(prev) = rebuilt.last_mut() {
                    prev.cells.extend(paragraph.cells);
                    for tag in paragraph.auto_joins {
                        if !prev.auto_joins.contains(&tag) {
                            prev.auto_joins.push(tag);
                        }
                    }
                    continue;
                }
            }
            rebuilt.push(paragraph);
        }
        if rebuilt.is_empty() {
            rebuilt.push(Paragraph::default());
        }
        self.paragraphs = rebuilt;
        Some(earliest)
    }

    fn replace_cells(
        &mut self,
        from: &Position<usize>,
        to: &Position<usize>,
        inserted: Vec<Cell>,
        new_step: bool,
    ) -> Option<Position<usize>> {
        if from.paragraph > to.paragraph {
            return None;
        }
        let tail = {
            let last = self.paragraphs.get(to.paragraph)?;
            if to.offset > last.len() {
                return None;
            }
            last.cells[to.offset..].to_vec()
        };
        let first_len = self.paragraphs.get(from.paragraph)?.len();
        if from.offset > first_len {
            return None;
        }
        if new_step {
            self.snapshot();
        }
        let count = inserted.len();
        let first = &mut self.paragraphs[from.paragraph];
        first.cells.truncate(from.offset);
        first.cells.extend(inserted);
        first.cells.extend(tail);
        self.paragraphs.drain(from.paragraph + 1..=to.paragraph);
        Some(Position::new(from.paragraph, from.offset + count))
    }

    #[allow(dead_code)]
    pub fn selected_text(
        &self,
        from: &Position<usize>,
        to: &Position<usize>,
    ) -> Option<String> {
        let spans = spans(self, from, to)?;
        let mut parts = Vec::with_capacity(spans.len());
        for (p, range) in spans {
            let mut line = String::new();
            for cell in &self.paragraphs[p].cells[range] {
                if let Cell::Text(c, _, _) = cell {
                    line.push(*c);
                }
            }
            parts.push(line);
        }
        Some(parts.join("\n"))
    }

    pub fn remove_range(&mut self, from: &Position<usize>, to: &Position<usize>) -> bool {
        if from == to || from.paragraph > to.paragraph {
            return false;
        }
        self.replace_cells(from, to, Vec::new(), true).is_some()
    }

    pub fn insert_html(
        &mut self,
        selection: &Selection<usize>,
        html: &str,
    ) -> Option<Position<usize>> {
        let mut paragraphs = parse_html(html);
        if paragraphs.is_empty() {
            paragraphs.push(Paragraph::default());
        }
        let fragment = Fragment::new(paragraphs);
        let anchor = (selection.anchor.paragraph, selection.anchor.offset);
        let focus = (selection.focus.paragraph, selection.focus.offset);
        let (start, end) = if anchor <= focus {
            (selection.anchor.clone(), selection.focus.clone())
        } else {
            (selection.focus.clone(), selection.anchor.clone())
        };
        let had_selection = start != end;
        let at = if had_selection {
            self.replace_cells(&start, &end, Vec::new(), true)?
        } else {
            start
        };
        self.paste_fragment(&at, &fragment, !had_selection)
    }

    /// Replace or remove a pending placeholder card by its temporary token.
    /// Deliberately does not snapshot: undo must not bring back a stale pending token.
    pub fn complete_media_token(&mut self, token: &str, replacement: Option<Media>) -> bool {
        let mut found = None;
        for (paragraph, para) in self.paragraphs.iter().enumerate() {
            for (offset, cell) in para.cells.iter().enumerate() {
                if let Cell::Media(Media::File { file, .. }, auto) = cell {
                    if file == token {
                        found = Some((paragraph, offset, *auto));
                        break;
                    }
                }
            }
            if found.is_some() {
                break;
            }
        }
        let Some((paragraph, offset, auto)) = found else {
            return false;
        };
        match replacement {
            Some(media) => self.paragraphs[paragraph].cells[offset] = Cell::Media(media, auto),
            None => {
                self.paragraphs[paragraph].cells.remove(offset);
            }
        }
        true
    }

    /// Insert an image/file node at the selection, replacing any selected text.
    pub fn insert_media(
        &mut self,
        selection: &Selection<usize>,
        media: Media,
    ) -> Option<Position<usize>> {
        let anchor = (selection.anchor.paragraph, selection.anchor.offset);
        let focus = (selection.focus.paragraph, selection.focus.offset);
        let (start, end) = if anchor <= focus {
            (selection.anchor.clone(), selection.focus.clone())
        } else {
            (selection.focus.clone(), selection.anchor.clone())
        };
        let _ = (anchor, focus);
        self.replace_cells(&start, &end, vec![Cell::Media(media, None)], true)
    }
}

impl Model for NoteDoc {
    type Paragraph = usize;

    fn text(&self, paragraph: &usize) -> Option<String> {
        self.paragraphs.get(*paragraph).map(Paragraph::text)
    }

    fn next(&self, paragraph: &usize) -> Option<usize> {
        (*paragraph + 1 < self.paragraphs.len()).then_some(paragraph + 1)
    }

    fn previous(&self, paragraph: &usize) -> Option<usize> {
        paragraph.checked_sub(1)
    }

    fn first(&self) -> Option<usize> {
        (!self.paragraphs.is_empty()).then_some(0)
    }

    fn last(&self) -> Option<usize> {
        self.paragraphs.len().checked_sub(1)
    }

    fn marked(&self, from: &Position<usize>, to: &Position<usize>, mark: Mark) -> Option<bool> {
        if from == to {
            let para = self.paragraphs.get(from.paragraph)?;
            if from.offset == 0 {
                return Some(false);
            }
            return Some(para.marks_before(from.offset.min(para.len())).get(mark));
        }
        let spans = spans(self, from, to)?;
        let mut seen = false;
        let mut first = false;
        for (p, range) in spans {
            let para = &self.paragraphs[p];
            for cell in &para.cells[range] {
                if let Cell::Text(_, marks, _) = cell {
                    let value = marks.get(mark);
                    if !seen {
                        seen = true;
                        first = value;
                    } else if first != value {
                        return None;
                    }
                }
            }
        }
        Some(if seen { first } else { false })
    }

    fn fragment(&self, from: &Position<usize>, to: &Position<usize>) -> Option<Fragment> {
        let spans = spans(self, from, to)?;
        let mut out = Vec::with_capacity(spans.len());
        for (p, range) in spans {
            out.push(Paragraph {
                cells: self.paragraphs[p].cells[range]
                    .iter()
                    .map(Cell::without_auto)
                    .collect(),
                auto_joins: Vec::new(),
            });
        }
        Some(Fragment::new(out))
    }

    fn html(&self, fragment: &Fragment) -> Option<String> {
        fragment
            .get::<Vec<Paragraph>>()
            .map(|paras| serialize_html(paras))
    }

    fn fragment_from_html(&self, html: &str) -> Option<Fragment> {
        let mut paras = parse_html(html);
        if paras.is_empty() {
            paras.push(Paragraph::default());
        }
        Some(Fragment::new(paras))
    }

    fn paste_fragment(
        &mut self,
        at: &Position<usize>,
        fragment: &Fragment,
        new_step: bool,
    ) -> Option<Position<usize>> {
        let mut inserted = fragment.get::<Vec<Paragraph>>()?.clone();
        if inserted.is_empty() {
            return Some(at.clone());
        }
        let para = self.paragraphs.get(at.paragraph)?;
        if at.offset > para.len() {
            return None;
        }
        if new_step {
            self.snapshot();
        }
        let tail = self.paragraphs[at.paragraph].cells.split_off(at.offset);
        let before = self.paragraphs[at.paragraph].cells.clone();
        let before_len = before.len();
        let last_len = inserted.last()?.cells.len();
        let inserted_len = inserted.len();
        inserted[0].cells.splice(0..0, before);
        inserted.last_mut()?.cells.extend(tail);
        self.paragraphs
            .splice(at.paragraph..=at.paragraph, inserted);
        let offset = last_len + if inserted_len == 1 { before_len } else { 0 };
        Some(Position::new(
            at.paragraph + inserted_len - 1,
            offset,
        ))
    }

    fn apply(&mut self, edit: Edit<'_, usize>, new_step: bool) -> Option<Position<usize>> {
        match edit {
            Edit::Replace { from, to, text } => {
                let marks = {
                    let first = self.paragraphs.get(from.paragraph)?;
                    if from.offset > first.len() {
                        return None;
                    }
                    first.marks_before(from.offset)
                };
                let inserted: Vec<Cell> = text.chars().map(|c| Cell::Text(c, marks, None)).collect();
                self.replace_cells(&from, &to, inserted, new_step)
            }
            Edit::Split { at } => {
                let offset = {
                    let para = self.paragraphs.get(at.paragraph)?;
                    if at.offset > para.len() {
                        return None;
                    }
                    at.offset
                };
                if new_step {
                    self.snapshot();
                }
                let second = Paragraph {
                    cells: self.paragraphs[at.paragraph].cells.split_off(offset),
                    auto_joins: Vec::new(),
                };
                self.paragraphs.insert(at.paragraph + 1, second);
                Some(Position::new(at.paragraph + 1, 0))
            }
            Edit::Format {
                from,
                to,
                mark,
                on,
            } => {
                let spans = spans(self, &from, &to)?;
                if new_step {
                    self.snapshot();
                }
                for (p, range) in spans {
                    for cell in &mut self.paragraphs[p].cells[range] {
                        if let Cell::Text(_, marks, _) = cell {
                            marks.set(mark, on);
                        }
                    }
                }
                Some(to)
            }
            Edit::Set { .. } => None,
        }
    }
}

// ---------- HTML parsing / serialization ----------

fn decode_entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        rest = &rest[pos..];
        let Some(end) = rest.find(';').filter(|&end| end <= 12) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..end];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some('\u{00A0}'),
            _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                u32::from_str_radix(&entity[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
            }
            _ if entity.starts_with('#') => {
                entity[1..].parse::<u32>().ok().and_then(char::from_u32)
            }
            _ => None,
        };
        if let Some(c) = decoded {
            out.push(c);
            rest = &rest[end + 1..];
        } else {
            out.push('&');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    out
}

fn tag_end(html: &str, start: usize) -> Option<usize> {
    let bytes = html.as_bytes();
    let mut quote = 0u8;
    let mut i = start + 1;
    while i < bytes.len() {
        let b = bytes[i];
        if quote != 0 {
            if b == quote {
                quote = 0;
            }
        } else if b == b'"' || b == b'\'' {
            quote = b;
        } else if b == b'>' {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn parse_attrs(tag: &str) -> HashMap<String, String> {
    let mut attrs = HashMap::new();
    let bytes = tag.as_bytes();
    let mut i = 0;
    // skip tag name
    while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'/' {
        i += 1;
    }
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'/'
        {
            i += 1;
        }
        if name_start == i {
            break;
        }
        let name = tag[name_start..i].to_ascii_lowercase();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut value = String::new();
        if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let quote = bytes[i];
                i += 1;
                let value_start = i;
                while i < bytes.len() && bytes[i] != quote {
                    i += 1;
                }
                value = decode_entities(&tag[value_start..i]);
                if i < bytes.len() {
                    i += 1;
                }
            } else {
                let value_start = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                value = decode_entities(&tag[value_start..i]);
            }
        }
        attrs.insert(name, value);
    }
    attrs
}

fn is_hash_key(key: &str) -> bool {
    let (hex, extra) = match key.split_once('-') {
        Some((hex, extra)) => (hex, Some(extra)),
        None => (key, None),
    };
    hex.len() == 16
        && hex.chars().all(|c| c.is_ascii_hexdigit())
        && extra.is_none_or(|e| !e.is_empty() && e.chars().all(|c| c.is_ascii_digit()))
}

fn normalize_src(src: &str) -> String {
    if is_hash_key(src) {
        format!("attachment://{src}")
    } else {
        src.to_string()
    }
}

fn is_block(tag: &str) -> bool {
    matches!(
        tag,
        "p" | "div" | "li" | "ul" | "ol" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "blockquote"
    )
}

pub fn parse_html(html: &str) -> Vec<Paragraph> {
    let mut paragraphs: Vec<Paragraph> = Vec::new();
    let mut current: Option<Paragraph> = None;
    let mut bold = 0u32;
    let mut italic = 0u32;
    let mut underline = 0u32;
    let mut strike = 0u32;
    let mut skip_span = 0u32;

    let marks_now = |bold: u32, italic: u32, underline: u32, strike: u32| {
        let mut marks = Marks::default();
        marks.set(Mark::Bold, bold > 0);
        marks.set(Mark::Italic, italic > 0);
        marks.set(Mark::Underline, underline > 0);
        marks.set(Mark::Strike, strike > 0);
        marks
    };
    fn ensure(current: &mut Option<Paragraph>) -> &mut Paragraph {
        current.get_or_insert_with(Paragraph::default)
    }

    let bytes = html.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            let next = html[i..].find('<').map_or(html.len(), |p| i + p);
            let text = decode_entities(&html[i..next]);
            if skip_span == 0 {
                let marks = marks_now(bold, italic, underline, strike);
                let para = ensure(&mut current);
                para.push_text(&text, marks);
            }
            i = next;
            continue;
        }
        if html[i..].starts_with("<!--") {
            if let Some(end) = html[i + 4..].find("-->") {
                i += 4 + end + 3;
                continue;
            }
            break;
        }
        let Some(end) = tag_end(html, i) else {
            break;
        };
        let raw = &html[i + 1..end];
        i = end + 1;
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('!') || trimmed.starts_with('?') {
            continue;
        }
        let closing = trimmed.starts_with('/');
        let body = trimmed.trim_start_matches('/');
        let name_end = body
            .find(|c: char| c.is_ascii_whitespace() || c == '/')
            .unwrap_or(body.len());
        let name = body[..name_end].to_ascii_lowercase();
        let attrs = if closing {
            HashMap::new()
        } else {
            parse_attrs(body)
        };

        if skip_span > 0 {
            if name == "span" {
                if closing {
                    skip_span -= 1;
                } else {
                    skip_span += 1;
                }
            }
            continue;
        }

        if closing {
            match name.as_str() {
                "strong" | "b" => bold = bold.saturating_sub(1),
                "em" | "i" => italic = italic.saturating_sub(1),
                "u" => underline = underline.saturating_sub(1),
                "s" | "strike" | "del" => strike = strike.saturating_sub(1),
                _ if is_block(&name) => {
                    if let Some(p) = current.take() {
                        paragraphs.push(p);
                    }
                }
                _ => {}
            }
            continue;
        }

        match name.as_str() {
            "br" => {
                let marks = marks_now(bold, italic, underline, strike);
                ensure(&mut current).cells.push(Cell::Text('\n', marks, None));
            }
            "img" => {
                let src = attrs.get("src").cloned().unwrap_or_default();
                let alt = attrs.get("alt").cloned().unwrap_or_default();
                if !src.is_empty() {
                    ensure(&mut current)
                        .cells
                        .push(Cell::Media(
                            Media::Image {
                                src: normalize_src(&src),
                                alt,
                            },
                            None,
                        ));
                }
            }
            "span" => {
                let class = attrs.get("class").cloned().unwrap_or_default();
                if class.split_whitespace().any(|c| c == "note-file") {
                    let file = attrs.get("data-file").cloned().unwrap_or_default();
                    let name = attrs
                        .get("data-name")
                        .cloned()
                        .unwrap_or_else(|| "文件".to_string());
                    let mime = attrs.get("data-mime").cloned().unwrap_or_default();
                    let size = attrs
                        .get("data-size")
                        .and_then(|s| s.parse::<u64>().ok())
                        .unwrap_or(0);
                    ensure(&mut current).cells.push(Cell::Media(
                        Media::File {
                            file,
                            name,
                            mime,
                            size,
                        },
                        None,
                    ));
                    skip_span = 1;
                }
            }
            "strong" | "b" => bold += 1,
            "em" | "i" => italic += 1,
            "u" => underline += 1,
            "s" | "strike" | "del" => strike += 1,
            _ if is_block(&name) => {
                if let Some(p) = current.take() {
                    if !p.cells.is_empty() {
                        paragraphs.push(p);
                    }
                }
                current = Some(Paragraph::default());
            }
            _ => {}
        }
    }
    if let Some(p) = current.take() {
        paragraphs.push(p);
    }
    paragraphs
}

fn escape_text(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\n' => out.push_str("<br>"),
            c => out.push(c),
        }
    }
}

fn escape_attr(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            c => out.push(c),
        }
    }
}

fn media_html(media: &Media) -> String {
    match media {
        Media::Image { src, alt } => {
            let mut out = String::from("<img src=\"");
            escape_attr(src, &mut out);
            out.push('"');
            if !alt.is_empty() {
                out.push_str(" alt=\"");
                escape_attr(alt, &mut out);
                out.push('"');
            }
            out.push('>');
            out
        }
        Media::File {
            file,
            name,
            mime,
            size,
        } => {
            let mut out = String::from(
                "<span class=\"note-file\" data-file=\"",
            );
            escape_attr(file, &mut out);
            out.push_str("\" data-name=\"");
            escape_attr(name, &mut out);
            out.push_str("\" data-mime=\"");
            escape_attr(mime, &mut out);
            out.push_str("\" data-size=\"");
            out.push_str(&size.to_string());
            out.push_str("\">");
            escape_text(name, &mut out);
            out.push_str("</span>");
            out
        }
    }
}

fn wrap_marks(text: &str, marks: Marks, out: &mut String) {
    if marks.bold() {
        out.push_str("<strong>");
    }
    if marks.italic() {
        out.push_str("<em>");
    }
    if marks.underline() {
        out.push_str("<u>");
    }
    if marks.strike() {
        out.push_str("<s>");
    }
    escape_text(text, out);
    if marks.strike() {
        out.push_str("</s>");
    }
    if marks.underline() {
        out.push_str("</u>");
    }
    if marks.italic() {
        out.push_str("</em>");
    }
    if marks.bold() {
        out.push_str("</strong>");
    }
}

fn serialize_inline_cells(cells: &[Cell]) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < cells.len() {
        match &cells[i] {
            Cell::Media(media, _) => {
                out.push_str(&media_html(media));
                i += 1;
            }
            Cell::Text(_, marks, _) => {
                let marks = *marks;
                let mut run = String::new();
                while i < cells.len() {
                    match &cells[i] {
                        Cell::Text(c, m, _) if *m == marks => {
                            run.push(*c);
                            i += 1;
                        }
                        _ => break,
                    }
                }
                wrap_marks(&run, marks, &mut out);
            }
        }
    }
    out
}

pub fn serialize_html(paragraphs: &[Paragraph]) -> String {
    let mut out = String::new();
    for para in paragraphs {
        out.push_str("<p>");
        out.push_str(&serialize_inline_cells(&para.cells));
        out.push_str("</p>");
    }
    out
}

fn cell_kind(cell: &Cell) -> u8 {
    match cell {
        Cell::Text(..) => 0,
        Cell::Media(Media::Image { .. }, _) => 1,
        Cell::Media(Media::File { .. }, _) => 2,
    }
}

fn cells_text(cells: &[Cell]) -> String {
    let mut out = String::new();
    for cell in cells {
        if let Cell::Text(c, _, _) = cell {
            out.push(*c);
        }
    }
    out
}

fn segments_from_cells(cells: &[Cell]) -> Vec<ClipboardSegment> {
    if cells.is_empty() {
        return vec![ClipboardSegment {
            html: "<p></p>".to_string(),
            end: true,
            ..Default::default()
        }];
    }
    let mut runs: Vec<ClipboardSegment> = Vec::new();
    let mut i = 0;
    while i < cells.len() {
        let kind = cell_kind(&cells[i]);
        let start = i;
        while i < cells.len() && cell_kind(&cells[i]) == kind {
            i += 1;
        }
        let slice = &cells[start..i];
        let mut segment = ClipboardSegment::default();
        segment.html = serialize_inline_cells(slice);
        match kind {
            0 => segment.text = cells_text(slice),
            1 => {
                for cell in slice {
                    if let Cell::Media(Media::Image { src, .. }, _) = cell {
                        segment.images.push(src.clone());
                    }
                }
            }
            _ => {
                for cell in slice {
                    if let Cell::Media(Media::File { file, name, .. }, _) = cell {
                        segment.files.push(ClipFile {
                            name: name.clone(),
                            file: file.clone(),
                        });
                    }
                }
            }
        }
        runs.push(segment);
    }
    if runs.len() == 1 {
        runs[0].html = format!("<p>{}</p>", serialize_inline_cells(cells));
    }
    if let Some(last) = runs.last_mut() {
        last.end = true;
    }
    runs
}

/// Split copied HTML into paste-order segments: paragraphs and inline
/// text/image/file runs in document order, with `end` marking block boundaries.
pub fn segments_from_html(html: &str) -> Vec<ClipboardSegment> {
    let mut out = Vec::new();
    for paragraph in parse_html(html) {
        out.extend(segments_from_cells(&paragraph.cells));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_marks_and_media() {
        let html = concat!(
            "<p>hello <strong>bold</strong> <em>it</em><br>line2</p>",
            "<p><img src=\"attachment://0123456789abcdef\" alt=\"图\">",
            "<span class=\"note-file\" data-file=\"0123456789abcdef-2\" data-name=\"a&amp;b.log\" data-mime=\"text/plain\" data-size=\"12\">a&amp;b.log</span></p>"
        );
        let doc = NoteDoc::from_html(html);
        assert_eq!(doc.paragraph_count(), 2);
        let out = doc.to_html();
        let again = NoteDoc::from_html(&out);
        assert_eq!(doc.to_html(), again.to_html());
        assert!(out.contains("<strong>bold</strong>"));
        assert!(out.contains("<em>it</em>"));
        assert!(out.contains("<br>line2"));
        assert!(out.contains("<img src=\"attachment://0123456789abcdef\""));
        assert!(out.contains("data-name=\"a&amp;b.log\""));
        assert_eq!(doc.full_text(), "hello bold it\nline2\n");
    }

    #[test]
    fn normalizes_legacy_image_src() {
        let doc = NoteDoc::from_html("<p><img src=\"0123456789abcdef\"></p>");
        assert!(doc.to_html().contains("attachment://0123456789abcdef"));
    }

    #[test]
    fn edits_split_join_and_format() {
        let mut doc = NoteDoc::from_html("<p>abc</p>");
        let pos = doc
            .apply(
                Edit::Replace {
                    from: Position::new(0, 1),
                    to: Position::new(0, 2),
                    text: "XY",
                },
                true,
            )
            .unwrap();
        assert_eq!(pos, Position::new(0, 3));
        assert_eq!(doc.to_html(), "<p>aXYc</p>");
        doc.apply(Edit::Split { at: Position::new(0, 2) }, true)
            .unwrap();
        assert_eq!(doc.to_html(), "<p>aX</p><p>Yc</p>");
        doc.apply(
            Edit::Format {
                from: Position::new(0, 0),
                to: Position::new(1, 1),
                mark: Mark::Bold,
                on: true,
            },
            true,
        )
        .unwrap();
        assert_eq!(
            doc.to_html(),
            "<p><strong>aX</strong></p><p><strong>Y</strong>c</p>"
        );
        assert!(doc.undo());
        assert_eq!(doc.to_html(), "<p>aX</p><p>Yc</p>");
        assert!(doc.redo());
        assert!(doc.undo() && doc.undo() && doc.undo());
        assert_eq!(doc.to_html(), "<p>abc</p>");
    }

    #[test]
    fn copy_paste_keeps_marks_across_paragraphs() {
        let mut doc = NoteDoc::from_html("<p><strong>ab</strong></p><p>cd</p>");
        let frag = doc
            .fragment(&Position::new(0, 1), &Position::new(1, 1))
            .unwrap();
        let caret = Position::new(0, 2);
        let after = doc.paste_fragment(&caret, &frag, true).unwrap();
        assert_eq!(after, Position::new(1, 1));
        assert_eq!(
            doc.to_html(),
            "<p><strong>abb</strong></p><p>c</p><p>cd</p>"
        );
    }

    #[test]
    fn inserts_media_replacing_selection() {
        let mut doc = NoteDoc::from_html("<p>ab<strong>cd</strong></p>");
        let selection = Selection {
            anchor: Position::new(0, 1),
            focus: Position::new(0, 3),
        };
        let media = Media::Image {
            src: "attachment://0123456789abcdef".to_string(),
            alt: String::new(),
        };
        let pos = doc.insert_media(&selection, media).unwrap();
        assert_eq!(pos, Position::new(0, 2));
        assert_eq!(
            doc.to_html(),
            "<p>a<img src=\"attachment://0123456789abcdef\"><strong>d</strong></p>"
        );
        assert!(doc.undo());
        assert_eq!(doc.to_html(), "<p>ab<strong>cd</strong></p>");
    }

    #[test]
    fn auto_added_cells_insert_at_caret_and_remove_rules() {
        let mut doc = NoteDoc::empty();
        let pos = doc.insert_auto_text(7, "第一行\n第二行", &Position::new(0, 0)).unwrap();
        assert_eq!(doc.to_html(), "<p>第一行</p><p>第二行</p>");
        assert_eq!(pos, Position::new(1, 3));
        let pos = doc.insert_auto_text(8, "下一条", &pos).unwrap();
        assert_eq!(
            doc.to_html(),
            "<p>第一行</p><p>第二行</p><p>下一条</p>"
        );
        assert_eq!(pos, Position::new(2, 3));
        assert_eq!(doc.remove_auto(7), Some(Position::new(0, 0)));
        assert_eq!(doc.to_html(), "<p>下一条</p>");

        let mut doc = NoteDoc::from_html("<p>旧内容</p>");
        let pos = doc.insert_auto_text(1, "新内容", &Position::new(0, 1)).unwrap();
        assert_eq!(doc.to_html(), "<p>旧</p><p>新内容</p><p>内容</p>");
        assert_eq!(pos, Position::new(1, 3));
        assert_eq!(doc.remove_auto(1), Some(Position::new(1, 0)));
        assert_eq!(doc.to_html(), "<p>旧内容</p>");

        // 多行内容保留分段换行，剪切后连同空行一起移除并还原原段落
        let mut doc = NoteDoc::from_html("<p>旧内容</p>");
        let pos = doc
            .insert_auto_text(1, "第一行\n第二行\n", &Position::new(0, 1))
            .unwrap();
        assert_eq!(
            doc.to_html(),
            "<p>旧</p><p>第一行</p><p>第二行</p><p></p><p>内容</p>"
        );
        assert_eq!(pos, Position::new(3, 0));
        doc.remove_auto(1);
        assert_eq!(doc.to_html(), "<p>旧内容</p>");

        let mut doc = NoteDoc::empty();
        doc.insert_auto_text(1, "\n", &Position::new(0, 0)).unwrap();
        assert_eq!(doc.to_html(), "<p></p><p></p>");
        doc.remove_auto(1);
        assert_eq!(doc.to_html(), "<p></p>");

        let mut doc = NoteDoc::empty();
        let image = Media::Image {
            src: "attachment://0123456789abcdef".to_string(),
            alt: String::new(),
        };
        let pos = doc.insert_auto_image(1, image.clone(), &Position::new(0, 0)).unwrap();
        let pos = doc.insert_auto_image(1, image.clone(), &pos).unwrap();
        assert_eq!(pos, Position::new(0, 2));
        assert_eq!(
            doc.to_html(),
            "<p><img src=\"attachment://0123456789abcdef\"><img src=\"attachment://0123456789abcdef\"></p>"
        );
        // 自动添加的 ID 不随复制带走
        let frag = doc.fragment(&Position::new(0, 0), &Position::new(0, 2)).unwrap();
        assert_eq!(
            doc.html(&frag).as_deref(),
            Some("<p><img src=\"attachment://0123456789abcdef\"><img src=\"attachment://0123456789abcdef\"></p>")
        );
        assert_eq!(doc.remove_auto(1), Some(Position::new(0, 0)));
        assert_eq!(doc.to_html(), "<p></p>");

        let mut doc = NoteDoc::from_html("<p>旧内容</p>");
        let pos = doc.insert_auto_image(1, image.clone(), &Position::new(0, 3)).unwrap();
        assert_eq!(
            doc.to_html(),
            "<p>旧内容</p><p><img src=\"attachment://0123456789abcdef\"></p>"
        );
        assert_eq!(pos, Position::new(1, 1));
        doc.remove_auto(1);
        assert_eq!(doc.to_html(), "<p>旧内容</p>");
        let mid = doc.insert_auto_image(1, image, &Position::new(0, 1)).unwrap();
        assert_eq!(mid, Position::new(1, 1));
        doc.remove_auto(1);
        assert_eq!(doc.to_html(), "<p>旧内容</p>");
    }

    #[test]
    fn inserts_html_and_reads_selected_text() {
        let mut doc = NoteDoc::from_html("<p><strong>ab</strong>cd</p>");
        let sel = Selection::caret(Position::new(0, 4));
        let pos = doc
            .insert_html(&sel, "<p>X<strong>Y</strong></p><p>Z</p>")
            .unwrap();
        assert_eq!(pos, Position::new(1, 1));
        assert_eq!(
            doc.to_html(),
            "<p><strong>ab</strong>cdX<strong>Y</strong></p><p>Z</p>"
        );
        assert!(doc.undo());
        let text = doc
            .selected_text(&Position::new(0, 1), &Position::new(0, 3))
            .unwrap();
        assert_eq!(text, "bc");
    }

    #[test]
    fn deleted_media_removed() {
        let mut doc = NoteDoc::from_html(
            "<p>a<img src=\"attachment://0123456789abcdef\">b</p>",
        );
        doc.apply(
            Edit::Replace {
                from: Position::new(0, 1),
                to: Position::new(0, 2),
                text: "",
            },
            true,
        )
        .unwrap();
        assert_eq!(doc.to_html(), "<p>ab</p>");
    }

    #[test]
    fn find_matches_is_case_insensitive_across_paragraphs() {
        let doc = NoteDoc::from_html("<p>Hello <strong>world</strong></p><p>hello again</p>");
        let matches = doc.find_matches("hello");
        assert_eq!(
            matches,
            vec![
                FindMatch { paragraph: 0, start: 0, end: 5 },
                FindMatch { paragraph: 1, start: 0, end: 5 },
            ]
        );
        assert!(doc.find_matches("").is_empty());
        assert!(doc.find_matches("缺失").is_empty());
    }

    #[test]
    fn selection_info_counts_text_images_and_files() {
        let doc = NoteDoc::from_html(
            "<p>ab<img src=\"attachment://0123456789abcdef\">c<span class=\"note-file\" data-file=\"0123456789abcdef\" data-name=\"a.log\">a.log</span></p>",
        );
        let selection = Selection {
            anchor: Position::new(0, 0),
            focus: Position::new(0, 5),
        };
        assert_eq!(doc.selection_info(&selection), (3, 1, 1));
        assert_eq!(doc.selection_info(&Selection::caret(Position::new(0, 1))), (0, 0, 0));
    }

    #[test]
    fn multi_selection_content_and_counts_merge_ranges_and_media() {
        let doc = NoteDoc::from_html(
            "<p>ab<img src=\"attachment://0123456789abcdef\">cd<span class=\"note-file\" data-file=\"1111111111111111\" data-name=\"a.log\">a.log</span></p><p>ef<img src=\"attachment://fedcba9876543210\">gh</p>",
        );
        let ranges = vec![
            (Position::new(0, 0), Position::new(0, 2)),
            (Position::new(1, 0), Position::new(1, 1)),
        ];
        let media = BTreeSet::from([(0, 2), (0, 5), (1, 2)]);
        let selection = Selection {
            anchor: Position::new(0, 0),
            focus: Position::new(0, 2),
        };
        let info = doc.multi_selection_info(
            Some(&selection),
            &[(Position::new(1, 0), Position::new(1, 1))],
            &media,
        );
        assert_eq!(info, (3, 2, 1));

        let (html, text) = doc.multi_content(&ranges, &media).unwrap();
        assert_eq!(text, "ab\ne");
        let img1 = html.find("attachment://0123456789abcdef").unwrap();
        let file = html.find("1111111111111111").unwrap();
        let range2 = html.find("<p>e</p>").unwrap();
        let img2 = html.find("attachment://fedcba9876543210").unwrap();
        assert!(img1 < file && file < range2 && range2 < img2);

        let covered = vec![(Position::new(0, 0), Position::new(0, 3))];
        let (deduped, _) = doc
            .multi_content(&covered, &BTreeSet::from([(0, 2)]))
            .unwrap();
        assert_eq!(deduped.matches("attachment://0123456789abcdef").count(), 1);
    }

    #[test]
    fn delete_multi_removes_ranges_and_media_with_single_undo() {
        let mut doc = NoteDoc::from_html(
            "<p>ab<img src=\"attachment://0123456789abcdef\">cd</p><p>ef<img src=\"attachment://fedcba9876543210\">gh</p>",
        );
        let original = doc.to_html();
        let ranges = vec![
            (Position::new(0, 0), Position::new(0, 2)),
            (Position::new(1, 0), Position::new(1, 1)),
        ];
        let media = BTreeSet::from([(0, 2), (1, 2)]);
        let caret = doc.delete_multi(&ranges, &media).unwrap();
        assert_eq!((caret.paragraph, caret.offset), (0, 0));
        assert_eq!(doc.to_html(), "<p>cd</p><p>fgh</p>");
        assert!(doc.undo());
        assert_eq!(doc.to_html(), original);
    }

    #[test]
    fn ranges_merge_and_exclude_overlap() {
        let merged = merge_ranges(vec![
            (Position::new(0, 2), Position::new(0, 4)),
            (Position::new(0, 0), Position::new(0, 3)),
        ]);
        assert_eq!(
            merged,
            vec![(Position::new(0, 0), Position::new(0, 4))]
        );
        let pieces = exclude_range(
            &[(Position::new(0, 0), Position::new(0, 5))],
            &(Position::new(0, 2), Position::new(0, 3)),
        );
        assert_eq!(
            pieces,
            vec![
                (Position::new(0, 0), Position::new(0, 2)),
                (Position::new(0, 3), Position::new(0, 5)),
            ]
        );
    }

    #[test]
    fn replace_image_src_is_undoable() {
        let mut doc = NoteDoc::from_html("<p><img src=\"attachment://0123456789abcdef\"></p>");
        assert!(doc.replace_image_src(0, 0, "attachment://fedcba9876543210"));
        assert!(doc.to_html().contains("attachment://fedcba9876543210"));
        assert!(doc.undo());
        assert!(doc.to_html().contains("attachment://0123456789abcdef"));
    }

    #[test]
    fn pending_placeholder_backfills_and_removes() {
        let mut doc = NoteDoc::from_html(
            "<p><span class=\"note-file\" data-file=\"pending/paste/1/0\" data-name=\"a.txt\">a.txt</span></p>",
        );
        let image = Media::Image {
            src: "attachment://0123456789abcdef".to_string(),
            alt: String::new(),
        };
        assert!(doc.complete_media_token("pending/paste/1/0", Some(image)));
        assert!(doc.to_html().contains("attachment://0123456789abcdef"));
        assert!(!doc.to_html().contains("pending/"));
        assert!(!doc.complete_media_token("pending/paste/1/0", None));

        let mut auto = NoteDoc::from_html(
            "<p><span class=\"note-file\" data-file=\"pending/9/0\" data-name=\"b.txt\">b.txt</span></p>",
        );
        assert!(auto
            .insert_auto_media(
                9,
                vec![Media::File {
                    file: "pending/9/1".to_string(),
                    name: "c.txt".to_string(),
                    mime: "text/plain".to_string(),
                    size: 1,
                }],
                &Position::new(0, 1),
            )
            .is_some());
        assert!(auto.complete_media_token("pending/9/1", None));
        assert!(!auto.to_html().contains("pending/9/1"));
        assert!(auto.to_html().contains("pending/9/0"));
    }
}
