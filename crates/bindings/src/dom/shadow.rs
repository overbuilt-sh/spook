//! <https://dom.spec.whatwg.org/#shadow-trees>

use super::mutation;
use crate::cssom::sheets;
use crate::html::custom_elements::registry;
use crate::webidl::Member::{Attr, Get, Handler, Method};
use crate::webidl::{Cx, Interface, interface};
use spook_dom::{Document, NodeData, NodeId, ShadowOptions};
use spook_js::{JsResult, Value};
use std::cell::RefCell;
use std::collections::HashSet;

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
        Get("customElementRegistry", registry::of_node),
        Get("host", |cx| {
            let node = cx.this_node()?;
            let host = host_of(&cx.world.document.borrow(), node);
            cx.wrap_opt(host)
        }),
        Attr("fullscreenElement", crate::html::overlays::fullscreen::element, |_| Ok(Value::Undefined)),
        Get("pointerLockElement", crate::html::pointer_lock::element),
        Get("activeElement", |cx| {
            let root = cx.this_node()?;
            let focused = crate::html::focus::active_in(cx, root);
            cx.wrap_opt(focused)
        }),
        Method("elementFromPoint", 2, crate::cssom::view::element_from_point),
        Method("elementsFromPoint", 2, crate::cssom::view::elements_from_point),
        Get("styleSheets", sheets::sheet_list),
        Method("getAnimations", 0, crate::animations::all_in_tree),
        Attr("adoptedStyleSheets", sheets::adopted, sheets::set_adopted),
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
        available_to_internals: crate::html::custom_elements::is_defined(cx, node),
    };
    let registry = registry::given(cx, dict, node)?;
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
    {
        let mut tree = cx.world.document.borrow_mut();
        let registry = registry.unwrap_or_else(|| tree.registry(tree.owner(node)));
        tree.set_registry(root, registry);
    }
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
    document.slot_of(node)
}

/// <https://dom.spec.whatwg.org/#find-slotables>, or what is in the slot
/// itself if nothing is assigned and `fallback` is set.
pub fn assigned_nodes(cx: &Cx, slot: NodeId, flatten: bool) -> Vec<NodeId> {
    let is_in_shadow_tree = {
        let document = cx.world.document.borrow();
        document.host(document.root_of(slot)).is_some()
    };
    if !is_in_shadow_tree {
        return Vec::new();
    }
    let assigned = cx.world.document.borrow().slotted(slot);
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

/// Notes that a slot has to hear about its content.
fn signal(cx: &mut Cx, slot: NodeId) {
    let mut signals = cx.world.slot_signals.0.borrow_mut();
    if !signals.contains(&slot) {
        signals.push(slot);
    }
    drop(signals);
    super::observer::schedule(cx);
}

/// The slots of a tree with a name, in order. Only the first gets anything.
fn slots_named(document: &Document, root: NodeId, name: &str) -> Vec<NodeId> {
    let is_named = |n: &NodeId| {
        document.element(*n).is_some_and(|e| e.is_html("slot") && e.attr("name").unwrap_or("") == name)
    };
    document.descendants(root).filter(is_named).collect()
}

/// The name of the slot that a node goes to, if it can go to one.
fn wanted_slot(document: &Document, node: NodeId) -> Option<&str> {
    match document.data(node)? {
        NodeData::Element(element) => Some(element.attr("slot").unwrap_or("")),
        NodeData::Text(_) | NodeData::CData(_) => Some(""),
        _ => None,
    }
}

/// The shadow tree that a node is in, with its host, if slots there are filled
/// by name.
fn tree_with_names(document: &Document, node: NodeId) -> Option<(NodeId, NodeId)> {
    if !document.has_shadow_trees() {
        return None;
    }
    let root = document.root_of(node);
    match document.data(root) {
        Some(NodeData::ShadowRoot { host, options }) if !options.manual_slots => Some((root, *host)),
        _ => None,
    }
}

/// Notes that something for the slot with a name came to a host or left it.
pub fn content_changed(cx: &mut Cx, host: NodeId, slot_name: &str) {
    let slot = {
        let document = cx.world.document.borrow();
        let Some(root) = document.shadow_root(host) else { return };
        match document.data(root) {
            Some(NodeData::ShadowRoot { options, .. }) if !options.manual_slots => {
                slots_named(&document, root, slot_name).first().copied()
            }
            _ => None,
        }
    };
    if let Some(slot) = slot {
        signal(cx, slot);
    }
}

/// Notes that nodes came to a parent or left it: the slots around them hear
/// about it.
pub fn children_moved(cx: &mut Cx, parent: NodeId, nodes: &[NodeId]) {
    let (names, is_fallback, left) = {
        let document = cx.world.document.borrow();
        if !document.has_shadow_trees() {
            return;
        }
        // Nodes that come back to such a host are not news to the standard.
        let left: Vec<NodeId> =
            nodes.iter().filter_map(|node| document.slot_left_by(*node, parent)).collect();
        let mut names: Vec<String> = Vec::new();
        if document.shadow_root(parent).is_some() {
            for name in nodes.iter().filter_map(|node| wanted_slot(&document, *node)) {
                if !names.iter().any(|known| known == name) {
                    names.push(name.to_owned());
                }
            }
        }
        // What a slot shows by itself, as long as nothing is put in it.
        let is_fallback = document.element(parent).is_some_and(|e| e.is_html("slot"))
            && document.host(document.root_of(parent)).is_some()
            && document.slotted(parent).is_empty();
        (names, is_fallback, left)
    };
    for slot in left {
        signal(cx, slot);
    }
    for name in names {
        content_changed(cx, parent, &name);
    }
    if is_fallback {
        signal(cx, parent);
    }
}

/// Notes that the slots in `node` came to a shadow tree, or are about to leave
/// it. What was in others with their names goes to them, or back.
pub fn slots_moved(cx: &mut Cx, node: NodeId) {
    let given = cx.world.document.borrow().given_slots_in(node);
    for slot in given {
        signal(cx, slot);
    }
    let told: Vec<NodeId> = {
        let document = cx.world.document.borrow();
        let Some((root, host)) = tree_with_names(&document, node) else { return };
        if document.first_child(host).is_none() {
            return;
        }
        let is_slot = |n: &NodeId| document.element(*n).is_some_and(|e| e.is_html("slot"));
        let moving: Vec<NodeId> =
            std::iter::once(node).chain(document.descendants(node)).filter(is_slot).collect();
        let mut told = Vec::new();
        for slot in &moving {
            let name = document.element(*slot).and_then(|e| e.attr("name")).unwrap_or("");
            if !document.children(host).any(|n| wanted_slot(&document, n) == Some(name)) {
                continue;
            }
            let named = slots_named(&document, root, name);
            if named.first() == Some(slot) {
                told.push(*slot);
                told.extend(named.iter().find(|other| !moving.contains(other)));
            }
        }
        told
    };
    for slot in told {
        signal(cx, slot);
    }
}

/// Notes that a slot has another name.
pub fn slot_renamed(cx: &mut Cx, slot: NodeId, old: &str, new: &str) {
    let told: Vec<NodeId> = {
        let document = cx.world.document.borrow();
        let Some((root, host)) = tree_with_names(&document, slot) else { return };
        let is_filled = |name: &str| document.children(host).any(|n| wanted_slot(&document, n) == Some(name));
        let mut told = Vec::new();
        for name in [old, new].into_iter().filter(|name| old != new && is_filled(name)) {
            // The one that had the content, or gets it, and this one.
            told.extend(slots_named(&document, root, name).into_iter().find(|other| *other != slot));
            told.push(slot);
        }
        told
    };
    for slot in told {
        signal(cx, slot);
    }
}

/// Take the current turn's slots before any observer can add more.
pub fn take_signals(cx: &mut Cx) -> Vec<NodeId> {
    let slots = cx.world.slot_signals.0.take();
    // Redistribution can put the focused node under an inert slot.
    if !slots.is_empty() {
        crate::html::focus::eligibility_changed(cx);
    }
    for slot in &slots {
        let _ = cx.wrap(*slot);
    }
    slots
}

pub fn signal_slots(cx: &mut Cx, slots: Vec<NodeId>) {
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
    let (mut nodes, mut known) = (Vec::new(), HashSet::new());
    for index in 0..cx.arg_count() {
        let node = cx.node(index)?;
        if wanted_slot(&cx.world.document.borrow(), node).is_none() {
            return cx.type_error("Only elements and texts can be in a slot");
        }
        if known.insert(node) {
            nodes.push(node);
        }
    }
    let changed: Vec<NodeId> = {
        let mut document = cx.world.document.borrow_mut();
        let root = document.root_of(slot);
        let mut slots: Vec<NodeId> = match document.host(root) {
            Some(_) => document
                .descendants(root)
                .filter(|n| document.element(*n).is_some_and(|e| e.is_html("slot")))
                .collect(),
            None => Vec::new(),
        };
        // These can be in any tree, and lose what this one gets.
        for slot in nodes.iter().filter_map(|node| document.slot_of(*node)) {
            if !slots.contains(&slot) {
                slots.push(slot);
            }
        }
        let before: Vec<_> = slots.iter().map(|slot| document.slotted(*slot)).collect();
        document.assign(slot, nodes);
        let pairs = slots.into_iter().zip(before);
        pairs.filter(|(slot, before)| document.slotted(*slot) != *before).map(|(slot, _)| slot).collect()
    };
    for slot in changed {
        signal(cx, slot);
    }
    Ok(Value::Undefined)
}
