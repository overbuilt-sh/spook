//! <https://html.spec.whatwg.org/multipage/parsing.html#determining-the-character-encoding>

use spook_encoding::Encoding;

/// How much of a document is searched for its encoding.
const SEARCHED: usize = 1024;

/// The encoding of a document, unless nothing tells. `declared` is the charset
/// from the HTTP headers.
pub fn encoding(bytes: &[u8], declared: Option<&str>) -> Option<Encoding> {
    let start = &bytes[..bytes.len().min(SEARCHED)];
    spook_encoding::sniff(bytes)
        .map(|(encoding, _)| encoding)
        .or_else(|| declared.and_then(Encoding::from_label))
        .or_else(|| prescan(start).map(|(encoding, _)| encoding))
        .or_else(|| xml_declaration(start))
}

/// Decodes an XML document.
pub fn decode_xml(bytes: &[u8], declared: Option<&str>) -> (String, Encoding) {
    let start = &bytes[..bytes.len().min(SEARCHED)];
    let encoding = spook_encoding::sniff(bytes)
        .map(|(encoding, _)| encoding)
        .or_else(|| declared.and_then(Encoding::from_label))
        .or_else(|| xml_declaration(start))
        .unwrap_or_default();
    (spook_encoding::decode(bytes, encoding), encoding)
}

/// What a declaration in ASCII can mean, as it could not be read otherwise.
fn declared_inside(label: &str) -> Option<Encoding> {
    Some(match Encoding::from_label(label)? {
        Encoding::Utf16Le | Encoding::Utf16Be => Encoding::Utf8,
        Encoding::UserDefined => Encoding::WINDOWS_1252,
        encoding => encoding,
    })
}

/// <https://html.spec.whatwg.org/multipage/parsing.html#concept-get-xml-encoding-when-sniffing>
fn xml_declaration(bytes: &[u8]) -> Option<Encoding> {
    let rest = bytes.strip_prefix(b"<?xml")?;
    let declaration = &rest[..rest.iter().position(|b| *b == b'>')?];
    let at = declaration.windows(8).position(|word| word == b"encoding")?;
    let value = declaration[at + 8..].trim_ascii_start().strip_prefix(b"=")?.trim_ascii_start();
    let (quote, value) = value.split_first().filter(|(quote, _)| matches!(quote, b'"' | b'\''))?;
    let label = &value[..value.iter().position(|b| b == quote)?];
    declared_inside(std::str::from_utf8(label).ok()?)
}

/// A declaration that cannot change when more bytes arrive. At EOF the
/// ordinary prescan also accepts labels in an unfinished tag.
pub fn meta_encoding(bytes: &[u8]) -> Option<Encoding> {
    let start = &bytes[..bytes.len().min(SEARCHED)];
    let (encoding, closed) = prescan(start)?;
    closed.then_some(encoding)
}

/// <https://html.spec.whatwg.org/multipage/parsing.html#prescan-a-byte-stream-to-determine-its-encoding>
fn prescan(mut bytes: &[u8]) -> Option<(Encoding, bool)> {
    while !bytes.is_empty() {
        let after = |name: &[u8]| {
            let is_there = bytes.len() > name.len()
                && bytes[..name.len()].eq_ignore_ascii_case(name)
                && matches!(bytes[name.len()], b' ' | b'\t' | b'\n' | b'\r' | 12 | b'/');
            is_there.then(|| &bytes[name.len()..])
        };
        if bytes.starts_with(b"<!--") {
            // The dashes at the start may also be those of the end.
            bytes = &bytes[2..];
            let end = bytes.windows(3).position(|end| end == b"-->")?;
            bytes = &bytes[end + 3..];
        } else if let Some(rest) = after(b"<meta") {
            bytes = rest;
            if let Some(encoding) = meta(&mut bytes) {
                return Some((encoding, bytes.starts_with(b">")));
            }
        } else if matches!(bytes, [b'<', b'a'..=b'z' | b'A'..=b'Z', ..])
            || matches!(bytes, [b'<', b'/', b'a'..=b'z' | b'A'..=b'Z', ..])
        {
            let end = bytes.iter().position(|b| b.is_ascii_whitespace() || *b == b'>')?;
            bytes = &bytes[end..];
            while attribute(&mut bytes).is_some() {}
        } else if matches!(bytes, [b'<', b'!' | b'/' | b'?', ..]) {
            bytes = &bytes[bytes.iter().position(|b| *b == b'>')?..];
        } else {
            bytes = &bytes[1..];
        }
    }
    None
}

/// What the attributes of a `<meta>` say.
fn meta(bytes: &mut &[u8]) -> Option<Encoding> {
    let mut seen: Vec<String> = Vec::new();
    let (mut is_pragma, mut needs_pragma, mut encoding) = (false, false, None);
    while let Some((name, value)) = attribute(bytes) {
        if seen.contains(&name) {
            continue;
        }
        match name.as_str() {
            "http-equiv" => is_pragma |= value == "content-type",
            "content" if encoding.is_none() => {
                if let Some(label) = charset(&value) {
                    encoding = Some(declared_inside(label));
                    needs_pragma = true;
                }
            }
            "charset" => {
                encoding = Some(declared_inside(&value));
                needs_pragma = false;
            }
            _ => {}
        }
        seen.push(name);
    }
    encoding.flatten().filter(|_| is_pragma || !needs_pragma)
}

/// <https://html.spec.whatwg.org/multipage/urls-and-fetching.html#extracting-character-encodings-from-meta-elements>
fn charset(content: &str) -> Option<&str> {
    let mut rest = content;
    loop {
        rest = rest[rest.find("charset")? + 7..].trim_ascii_start();
        if let Some(value) = rest.strip_prefix('=') {
            let value = value.trim_ascii_start();
            return match value.chars().next()? {
                quote @ ('"' | '\'') => value[1..].split_once(quote).map(|(label, _)| label),
                _ => value.split(|c: char| c.is_ascii_whitespace() || c == ';').next(),
            };
        }
    }
}

/// The next attribute of a tag, in small letters. Leaves the end of the tag.
/// <https://html.spec.whatwg.org/multipage/parsing.html#concept-get-attributes-when-sniffing>
fn attribute(bytes: &mut &[u8]) -> Option<(String, String)> {
    let text = |bytes: &[u8]| bytes.iter().map(|b| char::from(b.to_ascii_lowercase())).collect::<String>();
    let mut take = |ends: &dyn Fn(u8) -> bool| {
        let (taken, rest) = bytes.split_at(bytes.iter().position(|b| ends(*b)).unwrap_or(bytes.len()));
        *bytes = rest;
        (taken, rest.first().copied())
    };
    let is_space = |b: u8| b.is_ascii_whitespace();
    let (_, next) = take(&|b| !is_space(b) && b != b'/');
    if next? == b'>' {
        return None;
    }
    let (name, _) = take(&|b| is_space(b) || matches!(b, b'/' | b'>' | b'='));
    let (_, next) = take(&|b| !is_space(b));
    if next != Some(b'=') {
        return Some((text(name), String::new()));
    }
    take(&|b| b != b'=');
    let (_, next) = take(&|b| !is_space(b));
    let value = match next {
        Some(quote @ (b'"' | b'\'')) => {
            let rest = &bytes[1..];
            let end = rest.iter().position(|b| *b == quote)?;
            *bytes = &rest[end + 1..];
            &rest[..end]
        }
        _ => take(&|b| is_space(b) || b == b'>').0,
    };
    Some((text(name), text(value)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documents_tell_their_encoding() {
        for (markup, name) in [
            ("<meta charset='latin1'>", Some("windows-1252")),
            (
                "<!-- <meta charset=big5> --><META content='text/html; charset=\"koi8-r\"' http-equiv=Content-Type>",
                Some("KOI8-R"),
            ),
            ("<meta content='text/html; charset=koi8-r'>", None),
            ("<!--><a title='<meta charset=big5>'><meta/charset = utf-16>", Some("UTF-8")),
            ("<metadata charset=big5><meta name=charset content=x><p charset=big5>", None),
            ("<meta charset=nothing><meta charset=euc-jp", Some("EUC-JP")),
            ("<?xml version='1.0' encoding='gbk'?><p>", Some("GBK")),
            ("\u{FEFF}<meta charset=big5>", Some("UTF-8")),
            ("<meta charset=\"big5", None),
            ("<", None),
        ] {
            assert_eq!(encoding(markup.as_bytes(), None).map(Encoding::name), name, "{markup}");
        }
        assert_eq!(encoding(b"<meta charset=big5>", Some("latin1")), Some(Encoding::WINDOWS_1252));
        assert_eq!(encoding(b"\xFF\xFEh\0", Some("latin1")), Some(Encoding::Utf16Le));
        assert_eq!(
            decode_xml(b"<?xml version='1.0' encoding=\"latin1\"?><a>\xE9</a>", None).0.chars().rev().nth(4),
            Some('é')
        );
    }
}
