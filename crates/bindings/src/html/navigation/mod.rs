//! <https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigation-api>

mod entry;
mod event;
mod methods;
mod ongoing;

pub use entry::{DESTINATION, ENTRY};
pub use event::{CHANGE_EVENT, CONTROLLER, NAVIGATE_EVENT};
pub use ongoing::{
    ACTIVATION, TRANSITION, abort_while, arrived, can_stop, gone, holds_traversal, refused, swap,
};

use super::navigable::{Navigable, Trip};
use super::{form_data, structured_clone};
use crate::dom::events;
use crate::embedder::{Entry, Kind, State as Stored};
use crate::webidl::Member::{Get, Handler, Method};
use crate::webidl::{Cx, Interface, State, interface};
use crate::window::Window;
use spook_dom::NodeId;
use spook_js::{JsResult, Tracer, Value};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use url::Url;

use ongoing::{Ongoing, Tracker};

/// What the navigation API knows in a window.
#[derive(Default)]
pub struct Api {
    /// The objects for entries, by their IDs.
    objects: RefCell<Vec<(String, Value)>>,
    ongoing: RefCell<Option<Rc<Ongoing>>>,
    /// Of a method that is about to navigate.
    upcoming: RefCell<Option<Rc<Tracker>>>,
    /// Of methods that wait for the history, by the keys of their entries.
    traversing: RefCell<Vec<(String, Rc<Tracker>)>>,
    /// Of the navigation that goes on.
    tracker: RefCell<Option<Rc<Tracker>>>,
    transition: Cell<Option<Value>>,
    /// Whether the window goes away for good, which its listeners hear once.
    is_ending: Cell<bool>,
    /// Whether the focus moved since the navigation began.
    focus_moved: Cell<bool>,
    /// A traversal whose listeners agreed already.
    agreed: RefCell<Option<String>>,
    /// Whether what was agreed on is about to be shown.
    refused: RefCell<Option<String>>,
    /// How the document came here, and from where.
    pub(super) activation: RefCell<Option<(&'static str, Option<Entry>, Entry)>>,
}

impl Api {
    pub fn trace(&self, tracer: &mut Tracer) {
        self.objects.borrow().iter().for_each(|(_, object)| tracer.value(*object));
        self.transition.get().iter().for_each(|object| tracer.value(*object));
        if let Some(ongoing) = &*self.ongoing.borrow() {
            ongoing.trace(tracer);
        }
        let traversing = self.traversing.borrow();
        let all = traversing.iter().map(|(_, tracker)| tracker);
        all.chain(self.upcoming.borrow().iter()).chain(self.tracker.borrow().iter()).for_each(|tracker| {
            tracker.trace(tracer);
        });
    }

    pub fn focus_moved(&self) {
        self.focus_moved.set(true);
    }

    pub(super) fn was_traversal(&self) -> bool {
        matches!(&*self.activation.borrow(), Some(("traverse", ..)))
    }
}

/// Only replacement can expose an outgoing entry outside the visible list.
/// Decide this at activation time, even if script first reads Navigation later.
pub(super) fn began(window: &Window, kind: &Kind, from: Option<Entry>, mut entry: Entry) {
    let mut from = from.filter(|old| {
        if old.origin != window.origin {
            return false;
        }
        let entries = &window.navigable.entries;
        let all = entries.all.borrow();
        let (list, _) = visible(window, &all, entries.at.get());
        *kind == Kind::Replace || list.iter().any(|e| e.id == old.id && e.origin == window.origin)
    });
    // The lazy activation snapshots never restore classic history state.
    entry.state = None;
    if let Some(old) = &mut from {
        old.state = None;
    }
    *window.navigation.activation.borrow_mut() = Some((name_of(kind), from, entry));
}

pub(super) fn restore_activation(cx: &mut Cx, window: &Rc<Window>, from: Option<Entry>, entry: Entry) {
    if !is_enabled(window) || entry.origin != window.origin {
        return;
    }
    began(window, &Kind::Traverse(entry.id.clone()), from, entry);
    if is_used(window)
        && let Ok(nav) = object(cx, window)
        && let Some(owner) = cx.state_of::<Owner>(nav)
    {
        ongoing::refresh_activation(cx, window, owner.activation.get());
    }
}

/// Who asks for a navigation, and what for.
#[derive(Clone, Copy, Debug, Default)]
pub struct Cause {
    /// The user did it, but on the page.
    pub is_by_user: bool,
    pub element: Option<NodeId>,
}

/// The window that a `navigation` is of. Functions of other windows use it too.
struct Owner {
    window: RefCell<Weak<Window>>,
    activation: Cell<Value>,
}

impl State for Owner {
    fn trace(&self, tracer: &mut Tracer) {
        // A retained Navigation still parses URLs against its own document
        // after detachment, before checking whether the document is active.
        tracer.value(self.activation.get());
        if let Some(window) = self.window.borrow().upgrade() {
            tracer.object(window.global);
        }
    }
}

pub fn of_window(cx: &mut Cx) -> JsResult {
    let window = cx.window();
    object(cx, &window)
}

fn object(cx: &mut Cx, window: &Rc<Window>) -> JsResult {
    let outer = std::mem::replace(&mut cx.this, window.this.into());
    let owner = Rc::downgrade(window);
    let object = cx.in_realm(window.realm, |cx| {
        cx.cached("navigation", |cx| {
            // Keep the original wrappers reachable from Navigation even after
            // a nested commit unlinks them from the live entry list.
            let activation = ongoing::activation(cx, window)?;
            cx.hold(&[activation]);
            cx.create("Navigation", Owner { window: owner.into(), activation: activation.into() })
        })
    });
    cx.this = outer;
    object
}

/// The first document of a frame took over the global object of the empty one.
/// `navigation` belongs to that object, not to the document, so it stays with
/// its listeners: <https://html.spec.whatwg.org/multipage/nav-history-apis.html#window-navigation-api>
pub fn taken_over(cx: &mut Cx, window: &Rc<Window>) {
    if !is_used(window) {
        return;
    }
    let Ok(object) = object(cx, window) else { return };
    let Some(owner) = cx.state_of::<Owner>(object) else { return };
    owner.window.replace(Rc::downgrade(window));
    let activation = cx.in_realm(window.realm, |cx| ongoing::activation(cx, window));
    owner.activation.set(activation.unwrap_or(Value::Null));
}

/// Whether anyone has ever asked for the `navigation` of a window. Without that
/// nobody can hear of anything.
fn is_used(window: &Window) -> bool {
    window.platform.cache.borrow().iter().any(|(name, _)| *name == "navigation")
}

/// Whether the window shows its document, which has an origin and an address:
/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#has-entries-and-events-disabled>
fn is_enabled(window: &Rc<Window>) -> bool {
    is_active(window) && !window.navigable.is_initial.get() && window.origin.is_tuple()
}

pub(crate) fn is_active(window: &Rc<Window>) -> bool {
    !window.is_closed.get()
        && !window.navigable.is_closed.get()
        && window.navigable.window().is_some_and(|shown| Rc::ptr_eq(&shown, window))
}

/// The entries that a window may know of: those next to its own that belong to
/// the same origin. Returns the place of the first and of the current one.
fn known(window: &Window) -> (Vec<Entry>, usize) {
    let entries = &window.navigable.entries;
    let all = entries.all.borrow();
    let (list, at) = visible(window, &all, entries.at.get());
    (list.to_vec(), at)
}

fn visible<'a>(window: &Window, all: &'a [Entry], at: usize) -> (&'a [Entry], usize) {
    let is_own = |entry: &Entry| entry.origin == window.origin;
    let first =
        all[..at.min(all.len())].iter().rposition(|entry| !is_own(entry)).map_or(0, |place| place + 1);
    let count = all[first..].iter().take_while(|entry| is_own(entry)).count();
    (&all[first..first + count], at - first)
}

fn own(cx: &mut Cx) -> JsResult<Rc<Window>> {
    let window = cx.state::<Owner>()?.window.borrow().upgrade();
    match window {
        Some(window) => Ok(window),
        None => cx.throw("InvalidStateError", "The window is gone"),
    }
}

/// The object for an entry in a window, always the same one.
fn wrap(cx: &mut Cx, window: &Rc<Window>, entry: &Entry) -> Value {
    let known = window.navigation.objects.borrow().iter().find(|(id, _)| *id == entry.id).map(|(_, o)| *o);
    known.unwrap_or_else(|| {
        // An activation or traversal may supply an older copy of a live entry.
        let snapshot = {
            let entries = &window.navigable.entries;
            let all = entries.all.borrow();
            let (list, _) = visible(window, &all, entries.at.get());
            list.iter()
                .find(|live| live.id == entry.id && live.origin == entry.origin)
                .unwrap_or(entry)
                .clone()
        };
        let state = entry::HistoryEntry::new(window, snapshot);
        state.listed.set(true);
        let object = cx.in_realm(window.realm, |cx| cx.create("NavigationHistoryEntry", state));
        let object = object.unwrap_or_default();
        window.navigation.objects.borrow_mut().push((entry.id.clone(), object));
        object
    })
}

fn current(cx: &mut Cx, window: &Rc<Window>) -> Option<Value> {
    if !is_enabled(window) {
        return None;
    }
    let entry = window.navigable.entries.current()?;
    Some(wrap(cx, window, &entry))
}

/// A retained wrapper still exposes its last snapshot after disposal.
fn keep(cx: &Cx, window: &Window, object: Value, state: Stored) {
    let Some(wrapper) = cx.state_of::<entry::HistoryEntry>(object) else { return };
    let id = {
        let mut entry = wrapper.entry.borrow_mut();
        entry.own = Some(state.clone());
        if !wrapper.listed.get() {
            return;
        }
        entry.id.clone()
    };
    super::history::keep(cx, window, id, state);
}

fn load_state(cx: &mut Cx, state: Option<&Stored>) -> JsResult {
    state.map_or(Ok(Value::Undefined), |state| structured_clone::load(cx, state))
}

pub const NAVIGATION: Interface = interface("Navigation").extends("EventTarget").members(&[
    Method("entries", 0, |cx| {
        let window = own(cx)?;
        let entries = if is_enabled(&window) { known(&window).0 } else { Vec::new() };
        let objects = entries.iter().map(|entry| wrap(cx, &window, entry)).collect();
        Ok(cx.vm.new_array(objects).into())
    }),
    Get("currentEntry", |cx| {
        let window = own(cx)?;
        if window.navigation.is_ending.get()
            && window.origin.is_tuple()
            && let Some(entry) = window.navigable.entries.current()
        {
            return Ok(wrap(cx, &window, &entry));
        }
        Ok(current(cx, &window).unwrap_or(Value::Null))
    }),
    Method("updateCurrentEntry", 1, methods::update_current_entry),
    Get("transition", |cx| {
        let window = own(cx)?;
        if !is_enabled(&window) || window.origin != cx.window().origin {
            return Ok(Value::Null);
        }
        Ok(window.navigation.transition.get().unwrap_or(Value::Null))
    }),
    Get("activation", |cx| {
        let window = own(cx)?;
        if !is_enabled(&window) {
            return Ok(Value::Null);
        }
        Ok(cx.state::<Owner>()?.activation.get())
    }),
    Get("canGoBack", |cx| {
        let window = own(cx)?;
        Ok((is_enabled(&window) && known(&window).1 > 0).into())
    }),
    Get("canGoForward", |cx| {
        let window = own(cx)?;
        let (entries, at) = known(&window);
        Ok((is_enabled(&window) && at + 1 < entries.len()).into())
    }),
    Method("navigate", 1, methods::navigate),
    Method("reload", 0, methods::reload),
    Method("traverseTo", 1, methods::traverse_to),
    Method("back", 0, |cx| methods::go(cx, false)),
    Method("forward", 0, |cx| methods::go(cx, true)),
    Handler("onnavigate"),
    Handler("onnavigatesuccess"),
    Handler("onnavigateerror"),
    Handler("oncurrententrychange"),
]);

/// The name of a kind of navigation in scripts.
fn name_of(kind: &Kind) -> &'static str {
    match kind {
        Kind::New => "push",
        Kind::Replace => "replace",
        Kind::Reload => "reload",
        Kind::Traverse(_) => "traverse",
    }
}

/// The current entry of a window is another one of the same document, or
/// changed: <https://html.spec.whatwg.org/multipage/nav-history-apis.html#update-the-navigation-api-entries-for-a-same-document-navigation>
///
/// `before` are the entries as they were, and `from` the current one of them.
/// The document has another current entry:
/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#update-the-navigation-api-entries-for-a-same-document-navigation>
///
/// Handlers of the navigation start in here, and those that are done at once
/// complete it. That is before `popstate`, which the caller fires.
pub fn entry_changed(cx: &mut Cx, window: &Rc<Window>, before: &[Entry], from: Option<&Entry>, kind: &Kind) {
    if !is_used(window) || !is_enabled(window) {
        return;
    }
    let Some(from) = from.filter(|entry| entry.origin == window.origin) else { return };
    let old = wrap(cx, window, from);
    let disposed = before.iter().position(|entry| entry.id == from.id).map_or_else(Vec::new, |at| {
        let (list, _) = visible(window, before, at);
        let own = list.iter().filter(|entry| entry.origin == window.origin);
        take_disposed(cx, window, own.map(|entry| entry.id.as_str()))
    });
    cx.hold(&disposed);
    cx.hold(&[old]);
    if matches!(kind, Kind::Traverse(_)) {
        ongoing::commit_traversal(cx, window);
    }
    // Listeners can start another navigation, which has handlers of its own.
    let ongoing = window.navigation.ongoing.borrow().clone();
    let tracker = window.navigation.tracker.borrow().clone();
    cx.as_script(|cx| {
        if let (Some(tracker), Some(entry)) = (tracker, current(cx, window)) {
            tracker.committed(cx, entry);
        }
        let kind = cx.vm.new_string(name_of(kind));
        fire_change(cx, window, kind, old);
        dispose(cx, window, &disposed);
        if let Some(ongoing) = ongoing {
            ongoing::entered(cx, window, &ongoing);
        }
    });
}

fn fire_change(cx: &mut Cx, window: &Rc<Window>, kind: Value, from: Value) {
    let Ok(target) = object(cx, window) else { return };
    cx.in_realm(window.realm, |cx| {
        let fields = [("navigationType", kind), ("from", from)];
        let event = events::create(
            cx,
            "NavigationCurrentEntryChangeEvent",
            "currententrychange",
            [false; 3],
            &fields,
        );
        events::dispatch(cx, target, event);
    });
}

/// Wrappers are created lazily. Dispose in the old entry list's order, not
/// the order in which script first read them. Unlink the whole batch before
/// any listener can reenter. A replacement keeps the key but changes the ID.
fn take_disposed<'a>(cx: &Cx, window: &Window, before: impl Iterator<Item = &'a str>) -> Vec<Value> {
    let entries = &window.navigable.entries;
    let all = entries.all.borrow();
    let (now, _) = visible(window, &all, entries.at.get());
    let mut objects = window.navigation.objects.borrow_mut();
    let mut disposed = Vec::new();
    for old in before {
        let Some(index) = objects.iter().position(|(id, _)| id == old) else { continue };
        let wrapper = cx.state_of::<entry::HistoryEntry>(objects[index].1);
        if let Some(current) = now.iter().find(|current| current.id == old) {
            // A restored list may contain newer state for a surviving entry.
            if let Some(wrapper) = wrapper {
                let mut snapshot = wrapper.entry.borrow_mut();
                snapshot.clone_from(current);
                snapshot.state = None;
            }
        } else {
            if let Some(wrapper) = wrapper {
                wrapper.listed.set(false);
            }
            disposed.push(objects.swap_remove(index).1);
        }
    }
    disposed
}

fn dispose(cx: &mut Cx, window: &Rc<Window>, objects: &[Value]) {
    for &object in objects {
        if !is_enabled(window) {
            break;
        }
        cx.in_realm(window.realm, |cx| events::fire(cx, object, "dispose", false, false));
    }
}

/// Only existing wrappers can have disposal listeners.
pub(super) fn observed(window: &Rc<Window>) -> Vec<String> {
    let objects = window.navigation.objects.borrow();
    if objects.is_empty() || !is_enabled(window) {
        return Vec::new();
    }
    let entries = &window.navigable.entries;
    let all = entries.all.borrow();
    let (list, _) = visible(window, &all, entries.at.get());
    list.iter()
        .filter(|entry| entry.origin == window.origin && objects.iter().any(|(id, _)| *id == entry.id))
        .map(|entry| entry.id.clone())
        .collect()
}

/// Entries lost while inactive or through another frame's commit. Publish
/// the list now; the task roots its targets until after pageshow or commit.
pub fn forget(cx: &Cx, window: &Rc<Window>, before: &[String]) {
    if before.is_empty() || !is_enabled(window) {
        return;
    }
    let disposed = take_disposed(cx, window, before.iter().map(String::as_str));
    if !disposed.is_empty() {
        cx.world.queue_for(Some(window), disposed, |cx, objects| {
            let window = cx.window();
            dispose(cx, &window, objects);
        });
    }
}

/// Asks the listeners of a window whether it may go to an address. Returns
/// false if it does not, or if they do that themselves.
/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#fire-a-push/replace/reload-navigate-event>
pub fn may_go(cx: &mut Cx, window: &Rc<Window>, going: Going) -> bool {
    event::ask(cx, window, going)
}

/// A navigation that listeners may hear of.
pub struct Going {
    pub url: Url,
    pub kind: Kind,
    /// Whether the document stays.
    pub stays: bool,
    /// Whether it is because of `history.pushState()` or `replaceState()`, and
    /// what that stores.
    pub classic: Option<Stored>,
    /// What the navigation API stores.
    pub own: Option<Stored>,
    pub cause: Cause,
    /// What a form sends.
    pub form: Option<form_data::Entries>,
    /// The name of the file, if this is a download.
    pub download: Option<String>,
    /// Where it goes, if that is an entry.
    pub entry: Option<Entry>,
}

impl Going {
    pub fn to(url: Url, kind: Kind, stays: bool) -> Self {
        Self {
            url,
            kind,
            stays,
            classic: None,
            own: None,
            cause: Cause::default(),
            form: None,
            download: None,
            entry: None,
        }
    }

    /// The same because of who asked for a trip.
    pub fn by(self, trip: &Trip) -> Self {
        Self { cause: trip.reason, ..self }
    }
}

/// Asks the listeners of the current window about saving something as a file. The
/// page stays, so for them it ends as if it was given up:
/// <https://html.spec.whatwg.org/multipage/links.html#downloading-hyperlinks>
pub fn may_download(cx: &mut Cx, url: &Url, name: Option<&str>, cause: Cause) -> bool {
    let window = cx.window();
    let download = Some(name.unwrap_or_default().to_owned());
    let goes_on = may_go(cx, &window, Going { cause, download, ..Going::to(url.clone(), Kind::New, false) });
    if goes_on {
        ongoing::abort_all(cx, &window);
    }
    goes_on
}

/// Asks the listeners of a window about going to one of its entries.
pub fn may_traverse(cx: &mut Cx, navigable: &Rc<Navigable>, entry: &Entry) -> bool {
    let Some(window) = navigable.window().filter(is_active) else { return true };
    // An embedder traversal can leave the contiguous same-origin entry list.
    if entry.origin != window.origin || !is_used(&window) {
        return true;
    }
    if !known(&window).0.iter().any(|e| e.id == entry.id) {
        return true;
    }
    let api = &window.navigation;
    if api.agreed.take().is_some_and(|id| id == entry.id) {
        // The first pass stopped before is_wanted could consume the refusal.
        // This pass resumes that same traversal without dispatching again.
        api.refused.take();
        return true;
    }
    let stays = entry.document == window.serial;
    let going = Going {
        entry: Some(entry.clone()),
        own: entry.own.clone(),
        ..Going::to(entry.url.clone(), Kind::Traverse(entry.id.clone()), stays)
    };
    let goes_on = event::ask(cx, &window, going);
    *api.refused.borrow_mut() = (!goes_on).then(|| entry.id.clone());
    goes_on
}

/// Whether nothing kept a window from going to an entry. Asks only once.
pub fn is_wanted(window: &Window, id: &str) -> bool {
    window.navigation.refused.take().is_none_or(|refused| refused != id)
}
