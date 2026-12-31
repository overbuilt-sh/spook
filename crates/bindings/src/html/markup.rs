//! The text of a document that a server sent:
//! <https://html.spec.whatwg.org/multipage/document-lifecycle.html#loading-a-document>

use crate::embedder::Response;
use spook_encoding::Encoding;
use spook_net::files::{is_picture, is_shown_as_text, is_xml};

/// The source of a document.
#[derive(Clone, Debug)]
pub struct Markup {
    pub text: String,
    pub content_type: String,
    pub encoding: Encoding,
}

impl Default for Markup {
    fn default() -> Self {
        Self { text: String::new(), content_type: "text/html".to_owned(), encoding: Encoding::Utf8 }
    }
}

/// The document that a response is shown as.
pub fn read(response: &Response) -> Markup {
    read_inside(response, None)
}

/// The same inside of a document of its origin, which has its encoding from
/// there if nothing says what it is.
pub fn read_inside(response: &Response, around: Option<Encoding>) -> Markup {
    let kind = response.mime_type();
    if is_xml(&kind) {
        let (text, encoding) = spook_html::decode_xml(&response.body, response.charset().as_deref());
        return Markup { text, content_type: kind, encoding };
    }
    let encoding = encoding_of(response, around);
    let text = spook_encoding::decode(&response.body, encoding);
    let text = match kind.as_str() {
        "" | "text/html" => text,
        kind if is_shown_as_text(kind) => {
            let text = format!("<pre>\n{}</pre>", escape(&text));
            return Markup { text, content_type: kind.to_owned(), encoding };
        }
        kind if is_picture(kind) => format!(
            "<style>body{{margin:0;min-height:100vh;display:flex;background:#16161a}}\
             img{{margin:auto;max-width:100%}}</style><img src=\"{}\">",
            escape(response.url.as_str())
        ),
        kind => format!("<p>Spook can’t show this kind of file yet ({}).", escape(kind)),
    };
    Markup { text, encoding, ..Markup::default() }
}

pub(super) fn encoding_of(response: &Response, around: Option<Encoding>) -> Encoding {
    let declared = response.charset();
    let found = if matches!(response.mime_type().as_str(), "" | "text/html") {
        spook_html::encoding(&response.body, declared.as_deref())
    } else {
        declared.as_deref().and_then(Encoding::from_label)
    };
    // The web relies on pages that forgot to say so not being UTF-8. Nobody
    // can say so for files.
    let is_utf8 = || {
        let is_new = response.url.scheme() == "file" || response.mime_type() == "application/json";
        is_new && std::str::from_utf8(&response.body).is_ok()
    };
    let usual = around.unwrap_or(Encoding::WINDOWS_1252);
    found.unwrap_or_else(|| if is_utf8() { Encoding::Utf8 } else { usual })
}

/// The encoding of a page of which only the start is there, once that is
/// enough to tell.
pub fn encoding_so_far(response: &Response, is_complete: bool) -> Option<Encoding> {
    let bytes = response.body.as_slice();
    if let Some((encoding, _)) = spook_encoding::sniff(bytes) {
        return Some(encoding);
    }
    if is_complete {
        return Some(encoding_of(response, None));
    }
    // Only a possible byte order mark can override a transport charset.
    if matches!(bytes, [] | [0xef | 0xfe | 0xff] | [0xef, 0xbb]) {
        return None;
    }
    if response.mime_type() == "text/plain" {
        // Plain text has no in-band encoding declarations.
        return Some(encoding_of(response, None));
    }
    let declared = response.charset().as_deref().and_then(Encoding::from_label);
    declared
        .or_else(|| spook_html::meta_encoding(bytes))
        .or_else(|| spook_html::is_encoding_settled(bytes).then(|| encoding_of(response, None)))
}

#[test]
fn short_documents_wait_only_for_uncertain_encodings() {
    let url = spook_net::Url::parse("https://example.org/").unwrap();
    let early =
        |kind, bytes: &[u8]| encoding_so_far(&Response::found(url.clone(), kind, bytes.to_vec()), false);
    let html = "text/html;charset=windows-1252";
    assert_eq!(early(html, b"a"), Some(Encoding::WINDOWS_1252));
    assert_eq!(early(html, b"\xef\xbb"), None);
    assert_eq!(early(html, b"\xef\xbb\xbf"), Some(Encoding::Utf8));
    assert_eq!(early("text/plain", b"\xff"), None);
    assert_eq!(early("text/plain", b"\xff\xfe"), Some(Encoding::Utf16Le));
    assert_eq!(early("text/plain", b"<meta charset=utf-8>"), Some(Encoding::WINDOWS_1252));
    assert_eq!(early("text/html", b"<meta charset=utf-8 title='>"), None);
    assert_eq!(early("text/html", b"<meta charset=utf-8>"), Some(Encoding::Utf8));
    assert_eq!(early("text/html", b"<p>still undecided"), None);
}

pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;")
}
