//! What gets the focus when a page is new:
//! <https://html.spec.whatwg.org/multipage/interaction.html#the-autofocus-attribute>

use super::{focus, location, navigable::Navigable, navigation};
use crate::dom::mutation;
use crate::webidl::Cx;
use crate::window::Window;
use spook_dom::NodeId;
use spook_net::policies::Sandbox;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// Of the page itself, for all documents in it.
#[derive(Debug, Default)]
pub struct Autofocus {
    candidates: RefCell<Vec<NodeId>>,
    is_over: Cell<bool>,
}

impl Autofocus {
    pub fn is_waiting(&self) -> bool {
        !self.candidates.borrow().is_empty()
    }

    fn end(&self) {
        self.candidates.take();
        self.is_over.set(true);
    }
}

/// The windows around one, from the inside out, with itself.
fn around(window: &Rc<Window>) -> impl Iterator<Item = Rc<Window>> + use<> {
    let outer = |navigable: &Rc<Navigable>| navigable.parent.clone();
    let navigables = std::iter::successors(Some(window.navigable.clone()), outer);
    navigables.filter_map(|navigable| navigable.window())
}

/// Whether the user can get to a document: it is the one that its window shows,
/// and so are all around it.
fn is_reachable(window: &Rc<Window>) -> bool {
    navigation::is_active(window) && around(window).all(|outer| navigation::is_active(&outer))
}

/// An element is in a document now.
pub fn connected(cx: &Cx, node: NodeId) {
    if mutation::attr(cx, node, "autofocus").is_none() || !super::is_shown(cx, node) {
        return;
    }
    let Some(window) = cx.world.window_for(node) else { return };
    // This is one of the features that start by themselves.
    if !window.sandbox.allows(Sandbox::SCRIPTS) || around(&window).any(|outer| outer.origin != window.origin)
    {
        return;
    }
    let Some(top) = window.navigable.top().window().filter(|top| !top.autofocus.is_over.get()) else {
        return;
    };
    let mut candidates = top.autofocus.candidates.borrow_mut();
    candidates.retain(|known| *known != node);
    candidates.push(node);
    top.view.wake_for_frame();
}

/// Gives the focus to the first element that can have it, in the window of a
/// page: <https://html.spec.whatwg.org/multipage/interaction.html#flush-autofocus-candidates>
pub fn flush(cx: &mut Cx) {
    let top = cx.window();
    let now = cx.world.document.borrow().interaction();
    let is_own = |window: &Rc<Window>| Rc::ptr_eq(&window.navigable.top(), &top.navigable);
    // The address may only be followed once everything is there.
    let has_target = |cx: &Cx, window: &Rc<Window>| {
        let (own, document) = (window.document.get(), cx.world.document.borrow());
        document.target().is_some_and(|target| document.owner(target) == own)
            || location::indicated(&document, own, &cx.world.info(own).url.borrow()).is_some()
    };
    let has_focus = now.focused.and_then(|node| cx.world.window_for(node)).is_some_and(|own| is_own(&own));
    if has_focus || has_target(cx, &top) {
        return top.autofocus.end();
    }
    loop {
        let Some(node) = top.autofocus.candidates.borrow().first().copied() else { return };
        let window = cx
            .world
            .window_for(node)
            .filter(|own| super::is_shown(cx, node) && is_own(own) && is_reachable(own));
        if window.as_ref().is_some_and(|window| window.view.holds_scripts()) {
            return;
        }
        top.autofocus.candidates.borrow_mut().remove(0);
        let window = window.filter(|window| !around(window).any(|outer| has_target(cx, &outer)));
        if let Some(node) = window.and_then(|_| focus::delegate(cx, node)) {
            top.autofocus.end();
            focus::run(cx, node);
            cx.view_of(node).reveal(node);
            return;
        }
    }
}

/// Something else on the page asked for the focus, as a dialog does.
pub fn end(cx: &Cx, node: NodeId) {
    let Some(window) = cx.world.window_for(node) else { return };
    if let Some(top) = window.navigable.top().window().filter(|top| top.origin == window.origin) {
        top.autofocus.end();
    }
}
