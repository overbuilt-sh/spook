//! What screen readers and voice control do for the user. Pages cannot tell it
//! from the mouse and the keyboard, as it is up to people how they use a page.

use super::{activation, choices, focus, forms, input, user_activation};
use crate::dom::events;
use crate::dom::range::{self, Point};
use crate::editing::{host_of, typing};
use crate::webidl::Cx;
use crate::world::World;
use spook_dom::NodeId;
use spook_dom::forms::range::Slider;
use spook_js::Vm;
use std::rc::Rc;

#[derive(Clone, Debug, PartialEq)]
pub enum Assist {
    Press,
    Focus,
    /// Puts this into a field, in place of what is there.
    Write(String),
    /// Selects from one point to another. In a field, these are places in its
    /// value.
    Select([Point; 2]),
    /// Moves a slider and the like.
    SetValue(f64),
    StepRange {
        increase: bool,
    },
}

/// Does something with an element, if that is still there.
pub fn assist(vm: &mut Vm, world: &Rc<World>, node: NodeId, what: &Assist) {
    let is_there = {
        let document = world.document.borrow();
        let is_text = matches!(what, Assist::Select(_)) && document.text(node).is_some();
        let is_there = document.element(node).is_some() || is_text;
        is_there && document.is_connected(node) && !document.is_disabled(node)
    };
    if !is_there {
        return;
    }
    world.task(vm, |cx| {
        let window = cx.window();
        user_activation::notify(cx, &window);
        match what {
            Assist::Press => press(cx, node),
            Assist::Focus => take_focus(cx, node),
            Assist::Write(text) => write(cx, node, text),
            Assist::Select(points) => select(cx, *points),
            Assist::SetValue(_) | Assist::StepRange { .. } => set_value(cx, node, what),
        }
    });
}

pub(super) fn take_focus(cx: &mut Cx, node: NodeId) {
    if let Some(node) = focus::delegate(cx, node) {
        focus::set(cx, Some(node), true);
        cx.view_of(node).reveal(node);
    }
}

fn enabled_label(cx: &Cx, node: NodeId) -> bool {
    let doc = cx.world.document.borrow();
    doc.is_connected(node) && !doc.is_inert(node) && !disabled_by_author(&doc, node)
}

// A focus listener can turn an ordinary button into a submitter, including
// by removing its type. Compare effective actions, not attribute spelling.
pub(super) fn button_kind(doc: &spook_dom::Document, node: NodeId) -> Option<&'static str> {
    let field = doc.element(node)?;
    if field.is_html("button") {
        return Some(if forms::is_submit_button(doc, node) {
            "submit"
        } else if field.attr("type").is_some_and(|kind| kind.eq_ignore_ascii_case("reset")) {
            "reset"
        } else {
            "button"
        });
    }
    if !field.is_html("input") {
        return None;
    }
    match field.input_type() {
        kind @ ("checkbox" | "radio" | "submit" | "image" | "reset" | "button") => Some(kind),
        _ => None,
    }
}

pub(super) fn focus_button(cx: &mut Cx, node: NodeId) -> bool {
    focus_action(cx, node, |doc| {
        let kind = button_kind(doc, node)?;
        let form = if matches!(kind, "submit" | "image" | "reset") {
            forms::owner(doc, node)
        } else {
            None
        };
        Some((kind, form))
    })
}

// Moving focus runs blur and focus listeners. Only dispatch the click if
// the original action is still available in the same document.
fn focus_action<T: PartialEq>(
    cx: &mut Cx,
    node: NodeId,
    action: impl Fn(&spook_dom::Document) -> Option<T>,
) -> bool {
    let target = |cx: &Cx| {
        let doc = cx.world.document.borrow();
        if !doc.is_connected(node)
            || doc.is_disabled(node)
            || doc.is_inert(node)
            || disabled_by_author(&doc, node)
        {
            return None;
        }
        Some((doc.owner(node), action(&doc)?))
    };
    let Some(before) = target(cx) else { return false };
    let focused = cx.world.document.borrow().interaction().focused == Some(node);
    let revision = cx.world.input.focus_revision.get();
    take_focus(cx, node);
    target(cx) == Some(before)
        && cx.world.document.borrow().interaction().focused == Some(node)
        && cx.world.input.focus_revision.get() == revision.wrapping_add(u64::from(!focused))
        && input::reachable(cx, node)
        && focus::is_focusable(cx, node)
}

fn press(cx: &mut Cx, node: NodeId) {
    let (select, option) = {
        let document = cx.world.document.borrow();
        let Some(element) = document.element(node) else { return };
        if button_kind(&document, node).is_some() {
            drop(document);
            if focus_button(cx, node) {
                activation::press(cx, node);
            }
            return;
        }
        if element.is_html("summary") {
            drop(document);
            if focus_action(cx, node, |doc| {
                if !focus::is_details_summary(doc, node) {
                    return None;
                }
                let details = doc.parent(node)?;
                Some((details, doc.element(details)?.attr("open").is_some()))
            }) {
                activation::press(cx, node);
            }
            return;
        }
        if (element.name == "a" || element.is_html("area")) && element.link().is_some() {
            // Image-map areas may have no layout box of their own.
            let area = element.is_html("area");
            drop(document);
            let available = if area && !focus::is_focusable(cx, node) {
                let doc = cx.world.document.borrow();
                doc.is_connected(node) && !doc.is_inert(node) && !disabled_by_author(&doc, node)
            } else {
                focus_action(cx, node, |doc| doc.element(node)?.link().map(str::to_owned))
            };
            if available {
                activation::press(cx, node);
            }
            return;
        }
        if element.is_html("label") {
            drop(document);
            if !enabled_label(cx, node) {
                return;
            }
            take_focus(cx, node);
            if enabled_label(cx, node) {
                activation::press_label(cx, node);
            }
            return;
        }
        if element.is_html("option") {
            let Some(owner) = document.select_of(node) else { return };
            (Some(owner), true)
        } else {
            (element.is_html("select").then_some(node), false)
        }
    };
    let Some(select) = select else {
        take_focus(cx, node);
        activation::press(cx, node);
        return;
    };
    let snapshot = |cx: &Cx| {
        let doc = cx.world.document.borrow();
        if !doc.is_connected(node)
            || doc.is_disabled(select)
            || doc.is_disabled(node)
            || doc.is_inert(node)
            || disabled_by_author(&doc, node)
            || option && !choices::available(cx, &doc, select, node)
        {
            return None;
        }
        let multiple = doc.element(select)?.attr("multiple").is_some();
        Some((doc.owner(select), multiple, doc.selected_options(select)))
    };
    let Some(before) = snapshot(cx) else { return };
    let focused = cx.world.document.borrow().interaction().focused == Some(select);
    let revision = cx.world.input.focus_revision.get();
    take_focus(cx, select);
    if cx.world.document.borrow().interaction().focused != Some(select)
        || cx.world.input.focus_revision.get() != revision.wrapping_add(u64::from(!focused))
        || snapshot(cx).as_ref() != Some(&before)
        || !input::reachable(cx, select)
    {
        return;
    }
    if option {
        choices::press_option(cx, select, node);
    } else {
        choices::press(cx, select, node, true);
    }
}

// Committing the previous editor may run change, blur and focus handlers.
// Compare the editing text, since two incomplete numbers can both submit "".
pub(super) fn focus_for_write(cx: &mut Cx, node: NodeId, kind: &str) -> bool {
    if writable_kind(cx, node) != Some(kind) {
        return false;
    }
    let (owner, text, focused) = {
        let doc = cx.world.document.borrow();
        (doc.owner(node), forms::editing_value(&doc, node), doc.interaction().focused == Some(node))
    };
    let revision = cx.world.input.focus_revision.get();
    take_focus(cx, node);
    let doc = cx.world.document.borrow();
    doc.interaction().focused == Some(node)
        && cx.world.input.focus_revision.get() == revision.wrapping_add(u64::from(!focused))
        && writable_kind(cx, node) == Some(kind)
        && doc.owner(node) == owner
        && forms::editing_value(&doc, node) == text
}

fn write(cx: &mut Cx, node: NodeId, text: &str) {
    let kind = writable_kind(cx, node);
    if kind == Some("date") {
        input::date::replace(cx, node, text);
        return;
    }
    if let Some(kind) = kind {
        if kind == "range" || !focus_for_write(cx, node, kind) {
            return;
        }
        let normalized;
        let text = if kind == "textarea" {
            normalized = text.replace("\r\n", "\n").replace('\r', "\n");
            &normalized
        } else {
            text
        };
        input::replace_field(cx, node, text, "insertText", &|cx| writable_kind(cx, node) == Some(kind));
        return;
    }
    let host = |cx: &Cx| {
        let doc = cx.world.document.borrow();
        doc.is_editing_host(node) && !doc.element(node).is_some_and(|e| e.is_text_control())
    };
    if !host(cx) {
        return;
    }
    take_focus(cx, node);
    if host(cx) && cx.world.document.borrow().interaction().focused == Some(node) {
        let document = cx.window().document.get();
        typing::select_all(cx, document);
        typing::insert(cx, node, text);
    }
}

fn select(cx: &mut Cx, [from, to]: [Point; 2]) {
    let (is_field, host, root) = {
        let document = cx.world.document.borrow();
        let is_field = document.element(from.0).is_some_and(|element| element.is_text_control());
        (is_field, host_of(&document, from.0), document.shadow_including_root(from.0))
    };
    if is_field {
        take_focus(cx, from.0);
        if from.0 == to.0 && cx.world.document.borrow().interaction().focused == Some(from.0) {
            forms::select(cx, from.0, from.1.min(to.1), from.1.max(to.1));
        }
        return;
    }
    match host {
        Some(host) => take_focus(cx, host),
        // A field would keep the caret to itself.
        None => {
            let focused = cx.world.document.borrow().interaction().focused;
            if focused.is_some() {
                focus::set(cx, None, true);
            }
        }
    }
    range::with_selection(cx, root, |cx| _ = range::select(cx, from, to));
}

fn disabled_by_author(document: &spook_dom::Document, node: NodeId) -> bool {
    std::iter::once(node).chain(document.ancestors(node)).find_map(|n| {
        match document.element(n)?.attr("aria-disabled")?.trim().to_ascii_lowercase().as_str() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        }
    }) == Some(true)
}

pub(super) fn writable_kind(cx: &Cx, node: NodeId) -> Option<&'static str> {
    let document = cx.world.document.borrow();
    let element = document.element(node)?;
    let kind = if element.is_html("textarea") {
        "textarea"
    } else if element.is_html("input") && (element.is_text_control() || element.input_type() == "range") {
        element.input_type()
    } else {
        return None;
    };
    if !document.is_connected(node)
        || document.is_disabled(node)
        || document.is_inert(node)
        || disabled_by_author(&document, node)
        || element.attr("aria-readonly").is_some_and(|s| s.trim().eq_ignore_ascii_case("true"))
        || kind != "range" && element.attr("readonly").is_some()
    {
        return None;
    }
    Some(kind)
}

fn set_value(cx: &mut Cx, node: NodeId, action: &Assist) {
    let Some(kind) = writable_kind(cx, node) else { return };
    if !matches!(kind, "range" | "number") {
        return;
    }
    if kind == "number"
        && let Assist::StepRange { increase } = action
    {
        // Use the spinner's editing transaction, including cancelable
        // beforeinput, undo history and the change baseline for blur.
        if focus_for_write(cx, node, kind) {
            input::step_number(cx, node, *increase);
        }
        return;
    }
    if kind == "number" {
        let Assist::SetValue(value) = action else { return };
        let bounded = |cx: &Cx| {
            let document = cx.world.document.borrow();
            let element = document.element(node)?;
            let bound = |name| element.attr(name).and_then(spook_dom::forms::number::parse);
            let min = bound("min").unwrap_or(f64::MIN);
            let max = bound("max").unwrap_or(f64::MAX);
            if min > max || !value.is_finite() {
                return None;
            }
            let next = value.clamp(min, max).to_string();
            (next != forms::value(&document, node)).then_some(next)
        };
        if bounded(cx).is_some()
            && focus_for_write(cx, node, kind)
            && let Some(next) = bounded(cx)
        {
            input::replace_field(cx, node, &next, "insertReplacementText", &|cx| {
                writable_kind(cx, node) == Some(kind) && bounded(cx).as_ref() == Some(&next)
            });
        }
        return;
    }
    let (before, value) = {
        let document = cx.world.document.borrow();
        let before = forms::value(&document, node);
        let value = {
            let slider = Slider::new(document.element(node).unwrap());
            let current = slider.sanitize(&before);
            let next = match action {
                Assist::StepRange { increase } => slider.advance(current, *increase, false),
                Assist::SetValue(value) if value.is_finite() => slider.snap(*value),
                _ => return,
            };
            // A no-op at a bound must not dirty an author-provided default.
            if next == current {
                return;
            }
            next
        };
        (before, value)
    };
    let written = value.to_string();
    if !value.is_finite() || written == before {
        return;
    }
    forms::set_value(cx, node, &written);
    let focus = cx.world.input.focus_revision.get();
    activation::fire_input(cx, node);
    if writable_kind(cx, node) == Some(kind)
        && cx.world.input.focus_revision.get() == focus
        && forms::value(&cx.world.document.borrow(), node) != before
    {
        events::fire_at(cx, node, "change", true, false);
    }
}
