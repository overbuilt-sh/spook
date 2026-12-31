//! Pictures in the clipboard of macOS, together with the text and markup that
//! belong to them. For text alone there are ways that all systems have.

use objc2::rc::Retained;
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSPasteboard, NSPasteboardType, NSPasteboardTypeFileURL,
    NSPasteboardTypeHTML, NSPasteboardTypePNG, NSPasteboardTypeString, NSPasteboardTypeTIFF,
};
use objc2_foundation::{NSData, NSDictionary, NSString};
use spook_engine::ClipItem;

/// Pages do not get larger ones, so those are not even copied from there.
const MOST_PICTURE: usize = 64 << 20;
/// The same for those of other types, which are larger as nothing packs them.
const MOST_OTHER: usize = 256 << 20;

/// What else a picture can be if there is no PNG. These names have no constants.
const OTHERS: [&str; 4] = ["public.jpeg", "public.heic", "org.webmproject.webp", "com.compuserve.gif"];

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
    let file = board.dataForType(png).or_else(|| other_picture(board));
    let file = file.filter(|file| file.len() <= MOST_PICTURE);
    ClipItem { text: words(text), html: words(html), png: file.map(|file| file.to_vec()) }
}

/// A PNG of a picture that only has another type, as pages expect nothing else.
/// Some programs only copy TIFF, and what comes from a phone is a photo.
#[allow(unsafe_code)]
fn other_picture(board: &NSPasteboard) -> Option<Retained<NSData>> {
    // SAFETY: AppKit has these constants from its start to its end.
    let (tiff, address) = unsafe { (NSPasteboardTypeTIFF, NSPasteboardTypeFileURL) };
    // With a file there is only its icon.
    if board.stringForType(address).is_some() {
        return None;
    }
    let others = OTHERS.iter().find_map(|kind| board.dataForType(&NSString::from_str(kind)));
    let file = others.or_else(|| board.dataForType(tiff)).filter(|file| file.len() <= MOST_OTHER)?;
    let picture = NSBitmapImageRep::imageRepWithData(&file)?;
    // SAFETY: there are no properties that could have a wrong type.
    unsafe { picture.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new()) }
}

#[cfg(test)]
mod tests {
    use super::{put, take};
    use objc2_app_kit::{NSBitmapImageRep, NSPasteboard};
    use objc2_foundation::{NSData, NSString};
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

    #[test]
    fn pictures_of_other_types_become_png() {
        let mut png = Vec::new();
        let mut encoder = png::Encoder::new(&mut png, 3, 2);
        encoder.set_color(png::ColorType::Rgba);
        encoder.write_header().unwrap().write_image_data(&[200; 24]).unwrap();
        let picture = NSBitmapImageRep::imageRepWithData(&NSData::with_bytes(&png)).unwrap();
        let tiff = picture.TIFFRepresentation().unwrap();
        for with_file in [false, true] {
            let board = NSPasteboard::pasteboardWithUniqueName();
            board.clearContents();
            assert!(board.setData_forType(Some(&tiff), &NSString::from_str("public.tiff")));
            if with_file {
                let address = NSString::from_str("file:///nowhere/a.pdf");
                assert!(board.setString_forType(&address, &NSString::from_str("public.file-url")));
                assert_eq!(take(&board).png, None);
                continue;
            }
            let found = take(&board).png.unwrap();
            assert!(found.starts_with(b"\x89PNG"));
            assert_eq!(found[16..24], [0, 0, 0, 3, 0, 0, 0, 2]);
        }
        let board = NSPasteboard::pasteboardWithUniqueName();
        board.clearContents();
        let broken = NSData::with_bytes(b"not a picture");
        assert!(board.setData_forType(Some(&broken), &NSString::from_str("public.jpeg")));
        assert_eq!(take(&board).png, None);
    }
}
