//! Changing trees, with everything that has to follow from it:
//! <https://dom.spec.whatwg.org/#mutation-algorithms>

use super::{attr, observer, text};
use crate::html::custom_elements::registry;
use crate::html::{loads, selectedcontent};
use crate::webidl::Cx;
use spook_dom::{Attribute, Document, Namespace, NodeData, NodeId, Registry};
use spook_js::JsResult;

fn is_parent(data: Option<&NodeData>) -> bool {
    matches!(
        data,
        Some(NodeData::Document(_) | NodeData::Fragment | NodeData::ShadowRoot { .. } | NodeData::Element(_))
    )
}

/// ShadowRoot inherits DocumentFragment. Insertion uses the children of
/// either kind of fragment, leaving the fragment itself in place.
pub(super) fn is_fragment(data: Option<&NodeData>) -> bool {
    matches!(data, Some(NodeData::Fragment | NodeData::ShadowRoot { .. }))
}

#[derive(Clone, Copy)]
pub enum Insertion {
    Before(Option<NodeId>),
    Replace(NodeId),
    ReplaceAll,
}

/// <https://dom.spec.whatwg.org/#concept-node-ensure-pre-insertion-validity>
pub fn ensure_valid(cx: &mut Cx, parent: NodeId, node: NodeId, at: Insertion) -> JsResult<()> {
    enum Problem {
        Hierarchy,
        NotFound,
    }
    let check = |cx: &Cx| {
        let document = cx.world.document.borrow();
        if !is_parent(document.data(parent)) || document.is_host_including_ancestor(node, parent) {
            return Err(Problem::Hierarchy);
        }
        let child = match at {
            Insertion::Before(child) => child,
            Insertion::Replace(child) => Some(child),
            Insertion::ReplaceAll => None,
        };
        if child.is_some_and(|child| document.parent(child) != Some(parent)) {
            return Err(Problem::NotFound);
        }
        let is_document = matches!(document.data(parent), Some(NodeData::Document(_)));
        match document.data(node) {
            None | Some(NodeData::Document(_) | NodeData::Attribute { .. }) => {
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
        let remains = |n: &NodeId| match at {
            Insertion::Before(_) => true,
            Insertion::Replace(child) => *n != child,
            Insertion::ReplaceAll => false,
        };
        let others = || document.children(parent).filter(remains);
        // What will come after the node.
        let next = match at {
            Insertion::Replace(replaced) => document.next_sibling(replaced),
            _ => child,
        };
        let following = || std::iter::successors(next, |n| document.next_sibling(*n));
        let preceding = || {
            let last = match next {
                Some(next) => document.previous_sibling(next),
                None => document.last_child(parent),
            };
            std::iter::successors(last, |n| document.previous_sibling(*n)).filter(remains)
        };
        let adds_element = match document.data(node) {
            data if is_fragment(data) => {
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

/// <https://dom.spec.whatwg.org/#concept-node-pre-insert>
pub fn pre_insert(cx: &mut Cx, parent: NodeId, node: NodeId, before: Option<NodeId>) -> JsResult<()> {
    ensure_valid(cx, parent, node, Insertion::Before(before))?;
    let before = if before == Some(node) { cx.world.document.borrow().next_sibling(node) } else { before };
    insert(cx, parent, node, before, true);
    Ok(())
}

/// <https://dom.spec.whatwg.org/#concept-node-move>
pub fn move_before(cx: &mut Cx, parent: NodeId, node: NodeId, before: Option<NodeId>) -> JsResult<()> {
    let (same_root, old, previous, next) = {
        let document = cx.world.document.borrow();
        (
            document.shadow_including_root(node) == document.shadow_including_root(parent),
            document.parent(node),
            document.previous_sibling(node),
            document.next_sibling(node),
        )
    };
    let Some(old) = old.filter(|_| same_root) else {
        return cx.throw("HierarchyRequestError", "The nodes must belong to the same tree");
    };
    ensure_valid(cx, parent, node, Insertion::Before(before))?;
    // Unlike insertion, a move only accepts elements and character data.
    if matches!(cx.world.document.borrow().data(node), Some(NodeData::Doctype { .. } | NodeData::Fragment)) {
        return cx.throw("HierarchyRequestError", "The node cannot be moved");
    }
    let before = if before == Some(node) { next } else { before };

    // Update positions as for removal and insertion, without disconnecting
    // the subtree or running scripts between the two tree edits.
    let shown = selectedcontent::moving(cx, node);
    crate::html::focus::moving(cx, node);
    crate::html::media::moving(cx, node, parent);
    super::range::removing(&cx.world, node, old);
    super::traversal::removing(cx, node);
    super::shadow::slots_moved(cx, node);
    cx.world.document.borrow_mut().detach(node);
    crate::html::forms::detached(&mut cx.world.document.borrow_mut(), node, old);
    if let Some(child) = before {
        super::range::inserting(&cx.world, parent, child, 1);
    }
    {
        let mut document = cx.world.document.borrow_mut();
        document.insert_before(parent, node, before);
        document.note_moved(node);
    }
    selectedcontent::moved(cx, node, shown);
    crate::html::forms::prune_past_names_for(cx, &[node]);
    let new_previous = cx.world.document.borrow().previous_sibling(node);
    observer::add_transient(cx, node, old);
    observer::queue_tree_record(cx, old, &[], &[node], previous, next);
    observer::queue_tree_record(cx, parent, &[node], &[], new_previous, before);
    super::shadow::children_moved(cx, old, &[node]);
    super::shadow::children_moved(cx, parent, &[node]);
    super::shadow::slots_moved(cx, node);
    if old == parent && crate::html::html_name(cx, node) == "source" {
        loads::source_reordered(cx, parent, node, next);
    } else {
        if old != parent {
            loads::offers_moved(cx, old, &[node], next);
        }
        loads::offers_moved(cx, parent, &[node], before);
    }
    crate::html::moved(cx, node, old, parent);
    crate::html::custom_elements::tree_changed(cx, &[node], &[old, parent]);
    Ok(())
}

/// <https://dom.spec.whatwg.org/#concept-node-insert>
pub fn insert(cx: &mut Cx, parent: NodeId, node: NodeId, before: Option<NodeId>, records: bool) {
    let is_fragment = is_fragment(cx.world.document.borrow().data(node));
    let nodes: Vec<NodeId> =
        if is_fragment { cx.world.document.borrow().children(node).collect() } else { vec![node] };
    if nodes.is_empty() {
        return;
    }
    // A source reordered within one picture never offers the intermediate
    // selection produced by the removal half of insertBefore.
    let reorder = !is_fragment
        && cx.world.document.borrow().parent(node) == Some(parent)
        && crate::html::html_name(cx, node) == "source"
        && crate::html::html_name(cx, parent) == "picture";
    let old_next = reorder.then(|| cx.world.document.borrow().next_sibling(node));
    if is_fragment {
        for child in &nodes {
            remove(cx, *child, false);
        }
        observer::queue_tree_record(cx, node, &[], &nodes, None, None);
    } else if reorder {
        remove_inner(cx, node, true, false);
    } else {
        adopt(cx, node, parent);
    }
    let previous = {
        let document = cx.world.document.borrow();
        before.map_or_else(|| document.last_child(parent), |before| document.previous_sibling(before))
    };
    if let Some(before) = before {
        super::range::inserting(&cx.world, parent, before, nodes.len() as u32);
    }
    for child in &nodes {
        if is_fragment {
            adopt(cx, *child, parent);
        }
        cx.world.document.borrow_mut().insert_before(parent, *child, before);
    }
    crate::html::forms::prune_past_names_for(cx, &nodes);
    if records {
        observer::queue_tree_record(cx, parent, &nodes, &[], previous, before);
    }
    crate::html::children_changed(cx, parent);
    super::shadow::children_moved(cx, parent, &nodes);
    for child in &nodes {
        super::shadow::slots_moved(cx, *child);
    }
    let connected = cx.world.document.borrow().is_connected(parent);
    if let Some(next) = old_next {
        loads::source_reordered(cx, parent, node, next);
    } else {
        loads::offers_moved(cx, parent, &nodes, None);
    }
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
        selectedcontent::inserted(cx, &inserted);
        for id in &inserted {
            crate::html::custom_elements::connected(cx, *id);
        }
        crate::html::custom_elements::tree_changed(cx, &nodes, &[parent]);
        crate::html::all_connected(cx, inserted);
    } else {
        selectedcontent::discard(cx);
        crate::html::custom_elements::tree_changed(cx, &nodes, &[parent]);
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
    // Template contents are separate trees. Adopt the existing fragment
    // itself, so references held by script stay valid across the move.
    let mut trees = vec![(node, old, new)];
    while let Some((root, old, new)) = trees.pop() {
        let all = cx.world.document.borrow().shadow_including_descendants(root);
        let is_other_realm = !cx.world.has_one_realm()
            && cx.world.info(old).home.get().is_some_and(|home| {
                // Nobody has seen what is in a document without a home.
                home != cx.world.info(new).home.get().unwrap_or(cx.vm.current_realm())
            });
        for id in all {
            if cx.world.document.borrow().element(id).is_some_and(|e| e.is_html("img")) {
                loads::leaving_document(cx, id);
            }
            if is_other_realm {
                attr::leave_home(cx, id);
            }
            {
                let mut tree = cx.world.document.borrow_mut();
                tree.set_owner(id, new);
                if let Some(extra) = tree.element(id).and_then(|e| e.extra.as_deref()) {
                    let content = extra.content;
                    for attr in extra.attribute_nodes.clone() {
                        tree.set_owner(attr, new);
                    }
                    if let Some(content) = content
                        && matches!(tree.data(content), Some(NodeData::Fragment))
                    {
                        let from = tree.owner(content);
                        let to = tree.template_owner(new);
                        if from != to {
                            trees.push((content, from, to));
                        }
                    }
                }
            }
            crate::html::policy::adopted_style(cx, id);
            crate::html::custom_elements::adopted(cx, id, old, new);
            match crate::html::html_name(cx, id).as_str() {
                "img" => loads::image_changed(cx, id),
                "audio" | "video" => crate::html::media::adopted(cx, id),
                "track" => crate::html::media::tracks::adopted(cx, id),
                _ => {}
            }
        }
    }
}

/// A parser is about to take a node from where it is. It does that itself, so
/// only what refers to places in there has to follow.
pub fn leaving(cx: &mut Cx, node: NodeId) {
    let (parent, was_connected) = {
        let document = cx.world.document.borrow();
        let Some(parent) = document.parent(node) else { return };
        (parent, document.is_connected(parent))
    };
    super::range::removing(&cx.world, node, parent);
    super::traversal::removing(cx, node);
    if was_connected {
        crate::html::removing(cx, node);
    }
}

/// <https://dom.spec.whatwg.org/#concept-node-remove>
pub fn remove(cx: &mut Cx, node: NodeId, records: bool) {
    remove_inner(cx, node, records, true);
}

fn remove_inner(cx: &mut Cx, node: NodeId, records: bool, notify_picture: bool) {
    let (parent, previous, next, was_connected) = {
        let document = cx.world.document.borrow();
        let Some(parent) = document.parent(node) else { return };
        let (previous, next) = (document.previous_sibling(node), document.next_sibling(node));
        (parent, previous, next, document.is_connected(parent))
    };
    super::range::removing(&cx.world, node, parent);
    super::traversal::removing(cx, node);
    crate::html::media::removing(cx, node);
    crate::html::media::tracks::removed(cx, node);
    let removed: Vec<NodeId> = if was_connected {
        cx.world.document.borrow().shadow_including_descendants(node)
    } else {
        Vec::new()
    };
    if was_connected {
        crate::html::removing(cx, node);
    }
    super::shadow::slots_moved(cx, node);
    cx.world.document.borrow_mut().detach(node);
    selectedcontent::removed(cx);
    crate::html::forms::detached(&mut cx.world.document.borrow_mut(), node, parent);
    crate::html::forms::prune_past_names_for(cx, &[node]);
    spook_dom::forms::radio::tree_changed(&mut cx.world.document.borrow_mut(), node, false);
    for id in &removed {
        crate::html::custom_elements::disconnected(cx, *id);
        crate::html::disconnected(cx, *id);
    }
    crate::html::custom_elements::tree_changed(cx, &[node], &[parent]);
    observer::add_transient(cx, node, parent);
    if records {
        observer::queue_tree_record(cx, parent, &[], &[node], previous, next);
    }
    crate::html::children_changed(cx, parent);
    super::shadow::children_moved(cx, parent, &[node]);
    if notify_picture {
        loads::offers_moved(cx, parent, &[node], next);
    }
}

/// <https://dom.spec.whatwg.org/#concept-node-replace>
pub fn replace(cx: &mut Cx, parent: NodeId, node: NodeId, child: NodeId) -> JsResult<()> {
    ensure_valid(cx, parent, node, Insertion::Replace(child))?;
    let (previous, mut next) = {
        let document = cx.world.document.borrow();
        (document.previous_sibling(child), document.next_sibling(child))
    };
    if next == Some(node) {
        next = cx.world.document.borrow().next_sibling(node);
    }
    // It leaves its old place first. The sources of a picture only change places.
    if cx.world.document.borrow().parent(node) == Some(parent)
        && crate::html::html_name(cx, parent) != "picture"
    {
        adopt(cx, node, parent);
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
    if is_fragment(document.data(node)) { document.children(node).collect() } else { vec![node] }
}

/// <https://dom.spec.whatwg.org/#concept-node-replace-all>
pub fn replace_all(cx: &mut Cx, parent: NodeId, node: Option<NodeId>) {
    let removed: Vec<NodeId> = cx.world.document.borrow().children(parent).collect();
    let added = node.map_or_else(Vec::new, |node| inserted_nodes(cx, node));
    if removed.len() > 1 {
        spook_dom::forms::select::clearing_children(&mut cx.world.document.borrow_mut(), parent);
    }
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
    document.create_in(owner, data)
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

fn is_for_finding(namespace: Option<&str>, local: &str) -> bool {
    namespace.is_some() || Document::is_for_finding(local)
}

/// Changes the attribute with the same namespace and local name, or adds one.
pub fn set_attribute(cx: &mut Cx, element: NodeId, attribute: Attribute) {
    let (namespace, local) = (attribute.namespace.as_deref(), attribute.local_name());
    let old = {
        let mut document = cx.world.document.borrow_mut();
        let Some(target) = document.element(element) else { return };
        let same = |a: &Attribute| a.namespace == attribute.namespace && a.local_name() == local;
        let known = target.attributes.iter().position(same);
        if known.is_some_and(|known| target.attributes[known].value == attribute.value) {
            // Only the observers care, so nothing has to be looked at again.
            Some(attribute.value.clone())
        } else {
            let target = match is_for_finding(namespace, local) {
                true => document.element_mut(element),
                false => document.content_mut(element),
            };
            let Some(target) = target else { return };
            match known {
                Some(known) => {
                    Some(std::mem::replace(&mut target.attributes[known].value, attribute.value.clone()))
                }
                None => {
                    target.attributes.push(attribute.clone());
                    None
                }
            }
        }
    };
    observer::queue_attribute_record(cx, element, local, namespace, old.as_deref());
    changed(cx, element, namespace, local, old.as_deref(), Some(&attribute.value));
}

pub fn remove_attr(cx: &mut Cx, element: NodeId, name: &str) {
    remove_attribute(cx, element, None, name);
}

pub fn remove_attribute(cx: &mut Cx, element: NodeId, namespace: Option<&str>, local: &str) {
    let Some(old) = attribute(cx, element, namespace, local) else { return };
    observer::queue_attribute_record(cx, element, local, namespace, Some(&old));
    let is_it = |a: &Attribute| a.namespace.as_deref() == namespace && a.local_name() == local;
    super::attr::release(cx, element, namespace, local);
    {
        let mut document = cx.world.document.borrow_mut();
        let target = match is_for_finding(namespace, local) {
            true => document.element_mut(element),
            false => document.content_mut(element),
        };
        if let Some(target) = target {
            target.attributes.retain(|a| !is_it(a));
        }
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
    if namespace.is_none() && matches!(local, "selected" | "disabled" | "multiple" | "size") {
        spook_dom::forms::select::attribute_changed(
            &mut cx.world.document.borrow_mut(),
            element,
            local,
            old,
            new,
        );
        selectedcontent::attribute_changed(cx, element, local, old, new);
    }
    if namespace.is_none() && matches!(local, "type" | "checked" | "form" | "name" | "id") {
        spook_dom::forms::radio::attribute_changed(
            &mut cx.world.document.borrow_mut(),
            element,
            local,
            old,
            new,
        );
    }
    if namespace.is_none() && matches!(local, "form" | "id") {
        crate::html::forms::prune_past_names(cx);
    }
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
    clone_without(cx, node, target, deep, |_, _| false)
}

/// The same, but elements without a custom element registry get this one.
pub fn import(cx: &mut Cx, node: NodeId, target: NodeId, deep: bool, registry: Registry) -> Option<NodeId> {
    clone_tree(cx, node, target, deep, |_, _| false, Some(registry))
}

/// The same, but leaves out some descendants with everything in them.
pub fn clone_without(
    cx: &mut Cx,
    node: NodeId,
    target: NodeId,
    deep: bool,
    is_excluded: fn(&Document, NodeId) -> bool,
) -> Option<NodeId> {
    clone_tree(cx, node, target, deep, is_excluded, None)
}

fn clone_tree(
    cx: &mut Cx,
    node: NodeId,
    target: NodeId,
    deep: bool,
    is_excluded: fn(&Document, NodeId) -> bool,
    registry: Option<Registry>,
) -> Option<NodeId> {
    // Queue upgrades for each host, its light tree, then its shadow tree.
    // All three share the same stack, even with deeply nested components.
    let children = |cx: &Cx, work: &mut Vec<_>, node, copy, deep, registry: Option<Registry>| {
        let tree = cx.world.document.borrow();
        let mark = work.len();
        let kept = |n: &NodeId| !is_excluded(&tree, *n);
        if deep {
            let registry = registry.filter(|_| tree.registry(node) != Registry::None { kept: true });
            let content = |n| tree.element(n).and_then(|e| e.extra.as_ref()?.content);
            // Creation supplies a fresh, correctly owned fragment even for
            // a shallow copy. Only deep copies populate it.
            if let (Some(from), Some(to)) = (content(node), content(copy)) {
                work.extend(tree.children(from).filter(kept).map(|c| (c, to, None)));
            }
            work.extend(tree.children(node).filter(kept).map(|c| (c, copy, registry)));
        }
        // Clonable roots always include their full subtree, even on a
        // shallow copy of the host.
        if let (Some(to), Some(from)) = (tree.shadow_root(copy), tree.shadow_root(node)) {
            work.extend(tree.children(from).filter(kept).map(|c| (c, to, None)));
        }
        work[mark..].reverse();
    };
    let copy = clone_one(cx, node, target, registry)?;
    let mut work = Vec::new();
    children(cx, &mut work, node, copy, deep, registry);
    while let Some((node, parent, registry)) = work.pop() {
        let copy = clone_one(cx, node, parent, registry)?;
        cx.world.document.borrow_mut().append(parent, copy);
        children(cx, &mut work, node, copy, true, registry);
    }
    selectedcontent::discard(cx);
    Some(copy)
}

fn clone_one(cx: &mut Cx, node: NodeId, target: NodeId, registry: Option<Registry>) -> Option<NodeId> {
    let mut data = cx.world.document.borrow().data(node)?.clone();
    let mut shadow = None;
    if let NodeData::Element(element) = &mut data
        && element.is_number_input()
        && let Some(extra) = element.extra.as_deref_mut()
    {
        spook_dom::forms::number::finish(extra);
    }
    if let NodeData::Element(element) = &mut data
        && element.is_email_input()
    {
        let multiple = element.attr("multiple").is_some();
        if let Some(extra) = element.extra.as_deref_mut() {
            spook_dom::forms::email::finish(extra, multiple);
        }
    }
    if let NodeData::Element(element) = &mut data
        && let Some(extra) = element.extra.as_deref_mut()
    {
        extra.content = None;
        shadow = extra.shadow_root.take();
        extra.attribute_nodes.clear();
        extra.form = None;
        extra.source_option = None;
        // A clone has no selected files, including the names used for layout.
        extra.files = Box::default();
        // Copy the form value, leaving the original's unfinished edits behind.
        extra.date = None;
        extra.selection = (0, 0);
        extra.selection_direction = Default::default();
        extra.composing = None;
        if element.name == "output" {
            extra.value = None;
        }
        extra.defined = false;
        extra.custom_states = None;
        extra.form_associated = false;
        extra.custom_invalid = false;
        // The copied value still has the original length constraints. Only
        // the feedback from interacting with the original field starts over.
        extra.user_validity = false;
        extra.animated = None;
        extra.parser_inserted = false;
        extra.explicitly_enabled = false;
        // A script that was allowed to say something says nothing about others:
        // <https://w3c.github.io/trusted-types/dist/spec/#enforcement-in-scripts>
        extra.trusted_text = None;
        extra.holds_document = false;
        extra.shows_picture = false;
    }
    if let NodeData::Attribute { owner, attribute } = &mut data
        && let Some(owner) = owner.take()
    {
        let namespace = attribute.namespace.clone();
        attribute.value = self::attribute(cx, owner, namespace.as_deref(), attribute.local_name())?;
    }
    let is_document = matches!(data, NodeData::Document(_));
    let copy = create_in(cx, target, data);
    registry::cloned(cx, node, copy, registry);
    if cx.world.document.borrow().owner(node) != cx.world.document.borrow().owner(copy) {
        crate::html::policy::adopted_style(cx, copy);
    }
    if is_document {
        let (from, to) = (cx.world.info(node), cx.world.info(copy));
        to.copy(&from);
    }
    if let Some(shadow) = shadow {
        let options = match cx.world.document.borrow().data(shadow) {
            Some(NodeData::ShadowRoot { options, .. }) if options.clonable => Some(*options),
            _ => None,
        };
        if let Some(options) = options {
            let new = create_in(cx, copy, NodeData::ShadowRoot { host: copy, options });
            cx.world.document.borrow_mut().element_mut(copy)?.extra_mut().shadow_root = Some(new);
            registry::cloned(cx, shadow, new, None);
        }
    }
    crate::html::custom_elements::created(cx, copy);
    Some(copy)
}
