//! What shows on top of a page: popovers and dialogs, and how the user closes
//! them.

pub mod close_watcher;
pub mod command;
pub mod dialog;
pub mod fullscreen;
pub mod popover;

use crate::dom::events;
use crate::webidl::Cx;
use close_watcher::CloseWatcher;
use popover::Mode;
use spook_dom::{Document, NodeId};
use spook_js::{JsResult, Value};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

#[derive(Default)]
pub struct Overlays {
    elements: RefCell<HashMap<NodeId, Overlay>>,
    documents: RefCell<HashMap<NodeId, Within>>,
    /// Events that are still to come, by their element and what it is, with the
    /// state that they are about and a number.
    toggles: RefCell<HashMap<(NodeId, Kind), (String, u64)>>,
    count: Cell<u64>,
    /// Open `<details>` that were added to a document and wait for their turn.
    pub arriving: RefCell<HashSet<NodeId>>,
    /// One of the open `<details>` with a name, by the root of their tree and
    /// that name. It may have changed since.
    pub open_details: RefCell<HashMap<(NodeId, String), NodeId>>,
    /// How often all with a name were looked at.
    pub group_lookups: Cell<u32>,
    /// How often popovers and dialogs were opened that a click beside them closes.
    openings: Cell<u64>,
    /// Whether one was opened as the menu that the user pressed the button for,
    /// so that releasing it does not close that again.
    has_menu: Cell<bool>,
    /// Fullscreen events that wait for the next frame.
    fullscreen: RefCell<Vec<fullscreen::Pending>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Popover,
    Dialog,
    Details,
}

/// A popover or a dialog.
#[derive(Clone, Default)]
struct Overlay {
    /// How it was opened, if it closes others.
    opened: Option<Mode>,
    /// What the attribute was, while a change of it closes the popover.
    before: Option<Mode>,
    is_hiding: bool,
    /// What opened it.
    source: Option<NodeId>,
    /// What had the focus before.
    previous: Option<NodeId>,
    watcher: Option<Rc<CloseWatcher>>,
    /// While it is asked to close: the value it will return, and what asked.
    request: Option<Request>,
}

#[derive(Clone, Default)]
struct Request {
    value: Option<String>,
    source: Option<NodeId>,
}

/// The state of a document.
#[derive(Clone, Default)]
struct Within {
    is_showing: bool,
    hiding: u32,
    /// The popover that the first hint belongs to.
    hint_parent: Option<NodeId>,
    popover_pressed: Option<NodeId>,
    dialog_pressed: Option<NodeId>,
    open_dialogs: Vec<NodeId>,
}

/// Why something cannot be shown or hidden.
pub struct Problem(&'static str, &'static str);

const NOT_NOW: Problem = Problem("InvalidStateError", "The element cannot be shown or hidden now");

fn or_throw(cx: &mut Cx, result: Result<(), Problem>) -> JsResult {
    match result {
        Ok(()) => Ok(Value::Undefined),
        Err(Problem(name, message)) => cx.throw(name, message),
    }
}

/// Works on the state of an element.
fn overlay<T>(cx: &Cx, node: NodeId, f: impl FnOnce(&mut Overlay) -> T) -> T {
    f(cx.world.overlays.elements.borrow_mut().entry(node).or_default())
}

fn within<T>(cx: &Cx, document: NodeId, f: impl FnOnce(&mut Within) -> T) -> T {
    f(cx.world.overlays.documents.borrow_mut().entry(document).or_default())
}

fn owner(cx: &Cx, node: NodeId) -> NodeId {
    cx.world.document.borrow().owner(node)
}

/// The elements on top of a document.
fn top_layer(cx: &Cx, document: NodeId) -> Vec<NodeId> {
    let tree = cx.world.document.borrow();
    tree.top_layer().iter().copied().filter(|n| tree.owner(*n) == document).collect()
}

/// A node and what it shows in.
fn flat_ancestors(cx: &Cx, node: NodeId) -> impl Iterator<Item = NodeId> {
    cx.world.document.borrow().flat_ancestors(node).collect::<Vec<_>>().into_iter()
}

/// What has the focus in the document of a node.
fn focused_with(cx: &Cx, node: NodeId) -> Option<NodeId> {
    let document = cx.world.document.borrow();
    document.interaction().focused.filter(|n| document.owner(*n) == document.owner(node))
}

fn is_focus_in(cx: &Cx, node: NodeId) -> bool {
    let focused = cx.world.document.borrow().interaction().focused;
    focused.is_some_and(|n| cx.world.document.borrow().is_shadow_including_ancestor(node, n))
}

/// Sends `beforetoggle`. Returns whether nothing canceled it.
fn before_toggle(cx: &mut Cx, node: NodeId, opens: bool, source: Option<NodeId>) -> bool {
    let Ok(target) = cx.wrap(node) else { return true };
    let states = if opens { ["closed", "open"] } else { ["open", "closed"] };
    let event = toggle_event(cx, "beforetoggle", states, source, opens);
    events::dispatch(cx, target, event)
}

fn toggle_event(
    cx: &mut Cx,
    kind: &str,
    states: [&str; 2],
    source: Option<NodeId>,
    can_cancel: bool,
) -> Value {
    let source = source.and_then(|n| cx.wrap(n).ok()).unwrap_or(Value::Null);
    let [old, new] = states.map(|state| cx.vm.new_string(state));
    let fields = [("oldState", old), ("newState", new), ("source", source)];
    events::create(cx, "ToggleEvent", kind, [false, can_cancel, false], &fields)
}

/// Sends `toggle` soon, once for all changes until then:
/// <https://html.spec.whatwg.org/multipage/interactive-elements.html#queue-a-details-toggle-event-task>
pub fn queue_toggle(cx: &mut Cx, node: NodeId, kind: Kind, opens: bool, source: Option<NodeId>) {
    let Ok(target) = cx.wrap(node) else { return };
    let overlays = &cx.world.overlays;
    let id = overlays.count.replace(overlays.count.get() + 1);
    let old = if opens { "closed" } else { "open" };
    let mut toggles = overlays.toggles.borrow_mut();
    toggles.entry((node, kind)).or_insert_with(|| (old.to_owned(), id)).1 = id;
    drop(toggles);
    let source_object = source.and_then(|n| cx.wrap(n).ok()).unwrap_or(Value::Null);
    cx.queue(vec![target, source_object], move |cx, values| {
        let old = {
            let mut toggles = cx.world.overlays.toggles.borrow_mut();
            let is_last = toggles.get(&(node, kind)).is_some_and(|(_, last)| *last == id);
            if is_last { toggles.remove(&(node, kind)) } else { None }
        };
        let Some((old, _)) = old else { return };
        let new = if opens { "open" } else { "closed" };
        let event = toggle_event(cx, "toggle", [&old, new], source, false);
        events::dispatch(cx, values[0], event);
    });
}

impl Overlays {
    /// Whether something waits for the next frame.
    pub fn has_events(&self) -> bool {
        !self.fullscreen.borrow().is_empty()
    }

    /// A window goes away, and what was on top of its document with it.
    pub fn forget(&self, tree: &RefCell<Document>, document: NodeId) {
        self.documents.borrow_mut().remove(&document);
        self.fullscreen.borrow_mut().retain(|event| event.document != document);
        let mut tree = tree.borrow_mut();
        let is_own = |tree: &Document, n: NodeId| tree.data(n).is_none() || tree.owner(n) == document;
        let gone: Vec<NodeId> = tree.top_layer().iter().copied().filter(|n| is_own(&tree, *n)).collect();
        gone.into_iter().for_each(|node| tree.remove_from_top_layer(node));
        self.elements.borrow_mut().retain(|n, _| !is_own(&tree, *n));
        self.toggles.borrow_mut().retain(|(n, _), _| !is_own(&tree, *n));
        self.open_details.borrow_mut().retain(|_, n| !is_own(&tree, *n));
        self.arriving.borrow_mut().retain(|n| !is_own(&tree, *n));
    }

    /// Forgets about nodes that are gone.
    pub fn sweep(&self, tree: &Document) {
        self.elements.borrow_mut().retain(|n, _| tree.data(*n).is_some());
        self.toggles.borrow_mut().retain(|(n, _), _| tree.data(*n).is_some());
        let has_name = |n: NodeId, name: &str| tree.element(n).is_some_and(|e| e.attr("name") == Some(name));
        let is_there = |root: NodeId, n: NodeId| tree.data(root).is_some() && tree.root_of(n) == root;
        self.open_details.borrow_mut().retain(|(root, name), n| has_name(*n, name) && is_there(*root, *n));
        self.arriving.borrow_mut().retain(|n| tree.data(*n).is_some());
        self.documents.borrow_mut().retain(|n, _| tree.data(*n).is_some());
    }
}

/// Lets the page answer that the user wants a menu, which it may show itself.
pub fn ask_for_menu(cx: &mut Cx, ask: impl FnOnce(&mut Cx) -> bool) -> bool {
    let before = cx.world.overlays.openings.get();
    let allowed = ask(cx);
    let overlays = &cx.world.overlays;
    overlays.has_menu.set(overlays.openings.get() != before);
    allowed
}

fn count_opening(cx: &Cx) {
    let openings = &cx.world.overlays.openings;
    openings.set(openings.get() + 1);
}

/// The user pressed or let go of the mouse on a node:
/// <https://html.spec.whatwg.org/multipage/interactive-elements.html#run-light-dismiss-activities>
pub fn light_dismiss(cx: &mut Cx, target: NodeId, is_press: bool, is_outside: impl Fn(&Cx, NodeId) -> bool) {
    if cx.world.overlays.has_menu.take() && !is_press {
        return;
    }
    popover::light_dismiss(cx, target, is_press);
    dialog::light_dismiss(cx, target, is_press, is_outside);
}
