//! Radio membership depends on the current tree and form, not just the name.
//! <https://html.spec.whatwg.org/multipage/input.html#radio-button-group>

use super::owner;
use crate::{Document, Element, NodeId};

pub fn is_radio(element: &Element) -> bool {
    element.is_html("input") && element.input_type() == "radio"
}

fn name(element: &Element) -> Option<&str> {
    if !is_radio(element) {
        return None;
    }
    element.attr("name").filter(|name| !name.is_empty())
}

/// Other members, in no particular order. The root of a detached tree
/// may itself be a radio button, outside the descendant index.
pub fn group(document: &Document, node: NodeId) -> Vec<NodeId> {
    let Some(key) = document.element(node).and_then(name) else { return Vec::new() };
    let form = owner(document, node);
    let root = document.root_of(node);
    let mut group = document.named_in_any_order(root, key);
    if document.element(root).is_some() {
        group.push(root);
    }
    group.retain(|&id| {
        id != node && document.element(id).and_then(name) == Some(key) && owner(document, id) == form
    });
    group
}

pub fn indeterminate(document: &Document, node: NodeId) -> bool {
    let checked = |id| document.element(id).is_some_and(Element::is_checked);
    !checked(node) && !group(document, node).into_iter().any(checked)
}

/// A direct assignment or activation dirties only that control. A peer
/// unchecked by the group can still follow its own checked attribute.
pub fn set_checked(document: &mut Document, node: NodeId, checked: bool) {
    let Some(element) = document.element_mut(node) else { return };
    let extra = element.extra_mut();
    extra.checked = Some(checked);
    extra.dirty_checked = true;
    if checked {
        enforce(document, node);
    }
}

pub fn enforce(document: &mut Document, node: NodeId) {
    if !document.element(node).is_some_and(|e| is_radio(e) && e.is_checked()) {
        return;
    }
    for other in group(document, node) {
        if document.element(other).is_some_and(Element::is_checked)
            && let Some(element) = document.element_mut(other)
        {
            element.extra_mut().checked = Some(false);
        }
    }
}

pub fn attribute_changed(
    document: &mut Document,
    node: NodeId,
    attribute: &str,
    old: Option<&str>,
    new: Option<&str>,
) {
    if old == new {
        return;
    }
    if attribute == "id" {
        if document.has_radios {
            for id in [old, new].into_iter().flatten() {
                for other in document.controls_referencing(id) {
                    if document.is_connected(other) {
                        enforce(document, other);
                    }
                }
            }
        }
        return;
    }
    let Some(element) = document.element(node).filter(|e| e.is_html("input")) else { return };
    if attribute == "checked" {
        if old.is_some() == new.is_some() || element.extra.as_ref().is_some_and(|e| e.dirty_checked) {
            return;
        }
        if let Some(extra) = document.element_mut(node).and_then(|e| e.extra.as_deref_mut()) {
            extra.checked = None;
        }
    } else if attribute == "type" && is_radio(element) {
        document.has_radios = true;
    }
    enforce(document, node);
}

/// Run after the tree change, so a move checks only the final group. When
/// a disconnected, ownerless subtree is assembled its radios keep their
/// defaults until they acquire a form or are connected.
pub fn tree_changed(document: &mut Document, subtree: NodeId, inserted: bool) {
    if !document.has_radios || document.element(subtree).is_none() {
        return;
    }
    let branch = document.first_child(subtree).is_some() || document.shadow_root(subtree).is_some();
    if branch && !document.may_affect_radios(subtree) {
        return;
    }
    let mut choices = Vec::new();
    let mut references = Vec::new();
    let visit = |id| {
        let Some(element) = document.element(id) else { return };
        if name(element).is_some() && element.is_checked() {
            let joining = if inserted {
                document.is_connected(id) || owner(document, id).is_some()
            } else {
                // A formerly external association can fall back to an
                // ancestor form even inside a now disconnected subtree.
                element.attr("form").is_some()
            };
            if joining {
                choices.push(id);
            }
        }
        if let Some(key) = element.attr("id") {
            references.extend(document.controls_referencing(key));
        }
    };
    if branch && document.has_shadow_roots() {
        document.shadow_including_descendants(subtree).into_iter().for_each(visit);
    } else {
        std::iter::once(subtree).chain(document.descendants(subtree)).for_each(visit);
    }
    // Last checked default wins. Recheck each candidate, since a later
    // choice in the same group can already have unchecked it.
    for id in choices.into_iter().rev() {
        enforce(document, id);
    }
    for id in references {
        if document.is_connected(id) {
            enforce(document, id);
        }
    }
}
