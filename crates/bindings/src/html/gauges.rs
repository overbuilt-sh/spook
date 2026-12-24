//! Controls that show how much of something there is: sliders, `<progress>` and
//! `<meter>`.

use super::activation::fire_input;
use super::input::{self, Mouse};
use super::{forms, reflect};
use crate::dom::events;
use crate::webidl::Cx;
use spook_dom::{Document, Element, NodeId};

/// How long the handle of a slider is, in CSS pixels.
pub const HANDLE: f64 = 16.0;

/// How well a `<meter>` does:
/// <https://html.spec.whatwg.org/multipage/form-elements.html#the-meter-element>
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Good,
    Fair,
    Bad,
}

/// The numbers of a `<meter>`, within their limits.
#[derive(Clone, Copy, Debug)]
pub struct Meter {
    pub min: f64,
    pub max: f64,
    pub low: f64,
    pub high: f64,
    pub optimum: f64,
    pub value: f64,
}

fn read(element: &Element, name: &str) -> Option<f64> {
    element.attr(name).and_then(reflect::parse_float)
}

impl Meter {
    pub fn of(element: &Element) -> Self {
        let read = |name: &str| read(element, name);
        let min = read("min").unwrap_or(0.0);
        let max = read("max").unwrap_or(1.0).max(min);
        let low = read("low").unwrap_or(min).clamp(min, max);
        let high = read("high").unwrap_or(max).clamp(low, max);
        let optimum = read("optimum").unwrap_or((min + max) / 2.0).clamp(min, max);
        let value = read("value").unwrap_or(0.0).clamp(min, max);
        Self { min, max, low, high, optimum, value }
    }

    /// How much of it is full, from 0 to 1.
    pub fn share(&self) -> f64 {
        if self.max > self.min { (self.value - self.min) / (self.max - self.min) } else { 0.0 }
    }

    pub fn level(&self) -> Level {
        let Self { low, high, optimum, value, .. } = *self;
        let (is_good, is_fair) = if optimum < low {
            (value <= low, value <= high)
        } else if optimum > high {
            (value >= high, value >= low)
        } else {
            ((low..=high).contains(&value), true)
        };
        match (is_good, is_fair) {
            (true, _) => Level::Good,
            (_, true) => Level::Fair,
            _ => Level::Bad,
        }
    }
}

/// The value and the maximum of a `<progress>`, without a value if nobody knows.
pub fn progress(element: &Element) -> (Option<f64>, f64) {
    let max = read(element, "max").filter(|max| *max > 0.0).unwrap_or(1.0);
    (read(element, "value").map(|value| value.clamp(0.0, max)), max)
}

fn is_slider(document: &Document, node: NodeId) -> bool {
    document.element(node).is_some_and(|e| e.is_html("input") && e.input_type() == "range")
}

/// Where the handle of a slider is, from 0 to 1.
pub fn slider(document: &Document, node: NodeId) -> Option<f64> {
    let element = document.element(node).filter(|_| is_slider(document, node))?;
    let (min, max) = forms::range_limits(element);
    let value = forms::value(document, node).parse().unwrap_or(min);
    Some(if max > min { ((value - min) / (max - min)).clamp(0.0, 1.0) } else { 0.0 })
}

/// A slider that the mouse moves.
pub struct Sliding {
    node: NodeId,
    /// The value it had before.
    before: String,
    /// How far from the middle of the handle the mouse took it.
    grab: f64,
}

/// How far along a slider the mouse is, and how far that is at most, both without
/// half a handle at each end, and how long the handle is.
fn place(cx: &mut Cx, node: NodeId, mouse: Mouse) -> Option<(f64, f64, f64)> {
    let window = cx.world.window_for(node)?;
    let [left, top] = input::place_of(cx, &window);
    let view = cx.view_of(node);
    let area = view.boxes(node).first().copied()?;
    let is_vertical =
        view.computed_value(node, None, "writing-mode").is_some_and(|mode| mode != "horizontal-tb");
    let is_reversed =
        view.computed_value(node, None, "direction").is_some_and(|direction| direction == "rtl");
    let (at, length) = if is_vertical {
        (mouse.y - top - area.y, area.height)
    } else {
        (mouse.x - left - area.x, area.width)
    };
    let at = if is_reversed { length - at } else { at };
    let handle = HANDLE * view.zoom(node);
    Some((at - handle / 2.0, length - handle, handle))
}

/// Gives a slider the value at a share of its length. Returns whether it is
/// another one.
fn slide_to(cx: &mut Cx, node: NodeId, share: f64) -> bool {
    let limits = cx.world.document.borrow().element(node).map(forms::range_limits);
    let Some((min, max)) = limits.filter(|(min, max)| min < max) else { return false };
    forms::enter_number(cx, node, min + share.clamp(0.0, 1.0) * (max - min))
}

/// The mouse was pressed. Returns whether that was on a slider.
pub fn press(cx: &mut Cx, node: NodeId, mouse: Mouse) -> bool {
    let (share, before) = {
        let document = cx.world.document.borrow();
        let Some(share) = slider(&document, node) else { return false };
        (share, forms::value(&document, node))
    };
    let Some((at, length, handle)) = place(cx, node, mouse) else { return true };
    let off = at - share * length;
    let grab = if off.abs() <= handle / 2.0 { off } else { 0.0 };
    *cx.world.input.sliding.borrow_mut() = Some(Sliding { node, before, grab });
    drag(cx, mouse);
    true
}

/// The mouse moved with its button pressed.
pub fn drag(cx: &mut Cx, mouse: Mouse) {
    let sliding = cx.world.input.sliding.borrow().as_ref().map(|sliding| (sliding.node, sliding.grab));
    let Some((node, grab)) = sliding else { return };
    // A script may have changed or disabled it.
    let is_there = {
        let document = cx.world.document.borrow();
        document.is_connected(node) && is_slider(&document, node) && !document.is_disabled(node)
    };
    let Some((at, length, _)) = place(cx, node, mouse).filter(|(_, length, _)| is_there && *length > 0.0)
    else {
        return;
    };
    // While it stays in the hand, the value is the one it had.
    if slide_to(cx, node, (at - grab) / length) {
        fire_input(cx, node);
    }
}

/// The button was let go.
pub fn release(cx: &mut Cx) {
    let Some(Sliding { node, before, .. }) = cx.world.input.sliding.take() else { return };
    let is_changed = {
        let document = cx.world.document.borrow();
        document.is_connected(node) && forms::value(&document, node) != before
    };
    if is_changed {
        events::fire_at(cx, node, "change", true, false);
    }
}

/// What a key does to a slider. Returns whether it is one, and the key for it.
pub fn key(cx: &mut Cx, node: NodeId, key: &str) -> bool {
    let (share, is_reversed) = {
        let document = cx.world.document.borrow();
        let Some(share) = slider(&document, node) else { return false };
        (share, document.is_rtl(node))
    };
    let large = |by: f64| (Some(share + by), 0.0);
    let (share, steps) = match key {
        "ArrowUp" => (None, 1.0),
        "ArrowDown" => (None, -1.0),
        "ArrowRight" => (None, if is_reversed { -1.0 } else { 1.0 }),
        "ArrowLeft" => (None, if is_reversed { 1.0 } else { -1.0 }),
        "PageUp" => large(0.1),
        "PageDown" => large(-0.1),
        "Home" => (Some(0.0), 0.0),
        "End" => (Some(1.0), 0.0),
        _ => return false,
    };
    let is_changed = match share {
        Some(share) => slide_to(cx, node, share),
        None => match forms::step_by(cx, node, steps) {
            Some(is_changed) => is_changed,
            // Any value is allowed, so there are no steps.
            None => {
                let share = slider(&cx.world.document.borrow(), node).unwrap_or(0.0);
                slide_to(cx, node, share + steps / 100.0)
            }
        },
    };
    if is_changed {
        fire_input(cx, node);
        events::fire_at(cx, node, "change", true, false);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meters_know_how_well_they_do() {
        let level = |optimum: f64, value: f64| {
            Meter { min: 0.0, max: 100.0, low: 30.0, high: 70.0, optimum, value }.level()
        };
        assert_eq!([10.0, 50.0, 90.0].map(|value| level(0.0, value)), [Level::Good, Level::Fair, Level::Bad]);
        assert_eq!(
            [10.0, 50.0, 90.0].map(|value| level(50.0, value)),
            [Level::Fair, Level::Good, Level::Fair]
        );
        assert_eq!(
            [10.0, 50.0, 90.0].map(|value| level(99.0, value)),
            [Level::Bad, Level::Fair, Level::Good]
        );
    }
}
