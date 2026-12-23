//! <https://html.spec.whatwg.org/multipage/interaction.html#focus>

use crate::dom::{events, mutation};
use crate::webidl::Cx;
use spook_dom::{Document, Interaction, Namespace, NodeData, NodeId};
use spook_js::{JsResult, Value};

/// `document.activeElement`
pub fn active_in(cx: &Cx, document: NodeId) -> Option<NodeId> {
    let focused = cx.world.document.borrow().interaction().focused;
    let focused = focused.filter(|n| cx.world.document.borrow().owner(*n) == document);
    if let Some(node) = focused {
        return Some(events::retarget(cx, node, Some(document)));
    }
    cx.world.window_for(document)?;
    // The element that shows the document with the focus.
    let mut inside = cx.world.document.borrow().interaction().focused;
    while let Some(node) = inside {
        inside = cx.world.window_for(node).and_then(|w| w.navigable.container);
        if let Some(container) = inside.filter(|n| cx.world.document.borrow().owner(*n) == document) {
            return Some(container);
        }
    }
    let tree = cx.world.document.borrow();
    crate::dom::document::body(&tree, document)
        .or_else(|| crate::dom::document::root_element(&tree, document))
}

/// Whether an element can have the focus without a `tabindex`.
fn is_control(document: &Document, node: NodeId) -> bool {
    let Some(element) = document.element(node) else { return false };
    if element.name == "a" && matches!(element.namespace, Namespace::Html | Namespace::Svg) {
        return element.attr("href").is_some();
    }
    if element.namespace != Namespace::Html {
        return false;
    }
    match element.name.as_str() {
        "area" => element.attr("href").is_some(),
        "input" => element.input_type() != "hidden",
        "button" | "select" | "textarea" | "iframe" => true,
        "summary" => is_details_summary(document, node),
        _ => element.attr("contenteditable").is_some_and(|v| !v.eq_ignore_ascii_case("false")),
    }
}

/// Whether this is the `<summary>` that opens a `<details>`.
pub fn is_details_summary(document: &Document, node: NodeId) -> bool {
    document.parent(node).is_some_and(|parent| {
        let is = |n: NodeId, name: &str| document.element(n).is_some_and(|e| e.is_html(name));
        is(parent, "details") && document.children(parent).find(|n| is(*n, "summary")) == Some(node)
    })
}

fn index_of(document: &Document, node: NodeId) -> Option<i32> {
    let value = document.element(node)?.attr("tabindex")?;
    super::reflect::parse_integer(value).and_then(|n| i32::try_from(n).ok())
}

pub fn tab_index(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let document = cx.world.document.borrow();
    let default = if is_control(&document, node) { 0 } else { -1 };
    Ok(index_of(&document, node).unwrap_or(default).into())
}

/// <https://html.spec.whatwg.org/multipage/interaction.html#focusable-area>
pub fn is_focusable(cx: &Cx, node: NodeId) -> bool {
    let around: Vec<NodeId> = {
        let document = cx.world.document.borrow();
        if !(is_control(&document, node) || index_of(&document, node).is_some()) || document.is_disabled(node)
        {
            return false;
        }
        std::iter::once(node)
            .chain(document.ancestors(node))
            .filter(|n| document.element(*n).is_some())
            .collect()
    };
    super::is_shown(cx, node)
        && around.iter().all(|n| {
            cx.view_of(*n).computed_value(*n, None, "display").is_some_and(|display| display != "none")
        })
        && cx.view_of(node).computed_value(node, None, "visibility").is_some_and(|v| v == "visible")
}

/// The element that gets the focus if this one is asked to: itself, or one in
/// its shadow tree.
fn delegate(cx: &Cx, node: NodeId) -> Option<NodeId> {
    let root = {
        let document = cx.world.document.borrow();
        document.shadow_root(node).filter(|root| {
            matches!(document.data(*root), Some(NodeData::ShadowRoot { options, .. }) if options.delegates_focus)
        })
    };
    let Some(root) = root else { return Some(node).filter(|n| is_focusable(cx, *n)) };
    let inside: Vec<NodeId> = cx.world.document.borrow().shadow_including_descendants(root);
    inside.into_iter().find(|n| is_focusable(cx, *n))
}

pub fn focus(cx: &mut Cx) -> JsResult {
    let (node, options) = (cx.this_node()?, cx.dict(0)?);
    let stays = cx.member_bool(options, "preventScroll")?;
    if let Some(node) = delegate(cx, node) {
        let is_text = cx.world.document.borrow().element(node).is_some_and(|e| e.is_text_control());
        let was_visible = cx.world.document.borrow().interaction();
        let visible = is_text || was_visible.focused.is_none() || was_visible.focus_visible;
        set(cx, Some(node), visible);
        if !stays {
            cx.view_of(node).reveal(node);
        }
    }
    Ok(Value::Undefined)
}

pub fn blur(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    if cx.world.document.borrow().interaction().focused == Some(node) {
        set(cx, None, false);
    }
    Ok(Value::Undefined)
}

/// Moves the focus:
/// <https://html.spec.whatwg.org/multipage/interaction.html#focus-update-steps>
pub fn set(cx: &mut Cx, new: Option<NodeId>, visible: bool) {
    let before = cx.world.document.borrow().interaction();
    let old = before.focused;
    if old == new {
        cx.world.document.borrow_mut().set_interaction(Interaction { focus_visible: visible, ..before });
        return;
    }
    let targets = [old, new].map(|n| n.and_then(|n| cx.wrap(n).ok()));
    cx.hold(&targets.iter().flatten().copied().collect::<Vec<_>>());
    super::input::commit(cx);
    cx.world.document.borrow_mut().set_interaction(Interaction { focused: None, ..before });
    let send = |cx: &mut Cx, target: Option<Value>, related: Option<Value>, kinds: [(&str, bool); 2]| {
        let Some(target) = target else { return };
        for (kind, bubbles) in kinds {
            let view = cx.window().this.into();
            let fields = [("relatedTarget", related.unwrap_or(Value::Null)), ("view", view)];
            let event = events::create(cx, "FocusEvent", kind, [bubbles, false, true], &fields);
            events::dispatch(cx, target, event);
        }
    };
    send(cx, targets[0], targets[1], [("blur", false), ("focusout", true)]);
    // A listener may have moved it elsewhere.
    let now = cx.world.document.borrow().interaction();
    let is_there = new.is_some_and(|n| cx.world.document.borrow().is_connected(n));
    if now.focused.is_some() || !is_there {
        return;
    }
    cx.world.document.borrow_mut().set_interaction(Interaction {
        focused: new,
        focus_visible: visible,
        ..now
    });
    super::input::remember(cx);
    send(cx, targets[1], targets[0], [("focus", false), ("focusin", true)]);
}

/// An element that is removed loses the focus without anyone being told.
pub fn removing(cx: &mut Cx, node: NodeId) {
    let now = cx.world.document.borrow().interaction();
    let is_gone =
        |n: Option<NodeId>| n.filter(|n| !cx.world.document.borrow().is_shadow_including_ancestor(node, *n));
    let next = Interaction {
        focused: is_gone(now.focused),
        hovered: is_gone(now.hovered),
        active: is_gone(now.active),
        target: is_gone(now.target),
        ..now
    };
    cx.world.document.borrow_mut().set_interaction(next);
}

/// The element that the tab key goes to:
/// <https://html.spec.whatwg.org/multipage/interaction.html#sequential-focus-navigation>
pub fn next(cx: &Cx, backwards: bool) -> Option<NodeId> {
    let window = cx.window();
    let mut stops: Vec<(i32, NodeId)> = {
        let document = cx.world.document.borrow();
        let all = document.shadow_including_descendants(window.document.get());
        let index = |n: NodeId| index_of(&document, n).or_else(|| is_control(&document, n).then_some(0));
        all.into_iter().filter_map(|n| Some((index(n)?, n))).filter(|(index, _)| *index >= 0).collect()
    };
    // Those with a positive number come first, in that order.
    stops.sort_by_key(|(index, _)| if *index == 0 { i32::MAX } else { *index });
    if backwards {
        stops.reverse();
    }
    let focused = cx.world.document.borrow().interaction().focused;
    let at = focused.and_then(|f| stops.iter().position(|(_, n)| *n == f)).map_or(0, |at| at + 1);
    let (before, after) = stops.split_at(at);
    after.iter().chain(before).map(|(_, n)| *n).find(|n| is_focusable(cx, *n) && !is_skipped(cx, *n))
}

/// Of a group of radio buttons, only the checked one is a stop.
fn is_skipped(cx: &Cx, node: NodeId) -> bool {
    let is_radio = mutation::attr(cx, node, "type").is_some_and(|t| t.eq_ignore_ascii_case("radio"));
    let document = cx.world.document.borrow();
    is_radio
        && !document.element(node).is_some_and(|e| e.is_checked())
        && super::forms::radio_group(&document, node)
            .iter()
            .any(|n| document.element(*n).is_some_and(|e| e.is_checked()))
}
