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
        let found = compare_path(std::path::Path::new(&file));
        assert!(found > 0, "no HTML inputs");
        count += found;
    }
    println!("v0.6.13 ↔ desknote-core: {count} documents matched");
}
