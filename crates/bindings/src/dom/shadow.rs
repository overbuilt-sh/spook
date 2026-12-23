//! <https://dom.spec.whatwg.org/#shadow-trees>

use super::mutation;
use crate::webidl::Member::{Get, Handler, Method};
use crate::webidl::{Cx, Interface, interface};
use spook_dom::{Document, NodeData, NodeId, ShadowOptions};
use spook_js::{JsResult, Value};
use std::cell::RefCell;

pub const SHADOW_ROOT: Interface = interface("ShadowRoot")
    .extends("DocumentFragment")
    .members(&[
        Get("mode", |cx| {
            let options = options(cx)?;
            cx.new_string(if options.open { "open" } else { "closed" })
        }),
        Get("delegatesFocus", |cx| Ok(options(cx)?.delegates_focus.into())),
        Get("slotAssignment", |cx| {
            let options = options(cx)?;
            cx.new_string(if options.manual_slots { "manual" } else { "named" })
        }),
        Get("clonable", |cx| Ok(options(cx)?.clonable.into())),
        Get("serializable", |cx| Ok(options(cx)?.serializable.into())),
        Get("host", |cx| {
            let node = cx.this_node()?;
            let host = host_of(&cx.world.document.borrow(), node);
            cx.wrap_opt(host)
        }),
        Get("activeElement", |cx| {
            let root = cx.this_node()?;
            let focused = crate::html::focus::active_in(cx, root);
            cx.wrap_opt(focused)
        }),
        Method("elementFromPoint", 2, crate::cssom::view::element_from_point),
        Method("elementsFromPoint", 2, crate::cssom::view::elements_from_point),
        Handler("onslotchange"),
    ])
    .mixins(&[crate::html::parsing::SHADOW_MARKUP]);

fn options(cx: &mut Cx) -> JsResult<ShadowOptions> {
    let node = cx.this_node()?;
    match cx.world.document.borrow().data(node) {
        Some(NodeData::ShadowRoot { options, .. }) => Ok(*options),
        _ => Ok(ShadowOptions::default()),
    }
}

pub fn host_of(document: &Document, root: NodeId) -> Option<NodeId> {
    match document.data(root) {
        Some(NodeData::ShadowRoot { host, .. }) => Some(*host),
        _ => None,
    }
}

/// `element.attachShadow(options)`
pub fn attach(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let dict = cx.dict(0)?;
    let mode = cx.member_string(dict, "mode")?;
    let open = match mode.as_deref() {
        Some("open") => true,
        Some("closed") => false,
        _ => return cx.type_error("The mode has to be 'open' or 'closed'"),
    };
    let manual_slots = match cx.member_string(dict, "slotAssignment")?.as_deref() {
        Some("manual") => true,
        Some("named") | None => false,
        _ => return cx.type_error("The slot assignment has to be 'named' or 'manual'"),
    };
    let options = ShadowOptions {
        open,
        delegates_focus: cx.member_bool(dict, "delegatesFocus")?,
        clonable: cx.member_bool(dict, "clonable")?,
        serializable: cx.member_bool(dict, "serializable")?,
        manual_slots,
        declarative: false,
    };
    let (can_host, known) = {
        let document = cx.world.document.borrow();
        (document.element(node).is_some_and(spook_dom::Element::can_host_shadow), document.shadow_root(node))
    };
    if !can_host || crate::html::custom_elements::disables(cx, node, "shadow") {
        return cx.throw("NotSupportedError", "This element cannot have a shadow root");
    }
    if let Some(root) = known {
        let old = match cx.world.document.borrow().data(root) {
            Some(NodeData::ShadowRoot { options, .. }) => *options,
            _ => ShadowOptions::default(),
        };
        if !old.declarative || old.open != open {
            return cx.throw("NotSupportedError", "The element already has a shadow root");
        }
        mutation::replace_all(cx, root, None);
        if let Some(NodeData::ShadowRoot { options, .. }) = cx.world.document.borrow_mut().data_mut(root) {
            options.declarative = false;
        }
        return cx.wrap(root);
    }
    let root = mutation::create_in(cx, node, NodeData::ShadowRoot { host: node, options });
    if let Some(element) = cx.world.document.borrow_mut().element_mut(node) {
        element.extra_mut().shadow_root = Some(root);
    }
    cx.wrap(root)
}

/// <https://dom.spec.whatwg.org/#find-a-slot>
pub fn assigned_slot(cx: &Cx, node: NodeId, only_open: bool) -> Option<NodeId> {
    let document = cx.world.document.borrow();
    if !matches!(document.data(node), Some(NodeData::Element(_) | NodeData::Text(_) | NodeData::CData(_))) {
        return None;
    }
    let root = document.shadow_root(document.parent(node)?)?;
    let Some(NodeData::ShadowRoot { options, .. }) = document.data(root) else { return None };
    if only_open && !options.open {
        return None;
    }
    if options.manual_slots {
        let assigned = cx.world.manual_slots.borrow();
        return document
            .descendants(root)
            .find(|slot| assigned.iter().any(|(s, nodes)| s == slot && nodes.contains(&node)));
    }
    let name = document.element(node).and_then(|e| e.attr("slot")).unwrap_or("");
    document.descendants(root).find(|n| {
        document.element(*n).is_some_and(|e| e.is_html("slot") && e.attr("name").unwrap_or("") == name)
    })
}

/// <https://dom.spec.whatwg.org/#find-slotables>, or what is in the slot
/// itself if nothing is assigned and `fallback` is set.
pub fn assigned_nodes(cx: &Cx, slot: NodeId, flatten: bool) -> Vec<NodeId> {
    let host = {
        let document = cx.world.document.borrow();
        host_of(&document, document.root_of(slot))
    };
    let Some(host) = host else { return Vec::new() };
    let children: Vec<NodeId> = cx.world.document.borrow().children(host).collect();
    let assigned: Vec<NodeId> =
        children.into_iter().filter(|n| assigned_slot(cx, *n, false) == Some(slot)).collect();
    if !flatten {
        return assigned;
    }
    let nodes = if assigned.is_empty() {
        let document = cx.world.document.borrow();
        document
            .children(slot)
            .filter(|n| matches!(document.data(*n), Some(NodeData::Element(_) | NodeData::Text(_))))
            .collect()
    } else {
        assigned
    };
    let mut flat = Vec::new();
    for node in nodes {
        let is_slot = {
            let document = cx.world.document.borrow();
            document.element(node).is_some_and(|e| e.is_html("slot"))
                && host_of(&document, document.root_of(node)).is_some()
        };
        if is_slot { flat.extend(assigned_nodes(cx, node, true)) } else { flat.push(node) }
    }
    flat
}

/// Slots whose content changed, to be told together with mutation observers.
#[derive(Default)]
pub struct Signals(RefCell<Vec<NodeId>>);

/// Notes that the children of a host changed, or one's `slot` attribute.
pub fn content_changed(cx: &mut Cx, host: NodeId, slot_name: Option<&str>) {
    let slots: Vec<NodeId> = {
        let document = cx.world.document.borrow();
        let Some(root) = document.shadow_root(host) else { return };
        let is_named = |n: &NodeId| {
            document.element(*n).is_some_and(|e| {
                e.is_html("slot") && slot_name.is_none_or(|name| e.attr("name").unwrap_or("") == name)
            })
        };
        document.descendants(root).filter(is_named).collect()
    };
    for slot in slots {
        let mut signals = cx.world.slot_signals.0.borrow_mut();
        if !signals.contains(&slot) {
            signals.push(slot);
        }
        drop(signals);
        super::observer::schedule(cx);
    }
}

/// Sends the `slotchange` events that are due.
pub fn signal_slots(cx: &mut Cx) {
    let slots = cx.world.slot_signals.0.take();
    for slot in slots {
        super::events::fire_at(cx, slot, "slotchange", true, false);
    }
}

/// `slot.assignedNodes(options)`
pub fn assigned(cx: &mut Cx, only_elements: bool) -> JsResult {
    let (slot, dict) = (cx.this_node()?, cx.dict(0)?);
    let flatten = cx.member_bool(dict, "flatten")?;
    let mut nodes = assigned_nodes(cx, slot, flatten);
    if only_elements {
        nodes.retain(|n| cx.world.document.borrow().element(*n).is_some());
    }
    let nodes = nodes.into_iter().map(|n| cx.wrap(n)).collect::<JsResult<Vec<Value>>>()?;
    Ok(cx.vm.new_array(nodes).into())
}

/// `slot.assign(...nodes)`
pub fn assign(cx: &mut Cx) -> JsResult {
    let slot = cx.this_node()?;
    let nodes = (0..cx.arg_count()).map(|index| cx.node(index)).collect::<JsResult<Vec<_>>>()?;
    let mut all = cx.world.manual_slots.borrow_mut();
    all.retain(|(known, _)| *known != slot);
    all.iter_mut().for_each(|(_, known)| known.retain(|n| !nodes.contains(n)));
    all.push((slot, nodes));
    Ok(Value::Undefined)
}
