//! Text for the clipboard of the system: <https://w3c.github.io/clipboard-apis/>.
//! Pages can put some there after the user did something, but they never read
//! what is in it.

use super::input;
use crate::dom::range;
use crate::webidl::Member::{self, Async, Get, Secure};
use crate::webidl::{Cx, Interface, interface};
use spook_js::{JsResult, Value};

/// Whether a script may do it now, which it cannot in frames of other sites.
fn may_write(cx: &Cx) -> bool {
    let window = cx.window();
    let is_own = cx.world.open_windows().first().is_some_and(|top| top.origin == window.origin);
    is_own && window.user.is_active()
}

fn write_text(cx: &mut Cx) -> JsResult {
    let text = cx.string(0)?;
    if !may_write(cx) {
        return cx.throw("NotAllowedError", "The user did nothing to ask for this");
    }
    cx.world.embedder.copy(text);
    Ok(Value::Undefined)
}

/// `document.execCommand("copy")`, with the selection of the document. Returns
/// whether there was something to copy.
pub fn copy_selection(cx: &mut Cx, selection: Value) -> bool {
    let text = input::selected_text(&cx.world).or_else(|| range::selected_text(cx, selection));
    let text = text.filter(|text| !text.is_empty() && may_write(cx));
    text.map(|text| cx.world.embedder.copy(text)).is_some()
}

pub const CLIPBOARD: Interface =
    interface("Clipboard").extends("EventTarget").secure().members(&[Async("writeText", 1, write_text)]);

/// `navigator.clipboard`
pub const OF_NAVIGATOR: Member =
    Secure(&Get("clipboard", |cx| cx.cached("clipboard", |cx| cx.create("Clipboard", ()))));
