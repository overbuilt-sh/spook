//! Pictures in the clipboard of macOS, together with the text and markup that
//! belong to them. For text alone there are ways that all systems have.

use objc2::rc::Retained;
use objc2_app_kit::{
    NSPasteboard, NSPasteboardType, NSPasteboardTypeHTML, NSPasteboardTypePNG, NSPasteboardTypeString,
};
use objc2_foundation::{NSData, NSString};
use spook_engine::ClipItem;

/// Pages do not get larger ones, so those are not even copied from there.
const MOST_PICTURE: usize = 64 << 20;

/// The types of text, markup and pictures.
#[allow(unsafe_code)]
fn types() -> [&'static NSPasteboardType; 3] {
    // SAFETY: AppKit has these constants from its start to its end.
    unsafe { [NSPasteboardTypeString, NSPasteboardTypeHTML, NSPasteboardTypePNG] }
}

/// Puts all of it into the clipboard, in place of what is there. Returns false
/// if the system does not take a part.
pub fn put_clip_item(item: &ClipItem) -> bool {
    put(&NSPasteboard::generalPasteboard(), item)
}

/// What is in the clipboard, as far as pages can read it.
pub fn clip_item() -> ClipItem {
    take(&NSPasteboard::generalPasteboard())
}

fn put(board: &NSPasteboard, item: &ClipItem) -> bool {
    let [text, html, png] = types();
    board.clearContents();
    let put_text = |words: &str, kind| board.setString_forType(&NSString::from_str(words), kind);
    // Without this, programs read markup as if it was in an old encoding.
    let marked = item.html.as_ref().map(|html| {
        format!(
            "<html><head><meta http-equiv=\"content-type\" content=\"text/html; charset=utf-8\"></head>\
             <body>{html}</body></html>"
        )
    });
    // Each of them is tried, whatever becomes of the others.
    let has_png =
        item.png.as_ref().is_none_or(|file| board.setData_forType(Some(&NSData::with_bytes(file)), png));
    let has_html = marked.is_none_or(|marked| put_text(&marked, html));
    let has_text = item.text.as_ref().is_none_or(|words| put_text(words, text));
    has_png && has_html && has_text
}

fn take(board: &NSPasteboard) -> ClipItem {
    let [text, html, png] = types();
    let words = |kind| board.stringForType(kind).map(|words: Retained<NSString>| words.to_string());
    let file = board.dataForType(png).filter(|file| file.len() <= MOST_PICTURE);
    ClipItem { text: words(text), html: words(html), png: file.map(|file| file.to_vec()) }
}

#[cfg(test)]
mod tests {
    use super::{put, take};
    use objc2_app_kit::NSPasteboard;
    use spook_engine::ClipItem;

    #[test]
    fn a_picture_is_there_together_with_its_text_and_markup() {
        // Not the one of the user.
        let board = NSPasteboard::pasteboardWithUniqueName();
        let png = Some(b"\x89PNG\r\n\x1a\n".to_vec());
        let item = ClipItem { text: Some("dots".into()), html: Some("<b>é</b>".into()), png: png.clone() };
        assert!(put(&board, &item));
        let found = take(&board);
        assert_eq!((found.text.as_deref(), found.png), (Some("dots"), png.clone()));
        assert!(found.html.unwrap().contains("<body><b>é</b></body>"));
        // Nothing of it stays when there is something else.
        assert!(put(&board, &ClipItem { png: png.clone(), ..ClipItem::default() }));
        assert_eq!(take(&board), ClipItem { png, ..ClipItem::default() });
    }
}
