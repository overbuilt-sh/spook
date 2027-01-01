//! Choosing options of a `<select>` by keyboard, pointer or the host's menu.

use super::activation::fire_input;
use super::overlays::popover::picker;
use super::{custom_elements, files, focus, forms, input, pickers, user_activation};
use crate::dom::events;
use crate::embedder::Embedder;
use crate::webidl::Cx;
use crate::world::World;
use spook_css::Display;
use spook_dom::{Document, Element, NodeId};
use spook_js::{JsResult, Value, Vm};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// An entry in the list of a `<select>`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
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

    /// Whether a space goes on with a word.
    fn is_typing(&self) -> bool {
        let search = self.search.borrow();
        search.as_ref().is_some_and(|(at, _)| at.elapsed() < Duration::from_secs(1))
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
    document.element(select).is_some_and(Element::is_list_box)
}

/// Whether the page shows the options once this is opened, and not the host. The
/// `<select>` and its picker both have `appearance: base-select` then.
pub(super) fn has_picker(cx: &Cx, select: NodeId) -> bool {
    let style = cx.view_of(select).layout_style(select);
    style.is_some_and(|style| style.is_base_select() && style.base_picker().is_some())
}

/// Nothing opens or closes a `<select>` that shows all options anyway.
pub(super) fn attribute_changed(cx: &mut Cx, select: NodeId) {
    if picker::is_open(cx, select) && is_list(&cx.world.document.borrow(), select) {
        picker::hide(cx, select, true);
    }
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

/// <https://html.spec.whatwg.org/multipage/input.html#dom-input-showpicker>
///
/// Those without a picker use up what the user did as well.
pub fn show_input_picker(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let (is_mutable, is_file, is_anywhere) = {
        let document = cx.world.document.borrow();
        let Some(element) = document.element(node) else { return Ok(Value::Undefined) };
        let kind = element.input_type();
        let can_be_fixed = !matches!(
            kind,
            "hidden"
                | "range"
                | "color"
                | "checkbox"
                | "radio"
                | "file"
                | "submit"
                | "image"
                | "reset"
                | "button"
        );
        let is_fixed = can_be_fixed && element.attr("readonly").is_some();
        (!is_fixed && !document.is_disabled(node), kind == "file", matches!(kind, "file" | "color"))
    };
    if !is_mutable {
        return cx.throw("InvalidStateError", "The user cannot change the input");
    }
    let window = cx.world.window_for(node).unwrap_or_else(|| cx.window());
    let is_foreign = || window.navigable.top().window().is_none_or(|top| top.origin != window.origin);
    if !is_anywhere && is_foreign() {
        return cx.throw("SecurityError", "The input is in a cross-origin frame");
    }
    if !window.user.is_active() {
        return cx.throw("NotAllowedError", "Showing the picker requires user activation");
    }
    if is_file {
        files::choose(cx, node);
    } else {
        pickers::open(cx, node);
    }
    user_activation::use_up(&cx.world);
    Ok(Value::Undefined)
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

/// Shows the options, or has the host do it. Returns whether this is something
/// with a list to open.
pub fn open(cx: &mut Cx, select: NodeId) -> bool {
    {
        let document = cx.world.document.borrow();
        if !is_select(&document, select) || is_list(&document, select) || document.is_disabled(select) {
            return false;
        }
        cx.world.input.choices.changed(&document, select);
    }
    if has_picker(cx, select) && picker::show(cx, select) {
        shown(cx, select);
        return true;
    }
    let choices = {
        let document = cx.world.document.borrow();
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

/// The page shows the options, and the chosen one or else the first gets the
/// focus.
fn shown(cx: &mut Cx, select: NodeId) {
    if !picker::is_open(cx, select) {
        return;
    }
    // The style of open ones may not opt in anymore.
    if !has_picker(cx, select) {
        return picker::hide(cx, select, true);
    }
    cx.world.input.choices.clear();
    let option = {
        let document = cx.world.document.borrow();
        let view = cx.view_of(select);
        let takes = |n: &NodeId| !document.is_disabled(*n) && visible(&document, &*view, select, *n);
        let chosen = document.selected_options(select).into_iter().find(takes);
        chosen.or_else(|| document.options(select).into_iter().find(takes))
    };
    focus_option(cx, select, option.unwrap_or(select));
}

fn focus_option(cx: &mut Cx, select: NodeId, option: NodeId) {
    focus::run(cx, option);
    if option != select && cx.world.document.borrow().interaction().focused == Some(option) {
        cx.view_of(option).reveal(option);
    }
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

/// The mouse was pressed. Returns whether that was for a `<select>` with options
/// that the page shows, and is done.
pub(super) fn press_styled(
    cx: &mut Cx,
    target: NodeId,
    is_outside: impl FnOnce(&Cx, NodeId) -> bool,
) -> bool {
    if !cx.view_of(target).uses_base_select() {
        return false;
    }
    let (mut inside, select) = {
        let document = cx.world.document.borrow();
        let mut inside: Vec<NodeId> = document.flat_ancestors(target).collect();
        let Some(at) = inside.iter().position(|n| is_select(&document, *n)) else { return false };
        let select = inside[at];
        inside.truncate(at);
        (inside, select)
    };
    if !has_picker(cx, select) {
        return false;
    }
    let is_in_picker = picker::is_open(cx, select)
        && match inside.last() {
            Some(child) => !cx.world.document.borrow().is_picker_button(*child),
            None => is_outside(cx, select),
        };
    if is_in_picker {
        // Something in it can have the focus, but otherwise that stays.
        inside.retain(|n| focus::delegate(cx, *n).is_some());
        return inside.is_empty();
    }
    // The focus goes to an option at once.
    cx.world.input.focused_by_mouse.set(true);
    cx.world.input.start.set(Some(select));
    press(cx, select, select, false);
    true
}

/// The mouse was let go over something after it was pressed, maybe elsewhere. An
/// option can show where the button was pressed.
pub(super) fn release(cx: &mut Cx, pressed: NodeId, target: NodeId, moved: bool) {
    let found = {
        let document = cx.world.document.borrow();
        let is_option = |n: &NodeId| document.element(*n).is_some_and(|e| e.is_html("option"));
        let Some(option) = document.flat_ancestors(target).find(is_option) else { return };
        let Some(select) = document.select_of(option) else { return };
        let is_from = |inside: NodeId| document.is_shadow_including_ancestor(inside, pressed);
        let is_button = document.children(select).any(|n| document.is_picker_button(n) && is_from(n));
        let is_open = document.element(select).is_some_and(Element::is_picker_open);
        let was_on_button = pressed == select || is_button;
        (is_open && is_from(select) && (moved || !was_on_button)).then_some((select, option))
    };
    if let Some((select, option)) = found {
        choose_shown(cx, select, option);
    }
}

/// Chooses an option in an open picker, which closes unless that is disabled.
fn choose_shown(cx: &mut Cx, select: NodeId, option: NodeId) {
    let can = {
        let document = cx.world.document.borrow();
        !document.is_disabled(select)
            && !document.is_disabled(option)
            && available(cx, &document, select, option)
    };
    if can {
        choose(cx, select, option, Change::Replace);
    }
}

/// The mouse was pressed in a `<select>`.
pub fn press(cx: &mut Cx, select: NodeId, target: NodeId, adds: bool) {
    if picker::is_open(cx, select) {
        return picker::hide(cx, select, true);
    }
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
    let extend = multiple && shift && search.is_none();
    let next = find(&document, &*view, (select, &options), at, name, search);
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

/// The option that a key leads to from the one at a place, or what is typed.
fn find(
    document: &Document,
    view: &dyn Embedder,
    (select, options): (NodeId, &[NodeId]),
    at: Option<usize>,
    name: &str,
    search: Option<(String, bool)>,
) -> Option<NodeId> {
    let list = is_list(document, select);
    let shown = |n| visible(document, view, select, n);
    let enabled = |n| !document.is_disabled(n);
    if let Some((prefix, continuing)) = search {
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
    }
}

/// The name of an arrow key where lines run down, as options are next to each
/// other there.
fn turned<'a>(cx: &Cx, select: NodeId, key: &'a input::Key) -> &'a str {
    let next_side = cx.view_of(select).layout_style(select).map_or(2, |style| style.writing.side(2));
    match (next_side, key.key.as_str()) {
        (1, "ArrowRight") | (3, "ArrowLeft") => "ArrowDown",
        (1, "ArrowLeft") | (3, "ArrowRight") => "ArrowUp",
        (1 | 3, "ArrowUp") => "ArrowLeft",
        (1 | 3, "ArrowDown") => "ArrowRight",
        (_, name) => name,
    }
}

/// What a key does in a `<select>` with options that the page shows. Those can
/// have the focus, which the choice does not follow. Returns whether the key did
/// anything.
pub(super) fn picker_key(cx: &mut Cx, key: &input::Key) -> bool {
    let input::Modifiers { control, alt, meta, .. } = key.modifiers;
    let focused = cx.world.document.borrow().interaction().focused;
    let Some(focused) = focused.filter(|_| !control && !alt && !meta) else { return false };
    let (select, is_open) = {
        let document = cx.world.document.borrow();
        let select = if is_select(&document, focused) { Some(focused) } else { document.select_of(focused) };
        let Some(select) = select else { return false };
        // Something else in the picker takes keys as anywhere.
        if select != focused && !document.element(focused).is_some_and(|e| e.is_html("option")) {
            return false;
        }
        if document.is_disabled(select) || document.is_inert(select) {
            return false;
        }
        (select, document.element(select).is_some_and(Element::is_picker_open))
    };
    let is_typing = key.key == " " && cx.world.input.choices.is_typing();
    if !is_open {
        let opens = match key.key.as_str() {
            "ArrowUp" | "ArrowDown" | "ArrowLeft" | "ArrowRight" => true,
            " " => !is_typing,
            "Enter" => !cfg!(target_os = "macos"),
            _ => false,
        };
        return opens && select == focused && has_picker(cx, select) && open(cx, select);
    }
    let name = turned(cx, select, key);
    match name {
        "Tab" => {
            // The focus goes on from the `<select>`.
            picker::hide(cx, select, true);
            return false;
        }
        "Enter" | " " if !is_typing => {
            // Not if the key that opened it is still down.
            if !key.repeat && select != focused {
                choose_shown(cx, select, focused);
            }
            return true;
        }
        "ArrowLeft" | "ArrowRight" => return true,
        _ => {}
    }
    let state = &cx.world.input.choices;
    let search = match name {
        "ArrowUp" | "ArrowDown" | "Home" | "End" | "PageUp" | "PageDown" => {
            state.search.take();
            None
        }
        _ if name.chars().count() == 1 => match state.prefix(name) {
            Some(prefix) => Some(prefix),
            None => return false,
        },
        _ => return false,
    };
    let next = {
        let document = cx.world.document.borrow();
        let options = document.options(select);
        let at = options.iter().position(|n| *n == focused);
        find(&document, &*cx.view_of(select), (select, &options), at, name, search)
    };
    if let Some(next) = next {
        focus_option(cx, select, next);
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
    picker::hide(cx, select, true);
}
