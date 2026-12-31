//! <https://html.spec.whatwg.org/multipage/popover.html>

pub mod picker;

use super::close_watcher::{self, Closes};
use super::{
    Kind, NOT_NOW, Problem, before_toggle, flat_ancestors, focused_with, fullscreen, is_focus_in, or_throw,
    overlay, owner, queue_toggle, top_layer, within,
};
use crate::dom::mutation;
use crate::html::{autofocus, focus, forms, html_name, is_shown, reflect};
use crate::webidl::Cx;
use spook_dom::NodeId;
use spook_js::{JsResult, Value};

/// The states of the `popover` attribute.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Auto,
    Hint,
    Manual,
}

impl Mode {
    pub fn parse(value: &str) -> Self {
        match value.to_ascii_lowercase().as_str() {
            "" | "auto" => Self::Auto,
            "hint" => Self::Hint,
            _ => Self::Manual,
        }
    }
}

fn mode(cx: &Cx, node: NodeId) -> Option<Mode> {
    if html_name(cx, node).is_empty() {
        return None;
    }
    let before = cx.world.overlays.elements.borrow().get(&node).and_then(|overlay| overlay.before);
    before.or_else(|| mutation::attr(cx, node, "popover").map(|value| Mode::parse(&value)))
}

pub fn is_open(cx: &Cx, node: NodeId) -> bool {
    let document = cx.world.document.borrow();
    document.element(node).and_then(|e| e.extra.as_ref()).is_some_and(|e| e.popover_open)
}

fn set_open(cx: &Cx, node: NodeId, is_open: bool) {
    if let Some(element) = cx.world.document.borrow_mut().element_mut(node) {
        element.extra_mut().popover_open = is_open;
    }
}

/// Whether a popover can be shown or hidden:
/// <https://html.spec.whatwg.org/multipage/popover.html#check-popover-validity>
fn check(cx: &Cx, node: NodeId, open: bool, document: Option<NodeId>) -> Result<bool, Problem> {
    if mode(cx, node).is_none() {
        return Err(Problem("NotSupportedError", "The element is not a popover"));
    }
    if is_open(cx, node) != open {
        return Ok(false);
    }
    let is_elsewhere = document.is_some_and(|document| owner(cx, node) != document);
    let is_picker = || picker::is_open(cx, node);
    if (!open && (!is_shown(cx, node) || is_picker()))
        || is_elsewhere
        || super::dialog::is_modal(cx, node)
        || fullscreen::is_in(cx, node)
    {
        return Err(NOT_NOW);
    }
    Ok(true)
}

pub fn can(cx: &Cx, node: NodeId, open: bool) -> bool {
    matches!(check(cx, node, !open, None), Ok(true))
}

/// The open popovers and pickers of a document that were opened in some mode.
fn list(cx: &Cx, document: NodeId, mode: Mode) -> Vec<NodeId> {
    let all = top_layer(cx, document);
    let elements = cx.world.overlays.elements.borrow();
    let is_one = |n: &NodeId| elements.get(n).is_some_and(|overlay| overlay.opened == Some(mode));
    all.into_iter().filter(|n| is_one(n) && (is_open(cx, *n) || picker::is_open(cx, *n))).collect()
}

fn topmost(cx: &Cx, document: NodeId) -> Option<NodeId> {
    let last = |mode| list(cx, document, mode).last().copied();
    last(Mode::Hint).or_else(|| last(Mode::Auto))
}

/// <https://html.spec.whatwg.org/multipage/popover.html#topmost-popover-ancestor>
fn parent_popover(cx: &Cx, node: NodeId, source: Option<NodeId>) -> Option<NodeId> {
    let document = owner(cx, node);
    let all = [list(cx, document, Mode::Auto), list(cx, document, Mode::Hint)].concat();
    // A dialog can be a popover itself, which is not around it.
    let last_around = |start: NodeId| {
        let around: Vec<NodeId> = flat_ancestors(cx, start).filter(|n| *n != node).collect();
        all.iter().rposition(|popover| around.contains(popover))
    };
    let at = last_around(node).max(source.and_then(last_around))?;
    Some(all[at])
}

/// <https://html.spec.whatwg.org/multipage/popover.html#show-popover>
pub fn show(cx: &mut Cx, node: NodeId, source: Option<NodeId>) -> Result<(), Problem> {
    let document = owner(cx, node);
    if within(cx, document, |within| within.is_showing || within.hiding > 0) {
        return Err(NOT_NOW);
    }
    if !check(cx, node, false, None)? {
        return Ok(());
    }
    within(cx, document, |within| within.is_showing = true);
    let result = show_now(cx, node, document, source);
    within(cx, document, |within| within.is_showing = false);
    if result? {
        queue_toggle(cx, node, Kind::Popover, true, source);
    }
    Ok(())
}

fn show_now(cx: &mut Cx, node: NodeId, document: NodeId, source: Option<NodeId>) -> Result<bool, Problem> {
    if !before_toggle(cx, node, true, source) || !check(cx, node, false, Some(document))? {
        return Ok(false);
    }
    let mut restores_focus = false;
    let own = mode(cx, node);
    let mut opened = own.filter(|mode| *mode != Mode::Manual);
    let mut parent = None;
    if opened.is_some() {
        parent = parent_popover(cx, node, source);
        // Hints close before other popovers do, so whatever is in one is one.
        if parent.is_some_and(|parent| overlay(cx, parent, |parent| parent.opened) == Some(Mode::Hint)) {
            opened = Some(Mode::Hint);
        }
        hide_stack(cx, document, parent, Mode::Hint, false, true);
        if opened == Some(Mode::Auto) {
            hide_stack(cx, document, parent, Mode::Auto, false, true);
        }
        if mode(cx, node) != own {
            return Err(NOT_NOW);
        }
        if !check(cx, node, false, Some(document))? {
            return Ok(false);
        }
        restores_focus = topmost(cx, document).is_none();
        let watcher = close_watcher::establish(cx, document, Closes::Popover(node));
        overlay(cx, node, |overlay| (overlay.opened, overlay.watcher) = (opened, watcher));
        super::count_opening(cx);
    }
    let focused = focused_with(cx, node);
    {
        let mut document = cx.world.document.borrow_mut();
        document.add_to_top_layer(node);
        document.set_implicit_anchor(node, source);
    }
    if let (Some(Mode::Hint), Some(parent)) = (opened, parent)
        && overlay(cx, parent, |parent| parent.opened) == Some(Mode::Auto)
    {
        within(cx, document, |within| within.hint_parent = Some(parent));
    }
    set_open(cx, node, true);
    overlay(cx, node, |overlay| overlay.source = source);
    focus_inside(cx, node);
    if restores_focus && mode(cx, node).is_some() {
        overlay(cx, node, |overlay| overlay.previous = focused);
    }
    Ok(true)
}

/// <https://html.spec.whatwg.org/multipage/popover.html#popover-focusing-steps>
fn focus_inside(cx: &mut Cx, node: NodeId) {
    if html_name(cx, node) == "dialog" {
        return super::dialog::focus_inside(cx, node);
    }
    let is_own = mutation::attr(cx, node, "autofocus").is_some();
    let control = if is_own { Some(node) } else { focus::autofocus_delegate(cx, node) };
    if let Some(control) = control.filter(|control| focus::delegate(cx, *control).is_some()) {
        focus::run(cx, control);
        autofocus::end(cx, control);
    }
}

/// <https://html.spec.whatwg.org/multipage/popover.html#hide-popover-algorithm>
pub fn hide(
    cx: &mut Cx,
    node: NodeId,
    restores_focus: bool,
    fires: bool,
    source: Option<NodeId>,
) -> Result<(), Problem> {
    if picker::is_open(cx, node) {
        picker::hide(cx, node, fires);
        return Ok(());
    }
    if !check(cx, node, true, None)? {
        return Ok(());
    }
    let document = owner(cx, node);
    let is_nested = overlay(cx, node, |overlay| std::mem::replace(&mut overlay.is_hiding, true));
    within(cx, document, |within| within.hiding += 1);
    let result = hide_now(cx, node, document, restores_focus, fires && !is_nested, source);
    if !is_nested {
        overlay(cx, node, |overlay| overlay.is_hiding = false);
    }
    within(cx, document, |within| within.hiding -= 1);
    result
}

fn hide_now(
    cx: &mut Cx,
    node: NodeId,
    document: NodeId,
    restores_focus: bool,
    fires: bool,
    source: Option<NodeId>,
) -> Result<(), Problem> {
    let is_hint_parent = |cx: &Cx| within(cx, document, |within| within.hint_parent == Some(node));
    if overlay(cx, node, |overlay| overlay.opened).is_some() {
        let [is_auto, is_hint] =
            [Mode::Auto, Mode::Hint].map(|mode| list(cx, document, mode).contains(&node));
        if is_hint {
            hide_stack(cx, document, Some(node), Mode::Hint, restores_focus, fires);
        }
        if is_hint_parent(cx) {
            hide_stack(cx, document, None, Mode::Hint, restores_focus, fires);
        }
        if is_auto {
            hide_stack(cx, document, Some(node), Mode::Auto, restores_focus, fires);
        }
        if !check(cx, node, true, Some(document))? {
            return Ok(());
        }
    }
    if fires {
        before_toggle(cx, node, false, source);
        if !check(cx, node, true, Some(document))? {
            return Ok(());
        }
    }
    {
        let mut document = cx.world.document.borrow_mut();
        document.remove_from_top_layer(node);
        document.set_implicit_anchor(node, None);
    }
    let (previous, watcher) = overlay(cx, node, |overlay| {
        (overlay.opened, overlay.source) = (None, None);
        (overlay.previous.take(), overlay.watcher.take())
    });
    set_open(cx, node, false);
    if is_hint_parent(cx) || list(cx, document, Mode::Hint).is_empty() {
        within(cx, document, |within| within.hint_parent = None);
    }
    if fires {
        queue_toggle(cx, node, Kind::Popover, false, source);
    }
    if let Some(previous) = previous.filter(|_| restores_focus && is_focus_in(cx, node)) {
        focus::run(cx, previous);
    }
    if let Some(watcher) = watcher {
        watcher.destroy();
    }
    Ok(())
}

/// Hides everything in a list after an entry of it, or all of it:
/// <https://html.spec.whatwg.org/multipage/popover.html#hide-popover-stack-until>
fn hide_stack(
    cx: &mut Cx,
    document: NodeId,
    end: Option<NodeId>,
    mode: Mode,
    restores_focus: bool,
    fires: bool,
) {
    let mut kept = list(cx, document, mode);
    let from = kept.iter().position(|n| Some(*n) == end).map_or(0, |at| at + 1);
    for popover in kept.split_off(from).into_iter().rev() {
        _ = hide(cx, popover, restores_focus, fires, None);
    }
    // Listeners may have shown others meanwhile.
    for popover in list(cx, document, mode).into_iter().rev().filter(|n| !kept.contains(n)) {
        _ = hide(cx, popover, restores_focus, false, None);
    }
}

/// <https://html.spec.whatwg.org/multipage/popover.html#hide-popovers-until>
fn hide_until(cx: &mut Cx, document: NodeId, end: Option<NodeId>) {
    let is_hint = end.is_some_and(|end| list(cx, document, Mode::Hint).contains(&end));
    hide_stack(cx, document, end, Mode::Hint, false, true);
    let end = if is_hint { within(cx, document, |within| within.hint_parent) } else { end };
    hide_stack(cx, document, end, Mode::Auto, false, true);
}

/// Hides the popovers that a dialog which opens is not in.
pub fn hide_around(cx: &mut Cx, dialog: NodeId) {
    let end = parent_popover(cx, dialog, None);
    hide_until(cx, owner(cx, dialog), end);
}

/// Popovers whose trigger owns their place in sequential focus navigation.
/// <https://html.spec.whatwg.org/multipage/interaction.html#associated-focus-navigation-owner>
pub fn invoked(cx: &Cx) -> Vec<(NodeId, NodeId)> {
    let elements = cx.world.overlays.elements.borrow();
    let mut all: Vec<_> =
        elements.iter().filter_map(|(node, overlay)| Some((overlay.source?, *node))).collect();
    let document = cx.world.document.borrow();
    all.retain(|(source, popover)| {
        // The slot, shadow host or document takes precedence over the trigger.
        // Leave these popovers in the flat-tree walk, including unassigned ones
        // which have no place in that walk.
        let Some(parent) = document.parent(*popover) else { return false };
        document.shadow_root(parent).is_none()
            && document.host(parent).is_none()
            && crate::dom::document::root_element(&document, document.owner(*popover)) != Some(parent)
            && document.is_connected(*source)
            && !document.is_shadow_including_ancestor(*popover, *source)
    });
    let place = |node: NodeId| document.top_layer().iter().position(|n| *n == node);
    all.sort_by_key(|(_, popover)| place(*popover));
    all
}

/// The `popover` attribute of an element changed.
pub fn attribute_changed(cx: &mut Cx, node: NodeId, old: Option<&str>, new: Option<&str>) {
    let [before, after] = [old, new].map(|value| value.map(Mode::parse));
    if before == after || !is_open(cx, node) {
        return;
    }
    overlay(cx, node, |overlay| overlay.before = before);
    _ = hide(cx, node, true, true, None);
    overlay(cx, node, |overlay| overlay.before = None);
}

/// An element was removed from its document.
pub fn removed(cx: &mut Cx, node: NodeId) {
    if is_open(cx, node) || picker::is_open(cx, node) {
        _ = hide(cx, node, false, false, None);
    }
}

/// <https://html.spec.whatwg.org/multipage/popover.html#light-dismiss-open-popovers>
pub fn light_dismiss(cx: &mut Cx, target: NodeId, is_press: bool) {
    let document = owner(cx, target);
    if topmost(cx, document).is_none() {
        return;
    }
    let clicked = clicked(cx, target);
    if is_press {
        within(cx, document, |within| within.popover_pressed = clicked);
        return;
    }
    if within(cx, document, |within| within.popover_pressed.take()) == clicked {
        hide_until(cx, document, clicked);
    }
}

/// <https://html.spec.whatwg.org/multipage/popover.html#topmost-clicked-popover>
fn clicked(cx: &Cx, node: NodeId) -> Option<NodeId> {
    let document = owner(cx, node);
    let all = [list(cx, document, Mode::Auto), list(cx, document, Mode::Hint)].concat();
    let place = |popover: Option<NodeId>| popover.and_then(|p| all.iter().position(|n| *n == p));
    let around: Vec<NodeId> = flat_ancestors(cx, node).collect();
    let inside = around.iter().copied().find(|n| all.contains(n));
    let targeted = around.iter().find_map(|n| {
        let target = super::command::popover_of(cx, *n)?;
        let closes = matches!(mode(cx, target), Some(Mode::Auto | Mode::Hint));
        (closes && is_open(cx, target)).then_some(target)
    });
    if place(inside) > place(targeted) { inside } else { targeted }
}

/// The popover that `popovertarget` names:
/// <https://html.spec.whatwg.org/multipage/popover.html#popover-target-element>
pub fn target(cx: &Cx, node: NodeId) -> Option<NodeId> {
    {
        let document = cx.world.document.borrow();
        let element = document.element(node)?;
        let is_button = element.is_html("button")
            || (element.is_html("input")
                && matches!(element.input_type(), "submit" | "image" | "reset" | "button"));
        if !is_button || element.attr("popovertarget").is_none() || document.is_disabled(node) {
            return None;
        }
        // Those have something else to do in a form.
        let resets = element.attr("type").is_some_and(|kind| kind.eq_ignore_ascii_case("reset"));
        if (resets || forms::is_submit_button(&document, node)) && forms::owner(&document, node).is_some() {
            return None;
        }
    }
    reflect::element(cx, node, "popovertarget").filter(|n| mode(cx, *n).is_some())
}

/// <https://html.spec.whatwg.org/multipage/popover.html#popover-target-attribute-activation-behavior>
pub fn activate(cx: &mut Cx, node: NodeId, clicked: Option<NodeId>) {
    let Some(popover) = target(cx, node) else { return };
    let is_inside = {
        let document = cx.world.document.borrow();
        clicked.is_some_and(|clicked| document.is_shadow_including_ancestor(popover, clicked))
            && node != popover
            && document.is_shadow_including_ancestor(node, popover)
    };
    let action = mutation::attr(cx, node, "popovertargetaction").unwrap_or_default().to_ascii_lowercase();
    let is_open = is_open(cx, popover);
    if is_inside || (action == "show" && is_open) || (action == "hide" && !is_open) {
        return;
    }
    if is_open {
        _ = hide(cx, popover, true, true, Some(node));
    } else if can(cx, popover, true) {
        _ = show(cx, popover, Some(node));
    }
}

/// `element.popover`
pub fn get(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let mode = mutation::attr(cx, node, "popover").map(|value| match Mode::parse(&value) {
        Mode::Auto => "auto",
        Mode::Hint => "hint",
        Mode::Manual => "manual",
    });
    cx.nullable(mode)
}

// The methods of elements.

fn source_option(cx: &mut Cx) -> JsResult<Option<NodeId>> {
    let options = cx.dict(0)?;
    let Some(source) = cx.member(options, "source")? else { return Ok(None) };
    match cx.node_of(source).filter(|n| !html_name(cx, *n).is_empty()) {
        Some(node) => Ok(Some(node)),
        None => cx.type_error("The source is not an HTML element"),
    }
}

pub fn show_method(cx: &mut Cx) -> JsResult {
    let (node, source) = (cx.this_node()?, source_option(cx)?);
    let result = show(cx, node, source);
    or_throw(cx, result)
}

pub fn hide_method(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let result = hide(cx, node, true, true, None);
    or_throw(cx, result)
}

pub fn toggle_method(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let (force, source) = match cx.arg(0) {
        value @ (Value::Object(_) | Value::Undefined | Value::Null) => {
            let options = cx.dict(0)?;
            let force = if value.is_undefined() { None } else { cx.member(options, "force")? };
            let force = force.map(|force| cx.vm.to_boolean(force));
            (force, source_option(cx)?)
        }
        value => (Some(cx.vm.to_boolean(value)), None),
    };
    let open = is_open(cx, node);
    let result = match force {
        None | Some(false) if open => hide(cx, node, true, true, None),
        None | Some(true) => show(cx, node, source),
        Some(false) => check(cx, node, open, None).map(|_| ()),
    };
    or_throw(cx, result)?;
    Ok(is_open(cx, node).into())
}
