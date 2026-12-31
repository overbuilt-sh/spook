//! The clipboard of the system: <https://w3c.github.io/clipboard-apis/>. Pages
//! can use it after the user did something, and the host asks before one gets to
//! read what is there.

pub mod item;

use crate::embedder::{Clip, ClipItem};
use crate::fetch::body;
use crate::jobs;
use crate::webidl::Member::{self, Async, Get, Secure};
use crate::webidl::{Cx, Interface, interface};
use spook_dom::{Document, NodeData, NodeId};
use spook_js::{JsResult, Value};
use spook_net::policies::Feature;
use url::Url;

const REFUSED: &str = "The user did nothing to ask for this, or a policy forbids it";

const TOO_LARGE: &str = "This is too large for the clipboard";

/// How many bytes a text can have.
const MOST_TEXT: usize = 64 << 20;

/// Whether a script may do it now. A page that nobody sees or whose window does
/// not have the focus may not, even if the user was there just before.
fn may(cx: &Cx, feature: Feature) -> bool {
    let is_used = !cx.world.embedder.is_hidden() && cx.world.embedder.has_focus();
    is_used && cx.window().user.is_active() && cx.policies().permits(feature, None)
}

/// Counts something that is copied. What was promised before is not written
/// after it.
fn started(cx: &Cx) -> u64 {
    let number = cx.world.clips.get() + 1;
    cx.world.clips.set(number);
    number
}

/// Takes the text for a page, or nothing if it does not get any.
pub type Tell = Box<dyn FnOnce(Option<String>) + Send>;

/// The same for all that is in the clipboard.
pub type TellItem = Box<dyn FnOnce(Option<ClipItem>) + Send>;

fn check_read(cx: &mut Cx) -> JsResult<()> {
    // The user is asked about the site of the page, not about others in frames.
    let is_own = cx.world.open_windows().first().is_some_and(|top| top.origin == cx.window().origin);
    if !is_own || !may(cx, Feature::CLIPBOARD_READ) {
        return cx.throw("NotAllowedError", REFUSED);
    }
    Ok(())
}

fn read_text(cx: &mut Cx) -> JsResult {
    check_read(cx)?;
    let promise = cx.vm.new_host_promise().into();
    let tell = jobs::expect(cx, vec![promise], |cx, values, text: Option<String>| {
        let result = match text {
            Some(text) if text.len() > MOST_TEXT => cx.throw("DataError", TOO_LARGE),
            Some(text) => cx.new_string(&text),
            None => cx.throw("NotAllowedError", "The user does not want this"),
        };
        body::settle(cx, values[0], result);
    });
    cx.world.embedder.read_clipboard(Box::new(tell));
    Ok(promise)
}

fn write_text(cx: &mut Cx) -> JsResult {
    let text = cx.string(0)?;
    if !may(cx, Feature::CLIPBOARD_WRITE) {
        return cx.throw("NotAllowedError", REFUSED);
    }
    if text.len() > MOST_TEXT {
        return cx.throw("DataError", TOO_LARGE);
    }
    started(cx);
    cx.world.embedder.copy(Clip { text, html: None });
    Ok(Value::Undefined)
}

/// Whether a script may do what copies or cuts.
pub fn can_write(cx: &Cx) -> bool {
    may(cx, Feature::CLIPBOARD_WRITE)
}

/// Puts texts into the clipboard, by their types.
pub fn put(cx: &mut Cx, items: Vec<(String, String)>) {
    let mut clip = Clip::default();
    for (kind, text) in items {
        match kind.as_str() {
            "text/plain" => clip.text = text,
            "text/html" => clip.html = Some(text),
            _ => {}
        }
    }
    started(cx);
    cx.world.embedder.copy(clip);
}

/// What is not taken over from other pages, as it does something or changes
/// how the rest of this one looks.
const UNWANTED: &[&str] = &[
    "applet", "base", "embed", "frame", "frameset", "iframe", "link", "meta", "noscript", "object", "script",
    "style", "template", "title",
];

// Only expand paths on web origins. A fragment, empty link or query alone
// would otherwise copy the current document's path or query into the clip.
fn copied_href(base: &Url, raw: &str) -> Option<String> {
    let href = raw.trim_matches(|c: char| c <= ' ');
    if href.is_empty() || href.starts_with(['#', '?']) {
        return Some(raw.to_owned());
    }
    let (url, absolute) = match Url::parse(href) {
        Ok(url) => (url, true),
        Err(_) => match base.join(href) {
            Ok(url) => (url, false),
            // A document without a hierarchical base cannot expand paths.
            Err(_) if !href.starts_with("//") => return Some(raw.to_owned()),
            Err(_) => return None,
        },
    };
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    if absolute {
        return match url.scheme() {
            "javascript" | "data" | "file" | "blob" => None,
            _ => Some(raw.to_owned()),
        };
    }
    if !matches!(url.scheme(), "http" | "https") {
        return Some(raw.to_owned());
    }
    // No DNS or network lookups. Avoid expanding IP literals, local names
    // and intranet hosts into clipboard data.
    let domain = url.domain()?.trim_end_matches('.');
    if !domain.contains('.')
        || domain == "home.arpa"
        || [".localhost", ".local", ".internal", ".lan", ".home.arpa"]
            .iter()
            .any(|suffix| domain.ends_with(*suffix))
    {
        return None;
    }
    Some(url.into())
}

/// Work only on the detached copy. Never change the source anchor or
/// install a base element in the receiving document.
pub fn prepare_copy(document: &mut Document, fragment: NodeId, base: &Url) {
    clean(document, fragment);
    // HTML parsing consumes one LF immediately after <pre>. Compensate
    // only in the detached HTML copy, after cleaning may have removed the
    // first child. A newline inside <code> is already preserved.
    let leading: Vec<_> = document
        .descendants(fragment)
        .filter(|n| document.element(*n).is_some_and(|e| e.is_html("pre")))
        .filter_map(|n| document.first_child(n))
        .filter(|n| document.text(*n).is_some_and(|text| text.starts_with('\n')))
        .collect();
    for node in leading {
        if let Some(NodeData::Text(text)) = document.data_mut(node) {
            text.insert(0, '\n');
        }
    }
    let links: Vec<_> = document
        .descendants(fragment)
        .filter(|n| document.element(*n).is_some_and(|e| e.is_html("a")))
        .collect();
    for link in links {
        let Some(element) = document.element_mut(link) else { continue };
        element.attributes.retain_mut(|attr| {
            if attr.name != "href" {
                return true;
            }
            let Some(value) = copied_href(base, &attr.value) else { return false };
            attr.value = value;
            true
        });
    }
}

/// Removes from pasted markup what could run in the page that gets it.
pub fn clean(document: &mut Document, fragment: NodeId) {
    let nodes: Vec<NodeId> = document.descendants(fragment).filter(|node| *node != fragment).collect();
    for node in nodes {
        if matches!(document.data(node), Some(NodeData::Comment(_))) {
            document.detach(node);
            continue;
        }
        let Some(element) = document.element(node) else { continue };
        if UNWANTED.contains(&element.name.to_ascii_lowercase().as_str()) {
            document.detach(node);
            continue;
        }
        let is_unwanted = |name: &str, value: &str| {
            let name = name.to_ascii_lowercase();
            let value: String =
                value.chars().filter(|c| !c.is_ascii_whitespace() && !c.is_control()).collect();
            // Citation metadata can disclose a private source URL even
            // when only the visible quoted text was selected.
            name == "cite"
                || name.starts_with("on")
                || matches!(name.as_str(), "srcdoc" | "formaction" | "autofocus" | "contenteditable" | "is")
                || value.to_ascii_lowercase().starts_with("javascript:")
                || matches!(name.as_str(), "from" | "to" | "by" | "values") && value.contains(':')
        };
        let names: Vec<_> =
            element.attributes.iter().filter(|a| is_unwanted(&a.name, &a.value)).cloned().collect();
        if let Some(element) = document.element_mut(node).filter(|_| !names.is_empty()) {
            element.attributes.retain(|attribute| !names.contains(attribute));
        }
    }
}

pub const CLIPBOARD: Interface = interface("Clipboard").extends("EventTarget").secure().members(&[
    Async("read", 0, item::read),
    Async("readText", 0, read_text),
    Async("write", 1, item::write),
    Async("writeText", 1, write_text),
]);

/// `navigator.clipboard`
pub const OF_NAVIGATOR: Member =
    Secure(&Get("clipboard", |cx| cx.cached("clipboard", |cx| cx.create("Clipboard", ()))));
