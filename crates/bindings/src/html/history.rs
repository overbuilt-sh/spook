//! <https://html.spec.whatwg.org/multipage/nav-history-apis.html#the-history-interface>

use super::{location, structured_clone};
use crate::dom::events;
use crate::embedder::{Navigation, State};
use crate::webidl::Member::{Attr, Get, Method};
use crate::webidl::{Cx, Interface, interface};
use spook_js::{JsResult, Value};
use url::Url;

pub const HISTORY: Interface = interface("History").members(&[
    Get("length", |cx| Ok(cx.world.embedder.history_length().into())),
    Attr(
        "scrollRestoration",
        |cx| cx.cached("scrollRestoration", |cx| cx.new_string("auto")),
        |cx| {
            let value = cx.string(0)?;
            if matches!(value.as_str(), "auto" | "manual") {
                let value = cx.vm.new_string(&value);
                cx.set_cached("scrollRestoration", value);
            }
            Ok(Value::Undefined)
        },
    ),
    // The same object until the entry changes.
    Get("state", |cx| {
        cx.cached("state", |cx| {
            let document = cx.world.window(cx.vm).document.get();
            let state = cx.world.info(document).state.borrow().clone();
            state.map_or(Ok(Value::Null), |state| structured_clone::load(cx, &state))
        })
    }),
    Method("go", 0, |cx| {
        let delta = cx.long(0)?;
        cx.world.embedder.navigate(if delta == 0 { Navigation::Reload } else { Navigation::Traverse(delta) });
        Ok(Value::Undefined)
    }),
    Method("back", 0, |cx| {
        cx.world.embedder.navigate(Navigation::Traverse(-1));
        Ok(Value::Undefined)
    }),
    Method("forward", 0, |cx| {
        cx.world.embedder.navigate(Navigation::Traverse(1));
        Ok(Value::Undefined)
    }),
    Method("pushState", 2, |cx| change(cx, false)),
    Method("replaceState", 2, |cx| change(cx, true)),
]);

/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#shared-history-push/replace-state-steps>
fn change(cx: &mut Cx, replace: bool) -> JsResult {
    let state = structured_clone::store(cx, cx.arg(0), &[])?;
    let document = cx.world.window(cx.vm).document.get();
    let current = cx.world.info(document).url.borrow().clone();
    let mut url = current.clone();
    if let Some(address) = cx.nullable_string(2)?
        && !address.is_empty()
    {
        let new = cx.world.resolve(document, &address);
        match new.filter(|new| can_become(&current, new)) {
            Some(new) => url = new,
            None => return cx.throw("SecurityError", "The document cannot have this address"),
        }
    }
    let state = State::new(state);
    *cx.world.info(document).state.borrow_mut() = Some(state.clone());
    *cx.world.info(document).url.borrow_mut() = url.clone();
    forget_state(cx);
    cx.world.embedder.navigate(Navigation::SameDocument { url, replace, state: Some(state) });
    Ok(Value::Undefined)
}

/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#can-have-its-url-rewritten>
fn can_become(from: &Url, to: &Url) -> bool {
    let same = from.scheme() == to.scheme()
        && from.username() == to.username()
        && from.password() == to.password()
        && from.host() == to.host()
        && from.port() == to.port();
    let is_web = matches!(to.scheme(), "http" | "https");
    let same_path = from.path() == to.path();
    same && (is_web || (same_path && (to.scheme() == "file" || from.query() == to.query())))
}

fn forget_state(cx: &mut Cx) {
    let window = cx.world.window(cx.vm);
    let cache = window.platform.cache.borrow();
    let history = cache.iter().find(|(name, _)| *name == "history").map(|(_, v)| *v);
    if let Some(platform) = history.and_then(|history| cx.world.platform(cx.vm, history)) {
        platform.cache.borrow_mut().retain(|(name, _)| *name != "state");
    }
}

/// The current entry changed to another one of the same document.
pub fn traversed(cx: &mut Cx, url: Url, state: Option<State>) {
    let window = cx.world.window(cx.vm);
    let document = window.document.get();
    *cx.world.info(document).state.borrow_mut() = state.clone();
    forget_state(cx);
    // Handlers of `popstate` already see the new address.
    location::moved(cx, url);
    let outer = std::mem::replace(&mut cx.this, window.global.into());
    let history = cx.cached("history", |cx| cx.create("History", ())).unwrap_or_default();
    cx.this = history;
    let key = cx.vm.key("state");
    let value = cx.vm.get_value(history, key).unwrap_or(Value::Null);
    cx.this = outer;
    let event = events::create(cx, "PopStateEvent", "popstate", [false; 3], &[("state", value)]);
    events::dispatch(cx, window.global.into(), event);
}
