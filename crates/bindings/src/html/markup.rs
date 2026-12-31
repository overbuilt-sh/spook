//! The text of a document that a server sent:
//! <https://html.spec.whatwg.org/multipage/document-lifecycle.html#loading-a-document>

use crate::embedder::Response;
use spook_encoding::{Decoder, Encoding};
use spook_html::Declared;
use spook_media::Answer;
use spook_net::files::{is_picture, is_shown_as_text, is_xml};
use url::{Position, Url};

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

impl Markup {
    /// Whether a document that is missing its doctype is one of old times, and
    /// not made here or for a frame.
    pub fn needs_doctype(content_type: &str, address: &Url) -> bool {
        content_type == "text/html" && address[..Position::AfterPath] != *"about:srcdoc"
    }
}

/// Whether frames show something with a player.
pub(super) fn is_film(kind: &str) -> bool {
    (kind.starts_with("video/") || kind.starts_with("audio/")) && spook_media::can_play(kind) != Answer::No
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
        kind if is_picture(kind) || is_film(kind) => {
            let start = if is_picture(kind) { "<img" } else { "<video controls autoplay" };
            let text = format!(
                "<style>body{{margin:0;min-height:100vh;display:flex;background:#16161a}}\
                 img,video{{margin:auto;max-width:100%}}video{{max-height:100vh}}</style>{start} src=\"{}\">",
                escape(response.url.as_str())
            );
            return Markup { text, content_type: kind.to_owned(), encoding };
        }
        kind => format!("<p>Spook can’t show this kind of file yet ({}).", escape(kind)),
    };
    Markup { text, encoding, ..Markup::default() }
}

/// The encoding that a response says it has.
fn named(response: &Response) -> Option<Encoding> {
    let declared = response.charset();
    if matches!(response.mime_type().as_str(), "" | "text/html") {
        spook_html::encoding(&response.body, declared.as_deref())
    } else {
        declared.as_deref().and_then(Encoding::from_label)
    }
}

/// Whether this is text of someone who may have forgotten to say in what.
fn may_guess(response: &Response, around: Option<Encoding>) -> bool {
    around.is_none() && matches!(response.mime_type().as_str(), "" | "text/html" | "text/plain")
}

pub(super) fn encoding_of(response: &Response, around: Option<Encoding>) -> Encoding {
    // The web relies on pages that forgot to say so not being UTF-8. Nobody
    // can say so for files.
    let is_utf8 = || {
        let is_new = response.url.scheme() == "file" || response.mime_type() == "application/json";
        is_new && std::str::from_utf8(&response.body).is_ok()
    };
    named(response).unwrap_or_else(|| {
        if is_utf8() {
            Encoding::Utf8
        } else if may_guess(response, around) {
            spook_encoding::guess(&response.body)
        } else {
            around.unwrap_or(Encoding::WINDOWS_1252)
        }
    })
}

/// The encoding of a page of which only the start is there, once that is
/// enough to tell or to go on without. [`Decoding`] notices if what follows says
/// something else.
pub fn encoding_so_far(response: &Response, is_complete: bool) -> Option<Encoding> {
    /// Nothing waits for more than this, or slow pages would stay blank.
    const ENOUGH: usize = 1024;
    let bytes = response.body.as_slice();
    if let Some((encoding, _)) = spook_encoding::sniff(bytes) {
        return Some(encoding);
    }
    if is_complete || bytes.len() >= ENOUGH {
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
    declared.or_else(|| {
        (spook_html::declared(bytes, false) != Declared::Unfinished).then(|| encoding_of(response, None))
    })
}

/// Decodes a document while it arrives. The rest of its head can still name an
/// encoding after the start was read in the usual one:
/// <https://html.spec.whatwg.org/multipage/parsing.html#changing-the-encoding-while-parsing>
pub struct Decoding {
    pub encoding: Encoding,
    decoder: Decoder,
    /// What there was so far, as long as it is searched.
    searched: Option<Vec<u8>>,
    /// Whether the first text that is not ASCII, which is the same in all that
    /// can be meant, still has to tell the encoding.
    is_open: bool,
}

impl Decoding {
    /// Takes a byte order mark out of the response, but nothing else.
    pub fn new(response: &mut Response, around: Option<Encoding>) -> Self {
        let mark = spook_encoding::sniff(&response.body);
        let encoding = mark.map_or_else(|| encoding_of(response, around), |(encoding, _)| encoding);
        response.body.drain(..mark.map_or(0, |(_, length)| length));
        let is_open = mark.is_none()
            && response.body.is_ascii()
            && may_guess(response, around)
            && named(response).is_none();
        let is_told = mark.is_some()
            || !matches!(response.mime_type().as_str(), "" | "text/html")
            || response.charset().as_deref().and_then(Encoding::from_label).is_some();
        Self {
            encoding,
            decoder: Decoder::new(encoding, false),
            searched: (!is_told).then(Vec::new),
            is_open,
        }
    }

    /// Decodes the next piece. If all until then is the same in both encodings,
    /// this goes on in the one that the document names by now. Otherwise it stays
    /// as it is, unless one `can_restart`. Then the text is that of the whole
    /// document, and the second value is true.
    pub fn decode(&mut self, bytes: &[u8], is_last: bool, can_restart: bool) -> (String, bool) {
        let mut all = None;
        if let Some(searched) = &mut self.searched {
            let is_same = searched.is_ascii();
            searched.extend_from_slice(bytes);
            let declared = spook_html::declared(searched, is_last);
            if let Declared::Found(encoding) = declared
                && encoding != self.encoding
                && (is_same || can_restart)
            {
                (self.encoding, self.decoder) = (encoding, Decoder::new(encoding, false));
                all = self.searched.take().filter(|_| !is_same);
            }
            self.is_open &= !matches!(declared, Declared::Found(_));
            if declared != Declared::Unfinished {
                self.searched = None;
            }
        }
        if self.is_open && !bytes.is_ascii() {
            self.is_open = false;
            self.encoding = spook_encoding::guess(bytes);
            self.decoder = Decoder::new(self.encoding, false);
        }
        let text = self.decoder.decode(all.as_deref().unwrap_or(bytes), is_last).unwrap_or_default();
        (text, all.is_some())
    }
}

#[test]
fn files_are_shown_with_what_fits_them() {
    let url = Url::parse("https://example.org/a?b&c").unwrap();
    // MP4 only plays with the decoders of a system that has them.
    let film = "<video controls autoplay src=";
    for (kind, start) in [("image/png", "<img src="), ("video/webm", film)] {
        let markup = read(&Response::found(url.clone(), kind, b"data".to_vec()));
        assert_eq!(markup.content_type, kind);
        assert!(
            markup.text.ends_with(&format!("{start}\"https://example.org/a?b&amp;c\">")),
            "{}",
            markup.text
        );
        assert!(!Markup::needs_doctype(kind, &url));
    }
    assert!(!is_film("video/unknown") && !is_film("image/png"));
    assert!(Markup::needs_doctype("text/html", &url));
    assert!(!Markup::needs_doctype("text/html", &Url::parse("about:srcdoc#part").unwrap()));
}

#[test]
fn the_head_can_name_an_encoding_after_the_start_was_shown() {
    let url = spook_net::Url::parse("https://example.org/").unwrap();
    let far = " ".repeat(1024);
    let meta = "<meta charset=utf-8>\u{e9}";
    let read = |kind, start: &str, rest: &str, can_restart| {
        let mut response = Response::found(url.clone(), kind, start.as_bytes().to_vec());
        assert_eq!(encoding_so_far(&response, false), Some(Encoding::WINDOWS_1252));
        let mut decoding = Decoding::new(&mut response, None);
        let (first, _) = decoding.decode(&response.body, false, can_restart);
        let (second, is_all) = decoding.decode(rest.as_bytes(), true, can_restart);
        let text = if is_all { second } else { first + &second };
        (decoding.encoding.name(), text.trim_start().to_owned())
    };
    let html = "text/html";
    assert_eq!(read(html, &far, meta, false), ("UTF-8", meta.to_owned()));
    // What was read already cannot change once somebody saw it.
    let start = format!("{far}<title>\u{e9}</title>");
    assert_eq!(read(html, &start, meta, true), ("UTF-8", format!("<title>\u{e9}</title>{meta}")));
    assert_eq!(read(html, &start, meta, false).0, "windows-1252");
    // Nothing after the head counts, nor what other headers say.
    assert_eq!(read(html, &format!("{far}<p>"), meta, true).0, "windows-1252");
    assert_eq!(read("text/html;charset=windows-1252", &far, meta, true).0, "windows-1252");
    assert_eq!(read("text/plain", &far, meta, true).0, "windows-1252");
}

#[test]
fn documents_that_say_nothing_are_read_as_what_they_look_like() {
    let url = spook_net::Url::parse("https://example.org/").unwrap();
    let russian = Encoding::from_label("windows-1251").unwrap();
    let text = "Добро пожаловать на наш сайт!";
    let bytes = spook_encoding::encode(russian, text, &mut |_, _| {});
    let found = |kind, body: &[u8]| Response::found(url.clone(), kind, body.to_vec());
    assert_eq!(read(&found("text/html", &bytes)).text, text);
    assert_eq!(read(&found("text/plain", &bytes)).encoding, russian);
    // Whoever says something, or is around it, knows better.
    assert_eq!(read(&found("text/html;charset=latin1", &bytes)).encoding, Encoding::WINDOWS_1252);
    assert_eq!(read_inside(&found("text/html", &bytes), Some(Encoding::Utf8)).encoding, Encoding::Utf8);
    // The first text that tells can come late.
    let late = |start: &str| {
        let mut response = found("text/html", format!("{start}{}", " ".repeat(1024)).as_bytes());
        let mut decoding = Decoding::new(&mut response, None);
        decoding.decode(&response.body, false, false);
        decoding.decode(b"<p>abc", false, false);
        let (text, is_all) = decoding.decode(&bytes, true, false);
        assert!(!is_all);
        (decoding.encoding.name(), text)
    };
    assert_eq!(late("<p>"), ("windows-1251", text.to_owned()));
    assert_eq!(late("<meta charset=utf-8>").0, "UTF-8");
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
