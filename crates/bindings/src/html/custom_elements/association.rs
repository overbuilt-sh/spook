//! Changes to the form owner and effective disabled state of custom fields.

use super::{Cx, Definition, FORM_ASSOCIATED, FORM_DISABLED, call, forms};
use spook_dom::{Document, NodeId};
use spook_js::{FastMap, FastSet};

#[derive(Default)]
struct Status {
    owner: Option<NodeId>,
    disabled: bool,
}

/// These handles do not keep the elements or their forms alive. Only fields
/// listening for a change have an entry. A change to an unrelated subtree
/// can affect a field only if it refers to a form by ID.
#[derive(Default)]
pub(super) struct Fields {
    known: FastMap<NodeId, Status>,
    named: FastSet<NodeId>,
}

impl Fields {
    pub(super) fn forget(&mut self, document: &Document) {
        self.known.retain(|node, _| document.contains(*node));
        self.named.retain(|node| document.contains(*node));
    }
}

pub(super) fn track(cx: &mut Cx, node: NodeId, definition: &Definition) {
    if definition.form_associated
        && (!definition.callbacks[FORM_ASSOCIATED].is_undefined()
            || !definition.callbacks[FORM_DISABLED].is_undefined())
    {
        cx.world.reactions.fields.borrow_mut().known.insert(node, Status::default());
        update(cx, node);
    }
}

fn update(cx: &mut Cx, node: NodeId) {
    let (before, owner, disabled) = {
        let document = cx.world.document.borrow();
        let mut fields = cx.world.reactions.fields.borrow_mut();
        let Some(previous) = fields.known.get_mut(&node) else { return };
        let owner = forms::owner(&document, node);
        let disabled = document.is_disabled(node);
        let before = std::mem::replace(previous, Status { owner, disabled });
        if document.element(node).is_some_and(|e| e.attr("form").is_some()) && document.is_connected(node) {
            fields.named.insert(node);
        } else {
            fields.named.remove(&node);
        }
        (before, owner, disabled)
    };
    if before.owner != owner
        && let Ok(value) = cx.wrap_opt(owner)
    {
        call(cx, node, FORM_ASSOCIATED, vec![value]);
    }
    if before.disabled != disabled {
        call(cx, node, FORM_DISABLED, vec![disabled.into()]);
    }
}

fn named_fields(cx: &mut Cx, root: NodeId) {
    let nodes = {
        let fields = cx.world.reactions.fields.borrow();
        if fields.named.is_empty() {
            return;
        }
        let document = cx.world.document.borrow();
        let root = document.root_of(root);
        let same_tree = fields.named.iter().copied().filter(|n| document.root_of(*n) == root);
        document.in_order(root, same_tree.collect())
    };
    for node in nodes {
        update(cx, node);
    }
}

/// The parser can add a form after a script has already upgraded the field
/// referring to it. Parser insertions do not go through DOM mutation methods.
pub fn parser_added(cx: &mut Cx, document: NodeId, nodes: &[NodeId]) {
    if cx.world.reactions.fields.borrow().named.is_empty() {
        return;
    }
    let has_id = {
        let tree = cx.world.document.borrow();
        nodes.iter().any(|node| tree.element(*node).is_some_and(|e| e.attr("id").is_some()))
    };
    if has_id {
        named_fields(cx, document);
    }
}

fn in_fieldset(cx: &mut Cx, fieldset: NodeId) {
    let nodes: Vec<_> = {
        let fields = cx.world.reactions.fields.borrow();
        let document = cx.world.document.borrow();
        document.descendants(fieldset).filter(|n| fields.known.contains_key(n)).collect()
    };
    for node in nodes {
        update(cx, node);
    }
}

pub(super) fn attribute_changed(cx: &mut Cx, node: NodeId, name: &str) {
    if cx.world.reactions.fields.borrow().known.is_empty() {
        return;
    }
    match name {
        "id" => named_fields(cx, node),
        "disabled" if cx.world.document.borrow().element(node).is_some_and(|e| e.is_html("fieldset")) => {
            in_fieldset(cx, node);
        }
        _ => update(cx, node),
    }
}

/// Run after connection, disconnection or move reactions have been queued.
/// A move has only one final owner; ordinary reparenting has a removal first.
pub fn tree_changed(cx: &mut Cx, roots: &[NodeId], parents: &[NodeId]) {
    if cx.world.reactions.fields.borrow().known.is_empty() {
        return;
    }
    let mut changed = Vec::new();
    let mut has_id = false;
    let mut legend = false;
    {
        let fields = cx.world.reactions.fields.borrow();
        let document = cx.world.document.borrow();
        for &root in roots {
            legend |= document.element(root).is_some_and(|e| e.is_html("legend"));
            for node in std::iter::once(root).chain(document.descendants(root)) {
                if fields.known.contains_key(&node) {
                    changed.push(node);
                }
                if !fields.named.is_empty() && !has_id {
                    has_id = document.element(node).is_some_and(|e| e.attr("id").is_some());
                }
            }
        }
    }
    for node in changed {
        update(cx, node);
    }
    for (index, &parent) in parents.iter().enumerate() {
        if parents[..index].contains(&parent) {
            continue;
        }
        if legend && cx.world.document.borrow().element(parent).is_some_and(|e| e.is_html("fieldset")) {
            in_fieldset(cx, parent);
        }
        if has_id {
            named_fields(cx, parent);
        }
    }
}
