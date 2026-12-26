use desknote_core::document as shared;

fn check(input: &str) {
    let old = document::NoteDoc::from_html(input);
    let new = shared::NoteDoc::from_html(input);
    assert_eq!(old.full_text(), new.full_text());
    assert_eq!(old.paragraph_count(), new.paragraph_count());
    for n in 0..old.paragraph_count() {
        // These types live in different crates. Compare each parsed cell, including marks.
        assert_eq!(
            format!("{:?}", old.paragraph_cells(n)),
            format!("{:?}", new.paragraph_cells(n))
        );
    }
    assert_eq!(
        format!("{:?}", document::segments_from_html(input)),
        format!("{:?}", shared::segments_from_html(input))
    );
    let canonical = old.to_html();
    assert_eq!(new.to_html(), canonical);
    assert_eq!(adapter::NoteDoc::from_html(input).to_html(), canonical);
    let reopened_old = document::NoteDoc::from_html(&new.to_html());
    let reopened_new = shared::NoteDoc::from_html(&canonical);
    assert_eq!(reopened_old.to_html(), canonical);
    assert_eq!(reopened_new.to_html(), canonical);
}

fn compare_path(path: &std::path::Path) -> usize {
    if path.is_symlink() {
        return 0;
    }
    if path.is_dir() {
        return path
            .read_dir()
            .unwrap()
            .map(|item| compare_path(&item.unwrap().path()))
            .sum();
    }
    if path.is_file()
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("htm") || ext.eq_ignore_ascii_case("html"))
    {
        check(&std::fs::read_to_string(path).unwrap());
        return 1;
    }
    0
}

fn main() {
    let mut count = 0;
    for sample in [
        "",
        "<p></p><p>中文😀e\u{301}<br>下一行</p><p></p>",
        r#"<p><b>粗</b><em>斜</em><u>线</u><s>删</s>&amp;<img src="0123456789abcdef" alt="a&amp;b"></p>"#,
        r#"<p>文<img src="attachment://0123456789abcdef-2">图<span class="note-file" data-file="link-0123456789abcdef" data-name="a&amp;b.pdf" data-mime="application/pdf" data-size="32">a&amp;b.pdf</span></p>"#,
    ] {
        check(sample);
        count += 1;
    }
    for file in std::env::args_os().skip(1) {
        let path = std::path::Path::new(&file);
        if path.join("manifest.json").is_file() && path.join("T08").is_dir() {
            verify_replay(path);
        }
        let found = compare_path(path);
        assert!(found > 0, "no HTML inputs");
        count += found;
    }
    println!("v0.6.13 ↔ desknote-core: {count} documents matched");
}

/// Read-only checks on the synthetic profile, including legacy BOM settings and
/// files that are deliberately absent. Never open the OS default data directory.
fn verify_replay(root: &std::path::Path) {
    use desknote_core::attachments::AttachmentStore;
    use desknote_core::settings::{self, ShortcutAction};
    let data = "home/Library/Application Support/com.desknote.app";
    let profile = AttachmentStore::open(&root.join(data)).unwrap();
    let load = |name: &str| std::fs::read_to_string(root.join(name)).unwrap();
    let doc = shared::NoteDoc::from_html(&load("notes/T02.html"));
    assert_eq!(
        doc.full_text(),
        "说明 A😀e\u{301}图后\n下一行\n\n说明 B中间末尾"
    );
    assert_eq!(doc.image_positions(), vec![(0, 7)]);
    let cards = shared::segments_from_html(&doc.to_html());
    let files: Vec<_> = cards.iter().flat_map(|s| &s.files).collect();
    assert_eq!(files.len(), 2);
    assert_eq!(files[0].name, "报告.pdf");
    assert_eq!(files[1].name, "A&B.log");
    for file in files {
        assert!(profile.resolve_key(&file.file).unwrap().is_file());
    }
    let large = shared::segments_from_html(&load("notes/T05.html"));
    let images: Vec<_> = large.iter().flat_map(|s| &s.images).collect();
    assert_eq!(images.len(), 6);
    for src in images {
        let (_, [w, h]) = profile.load_thumbnail(src, 400, 256).unwrap();
        assert!(w <= 400 && h <= 256 && w > 0 && h > 0);
    }
    let mut long = shared::NoteDoc::from_html(&load("notes/T06.html"));
    assert_eq!(long.paragraph_count(), 2048);
    for _ in 0..105 {
        let at = long.end_position();
        long.apply(
            shared::Edit::Replace {
                from: at.clone(),
                to: at,
                text: "京",
            },
            true,
        )
        .unwrap();
    }
    let latest = long.to_html();
    for _ in 0..100 {
        assert!(long.undo());
    }
    assert!(!long.undo());
    for _ in 0..100 {
        assert!(long.redo());
    }
    assert_eq!(long.to_html(), latest);
    drop(long);

    let custom = root.join("T08").join(data);
    let original = std::fs::read(custom.join("settings.json")).unwrap();
    let mut settings = settings::parse(&original).unwrap();
    assert!(settings::reference_attachments(&settings));
    assert!(
        settings::shortcuts(&settings).contains(&(ShortcutAction::OpenFind, "Ctrl+Shift+F".into()))
    );
    settings::apply(&mut settings, "desknote.deleteOnPaste", Some("on"));
    assert_eq!(settings["legacy.unknown"]["preserve"], true);
    let store = AttachmentStore::open(&custom).unwrap();
    assert_eq!(store.cache_dir(), root.join("T08/自定义 Cache"));
    let linked = shared::segments_from_html(&load("T08/notes/T08-links.html"));
    let refs: Vec<_> = linked.iter().flat_map(|s| &s.files).collect();
    assert_eq!(refs.len(), 2);
    assert!(store.resolve_key(&refs[0].file).unwrap().is_file());
    assert!(store.resolve_key(&refs[1].file).is_none());
    assert!(AttachmentStore::open(&root.join("T08/corrupt")).is_err());
    println!("T02, T05, T06, T08: media, history and both profiles verified");
}
