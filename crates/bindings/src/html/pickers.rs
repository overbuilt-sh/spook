//! Dates, times, colors and suggestions that the host has the user choose.

use super::activation::fire_input;
use super::{forms, input};
use crate::webidl::Cx;
use crate::world::World;
use spook_dom::moments::ICON;
use spook_dom::{Document, NodeId};
use spook_js::Vm;
use std::rc::Rc;

/// What the user can choose. Values are as in HTML, such as "2026-12-24" or
/// "#ff0000".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub value: String,
    pub label: String,
}

/// A control wants a value, and the host answers with [`give`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickerRequest {
    pub node: NodeId,
    /// Where it is in the window: left, top, width and height, in whole pixels.
    pub area: [i32; 4],
    pub picker: Picker,
}

/// What there is to choose from.
#[derive(Clone, Debug, PartialEq, Eq)]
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

/// <https://github.com/unicode-org/cldr/blob/main/common/supplemental/supplementalData.xml>
fn week_start(language: &str) -> u8 {
    const SUNDAY: &str = "AG AS BD BR BS BT BW BZ CA CO DM DO ET GT GU HK HN ID IL IN JM JP KE KH KR LA MH MM MO MT \
        MX MZ NI NP PA PE PH PK PR PT PY SA SG SV TH TT TW UM US VE VI WS YE ZA ZW";
    const SATURDAY: &str = "AE AF BH DJ DZ EG IQ IR JO KW LY OM QA SD SY";
    const LANGUAGES: [(&str, &str); 10] = [
        ("en", "US"),
        ("ja", "JP"),
        ("ko", "KR"),
        ("he", "IL"),
        ("hi", "IN"),
        ("th", "TH"),
        ("pt", "BR"),
        ("id", "ID"),
        ("ar", "EG"),
        ("fa", "IR"),
    ];
    let mut parts = language.split('-');
    let first = parts.next().unwrap_or_default();
    let named = parts.find(|part| part.len() == 2).map(str::to_ascii_uppercase);
    let usual = LANGUAGES.iter().find(|(language, _)| *language == first).map(|(_, region)| *region);
    let region = named.as_deref().or(usual).unwrap_or_default();
    let is_in = |list: &str| list.split_ascii_whitespace().any(|one| one == region);
    match () {
        () if is_in(SUNDAY) => 6,
        () if is_in(SATURDAY) => 5,
        () if region == "MV" => 4,
        () => 0,
    }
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
        let shown = forms::option_text(document, option);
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

fn ask(cx: &mut Cx, node: NodeId, offers: Vec<Offer>) -> bool {
    let picker = {
        let document = cx.world.document.borrow();
        let Some(kind) = can_change(&document, node) else { return false };
        let limit = |name: &str| {
            let value = document.element(node)?.attr(name)?;
            forms::is_moment(document.element(node)?, value).then(|| value.to_owned())
        };
        Picker {
            kind,
            value: forms::value(&document, node),
            limits: [limit("min"), limit("max")],
            can_clear: kind != PickerKind::Color
                && document.element(node).is_some_and(|e| e.attr("required").is_none()),
            has_half_days: document.formats().has_half_days(),
            week_start: week_start(cx.world.embedder.region().locale()),
            offers,
        }
    };
    let [left, top] = cx.world.window_for(node).map_or([0.0; 2], |window| input::place_of(cx, &window));
    let boxes = cx.view_of(node).boxes(node);
    if let Some(rect) = boxes.first() {
        let area = [left + rect.x, top + rect.y, rect.width, rect.height].map(|length| length.round() as i32);
        cx.world.embedder.show_picker(PickerRequest { node, area, picker });
    }
    true
}

/// Whether a place, from the left of a control, is on what opens the picker of
/// a date or time.
pub fn is_on_icon(cx: &Cx, node: NodeId, mouse: input::Mouse) -> bool {
    let view = cx.view_of(node);
    let Some(area) = view.boxes(node).first().copied() else { return false };
    let [left, _] = cx.world.window_for(node).map_or([0.0; 2], |window| input::place_of(cx, &window));
    let at = mouse.x - left - area.x;
    let is_rtl = view.computed_value(node, None, "direction").is_some_and(|direction| direction == "rtl");
    let side = if is_rtl { "padding-left" } else { "padding-right" };
    let padding = view.computed_value(node, None, side);
    let padding = padding.and_then(|text| text.strip_suffix("px")?.parse::<f64>().ok()).unwrap_or(0.0);
    let zoom = view.zoom(node);
    let from_end = if is_rtl { at } else { area.width - at };
    from_end <= (padding + f64::from(ICON) + 2.0) * zoom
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
        if is_final && cx.world.input.gave.take().is_some() {
            forms::changed(cx, node);
            // It was not typed, so leaving the control says nothing new.
            input::remember(cx);
        }
    });
}
