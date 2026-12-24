//! <https://html.spec.whatwg.org/multipage/nav-history-apis.html#the-history-interface>

use super::{location, structured_clone};
use crate::dom::events;
use crate::embedder::{self, Navigation};
use crate::webidl::Member::{Attr, Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use crate::window::Window;
use spook_js::{JsResult, Value};
use std::rc::{Rc, Weak};
use url::Url;

/// The window that a history is of. Functions of other windows work on it too.
struct Owner(Weak<Window>);

impl State for Owner {}

pub fn of_window(cx: &mut Cx) -> JsResult {
    let window = Rc::downgrade(&cx.window());
    cx.cached("history", |cx| cx.create("History", Owner(window)))
}

/// Does something in the window that this history is of.
fn in_own(cx: &mut Cx, run: fn(&mut Cx) -> JsResult) -> JsResult {
    let window = cx.state::<Owner>()?.0.upgrade();
    match window.filter(|window| !window.is_closed.get()) {
        Some(window) => cx.in_realm(window.realm, run),
        None => cx.throw("SecurityError", "The document of this history is gone"),
    }
}

fn go(cx: &mut Cx, by: i32) -> JsResult {
    match by {
        0 => location::reload(cx),
        _ => cx.view().navigate(Navigation::Traverse(by)),
    }
    Ok(Value::Undefined)
}

pub const HISTORY: Interface = interface("History").members(&[
    Get("length", |cx| in_own(cx, |cx| Ok(cx.view().history_length().into()))),
    Attr(
        "scrollRestoration",
        |cx| in_own(cx, |cx| cx.cached("scrollRestoration", |cx| cx.new_string("auto"))),
        |cx| {
            in_own(cx, |cx| {
                let value = cx.string(0)?;
                if matches!(value.as_str(), "auto" | "manual") {
                    let value = cx.vm.new_string(&value);
                    cx.set_cached("scrollRestoration", value);
                }
                Ok(Value::Undefined)
            })
        },
    ),
    // The same object until the entry changes.
    Get("state", |cx| {
        in_own(cx, |cx| {
            cx.cached("state", |cx| {
                let document = cx.window().document.get();
                let state = cx.world.info(document).state.borrow().clone();
                state.map_or(Ok(Value::Null), |state| structured_clone::load(cx, &state))
            })
        })
    }),
    Method("go", 0, |cx| {
        in_own(cx, |cx| {
            let by = cx.long(0)?;
            go(cx, by)
        })
    }),
    Method("back", 0, |cx| in_own(cx, |cx| go(cx, -1))),
    Method("forward", 0, |cx| in_own(cx, |cx| go(cx, 1))),
    Method("pushState", 2, |cx| in_own(cx, |cx| change(cx, false))),
    Method("replaceState", 2, |cx| in_own(cx, |cx| change(cx, true))),
]);

/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#shared-history-push/replace-state-steps>
fn change(cx: &mut Cx, replace: bool) -> JsResult {
    let state = structured_clone::store_for_storage(cx, cx.arg(0))?;
    let document = cx.window().document.get();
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
    let state = embedder::State::new(state);
    *cx.world.info(document).state.borrow_mut() = Some(state.clone());
    *cx.world.info(document).url.borrow_mut() = url.clone();
    forget_state(cx);
    cx.view().navigate(Navigation::SameDocument { url, replace, state: Some(state) });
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
    let window = cx.window();
    let cache = window.platform.cache.borrow();
    let history = cache.iter().find(|(name, _)| *name == "history").map(|(_, v)| *v);
    if let Some(platform) = history.and_then(|history| cx.world.platform(cx.vm, history)) {
        platform.cache.borrow_mut().retain(|(name, _)| *name != "state");
    }
}

/// The current entry changed to another one of the same document.
pub fn traversed(cx: &mut Cx, url: Url, state: Option<embedder::State>) {
    let window = cx.window();
    let document = window.document.get();
    *cx.world.info(document).state.borrow_mut() = state.clone();
    forget_state(cx);
    // Handlers of `popstate` already see the new address.
    location::moved(cx, url);
    let outer = std::mem::replace(&mut cx.this, window.this.into());
    let history = of_window(cx).unwrap_or_default();
    cx.this = history;
    let key = cx.vm.key("state");
    let value = cx.vm.get_value(history, key).unwrap_or(Value::Null);
    cx.this = outer;
    let event = events::create(cx, "PopStateEvent", "popstate", [false; 3], &[("state", value)]);
    events::dispatch(cx, window.this.into(), event);
}
