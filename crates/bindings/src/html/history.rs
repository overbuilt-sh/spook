//! <https://html.spec.whatwg.org/multipage/nav-history-apis.html#the-history-interface>

use super::navigation::{self, Going};
use super::script::ReadyState;
use super::{location, navigable, session, structured_clone};
use crate::dom::events;
use crate::embedder::{self, Entry, Kind, Navigation, Sight};
use crate::webidl::Member::{Attr, Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use crate::window::Window;
use spook_js::{JsResult, Value};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};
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

/// Whether scripts change the history so often that this one no longer counts.
/// Chrome and Firefox allow as much.
/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#shared-history-push/replace-state-steps>
fn is_too_often(window: &Window) -> bool {
    const LIMIT: u32 = 200;
    const TIME: Duration = Duration::from_secs(10);
    let (start, count) = window.history_calls.get();
    let (start, count) = match start.filter(|start| start.elapsed() < TIME) {
        Some(start) => (start, count),
        None => (Instant::now(), 0),
    };
    window.history_calls.set((Some(start), count.saturating_add(1)));
    count >= LIMIT
}

fn go(cx: &mut Cx, by: i32) -> JsResult {
    if is_too_often(&cx.window()) {
        return Ok(Value::Undefined);
    }
    match by {
        0 => location::reload(cx),
        _ => {
            let navigable = cx.window().navigable.clone();
            session::traverse_by(cx, &navigable, by);
        }
    }
    Ok(Value::Undefined)
}

pub const HISTORY: Interface = interface("History").members(&[
    Get("length", |cx| in_own(cx, |cx| Ok(session::length(cx, &cx.window().navigable).into()))),
    Attr(
        "scrollRestoration",
        |cx| {
            in_own(cx, |cx| {
                let entries = &cx.window().navigable.entries;
                let manual =
                    entries.all.borrow().get(entries.at.get()).is_some_and(|e| e.manual_scroll.get());
                cx.new_string(if manual { "manual" } else { "auto" })
            })
        },
        |cx| {
            in_own(cx, |cx| {
                let value = cx.string(0)?;
                let entries = &cx.window().navigable.entries;
                if matches!(value.as_str(), "auto" | "manual")
                    && let Some(entry) = entries.all.borrow().get(entries.at.get())
                {
                    entry.manual_scroll.set(value == "manual");
                }
                Ok(Value::Undefined)
            })
        },
    ),
    Get("state", |cx| in_own(cx, current_state)),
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

/// The History object's traced cache owns the live value. A popstate event
/// uses this same value even when script shadows the public getter.
fn current_state(cx: &mut Cx) -> JsResult {
    cx.cached("state", |cx| {
        let document = cx.window().document.get();
        let state = cx.world.info(document).state.borrow().clone();
        state.map_or(Ok(Value::Null), |state| structured_clone::load(cx, &state))
    })
}

/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#shared-history-push/replace-state-steps>
fn change(cx: &mut Cx, replace: bool) -> JsResult {
    // Web IDL converts both strings before the algorithm serializes data.
    // Even the unused title can run script or throw during conversion.
    cx.string(1)?;
    let address = cx.nullable_string(2)?;
    let state = structured_clone::store_for_storage(cx, cx.arg(0))?;
    let document = cx.window().document.get();
    let current = cx.world.info(document).url.borrow().clone();
    let mut url = current.clone();
    if let Some(address) = address
        && !address.is_empty()
    {
        let new = cx.world.resolve(document, &address);
        match new.filter(|new| can_become(&current, new)) {
            Some(new) => url = new,
            None => return cx.throw("SecurityError", "The document cannot have this address"),
        }
    }
    let (state, window) = (embedder::State::new(state), cx.window());
    if is_too_often(&window) {
        return Ok(Value::Undefined);
    }
    // Nobody can go back to where nothing was.
    let kind = if replace || window.navigable.is_initial.get() { Kind::Replace } else { Kind::New };
    let going = Going { classic: Some(state.clone()), ..Going::to(url.clone(), kind.clone(), true) };
    if navigation::may_go(cx, &window, going) {
        update(cx, url, &kind, Some(state), None, Change::Address);
    }
    Ok(Value::Undefined)
}

/// Why the document of a window gets another entry.
pub enum Change {
    /// Only its address is another one.
    Address,
    /// It goes to another part, which `hashchange` tells of, or to the text that
    /// these directives name.
    Fragment(Option<String>),
}

/// Gives the document of this window another entry:
/// <https://html.spec.whatwg.org/multipage/browsing-the-web.html#url-and-history-update-steps>
pub fn update(
    cx: &mut Cx,
    url: Url,
    kind: &Kind,
    state: Option<embedder::State>,
    own: Option<embedder::State>,
    change: Change,
) {
    let (is_fragment, text) = match change {
        Change::Address => (false, None),
        Change::Fragment(text) => (true, text),
    };
    let window = cx.window();
    let (document, entries) = (window.document.get(), &window.navigable.entries);
    let (before, from) = (entries.all.borrow().clone(), entries.current());
    let info = cx.world.info(document);
    // URL-only updates inherit the serialized snapshot without restoring it.
    // Explicit null/undefined are serialized values too. An ordinary fragment
    // navigation, unlike a URL rewrite, resets classic state to null.
    let state = if is_fragment || state.is_some() {
        info.state.borrow_mut().clone_from(&state);
        forget_state(cx);
        state
    } else {
        info.state.borrow().clone()
    };
    let entry = Entry {
        state,
        own,
        manual_scroll: Rc::new(from.as_ref().is_some_and(|e| e.manual_scroll.get()).into()),
        origin: window.origin.clone(),
        referrer_policy: info.policies().referrer(),
        made: from.as_ref().and_then(|entry| entry.made.clone()),
        ..Entry::new(url.clone(), window.serial)
    };
    let entry = session::commit(cx, &window.navigable, kind, entry);
    let replace = *kind != Kind::New;
    let previous_scroll = cx.view().scroll().map(|value| value as f32);
    let change = if is_fragment {
        Some((entry.id.clone(), location::moved(cx, url)))
    } else {
        *info.url.borrow_mut() = url;
        super::loads::base_changed(cx, document);
        None
    };
    cx.view().navigate(Navigation::SameDocument {
        entry,
        replace,
        previous_scroll,
        scrolls: is_fragment,
        text: text.clone(),
    });
    let stream = window.scripts.rewrites.get();
    navigation::entry_changed(cx, &window, &before, from.as_ref(), kind);
    if window.scripts.rewrites.get() != stream {
        return;
    }
    // Fragment navigations fire popstate even on a same-URL replacement.
    // pushState and replaceState never do, even if they change the hash.
    if let Some((id, change)) = change {
        popstate(cx, &window, change);
        // Publish the entry before dispatch, but scroll only after handlers
        // return. A nested navigation owns its own fragment and focus.
        let current = || entries.current().filter(|entry| entry.id == id && !window.is_closed.get());
        let Some(entry) = current() else { return };
        if let Some(text) = text.filter(|_| window.view.awaits_fragment()) {
            let is_loading = cx.world.info(document).ready.get() != ReadyState::Complete;
            match navigable::go_to_text(cx, &window, &text) {
                Sight::Shown(Some(node)) if current().is_some() => {
                    // The keyboard goes on from there, but what the text is in
                    // does not get the focus.
                    cx.world.input.start.after(&cx.world.document.borrow(), node);
                    return;
                }
                Sight::Shown(_) | Sight::Hidden(_) => return,
                // It may be in what is still to come. The host does the same
                // for the page itself.
                Sight::Missing if is_loading => {
                    if !Rc::ptr_eq(&window.navigable, &cx.world.main()) {
                        window.navigable.wait_for_text(text);
                    }
                    return;
                }
                Sight::Missing if entry.url.fragment().is_none_or(str::is_empty) || current().is_none() => {
                    return;
                }
                Sight::Missing => {}
            }
        }
        let fragment = entry.url.fragment().unwrap_or("");
        if window.view.awaits_fragment()
            && !location::reveal_target(cx, &window, fragment)
            && cx.world.info(document).ready.get() != ReadyState::Complete
        {
            // Documents go to their fragment again once they are loaded.
            return;
        }
        if current().is_some() && window.view.finish_fragment(fragment) {
            location::focus_target(cx, &id);
        }
    }
}

/// Serialization can run script, so the entry may have moved or been replaced.
pub fn keep(cx: &Cx, window: &Window, id: String, own: embedder::State) {
    let entries = &window.navigable.entries;
    let mut all = entries.all.borrow_mut();
    let Some(entry) = all.iter_mut().find(|entry| entry.id == id && entry.origin == window.origin) else {
        return;
    };
    entry.own = Some(own.clone());
    drop(all);
    if Rc::ptr_eq(&window.navigable, &cx.world.main()) {
        window.view.navigate(Navigation::Note { id, own });
    }
}

/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#can-have-its-url-rewritten>
pub fn can_become(from: &Url, to: &Url) -> bool {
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
        platform.cache.retain(|(name, _)| *name != "state");
    }
}

/// Install a changed entry once, before any listener can read history.state.
pub(super) fn restore_entry(cx: &mut Cx, entry: &Entry) -> (Url, Url) {
    let window = cx.window();
    let document = window.document.get();
    cx.world.info(document).state.borrow_mut().clone_from(&entry.state);
    forget_state(cx);
    // Handlers of `popstate` already see the new address.
    window.view.set_address(&entry.url);
    location::moved(cx, entry.url.clone())
}

/// The current entry changed to another one of the same document, where `from`
/// was before.
pub fn traversed(cx: &mut Cx, entry: &Entry, from: Option<&Entry>) {
    let change = restore_entry(cx, entry);
    let window = cx.window();
    let before = window.navigable.entries.all.borrow().clone();
    let stream = window.scripts.rewrites.get();
    navigation::entry_changed(cx, &window, &before, from, &Kind::Traverse(entry.id.clone()));
    if window.scripts.rewrites.get() != stream {
        return;
    }
    // Handlers that intercepted this have started, and may be done already.
    popstate(cx, &window, change);
}

/// Tells a document that is shown again of the entry that it has now.
pub(super) fn finish_traversal(cx: &mut Cx, entry: &Entry, change: (Url, Url)) {
    let window = cx.window();
    popstate(cx, &window, change);
    if !window.is_closed.get() && window.navigable.entries.current().is_some_and(|now| now.id == entry.id) {
        navigation::arrived(cx, &window);
    }
}

fn popstate(cx: &mut Cx, window: &Window, change: (Url, Url)) {
    if window.is_closed.get() {
        return;
    }
    let outer = std::mem::replace(&mut cx.this, window.this.into());
    let history = of_window(cx).unwrap_or_default();
    cx.this = history;
    let value = current_state(cx).unwrap_or(Value::Null);
    cx.this = outer;
    cx.hold(&[value]);
    let event = events::create(cx, "PopStateEvent", "popstate", [false; 3], &[("state", value)]);
    let stream = window.scripts.rewrites.get();
    events::dispatch(cx, window.this.into(), event);
    // A handler can navigate again. Queue its hashchange first and retain
    // this navigation's original URLs, even if history was rewritten.
    if !window.is_closed.get() && window.scripts.rewrites.get() == stream {
        location::queue_hashchange(cx, change);
    }
}
