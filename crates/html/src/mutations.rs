//! Mutations made between two stops of a document parser. The host can queue
//! the records once the parser gives back the document, before running script.

use spook_dom::{Document, NodeData, NodeId};

pub enum Mutation {
    Child {
        parent: NodeId,
        node: NodeId,
        added: bool,
        previous: Option<NodeId>,
        next: Option<NodeId>,
    },
    /// Only appends happen here. The old value is still a prefix, even
    /// after another append, so there is no need to copy the whole string.
    Text {
        node: NodeId,
        old_bytes: usize,
    },
    /// A later html or body tag added an attribute that was absent.
    Attribute {
        node: NodeId,
        name: String,
    },
}

#[derive(Default)]
pub struct Changes {
    pub records: Vec<Mutation>,
    /// Only insertions and removals that can affect a shadow slot.
    pub slots: Vec<(NodeId, NodeId)>,
}

#[derive(Default)]
pub(super) struct Mutations {
    changes: Changes,
    watching: bool,
    scripting: bool,
    /// Consecutive character tokens form one run, even when the tokenizer
    /// split them at a literal '<'.
    text: Option<NodeId>,
}

impl Mutations {
    pub fn start(&mut self, watching: bool) {
        self.watching = watching;
        self.scripting = true;
        self.text = None;
    }

    pub fn take(&mut self) -> Changes {
        self.scripting = false;
        self.watching = false;
        std::mem::take(&mut self.changes)
    }

    /// Whether the host wants to hear what happens.
    pub fn is_told(&self) -> bool {
        self.scripting
    }

    pub fn flush_text(&mut self) {
        self.text = None;
    }

    fn removed(document: &Document, node: NodeId) -> Option<Mutation> {
        Some(Mutation::Child {
            parent: document.parent(node)?,
            node,
            added: false,
            previous: document.previous_sibling(node),
            next: document.next_sibling(node),
        })
    }

    pub fn detach(&mut self, document: &mut Document, node: NodeId) {
        if self.watching {
            self.changes.records.extend(Self::removed(document, node));
        }
        if self.scripting
            && document.has_shadow_roots()
            && let Some(parent) = document.parent(node)
        {
            self.slot_change(document, parent, node);
        }
        document.detach(node);
    }

    fn slot_change(&mut self, document: &Document, parent: NodeId, node: NodeId) {
        let is_slot = |n| document.element(n).is_some_and(|e| e.is_html("slot"));
        if document.shadow_root(parent).is_some() || is_slot(parent) || is_slot(node) {
            self.changes.slots.push((parent, node));
        }
    }

    /// Whether a node may go into another. Scripts can have changed what is
    /// around both, so that one would be in itself or a document would get two
    /// roots: <https://dom.spec.whatwg.org/#concept-node-ensure-pre-insertion-validity>
    fn fits(document: &Document, parent: NodeId, node: NodeId) -> bool {
        if let Some(NodeData::Document(_)) = document.data(parent) {
            let (is_root, is_doctype) = match document.data(node) {
                Some(NodeData::Element(_)) => (true, false),
                Some(NodeData::Doctype { .. }) => (false, true),
                _ => return true,
            };
            return !document.children(parent).filter(|child| *child != node).any(|child| {
                match document.data(child) {
                    Some(NodeData::Element(_)) => is_root || is_doctype,
                    Some(NodeData::Doctype { .. }) => is_doctype,
                    _ => false,
                }
            });
        }
        let extra = document.element(node).and_then(|element| element.extra.as_deref());
        let has_tree = extra.is_some_and(|extra| extra.shadow_root.or(extra.content).is_some());
        let is_empty = document.first_child(node).is_none() && !has_tree;
        is_empty || !document.is_host_including_ancestor(node, parent)
    }

    /// Scripts can have moved one of two nodes to another document.
    fn adopt(document: &mut Document, node: NodeId, owner: NodeId) {
        let mut trees = vec![(node, owner)];
        while let Some((root, owner)) = trees.pop() {
            if document.owner(root) == owner {
                continue;
            }
            for id in document.shadow_including_descendants(root) {
                document.set_owner(id, owner);
                let Some(extra) = document.element(id).and_then(|e| e.extra.as_deref()) else { continue };
                let (content, attributes) = (extra.content, extra.attribute_nodes.clone());
                for attribute in attributes {
                    document.set_owner(attribute, owner);
                }
                if let Some(content) = content
                    && matches!(document.data(content), Some(NodeData::Fragment))
                {
                    trees.push((content, document.template_owner(owner)));
                }
            }
        }
    }

    /// Takes a node from where it is, and puts it somewhere else if it fits.
    pub fn insert(&mut self, document: &mut Document, parent: NodeId, node: NodeId, next: Option<NodeId>) {
        if !Self::fits(document, parent, node) {
            return self.detach(document, node);
        }
        let slots = self.scripting && document.has_shadow_roots();
        let old = if slots { document.parent(node) } else { None };
        let removed = if self.watching { Self::removed(document, node) } else { None };
        if !document.insert_before(parent, node, next) {
            return;
        }
        Self::adopt(document, node, document.owner(parent));
        if slots {
            if let Some(old) = old {
                self.slot_change(document, old, node);
            }
            self.slot_change(document, parent, node);
        }
        if self.watching {
            let records = &mut self.changes.records;
            records.extend(removed);
            let previous = document.previous_sibling(node);
            records.push(Mutation::Child { parent, node, added: true, previous, next });
            if matches!(document.data(node), Some(NodeData::Text(_))) {
                self.text = Some(node);
            }
        }
    }

    pub fn append_text(&mut self, node: NodeId, old_bytes: usize) {
        if self.watching && self.text.replace(node) != Some(node) {
            self.changes.records.push(Mutation::Text { node, old_bytes });
        }
    }

    pub fn attribute(&mut self, node: NodeId, name: &str) {
        if self.watching {
            self.changes.records.push(Mutation::Attribute { node, name: name.to_owned() });
        }
    }
}
