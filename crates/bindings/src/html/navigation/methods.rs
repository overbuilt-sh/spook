//! Navigating with the methods of `navigation`:
//! <https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigation-api-initiating-navigations>

use super::ongoing::Tracker;
use super::{current, fire_change, is_active, is_enabled, known, own};
use crate::embedder::{Kind, State as Stored};
use crate::html::navigable::{self, Trip};
use crate::html::{location, session, structured_clone};
use crate::streams::{promise_of, resolved};
use crate::webidl::Cx;
use crate::window::Window;
use spook_js::{Error, JsResult, ObjectId, Value};
use std::rc::Rc;

/// An object with two promises that are both rejected.
fn failed(cx: &mut Cx, error: Error) -> JsResult {
    let Error::Exception(error) = error else { return Err(error) };
    cx.hold(&[error]);
    let result = cx.vm.new_object();
    cx.hold(&[result.into()]);
    for name in ["committed", "finished"] {
        let promise = promise_of(cx, Err(Error::Exception(error)));
        cx.put(result, name, promise);
    }
    Ok(result.into())
}

fn refuse(cx: &mut Cx, name: &str, message: &str) -> JsResult {
    let error = cx.new_exception(name, message);
    failed(cx, Error::Exception(error))
}

/// Copies the state that a script wants to keep with an entry.
fn store(cx: &mut Cx, value: Value) -> JsResult<Stored> {
    cx.hold(&[value]);
    structured_clone::store_for_storage(cx, value).map(Stored::new)
}

/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigation-updatecurrententry>
pub fn update_current_entry(cx: &mut Cx) -> JsResult {
    let window = own(cx)?;
    let options = cx.dict(0)?;
    let key = cx.vm.key("state");
    let state = match options {
        Some(options) if cx.vm.has_property(options, key)? => cx.member(Some(options), "state")?,
        _ => None,
    };
    let Some(state) = state else { return cx.type_error("The option state is missing") };
    cx.hold(&[state]);
    let Some(entry) = current(cx, &window) else {
        return cx.throw("InvalidStateError", "There is no current entry");
    };
    // A getter can remove the entry from the window's traced wrapper list.
    cx.hold(&[entry]);
    let stream = window.scripts.rewrites.get();
    let state = store(cx, state)?;
    // A replaced entry can still be retained, but a getter can also detach
    // the entire frame. Do not dispatch into a window that has gone away.
    if !is_active(&window) || window.scripts.rewrites.get() != stream {
        return Ok(Value::Undefined);
    }
    super::keep(cx, &window, entry, state);
    fire_change(cx, &window, Value::Null, entry);
    Ok(Value::Undefined)
}

/// Why a window cannot go anywhere, if that is so.
fn objection(window: &Rc<Window>) -> Option<&'static str> {
    if !is_active(window) {
        Some("The document is not shown")
    } else if window.is_unloading() {
        Some("The document is about to go away")
    } else {
        None
    }
}

fn info(cx: &mut Cx, options: Option<ObjectId>) -> JsResult<Value> {
    let info = cx.member(options, "info")?.unwrap_or_default();
    // State serialization can invoke getters before the tracker is installed.
    cx.hold(&[info]);
    Ok(info)
}

/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigation-navigate>
pub fn navigate(cx: &mut Cx) -> JsResult {
    let window = own(cx)?;
    let address = cx.string(0)?;
    let options = cx.dict(1)?;
    // Web IDL converts inherited members first, then each own member in
    // lexical order. A bad enum stops conversion before the state getter.
    let info = info(cx, options)?;
    let history = cx.member_string(options, "history")?.unwrap_or_else(|| "auto".to_owned());
    if !matches!(history.as_str(), "auto" | "push" | "replace") {
        return cx.type_error("There is no such way to change the history");
    }
    let state = cx.member(options, "state")?;
    let document = window.document.get();
    let Some(url) = cx.world.resolve_utf8(document, &address) else {
        return refuse(cx, "SyntaxError", &format!("'{address}' is not a valid address"));
    };
    if url.scheme() == "javascript" {
        return refuse(cx, "NotSupportedError", "Scripts are no place to go to");
    }
    if history == "push" && window.navigable.is_initial.get() {
        return refuse(cx, "NotSupportedError", "The first document can only be replaced");
    }
    // An omitted state on a fragment navigation explicitly supplies undefined.
    // Only non-API fragment navigations inherit the previous entry's state.
    let state = state.or_else(|| url.fragment().map(|_| Value::Undefined));
    let state = match state.map(|state| store(cx, state)).transpose() {
        Ok(state) => state,
        Err(error) => return failed(cx, error),
    };
    if let Some(reason) = objection(&window) {
        return refuse(cx, "InvalidStateError", reason);
    }
    let tracker = Tracker::new(cx, &window, info);
    let api = &window.navigation;
    // Before anything else is there, nobody hears of it.
    *api.upcoming.borrow_mut() = Some(tracker.clone());
    let kind = match history.as_str() {
        "push" => Some(Kind::New),
        "replace" => Some(Kind::Replace),
        _ => None,
    };
    let own = window.navigable.clone();
    cx.in_realm(window.realm, |cx| {
        navigable::navigate_with(cx, &own, url, Trip { kind, own: state, ..Trip::default() })
    });
    if is_waiting(&window, &tracker) {
        api.upcoming.take();
        return refuse(cx, "AbortError", "The navigation did not start");
    }
    tracker.result(cx)
}

fn is_waiting(window: &Window, tracker: &Rc<Tracker>) -> bool {
    window.navigation.upcoming.borrow().as_ref().is_some_and(|upcoming| Rc::ptr_eq(upcoming, tracker))
}

/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigation-reload>
pub fn reload(cx: &mut Cx) -> JsResult {
    let window = own(cx)?;
    let options = cx.dict(0)?;
    let info = info(cx, options)?;
    let state = match cx.member(options, "state")?.map(|state| store(cx, state)).transpose() {
        Ok(state) => state,
        Err(error) => return failed(cx, error),
    };
    if let Some(reason) = objection(&window) {
        return refuse(cx, "InvalidStateError", reason);
    }
    let state = state.or_else(|| {
        if !is_enabled(&window) {
            return None;
        }
        window.navigable.entries.current().filter(|entry| entry.origin == window.origin)?.own
    });
    let tracker = Tracker::new(cx, &window, info);
    *window.navigation.upcoming.borrow_mut() = Some(tracker.clone());
    cx.in_realm(window.realm, |cx| location::reload_with(cx, state));
    if is_waiting(&window, &tracker) {
        window.navigation.upcoming.take();
        // Nothing failed if there is nothing to load again yet.
        if !location::is_reload_put_off(cx, &window) {
            return refuse(cx, "AbortError", "The navigation did not start");
        }
    }
    tracker.result(cx)
}

/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigation-traverseto>
pub fn traverse_to(cx: &mut Cx) -> JsResult {
    let window = own(cx)?;
    let key = cx.string(0)?;
    let options = cx.dict(1)?;
    let info = info(cx, options)?;
    if !is_enabled(&window) || !known(&window).0.iter().any(|entry| entry.key == key) {
        return refuse(cx, "InvalidStateError", "There is no entry with this key");
    }
    traverse(cx, &window, key, info)
}

/// `back()` and `forward()`
pub fn go(cx: &mut Cx, is_forward: bool) -> JsResult {
    let window = own(cx)?;
    let options = cx.dict(0)?;
    let info = info(cx, options)?;
    let (entries, at) = known(&window);
    let next = if is_forward { at.checked_add(1) } else { at.checked_sub(1) };
    match next.and_then(|next| entries.get(next)).filter(|_| is_enabled(&window)) {
        Some(entry) => traverse(cx, &window, entry.key.clone(), info),
        None => refuse(cx, "InvalidStateError", "There is no entry in that direction"),
    }
}

/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#performing-a-navigation-api-traversal>
fn traverse(cx: &mut Cx, window: &Rc<Window>, key: String, info: Value) -> JsResult {
    if let Some(reason) = objection(window) {
        return refuse(cx, "InvalidStateError", reason);
    }
    if window.navigable.entries.current().is_some_and(|entry| entry.key == key)
        && let Some(entry) = current(cx, window)
    {
        let result = cx.vm.new_object();
        cx.hold(&[result.into()]);
        for name in ["committed", "finished"] {
            let promise = resolved(cx, entry);
            cx.put(result, name, promise);
        }
        return Ok(result.into());
    }
    let api = &window.navigation;
    let known = api.traversing.borrow().iter().find(|(of, _)| *of == key).map(|(_, tracker)| tracker.clone());
    if let Some(tracker) = known {
        return tracker.result(cx);
    }
    let tracker = Tracker::new(cx, window, info);
    api.traversing.borrow_mut().push((key.clone(), tracker.clone()));
    let own = window.clone();
    let queued = Rc::downgrade(&tracker);
    session::queue_traversal(cx, &window.navigable, move |cx| {
        // A different traversal may already have consumed this tracker.
        let Some(queued) = queued.upgrade() else { return };
        if !own.navigation.traversing.borrow().iter().any(|(_, t)| Rc::ptr_eq(t, &queued)) {
            return;
        }
        // Re-resolve by key, not ID: same-origin replacement preserves the
        // key. A missing or now-current target fails before event dispatch.
        let target = {
            let entries = &own.navigable.entries;
            let all = entries.all.borrow();
            let (visible, at) = super::visible(&own, &all, entries.at.get());
            visible.iter().position(|entry| entry.key == key).filter(|index| *index != at)
        };
        let result = match target {
            Some(_) if is_enabled(&own) => session::traverse_to(cx, &own, &key),
            _ => Err(session::Blocked::Missing),
        };
        if let Err(blocked) = result {
            super::ongoing::not_there(cx, &own, &queued, blocked);
        }
    });
    tracker.result(cx)
}
