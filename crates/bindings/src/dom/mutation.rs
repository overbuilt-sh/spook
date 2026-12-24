//! Changing trees, with everything that has to follow from it:
//! <https://dom.spec.whatwg.org/#mutation-algorithms>

use super::{observer, shadow, text};
use crate::html::loads;
use crate::webidl::Cx;
use spook_dom::{Attribute, Namespace, NodeData, NodeId};
use spook_js::JsResult;

fn is_parent(data: Option<&NodeData>) -> bool {
    matches!(
        data,
        Some(NodeData::Document(_) | NodeData::Fragment | NodeData::ShadowRoot { .. } | NodeData::Element(_))
    )
}

/// <https://dom.spec.whatwg.org/#concept-node-ensure-pre-insertion-validity>
/// With `replaced`, for putting the node in its place.
pub fn ensure_valid(
    cx: &mut Cx,
    parent: NodeId,
    node: NodeId,
    before: Option<NodeId>,
    replaced: Option<NodeId>,
) -> JsResult<()> {
    enum Problem {
        Hierarchy,
        NotFound,
    }
    let check = |cx: &Cx| {
        let document = cx.world.document.borrow();
        if !is_parent(document.data(parent)) || document.is_host_including_ancestor(node, parent) {
            return Err(Problem::Hierarchy);
        }
        if before.or(replaced).is_some_and(|child| document.parent(child) != Some(parent)) {
            return Err(Problem::NotFound);
        }
        let is_document = matches!(document.data(parent), Some(NodeData::Document(_)));
        match document.data(node) {
            None | Some(NodeData::Document(_) | NodeData::ShadowRoot { .. } | NodeData::Attribute { .. }) => {
                return Err(Problem::Hierarchy);
            }
            Some(NodeData::Text(_) | NodeData::CData(_)) if is_document => return Err(Problem::Hierarchy),
            Some(NodeData::Doctype { .. }) if !is_document => return Err(Problem::Hierarchy),
            _ => {}
        }
        if !is_document {
            return Ok(());
        }
        let is_element = |n: &NodeId| document.element(*n).is_some();
        let is_doctype = |n: &NodeId| matches!(document.data(*n), Some(NodeData::Doctype { .. }));
        let others = || document.children(parent).filter(|n| Some(*n) != replaced);
        // What will come after the node.
        let next = match replaced {
            Some(replaced) => document.next_sibling(replaced),
            None => before,
        };
        let following = || std::iter::successors(next, |n| document.next_sibling(*n));
        let preceding = || {
            let last = match next {
                Some(next) => document.previous_sibling(next),
                None => document.last_child(parent),
            };
            std::iter::successors(last, |n| document.previous_sibling(*n)).filter(|n| Some(*n) != replaced)
        };
        let adds_element = match document.data(node) {
            Some(NodeData::Fragment) => {
                let is_text = |n: NodeId| document.text(n).is_some();
                if document.children(node).any(is_text) {
                    return Err(Problem::Hierarchy);
                }
                match document.children(node).filter(is_element).count() {
                    0 => false,
                    1 => true,
                    _ => return Err(Problem::Hierarchy),
                }
            }
            Some(NodeData::Element(_)) => true,
            Some(NodeData::Doctype { .. }) => {
                return if others().any(|n| is_doctype(&n)) || preceding().any(|n| is_element(&n)) {
                    Err(Problem::Hierarchy)
                } else {
                    Ok(())
                };
            }
            _ => false,
        };
        if adds_element && (others().any(|n| is_element(&n)) || following().any(|n| is_doctype(&n))) {
            return Err(Problem::Hierarchy);
        }
        Ok(())
    };
    match check(cx) {
        Ok(()) => Ok(()),
        Err(Problem::Hierarchy) => cx.throw("HierarchyRequestError", "The node cannot be inserted there"),
        Err(Problem::NotFound) => cx.throw("NotFoundError", "The reference node is not a child of this node"),
    }
}

/// <https://dom.spec.whatwg.org/#concept-node-move>
pub fn move_node(cx: &mut Cx, new_parent: NodeId, node: NodeId, child: Option<NodeId>) -> JsResult<()> {
    enum Problem {
        Hierarchy,
        NotFound,
    }
    let check = |cx: &Cx| -> Result<Option<NodeId>, Problem> {
        let document = cx.world.document.borrow();
        if document.shadow_including_root(new_parent) != document.shadow_including_root(node) {
            return Err(Problem::Hierarchy);
        }
        if document.is_host_including_ancestor(node, new_parent) {
            return Err(Problem::Hierarchy);
        }
        if child.is_some_and(|child| document.parent(child) != Some(new_parent)) {
            return Err(Problem::NotFound);
        }
        let is_element = document.element(node).is_some();
        let is_character = matches!(
            document.data(node),
            Some(
                NodeData::Text(_)
                    | NodeData::CData(_)
                    | NodeData::Comment(_)
                    | NodeData::ProcessingInstruction { .. }
            )
        );
        if !is_element && !is_character {
            return Err(Problem::Hierarchy);
        }
        if document.parent(node).is_none() {
            return Err(Problem::Hierarchy);
        }
        let is_document = matches!(document.data(new_parent), Some(NodeData::Document(_)));
        if matches!(document.data(node), Some(NodeData::Text(_))) && is_document {
            return Err(Problem::Hierarchy);
        }
        if is_document && is_element {
            let is_doctype = |n: NodeId| matches!(document.data(n), Some(NodeData::Doctype { .. }));
            let has_element = document.children(new_parent).any(|n| document.element(n).is_some());
            let followed_by_doctype = child.is_some_and(|child| {
                std::iter::successors(Some(child), |n| document.next_sibling(*n)).any(is_doctype)
            });
            if has_element || child.is_some_and(is_doctype) || followed_by_doctype {
                return Err(Problem::Hierarchy);
            }
        }
        Ok(match child {
            Some(child) if child == node => document.next_sibling(node),
            other => other,
        })
    };
    let reference = match check(cx) {
        Ok(reference) => reference,
        Err(Problem::NotFound) => {
            return cx.throw("NotFoundError", "The reference node is not a child of this node");
        }
        Err(Problem::Hierarchy) => {
            return cx.throw("HierarchyRequestError", "The node cannot be moved there");
        }
    };
    let (old_parent, old_previous, old_next, old_index, connected) = {
        let document = cx.world.document.borrow();
        let old_parent = document.parent(node);
        (
            old_parent,
            document.previous_sibling(node),
            document.next_sibling(node),
            document.index_of(node),
            document.is_connected(new_parent),
        )
    };
    let Some(old_parent) = old_parent else {
        return cx.throw("HierarchyRequestError", "The node has no parent");
    };
    super::range::removing(&cx.world, node, old_parent, old_index);
    super::traversal::removing(cx, node);
    cx.world.document.borrow_mut().note_moved(node);
    cx.world.document.borrow_mut().detach(node);
    let new_previous = {
        let document = cx.world.document.borrow();
        match reference {
            Some(child) => document.previous_sibling(child),
            None => document.last_child(new_parent),
        }
    };
    if let Some(child) = reference {
        let index = cx.world.document.borrow().index_of(child);
        super::range::inserted(&cx.world, new_parent, index, 1);
    }
    cx.world.document.borrow_mut().insert_before(new_parent, node, reference);
    observer::add_transient(cx, node, old_parent);
    observer::queue_tree_record(cx, old_parent, &[], &[node], old_previous, old_next);
    observer::queue_tree_record(cx, new_parent, &[node], &[], new_previous, reference);
    // Slots and moving steps: the move does not run the removing or insertion
    // steps, so browsers keep focus, frames, media and animations as they are.
    signal_slots(cx, old_parent);
    signal_slots(cx, new_parent);
    signal_slots(cx, node);
    if connected {
        let descendants = cx.world.document.borrow().shadow_including_descendants(node);
        for id in descendants {
            crate::html::custom_elements::moved(cx, id);
        }
    }
    crate::html::moved(cx, node, old_parent, new_parent, old_next, reference);
    Ok(())
}

fn signal_slots(cx: &mut Cx, node: NodeId) {
    let targets: Vec<NodeId> = {
        let document = cx.world.document.borrow();
        let own_host = shadow::host_of(&document, node);
        let root_host = shadow::host_of(&document, document.root_of(node));
        [Some(node), own_host, root_host].into_iter().flatten().collect()
    };
    for host in targets {
        shadow::content_changed(cx, host, None);
    }
    if cx.world.document.borrow().element(node).is_some_and(|e| e.is_html("slot")) {
        shadow::signal(cx, node);
    }
}

/// <https://dom.spec.whatwg.org/#concept-node-pre-insert>
pub fn pre_insert(cx: &mut Cx, parent: NodeId, node: NodeId, before: Option<NodeId>) -> JsResult<()> {
    ensure_valid(cx, parent, node, before, None)?;
    let before = if before == Some(node) { cx.world.document.borrow().next_sibling(node) } else { before };
    insert(cx, parent, node, before, true);
    Ok(())
}

/// <https://dom.spec.whatwg.org/#concept-node-insert>
pub fn insert(cx: &mut Cx, parent: NodeId, node: NodeId, before: Option<NodeId>, records: bool) {
    let is_fragment = matches!(cx.world.document.borrow().data(node), Some(NodeData::Fragment));
    let nodes: Vec<NodeId> =
        if is_fragment { cx.world.document.borrow().children(node).collect() } else { vec![node] };
    if nodes.is_empty() {
        return;
    }
    if is_fragment {
        for child in &nodes {
            remove(cx, *child, false);
        }
        observer::queue_tree_record(cx, node, &[], &nodes, None, None);
    } else {
        adopt(cx, node, parent);
    }
    let previous = {
        let document = cx.world.document.borrow();
        before.map_or_else(|| document.last_child(parent), |before| document.previous_sibling(before))
    };
    if let Some(before) = before {
        let index = cx.world.document.borrow().index_of(before);
        super::range::inserted(&cx.world, parent, index, nodes.len() as u32);
    }
    for child in &nodes {
        if is_fragment {
            adopt(cx, *child, parent);
        }
        cx.world.document.borrow_mut().insert_before(parent, *child, before);
    }
    if records {
        observer::queue_tree_record(cx, parent, &nodes, &[], previous, before);
    }
    crate::html::children_changed(cx, parent);
    let connected = cx.world.document.borrow().is_connected(parent);
    loads::offers_moved(cx, parent, &nodes, None);
    if connected {
        let inserted: Vec<NodeId> = {
            let document = cx.world.document.borrow();
            nodes.iter().flat_map(|n| document.shadow_including_descendants(*n)).collect()
        };
        {
            let document = cx.world.document.borrow();
            let is_details = |n: &NodeId| document.element(*n).is_some_and(|e| e.is_html("details"));
            let arriving = inserted.iter().copied().filter(is_details);
            cx.world.overlays.arriving.borrow_mut().extend(arriving);
        }
        for id in &inserted {
            crate::html::custom_elements::connected(cx, *id);
        }
        for id in inserted {
            crate::html::connected(cx, id);
        }
    }
}

/// <https://dom.spec.whatwg.org/#concept-node-adopt>
pub fn adopt(cx: &mut Cx, node: NodeId, target: NodeId) {
    if cx.world.document.borrow().parent(node).is_some() {
        remove(cx, node, true);
    }
    let (old, new) = {
        let document = cx.world.document.borrow();
        (document.owner(node), document.owner(target))
    };
    if old == new {
        return;
    }
    let all: Vec<NodeId> = cx.world.document.borrow().shadow_including_descendants(node);
    for id in all {
        cx.world.document.borrow_mut().set_owner(id, new);
        crate::html::custom_elements::adopted(cx, id, old, new);
        if crate::html::html_name(cx, id) == "img" {
            loads::image_changed(cx, id);
        }
    }
}

/// <https://dom.spec.whatwg.org/#concept-node-remove>
pub fn remove(cx: &mut Cx, node: NodeId, records: bool) {
    let (parent, previous, next, index, was_connected) = {
        let document = cx.world.document.borrow();
        let Some(parent) = document.parent(node) else { return };
        let (previous, next) = (document.previous_sibling(node), document.next_sibling(node));
        (parent, previous, next, document.index_of(node), document.is_connected(parent))
    };
    super::range::removing(&cx.world, node, parent, index);
    super::traversal::removing(cx, node);
    crate::html::media::removing(cx, node);
    let removed: Vec<NodeId> = if was_connected {
        cx.world.document.borrow().shadow_including_descendants(node)
    } else {
        Vec::new()
    };
    if was_connected {
        crate::html::removing(cx, node);
    }
    cx.world.document.borrow_mut().detach(node);
    for id in &removed {
        crate::html::custom_elements::disconnected(cx, *id);
        crate::html::disconnected(cx, *id);
    }
    observer::add_transient(cx, node, parent);
    if records {
        observer::queue_tree_record(cx, parent, &[], &[node], previous, next);
    }
    crate::html::children_changed(cx, parent);
    loads::offers_moved(cx, parent, &[node], next);
}

/// <https://dom.spec.whatwg.org/#concept-node-replace>
pub fn replace(cx: &mut Cx, parent: NodeId, node: NodeId, child: NodeId) -> JsResult<()> {
    ensure_valid(cx, parent, node, None, Some(child))?;
    let (previous, mut next) = {
        let document = cx.world.document.borrow();
        (document.previous_sibling(child), document.next_sibling(child))
    };
    if next == Some(node) {
        next = cx.world.document.borrow().next_sibling(node);
    }
    let mut removed = Vec::new();
    if cx.world.document.borrow().parent(child).is_some() {
        remove(cx, child, false);
        removed.push(child);
    }
    let nodes = inserted_nodes(cx, node);
    insert(cx, parent, node, next, false);
    observer::queue_tree_record(cx, parent, &nodes, &removed, previous, next);
    Ok(())
}

fn inserted_nodes(cx: &Cx, node: NodeId) -> Vec<NodeId> {
    let document = cx.world.document.borrow();
    match document.data(node) {
        Some(NodeData::Fragment) => document.children(node).collect(),
        _ => vec![node],
    }
}

/// <https://dom.spec.whatwg.org/#concept-node-replace-all>
pub fn replace_all(cx: &mut Cx, parent: NodeId, node: Option<NodeId>) {
    let removed: Vec<NodeId> = cx.world.document.borrow().children(parent).collect();
    let added = node.map_or_else(Vec::new, |node| inserted_nodes(cx, node));
    for child in &removed {
        remove(cx, *child, false);
    }
    if let Some(node) = node {
        insert(cx, parent, node, None, false);
    }
    if !added.is_empty() || !removed.is_empty() {
        observer::queue_tree_record(cx, parent, &added, &removed, None, None);
    }
}

/// <https://dom.spec.whatwg.org/#string-replace-all>
pub fn set_text_content(cx: &mut Cx, parent: NodeId, value: &str) {
    let node = (!value.is_empty()).then(|| create_in(cx, parent, NodeData::Text(value.to_owned())));
    replace_all(cx, parent, node);
}

/// Makes a node in the document that another one belongs to.
pub fn create_in(cx: &mut Cx, like: NodeId, data: NodeData) -> NodeId {
    let mut document = cx.world.document.borrow_mut();
    let owner = document.owner(like);
    let node = document.create(data);
    document.set_owner(node, owner);
    node
}

// Character data.

pub fn character_data(cx: &Cx, node: NodeId) -> Option<String> {
    match cx.world.document.borrow().data(node)? {
        NodeData::Text(text) | NodeData::CData(text) | NodeData::Comment(text) => Some(text.clone()),
        NodeData::ProcessingInstruction { data, .. } => Some(data.clone()),
        _ => None,
    }
}

/// <https://dom.spec.whatwg.org/#concept-cd-replace>
pub fn replace_data(cx: &mut Cx, node: NodeId, offset: u32, count: u32, data: &str) -> JsResult<()> {
    let Some(old) = character_data(cx, node) else { return Ok(()) };
    let length = text::length(&old);
    if offset > length {
        return cx.throw("IndexSizeError", "The offset is larger than the length of the text");
    }
    let count = count.min(length - offset);
    observer::queue_data_record(cx, node, &old);
    let new = text::replace(&old, offset, count, data);
    if let Some(
        NodeData::Text(text)
        | NodeData::CData(text)
        | NodeData::Comment(text)
        | NodeData::ProcessingInstruction { data: text, .. },
    ) = cx.world.document.borrow_mut().data_mut(node)
    {
        *text = new;
    }
    super::range::replaced(&cx.world, node, offset, count, text::length(data));
    let parent = cx.world.document.borrow().parent(node);
    if let Some(parent) = parent {
        crate::html::children_changed(cx, parent);
    }
    Ok(())
}

pub fn set_data(cx: &mut Cx, node: NodeId, value: &str) -> JsResult<()> {
    replace_data(cx, node, 0, u32::MAX, value)
}

// Attributes.

/// An attribute's value by its namespace and local name.
pub fn attribute(cx: &Cx, element: NodeId, namespace: Option<&str>, local: &str) -> Option<String> {
    let document = cx.world.document.borrow();
    let mut attributes = document.element(element)?.attributes.iter();
    let found = attributes.find(|a| a.namespace.as_deref() == namespace && a.local_name() == local)?;
    Some(found.value.clone())
}

pub fn attr(cx: &Cx, element: NodeId, name: &str) -> Option<String> {
    cx.world.document.borrow().element(element)?.attr(name).map(str::to_owned)
}

/// Sets an attribute without a namespace.
pub fn set_attr(cx: &mut Cx, element: NodeId, name: &str, value: &str) {
    set_attribute(cx, element, Attribute::new(name, value));
}

/// Changes the attribute with the same namespace and local name, or adds one.
pub fn set_attribute(cx: &mut Cx, element: NodeId, attribute: Attribute) {
    let namespace = attribute.namespace.clone();
    let local = attribute.local_name().to_owned();
    let old = self::attribute(cx, element, namespace.as_deref(), &local);
    observer::queue_attribute_record(cx, element, &local, namespace.as_deref(), old.as_deref());
    {
        let mut document = cx.world.document.borrow_mut();
        let Some(target) = document.element_mut(element) else { return };
        let same = |a: &&mut Attribute| a.namespace == namespace && a.local_name() == local;
        match target.attributes.iter_mut().find(same) {
            Some(known) => known.value.clone_from(&attribute.value),
            None => target.attributes.push(attribute.clone()),
        }
    }
    let value = Some(attribute.value.as_str());
    changed(cx, element, namespace.as_deref(), &local, old.as_deref(), value);
}

pub fn remove_attr(cx: &mut Cx, element: NodeId, name: &str) {
    remove_attribute(cx, element, None, name);
}

pub fn remove_attribute(cx: &mut Cx, element: NodeId, namespace: Option<&str>, local: &str) {
    let Some(old) = attribute(cx, element, namespace, local) else { return };
    observer::queue_attribute_record(cx, element, local, namespace, Some(&old));
    let is_it = |a: &Attribute| a.namespace.as_deref() == namespace && a.local_name() == local;
    super::attr::release(cx, element, namespace, local);
    if let Some(target) = cx.world.document.borrow_mut().element_mut(element) {
        target.attributes.retain(|a| !is_it(a));
    }
    changed(cx, element, namespace, local, Some(&old), None);
}

fn changed(
    cx: &mut Cx,
    element: NodeId,
    namespace: Option<&str>,
    local: &str,
    old: Option<&str>,
    new: Option<&str>,
) {
    crate::html::custom_elements::attribute_changed(cx, element, namespace, local, old, new);
    let is_address = || {
        let document = cx.world.document.borrow();
        local == "href"
            && namespace == Some(crate::svg::animated::XLINK)
            && document.element(element).is_some_and(|e| e.namespace == Namespace::Svg)
    };
    if namespace.is_none() || is_address() {
        crate::html::attribute_changed(cx, element, local, old, new);
    }
}

/// <https://dom.spec.whatwg.org/#concept-node-clone>
pub fn clone(cx: &mut Cx, node: NodeId, target: NodeId, deep: bool) -> Option<NodeId> {
    // A stack of what to copy, as trees can be deep.
    let copy = clone_one(cx, node, target, deep)?;
    if deep {
        let children = |cx: &Cx, node| cx.world.document.borrow().children(node).collect::<Vec<_>>();
        let mut work: Vec<(NodeId, NodeId)> =
            children(cx, node).into_iter().rev().map(|c| (c, copy)).collect();
        while let Some((node, parent)) = work.pop() {
            let copy = clone_one(cx, node, target, true)?;
            cx.world.document.borrow_mut().append(parent, copy);
            work.extend(children(cx, node).into_iter().rev().map(|c| (c, copy)));
        }
    }
    Some(copy)
}

fn clone_one(cx: &mut Cx, node: NodeId, target: NodeId, deep: bool) -> Option<NodeId> {
    let mut data = cx.world.document.borrow().data(node)?.clone();
    let mut content = None;
    let mut shadow = None;
    if let NodeData::Element(element) = &mut data
        && let Some(extra) = element.extra.as_deref_mut()
    {
        content = extra.content.take();
        shadow = extra.shadow_root.take();
        extra.attribute_nodes.clear();
        extra.form = None;
        extra.animated = None;
        extra.parser_inserted = false;
    }
    if let NodeData::Attribute { owner, attribute } = &mut data
        && let Some(owner) = owner.take()
    {
        let namespace = attribute.namespace.clone();
        attribute.value = self::attribute(cx, owner, namespace.as_deref(), attribute.local_name())?;
    }
    let is_document = matches!(data, NodeData::Document(_));
    let copy = create_in(cx, target, data);
    if is_document {
        let (from, to) = (cx.world.info(node), cx.world.info(copy));
        to.copy(&from);
    }
    if let Some(content) = content {
        let new = if deep { clone(cx, content, target, true) } else { None };
        let new = new.unwrap_or_else(|| create_in(cx, target, NodeData::Fragment));
        cx.world.document.borrow_mut().element_mut(copy)?.extra_mut().content = Some(new);
    }
    if let Some(shadow) = shadow {
        let options = match cx.world.document.borrow().data(shadow) {
            Some(NodeData::ShadowRoot { options, .. }) if options.clonable => Some(*options),
            _ => None,
        };
        if let Some(options) = options {
            let new = create_in(cx, target, NodeData::ShadowRoot { host: copy, options });
            let children: Vec<NodeId> = cx.world.document.borrow().children(shadow).collect();
            for child in children {
                let child = clone(cx, child, target, true)?;
                cx.world.document.borrow_mut().append(new, child);
            }
            cx.world.document.borrow_mut().element_mut(copy)?.extra_mut().shadow_root = Some(new);
        }
    }
    crate::html::custom_elements::created(cx, copy);
    Some(copy)
}
