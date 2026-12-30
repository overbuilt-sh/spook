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
pub(super) struct Mutations {
    records: Option<Vec<Mutation>>,
    /// Consecutive character tokens form one run, even when the tokenizer
    /// split them at a literal '<'.
    text: Option<NodeId>,
}

impl Mutations {
    pub fn start(&mut self) {
        self.records = Some(Vec::new());
        self.text = None;
    }

    pub fn take(&mut self) -> Vec<Mutation> {
        self.records.take().unwrap_or_default()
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
        if let Some(records) = &mut self.records {
            records.extend(Self::removed(document, node));
        }
        document.detach(node);
    }

    pub fn insert(&mut self, document: &mut Document, parent: NodeId, node: NodeId, next: Option<NodeId>) {
        let Some(records) = &mut self.records else {
            document.insert_before(parent, node, next);
            return;
        };
        let removed = Self::removed(document, node);
        if document.insert_before(parent, node, next) {
            records.extend(removed);
            let previous = document.previous_sibling(node);
            records.push(Mutation::Child { parent, node, added: true, previous, next });
            if matches!(document.data(node), Some(NodeData::Text(_))) {
                self.text = Some(node);
            }
        }
    }

    pub fn append_text(&mut self, node: NodeId, old_bytes: usize) {
        if let Some(records) = &mut self.records
            && self.text.replace(node) != Some(node)
        {
            records.push(Mutation::Text { node, old_bytes });
        }
    }

    pub fn attribute(&mut self, node: NodeId, name: &str) {
        if let Some(records) = &mut self.records {
            records.push(Mutation::Attribute { node, name: name.to_owned() });
        }
    }
}
