//! History ordering, retention and delivery planning. The platform sends each step.
use crate::clipboard::{ClipFile, ClipboardSegment};
use std::time::{SystemTime, UNIX_EPOCH};

const LIMIT: usize = 5;
#[derive(Clone, Debug)]
pub struct HistoryEntry {
    pub html: String,
    pub text: String,
    pub preview: String,
    pub images: Vec<String>,
    pub files: Vec<ClipFile>,
    pub segments: Vec<ClipboardSegment>,
    pub at: u64,
}

impl HistoryEntry {
    /// 没有文字、只有图片或文件的复制，egui 不会产生 Paste 事件。
    pub fn media_only(&self) -> bool {
        self.text.is_empty() && (!self.images.is_empty() || !self.files.is_empty())
    }
}

pub fn own_sequence(current: u32, written: u32) -> bool {
    current != 0 && current == written
}

pub fn remember(
    list: &mut Vec<HistoryEntry>,
    html: &str,
    text: &str,
    images: &[String],
    files: &[ClipFile],
    segments: &[ClipboardSegment],
) {
    let preview = if text.trim().is_empty() {
        if !images.is_empty() {
            format!("[{} 张图片]", images.len())
        } else if !files.is_empty() {
            files
                .iter()
                .map(|file| file.name.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        } else {
            String::new()
        }
    } else {
        text.chars().take(120).collect()
    };
    let entry = HistoryEntry {
        html: html.to_string(),
        text: text.to_string(),
        preview,
        images: images.to_vec(),
        files: files.to_vec(),
        segments: segments.to_vec(),
        at: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0),
    };
    list.retain(|item| {
        item.html != entry.html
            || item.text != entry.text
            || item.images != entry.images
            || item.files != entry.files
    });
    list.insert(0, entry);
    list.truncate(LIMIT);
}

pub fn build_steps(entry: &HistoryEntry) -> Vec<ClipboardSegment> {
    let steps = if entry.segments.is_empty() {
        fallback_segments(entry)
    } else {
        entry.segments.clone()
    };
    let steps: Vec<ClipboardSegment> = steps
        .into_iter()
        .filter(|step| !step.html.trim().is_empty() || !step.text.trim().is_empty())
        .collect();
    line_breaks(steps)
}

fn fallback_segments(entry: &HistoryEntry) -> Vec<ClipboardSegment> {
    vec![
        ClipboardSegment {
            html: format!(
                "{}{}",
                images_only_html(&entry.images),
                files_html(&entry.files)
            ),
            images: entry.images.clone(),
            files: entry.files.clone(),
            end: true,
            ..Default::default()
        },
        ClipboardSegment {
            html: strip_media(&entry.html),
            text: entry.text.clone(),
            end: true,
            ..Default::default()
        },
    ]
}

fn images_only_html(images: &[String]) -> String {
    images
        .iter()
        .map(|src| format!("<p><img src=\"{src}\"></p>"))
        .collect()
}

fn files_html(files: &[ClipFile]) -> String {
    files
        .iter()
        .map(|file| {
            format!(
                "<p><span class=\"note-file\">{}</span></p>",
                escape_html(&file.name)
            )
        })
        .collect()
}

fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

// 文字那一步不要再带图片和文件，否则又会被粘一遍
fn strip_media(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;

    loop {
        let next = [("<img", ">"), ("<span class=\"note-file\"", "</span>")]
            .iter()
            .filter_map(|(open, close)| rest.find(open).map(|start| (start, *close)))
            .min_by_key(|(start, _)| *start);

        let Some((start, close)) = next else {
            break;
        };
        out.push_str(&rest[..start]);
        match rest[start..].find(close) {
            Some(end) => rest = &rest[start + end + close.len()..],
            None => return out,
        }
    }

    out.push_str(rest);
    out
}

// 换行正好落在切分点上，任何一段都不带它，目标程序也不会替我们补：
// 行尾的文字段在结尾带上换行；图片/文件段按文件列表投放，只能再单独粘一个换行。
fn line_breaks(steps: Vec<ClipboardSegment>) -> Vec<ClipboardSegment> {
    let last = steps.len().saturating_sub(1);
    let mut planned = Vec::with_capacity(steps.len() * 2);
    for (index, mut step) in steps.into_iter().enumerate() {
        let media = !step.images.is_empty() || !step.files.is_empty();
        if index < last && step.end {
            if media {
                planned.push(step);
                planned.push(ClipboardSegment {
                    text: "\n".to_string(),
                    ..Default::default()
                });
                continue;
            }
            step.text.push('\n');
        }
        planned.push(step);
    }
    planned
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_steps_splits_media_and_text() {
        let entry = HistoryEntry {
            html: "<p>hi</p>".to_string(),
            text: "hi".to_string(),
            preview: "hi".to_string(),
            images: vec!["attachment://0123456789abcdef".to_string()],
            files: vec![],
            segments: vec![],
            at: 0,
        };
        let steps = build_steps(&entry);
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[0].images.len(), 1);
        assert_eq!(steps[1].text, "\n");
        assert_eq!(steps[2].text, "hi");
        let text_only = HistoryEntry {
            images: vec![],
            files: vec![],
            ..entry
        };
        assert_eq!(build_steps(&text_only).len(), 1);
    }

    #[test]
    fn build_steps_uses_document_order_segments() {
        let html = concat!(
            "<p>说明A<img src=\"attachment://0123456789abcdef\">说明B",
            "<span class=\"note-file\" data-file=\"0123456789abcdef-2\" data-name=\"report.log\" data-mime=\"text/plain\" data-size=\"1\">report.log</span>",
            "说明C</p><p>下一段</p>"
        );
        let segments = crate::document::segments_from_html(html);
        assert_eq!(segments.len(), 6);
        assert_eq!(segments[0].text, "说明A");
        assert!(!segments[0].end);
        assert_eq!(segments[1].images.len(), 1);
        assert_eq!(segments[2].text, "说明B");
        assert_eq!(segments[3].files.len(), 1);
        assert!(segments[4].end);
        assert_eq!(segments[4].text, "说明C");
        assert_eq!(segments[5].text, "下一段");
        assert!(segments[5].end);

        let entry = HistoryEntry {
            html: html.to_string(),
            text: "说明A说明B说明C\n下一段".to_string(),
            preview: String::new(),
            images: vec!["attachment://0123456789abcdef".to_string()],
            files: vec![ClipFile {
                name: "report.log".to_string(),
                file: "0123456789abcdef-2".to_string(),
            }],
            segments,
            at: 0,
        };
        let steps = build_steps(&entry);
        assert_eq!(steps.len(), 6);
        assert_eq!(steps[4].text, "说明C\n");
        assert_eq!(steps[5].text, "下一段");
        assert_eq!(steps[0].text, "说明A");
        assert_eq!(steps[1].images.len(), 1);
        assert_eq!(steps[3].files.len(), 1);
    }

    #[test]
    fn own_sequence_requires_nonzero_match() {
        assert!(own_sequence(7, 7));
        assert!(!own_sequence(7, 8));
        assert!(!own_sequence(0, 0));
    }

    #[test]
    fn media_only_detects_pure_media_copy() {
        let base = HistoryEntry {
            html: "<p><img src=\"attachment://0123456789abcdef\"></p>".to_string(),
            text: String::new(),
            preview: String::new(),
            images: vec!["attachment://0123456789abcdef".to_string()],
            files: vec![],
            segments: vec![],
            at: 0,
        };
        assert!(base.media_only());
        let mut with_text = base.clone();
        with_text.text = "说明".to_string();
        assert!(!with_text.media_only());
        let mut empty_media = base.clone();
        empty_media.images.clear();
        assert!(!empty_media.media_only());
        let mut files_only = base;
        files_only.images.clear();
        files_only.files.push(ClipFile {
            name: "a.txt".to_string(),
            file: "0123456789abcdef".to_string(),
        });
        assert!(files_only.media_only());
    }

    #[test]
    fn media_segment_adds_separate_newline_step_before_next_block() {
        let html = "<p><img src=\"attachment://0123456789abcdef\"></p><p>hello</p>";
        let segments = crate::document::segments_from_html(html);
        let entry = HistoryEntry {
            html: html.to_string(),
            text: "hello".to_string(),
            preview: String::new(),
            images: vec!["attachment://0123456789abcdef".to_string()],
            files: vec![],
            segments,
            at: 0,
        };
        let steps = build_steps(&entry);
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[0].images.len(), 1);
        assert_eq!(steps[1].text, "\n");
        assert_eq!(steps[2].text, "hello");
    }

    #[test]
    fn five_newest_unique_copies_are_kept() {
        let mut history = vec![];
        for item in ["a", "b", "c", "d", "e", "f", "c"] {
            remember(&mut history, item, item, &[], &[], &[]);
        }
        let text: Vec<_> = history.iter().map(|e| e.text.as_str()).collect();
        assert_eq!(text, ["c", "f", "e", "d", "b"]);
    }
}
