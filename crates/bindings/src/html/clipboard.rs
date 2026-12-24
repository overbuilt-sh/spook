//! Text for the clipboard of the system: <https://w3c.github.io/clipboard-apis/>.
//! Pages can use it after the user did something, and the host asks before one
//! gets to read what is there.

use super::input;
use crate::dom::range;
use crate::fetch::body;
use crate::jobs;
use crate::webidl::Member::{self, Async, Get, Secure};
use crate::webidl::{Cx, Interface, interface};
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
    cx.world.embedder.copy(text);
    Ok(Value::Undefined)
}

/// `document.execCommand("copy")`, with the selection of the document. Returns
/// whether there was something to copy.
pub fn copy_selection(cx: &mut Cx, selection: Value) -> bool {
    let text = input::selected_text(&cx.world).or_else(|| range::selected_text(cx, selection));
    let text = text.filter(|text| !text.is_empty() && may(cx, Feature::CLIPBOARD_WRITE));
    text.map(|text| cx.world.embedder.copy(text)).is_some()
}

pub const CLIPBOARD: Interface = interface("Clipboard")
    .extends("EventTarget")
    .secure()
    .members(&[Async("readText", 0, read_text), Async("writeText", 1, write_text)]);

/// `navigator.clipboard`
pub const OF_NAVIGATOR: Member =
    Secure(&Get("clipboard", |cx| cx.cached("clipboard", |cx| cx.create("Clipboard", ()))));
