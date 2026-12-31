//! Elements that get all that the mouse does until it is released:
//! <https://w3c.github.io/pointerevents/#pointer-capture>

use super::input::{self, Mouse};
use crate::webidl::Cx;
use crate::webidl::Member::{self, Method};
use spook_dom::NodeId;
use spook_js::{JsResult, Value};
use std::cell::Cell;

/// The number that the mouse has in events.
pub const MOUSE: i32 = 1;

#[derive(Default)]
pub struct Capture {
    /// The document in which the mouse was pressed.
    pub document: Cell<Option<NodeId>>,
    /// The element that asked for the mouse, and the one that was told it has it.
    wanted: Cell<Option<NodeId>>,
    current: Cell<Option<NodeId>>,
}

impl Capture {
    /// Whether an element has the mouse wherever that is.
    pub fn is_on(&self) -> bool {
        self.current.get().is_some()
    }
}

/// Tells elements that they have the mouse now, or do not anymore. Returns
/// which one has it. The mouse leaves and enters elements in between:
/// <https://w3c.github.io/pointerevents/#process-pending-pointer-capture>
pub fn settle(cx: &mut Cx, mouse: Mouse) -> Option<NodeId> {
    let world = cx.world.clone();
    let capture = &world.input.capture;
    let is_there = |node: &NodeId| world.document.borrow().is_connected(*node);
    let new = capture.wanted.get().filter(is_there);
    capture.wanted.set(new);
    let old = capture.current.replace(new);
    if old != new {
        if let Some(old) = old {
            lose(cx, old, mouse);
        }
        // Listeners may remove it at any time.
        if new.is_some_and(|new| is_there(&new)) {
            input::hover(cx, mouse, new);
        }
        if let Some(new) = new.filter(is_there) {
            input::send(cx, new, "gotpointercapture", mouse, &[]);
            if !is_there(&new) {
                capture.current.set(None);
                lose(cx, new, mouse);
            }
        }
    }
    let new = new.filter(is_there);
    if new.is_none() {
        capture.current.set(None);
    }
    new
}

/// What was removed cannot tell what is around it, so its document hears of it.
fn lose(cx: &mut Cx, old: NodeId, mouse: Mouse) {
    let is_there = cx.world.document.borrow().is_connected(old);
    let told = if is_there { Some(old) } else { cx.world.input.capture.document.get() };
    if let Some(told) = told {
        input::send(cx, told, "lostpointercapture", mouse, &[]);
    }
}

/// The mouse is not pressed anymore.
pub fn end(cx: &mut Cx, mouse: Mouse) {
    cx.world.input.capture.wanted.set(None);
    settle(cx, mouse);
}

/// Fails if there is no such pointer.
fn check(cx: &mut Cx) -> JsResult<NodeId> {
    let node = cx.this_node()?;
    match cx.long(0)? {
        MOUSE => Ok(node),
        _ => cx.throw("NotFoundError", "There is no such pointer"),
    }
}

fn has_mouse(cx: &Cx, node: NodeId) -> bool {
    cx.world.input.capture.wanted.get() == Some(node)
}

pub const ELEMENT_CAPTURE: &[Member] = &[
    Method("setPointerCapture", 1, |cx| {
        let node = check(cx)?;
        if !cx.world.document.borrow().is_connected(node) {
            return cx.throw("InvalidStateError", "The element is not in a document");
        }
        if cx.world.input.pointer.get().target().is_some() {
            return cx.throw("InvalidStateError", "The pointer is locked");
        }
        let capture = &cx.world.input.capture;
        // Other documents must not take what the user does in this one.
        if cx.world.input.is_pressed() && capture.document.get() == Some(cx.world.info_document(node)) {
            capture.wanted.set(Some(node));
        }
        Ok(Value::Undefined)
    }),
    Method("releasePointerCapture", 1, |cx| {
        let node = check(cx)?;
        if has_mouse(cx, node) {
            cx.world.input.capture.wanted.set(None);
        }
        Ok(Value::Undefined)
    }),
    Method("hasPointerCapture", 1, |cx| {
        let (node, id) = (cx.this_node()?, cx.long(0)?);
        Ok((id == MOUSE && has_mouse(cx, node)).into())
    }),
];
