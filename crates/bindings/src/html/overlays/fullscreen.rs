//! <https://fullscreen.spec.whatwg.org/>

use super::popover;
use crate::dom::events;
use crate::html::{is_shown, user_activation};
use crate::webidl::Cx;
use spook_dom::{Namespace, NodeId};
use spook_js::{JsResult, Value};
use spook_net::policies::Feature;

pub fn enabled(cx: &Cx, document: NodeId) -> bool {
    cx.world.window_for(document).is_some_and(|w| w.document.get() == document)
        && cx.world.info(document).policies().permits(Feature::FULLSCREEN, None)
}

pub fn element(cx: &mut Cx) -> JsResult {
    let root = cx.this_node()?;
    let tree = cx.world.document.borrow();
    let target = tree.fullscreen_element(tree.owner(root));
    let seen = target.map(|n| events::retarget(cx, n, Some(root))).filter(|&n| tree.root_of(n) == root);
    drop(tree);
    cx.wrap_opt(seen)
}

fn queue(cx: &mut Cx, document: NodeId, node: NodeId, kind: &'static str) {
    let Ok(target) = cx.wrap(node) else { return };
    cx.queue(vec![target], move |cx, values| {
        let target = if is_shown(cx, node) && cx.world.info_document(node) == document {
            values[0]
        } else if let Ok(target) = cx.wrap(document) {
            target
        } else {
            return;
        };
        let event = events::create(cx, "Event", kind, [true, false, true], &[]);
        events::dispatch(cx, target, event);
    });
}

pub fn request(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let options = cx.dict(0)?;
    if let Some(ui) = cx.member_string(options, "navigationUI")?
        && !matches!(ui.as_str(), "auto" | "show" | "hide")
    {
        return cx.type_error("Invalid navigationUI");
    }
    enter(cx, node)
}

pub fn enter(cx: &mut Cx, node: NodeId) -> JsResult {
    let document = cx.world.info_document(node);
    let Some(window) = cx.world.window_for(document) else {
        return cx.type_error("The document is inactive");
    };
    let allowed = cx.world.document.borrow().element(node).is_some_and(|e| match e.namespace {
        Namespace::Html => e.name != "dialog",
        Namespace::Svg => e.name == "svg",
        Namespace::MathMl => e.name == "math",
        _ => false,
    });
    if !allowed
        || !enabled(cx, document)
        || !is_shown(cx, node)
        || popover::is_open(cx, node)
        || !window.user.is_active()
    {
        queue(cx, document, node, "fullscreenerror");
        return cx.type_error("Cannot enter fullscreen");
    }
    user_activation::use_up(&cx.world);
    let mut chain = vec![(document, node)];
    let mut current = window;
    while let Some(frame) = current.navigable.container {
        let Some(parent) = cx.world.window_for(frame) else {
            queue(cx, document, node, "fullscreenerror");
            return cx.type_error("The frame is no longer active");
        };
        chain.push((parent.document.get(), frame));
        current = parent;
    }
    for &(_, target) in chain.iter().rev() {
        popover::hide_around(cx, target);
    }
    // Hiding a popover can run script. Validate the whole chain before changing it.
    for &(owner, target) in &chain {
        if !is_shown(cx, target) || cx.world.info_document(target) != owner || popover::is_open(cx, target) || !enabled(cx, owner) {
            queue(cx, document, node, "fullscreenerror");
            return cx.type_error("The fullscreen target changed");
        }
    }
    for (owner, target) in chain.into_iter().rev() {
        if cx.world.document.borrow().fullscreen_element(owner) != Some(target) {
            cx.world.document.borrow_mut().enter_fullscreen(target);
            queue(cx, owner, target, "fullscreenchange");
        }
    }
    Ok(Value::Undefined)
}

pub fn exit(cx: &mut Cx) -> JsResult {
    let document = cx.this_node()?;
    if !leave(cx, document, false) {
        return cx.type_error("No element is fullscreen");
    }
    Ok(Value::Undefined)
}

pub fn leave(cx: &mut Cx, document: NodeId, all: bool) -> bool {
    let mut owner = document;
    loop {
        let tree = cx.world.document.borrow();
        let Some(node) = tree.fullscreen_element(owner) else { return false };
        let Some(frame) = cx.world.window_for(owner).and_then(|w| w.navigable.container) else { break };
        if !all && tree.top_layer().iter().any(|&other| other != node && tree.owner(other) == owner && tree.element(other).and_then(|e| e.extra.as_ref()).is_some_and(|e| e.fullscreen)) {
            break;
        }
        if tree.fullscreen_element(tree.owner(frame)) != Some(frame) {
            break;
        }
        owner = tree.owner(frame);
    }
    clear(cx, owner, all);
    true
}

fn clear(cx: &mut Cx, document: NodeId, all: bool) {
    let mut tree = cx.world.document.borrow_mut();
    let Some(node) = tree.fullscreen_element(document) else { return };
    let frame = tree.element(node).is_some_and(|e| e.is_html("iframe"));
    tree.remove_from_top_layer(node);
    if all {
        while let Some(other) = tree.fullscreen_element(document) {
            tree.remove_from_top_layer(other);
        }
    }
    drop(tree);
    queue(cx, document, node, "fullscreenchange");
    if frame || all {
        for child in cx.world.open_windows() {
            if child.navigable.container.is_some_and(|container| container == node || (all && cx.world.info_document(container) == document)) {
                clear(cx, child.document.get(), true);
            }
        }
    }
}

pub fn removed(cx: &mut Cx, node: NodeId) {
    let tree = cx.world.document.borrow();
    if tree.top_layer().is_empty()
        || !tree.element(node).and_then(|e| e.extra.as_ref()).is_some_and(|e| e.fullscreen)
    {
        return;
    }
    let document = tree.owner(node);
    let current = tree.fullscreen_element(document) == Some(node);
    drop(tree);
    if current {
        leave(cx, document, false);
    } else {
        cx.world.document.borrow_mut().remove_from_top_layer(node);
    }
}
