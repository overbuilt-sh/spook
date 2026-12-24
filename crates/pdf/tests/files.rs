//! What is in the files that pages become.

use spook_engine::Page;
use spook_pdf::Writer;

/// A page as a file, in which only the streams are compressed.
fn file(html: &str) -> String {
    let mut page = Page::new(400.0, 300.0);
    page.load_html(html, None);
    let sheets = page.print([816.0, 1056.0]);
    let mut writer = Writer::new(page.rasterizer(), page.title());
    sheets.iter().for_each(|sheet| writer.add(sheet.size, &sheet.list));
    let bytes = writer.finish().unwrap();
    assert!(bytes.starts_with(b"%PDF-") && bytes.trim_ascii_end().ends_with(b"%%EOF"));
    String::from_utf8_lossy(&bytes).into_owned()
}

fn count(file: &str, what: &str) -> usize {
    file.matches(what).count()
}

#[test]
fn text_stays_text() {
    let file = file("<title>Name</title><p>Words, <b>bold</b> ones too");
    assert!(file.contains("/ToUnicode") && file.contains("/FontDescriptor"));
    assert!(file.contains("(Name)"));
    assert_eq!(count(&file, "/Subtype /Image"), 0);
}

#[test]
fn sheets_become_pages() {
    let file = file("<p>One<p style='break-before:page'>Two<p style='break-before:page'>Three");
    assert!(file.contains("/Count 3"));
    // Paper of the size Letter, in points.
    assert_eq!(count(&file, "/MediaBox [0 0 612 792]"), 3);
}

#[test]
fn shapes_stay_shapes() {
    let file = file(
        "<div style='border:3px dashed red;border-radius:9px;height:50px;opacity:.5;
            background:linear-gradient(red, blue);box-shadow:4px 4px 0 teal'></div>
        <svg width=90 height=90><circle cx=40 cy=40 r=30 fill=red stroke=blue stroke-dasharray='4 2'/></svg>",
    );
    assert_eq!(count(&file, "/Subtype /Image"), 0);
    assert!(file.contains("/ShadingType 2"));
}

#[test]
fn what_pdf_cannot_say_becomes_a_picture() {
    for style in ["filter:blur(3px)", "box-shadow:0 0 9px red", "background:conic-gradient(red, blue)"] {
        let file = file(&format!("<div style='width:50px;height:50px;background:teal;{style}'></div>"));
        assert!(count(&file, "/Subtype /Image") > 0, "{style}");
    }
}

#[test]
fn nothing_is_a_page_too() {
    assert!(file("").contains("/Count 1"));
}
