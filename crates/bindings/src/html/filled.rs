//! What the user filled in and how far boxes were scrolled, for documents that
//! are loaded again because the user goes back to them:
//! <https://html.spec.whatwg.org/multipage/browsing-the-web.html#restore-persisted-state>

use super::{custom_elements, forms};
use crate::webidl::Cx;
use crate::window::Window;
use spook_dom::forms::date::DateEdit;
use spook_dom::{CustomFormState, Document, Element, NodeId, SelectionDirection};
use std::sync::Arc;

/// The most that is remembered of one document.
const MAX_CONTROLS: usize = 1000;
const MAX_BYTES: usize = 1 << 20;

/// Where an element is, to find it in another document made of the same markup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spot {
    id: Option<String>,
    /// Which child to take at each step from the document on.
    path: Vec<u32>,
    /// The name of the element, its `name` and its `type`.
    looks: [String; 3],
}

impl Spot {
    /// There is none for what is in a shadow tree or no document.
    pub fn of(document: &Document, root: NodeId, node: NodeId) -> Option<Self> {
        let element = document.element(node)?;
        // Bound matching metadata for both form controls and scroll boxes.
        let bytes = element.name.len()
            + element.attr("id").map_or(0, str::len)
            + element.attr("name").map_or(0, str::len);
        if bytes > 1024 {
            return None;
        }
        let mut path = Vec::new();
        let mut at = node;
        while at != root {
            if path.len() == 128 {
                return None;
            }
            let before =
                std::iter::successors(document.previous_sibling(at), |n| document.previous_sibling(*n));
            path.push(before.count() as u32);
            at = document.parent(at)?;
        }
        path.reverse();
        let id = element.attr("id").filter(|id| !id.is_empty()).map(str::to_owned);
        Some(Self { id, path, looks: looks(element) })
    }

    pub fn find(&self, document: &Document, root: NodeId) -> Option<NodeId> {
        let is_it = |node: &NodeId| document.element(*node).is_some_and(|e| looks(e) == self.looks);
        if let Some(id) = &self.id {
            return document.element_by_id(root, id).filter(is_it);
        }
        let step = |at: NodeId, index: &u32| document.children(at).nth(*index as usize);
        self.path.iter().try_fold(root, step).filter(is_it)
    }
}

fn looks(element: &Element) -> [String; 3] {
    let kind = if element.is_html("input") { element.input_type() } else { "" };
    [element.name.clone(), element.attr("name").unwrap_or("").to_owned(), kind.to_owned()]
}

/// A control that is not as the page made it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Filled {
    spot: Spot,
    what: What,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum What {
    Custom(Arc<CustomFormState>),
    /// An unfinished number can be visible without being a form value.
    /// Keep the edit, but never the document, its undo stack or an IME session.
    Text {
        value: String,
        selection: (u32, u32),
        direction: SelectionDirection,
        unfinished: Option<Box<DateEdit>>,
        user_edited: bool,
        user_validity: bool,
    },
    Checked(bool),
    /// The values of the options that are selected.
    Selected(Vec<String>),
}

/// What the user or a script changed in the controls of a document. That does
/// not have passwords, nor what the page wants to be forgotten.
pub fn filled(document: &Document, root: NodeId) -> Vec<Filled> {
    let mut left = MAX_BYTES;
    let of = |node| {
        let what = changed(document, node).filter(|_| may_keep(document, node))?;
        Some(Filled { spot: Spot::of(document, root, node)?, what })
    };
    let all = document.descendants(root).filter_map(of).take(MAX_CONTROLS);
    let fits = |filled: &Filled| {
        let size = match &filled.what {
            What::Custom(state) => match state.as_ref() {
                CustomFormState::Text(text) => text.len(),
                CustomFormState::List(entries) => {
                    size_of_val(entries.as_slice())
                        + entries.iter().map(|(k, v)| k.len() + v.len()).sum::<usize>()
                }
            },
            What::Text { value, unfinished, .. } => {
                value.len() + unfinished.as_deref().map_or(0, size_of_val)
            }
            What::Selected(values) => values.iter().map(String::len).sum(),
            What::Checked(_) => 0,
        };
        let fits = size <= left;
        left -= if fits { size } else { 0 };
        fits
    };
    all.filter(fits).collect()
}

/// Whether something in the controls is not as the page made it, whatever that is.
pub fn is_touched(document: &Document, root: NodeId) -> bool {
    document.descendants(root).any(|node| changed(document, node).is_some())
}

/// Fills in what is there already and still as the page made it, and keeps the
/// rest in the list. Pages do not hear of it, as some go elsewhere when a
/// control changes.
pub fn fill_in(document: &mut Document, root: NodeId, all: &mut Vec<Filled>) {
    all.retain(|Filled { spot, what }| {
        if matches!(what, What::Custom(_)) {
            return true;
        }
        let Some(node) = spot.find(document, root) else { return true };
        if changed(document, node).is_none() && may_keep(document, node) {
            put(document, node, what);
        }
        false
    });
}

/// Only response markup from the original resource can receive persisted
/// state. A script can rewrite the current address without loading it.
pub fn history_document(window: &Window, address: &url::Url) -> bool {
    window.scripts.rewrites.get() == 0
        && !window.scripts.aborted.get()
        && window.sandbox.allows(spook_net::policies::Sandbox::SAME_ORIGIN)
        && window.address[..url::Position::AfterQuery] == address[..url::Position::AfterQuery]
        && (address.scheme() == "file" || window.origin.is_tuple() && window.origin == address.origin())
}

pub fn has_custom_state(all: &[Filled]) -> bool {
    all.iter().any(|item| matches!(item.what, What::Custom(_)))
}

/// Queue only upgraded controls, releasing document borrows before script runs.
pub fn restore_custom(cx: &mut Cx, root: NodeId, all: &mut Vec<Filled>) {
    let window = cx.window();
    if window.document.get() != root || !window.origin.is_tuple() || !has_custom_state(all) {
        return;
    }
    custom_elements::enter(cx);
    all.retain(|Filled { spot, what }| {
        let What::Custom(state) = what else { return true };
        let node = {
            let document = cx.world.document.borrow();
            let Some(node) = spot.find(&document, root) else { return true };
            if !may_keep(&document, node) {
                return false;
            }
            if !document.element(node).is_some_and(Element::is_custom_control) {
                return true;
            }
            node
        };
        let result = custom_elements::restore(cx, node, state);
        cx.check(result);
        false
    });
    custom_elements::leave(cx);
}

fn put(document: &mut Document, node: NodeId, what: &What) {
    match what {
        What::Custom(_) => unreachable!("custom controls require a script context"),
        What::Text { value, selection, direction, unfinished, user_edited, user_validity } => {
            if let Some(element) = document.element_mut(node) {
                let extra = element.extra_mut();
                extra.value = Some(value.clone());
                extra.value_from_type = false;
                extra.selection = *selection;
                extra.selection_direction = *direction;
                extra.date = unfinished.clone();
                extra.user_edited = *user_edited;
                extra.user_validity = *user_validity;
            }
        }
        What::Checked(checked) => spook_dom::forms::radio::set_checked(document, node, *checked),
        What::Selected(values) => {
            let options = document.options(node);
            if document.element(node).is_some_and(|e| e.attr("multiple").is_some()) {
                let mut left = std::collections::HashMap::new();
                for value in values {
                    *left.entry(value.as_str()).or_insert(0usize) += 1;
                }
                for option in options {
                    let value = forms::option_value(document, option);
                    let selected = left.get_mut(value.as_str()).is_some_and(|count| {
                        let found = *count > 0;
                        *count = count.saturating_sub(1);
                        found
                    });
                    spook_dom::forms::select::set_selected(document, option, selected);
                }
            } else {
                let option = values.first().and_then(|value| {
                    options.into_iter().find(|&n| forms::option_value(document, n) == *value)
                });
                spook_dom::forms::select::choose(document, node, option);
            }
        }
    }
}

/// How a control is, if that is not what its attributes say.
fn changed(document: &Document, node: NodeId) -> Option<What> {
    let element = document.element(node)?;
    let extra = element.extra.as_ref();
    if element.is_custom_control() {
        return extra?.form_state.clone().map(What::Custom);
    }
    let is_toggle = element.is_html("input") && matches!(element.input_type(), "checkbox" | "radio");
    if is_toggle {
        let checked = extra?.checked?;
        return (checked != element.attr("checked").is_some()).then_some(What::Checked(checked));
    }
    if element.is_html("select") {
        let selected = document.selected_options(node);
        if selected == spook_dom::forms::select::defaults(document, node) {
            return None;
        }
        let values = selected.into_iter().map(|n| forms::option_value(document, n));
        return Some(What::Selected(values.collect()));
    }
    let is_field = element.is_text_control()
        || element.is_html("input") && matches!(element.input_type(), "range" | "color");
    let extra = extra.filter(|_| is_field)?;
    if extra.value_from_type {
        return None;
    }
    let value = extra.value.as_ref()?;
    let unfinished = extra.date.as_ref().filter(|date| value.is_empty() && date.has_input());
    let is_same = match element.name.as_str() {
        "textarea" => *value == document.text_content(node),
        _ => value == element.attr("value").unwrap_or(""),
    };
    (!is_same || unfinished.is_some()).then(|| What::Text {
        value: value.clone(),
        selection: extra.selection,
        direction: extra.selection_direction,
        unfinished: unfinished.cloned(),
        user_edited: extra.user_edited,
        user_validity: extra.user_validity,
    })
}

/// <https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#attr-fe-autocomplete>
fn may_keep(document: &Document, node: NodeId) -> bool {
    let is_off = |node: NodeId| {
        let value = document.element(node).and_then(|element| element.attr("autocomplete"));
        value.map(|value| value.trim().eq_ignore_ascii_case("off"))
    };
    let is_password = document.element(node).is_some_and(|element| element.input_type() == "password");
    let form = || forms::owner(document, node).and_then(is_off);
    !is_password && !is_off(node).or_else(form).unwrap_or(false)
}
