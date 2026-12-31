//! The options of a `<select>` with `appearance: base-select`, which show on top
//! of the page and close like a popover, but without its events:
//! <https://html.spec.whatwg.org/multipage/form-elements.html#show-the-picker,-if-applicable>

use super::{Mode, hide_stack, list, parent_popover};
use crate::dom::mutation;
use crate::html::overlays::close_watcher::{self, Closes};
use crate::html::overlays::{is_focus_in, overlay, owner, within};
use crate::html::{choices, focus, is_shown};
use crate::webidl::Cx;
use spook_dom::{Element, NodeId};

pub fn is_open(cx: &Cx, select: NodeId) -> bool {
    cx.world.document.borrow().element(select).is_some_and(Element::is_picker_open)
}

fn set_open(cx: &Cx, select: NodeId, is_open: bool) {
    let mut document = cx.world.document.borrow_mut();
    if let Some(element) = document.element_mut(select) {
        element.extra_mut().picker_open = is_open;
    }
    if is_open {
        document.add_to_top_layer(select);
    } else {
        document.remove_from_top_layer(select);
    }
}

/// Returns whether the page can show the options. It cannot if the `<select>` is
/// on top of the page itself.
pub fn show(cx: &mut Cx, select: NodeId) -> bool {
    if is_open(cx, select) {
        return true;
    }
    let is_on_top = |cx: &Cx| cx.world.document.borrow().top_layer().contains(&select);
    if is_on_top(cx) || mutation::attr(cx, select, "popover").is_some() {
        return false;
    }
    let document = owner(cx, select);
    if within(cx, document, |within| within.is_showing || within.hiding > 0) {
        return true;
    }
    // Hints close before other popovers do, so whatever is in one is one.
    let parent = parent_popover(cx, select, None);
    let is_in_hint = parent.is_some_and(|parent| list(cx, document, Mode::Hint).contains(&parent));
    let opened = if is_in_hint { Mode::Hint } else { Mode::Auto };
    within(cx, document, |within| within.is_showing = true);
    hide_stack(cx, document, parent, Mode::Hint, false, true);
    if opened == Mode::Auto {
        hide_stack(cx, document, parent, Mode::Auto, false, true);
    }
    within(cx, document, |within| within.is_showing = false);
    // Listeners may have done anything meanwhile.
    if !is_shown(cx, select) || owner(cx, select) != document || is_on_top(cx) {
        return true;
    }
    let watcher = close_watcher::establish(cx, document, Closes::Popover(select));
    overlay(cx, select, |overlay| (overlay.opened, overlay.watcher) = (Some(opened), watcher));
    set_open(cx, select, true);
    true
}

/// Also closes what was opened from there. The focus goes back to the `<select>`
/// if it was on an option.
pub fn hide(cx: &mut Cx, select: NodeId, fires: bool) {
    if !is_open(cx, select) {
        return;
    }
    let document = owner(cx, select);
    within(cx, document, |within| within.hiding += 1);
    for mode in [Mode::Hint, Mode::Auto] {
        // It is only in one of them. Hints that show go with either.
        let is_in = list(cx, document, mode).contains(&select);
        if is_in || mode == Mode::Hint && within(cx, document, |within| within.hint_parent == Some(select)) {
            hide_stack(cx, document, is_in.then_some(select), mode, false, fires);
        }
    }
    within(cx, document, |within| within.hiding -= 1);
    if !is_open(cx, select) {
        return;
    }
    set_open(cx, select, false);
    cx.world.input.choices.clear();
    let watcher = overlay(cx, select, |overlay| {
        overlay.opened = None;
        overlay.watcher.take()
    });
    let no_hints = list(cx, document, Mode::Hint).is_empty();
    within(cx, document, |within| {
        if no_hints || within.hint_parent == Some(select) {
            within.hint_parent = None;
        }
    });
    if let Some(watcher) = watcher {
        watcher.destroy();
    }
    if is_shown(cx, select) && is_focus_in(cx, select) {
        focus::run(cx, select);
    }
}

/// Closes those that the page does not show anymore because of their style.
pub fn fix(cx: &mut Cx) {
    let open: Vec<NodeId> = {
        let document = cx.world.document.borrow();
        let top_layer = document.top_layer().iter().copied();
        top_layer.filter(|n| document.element(*n).is_some_and(Element::is_picker_open)).collect()
    };
    for select in open {
        if !choices::has_picker(cx, select) {
            hide(cx, select, true);
        }
    }
}
