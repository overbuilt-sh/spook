//! Finding elements by their `id` or `name`, which scripts do all the time,
//! without going through the whole tree.

use crate::{Document, Element, NodeId};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::PoisonError;

/// How many elements may change before anything looks at them.
const MANY: usize = 1024;
/// How many elements are put in order by comparing them.
const FEW: usize = 8;
/// How often scripts look for an attribute before it is worth knowing where all
/// of its values are, and how many attributes that can be.
const OFTEN: u32 = 8;
const MOST_ATTRIBUTES: usize = 8;
/// With more elements than this, going through the tree is as good.
const MOST_FOUND: usize = 32;

/// Elements by what they are or were called. Those that are found have to be
/// checked, as this only learns of new names, and only once someone asks.
#[derive(Clone, Debug, Default)]
pub struct Names {
    known: HashMap<Box<str>, BTreeSet<NodeId>>,
    /// How many elements there are in all of these.
    entries: usize,
    /// Two ways a field outside a form can still refer to it. The caller
    /// checks ownership against the current tree (including duplicate IDs).
    by_form_id: HashMap<Box<str>, BTreeSet<NodeId>>,
    by_parser: HashMap<NodeId, BTreeSet<NodeId>>,
    checked_radios: BTreeSet<NodeId>,
    references: usize,
    /// How often scripts looked for an attribute by its value.
    asked: BTreeMap<Box<str>, u32>,
    /// Elements by the values that these attributes have or had.
    by_value: BTreeMap<Box<str>, HashMap<Box<str>, BTreeSet<NodeId>>>,
    /// How many elements there are in all of these.
    values: usize,
    /// New elements, and those whose attributes may have changed.
    changed: Vec<NodeId>,
}

/// The value of an attribute without a namespace.
fn plain_value<'a>(element: &'a Element, name: &str) -> Option<&'a str> {
    let mut all = element.attributes.iter();
    all.find(|own| own.namespace.is_none() && own.name == name).map(|own| &*own.value)
}

impl Names {
    fn add_values(&mut self, id: NodeId, element: &Element) {
        for (name, known) in &mut self.by_value {
            let Some(value) = plain_value(element, name) else { continue };
            let elements = match known.get_mut(value) {
                Some(elements) => elements,
                None => known.entry(value.into()).or_default(),
            };
            self.values += usize::from(elements.insert(id));
        }
    }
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
            if element.is_html("input") {
                if crate::forms::radio::is_radio(element) && element.is_checked() {
                    names.checked_radios.insert(id);
                } else {
                    names.checked_radios.remove(&id);
                }
            }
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
            names.add_values(id, element);
            for name in ["id", "name"].iter().filter_map(|attribute| element.attr(attribute)) {
                let elements = match names.known.get_mut(name) {
                    Some(elements) => elements,
                    None => names.known.entry(name.into()).or_default(),
                };
                let inserted = elements.insert(id);
                names.entries += usize::from(inserted);
            }
        }
        if names.values > names.by_value.len() * self.len() + MANY {
            let mut count = 0;
            for (name, known) in &mut names.by_value {
                known.retain(|value, elements| {
                    elements.retain(|id| {
                        self.element(*id).and_then(|e| plain_value(e, name)) == Some(value.as_ref())
                    });
                    count += elements.len();
                    !elements.is_empty()
                });
            }
            names.values = count;
        }
        // Few names can have many elements, most of them gone.
        if names.entries > 2 * self.len() + MANY {
            let mut count = 0;
            names.known.retain(|name, elements| {
                elements.retain(|id| self.element(*id).is_some_and(|element| has_name(element, name)));
                count += elements.len();
                !elements.is_empty()
            });
            names.entries = count;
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

    pub(crate) fn forget_radios(&mut self, gone: &[NodeId]) {
        let names = self.names.get_mut().unwrap_or_else(PoisonError::into_inner);
        if !names.checked_radios.is_empty() {
            for id in gone {
                names.checked_radios.remove(id);
            }
        }
    }

    /// Drops the links between forms and their fields where either is about to
    /// go. Those of closed documents would make each removal walk its tree.
    pub(crate) fn forget_parser_links(&mut self, gone: &[NodeId]) {
        // Some may have come since anyone asked.
        self.with_names(|_| ());
        if self.names.get_mut().unwrap_or_else(PoisonError::into_inner).by_parser.is_empty() {
            return;
        }
        let form_of = |id: &NodeId| self.element(*id)?.extra.as_ref()?.form;
        let links: Vec<_> = gone.iter().filter_map(|id| Some((form_of(id)?, *id))).collect();
        let names = self.names.get_mut().unwrap_or_else(PoisonError::into_inner);
        for (form, field) in links {
            if let Some(fields) = names.by_parser.get_mut(&form) {
                names.references -= usize::from(fields.remove(&field));
                if fields.is_empty() {
                    names.by_parser.remove(&form);
                }
            }
        }
        for form in gone {
            names.references -= names.by_parser.remove(form).map_or(0, |fields| fields.len());
        }
    }

    /// A subtree can change a selection by moving a checked radio or an
    /// element with an ID used as its form target (including duplicate IDs).
    /// For large candidate sets just walk the subtree, in tree order.
    pub(crate) fn may_affect_radios(&self, subtree: NodeId) -> bool {
        self.with_names(|names| {
            let inside = |&id: &NodeId| self.is_shadow_including_ancestor(subtree, id);
            names.checked_radios.len() > FEW
                || names.checked_radios.iter().any(|id| {
                    if inside(id) {
                        return true;
                    }
                    let Some(key) = self.element(*id).and_then(|e| e.attr("form")) else { return false };
                    names.known.get(key).is_some_and(|ids| ids.len() > FEW || ids.iter().any(inside))
                })
        })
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

    /// After unlinking a subtree, only parser associations with one end
    /// inside and the other outside need resetting. For a few links it is
    /// cheaper to check their roots than to visit every node in the subtree.
    /// Many links or a stale candidate can fall back to the tree walk.
    pub fn may_split_parser_form(&self, subtree: NodeId) -> bool {
        let owner = self.owner(subtree);
        self.with_names(|names| {
            let mut count = 0;
            names.by_parser.iter().any(|(&form, controls)| {
                // The parser only links what is in one tree, and a link does not
                // outlast being taken apart. So other documents do not matter.
                if self.contains(form) && self.owner(form) != owner {
                    return false;
                }
                count += controls.len();
                if count > FEW {
                    return true;
                }
                let inside = self.root_of(form) == subtree;
                controls.iter().any(|&id| (self.root_of(id) == subtree) != inside)
            })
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
            let before = elements.len();
            elements.retain(|id| self.element(*id).is_some_and(|element| has_name(element, name)));
            names.entries -= before - elements.len();
            elements.iter().copied().filter(|id| self.ancestors(*id).any(|outer| outer == scope)).collect()
        })
    }

    /// The elements below a node with exactly this value of an attribute without
    /// a namespace, in tree order. Nothing if that is not known, as scripts did
    /// not look for it often or there are many.
    pub fn elements_with(&self, scope: NodeId, attribute: &str, value: &str) -> Option<Vec<NodeId>> {
        let found = self.with_names(|names| {
            if !names.by_value.contains_key(attribute) {
                if names.by_value.len() >= MOST_ATTRIBUTES {
                    return None;
                }
                if names.asked.len() >= MANY {
                    names.asked.clear();
                }
                let asked = match names.asked.get_mut(attribute) {
                    Some(asked) => asked,
                    None => names.asked.entry(attribute.into()).or_default(),
                };
                *asked += 1;
                if *asked < OFTEN {
                    return None;
                }
                let mut all: HashMap<Box<str>, BTreeSet<NodeId>> = HashMap::new();
                for id in self.created_since(0).0 {
                    if let Some(value) = self.element(id).and_then(|e| plain_value(e, attribute)) {
                        names.values += usize::from(all.entry(value.into()).or_default().insert(id));
                    }
                }
                names.by_value.insert(attribute.into(), all);
            }
            let Some(elements) = names.by_value.get_mut(attribute)?.get_mut(value) else {
                return Some(Vec::new());
            };
            let before = elements.len();
            elements.retain(|id| self.element(*id).and_then(|e| plain_value(e, attribute)) == Some(value));
            names.values -= before - elements.len();
            (elements.len() <= MOST_FOUND).then(|| elements.iter().copied().collect())
        })?;
        let is_inside = |id: &NodeId| self.ancestors(*id).any(|outer| outer == scope);
        Some(self.in_order(scope, found.into_iter().filter(is_inside).collect()))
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
        self.of_base(document, "href")
    }

    /// The name of the window that links in a document are for if they do not say:
    /// the `target` of the first `<base>` that has one.
    pub fn base_target(&self, document: NodeId) -> Option<&str> {
        self.of_base(document, "target")
    }

    /// The first `<title>` in a document.
    pub fn title(&self, document: NodeId) -> Option<NodeId> {
        self.first_in(document, &self.titles, |id| self.contains(id))
    }

    fn of_base(&self, document: NodeId, attribute: &str) -> Option<&str> {
        let value = |id: NodeId| self.element(id).and_then(|element| element.attr(attribute));
        self.first_in(document, &self.bases, |id| value(id).is_some()).and_then(value)
    }

    /// The first of these that is below a node and fits.
    fn first_in(&self, scope: NodeId, all: &[NodeId], fits: impl Fn(NodeId) -> bool) -> Option<NodeId> {
        let is_inside = |id: NodeId| self.ancestors(id).any(|outer| outer == scope);
        let all = all.iter().copied().filter(|id| fits(*id) && is_inside(*id));
        all.min_by(|a, b| self.compare(*a, *b))
    }

    /// All `<style>` and `<link>` elements in a document, shadow trees included
    /// and each right after its host. This only looks where there are any.
    pub fn sheet_elements(&self, document: NodeId) -> Vec<NodeId> {
        let mut ways = HashSet::new();
        for id in &self.sheets {
            let mut next = Some(*id);
            while let Some(id) = next.filter(|id| ways.insert(*id)) {
                next = self.parent(id).or_else(|| self.host(id));
            }
        }
        let (mut found, mut work) = (Vec::new(), Vec::from([document]));
        work.retain(|id| ways.contains(id));
        while let Some(id) = work.pop() {
            #[cfg(test)]
            tests::LOOKED.set(tests::LOOKED.get() + 1);
            if self.element(id).is_some_and(|element| matches!(element.name.as_str(), "style" | "link")) {
                found.push(id);
            }
            let mark = work.len();
            work.extend(self.children(id).filter(|id| ways.contains(id)));
            work[mark..].reverse();
            work.extend(self.shadow_root(id).filter(|id| ways.contains(id)));
        }
        found
    }

    /// The first element below a node with this id.
    pub fn element_by_id(&self, scope: NodeId, id: &str) -> Option<NodeId> {
        // An empty one is none, and neither are those of other namespaces.
        if id.is_empty() {
            return None;
        }
        let has_id = |element: &Element| {
            element.attributes.iter().any(|a| a.name == "id" && a.namespace.is_none() && a.value == id)
        };
        self.elements_named(scope, id).into_iter().find(|node| self.element(*node).is_some_and(has_id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Attribute;
    use std::cell::Cell;

    thread_local! {
        /// How many nodes `sheet_elements` went through.
        pub static LOOKED: Cell<usize> = const { Cell::new(0) };
    }

    #[test]
    fn parser_links_are_checked_across_the_cut_in_both_directions() {
        let mut doc = Document::new();
        let root = doc.root();
        let table = doc.create_element("table", vec![]);
        let form = doc.create_element("form", vec![]);
        let cell = doc.create_element("td", vec![]);
        let field = doc.create_element("input", vec![]);
        doc.append(root, table);
        doc.append(table, form);
        doc.append(table, cell);
        doc.append(cell, field);
        doc.detach(table);
        assert!(!doc.may_split_parser_form(table));
        doc.element_mut(field).unwrap().extra_mut().form = Some(form);
        assert!(!doc.may_split_parser_form(table));
        let mut copy = doc.copy();
        doc.detach(cell);
        assert!(doc.may_split_parser_form(cell));
        copy.detach(form);
        assert!(copy.may_split_parser_form(form));
        doc.remove(field);
        let other = doc.create_element("span", vec![]);
        assert_eq!(other.index(), field.index());
        doc.append(cell, other);
        assert!(!doc.may_split_parser_form(cell));
    }

    #[test]
    fn forms_of_other_documents_do_not_make_removals_slow() {
        use crate::{DocumentKind, NodeData};

        let mut doc = Document::new();
        let root = doc.root();
        let row = doc.create_element("p", vec![]);
        doc.append(root, row);
        let mut frames = Vec::new();
        for _ in 0..50 {
            let frame = doc.create(NodeData::Document(DocumentKind::default()));
            let before = doc.set_current(frame);
            let form = doc.create_element("form", vec![]);
            doc.append(frame, form);
            for _ in 0..2 * FEW {
                let field = doc.create_element("input", vec![]);
                doc.element_mut(field).unwrap().extra_mut().form = Some(form);
                doc.append(form, field);
            }
            doc.set_current(before);
            frames.push(frame);
        }
        doc.detach(row);
        assert!(!doc.may_split_parser_form(row));
        assert_eq!(doc.with_names(|names| names.by_parser.len()), frames.len());
        frames.into_iter().for_each(|frame| doc.remove(frame));
        doc.with_names(|names| assert_eq!((names.by_parser.len(), names.references), (0, 0)));
    }

    #[test]
    fn radio_candidates_follow_changes_copies_and_reused_slots() {
        use crate::{NodeData, ShadowOptions, forms::radio};

        let mut doc = Document::new();
        let root = doc.root();
        let host = doc.create_element("div", vec![]);
        let other = doc.create_element("section", vec![]);
        doc.append(root, host);
        doc.append(root, other);
        let shadow = doc.create(NodeData::ShadowRoot { host, options: ShadowOptions::default() });
        doc.element_mut(host).unwrap().extra_mut().shadow_root = Some(shadow);
        let input = doc.create_element("input", vec![Attribute::new("type", "radio")]);
        doc.append(shadow, input);
        assert!(!doc.may_affect_radios(host));
        radio::set_checked(&mut doc, input, true);
        assert!(doc.may_affect_radios(host));
        assert!(!doc.may_affect_radios(other));
        let copy = doc.copy();
        doc.element_mut(input).unwrap().attributes[0].value = "checkbox".into();
        assert!(!doc.may_affect_radios(host));
        assert!(copy.may_affect_radios(host));
        doc.element_mut(input).unwrap().attributes[0].value = "radio".into();
        assert!(doc.may_affect_radios(host));
        doc.remove(input);
        let replacement = doc.create_element("input", vec![]);
        assert_eq!(replacement.index(), input.index());
        doc.append(shadow, replacement);
        assert!(!doc.may_affect_radios(host));
        assert!(doc.with_names(|names| names.checked_radios.is_empty()));
    }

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
    fn elements_that_are_gone_do_not_pile_up_under_their_names() {
        let mut doc = Document::new();
        let root = doc.root();
        for _ in 0..50 {
            let list = doc.create_element("ul", vec![Attribute::new("id", "list")]);
            doc.append(root, list);
            for _ in 0..200 {
                let row = doc.create_element("input", vec![Attribute::new("name", "row")]);
                doc.append(list, row);
            }
            assert_eq!(doc.element_by_id(root, "list"), Some(list));
            doc.remove(list);
        }
        doc.with_names(|names| {
            assert_eq!(names.entries, names.known.values().map(BTreeSet::len).sum::<usize>());
            assert!(names.entries <= 2 * MANY, "{} are left", names.entries);
        });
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
        assert_eq!(document.base_target(root), None);
        document.append(root, first);
        for (base, target) in [(first, "b"), (second, "a")] {
            document.element_mut(base).unwrap().attributes.push(Attribute::new("target", target));
        }
        assert_eq!((document.base(root), document.base_target(root)), (Some("second"), Some("a")));
        document.remove(second);
        assert_eq!(document.base(root), Some("first"));
        assert_eq!(document.bases, [empty, first]);
    }

    /// Any changes, and always what going through the whole tree finds.
    #[test]
    fn values_are_known_through_all_changes() {
        let mut document = Document::new();
        let root = document.root();
        let mut steps = 11_u32;
        let mut nodes = vec![root];
        let mut known = 0;
        for round in 0..3000 {
            steps = steps.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let [at, kind, value] = [steps >> 8, steps >> 20, steps >> 13].map(|n| n as usize);
            let around = nodes[at % nodes.len()];
            let value = format!("v{}", value % 40);
            match kind % 8 {
                0 if around != root => document.detach(around),
                1 if around != root && round % 3 == 0 => document.remove(around),
                2 if around != root => {
                    let element = document.element_mut(around).unwrap();
                    element.attributes = vec![Attribute::new("data-id", value)];
                }
                3 if around != root => document.content_mut(around).unwrap().attributes.clear(),
                _ => {
                    let node = document.create_element("p", vec![Attribute::new("data-id", value)]);
                    document.append(around, node);
                    nodes.push(node);
                }
            }
            nodes.retain(|node| document.contains(*node));
            let wanted = format!("v{}", round % 41);
            let scope = nodes[steps as usize % nodes.len()];
            for scope in [root, scope] {
                let has = |id: &NodeId| {
                    document.element(*id).is_some_and(|e| e.attr("data-id") == Some(wanted.as_str()))
                };
                let all: Vec<_> = document.descendants(scope).filter(has).collect();
                if let Some(found) = document.elements_with(scope, "data-id", &wanted) {
                    known += 1;
                    assert_eq!(found, all, "round {round}");
                }
            }
        }
        assert!(known > 5000, "{known}");
        let values = document.with_names(|names| names.values);
        assert!(values <= document.len() + MANY, "{values}");
    }

    #[test]
    fn only_some_values_are_known() {
        let mut document = Document::new();
        let root = document.root();
        for n in 0..100 {
            let attributes = vec![Attribute::new("data-n", n.to_string()), Attribute::new("class", "all")];
            let node = document.create_element("p", attributes);
            document.append(root, node);
        }
        // Not for a few questions, nor where the answer is nearly everything.
        let mut answers = (1..=OFTEN).map(|_| document.elements_with(root, "data-n", "7"));
        assert!(answers.by_ref().take(OFTEN as usize - 1).all(|answer| answer.is_none()));
        assert_eq!(answers.next().flatten().map(|all| all.len()), Some(1));
        assert!((0..20).all(|_| document.elements_with(root, "class", "all").is_none()));
        assert_eq!(document.elements_with(root, "class", "none"), Some(vec![]));
        for n in 0..100 {
            (0..20).for_each(|_| _ = document.elements_with(root, &format!("data-{n}"), "7"));
        }
        assert_eq!(document.with_names(|names| names.by_value.len()), MOST_ATTRIBUTES);
    }

    #[test]
    fn sheets_come_in_the_order_of_the_page() {
        let mut document = Document::new();
        let root = document.root();
        let mut steps = 7_u32;
        let mut nodes = vec![root];
        // Any changes: what is in no document, in shadow trees and gone.
        for round in 0..600 {
            steps = steps.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let [at, kind] = [steps >> 8, steps >> 20].map(|n| n as usize);
            let around = nodes[at % nodes.len()];
            match kind % 8 {
                0 if around != root => document.detach(around),
                1 if around != root && round % 5 == 0 => document.remove(around),
                2 if document.element(around).is_some() && document.shadow_root(around).is_none() => {
                    let options = crate::ShadowOptions::default();
                    let shadow = document.create(crate::NodeData::ShadowRoot { host: around, options });
                    document.element_mut(around).unwrap().extra_mut().shadow_root = Some(shadow);
                    nodes.push(shadow);
                }
                kind => {
                    let name = ["style", "link", "p", "div", "p", "div", "b", "i"][kind];
                    let node = document.create_element(name, vec![]);
                    document.append(around, node);
                    nodes.push(node);
                }
            }
            nodes.retain(|node| document.contains(*node));
            let is_sheet = |node: &NodeId| {
                document.element(*node).is_some_and(|e| matches!(e.name.as_str(), "style" | "link"))
            };
            let all: Vec<_> =
                document.shadow_including_descendants(root).into_iter().filter(is_sheet).collect();
            assert_eq!(document.sheet_elements(root), all, "round {round}");
            assert_eq!(document.copy().sheet_elements(root), all, "round {round}");
        }
    }

    #[test]
    fn sheets_are_found_without_the_rest_of_the_page() {
        let mut document = Document::new();
        let root = document.root();
        let mut add = |around, name: &str| {
            let node = document.create_element(name, vec![]);
            document.append(around, node);
            node
        };
        let html = add(root, "html");
        let (head, body) = (add(html, "head"), add(html, "body"));
        let style = add(head, "style");
        for _ in 0..100 {
            let outer = add(body, "div");
            add(outer, "p");
        }
        LOOKED.set(0);
        assert_eq!(document.sheet_elements(root), [style]);
        assert_eq!(LOOKED.get(), 4);
    }

    #[test]
    fn the_first_title_counts() {
        let mut document = Document::new();
        let root = document.root();
        let outer = document.create_element("p", vec![]);
        let (second, first) =
            (document.create_element("title", vec![]), document.create_element("title", vec![]));
        assert_eq!(document.title(root), None);
        document.append(root, outer);
        document.append(root, second);
        document.append(outer, first);
        assert_eq!(document.title(root), Some(first));
        assert_eq!(document.copy().title(root), Some(first));
        document.detach(first);
        assert_eq!(document.title(root), Some(second));
        document.remove(second);
        let other = document.create_element("p", vec![]);
        document.append(root, other);
        assert_eq!(document.title(root), None);
        assert_eq!(document.titles, [first]);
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
