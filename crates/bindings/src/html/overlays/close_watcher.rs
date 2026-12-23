//! <https://html.spec.whatwg.org/multipage/interaction.html#close-requests-and-close-watchers>

use super::{dialog, popover};
use crate::dom::{abort, events};
use crate::html::user_activation;
use crate::webidl::Member::{Handler, Method};
use crate::webidl::{Cx, Interface, State, interface};
use crate::window::Window;
use spook_dom::NodeId;
use spook_js::{JsResult, ObjectId, Tracer, Value};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

/// What closes when the user asks for it.
#[derive(Clone, Copy)]
pub enum Closes {
    Popover(NodeId),
    Dialog(NodeId),
    /// A `CloseWatcher`.
    Object(ObjectId),
}

pub struct CloseWatcher {
    window: Weak<Window>,
    closes: Closes,
    is_asking: Cell<bool>,
}

/// The close watchers of a window. Those of a group close together.
pub struct Manager {
    groups: RefCell<Vec<Vec<Rc<CloseWatcher>>>>,
    /// How many groups there may be, which is more after the user did something.
    allowed: Cell<usize>,
    allows_next: Cell<bool>,
}

impl Default for Manager {
    fn default() -> Self {
        Self { groups: RefCell::default(), allowed: Cell::new(1), allows_next: Cell::new(true) }
    }
}

impl Manager {
    pub fn trace(&self, tracer: &mut Tracer) {
        for watcher in self.groups.borrow().iter().flatten() {
            if let Closes::Object(object) = watcher.closes {
                tracer.object(object);
            }
        }
    }

    pub fn user_did_something(&self) {
        if self.allows_next.replace(false) {
            self.allowed.set(self.allowed.get() + 1);
        }
    }
}

impl CloseWatcher {
    fn is_active(&self) -> bool {
        let Some(window) = self.window.upgrade() else { return false };
        let groups = window.close_watchers.groups.borrow();
        groups.iter().flatten().any(|watcher| std::ptr::eq(Rc::as_ptr(watcher), self))
    }

    pub fn destroy(&self) {
        let Some(window) = self.window.upgrade() else { return };
        let mut groups = window.close_watchers.groups.borrow_mut();
        groups.iter_mut().for_each(|group| group.retain(|w| !std::ptr::eq(Rc::as_ptr(w), self)));
        groups.retain(|group| !group.is_empty());
    }
}

/// Adds a close watcher to the window that shows a document.
pub fn establish(cx: &Cx, document: NodeId, closes: Closes) -> Option<Rc<CloseWatcher>> {
    Some(add(&cx.world.window_for(document)?, closes))
}

fn add(window: &Rc<Window>, closes: Closes) -> Rc<CloseWatcher> {
    let watcher =
        Rc::new(CloseWatcher { window: Rc::downgrade(window), closes, is_asking: Cell::new(false) });
    let manager = &window.close_watchers;
    let mut groups = manager.groups.borrow_mut();
    if groups.len() < manager.allowed.get() {
        groups.push(vec![watcher.clone()]);
    } else if let Some(group) = groups.last_mut() {
        group.push(watcher.clone());
    }
    manager.allows_next.set(true);
    watcher
}

fn is_enabled(cx: &Cx, watcher: &CloseWatcher) -> bool {
    match watcher.closes {
        Closes::Dialog(node) => dialog::takes_requests(cx, node),
        Closes::Popover(_) | Closes::Object(_) => true,
    }
}

/// Asks whether something may close, and closes it unless the answer is no.
/// Returns whether to go on with others.
/// <https://html.spec.whatwg.org/multipage/interaction.html#close-watcher-request-close>
pub fn request(cx: &mut Cx, watcher: &Rc<CloseWatcher>, needs_user: bool) -> bool {
    if !watcher.is_active() || !is_enabled(cx, watcher) || watcher.is_asking.get() {
        return true;
    }
    let Some(window) = watcher.window.upgrade().filter(|w| !w.is_closed.get()) else { return true };
    let manager = &window.close_watchers;
    let can_prevent =
        !needs_user || (manager.groups.borrow().len() < manager.allowed.get() && window.user.has_unused());
    let target = match watcher.closes {
        Closes::Dialog(node) => cx.wrap(node).ok(),
        Closes::Object(object) => Some(object.into()),
        Closes::Popover(_) => None,
    };
    watcher.is_asking.set(true);
    let goes_on = target.is_none_or(|target| events::fire(cx, target, "cancel", false, can_prevent));
    watcher.is_asking.set(false);
    if !goes_on {
        user_activation::use_up_history(cx);
        return false;
    }
    close(cx, watcher);
    true
}

fn close(cx: &mut Cx, watcher: &Rc<CloseWatcher>) {
    if !watcher.is_active()
        || !is_enabled(cx, watcher)
        || watcher.window.upgrade().is_none_or(|w| w.is_closed.get())
    {
        return;
    }
    if let Closes::Object(object) = watcher.closes {
        cx.hold(&[object.into()]);
    }
    watcher.destroy();
    match watcher.closes {
        Closes::Dialog(node) => dialog::close_requested(cx, node),
        Closes::Popover(node) => _ = popover::hide(cx, node, true, true, None),
        Closes::Object(object) => _ = events::fire(cx, object.into(), "close", false, false),
    }
}

/// The user wants something to close. Returns whether anything did.
/// <https://html.spec.whatwg.org/multipage/interaction.html#process-close-watchers>
pub fn close_requested(cx: &mut Cx, window: &Rc<Window>) -> bool {
    let manager = &window.close_watchers;
    let group = manager.groups.borrow().last().cloned().unwrap_or_default();
    let mut closed_any = false;
    for watcher in group.iter().rev() {
        closed_any |= is_enabled(cx, watcher);
        if !request(cx, watcher, true) {
            break;
        }
    }
    manager.allowed.set((manager.allowed.get() - 1).max(1));
    closed_any
}

struct Object(RefCell<Option<Rc<CloseWatcher>>>);

impl State for Object {}

fn own(cx: &mut Cx) -> JsResult<Option<Rc<CloseWatcher>>> {
    Ok(cx.state::<Object>()?.0.borrow().clone())
}

pub const CLOSE_WATCHER: Interface = interface("CloseWatcher")
    .extends("EventTarget")
    .constructor(0, |cx| {
        let options = cx.dict(0)?;
        let signal = cx.member(options, "signal")?;
        if signal.is_some_and(|signal| !cx.is(signal, "AbortSignal")) {
            return cx.type_error("The signal is not an AbortSignal");
        }
        let window = cx.window();
        if window.is_closed.get() {
            return cx.throw("InvalidStateError", "The document is not active");
        }
        let value = cx.construct(Object(RefCell::default()))?;
        let Value::Object(object) = value else { return Ok(value) };
        if signal.is_some_and(|signal| abort::is_aborted(cx, signal)) {
            return Ok(value);
        }
        let watcher = add(&window, Closes::Object(object));
        if let Some(state) = cx.state_of::<Object>(value) {
            *state.0.borrow_mut() = Some(watcher.clone());
        }
        if let Some(signal) = signal {
            abort::on_abort(cx, signal, Vec::new(), move |_, _| watcher.destroy());
        }
        Ok(value)
    })
    .members(&[
        Method("requestClose", 0, |cx| {
            if let Some(watcher) = own(cx)? {
                request(cx, &watcher, false);
            }
            Ok(Value::Undefined)
        }),
        Method("close", 0, |cx| {
            if let Some(watcher) = own(cx)? {
                close(cx, &watcher);
            }
            Ok(Value::Undefined)
        }),
        Method("destroy", 0, |cx| {
            if let Some(watcher) = own(cx)? {
                watcher.destroy();
            }
            Ok(Value::Undefined)
        }),
        Handler("oncancel"),
        Handler("onclose"),
    ]);
