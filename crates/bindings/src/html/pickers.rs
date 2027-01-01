//! Dates, times, colors and suggestions that the host has the user choose.

use super::activation::fire_input;
use super::{forms, input};
use crate::webidl::Cx;
use crate::world::World;
use spook_dom::forms::moments::moment;
use spook_dom::{Document, NodeId};
use spook_js::Vm;
use std::rc::Rc;

/// What the user can choose. Values are as in HTML, such as "2026-12-24" or
/// "#ff0000".
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PickerKind {
    Date,
    Month,
    Week,
    Time,
    DateAndTime,
    Color,
    /// One of the texts that the page offers. The user goes on typing meanwhile,
    /// and the page asks again when others fit. None are left if there are none.
    Text,
}

/// A value that the page offers, with what it says about it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Offer {
    pub value: String,
    pub label: String,
}

/// A control wants a value, and the host answers with [`give`].
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PickerRequest {
    pub node: NodeId,
    /// Where it is in the window: left, top, width and height, in whole pixels.
    pub area: [i32; 4],
    pub picker: Picker,
}

/// What there is to choose from.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Picker {
    pub kind: PickerKind,
    /// Empty if there is none yet.
    pub value: String,
    /// The first and the last value that the page accepts.
    pub limits: [Option<String>; 2],
    /// Whether the page accepts that there is no value.
    pub can_clear: bool,
    /// Whether the user's hours go up to 12, with "AM" and "PM".
    pub has_half_days: bool,
    /// The day that weeks start with for the user, from 0 for Monday.
    pub week_start: u8,
    /// What a `<datalist>` has for it.
    pub offers: Vec<Offer>,
}

fn kind_of(document: &Document, node: NodeId) -> Option<PickerKind> {
    let element = document.element(node).filter(|element| element.is_html("input"))?;
    Some(match element.input_type() {
        "date" => PickerKind::Date,
        "month" => PickerKind::Month,
        "week" => PickerKind::Week,
        "time" => PickerKind::Time,
        "datetime-local" => PickerKind::DateAndTime,
        "color" => PickerKind::Color,
        "text" | "search" | "tel" | "url" | "email" | "number" => PickerKind::Text,
        _ => return None,
    })
}

fn can_change(document: &Document, node: NodeId) -> Option<PickerKind> {
    let kind = kind_of(document, node)?;
    let is_fixed =
        kind != PickerKind::Color && document.element(node).is_some_and(|e| e.attr("readonly").is_some());
    (!is_fixed && !document.is_disabled(node)).then_some(kind)
}

/// Has the host show what there is to choose from. Returns whether this is a
/// control for that.
pub fn open(cx: &mut Cx, node: NodeId) -> bool {
    let offers = offers(&cx.world.document.borrow(), node, "");
    if kind_of(&cx.world.document.borrow(), node) == Some(PickerKind::Text) && offers.is_empty() {
        return false;
    }
    ask(cx, node, offers)
}

/// The `<datalist>` of a control.
pub fn list(document: &Document, node: NodeId) -> Option<NodeId> {
    let id = document.element(node).filter(|e| e.is_html("input"))?.attr("list")?;
    let found = document.element_by_id(document.root_of(node), id)?;
    document.element(found).is_some_and(|e| e.is_html("datalist")).then_some(found)
}

/// What the list of a control has that fits to a text.
fn offers(document: &Document, node: NodeId, text: &str) -> Vec<Offer> {
    /// Nobody looks through more.
    const MOST: usize = 200;
    let Some(list) = list(document, node) else { return Vec::new() };
    let text = text.trim().to_lowercase();
    let offer = |option: NodeId| {
        let element = document.element(option).filter(|e| e.is_html("option"))?;
        if document.is_disabled(option) {
            return None;
        }
        let shown = document.option_text(option);
        let value = element.attr("value").map_or_else(|| shown.clone(), str::to_owned);
        let label = element.attr("label").filter(|label| !label.is_empty()).map_or(shown, str::to_owned);
        let fits = |own: &str| own.to_lowercase().contains(&text);
        (!value.is_empty() && (fits(&value) || fits(&label))).then_some(Offer { value, label })
    };
    document.descendants(list).filter_map(offer).take(MOST).collect()
}

/// Shows what fits to the text in a control, if its page offers anything, or
/// takes back what does not fit any more.
pub fn suggest(cx: &mut Cx, node: NodeId) {
    let found = {
        let document = cx.world.document.borrow();
        let can = can_change(&document, node) == Some(PickerKind::Text) && list(&document, node).is_some();
        can.then(|| {
            let text = forms::value(&document, node);
            let mut offers = offers(&document, node, &text);
            // This says nothing new.
            if let [only] = &*offers
                && only.value == text
            {
                offers.clear();
            }
            offers
        })
    };
    let Some(offers) = found else { return };
    let version = cx.world.document.borrow().version();
    let known = cx.world.input.suggested.replace(Some((node, version, offers.clone())));
    let is_known = match &known {
        Some((of, _, known)) if *of == node => *known == offers,
        _ => offers.is_empty(),
    };
    if !is_known {
        ask(cx, node, offers);
    }
}

/// Looks again at what the page offers, which may have come only after the user
/// typed something.
pub fn look_again(cx: &mut Cx) {
    let node = {
        let document = cx.world.document.borrow();
        let suggested = cx.world.input.suggested.borrow();
        let Some((node, version, _)) = &*suggested else { return };
        if *version == document.version() {
            return;
        }
        *node
    };
    if cx.world.document.borrow().interaction().focused == Some(node) {
        suggest(cx, node);
    } else {
        cx.world.input.suggested.take();
    }
}

/// Where something is in the window, in whole pixels.
pub(super) fn area(cx: &Cx, node: NodeId) -> Option<[i32; 4]> {
    let [left, top] = cx.world.window_for(node).map_or([0.0; 2], |window| input::place_of(cx, &window));
    let rect = *cx.view_of(node).boxes(node).first()?;
    Some([left + rect.x, top + rect.y, rect.width, rect.height].map(|length| length.round() as i32))
}

fn ask(cx: &mut Cx, node: NodeId, offers: Vec<Offer>) -> bool {
    let picker = {
        let document = cx.world.document.borrow();
        let Some(kind) = can_change(&document, node) else { return false };
        let limit = |name: &str| {
            let element = document.element(node)?;
            let value = element.attr(name)?;
            moment(element.input_type(), value).map(|_| value.to_owned())
        };
        let (first_day, has_half_days) = spook_js::habits(cx.world.embedder.region().locale());
        Picker {
            kind,
            value: forms::value(&document, node),
            limits: [limit("min"), limit("max")],
            can_clear: kind != PickerKind::Color
                && document.element(node).is_some_and(|e| e.attr("required").is_none()),
            has_half_days,
            week_start: first_day as u8 - 1,
            offers,
        }
    };
    if let Some(area) = area(cx, node) {
        cx.world.embedder.show_picker(PickerRequest { node, area, picker });
    }
    true
}

/// Gives a control what the user chose. More may follow as long as this is not
/// final, as when a color changes with the mouse.
pub fn give(vm: &mut Vm, world: &Rc<World>, node: NodeId, value: &str, is_final: bool) {
    let can = {
        let document = world.document.borrow();
        document.is_connected(node) && can_change(&document, node).is_some()
    };
    if !can {
        return;
    }
    world.task(vm, |cx| {
        cx.world.input.suggested.take();
        let before = forms::value(&cx.world.document.borrow(), node);
        forms::set_value(cx, node, value);
        let is_changed = forms::value(&cx.world.document.borrow(), node) != before;
        if is_changed {
            fire_input(cx, node);
            cx.world.input.gave.set(Some(node));
        }
        if is_final && cx.world.input.gave.take() == Some(node) {
            // It was not typed, so leaving the control says nothing new.
            input::commit_given(cx, node);
        }
    });
}
