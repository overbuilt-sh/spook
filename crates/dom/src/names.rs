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
    /// Two ways a field outside a form can still refer to it. The caller
    /// checks ownership against the current tree (including duplicate IDs).
    by_form_id: HashMap<Box<str>, BTreeSet<NodeId>>,
    by_parser: HashMap<NodeId, BTreeSet<NodeId>>,
    references: usize,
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
            if let Some(name) = element.attr("form") {
                let fields = match names.by_form_id.get_mut(name) {
                    Some(fields) => fields,
                    None => names.by_form_id.entry(name.into()).or_default(),
                };
                let inserted = fields.insert(id);
                names.references += usize::from(inserted);
            }
            if let Some(form) = element.extra.as_ref().and_then(|extra| extra.form) {
                let inserted = names.by_parser.entry(form).or_default().insert(id);
                names.references += usize::from(inserted);
            }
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
        // Repeatedly changing `form` must not keep an unbounded history of
        // references. As with names, stale handles never keep nodes alive.
        if names.references > 2 * self.len() + MANY {
            let mut count = 0;
            names.by_form_id.retain(|name, fields| {
                fields.retain(|id| self.element(*id).and_then(|e| e.attr("form")) == Some(name.as_ref()));
                count += fields.len();
                !fields.is_empty()
            });
            names.by_parser.retain(|form, fields| {
                fields.retain(|id| self.element(*id).and_then(|e| e.extra.as_ref()?.form) == Some(*form));
                count += fields.len();
                !fields.is_empty()
            });
            names.references = count;
        }
        look(&mut names)
    }

    /// An ID can stop referring to a form, including when another element
    /// with the same ID appears before it in tree order.
    pub(crate) fn controls_referencing(&self, name: &str) -> Vec<NodeId> {
        self.with_names(|names| {
            let Some(fields) = names.by_form_id.get_mut(name) else { return Vec::new() };
            fields.retain(|id| self.element(*id).and_then(|e| e.attr("form")) == Some(name));
            fields.iter().copied().collect()
        })
    }

    /// Possible references from outside the form, in no particular order.
    pub fn external_form_controls(&self, form: NodeId) -> Vec<NodeId> {
        let name = self.element(form).and_then(|e| e.attr("id"));
        self.with_names(|names| {
            let by_id = name.and_then(|name| names.by_form_id.get(name));
            let candidates = by_id.into_iter().chain(names.by_parser.get(&form)).flatten().copied();
            candidates.filter(|id| self.contains(*id) && !self.ancestors(*id).any(|n| n == form)).collect()
        })
    }

    /// The elements below a node with this `id` or `name`, in tree order.
    pub fn elements_named(&self, scope: NodeId, name: &str) -> Vec<NodeId> {
        self.in_order(scope, self.named_in_any_order(scope, name))
    }

    /// For group membership checks, avoid walking a large tree just to
    /// sort the few elements of the group.
    pub fn named_in_any_order(&self, scope: NodeId, name: &str) -> Vec<NodeId> {
        self.with_names(|names| {
            let Some(elements) = names.known.get_mut(name) else { return Vec::new() };
            elements.retain(|id| self.element(*id).is_some_and(|element| has_name(element, name)));
            elements.iter().copied().filter(|id| self.ancestors(*id).any(|outer| outer == scope)).collect()
        })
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
    fn external_form_references_are_bounded_and_do_not_reuse_destroyed_nodes() {
        let mut doc = Document::new();
        let root = doc.root();
        let form = doc.create_element("form", vec![Attribute::new("id", "city")]);
        let input = doc.create_element("input", vec![Attribute::new("form", "city")]);
        let parsed = doc.create_element("input", vec![]);
        doc.element_mut(parsed).unwrap().extra_mut().form = Some(form);
        for id in [form, input, parsed] {
            doc.append(root, id);
        }
        assert_eq!(doc.external_form_controls(form), [input, parsed]);
        doc.append(form, input);
        assert_eq!(doc.external_form_controls(form), [parsed]);
        doc.remove(parsed);
        let replacement = doc.create_element("input", vec![]);
        doc.append(root, replacement);
        assert!(doc.external_form_controls(form).is_empty());
        for i in 0..3 * MANY {
            doc.element_mut(input).unwrap().attributes[0].value = i.to_string();
            doc.external_form_controls(form);
        }
        assert!(doc.with_names(|names| names.references <= 2 * doc.len() + MANY));
        doc.element_mut(input).unwrap().attributes[0].value = "city".into();
        doc.append(root, input);
        assert_eq!(doc.copy().external_form_controls(form), [input]);
    }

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
