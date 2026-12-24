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

fn encoding_of(response: &Response, around: Option<Encoding>) -> Encoding {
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
    const SEARCHED: usize = 1024;
    let is_enough = is_complete
        || response.body.len() >= SEARCHED
        // Only a mark at the start would count more than what the server says.
        || (response.body.len() >= 3
            && response.charset().is_some_and(|label| Encoding::from_label(&label).is_some()));
    is_enough.then(|| encoding_of(response, None))
}

pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;")
}
