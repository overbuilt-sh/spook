//! Range input defaults run after the page has had a chance to cancel them.

use super::{Key, Mouse, activation, events, forms, place_of};
use crate::webidl::Cx;
use spook_dom::forms::range::Slider;
use spook_dom::{Element, NodeId};

#[derive(Clone, Copy)]
pub(super) struct Drag {
    pub node: NodeId,
    before: f64,
    bounds: (f64, f64),
    /// Pointer position and offset from the center when grabbing the thumb.
    /// A press on the track instead moves the center to the pointer.
    grab: Option<(f64, f64)>,
    changed: bool,
}

fn is_slider(element: &Element) -> bool {
    element.is_html("input") && element.attr("type").is_some_and(|kind| kind.eq_ignore_ascii_case("range"))
}

/// Listeners can replace the control, change its bounds or disable it.
fn current(cx: &Cx, node: NodeId) -> Option<(Slider, f64)> {
    let document = cx.world.document.borrow();
    let element = document.element(node)?;
    if !is_slider(element)
        || document.interaction().focused != Some(node)
        || !document.is_connected(node)
        || document.is_disabled(node)
        || document.is_inert(node)
    {
        return None;
    }
    let slider = Slider::new(element);
    let value = slider.sanitize(&document.control_value(node));
    Some((slider, value))
}

fn input(cx: &mut Cx, node: NodeId, next: f64) {
    forms::set_value(cx, node, &next.to_string());
    activation::fire_input(cx, node);
}

fn commit(cx: &mut Cx, node: NodeId, before: f64) {
    if current(cx, node).is_some_and(|(_, value)| value != before) {
        events::fire_at(cx, node, "change", true, false);
    }
}

fn position(cx: &Cx, node: NodeId, mouse: Mouse) -> Option<(f64, f64)> {
    let window = cx.world.window_for(node)?;
    let [x, y] = place_of(cx, &window);
    window.view.slider_at(node, mouse.x - x, mouse.y - y)
}

pub(super) fn press(cx: &mut Cx, node: NodeId, mouse: Mouse) {
    let Some((slider, before)) = current(cx, node) else { return };
    let Some((at, radius)) = position(cx, node, mouse) else { return };
    let offset = at - slider.fraction(before);
    let grab = (offset.abs() <= radius).then_some((at, offset));
    let next = if grab.is_some() { before } else { slider.at(at) };
    let changed = next != before;
    let bounds = (slider.min, slider.max);
    cx.world.input.slider.set(Some(Drag { node, before, bounds, grab, changed }));
    if changed {
        input(cx, node, next);
    }
}

pub(super) fn drag(cx: &mut Cx, mouse: Mouse) {
    let Some(mut drag) = cx.world.input.slider.take() else { return };
    let Some((slider, value)) = current(cx, drag.node) else { return };
    let Some((at, _)) = position(cx, drag.node, mouse) else { return };
    let next = match drag.grab {
        // With step=any even the rounding error of a round trip through
        // the track fraction could otherwise count as a change.
        Some((start, _)) if at == start && drag.bounds == (slider.min, slider.max) => {
            slider.snap(drag.before)
        }
        Some((_, offset)) => slider.at(at - offset),
        None => slider.at(at),
    };
    drag.changed |= next != value;
    cx.world.input.slider.set(Some(drag));
    if next != value {
        input(cx, drag.node, next);
    }
}

pub(super) fn release(cx: &mut Cx, mouse: Mouse) {
    // Some hosts coalesce the last move with the release. Never replay a
    // move already seen by a listener, which may have set its own value.
    if cx.world.input.pointer.get().position() != Some((mouse.x, mouse.y)) {
        drag(cx, mouse);
    }
    if let Some(drag) = cx.world.input.slider.take()
        && drag.changed
    {
        commit(cx, drag.node, drag.before);
    }
}

pub(super) fn takes_key(cx: &Cx, node: NodeId, key: &Key) -> bool {
    let modifiers = key.modifiers;
    !modifiers.control
        && !modifiers.meta
        && !modifiers.alt
        && matches!(
            key.key.as_str(),
            "ArrowLeft" | "ArrowRight" | "ArrowUp" | "ArrowDown" | "Home" | "End" | "PageUp" | "PageDown"
        )
        && cx.world.document.borrow().element(node).is_some_and(is_slider)
        && !cx.world.document.borrow().is_disabled(node)
}

pub(super) fn key(cx: &mut Cx, node: NodeId, key: &Key) {
    let Some((slider, value)) = current(cx, node) else { return };
    let key = key.key.as_str();
    let next = match key {
        "Home" => slider.snap(slider.min),
        "End" => slider.snap(slider.max),
        _ => {
            // Along the track, arrows move toward that physical end. Across
            // the track, Up and Right increase the value.
            let start = cx
                .view_of(node)
                .layout_style(node)
                .map_or(3, |style| style.writing.side(if style.rtl { 1 } else { 3 }));
            let increase = match key {
                "ArrowLeft" => start == 1,
                "ArrowRight" => start != 1,
                "ArrowUp" => start != 0,
                "ArrowDown" => start == 0,
                _ => key == "PageUp",
            };
            slider.advance(value, increase, matches!(key, "PageUp" | "PageDown"))
        }
    };
    if next != value {
        let focus = cx.world.input.focus_revision.get();
        input(cx, node, next);
        if cx.world.input.focus_revision.get() == focus {
            commit(cx, node, value);
        }
    }
}
