//! <https://fullscreen.spec.whatwg.org/>

use super::popover;
use crate::dom::events;
use crate::html::{is_shown, user_activation};
use crate::webidl::Cx;
use spook_dom::{Namespace, NodeId};
use spook_js::{JsResult, Value};

pub fn enabled(cx: &Cx, document: NodeId) -> bool {
    cx.world
        .window_for(document)
        .is_some_and(|w| w.document.get() == document && w.navigable.container.is_none())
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
    if cx.world.document.borrow().fullscreen_element(document) != Some(node) {
        popover::hide_around(cx, node);
        if !is_shown(cx, node) || cx.world.info_document(node) != document || popover::is_open(cx, node) {
            queue(cx, document, node, "fullscreenerror");
            return cx.type_error("The fullscreen target changed");
        }
        cx.world.document.borrow_mut().enter_fullscreen(node);
        queue(cx, document, node, "fullscreenchange");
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
    let mut tree = cx.world.document.borrow_mut();
    let Some(node) = tree.fullscreen_element(document) else { return false };
    tree.remove_from_top_layer(node);
    if all {
        while let Some(other) = tree.fullscreen_element(document) {
            tree.remove_from_top_layer(other);
        }
    }
    drop(tree);
    queue(cx, document, node, "fullscreenchange");
    true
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
    cx.world.document.borrow_mut().remove_from_top_layer(node);
    if current {
        queue(cx, document, node, "fullscreenchange");
    }
}
