//! <https://drafts.csswg.org/cssom-view/#the-mediaquerylist-interface>, and
//! what scripts hear of when the view changes.

use crate::dom::events;
use crate::webidl::Member::{Get, Handler, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, Value};
use std::cell::Cell;

pub struct Query {
    media: String,
    /// Whether it matched when the page was last told.
    matched: Cell<bool>,
    realm: u32,
}

impl State for Query {}

pub fn match_media(cx: &mut Cx) -> JsResult {
    let media = spook_css::media_text(&cx.string(0)?);
    let matched = Cell::new(cx.view().matches_media(&media));
    let list = cx.create("MediaQueryList", Query { media, matched, realm: cx.vm.current_realm() })?;
    cx.world.watchers.add_query(cx.vm, list);
    Ok(list)
}

/// The old names for adding and removing listeners of `change`.
fn listen(cx: &mut Cx, method: &str) -> JsResult {
    let listener = cx.arg(0);
    if !listener.is_nullish() {
        let method = cx.vm.builtin(&format!("EventTarget.prototype.{method}"))?;
        let kind = cx.vm.new_string("change");
        cx.vm.call(method, cx.this, &[kind, listener])?;
    }
    Ok(Value::Undefined)
}

pub const MEDIA_QUERY_LIST: Interface = interface("MediaQueryList").extends("EventTarget").members(&[
    Get("media", |cx| {
        let state = cx.state::<Query>()?;
        cx.new_string(&state.media)
    }),
    Get("matches", |cx| {
        let state = cx.state::<Query>()?;
        Ok(cx.view().matches_media(&state.media).into())
    }),
    Method("addListener", 1, |cx| listen(cx, "addEventListener")),
    Method("removeListener", 1, |cx| listen(cx, "removeEventListener")),
    Handler("onchange"),
]);

/// Tells the page that its view has another size, was scrolled, or that
/// media queries have other answers.
pub fn view_changed(cx: &mut Cx) {
    let window = cx.window();
    let (resized, scrolled) = window.take_view_change();
    if resized {
        events::fire(cx, window.this.into(), "resize", false, false);
    }
    if scrolled {
        events::fire_at(cx, window.document.get(), "scroll", true, false);
        events::fire_at(cx, window.document.get(), "scrollend", true, false);
    }
    for list in cx.world.watchers.queries() {
        cx.hold(&[list]);
        let state = cx.state_of::<Query>(list).filter(|state| state.realm == window.realm);
        let Some(state) = state else { continue };
        let matches = cx.view().matches_media(&state.media);
        if state.matched.replace(matches) != matches {
            let media = cx.vm.new_string(&state.media);
            let fields = [("media", media), ("matches", matches.into())];
            let event = events::create(cx, "MediaQueryListEvent", "change", [false; 3], &fields);
            events::dispatch(cx, list, event);
        }
    }
}
