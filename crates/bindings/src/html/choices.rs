//! Choosing options of a `<select>` by keyboard, pointer or the host's menu.

use super::activation::fire_input;
use super::{custom_elements, forms, input, user_activation};
use crate::dom::events;
use crate::embedder::Embedder;
use crate::webidl::Cx;
use crate::world::World;
use spook_css::Display;
use spook_dom::{Document, NodeId};
use spook_js::{JsResult, Value, Vm};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// An entry in the list of a `<select>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    /// The name of the options that follow.
    Group(String),
    Option {
        node: NodeId,
        label: String,
        is_enabled: bool,
        is_chosen: bool,
    },
}

/// A `<select>` wants its options to be shown, and the host answers with
/// [`pick`].
#[derive(Clone, Debug, PartialEq)]
pub struct ChoiceRequest {
    pub node: NodeId,
    /// Where it is in the window: left, top, width and height.
    pub area: [f32; 4],
    pub choices: Vec<Choice>,
}

/// Only the focused list has a search or an active end of a range. Use
/// node identities so that inserting a row does not move either end.
#[derive(Default)]
pub(super) struct State {
    span: Cell<Option<(NodeId, NodeId)>>,
    search: RefCell<Option<(Instant, String)>>,
}

impl State {
    pub(super) fn clear(&self) {
        self.span.set(None);
        self.search.take();
    }

    pub(super) fn changed(&self, document: &Document, select: NodeId) {
        if document.interaction().focused == Some(select) {
            self.clear();
        }
    }

    /// A repeated initial cycles between matches. Continuing a word
    /// instead includes the current choice in the search.
    fn prefix(&self, key: &str) -> Option<(String, bool)> {
        let mut search = self.search.borrow_mut();
        let now = Instant::now();
        let old = search.as_mut().filter(|(at, _)| now.duration_since(*at) < Duration::from_secs(1));
        if key == " " && old.is_none() {
            return None;
        }
        let letter = key.to_lowercase();
        // "aa" cycles through A options, but the next "r" must search for
        // "aar", not "ar". Keep the typed word separate from the cycle key.
        let Some((at, word)) = old else {
            *search = Some((now, letter.clone()));
            return Some((letter, false));
        };
        let cycling = word.trim_start_matches(letter.as_str()).is_empty();
        if word.len() >= 1024 && !cycling {
            return None;
        }
        *at = now;
        if word.len() < 1024 {
            word.push_str(&letter);
        }
        if cycling { Some((letter, false)) } else { Some((word.clone(), true)) }
    }
}

/// Whether all options are seen without opening anything.
fn is_list(document: &Document, select: NodeId) -> bool {
    document.element(select).is_some_and(|e| {
        let size = e.attr("size").and_then(|size| size.trim().parse::<u32>().ok());
        e.attr("multiple").is_some() || size.is_some_and(|size| size > 1)
    })
}

fn is_select(document: &Document, node: NodeId) -> bool {
    document.element(node).is_some_and(|e| e.is_html("select"))
}

/// A collapsed select has no option boxes. Inspect the styles of the
/// option and its ancestors inside the control, including any optgroup.
fn visible(document: &Document, view: &dyn Embedder, select: NodeId, option: NodeId) -> bool {
    std::iter::once(option).chain(document.ancestors(option)).take_while(|n| *n != select).all(|node| {
        view.layout_style(node).map_or_else(
            || document.element(node).is_some_and(|e| e.attr("hidden").is_none()),
            |style| style.display != Display::None && style.visible && !style.skips_content(),
        )
    })
}

/// <https://html.spec.whatwg.org/multipage/input.html#dom-select-showpicker>
pub fn show_picker(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    if cx.world.document.borrow().is_disabled(node) {
        return cx.throw("InvalidStateError", "The select is disabled");
    }
    let Some(window) = cx.world.window_for(node) else {
        return cx.throw("NotSupportedError", "The select has no window");
    };
    if window.navigable.top().window().is_none_or(|top| top.origin != window.origin) {
        return cx.throw("SecurityError", "The select is in a cross-origin frame");
    }
    if !window.user.is_active() {
        return cx.throw("NotAllowedError", "Showing the picker requires user activation");
    }
    if window.view.boxes(node).is_empty() {
        return cx.throw("NotSupportedError", "The select is not rendered");
    }
    user_activation::use_up(&cx.world);
    open(cx, node);
    Ok(Value::Undefined)
}

/// Has the host show the options. Returns whether this is something with a list
/// to open.
pub fn open(cx: &mut Cx, select: NodeId) -> bool {
    let choices = {
        let document = cx.world.document.borrow();
        if !is_select(&document, select) || is_list(&document, select) || document.is_disabled(select) {
            return false;
        }
        cx.world.input.choices.changed(&document, select);
        let view = cx.view_of(select);
        let chosen = document.selected_options(select).first().copied();
        let mut group = None;
        let mut choices = Vec::new();
        for node in document.options(select) {
            if !visible(&document, &*view, select, node) {
                continue;
            }
            let new = document.option_group(node);
            if let Some(new) = new.filter(|_| new != group) {
                choices.push(Choice::Group(document.option_label(new)));
            }
            group = new;
            choices.push(Choice::Option {
                node,
                label: document.option_label(node),
                is_enabled: !document.is_disabled(node),
                is_chosen: chosen == Some(node),
            });
        }
        choices
    };
    let [left, top] = cx.world.window_for(select).map_or([0.0; 2], |window| input::place_of(cx, &window));
    let boxes = cx.view_of(select).boxes(select);
    if let Some(rect) = boxes.first() {
        let area = [left + rect.x, top + rect.y, rect.width, rect.height].map(|length| length as f32);
        cx.world.embedder.show_choices(ChoiceRequest { node: select, area, choices });
    }
    true
}

/// Selects an option that the user chose from the list of the host.
pub fn pick(vm: &mut Vm, world: &Rc<World>, select: NodeId, option: NodeId) {
    world.task(vm, |cx| {
        {
            let document = world.document.borrow();
            if !document.is_connected(option)
                || !document.element(option).is_some_and(|e| e.is_html("option"))
                || document.select_of(option) != Some(select)
                || document.is_disabled(option)
                || document.is_disabled(select)
                || is_list(&document, select)
            {
                return;
            }
        }
        let view = cx.view_of(select);
        if !view.boxes(select).is_empty() && visible(&world.document.borrow(), &*view, select, option) {
            choose(cx, select, option, Change::Replace);
        }
    });
}

pub(super) fn available(cx: &Cx, document: &Document, select: NodeId, option: NodeId) -> bool {
    document.select_of(option) == Some(select) && visible(document, &*cx.view_of(select), select, option)
}

/// An accessibility action identifies a specific option even in a collapsed
/// select. Only a press on the select itself should open the picker.
pub(super) fn press_option(cx: &mut Cx, select: NodeId, option: NodeId) {
    cx.world.input.choices.changed(&cx.world.document.borrow(), select);
    choose(cx, select, option, Change::Toggle);
}

/// The mouse was pressed in a `<select>`.
pub fn press(cx: &mut Cx, select: NodeId, target: NodeId, adds: bool) {
    if open(cx, select) {
        return;
    }
    let option = {
        let document = cx.world.document.borrow();
        if document.is_disabled(select) || !is_list(&document, select) {
            return;
        }
        cx.world.input.choices.changed(&document, select);
        let mut around = std::iter::once(target).chain(document.ancestors(target));
        around
            .find(|n| document.element(*n).is_some_and(|e| e.is_html("option")))
            .filter(|n| document.select_of(*n) == Some(select) && !document.is_disabled(*n))
            .filter(|n| visible(&document, &*cx.view_of(select), select, *n))
    };
    if let Some(option) = option {
        choose(cx, select, option, if adds { Change::Toggle } else { Change::Replace });
    }
}

/// What shows the choice, with any components in it, is up to date before the
/// page hears of the change.
fn set_selected(cx: &mut Cx, option: NodeId, selected: bool) {
    custom_elements::property_change(cx, |cx| forms::set_selected(cx, option, selected));
}

enum Change {
    Replace,
    Toggle,
    Extend(NodeId),
}

/// Index the unfiltered option list. A disabled placeholder or an option
/// hidden by script is still the starting point for the next arrow key.
pub(super) fn key(cx: &mut Cx, select: NodeId, key: &input::Key) -> bool {
    let input::Modifiers { control, alt, meta, shift } = key.modifiers;
    if control || meta || alt {
        return false;
    }
    // Where lines run down, the options are next to each other.
    let next_side = cx.view_of(select).layout_style(select).map_or(2, |style| style.writing.side(2));
    let name = match (next_side, key.key.as_str()) {
        (1, "ArrowRight") | (3, "ArrowLeft") => "ArrowDown",
        (1, "ArrowLeft") | (3, "ArrowRight") => "ArrowUp",
        (_, name) => name,
    };
    let state = &cx.world.input.choices;
    let document = cx.world.document.borrow();
    let list = is_list(&document, select);
    let multiple = document.element(select).is_some_and(|e| e.attr("multiple").is_some());
    let search = if name.chars().count() == 1 {
        let Some(prefix) = state.prefix(name) else { return false };
        Some(prefix)
    } else {
        match name {
            "ArrowLeft" | "ArrowRight" if !list => {}
            "ArrowUp" | "ArrowDown" | "Home" | "End" | "PageUp" | "PageDown" => {}
            _ => return false,
        }
        state.search.take();
        None
    };
    let options = document.options(select);
    let selected = document.selected_options(select);
    // A listener can move either endpoint out of this list. Typeahead still
    // starts at a surviving active end, and Shift still uses a surviving anchor.
    let span = state.span.get().filter(|_| multiple);
    let anchor = span.map(|(a, _)| a).filter(|a| selected.contains(a));
    let end = span.map(|(_, b)| b).filter(|b| selected.contains(b));
    let current = end.or_else(|| selected.first().copied());
    let at = current.and_then(|node| options.iter().position(|n| *n == node));
    let view = cx.view_of(select);
    let shown = |n| visible(&document, &*view, select, n);
    let enabled = |n| !document.is_disabled(n);
    let extend = multiple && shift && search.is_none();
    let next = if let Some((prefix, continuing)) = search {
        let start = at.map_or(0, |i| i + usize::from(!continuing));
        options[start..].iter().chain(&options[..start]).copied().find(|&node| {
            enabled(node)
                && document.option_label(node).trim_start().to_lowercase().starts_with(&prefix)
                && shown(node)
        })
    } else {
        let back = matches!(name, "ArrowUp" | "ArrowLeft" | "PageUp" | "End");
        let edge = matches!(name, "Home" | "End");
        let mut distance = if matches!(name, "PageUp" | "PageDown") {
            let size = document.element(select).and_then(|e| e.attr("size")?.trim().parse::<usize>().ok());
            size.filter(|s| *s > 1).unwrap_or(4) - 1
        } else {
            1
        };
        let mut index = match (edge, at, back) {
            (false, Some(i), _) => i.checked_add_signed(if back { -1 } else { 1 }),
            (false, None, true) if !list => None,
            (_, _, true) => options.len().checked_sub(1),
            (_, _, false) => Some(0),
        };
        let mut found = None;
        while let Some(i) = index.filter(|i| *i < options.len()) {
            let row = options[i];
            if shown(row) {
                distance = distance.saturating_sub(1);
                if enabled(row) {
                    found = Some(row);
                    if distance == 0 {
                        break;
                    }
                }
            }
            index = i.checked_add_signed(if back { -1 } else { 1 });
        }
        found
    };
    drop(document);
    if let Some(next) = next {
        let anchor = anchor.or(current).unwrap_or(next);
        choose(cx, select, next, if extend { Change::Extend(anchor) } else { Change::Replace });
        let reveal = {
            let document = cx.world.document.borrow();
            list && document.interaction().focused == Some(select)
                && document.select_of(next) == Some(select)
                && document.is_selected(next)
        };
        if reveal {
            view.reveal(next);
        }
    }
    true
}

fn choose(cx: &mut Cx, select: NodeId, option: NodeId, change: Change) {
    let (old, is_multiple) = {
        let document = cx.world.document.borrow();
        let is_multiple = document.element(select).is_some_and(|e| e.attr("multiple").is_some());
        (document.selected_options(select), is_multiple)
    };
    if is_multiple && matches!(change, Change::Toggle) {
        set_selected(cx, option, !old.contains(&option));
    } else if let Change::Extend(anchor) = change {
        let rows = {
            let document = cx.world.document.borrow();
            let view = cx.view_of(select);
            let options = document.options(select);
            let Some(a) = options.iter().position(|n| *n == anchor) else { return };
            let Some(b) = options.iter().position(|n| *n == option) else { return };
            let range = a.min(b)..=a.max(b);
            // Unavailable options keep their selection even when the range
            // contracts. In particular, a newly disabled anchor stays put.
            options
                .into_iter()
                .enumerate()
                .filter_map(|(index, row)| {
                    let inside = range.contains(&index);
                    if (!inside && !document.is_selected(row))
                        || document.is_disabled(row)
                        || !visible(&document, &*view, select, row)
                    {
                        return None;
                    }
                    Some((row, inside))
                })
                .collect::<Vec<_>>()
        };
        for (row, selected) in rows {
            set_selected(cx, row, selected);
        }
    } else {
        if is_multiple {
            for &other in &old {
                set_selected(cx, other, false);
            }
        }
        set_selected(cx, option, true);
    }
    if is_multiple && cx.world.document.borrow().interaction().focused == Some(select) {
        let anchor = if let Change::Extend(anchor) = change { anchor } else { option };
        cx.world.input.choices.span.set(Some((anchor, option)));
    }
    if cx.world.document.borrow().selected_options(select) != old {
        fire_input(cx, select);
        events::fire_at(cx, select, "change", true, false);
    }
}
