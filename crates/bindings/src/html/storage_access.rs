//! <https://privacycg.github.io/storage-access/>
//!
//! Nobody has to ask, as cookies that say `SameSite=None` go to other sites, too.
//! What else a site stores stays apart for each page at the top.

use crate::webidl::Member::Async;
use crate::webidl::{Cx, Member};
use crate::window::Window;
use spook_js::{JsResult, Value};
use spook_net::policies::{Feature, Sandbox};
use std::rc::Rc;

/// The window of a document that is shown, or the reason that it has none.
fn window(cx: &mut Cx) -> JsResult<Rc<Window>> {
    let document = cx.this_node()?;
    let window = cx.world.window_for(document).filter(|window| window.document.get() == document);
    match window {
        Some(window) => Ok(window),
        None => cx.throw("InvalidStateError", "This document is not shown"),
    }
}

/// Whether a document has the cookies of its site.
pub fn has(window: &Window) -> bool {
    let is_foreign = window.view.place().is_foreign;
    // Those for other sites are only for encrypted ones.
    window.origin.is_tuple() && (!is_foreign || window.is_secure)
}

/// Whether nothing around a document forbids that it asks for them.
pub fn may_ask(cx: &Cx, window: &Window) -> bool {
    let is_free = window.sandbox.allows(Sandbox::STORAGE_ACCESS);
    window.is_secure && is_free && has(window) && cx.policies().permits(Feature::STORAGE_ACCESS, None)
}

pub const MEMBERS: &[Member] = &[
    Async("hasStorageAccess", 0, |cx| {
        let window = window(cx)?;
        Ok((window.is_secure && has(&window)).into())
    }),
    Async("requestStorageAccess", 0, |cx| {
        let window = window(cx)?;
        let types = cx.dict(0)?;
        if !may_ask(cx, &window) {
            return cx.throw("NotAllowedError", "This document cannot have the cookies of its site");
        }
        if types.is_some() {
            return cx.throw("NotAllowedError", "Only cookies can be had in pages of other sites");
        }
        Ok(Value::Undefined)
    }),
];
