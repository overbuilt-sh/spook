//! Finding elements by their `id` or `name`, which scripts do all the time,
//! without going through the whole tree.

use crate::{Document, Element, NodeId};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::PoisonError;

/// How many elements may change before anything looks at them.
const MANY: usize = 1024;
/// How many elements are put in order by comparing them.
const FEW: usize = 8;

/// Elements by what they are or were called. Those that are found have to be
/// checked, as this only learns of new names, and only once someone asks.
#[derive(Clone, Debug, Default)]
pub struct Names {
    known: HashMap<Box<str>, BTreeSet<NodeId>>,
    /// New elements, and those whose attributes may have changed.
    changed: Vec<NodeId>,
}

fn has_name(element: &Element, name: &str) -> bool {
    element.attr("id") == Some(name) || element.attr("name") == Some(name)
}

impl Document {
    /// Has to come before the change itself.
    pub(crate) fn note_names(&mut self, id: NodeId) {
        if self.names.get_mut().unwrap_or_else(PoisonError::into_inner).changed.len() >= MANY {
            self.with_names(|_| ());
        }
        let changed = &mut self.names.get_mut().unwrap_or_else(PoisonError::into_inner).changed;
        if changed.last() != Some(&id) {
            changed.push(id);
        }
    }

    fn with_names<T>(&self, look: impl FnOnce(&mut Names) -> T) -> T {
        let mut names = self.names.lock().unwrap_or_else(PoisonError::into_inner);
        for id in std::mem::take(&mut names.changed) {
            let Some(element) = self.element(id) else { continue };
            for name in ["id", "name"].iter().filter_map(|attribute| element.attr(attribute)) {
                match names.known.get_mut(name) {
                    Some(elements) => _ = elements.insert(id),
                    None => _ = names.known.insert(name.into(), BTreeSet::from([id])),
                }
            }
        }
        if names.known.len() > 2 * self.len() + MANY {
            names.known.retain(|name, elements| {
                elements.retain(|id| self.element(*id).is_some_and(|element| has_name(element, name)));
                !elements.is_empty()
            });
        }
        look(&mut names)
    }

    /// The elements below a node with this `id` or `name`, in tree order.
    pub fn elements_named(&self, scope: NodeId, name: &str) -> Vec<NodeId> {
        let found: Vec<NodeId> = self.with_names(|names| {
            let Some(elements) = names.known.get_mut(name) else { return Vec::new() };
            elements.retain(|id| self.element(*id).is_some_and(|element| has_name(element, name)));
            elements.iter().copied().filter(|id| self.ancestors(*id).any(|outer| outer == scope)).collect()
        });
        self.in_order(scope, found)
    }

    /// Nodes below `scope` in tree order, each once.
    pub fn in_order(&self, scope: NodeId, mut nodes: Vec<NodeId>) -> Vec<NodeId> {
        if nodes.len() > FEW {
            // To compare two of them can take as long as going through all.
            let wanted: HashSet<NodeId> = nodes.into_iter().collect();
            return self.descendants(scope).filter(|id| wanted.contains(id)).collect();
        }
        nodes.sort_by(|a, b| self.compare(*a, *b));
        nodes.dedup();
        nodes
    }

    /// What addresses in a document are relative to, as far as its markup says:
    /// the `href` of the first `<base>` that has one.
    pub fn base(&self, document: NodeId) -> Option<&str> {
        let is_inside = |id: &NodeId| self.ancestors(*id).any(|outer| outer == document);
        let href = |id: NodeId| self.element(id).and_then(|element| element.attr("href"));
        let bases = self.bases.iter().copied().filter(|id| href(*id).is_some() && is_inside(id));
        bases.min_by(|a, b| self.compare(*a, *b)).and_then(href)
    }

    /// The first element below a node with this id.
    pub fn element_by_id(&self, scope: NodeId, id: &str) -> Option<NodeId> {
        let named = self.elements_named(scope, id);
        named
            .into_iter()
            .find(|node| self.element(*node).is_some_and(|element| element.attr("id") == Some(id)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Attribute;

    #[test]
    fn the_first_base_counts() {
        let mut document = Document::new();
        let root = document.root();
        let with = |href: &str| vec![Attribute::new("href", href)];
        let (second, first) = (with("second"), with("first"));
        let (second, empty) =
            (document.create_element("base", second), document.create_element("base", vec![]));
        let first = document.create_element("base", first);
        assert_eq!(document.base(root), None);
        for base in [empty, first, second] {
            document.append(root, base);
        }
        assert_eq!(document.base(root), Some("first"));
        document.detach(first);
        assert_eq!(document.base(root), Some("second"));
    }

    #[test]
    fn names_are_those_of_now() {
        let mut document = Document::new();
        let root = document.root();
        let named = |document: &mut Document, attribute: &str, value: &str| {
            document.create_element("p", vec![Attribute::new(attribute, value)])
        };
        let outer = named(&mut document, "id", "outer");
        let (first, second) = (named(&mut document, "id", "a"), named(&mut document, "name", "a"));
        document.append(root, outer);
        assert_eq!(document.element_by_id(root, "a"), None);
        document.append(outer, second);
        document.append(root, first);
        assert_eq!(document.elements_named(root, "a"), [second, first]);
        assert_eq!(document.elements_named(outer, "a"), [second]);
        assert_eq!(document.element_by_id(root, "a"), Some(first));
        assert_eq!(document.element_by_id(outer, "outer"), None);
        // A change counts although it was not looked at before.
        document.element_mut(first).unwrap().attributes[0].value = "b".into();
        assert_eq!(document.element_by_id(root, "a"), None);
        assert_eq!(document.element_by_id(root, "b"), Some(first));
        document.element_mut(first).unwrap().attributes[0].value = "a".into();
        for _ in 0..3 * MANY {
            named(&mut document, "id", "other");
        }
        assert_eq!(document.element_by_id(root, "a"), Some(first));
        assert_eq!(document.copy().element_by_id(root, "a"), Some(first));
        document.detach(second);
        assert_eq!(document.elements_named(root, "a"), [first]);
        // Many with one name are in order too, without those elsewhere.
        let mut same: Vec<NodeId> = (0..3 * FEW).map(|_| named(&mut document, "id", "same")).collect();
        same.iter().rev().for_each(|id| _ = document.append(outer, *id));
        same.reverse();
        assert_eq!(document.elements_named(root, "same"), same);
        assert_eq!(document.elements_named(first, "same"), []);
        let twice = vec![same[1], same[0], same[1]];
        assert_eq!(document.in_order(root, twice), same[..2]);
    }
}
