//! <https://html.spec.whatwg.org/multipage/interactive-elements.html#the-dialog-element>

use super::close_watcher::{self, Closes};
use super::popover;
use super::{
    Kind, NOT_NOW, Problem, Request, before_toggle, flat_ancestors, focused_with, or_throw, overlay, owner,
    queue_toggle, within,
};
use crate::dom::{events, mutation};
use crate::html::{autofocus, focus, html_name, is_shown};
use crate::webidl::{Cx, Interface, Member, Reflect};
use spook_dom::NodeId;
use spook_js::{JsResult, Value};

pub const DIALOG: Interface = crate::html::elements::html(
    "HTMLDialogElement",
    &[
        Member::Reflect("open", "open", Reflect::Bool),
        Member::Attr(
            "returnValue",
            |cx| cx.cached("returnValue", |cx| cx.new_string("")),
            |cx| {
                let value = cx.string(0)?;
                let value = cx.vm.new_string(&value);
                cx.set_cached("returnValue", value);
                Ok(Value::Undefined)
            },
        ),
        Member::Attr(
            "closedBy",
            |cx| {
                let node = cx.this_node()?;
                cx.new_string(closed_by(cx, node))
            },
            |cx| {
                let (node, value) = (cx.this_node()?, cx.string(0)?);
                mutation::set_attr(cx, node, "closedby", &value);
                Ok(Value::Undefined)
            },
        ),
        Member::Method("show", 0, |cx| {
            let node = cx.this_node()?;
            let result = show(cx, node);
            or_throw(cx, result)
        }),
        Member::Method("showModal", 0, |cx| {
            let node = cx.this_node()?;
            let result = show_modal(cx, node, None);
            or_throw(cx, result)
        }),
        Member::Method("close", 0, |cx| {
            let (node, value) = (cx.this_node()?, return_value(cx)?);
            close(cx, node, value, None);
            Ok(Value::Undefined)
        }),
        Member::Method("requestClose", 0, |cx| {
            let (node, value) = (cx.this_node()?, return_value(cx)?);
            request_close(cx, node, value, None);
            Ok(Value::Undefined)
        }),
    ],
);

fn return_value(cx: &mut Cx) -> JsResult<Option<String>> {
    if cx.has(0) { cx.string(0).map(Some) } else { Ok(None) }
}

fn is_open(cx: &Cx, node: NodeId) -> bool {
    mutation::attr(cx, node, "open").is_some()
}

pub fn is_modal(cx: &Cx, node: NodeId) -> bool {
    let document = cx.world.document.borrow();
    document.element(node).and_then(|e| e.extra.as_ref()).is_some_and(|e| e.modal)
}

/// Makes a dialog modal, on top of everything, or not.
fn set_modal(cx: &Cx, node: NodeId, is_modal: bool) {
    let mut document = cx.world.document.borrow_mut();
    if let Some(element) = document.element_mut(node) {
        element.extra_mut().modal = is_modal;
    }
    if !is_modal {
        document.remove_from_top_layer(node);
    } else if !document.top_layer().contains(&node) {
        document.add_to_top_layer(node);
    }
}

/// <https://html.spec.whatwg.org/multipage/interactive-elements.html#computed-closed-by-state>
fn closed_by(cx: &Cx, node: NodeId) -> &'static str {
    let value = mutation::attr(cx, node, "closedby").unwrap_or_default().to_ascii_lowercase();
    match value.as_str() {
        "any" => "any",
        "closerequest" => "closerequest",
        "none" => "none",
        _ if is_modal(cx, node) => "closerequest",
        _ => "none",
    }
}

/// Whether the user may close a dialog, or something asks it to close now.
pub fn takes_requests(cx: &Cx, node: NodeId) -> bool {
    overlay(cx, node, |overlay| overlay.request.is_some()) || closed_by(cx, node) != "none"
}

fn show(cx: &mut Cx, node: NodeId) -> Result<(), Problem> {
    if is_open(cx, node) {
        return if is_modal(cx, node) { Err(NOT_NOW) } else { Ok(()) };
    }
    if !before_toggle(cx, node, true, None) || is_open(cx, node) {
        return Ok(());
    }
    queue_toggle(cx, node, Kind::Dialog, true, None);
    mutation::set_attr(cx, node, "open", "");
    opened(cx, node);
    Ok(())
}

/// <https://html.spec.whatwg.org/multipage/interactive-elements.html#show-a-modal-dialog>
pub fn show_modal(cx: &mut Cx, node: NodeId, source: Option<NodeId>) -> Result<(), Problem> {
    if is_open(cx, node) {
        return if is_modal(cx, node) { Ok(()) } else { Err(NOT_NOW) };
    }
    if !is_shown(cx, node) || popover::is_open(cx, node) {
        return Err(NOT_NOW);
    }
    if !before_toggle(cx, node, true, source)
        || is_open(cx, node)
        || !is_shown(cx, node)
        || popover::is_open(cx, node)
    {
        return Ok(());
    }
    queue_toggle(cx, node, Kind::Dialog, true, source);
    mutation::set_attr(cx, node, "open", "");
    set_modal(cx, node, true);
    opened(cx, node);
    // Nothing around it can keep the focus, even if nothing in it takes that.
    if !contains_focus(cx, node) {
        focus::fix(cx);
    }
    Ok(())
}

fn opened(cx: &mut Cx, node: NodeId) {
    let focused = focused_with(cx, node);
    overlay(cx, node, |overlay| overlay.previous = focused);
    popover::hide_around(cx, node);
    focus_inside(cx, node);
}

/// <https://html.spec.whatwg.org/multipage/interactive-elements.html#dialog-focusing-steps>
pub fn focus_inside(cx: &mut Cx, node: NodeId) {
    let is_own = mutation::attr(cx, node, "autofocus").is_some();
    let control = if is_own { None } else { focus::focus_delegate(cx, node) };
    let control = control.unwrap_or(node);
    if focus::delegate(cx, control).is_some() {
        focus::run(cx, control);
        autofocus::end(cx, control);
    }
}

/// In the dialog's document the focus anchor for a child document is its
/// frame. Keep the actual shadow descendant rather than retargeting to a host.
/// As in other browsers, what shows in a slot of the dialog is in there, too.
fn contains_focus(cx: &Cx, node: NodeId) -> bool {
    let document = owner(cx, node);
    let mut anchor = cx.world.document.borrow().interaction().focused;
    while let Some(current) = anchor {
        if owner(cx, current) == document {
            return cx.world.document.borrow().is_shadow_including_ancestor(node, current)
                || flat_ancestors(cx, current).any(|n| n == node);
        }
        anchor = cx.world.window_for(current).and_then(|window| window.navigable.container);
    }
    false
}

/// <https://html.spec.whatwg.org/multipage/interactive-elements.html#close-the-dialog>
pub fn close(cx: &mut Cx, node: NodeId, value: Option<String>, source: Option<NodeId>) {
    if !is_open(cx, node) {
        return;
    }
    before_toggle(cx, node, false, source);
    if !is_open(cx, node) {
        return;
    }
    queue_toggle(cx, node, Kind::Dialog, false, source);
    mutation::remove_attr(cx, node, "open");
    let was_modal = is_modal(cx, node);
    if was_modal {
        set_modal(cx, node, false);
    }
    let Ok(target) = cx.wrap(node) else { return };
    cx.hold(&[target]);
    if let Some(value) = value {
        let value = cx.vm.new_string(&value);
        cx.set_cached_in(target, "returnValue", value);
    }
    let previous = overlay(cx, node, |overlay| {
        overlay.request = None;
        overlay.previous.take()
    });
    if let Some(previous) = previous.filter(|_| was_modal || contains_focus(cx, node)) {
        focus::run(cx, previous);
    }
    // A missing or inert return target can leave focus in the closed dialog.
    // Let rendering recheck visibility instead of blurring synchronously.
    if contains_focus(cx, node) {
        cx.world.embedder.wake_for_frame();
    }
    cx.queue(vec![target], |cx, values| _ = events::fire(cx, values[0], "close", false, false));
}

/// <https://html.spec.whatwg.org/multipage/interactive-elements.html#dialog-request-close>
pub fn request_close(cx: &mut Cx, node: NodeId, value: Option<String>, source: Option<NodeId>) {
    if !is_open(cx, node) || !is_shown(cx, node) {
        return;
    }
    let watcher = overlay(cx, node, |overlay| {
        overlay.request = Some(Request { value, source });
        overlay.watcher.clone()
    });
    if let Some(watcher) = watcher {
        close_watcher::request(cx, &watcher, false);
    }
    overlay(cx, node, |overlay| overlay.request = None);
}

/// The user, or something else, closes a dialog and nothing said no.
pub fn close_requested(cx: &mut Cx, node: NodeId) {
    let request = overlay(cx, node, |overlay| overlay.request.clone()).unwrap_or_default();
    close(cx, node, request.value, request.source);
}

fn set_up(cx: &mut Cx, node: NodeId) {
    let document = owner(cx, node);
    within(cx, document, |within| {
        within.open_dialogs.retain(|n| *n != node);
        within.open_dialogs.push(node);
    });
    if let Some(watcher) = overlay(cx, node, |overlay| overlay.watcher.take()) {
        watcher.destroy();
    }
    let watcher = close_watcher::establish(cx, document, Closes::Dialog(node));
    overlay(cx, node, |overlay| overlay.watcher = watcher);
}

fn clean_up(cx: &mut Cx, node: NodeId) {
    within(cx, owner(cx, node), |within| within.open_dialogs.retain(|n| *n != node));
    if let Some(watcher) = overlay(cx, node, |overlay| overlay.watcher.take()) {
        watcher.destroy();
    }
}

pub fn open_changed(cx: &mut Cx, node: NodeId, was: bool, is: bool) {
    if was && !is {
        clean_up(cx, node);
    } else if is && !was && is_shown(cx, node) {
        set_up(cx, node);
    }
}

pub fn connected(cx: &mut Cx, node: NodeId) {
    if is_open(cx, node) && is_shown(cx, node) {
        set_up(cx, node);
    }
}

/// The parser added elements, some of which may be dialogs that are open.
pub fn find_new(cx: &mut Cx, new: &[NodeId]) {
    for &node in new {
        let is_known = |cx: &Cx| overlay(cx, node, |overlay| overlay.watcher.is_some());
        if html_name(cx, node) == "dialog" && is_open(cx, node) && !is_known(cx) {
            connected(cx, node);
        }
    }
}

pub fn removed(cx: &mut Cx, node: NodeId) {
    if is_open(cx, node) {
        clean_up(cx, node);
    }
    if is_modal(cx, node) {
        set_modal(cx, node, false);
    }
}

/// <https://html.spec.whatwg.org/multipage/interactive-elements.html#light-dismiss-open-dialogs>
pub fn light_dismiss(cx: &mut Cx, target: NodeId, is_press: bool, is_outside: impl Fn(&Cx, NodeId) -> bool) {
    let document = owner(cx, target);
    let Some(topmost) = within(cx, document, |within| within.open_dialogs.last().copied()) else { return };
    let is_dialog = |n: &NodeId| html_name(cx, *n) == "dialog" && is_open(cx, *n);
    // The space around a modal dialog counts as the dialog's own.
    let is_backdrop = is_dialog(&target) && is_modal(cx, target) && is_outside(cx, target);
    let clicked = if is_backdrop { None } else { flat_ancestors(cx, target).find(is_dialog) };
    if is_press {
        within(cx, document, |within| within.dialog_pressed = clicked);
        return;
    }
    let pressed = within(cx, document, |within| within.dialog_pressed.take());
    if pressed != clicked || clicked == Some(topmost) || closed_by(cx, topmost) != "any" {
        return;
    }
    if let Some(watcher) = overlay(cx, topmost, |overlay| overlay.watcher.clone()) {
        close_watcher::request(cx, &watcher, false);
    }
}

/// What a button's command does to a dialog. The value is the button's.
pub fn command(cx: &mut Cx, node: NodeId, source: NodeId, command: &str) {
    if popover::is_open(cx, node) {
        return;
    }
    let value = mutation::attr(cx, source, "value");
    match (command, is_open(cx, node)) {
        ("close", true) => close(cx, node, value, Some(source)),
        ("request-close", true) => request_close(cx, node, value, Some(source)),
        ("show-modal", false) => _ = show_modal(cx, node, Some(source)),
        _ => {}
    }
}
