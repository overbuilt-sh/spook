use crate::{Attribute, Element, NodeData, NodeId};

#[derive(Debug)]
struct Node {
    data: NodeData,
    parent: Option<NodeId>,
    first_child: Option<NodeId>,
    last_child: Option<NodeId>,
    previous: Option<NodeId>,
    next: Option<NodeId>,
}

#[derive(Debug)]
struct Slot {
    generation: u32,
    node: Option<Node>,
}

#[derive(Debug)]
pub struct Document {
    slots: Vec<Slot>,
    free: Vec<u32>,
    root: NodeId,
}

impl Default for Document {
    fn default() -> Self {
        Self::new()
    }
}

impl Document {
    pub fn new() -> Self {
        let mut document =
            Self { slots: Vec::new(), free: Vec::new(), root: NodeId { index: 0, generation: 0 } };
        document.root = document.create(NodeData::Document);
        document
    }

    pub fn root(&self) -> NodeId {
        self.root
    }

    /// Number of live nodes, including the document node.
    pub fn len(&self) -> usize {
        self.slots.len() - self.free.len()
    }

    pub fn is_empty(&self) -> bool {
        self.first_child(self.root).is_none()
    }

    pub fn create(&mut self, data: NodeData) -> NodeId {
        let node =
            Node { data, parent: None, first_child: None, last_child: None, previous: None, next: None };
        if let Some(index) = self.free.pop() {
            let slot = &mut self.slots[index as usize];
            slot.node = Some(node);
            return NodeId { index, generation: slot.generation };
        }
        let index = u32::try_from(self.slots.len()).expect("more than u32::MAX nodes");
        self.slots.push(Slot { generation: 0, node: Some(node) });
        NodeId { index, generation: 0 }
    }

    pub fn create_element(&mut self, name: &str, attributes: Vec<Attribute>) -> NodeId {
        self.create(NodeData::Element(Element { name: name.to_owned(), attributes }))
    }

    pub fn create_text(&mut self, text: &str) -> NodeId {
        self.create(NodeData::Text(text.to_owned()))
    }

    fn node(&self, id: NodeId) -> Option<&Node> {
        let slot = self.slots.get(id.index as usize)?;
        (slot.generation == id.generation).then_some(slot.node.as_ref())?
    }

    fn node_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        let slot = self.slots.get_mut(id.index as usize)?;
        (slot.generation == id.generation).then_some(slot.node.as_mut())?
    }

    pub fn contains(&self, id: NodeId) -> bool {
        self.node(id).is_some()
    }

    pub fn data(&self, id: NodeId) -> Option<&NodeData> {
        self.node(id).map(|n| &n.data)
    }

    pub fn data_mut(&mut self, id: NodeId) -> Option<&mut NodeData> {
        self.node_mut(id).map(|n| &mut n.data)
    }

    pub fn element(&self, id: NodeId) -> Option<&Element> {
        match self.data(id)? {
            NodeData::Element(element) => Some(element),
            _ => None,
        }
    }

    pub fn text(&self, id: NodeId) -> Option<&str> {
        match self.data(id)? {
            NodeData::Text(text) => Some(text),
            _ => None,
        }
    }

    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.node(id)?.parent
    }

    pub fn first_child(&self, id: NodeId) -> Option<NodeId> {
        self.node(id)?.first_child
    }

    pub fn last_child(&self, id: NodeId) -> Option<NodeId> {
        self.node(id)?.last_child
    }

    pub fn next_sibling(&self, id: NodeId) -> Option<NodeId> {
        self.node(id)?.next
    }

    pub fn previous_sibling(&self, id: NodeId) -> Option<NodeId> {
        self.node(id)?.previous
    }

    pub fn parent_element(&self, id: NodeId) -> Option<NodeId> {
        self.parent(id).filter(|p| self.element(*p).is_some())
    }

    pub fn previous_element(&self, id: NodeId) -> Option<NodeId> {
        std::iter::successors(self.previous_sibling(id), |n| self.previous_sibling(*n))
            .find(|n| self.element(*n).is_some())
    }

    pub fn next_element(&self, id: NodeId) -> Option<NodeId> {
        std::iter::successors(self.next_sibling(id), |n| self.next_sibling(*n))
            .find(|n| self.element(*n).is_some())
    }

    pub fn children(&self, id: NodeId) -> Children<'_> {
        Children { document: self, next: self.first_child(id) }
    }

    /// `id`'s parent, then its parent, up to the document node.
    pub fn ancestors(&self, id: NodeId) -> Ancestors<'_> {
        Ancestors { document: self, next: self.parent(id) }
    }

    /// Everything below `id` in tree order, excluding `id`.
    pub fn descendants(&self, id: NodeId) -> Descendants<'_> {
        Descendants { document: self, scope: id, next: self.first_child(id) }
    }

    pub fn text_content(&self, id: NodeId) -> String {
        self.descendants(id).filter_map(|n| self.text(n)).collect()
    }

    /// Moves `child` to the end of `parent`. Returns false, changing nothing,
    /// if either handle is stale or the move would create a cycle.
    pub fn append(&mut self, parent: NodeId, child: NodeId) -> bool {
        self.insert_before(parent, child, None)
    }

    /// Moves `child` under `parent`, before `reference` (or last, if `None`).
    pub fn insert_before(&mut self, parent: NodeId, child: NodeId, reference: Option<NodeId>) -> bool {
        let valid = self.contains(parent)
            && self.contains(child)
            && parent != child
            && reference != Some(child)
            && reference.is_none_or(|r| self.parent(r) == Some(parent))
            // Only a node with children can be its new parent's ancestor.
            && (self.first_child(child).is_none() || self.ancestors(parent).all(|a| a != child));
        if !valid {
            return false;
        }
        self.detach(child);
        let previous = match reference {
            Some(r) => self.previous_sibling(r),
            None => self.last_child(parent),
        };
        if let Some(node) = self.node_mut(child) {
            node.parent = Some(parent);
            node.previous = previous;
            node.next = reference;
        }
        match previous.and_then(|p| self.node_mut(p)) {
            Some(node) => node.next = Some(child),
            None => {
                if let Some(node) = self.node_mut(parent) {
                    node.first_child = Some(child);
                }
            }
        }
        match reference.and_then(|r| self.node_mut(r)) {
            Some(node) => node.previous = Some(child),
            None => {
                if let Some(node) = self.node_mut(parent) {
                    node.last_child = Some(child);
                }
            }
        }
        true
    }

    /// Unlinks `id` from its parent, keeping it and its subtree alive.
    pub fn detach(&mut self, id: NodeId) {
        let Some(node) = self.node_mut(id) else { return };
        let (parent, previous, next) = (node.parent.take(), node.previous.take(), node.next.take());
        let Some(parent) = parent else { return };
        match previous.and_then(|p| self.node_mut(p)) {
            Some(node) => node.next = next,
            None => {
                if let Some(node) = self.node_mut(parent) {
                    node.first_child = next;
                }
            }
        }
        match next.and_then(|n| self.node_mut(n)) {
            Some(node) => node.previous = previous,
            None => {
                if let Some(node) = self.node_mut(parent) {
                    node.last_child = previous;
                }
            }
        }
    }

    /// Destroys `id` and its subtree. Every handle into it becomes stale.
    /// The document node cannot be removed.
    pub fn remove(&mut self, id: NodeId) {
        if id == self.root || !self.contains(id) {
            return;
        }
        self.detach(id);
        let doomed: Vec<NodeId> = std::iter::once(id).chain(self.descendants(id)).collect();
        for id in doomed {
            let slot = &mut self.slots[id.index as usize];
            slot.node = None;
            slot.generation = slot.generation.wrapping_add(1);
            self.free.push(id.index);
        }
    }
}

pub struct Children<'a> {
    document: &'a Document,
    next: Option<NodeId>,
}

impl Iterator for Children<'_> {
    type Item = NodeId;
    fn next(&mut self) -> Option<NodeId> {
        let id = self.next?;
        self.next = self.document.next_sibling(id);
        Some(id)
    }
}

pub struct Ancestors<'a> {
    document: &'a Document,
    next: Option<NodeId>,
}

impl Iterator for Ancestors<'_> {
    type Item = NodeId;
    fn next(&mut self) -> Option<NodeId> {
        let id = self.next?;
        self.next = self.document.parent(id);
        Some(id)
    }
}

pub struct Descendants<'a> {
    document: &'a Document,
    scope: NodeId,
    next: Option<NodeId>,
}

impl Iterator for Descendants<'_> {
    type Item = NodeId;
    fn next(&mut self) -> Option<NodeId> {
        let id = self.next?;
        self.next = self.document.first_child(id).or_else(|| {
            let mut current = id;
            loop {
                if current == self.scope {
                    return None;
                }
                if let Some(next) = self.document.next_sibling(current) {
                    return Some(next);
                }
                current = self.document.parent(current)?;
            }
        });
        Some(id)
    }
}
