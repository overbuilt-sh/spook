//! The tree that shows, in which shadow trees take the place of what is in
//! their hosts, and that is in their slots:
//! <https://drafts.csswg.org/css-scoping/#flattening>

use crate::{Children, Document, NodeData, NodeId};
use std::collections::HashMap;
use std::sync::{Arc, PoisonError};

/// Which nodes are in which slots.
#[derive(Debug, Default)]
pub(crate) struct Slots {
    nodes: HashMap<NodeId, Vec<NodeId>>,
    slot_of: HashMap<NodeId, NodeId>,
}

impl Document {
    /// Whether there are any shadow trees.
    pub fn has_shadow_trees(&self) -> bool {
        !self.shadow_roots.is_empty()
    }

    /// The element that a shadow root belongs to.
    pub fn host(&self, root: NodeId) -> Option<NodeId> {
        match self.data(root) {
            Some(NodeData::ShadowRoot { host, .. }) => Some(*host),
            _ => None,
        }
    }

    /// Puts nodes in a slot of a shadow tree that leaves this to scripts, and
    /// takes them out of any other.
    pub fn assign(&mut self, slot: NodeId, nodes: Vec<NodeId>) {
        self.version += 1;
        self.manual_slots.retain(|(known, _)| *known != slot);
        self.manual_slots.iter_mut().for_each(|(_, known)| known.retain(|n| !nodes.contains(n)));
        self.manual_slots.push((slot, nodes));
        self.note_slots(slot);
    }

    /// The slot that a script gave a node to, even if they do not belong
    /// together at the moment.
    fn given_slot(&self, node: NodeId) -> Option<NodeId> {
        self.manual_slots.iter().find(|(_, nodes)| nodes.contains(&node)).map(|(slot, _)| *slot)
    }

    /// The slot that had a node which is not in a host anymore, if scripts
    /// decide what is in the slots of that host.
    pub fn slot_left_by(&self, node: NodeId, host: NodeId) -> Option<NodeId> {
        if self.manual_slots.is_empty() || self.parent(node) == Some(host) {
            return None;
        }
        let slot = self.given_slot(node)?;
        let root = self.root_of(slot);
        let is_own = matches!(self.data(root), Some(NodeData::ShadowRoot { host: of, options })
            if *of == host && options.manual_slots);
        (is_own && self.element(slot)?.is_html("slot")).then_some(slot)
    }

    /// The slots in a node, or the one that it is, which show what scripts gave
    /// them.
    pub fn given_slots_in(&self, node: NodeId) -> Vec<NodeId> {
        if self.manual_slots.is_empty() {
            return Vec::new();
        }
        let is_manual = matches!(self.data(self.root_of(node)),
            Some(NodeData::ShadowRoot { options, .. }) if options.manual_slots);
        if !is_manual {
            return Vec::new();
        }
        let slots = self.manual_slots.iter().map(|(slot, _)| *slot);
        slots
            .filter(|slot| self.is_inclusive_descendant(*slot, node) && !self.slotted(*slot).is_empty())
            .collect()
    }

    /// Looks at all slots once after each change.
    fn slots(&self) -> Arc<Slots> {
        let mut known = self.slots_cache.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, slots)) = known.as_ref().filter(|(version, _)| *version == self.version) {
            return slots.clone();
        }
        let slots = Arc::new(self.find_slots());
        *known = Some((self.version, slots.clone()));
        slots
    }

    fn find_slots(&self) -> Slots {
        let mut found = Slots::default();
        let mut given: HashMap<NodeId, Vec<(NodeId, &[NodeId])>> = HashMap::new();
        for (slot, nodes) in &self.manual_slots {
            given.entry(self.root_of(*slot)).or_default().push((*slot, nodes.as_slice()));
        }
        for root in &self.shadow_roots {
            let Some(NodeData::ShadowRoot { host, options }) = self.data(*root) else { continue };
            let is_slot = |n: &NodeId| self.element(*n).is_some_and(|e| e.is_html("slot"));
            let is_slottable = |n: &NodeId| {
                matches!(self.data(*n), Some(NodeData::Element(_) | NodeData::Text(_) | NodeData::CData(_)))
            };
            if self.first_child(*host).is_none() {
                continue;
            }
            let mut add = |slot: NodeId, node: NodeId| {
                found.nodes.entry(slot).or_default().push(node);
                found.slot_of.insert(node, slot);
            };
            if options.manual_slots {
                let slots = given.get(root).into_iter().flatten();
                for (slot, nodes) in slots.filter(|(slot, _)| is_slot(slot)) {
                    let own = nodes.iter().filter(|n| self.parent(**n) == Some(*host) && is_slottable(n));
                    own.for_each(|node| add(*slot, *node));
                }
                continue;
            }
            let mut named: HashMap<&str, NodeId> = HashMap::new();
            for slot in self.descendants(*root).filter(is_slot) {
                let name = self.element(slot).and_then(|e| e.attr("name")).unwrap_or("");
                named.entry(name).or_insert(slot);
            }
            for node in self.children(*host).filter(is_slottable) {
                let name = self.element(node).and_then(|e| e.attr("slot")).unwrap_or("");
                if let Some(slot) = named.get(name) {
                    add(*slot, node);
                }
            }
        }
        found
    }

    /// <https://dom.spec.whatwg.org/#find-a-slot>
    pub fn slot_of(&self, node: NodeId) -> Option<NodeId> {
        if !self.has_shadow_trees() {
            return None;
        }
        self.shadow_root(self.parent(node)?)?;
        self.slots().slot_of.get(&node).copied()
    }

    /// <https://dom.spec.whatwg.org/#find-slotables>
    pub fn slotted(&self, slot: NodeId) -> Vec<NodeId> {
        if !self.has_shadow_trees() {
            return Vec::new();
        }
        self.slots().nodes.get(&slot).cloned().unwrap_or_default()
    }

    /// Whether anything is in a slot, seen through slots that are in it
    /// themselves. What those have for when they are empty counts, too, but not
    /// what the slot itself has:
    /// <https://drafts.csswg.org/css-shadow/#selectordef-has-slotted>
    pub fn has_slotted(&self, slot: NodeId) -> bool {
        let mut open = self.slotted(slot);
        while let Some(node) = open.pop() {
            let is_slot = self.element(node).is_some_and(|e| e.is_html("slot"));
            if !is_slot || self.host(self.root_of(node)).is_none() {
                return true;
            }
            let inside = self.slotted(node);
            if !inside.is_empty() {
                open.extend(inside);
                continue;
            }
            open.extend(self.children(node).filter(|n| {
                matches!(self.data(*n), Some(NodeData::Element(_) | NodeData::Text(_) | NodeData::CData(_)))
            }));
        }
        false
    }

    /// What shows directly in a node.
    pub fn flat_children(&self, id: NodeId) -> FlatChildren<'_> {
        if self.has_shadow_trees()
            && let Some(element) = self.element(id)
        {
            if let Some(root) = element.extra.as_ref().and_then(|e| e.shadow_root) {
                return FlatChildren::InTree(self.children(root));
            }
            if element.is_html("slot") {
                let nodes = self.slotted(id);
                if !nodes.is_empty() {
                    return FlatChildren::Slotted(nodes.into_iter());
                }
            }
        }
        FlatChildren::InTree(self.children(id))
    }

    /// What a node shows in. There is nothing around one that does not show
    /// because its parent has a shadow tree without a slot for it.
    pub fn flat_parent(&self, id: NodeId) -> Option<NodeId> {
        let parent = self.parent(id)?;
        if !self.has_shadow_trees() {
            return Some(parent);
        }
        if let Some(host) = self.host(parent) {
            return Some(host);
        }
        if self.shadow_root(parent).is_some() {
            return self.slot_of(id);
        }
        // What is in a slot itself only shows if nothing else does.
        let is_slot = self.element(parent).is_some_and(|e| e.is_html("slot"));
        (!is_slot || self.slotted(parent).is_empty()).then_some(parent)
    }

    /// A node and what it shows in, the innermost first.
    pub fn flat_ancestors(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        std::iter::successors(Some(id), |id| self.flat_parent(*id))
    }
}

pub enum FlatChildren<'a> {
    InTree(Children<'a>),
    Slotted(std::vec::IntoIter<NodeId>),
}

impl Iterator for FlatChildren<'_> {
    type Item = NodeId;

    fn next(&mut self) -> Option<NodeId> {
        match self {
            Self::InTree(children) => children.next(),
            Self::Slotted(nodes) => nodes.next(),
        }
    }
}
