//! <https://html.spec.whatwg.org/multipage/parsing.html#determining-the-character-encoding>

use crate::tokenizer::{ContentModel, Token, Tokenizer};
use spook_dom::Attribute;
use spook_encoding::Encoding;

/// How much at the start of a document can tell its encoding anywhere.
const START: usize = 1024;
/// How much is searched as long as the head goes on.
const SEARCHED: usize = 1 << 16;

/// The encoding of a document, unless nothing tells. `declared` is the charset
/// from the HTTP headers.
pub fn encoding(bytes: &[u8], declared: Option<&str>) -> Option<Encoding> {
    let inside = || match self::declared(bytes, true) {
        Declared::Found(encoding) => Some(encoding),
        Declared::Nothing | Declared::Unfinished => None,
    };
    spook_encoding::sniff(bytes)
        .map(|(encoding, _)| encoding)
        .or_else(|| declared.and_then(Encoding::from_label))
        .or_else(inside)
}

/// Decodes an XML document.
pub fn decode_xml(bytes: &[u8], declared: Option<&str>) -> (String, Encoding) {
    let start = &bytes[..bytes.len().min(START)];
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
    // Control characters count as space here, but none may be in the label.
    let is_space = |byte: &u8| *byte <= b' ';
    let trimmed = |bytes: &[u8]| bytes.iter().take_while(|byte| is_space(byte)).count();
    let value = &declaration[at + 8..];
    let value = value[trimmed(value)..].strip_prefix(b"=")?;
    let value = &value[trimmed(value)..];
    let (quote, value) = value.split_first().filter(|(quote, _)| matches!(quote, b'"' | b'\''))?;
    let label = &value[..value.iter().position(|b| b == quote)?];
    if label.iter().any(is_space) {
        return None;
    }
    declared_inside(std::str::from_utf8(label).ok()?)
}

/// What the start of a document says about its encoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Declared {
    Found(Encoding),
    Nothing,
    /// That depends on bytes still to come.
    Unfinished,
}

/// What a `<meta>` says goes before what an XML declaration does. One in UTF-16
/// can only be read as such, so that goes before both:
/// <https://html.spec.whatwg.org/multipage/parsing.html#prescan-a-byte-stream-to-determine-its-encoding>
pub fn declared(bytes: &[u8], is_complete: bool) -> Declared {
    if bytes.starts_with(b"<\0?\0x\0") {
        return Declared::Found(Encoding::Utf16Le);
    }
    if bytes.starts_with(b"\0<\0?\0x") {
        return Declared::Found(Encoding::Utf16Be);
    }
    match declared_by_meta(bytes, is_complete) {
        Declared::Nothing => {
            let start = &bytes[..bytes.len().min(SEARCHED)];
            xml_declaration(start).map_or(Declared::Nothing, Declared::Found)
        }
        found => found,
    }
}

/// Declarations count anywhere at the start of a document, and further on only
/// in its head. No other text that looks like one does, as in scripts:
/// <https://github.com/whatwg/html/issues/6962>
fn declared_by_meta(bytes: &[u8], is_complete: bool) -> Declared {
    let is_complete = is_complete || bytes.len() >= SEARCHED;
    // Places in this text are those of the bytes.
    let mut text: String = bytes
        .iter()
        .take(SEARCHED)
        .map(|byte| match *byte {
            b'\r' => '\n',
            0x80.. => '\x7f',
            byte => char::from(byte),
        })
        .collect();
    if is_complete {
        // A tag that the end cuts off counts too.
        text.push('>');
    }
    let mut tokenizer = Tokenizer::new(&text);
    if !is_complete {
        tokenizer.keep_open();
    }
    let (mut in_head, mut is_raw) = (true, false);
    // An element whose content is not part of the head.
    let mut aside: Option<String> = None;
    loop {
        let is_start = tokenizer.position() < START;
        let Some(token) = tokenizer.next_token() else { return Declared::Unfinished };
        if !in_head && !is_start {
            return Declared::Nothing;
        }
        match token {
            Token::StartTag { name, attributes, self_closing } => {
                if name == "meta"
                    && (is_start || aside.is_none())
                    && let Some(encoding) = meta(&attributes)
                {
                    return Declared::Found(encoding);
                }
                in_head &= aside.is_some() || is_of_head(&name);
                let model = match name.as_str() {
                    "plaintext" => return Declared::Nothing,
                    "svg" | "math" => {
                        tokenizer.in_foreign_content |= !self_closing;
                        continue;
                    }
                    "noscript" | "template" => {
                        aside = aside.or(Some(name));
                        continue;
                    }
                    "script" => ContentModel::Script,
                    "title" | "textarea" => ContentModel::RcData(Some(name)),
                    "style" | "xmp" | "iframe" | "noembed" | "noframes" => ContentModel::RawText(name),
                    _ => continue,
                };
                if !tokenizer.in_foreign_content {
                    tokenizer.set_content_model(model);
                    is_raw = true;
                }
            }
            Token::EndTag(name) => {
                is_raw = false;
                if aside.as_ref() == Some(&name) {
                    aside = None;
                }
                if matches!(name.as_str(), "svg" | "math") {
                    tokenizer.in_foreign_content = false;
                }
                in_head &= aside.is_some() || !matches!(name.as_str(), "head" | "body" | "html" | "br");
            }
            Token::Text(text) => in_head &= is_raw || aside.is_some() || text.trim_ascii().is_empty(),
            Token::Eof => return Declared::Nothing,
            Token::Doctype(_) | Token::Comment(_) | Token::ProcessingInstruction(..) => {}
        }
    }
}

/// Whether the head goes on after the start of an element.
fn is_of_head(name: &str) -> bool {
    matches!(
        name,
        "html"
            | "head"
            | "base"
            | "basefont"
            | "bgsound"
            | "link"
            | "meta"
            | "noframes"
            | "noscript"
            | "script"
            | "style"
            | "template"
            | "title"
    )
}

/// What the attributes of a `<meta>` say.
fn meta(attributes: &[Attribute]) -> Option<Encoding> {
    let value = |name: &str| attributes.iter().find(|a| a.name == name).map(|a| a.value.to_ascii_lowercase());
    if let Some(label) = value("charset") {
        return declared_inside(&label);
    }
    value("http-equiv").filter(|kind| kind == "content-type")?;
    declared_inside(charset(&value("content")?)?)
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
            ("<?xml encoding\u{1}=\0'gbk'?><p>", Some("GBK")),
            ("<?xml encoding='\u{1}gbk'?><p>", None),
            ("<?xml encoding=' gbk'?><p>", None),
            ("<?xml encoding='gbk'?><meta charset=big5>", Some("Big5")),
            ("<\0?\0x\0<meta charset=big5>", Some("UTF-16LE")),
            ("\0<\0?\0x<meta charset=big5>", Some("UTF-16BE")),
            ("<\0?\0x<meta charset=big5>", Some("Big5")),
            ("\u{FEFF}<meta charset=big5>", Some("UTF-8")),
            ("<meta charset=\"big5", None),
            ("<", None),
        ] {
            assert_eq!(encoding(markup.as_bytes(), None).map(Encoding::name), name, "{markup}");
        }
        assert_eq!(encoding(b"<meta charset=big5>", Some("latin1")), Some(Encoding::WINDOWS_1252));
        assert_eq!(encoding(b"<\0?\0x\0", Some("latin1")), Some(Encoding::WINDOWS_1252));
        let long = format!("<?xml {}encoding='gbk'?><p>", " ".repeat(START));
        assert_eq!(encoding(long.as_bytes(), None).map(Encoding::name), Some("GBK"));
        assert_eq!(encoding(b"\xFF\xFEh\0", Some("latin1")), Some(Encoding::Utf16Le));
        assert_eq!(
            decode_xml(b"<?xml version='1.0' encoding=\"latin1\"?><a>\xE9</a>", None).0.chars().rev().nth(4),
            Some('é')
        );
    }

    #[test]
    fn declarations_count_at_the_start_and_in_the_head() {
        const META: &str = "<meta charset=windows-1251>";
        let far = "\n".repeat(START);
        for (before, is_found) in [
            ("<title>".to_owned(), false),
            ("<style>".to_owned(), false),
            ("<script>'</b>'".to_owned(), false),
            ("<script></script>".to_owned(), true),
            ("<object>".to_owned(), true),
            ("<template>".to_owned(), true),
            ("</head>".to_owned(), true),
            ("<svg>".to_owned(), true),
            ("<svg><![CDATA[>".to_owned(), false),
            (far.clone(), true),
            (format!("<title>\u{e9}</title>{far}"), true),
            (format!("<noscript><img></noscript>{far}"), true),
            (format!("<noscript>{far}"), false),
            (format!("<template>{far}"), false),
            (format!("<b>{far}"), false),
            (format!("a{far}"), false),
            (format!("</head>{far}"), false),
            // Both characters of a line end count.
            (format!("</head>{}", "\r\n".repeat(508)), true),
            (format!("</head>{}\n", "\r\n".repeat(508)), false),
        ] {
            let found = encoding(format!("{before}{META}").as_bytes(), None).map(Encoding::name);
            assert_eq!(found, is_found.then_some("windows-1251"), "{:?}", before.trim_end());
        }
        assert_eq!(encoding(b"<meta charset='&#119;indows-1251'>", None).unwrap().name(), "windows-1251");
        for (start, is_enough) in [
            ("<title>a</title>".to_owned(), false),
            ("<body>a".to_owned(), false),
            (far.clone(), false),
            (format!("<script>{far}"), false),
            (format!("<body>{far}<p>"), true),
            (" ".repeat(SEARCHED), true),
        ] {
            let is_told = declared(start.as_bytes(), false) != Declared::Unfinished;
            assert_eq!(is_told, is_enough, "{:?}", start.trim_end());
        }
    }
}
