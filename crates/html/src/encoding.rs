//! <https://html.spec.whatwg.org/multipage/parsing.html#determining-the-character-encoding>
//!
//! Supports UTF-8, UTF-16 and windows-1252. Anything else is read as UTF-8 if
//! it is valid, and as windows-1252 if not.

use crate::character_references::C1;

/// Decodes a document. `declared` is the charset from the HTTP headers.
pub fn decode(bytes: &[u8], declared: Option<&str>) -> String {
    if let Some(rest) = bytes.strip_prefix(b"\xEF\xBB\xBF") {
        return String::from_utf8_lossy(rest).into_owned();
    }
    if let Some(rest) = bytes.strip_prefix(b"\xFF\xFE") {
        return utf16(rest, u16::from_le_bytes);
    }
    if let Some(rest) = bytes.strip_prefix(b"\xFE\xFF") {
        return utf16(rest, u16::from_be_bytes);
    }
    let label = declared.map(str::to_owned).or_else(|| prescan(bytes));
    match label.map(|l| l.trim().to_ascii_lowercase()).as_deref() {
        Some("utf-8" | "utf8") => String::from_utf8_lossy(bytes).into_owned(),
        Some("utf-16" | "utf-16le") if declared.is_some() => utf16(bytes, u16::from_le_bytes),
        Some("utf-16be") if declared.is_some() => utf16(bytes, u16::from_be_bytes),
        Some("windows-1252" | "iso-8859-1" | "latin1" | "us-ascii" | "ascii") => windows_1252(bytes),
        _ => match std::str::from_utf8(bytes) {
            Ok(text) => text.to_owned(),
            Err(_) => windows_1252(bytes),
        },
    }
}

/// Looks for a `charset` in a `<meta>` near the start of the document.
fn prescan(bytes: &[u8]) -> Option<String> {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(1024)]).to_ascii_lowercase();
    head.match_indices("<meta").find_map(|(at, _)| {
        let tag = head[at..].split('>').next()?;
        let value = tag.split_once("charset")?.1.trim_start().strip_prefix('=')?;
        let value = value.trim_start().trim_start_matches(['"', '\'']);
        let end = value
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ';' | '/'))
            .unwrap_or(value.len());
        (end > 0).then(|| value[..end].to_owned())
    })
}

fn utf16(bytes: &[u8], unit: fn([u8; 2]) -> u16) -> String {
    let units = bytes.as_chunks::<2>().0.iter().map(|pair| unit(*pair));
    char::decode_utf16(units).map(|c| c.unwrap_or('\u{FFFD}')).collect()
}

fn windows_1252(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| match b {
            0x80..=0x9F => char::from_u32(C1[usize::from(b - 0x80)]).unwrap_or('\u{FFFD}'),
            _ => char::from(*b),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::decode;

    #[test]
    fn encodings() {
        assert_eq!(decode("é👻".as_bytes(), None), "é👻");
        assert_eq!(decode(b"caf\xe9 \x93x\x94", None), "café “x”");
        assert_eq!(decode(b"\xff\xfeh\0i\0", None), "hi");
        assert_eq!(decode("é".as_bytes(), Some("ISO-8859-1")), "Ã©");
        assert_eq!(decode("<meta charset='latin1'>é".as_bytes(), None), "<meta charset='latin1'>Ã©");
        assert_eq!(decode(b"\xff", Some("utf-8")), "\u{fffd}");
    }
}
