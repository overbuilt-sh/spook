//! Text for the clipboard of the system: <https://w3c.github.io/clipboard-apis/>.
//! Pages can use it after the user did something, and the host asks before one
//! gets to read what is there.

use crate::embedder::Clip;
use crate::fetch::body;
use crate::jobs;
use crate::webidl::Member::{self, Async, Get, Secure};
use crate::webidl::{Cx, Interface, interface};
use spook_dom::{Document, NodeData, NodeId};
use spook_js::{JsResult, Value};
use spook_net::policies::Feature;

const REFUSED: &str = "The user did nothing to ask for this, or a policy forbids it";

/// Whether a script may do it now.
fn may(cx: &Cx, feature: Feature) -> bool {
    cx.window().user.is_active() && cx.policies().permits(feature, None)
}

/// Takes the text for a page, or nothing if it does not get any.
pub type Tell = Box<dyn FnOnce(Option<String>) + Send>;

fn read_text(cx: &mut Cx) -> JsResult {
    // The user is asked about the site of the page, not about others in frames.
    let is_own = cx.world.open_windows().first().is_some_and(|top| top.origin == cx.window().origin);
    if !is_own || !may(cx, Feature::CLIPBOARD_READ) {
        return cx.throw("NotAllowedError", REFUSED);
    }
    let promise = cx.vm.new_host_promise().into();
    let tell = jobs::expect(cx, vec![promise], |cx, values, text: Option<String>| {
        let result = match text {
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
    cx.world.embedder.copy(clip);
}

/// What is not taken over from other pages, as it does something or changes
/// how the rest of this one looks.
const UNWANTED: &[&str] = &[
    "applet", "base", "embed", "frame", "frameset", "iframe", "link", "meta", "noscript", "object", "script",
    "style", "template", "title",
];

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
            name.starts_with("on")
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

pub const CLIPBOARD: Interface = interface("Clipboard")
    .extends("EventTarget")
    .secure()
    .members(&[Async("readText", 0, read_text), Async("writeText", 1, write_text)]);

/// `navigator.clipboard`
pub const OF_NAVIGATOR: Member =
    Secure(&Get("clipboard", |cx| cx.cached("clipboard", |cx| cx.create("Clipboard", ()))));
