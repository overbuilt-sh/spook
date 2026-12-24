//! What the mouse does at the end of text controls: the arrows of a field for a
//! number, and what empties a search.

use super::activation::fire_input;
use super::input::{self, Mouse};
use super::{forms, timers};
use crate::webidl::{Cx, world_of};
use spook_dom::NodeId;
use spook_dom::forms::Sign;
use spook_js::Value;

/// An arrow that the mouse holds.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Held {
    node: NodeId,
    is_up: bool,
    /// No other has this one.
    id: u32,
    has_counted: bool,
}

/// How long until a held arrow goes on counting, and how fast it does.
const PATIENCE: f64 = 400.0;
const PAUSE: f64 = 60.0;

/// The mouse was pressed. Returns whether that was on something at the end.
pub fn press(cx: &mut Cx, node: NodeId, mouse: Mouse) -> bool {
    let [left, top] = cx.world.window_for(node).map_or([0.0; 2], |window| input::place_of(cx, &window));
    match cx.view_of(node).sign_at(node, mouse.x - left, mouse.y - top) {
        None => return false,
        Some((Sign::Clear, _)) => input::clear(cx, node),
        Some((Sign::Arrows, is_up)) => {
            let id = cx.world.next_timer.get();
            cx.world.input.held_arrow.set(Some(Held { node, is_up, id, has_counted: false }));
            count(cx, id);
            count_later(cx, id, PATIENCE);
        }
    }
    true
}

fn count(cx: &mut Cx, id: u32) -> bool {
    let Some(held) = cx.world.input.held_arrow.get().filter(|held| held.id == id) else { return false };
    let can = {
        let document = cx.world.document.borrow();
        let is_fixed = document.element(held.node).is_none_or(|e| e.attr("readonly").is_some());
        document.is_connected(held.node) && !is_fixed && !document.is_disabled(held.node)
    };
    if !can || forms::step_by(cx, held.node, if held.is_up { 1.0 } else { -1.0 }) != Some(true) {
        return false;
    }
    cx.world.input.held_arrow.set(Some(Held { has_counted: true, ..held }));
    fire_input(cx, held.node);
    true
}

fn count_later(cx: &mut Cx, id: u32, delay: f64) {
    let go_on = cx.vm.new_function_from("", 0, move |vm, _| {
        if let Some(world) = world_of(vm) {
            let cx = &mut Cx::new(vm, &world);
            if count(cx, id) {
                count_later(cx, id, PAUSE);
            }
        }
        Ok(Value::Undefined)
    });
    timers::start(cx, go_on.into(), Vec::new(), delay, false);
}

/// The button was let go.
pub fn release(cx: &mut Cx) {
    let Some(Held { node, has_counted: true, .. }) = cx.world.input.held_arrow.take() else { return };
    if cx.world.document.borrow().is_connected(node) {
        forms::changed(cx, node);
        input::remember(cx);
    }
}
