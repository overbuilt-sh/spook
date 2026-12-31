//! <https://fullscreen.spec.whatwg.org/>
//!
//! This only lets an element fill the page, or the frame that it is in and those
//! around that. Whether the window takes over the screen is for the browser to
//! say: it sees what a page wants, and can have it leave again at any time.

use super::popover;
use crate::dom::events;
use crate::html::{html_name, is_shown, user_activation};
use crate::webidl::Cx;
use crate::window::Window;
use spook_dom::{Document, Namespace, NodeId};
use spook_js::{Error, JsResult, Value};
use spook_net::policies::Feature;
use std::rc::Rc;

/// An event that waits for the next frame.
pub(super) struct Pending {
    pub(super) document: NodeId,
    node: NodeId,
    kind: &'static str,
}

/// The window that shows a document, if one still does.
fn window_of(cx: &Cx, document: NodeId) -> Option<Rc<Window>> {
    let window = cx.world.window_for(document)?;
    (window.document.get() == document && !window.is_closed.get()).then_some(window)
}

pub fn enabled(cx: &Cx, document: NodeId) -> bool {
    window_of(cx, document).is_some() && cx.world.info(document).policies().permits(Feature::FULLSCREEN, None)
}

/// The element of a document that fills it.
fn current(cx: &Cx, document: NodeId) -> Option<NodeId> {
    cx.world.document.borrow().fullscreen_element(document)
}

pub fn element(cx: &mut Cx) -> JsResult {
    let root = cx.this_node()?;
    let tree = cx.world.document.borrow();
    let target = tree.fullscreen_element(tree.owner(root));
    let seen = target.map(|n| events::retarget(cx, n, Some(root))).filter(|&n| tree.root_of(n) == root);
    drop(tree);
    cx.wrap_opt(seen)
}

/// Tells a document of a change or an error in the next frame.
fn tell(cx: &Cx, document: NodeId, node: NodeId, kind: &'static str) {
    if window_of(cx, document).is_some() {
        cx.world.overlays.fullscreen.borrow_mut().push(Pending { document, node, kind });
        cx.world.embedder.wake_for_frame();
    }
}

/// The element that a document is in.
fn container(cx: &Cx, document: NodeId) -> Option<NodeId> {
    window_of(cx, document)?.navigable.container
}

/// The documents around one, from the inside.
fn around(cx: &Cx, document: NodeId) -> impl Iterator<Item = NodeId> {
    std::iter::successors(Some(document), |inner| Some(cx.world.info_document(container(cx, *inner)?)))
        .skip(1)
}

/// Sends the events of a frame, those of outer documents first:
/// <https://fullscreen.spec.whatwg.org/#run-the-fullscreen-steps>
pub fn run_steps(cx: &mut Cx) {
    let mut events = cx.world.overlays.fullscreen.take();
    events.sort_by_cached_key(|event| around(cx, event.document).count());
    for Pending { document, node, kind } in events {
        let Some(window) = window_of(cx, document) else { continue };
        cx.in_realm(window.realm, |cx| {
            let is_there = is_shown(cx, node) && cx.world.info_document(node) == document;
            let Ok(target) = cx.wrap(if is_there { node } else { document }) else { return };
            let event = events::create(cx, "Event", kind, [true, false, true], &[]);
            events::dispatch(cx, target, event);
        });
    }
}

/// <https://fullscreen.spec.whatwg.org/#fullscreen-element-ready-check>
fn is_ready(cx: &Cx, node: NodeId, document: NodeId) -> bool {
    cx.world.info_document(node) == document
        && is_shown(cx, node)
        && enabled(cx, document)
        && !popover::is_open(cx, node)
}

/// Whether the user lets an element fill the page now, which counts once.
fn may_enter(cx: &Cx, node: NodeId, document: NodeId) -> bool {
    let is_known = cx.world.document.borrow().element(node).is_some_and(|e| match e.namespace {
        Namespace::Html => e.name != "dialog",
        Namespace::Svg => e.name == "svg",
        Namespace::MathMl => e.name == "math",
        _ => false,
    });
    let may = is_known
        && is_ready(cx, node, document)
        && window_of(cx, document).is_some_and(|window| window.user.is_active());
    if may {
        user_activation::use_up(&cx.world);
    }
    may
}

/// <https://fullscreen.spec.whatwg.org/#dom-element-requestfullscreen>
pub fn request(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let options = cx.dict(0)?;
    if let Some(lock) = cx.member_string(options, "keyboardLock")?
        && !matches!(lock.as_str(), "browser" | "none")
    {
        return cx.type_error("Invalid keyboardLock");
    }
    if let Some(ui) = cx.member_string(options, "navigationUI")?
        && !matches!(ui.as_str(), "auto" | "show" | "hide")
    {
        return cx.type_error("Invalid navigationUI");
    }
    let document = cx.world.info_document(node);
    if window_of(cx, document).is_none() {
        return cx.type_error("The document is inactive");
    }
    // The window may be gone once this is needed.
    let Err(Error::Exception(failure)) = cx.type_error::<Value>("Cannot enter fullscreen") else {
        return Ok(Value::Undefined);
    };
    cx.hold(&[failure]);
    let target = cx.wrap(node)?;
    let may = may_enter(cx, node, document);
    let promise = cx.vm.new_host_promise();
    // A window that goes away must not leave the promise as it is.
    cx.world.clone().queue_for(None, vec![promise.into(), failure, target], move |cx, values| {
        let is_in = may && enter_now(cx, node, document);
        if !is_in {
            tell(cx, document, node, "fullscreenerror");
        }
        cx.vm.settle_promise(promise, if is_in { Ok(Value::Undefined) } else { Err(values[1]) });
    });
    Ok(promise.into())
}

/// The same for the controls of a film, which nobody waits for.
pub fn enter(cx: &mut Cx, node: NodeId) {
    let document = cx.world.info_document(node);
    if !may_enter(cx, node, document) || !enter_now(cx, node, document) {
        tell(cx, document, node, "fullscreenerror");
    }
}

/// Lets an element fill its document, and the frames that this is in fill
/// theirs. Returns false if that is not possible anymore.
fn enter_now(cx: &mut Cx, node: NodeId, document: NodeId) -> bool {
    if !is_ready(cx, node, document) {
        return false;
    }
    let mut chain = vec![(node, document)];
    chain.extend(
        std::iter::once(document)
            .chain(around(cx, document))
            .filter_map(|document| container(cx, document))
            .map(|container| (container, cx.world.info_document(container))),
    );
    chain.retain(|(node, document)| current(cx, *document) != Some(*node));
    for (node, document) in &chain {
        if let Some(window) = window_of(cx, *document) {
            cx.in_realm(window.realm, |cx| popover::hide_around(cx, *node));
        }
    }
    // Listeners for that may have changed anything.
    let is_there = |(node, document): &(NodeId, NodeId)| {
        is_shown(cx, *node) && cx.world.info_document(*node) == *document
    };
    if !is_ready(cx, node, document) || !chain.iter().all(is_there) {
        return false;
    }
    for (element, document) in chain {
        let is_frame = element == node && html_name(cx, node) == "iframe";
        cx.world.document.borrow_mut().enter_fullscreen(element, is_frame);
        tell(cx, document, element, "fullscreenchange");
    }
    true
}

/// <https://fullscreen.spec.whatwg.org/#dom-document-exitfullscreen>
pub fn exit(cx: &mut Cx) -> JsResult {
    let document = cx.this_node()?;
    if window_of(cx, document).is_none() || current(cx, document).is_none() {
        return cx.type_error("No element is fullscreen");
    }
    let promise = cx.vm.new_host_promise();
    cx.world.clone().queue_for(None, vec![promise.into()], move |cx, _| {
        exit_now(cx, document);
        cx.vm.settle_promise(promise, Ok(Value::Undefined));
    });
    Ok(promise.into())
}

fn has_flag(tree: &Document, node: NodeId) -> bool {
    tree.element(node).and_then(|e| e.extra.as_ref()).is_some_and(|e| e.fullscreen)
}

/// Whether an element is fullscreen, or was and has another one above it.
pub fn is_in(cx: &Cx, node: NodeId) -> bool {
    has_flag(&cx.world.document.borrow(), node)
}

/// All elements of a document that are fullscreen, the last above the others.
fn all(cx: &Cx, document: NodeId) -> Vec<NodeId> {
    let tree = cx.world.document.borrow();
    let is_own = |node: &NodeId| tree.owner(*node) == document && has_flag(&tree, *node);
    tree.top_layer().iter().copied().filter(is_own).collect()
}

/// Whether nothing in a document is fullscreen once its current element is not.
fn is_simple(cx: &Cx, document: NodeId) -> bool {
    all(cx, document).len() == 1
}

/// The document around one, if it only shows a frame in fullscreen because of
/// what is in there.
fn follows(cx: &Cx, document: NodeId) -> Option<NodeId> {
    let frame = container(cx, document)?;
    let outer = cx.world.info_document(frame);
    let by_itself = {
        let tree = cx.world.document.borrow();
        tree.element(frame).and_then(|e| e.extra.as_ref()).is_some_and(|e| e.fullscreen_frame)
    };
    // Something else may show above it, which this has nothing to do with.
    (!by_itself && current(cx, outer) == Some(frame)).then_some(outer)
}

/// <https://fullscreen.spec.whatwg.org/#collect-documents-to-unfullscreen>
fn leaving(cx: &Cx, document: NodeId) -> Vec<NodeId> {
    let next = |inner: &NodeId| is_simple(cx, *inner).then(|| follows(cx, *inner)).flatten();
    std::iter::successors(Some(document).filter(|d| current(cx, *d).is_some()), next).collect()
}

/// <https://fullscreen.spec.whatwg.org/#exit-fullscreen>
fn exit_now(cx: &Cx, mut document: NodeId) {
    let mut documents = leaving(cx, document);
    let Some(&last) = documents.last() else { return };
    if is_simple(cx, last) && container(cx, last).is_none() {
        // Nothing is left, so it goes for everything inside as well.
        document = last;
        documents = vec![last];
    }
    for document in documents {
        if let Some(node) = current(cx, document) {
            cx.world.document.borrow_mut().remove_from_top_layer(node);
            tell(cx, document, node, "fullscreenchange");
        }
    }
    for window in cx.world.open_windows() {
        let inner = window.document.get();
        if around(cx, inner).any(|outer| outer == document) {
            clear(cx, inner);
        }
    }
}

/// Takes all elements of a document out of fullscreen.
fn clear(cx: &Cx, document: NodeId) {
    if let Some(node) = current(cx, document) {
        tell(cx, document, node, "fullscreenchange");
    }
    for node in all(cx, document) {
        cx.world.document.borrow_mut().remove_from_top_layer(node);
    }
}

/// The user or the browser wants a page out of fullscreen. Returns whether it
/// was in there: <https://fullscreen.spec.whatwg.org/#fully-exit-fullscreen>
pub fn leave(cx: &Cx, document: NodeId) -> bool {
    let mut below = all(cx, document);
    if below.pop().is_none() {
        return false;
    }
    for node in below {
        cx.world.document.borrow_mut().remove_from_top_layer(node);
    }
    exit_now(cx, document);
    true
}

/// Goes on with the documents around one that nothing is fullscreen in anymore.
fn exit_around(cx: &Cx, outer: NodeId) {
    let Some(frame) = current(cx, outer) else { return };
    cx.world.queue_for(None, Vec::new(), move |cx, _| {
        if current(cx, outer) == Some(frame) {
            exit_now(cx, outer);
        }
    });
}

/// <https://fullscreen.spec.whatwg.org/#removing-steps>
pub fn removed(cx: &mut Cx, node: NodeId) {
    let tree = cx.world.document.borrow();
    if tree.top_layer().is_empty() || !has_flag(&tree, node) {
        return;
    }
    let document = tree.owner(node);
    let is_current = tree.fullscreen_element(document) == Some(node);
    drop(tree);
    let outer = if is_current { leaving(cx, document).get(1).copied() } else { None };
    cx.world.document.borrow_mut().remove_from_top_layer(node);
    if is_current {
        tell(cx, document, node, "fullscreenchange");
    }
    if let Some(outer) = outer {
        exit_around(cx, outer);
    }
}

/// A window is about to show another document, or none.
pub fn unloading(cx: &Cx, window: &Window) {
    let document = window.document.get();
    if current(cx, document).is_some()
        && let Some(outer) = follows(cx, document)
    {
        exit_around(cx, outer);
    }
}
