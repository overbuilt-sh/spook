use super::marks::{Marks, Relative, Subject, mark};
use super::names::{Filter, Name};
use super::scope::{InScopes, ScopeRule};
use super::{
    AttributeMatch, AttributeSelector, Combinator, Compound, PseudoClass, Selector, SelectorList, State,
};
use crate::hash::{FastMap, FastSet};
use spook_dom::{Document, Element, Namespace, NodeData, NodeId, is_custom_element_name};
use std::borrow::Cow;
use std::cell::{Cell, OnceCell, RefCell};
use std::ops::Deref;
use std::rc::Rc;

/// A document that remembers where elements are among their siblings, and what
/// `:has()` is true for. Selectors have to stay where they are in the meantime.
pub struct Tree<'a> {
    document: &'a Document,
    positions: RefCell<FastMap<(NodeId, bool, Counted), i64>>,
    validity: RefCell<FastMap<NodeId, Option<bool>>>,
    default_buttons: RefCell<FastMap<NodeId, Option<NodeId>>>,
    active: OnceCell<Vec<NodeId>>,
    having: Having,
    /// What `&` is true for. Rules can be nested in each other so deeply that
    /// finding out again would take forever.
    nesting: RefCell<FastMap<Nested, bool>>,
    /// The element whose shadow tree has the style sheet that a selector is
    /// from. From in there it is not like other elements.
    pub(super) host: Cell<Option<NodeId>>,
    /// The element that is shown by itself somewhere else, so that there is
    /// nothing around it.
    alone: Option<NodeId>,
    /// What `:scope` stands for, if not the root element.
    pub(super) scope: Cell<Option<NodeId>>,
    /// Whether a script looks for elements. `:scope` is nothing then if it
    /// starts from a shadow root, and not the host as in a style sheet.
    is_query: bool,
    /// The scopes that elements are in.
    pub(super) scopes: RefCell<FastMap<Scoped, InScopes>>,
    /// What the styles of the document know about elements, by index.
    pub(super) known: Option<Known<'a>>,
}

#[derive(Clone, Copy)]
pub struct Known<'a> {
    pub facts: &'a [Option<Facts>],
    pub marks: &'a Marks,
    /// Elements with names that a `:has()` looks for.
    pub sought: &'a Sought,
}

/// By a name and the root of the tree that elements are in. Pages can have
/// many shadow trees with the same names.
pub type Sought = FastMap<(Name, NodeId), FastSet<NodeId>>;

/// What selectors ask about an element most.
#[derive(Clone, Debug)]
pub struct Facts {
    pub node: NodeId,
    /// The root of the tree it is in, which may be a shadow root.
    pub tree: NodeId,
    pub names: Box<[Name]>,
    /// The names of what is around it.
    pub around: Filter,
    /// Whether its text runs from right to left.
    pub rtl: bool,
    /// The element whose shadow tree this is a slot of.
    pub slot_of: Option<NodeId>,
}

/// The selectors, the element, the host that they are seen from and what
/// `:scope` is.
type Nested = (*const SelectorList, NodeId, Option<NodeId>, Option<NodeId>);
/// The rule, what its style sheet is from, the element and the host.
type Scoped = (*const ScopeRule, Option<NodeId>, NodeId, Option<NodeId>);
/// The selector, the top of the tree and what `:scope` is.
pub type Asked = (*const Selector, NodeId, Option<NodeId>);
pub type Found = Rc<FastSet<NodeId>>;
/// What was found for each `:has()`, as long as the document stays as it is.
pub type Having = Rc<RefCell<FastMap<Asked, Found>>>;

/// Which siblings a position counts.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Counted {
    All,
    Type,
    Those(*const SelectorList),
}

impl Deref for Tree<'_> {
    type Target = Document;

    fn deref(&self) -> &Document {
        self.document
    }
}

impl<'a> Tree<'a> {
    pub fn new(document: &'a Document) -> Self {
        Self {
            document,
            positions: RefCell::default(),
            validity: RefCell::default(),
            default_buttons: RefCell::default(),
            active: OnceCell::new(),
            having: Having::default(),
            nesting: RefCell::default(),
            host: Cell::new(None),
            alone: None,
            scope: Cell::new(None),
            is_query: false,
            scopes: RefCell::default(),
            known: None,
        }
    }

    pub fn with(document: &'a Document, known: Known<'a>) -> Self {
        Self { known: Some(known), ..Self::new(document) }
    }

    /// The same, with what others found while the document was the same.
    pub fn sharing(document: &'a Document, known: Known<'a>, having: &Having) -> Self {
        Self { having: having.clone(), ..Self::with(document, known) }
    }

    pub(crate) fn facts(&self, id: NodeId) -> Option<&'a Facts> {
        self.known?.facts.get(id.index())?.as_ref().filter(|facts| facts.node == id)
    }

    /// Notes that it mattered where an element is among its siblings.
    fn note(&self, tested: NodeId, marks: u8) {
        let Some(marked) = self.known.map(|known| known.marks) else { return };
        let Some(parent) = self.parent(tested) else { return };
        let is_before = marks & (mark::ADJACENT | mark::PREVIOUS) != 0;
        let reach = match marked.subject.get() {
            Subject::Nobody => return,
            Subject::Anybody => mark::PREVIOUS | mark::INSIDE | mark::AROUND,
            Subject::One(subject) if subject == tested => 0,
            // It comes later, so all that follow have to be looked at.
            Subject::One(subject) if is_before && self.parent(subject) == Some(parent) => mark::PREVIOUS,
            Subject::One(subject) if self.is_inclusive_descendant(subject, tested) => mark::INSIDE,
            Subject::One(_) => mark::AROUND,
        };
        marked.add(parent, marks | reach);
    }

    /// For looking up elements from a node. In a shadow tree, `:host` stands
    /// for what that belongs to.
    pub fn scoped(document: &'a Document, node: NodeId) -> Self {
        let scope = Cell::new(document.element(node).map(|_| node));
        let root = document.has_shadow_trees().then(|| document.root_of(node));
        let host = Cell::new(root.and_then(|root| document.host(root)));
        Self { scope, host, is_query: true, ..Self::new(document) }
    }

    /// The same if there is nothing around an element.
    pub fn alone(self, node: NodeId) -> Self {
        Self { alone: Some(node), ..self }
    }

    /// Matches selectors from the style sheets of an element's shadow tree.
    pub fn seen_from<T>(&self, host: Option<NodeId>, find: impl FnOnce() -> T) -> T {
        let before = self.host.replace(host);
        let found = find();
        self.host.set(before);
        found
    }

    /// The element around one. The top of a shadow tree is in its host.
    pub(super) fn outer(&self, id: NodeId) -> Option<NodeId> {
        let host = self.host.get();
        if host == Some(id) || self.alone == Some(id) {
            return None;
        }
        let parent = self.parent(id)?;
        // A scope can start at the document.
        if self.element(parent).is_some() || self.scope.get() == Some(parent) {
            return Some(parent);
        }
        host.filter(|_| self.host(parent) == host)
    }

    /// The element before one. A host has nothing next to it.
    fn before_it(&self, id: NodeId) -> Option<NodeId> {
        if self.host.get() == Some(id) { None } else { self.beside(id, false) }
    }

    /// The element before or after one.
    fn beside(&self, id: NodeId, after: bool) -> Option<NodeId> {
        if self.alone == Some(id) {
            return None;
        }
        if after { self.next_element(id) } else { self.previous_element(id) }
    }

    /// The one-based index and count for CSS tree-counting functions. Reuse
    /// both nth-child walks for the lifetime of this view of the document.
    pub(crate) fn sibling_counts(&self, id: NodeId) -> [usize; 2] {
        let index = self.position(id, false, false, None) as usize;
        let reverse = self.position(id, true, false, None) as usize;
        [index, index + reverse - 1]
    }

    /// Counts from one, from either end, and maybe only elements of the same
    /// type or in a list, which this one has to be in.
    fn position(&self, id: NodeId, from_end: bool, of_type: bool, of: Option<&SelectorList>) -> i64 {
        let kind = |id: NodeId| self.element(id).map(|element| (&element.name, &element.namespace));
        let (own, mut uncounted) = (kind(id), Vec::new());
        let counted = match of {
            Some(list) => Counted::Those(list),
            None if of_type => Counted::Type,
            None => Counted::All,
        };
        let counts = |id: NodeId| match of {
            Some(list) => list.matches(self, id),
            None => !of_type || kind(id) == own,
        };
        let (mut next, mut count) = (Some(id), 0);
        while let Some(sibling) = next {
            work::step();
            if counts(sibling) {
                if let Some(known) = self.positions.borrow().get(&(sibling, from_end, counted)) {
                    count = *known;
                    break;
                }
                uncounted.push(sibling);
            }
            next = self.beside(sibling, from_end);
        }
        let mut positions = self.positions.borrow_mut();
        for sibling in uncounted.into_iter().rev() {
            count += 1;
            positions.insert((sibling, from_end, counted), count);
        }
        count
    }

    /// Whether some element matches a selector, seen from this one. Finds all
    /// elements that this is true for at once, from the subject back to where
    /// the selector starts, so that it takes no longer for many of them.
    pub fn has(&self, id: NodeId, relative: &Relative) -> bool {
        let Some(known) = self.known else { return self.has_any(id, relative) };
        // Only the element itself is asked about, not what is inside.
        let subject = known.marks.subject.take();
        let is_match = self.has_any(id, relative);
        known.marks.subject.set(subject);
        known.marks.note_has(id, relative, self.host.get(), is_match);
        is_match
    }

    /// The elements of a tree that may match the subject of a selector in a
    /// `:has()`, if they are known without looking for them.
    fn sought(&self, subject: &Compound, top: NodeId) -> Option<Vec<NodeId>> {
        let name = subject.names.as_ref()?.first();
        if let Some(name) = name {
            let nodes = self.known?.sought.get(&(*name, top));
            return Some(nodes.into_iter().flatten().copied().collect());
        }
        let mut nodes = subject.pseudo_classes.iter().find_map(|pseudo| match pseudo {
            PseudoClass::State(state) => having_state(self, *state),
            _ => None,
        })?;
        nodes.retain(|id| self.root_of(*id) == top);
        Some(nodes)
    }

    fn has_any(&self, id: NodeId, (first, selector): &Relative) -> bool {
        let is_host = self.host.get() == Some(id);
        let top = self.shadow_root(id).filter(|_| is_host).unwrap_or_else(|| self.root_of(id));
        let key = (std::ptr::from_ref(selector), top, self.scope.get());
        if let Some(known) = self.having.borrow().get(&key) {
            return known.contains(&id);
        }
        let is_match = |id: &NodeId| matches_compound(&selector.subject, self, *id);
        let matching = match self.sought(&selector.subject, top) {
            Some(sought) => sought.into_iter().filter(is_match).collect(),
            None => std::iter::once(top).chain(self.descendants(top)).filter(is_match).collect(),
        };
        let found = self.lead_to(matching, *first, selector);
        let is_found = found.contains(&id);
        self.having.borrow_mut().insert(key, found.into());
        is_found
    }

    /// The elements from which a selector leads to one of those it is about.
    fn lead_to(&self, mut found: FastSet<NodeId>, first: Combinator, selector: &Selector) -> FastSet<NodeId> {
        for (combinator, compound) in &selector.ancestry {
            found = self.before(&found, *combinator);
            found.retain(|id| matches_compound(compound, self, *id));
        }
        self.before(&found, first)
    }

    /// The elements that have one of these after a combinator.
    fn before(&self, elements: &FastSet<NodeId>, combinator: Combinator) -> FastSet<NodeId> {
        let mut found = FastSet::default();
        for id in elements {
            let mut current = *id;
            while let Some(next) = match combinator {
                Combinator::Descendant | Combinator::Child => self.outer(current),
                Combinator::NextSibling | Combinator::SubsequentSibling => self.before_it(current),
            } {
                work::step();
                // What is before a known one is known as well.
                let is_new = found.insert(next);
                if !is_new || matches!(combinator, Combinator::Child | Combinator::NextSibling) {
                    break;
                }
                current = next;
            }
        }
        found
    }
}

/// Why a match failed, so that callers stop retrying when no other ancestor or
/// sibling could succeed. This keeps matching linear in the depth of the tree
/// for each combinator instead of exponential in the selector's length.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Matched,
    /// This candidate failed; another ancestor or sibling might not.
    Failed,
    /// Ran out of siblings; only a different ancestor could help.
    NoSibling,
    /// Ran out of ancestors; nothing can match.
    NoAncestor,
}

pub fn matches(selector: &Selector, document: &Tree, id: NodeId) -> bool {
    selector.subject.reach.is_none() && matches_around(selector, document, id)
}

/// The same for all of a selector but what it finds in another tree.
pub fn matches_around(selector: &Selector, document: &Tree, id: NodeId) -> bool {
    matches_compound(&selector.subject, document, id)
        && match_ancestry(&selector.ancestry, document, id) == Outcome::Matched
}

fn match_ancestry(ancestry: &[(Combinator, Compound)], document: &Tree, id: NodeId) -> Outcome {
    let Some(((combinator, compound), rest)) = ancestry.split_first() else {
        return Outcome::Matched;
    };
    let sibling = matches!(combinator, Combinator::NextSibling | Combinator::SubsequentSibling);
    match combinator {
        Combinator::NextSibling => document.note(id, mark::ADJACENT),
        Combinator::SubsequentSibling => document.note(id, mark::PREVIOUS),
        _ => {}
    }
    let mut current = id;
    loop {
        let next = if sibling { document.before_it(current) } else { document.outer(current) };
        let Some(next) = next else {
            return if sibling { Outcome::NoSibling } else { Outcome::NoAncestor };
        };
        current = next;
        let outcome = if matches_compound(compound, document, current) {
            match_ancestry(rest, document, current)
        } else {
            Outcome::Failed
        };
        match (outcome, combinator) {
            (Outcome::Matched | Outcome::NoAncestor, _) => return outcome,
            (_, Combinator::Child | Combinator::NextSibling) => return outcome,
            (Outcome::NoSibling, Combinator::SubsequentSibling) => return outcome,
            _ => {}
        }
    }
}

pub fn matches_states(states: &[PseudoClass], document: &Tree, id: NodeId) -> bool {
    document
        .element(id)
        .is_some_and(|element| states.iter().all(|p| matches_pseudo(p, document, id, element)))
}

fn matches_compound(compound: &Compound, document: &Tree, id: NodeId) -> bool {
    work::step();
    if document.host.get() == Some(id) {
        return matches_host(compound, document, id);
    }
    let Some(element) = document.element(id) else {
        return document.scope.get() == Some(id) && is_only_scope(compound, document, id);
    };
    // The numbers are the same for names that only differ in case.
    let is_tag = || {
        compound.tag.as_ref().is_none_or(|tag| *named(tag, element) == element.name)
            && compound.namespace.as_ref().is_none_or(|wanted| *wanted == element.namespace)
    };
    let has_names = match (&compound.names, document.facts(id)) {
        (Some(names), Some(facts)) => names.iter().all(|name| facts.names.contains(name)),
        _ => {
            compound.ids.iter().all(|i| element.attr("id") == Some(i))
                && compound.classes.iter().all(|c| element.has_class(c))
        }
    };
    has_names
        && is_tag()
        && compound.attributes.iter().all(|a| matches_attribute(a, element))
        && compound.pseudo_classes.iter().all(|p| matches_pseudo(p, document, id, element))
}

/// A name from a selector the way an element would have it. Only HTML ignores
/// the case.
fn named<'a>(name: &'a str, element: &Element) -> Cow<'a, str> {
    if element.namespace == Namespace::Html && name.bytes().any(|b| b.is_ascii_uppercase()) {
        return name.to_ascii_lowercase().into();
    }
    name.into()
}

/// The document has no features either.
fn is_only_scope(compound: &Compound, document: &Tree, id: NodeId) -> bool {
    has_no_features(compound)
        && !compound.pseudo_classes.is_empty()
        && compound.pseudo_classes.iter().all(|pseudo| match pseudo {
            PseudoClass::Nesting(None) | PseudoClass::State(State::Scope) => true,
            PseudoClass::Is(list) | PseudoClass::Where(list) => list.matches(document, id),
            PseudoClass::Nesting(Some(list)) => list.matches(document, id),
            PseudoClass::Not(list) => !list.matches(document, id),
            _ => false,
        })
}

fn has_no_features(compound: &Compound) -> bool {
    compound.tag.is_none()
        && compound.namespace.is_none()
        && compound.ids.is_empty()
        && compound.classes.is_empty()
        && compound.attributes.is_empty()
}

/// From inside its shadow tree, an element has no features of its own:
/// <https://drafts.csswg.org/css-scoping/#host-element-in-tree>
fn matches_host(compound: &Compound, document: &Tree, id: NodeId) -> bool {
    let outside = |list: &SelectorList, id| document.seen_from(None, || list.matches(document, id));
    has_no_features(compound)
        && compound.names_host()
        && compound.pseudo_classes.iter().all(|pseudo| match pseudo {
            PseudoClass::Host(None) => true,
            PseudoClass::Nesting(None) | PseudoClass::State(State::Scope) => {
                document.scope.get().map_or(!document.is_query, |scope| scope == id)
            }
            PseudoClass::Host(Some(list)) => outside(list, id),
            PseudoClass::HostContext(list) => {
                document.flat_ancestors(id).any(|n| document.element(n).is_some() && outside(list, n))
            }
            PseudoClass::Is(list) | PseudoClass::Where(list) => list.matches(document, id),
            PseudoClass::Nesting(Some(list)) => list.matches(document, id),
            PseudoClass::Not(list) => !list.matches(document, id),
            PseudoClass::Has(list) => list.iter().any(|relative| document.has(id, relative)),
            _ => false,
        })
}

pub(super) fn matches_attribute(selector: &AttributeSelector, element: &Element) -> bool {
    let name = named(&selector.name, element);
    let is_html = element.namespace == Namespace::Html;
    element.attributes.iter().any(|attribute| {
        let is_named = match (&selector.namespace, &attribute.namespace) {
            (None | Some(Namespace::None), None) => attribute.name == *name,
            (None, Some(_)) => attribute.local_name() == name,
            (Some(wanted), Some(own)) => wanted.uri() == Some(&**own) && attribute.local_name() == name,
            (Some(_), None) => false,
        };
        let is_plain = is_html && attribute.namespace.is_none();
        let ignore_case = selector.ignore_case || selector.ignore_case_in_html && is_plain;
        is_named && matches_value(selector, &attribute.value, ignore_case)
    })
}

fn matches_value(selector: &AttributeSelector, actual: &str, ignore_case: bool) -> bool {
    let lower = |text: &str| text.to_ascii_lowercase();
    let (lower_actual, lower_expected);
    let (mut actual, mut expected) = (actual, selector.value.as_str());
    if ignore_case {
        (lower_actual, lower_expected) = (lower(actual), lower(expected));
        (actual, expected) = (&lower_actual, &lower_expected);
    }
    match selector.operator {
        AttributeMatch::Exists => true,
        AttributeMatch::Equals => actual == expected,
        AttributeMatch::Includes => actual.split_ascii_whitespace().any(|w| w == expected),
        AttributeMatch::DashMatch => {
            actual.strip_prefix(expected).is_some_and(|r| r.is_empty() || r.starts_with('-'))
        }
        AttributeMatch::Prefix => !expected.is_empty() && actual.starts_with(expected),
        AttributeMatch::Suffix => !expected.is_empty() && actual.ends_with(expected),
        AttributeMatch::Substring => !expected.is_empty() && actual.contains(expected),
    }
}

fn matches_pseudo(pseudo: &PseudoClass, document: &Tree, id: NodeId, element: &Element) -> bool {
    match pseudo {
        PseudoClass::Never | PseudoClass::Host(_) | PseudoClass::HostContext(_) => false,
        PseudoClass::State(state) => matches_state(*state, document, id, element),
        PseudoClass::CustomState(name) => element
            .extra
            .as_ref()
            .and_then(|extra| extra.custom_states.as_ref())
            .is_some_and(|states| states.contains_key(name)),
        PseudoClass::ViewTypes(wanted) => {
            let types = element.extra.as_ref().and_then(|extra| extra.view_types.as_ref());
            types.is_some_and(|types| match wanted {
                None => true,
                Some(list) if list.is_empty() => !types.is_empty(),
                Some(list) => list.iter().any(|name| types.contains(name)),
            }) && is_root(document, id)
        }
        PseudoClass::Dir(rtl) => {
            document.facts(id).map_or_else(|| document.is_rtl(id), |facts| facts.rtl) == *rtl
        }
        PseudoClass::Lang(ranges) => {
            let language = document.language(id).unwrap_or_default().to_ascii_lowercase();
            ranges.iter().any(|range| speaks(&language, range))
        }
        PseudoClass::Root => is_root(document, id) && document.alone != Some(id),
        PseudoClass::Empty => {
            if let Some(marks) = document.known.map(|known| known.marks)
                && marks.subject.get() != Subject::Nobody
            {
                let is_own = marks.subject.get() == Subject::One(id);
                marks.add(id, mark::EMPTY | if is_own { 0 } else { mark::AROUND });
            }
            document
                .children(id)
                .all(|c| document.element(c).is_none() && document.text(c).is_none_or(str::is_empty))
        }
        PseudoClass::HasSlotted => element.is_html("slot") && document.has_slotted(id),
        PseudoClass::Link => matches!(element.name.as_str(), "a" | "area") && element.link().is_some(),
        PseudoClass::OnlyChild => {
            document.note(id, mark::FIRST | mark::LAST);
            [false, true].into_iter().all(|after| document.beside(id, after).is_none())
        }
        PseudoClass::OnlyOfType => {
            document.note(id, mark::PREVIOUS | mark::NEXT);
            [false, true].into_iter().all(|from_end| document.position(id, from_end, true, None) == 1)
        }
        PseudoClass::Heading(levels) => {
            let level = element.name.strip_prefix('h').and_then(|level| level.parse().ok());
            element.namespace == Namespace::Html
                && level.is_some_and(|n| (1..=6).contains(&n) && (levels.is_empty() || levels.contains(&n)))
        }
        PseudoClass::Nth { a, b, from_end, of_type, of } => {
            if of.as_ref().is_some_and(|list| !list.matches(document, id)) {
                return false;
            }
            let is_plain = *a == 0 && *b == 1 && !of_type && of.is_none();
            document.note(
                id,
                match (from_end, is_plain) {
                    (false, true) => mark::FIRST,
                    (true, true) => mark::LAST,
                    (false, false) => mark::PREVIOUS,
                    (true, false) => mark::NEXT,
                },
            );
            if is_plain {
                return document.beside(id, *from_end).is_none();
            }
            let position = document.position(id, *from_end, *of_type, of.as_ref());
            let (a, offset) = (i64::from(*a), position - i64::from(*b));
            if a == 0 { offset == 0 } else { offset % a == 0 && offset / a >= 0 }
        }
        PseudoClass::Not(list) => !list.0.iter().any(|s| matches(s, document, id)),
        PseudoClass::Nesting(None) => matches_state(State::Scope, document, id, element),
        PseudoClass::Nesting(Some(list)) => {
            let key = (Rc::as_ptr(list), id, document.host.get(), document.scope.get());
            let known = document.nesting.borrow().get(&key).copied();
            known.unwrap_or_else(|| {
                let marks = document.known.map(|known| known.marks);
                let subject = marks.map(|marks| {
                    let subject = marks.subject.get();
                    let is_asked = subject != Subject::Nobody;
                    marks.subject.replace(if is_asked { Subject::Anybody } else { subject })
                });
                let is_match = list.matches(document, id);
                if let (Some(marks), Some(subject)) = (marks, subject) {
                    marks.subject.set(subject);
                }
                document.nesting.borrow_mut().insert(key, is_match);
                is_match
            })
        }
        PseudoClass::Has(list) => list.iter().any(|relative| document.has(id, relative)),
        PseudoClass::Is(list) | PseudoClass::Where(list) => list.0.iter().any(|s| matches(s, document, id)),
    }
}

fn is_root(document: &Document, id: NodeId) -> bool {
    document.parent(id).is_some_and(|p| matches!(document.data(p), Some(NodeData::Document(_))))
}

/// The elements that also have what the user does with one, the innermost first:
/// <https://drafts.csswg.org/selectors/#useraction-pseudos>
fn around_used(document: &Document, inner: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    let mut is_done = false;
    document.flat_ancestors(inner).take_while(move |id| {
        // A list with its picker open is not itself on top of the page.
        let has_picker = || document.element(*id).is_some_and(Element::is_picker_open);
        let is_last = document.top_layer().contains(id) && !has_picker();
        !std::mem::replace(&mut is_done, is_last)
    })
}

/// Only the pointer press extends to ancestors. Resolve labels once per
/// traversal so that a changed `for`, disabled state or tree is reflected.
fn active(document: &Document) -> Vec<NodeId> {
    let now = document.interaction();
    let mut nodes = Vec::new();
    if let Some(target) = now.active {
        nodes.extend(around_used(document, target));
        if let Some(control) = spook_dom::forms::pressed_control(document, target)
            && !nodes.contains(&control)
        {
            nodes.push(control);
        }
    }
    if let Some(control) = now.keyboard_active
        && !nodes.contains(&control)
    {
        nodes.push(control);
    }
    nodes
}

/// All elements that the user does something with, for the states that say so.
pub fn having_state(document: &Document, state: State) -> Option<Vec<NodeId>> {
    let now = document.interaction();
    let around = |inner: Option<NodeId>| {
        inner.into_iter().flat_map(|inner| around_used(document, inner)).collect::<Vec<_>>()
    };
    // An element has the focus if something in its shadow tree does.
    let focused = || {
        let host = |id: &NodeId| document.host(document.root_of(*id));
        std::iter::successors(now.focused, host).collect::<Vec<_>>()
    };
    Some(match state {
        State::Hover => around(now.hovered),
        State::Active => active(document),
        State::FocusWithin => around(now.focused),
        State::Focus => focused(),
        State::FocusVisible => {
            // The hosts around it do not show the focus as well.
            now.focused.filter(|_| now.focus_visible).into_iter().collect()
        }
        State::Target => document.targets().collect(),
        _ => return None,
    })
}

/// <https://html.spec.whatwg.org/multipage/semantics-other.html#pseudo-classes>
fn matches_state(state: State, document: &Tree, id: NodeId, element: &Element) -> bool {
    let now = document.interaction();
    let around = |inner: Option<NodeId>| inner.is_some_and(|n| around_used(document, n).any(|n| n == id));
    let is_html = element.namespace == Namespace::Html;
    let is_one = |names: &[&str]| is_html && names.contains(&element.name.as_str());
    let is_button = |kind: &str| is_one(&["input"]) && element.input_type() == kind;
    let is_read_write = || {
        if element.is_text_control() {
            return element.attr("readonly").is_none() && !document.is_disabled(id);
        }
        document.is_content_editable(id)
    };
    // An element has the focus if something in its shadow tree does.
    let is_focused = || {
        let root = document.shadow_root(id);
        let has =
            |n: NodeId| n == id || root.is_some_and(|root| document.is_shadow_including_ancestor(root, n));
        now.focused.is_some_and(has)
    };
    match state {
        State::Hover => around(now.hovered),
        State::Active => document.active.get_or_init(|| active(document)).contains(&id),
        State::Focus => is_focused(),
        // The hosts around it do not show the focus as well.
        State::FocusVisible => now.focused == Some(id) && now.focus_visible,
        State::FocusWithin => around(now.focused),
        State::Target => document.is_target(id),
        State::Checked => {
            ((is_button("checkbox") || is_button("radio")) && element.is_checked())
                || (is_one(&["option"]) && document.is_selected(id))
        }
        State::Default => {
            if is_button("checkbox") || is_button("radio") {
                return element.attr("checked").is_some();
            }
            if element.is_html("option") {
                return element.attr("selected").is_some();
            }
            if !spook_dom::forms::is_submit_button(document, id) {
                return false;
            }
            // Even a button without a form may gain one by association.
            if let Some(known) = document.known {
                known.marks.submitters.borrow_mut().insert(id);
            }
            let Some(form) = spook_dom::forms::owner(document, id) else { return false };
            let mut defaults = document.default_buttons.borrow_mut();
            let button =
                defaults.entry(form).or_insert_with(|| spook_dom::forms::default_button(document, form));
            *button == Some(id)
        }
        State::Indeterminate => {
            if is_button("radio") {
                if let Some(known) = document.known {
                    known.marks.validity_groups.borrow_mut().insert(id);
                }
                return spook_dom::forms::radio::indeterminate(document, id);
            }
            (is_button("checkbox") && element.extra.as_ref().is_some_and(|e| e.indeterminate))
                || (is_one(&["progress"]) && element.attr("value").is_none())
        }
        State::Enabled => element.can_be_disabled() && !document.is_disabled(id),
        State::Disabled => element.can_be_disabled() && document.is_disabled(id),
        State::PlaceholderShown => {
            element.is_text_control()
                && element.attr("placeholder").is_some()
                && document.control_value(id).is_empty()
        }
        State::ReadWrite => is_read_write(),
        State::ReadOnly => !is_read_write(),
        // What cannot be required at all is neither.
        State::Required | State::Optional => {
            is_one(&["input", "select", "textarea"])
                && spook_dom::forms::can_be_required(element)
                && element.attr("required").is_some() == (state == State::Required)
        }
        State::Valid | State::Invalid | State::UserValid | State::UserInvalid => {
            if !is_html || !(element.can_be_disabled() || element.is_html("form")) {
                return false;
            }
            if matches!(state, State::UserValid | State::UserInvalid)
                && !element.extra.as_ref().is_some_and(|e| e.user_validity)
            {
                return false;
            }
            if let Some(known) = document.known
                && (is_one(&["form", "fieldset"]) || is_button("radio"))
            {
                known.marks.validity_groups.borrow_mut().insert(id);
            }
            let mut cache = document.validity.borrow_mut();
            let valid = cache.entry(id).or_insert_with(|| (document.document.validity)(document, id));
            *valid == Some(matches!(state, State::Valid | State::UserValid))
        }
        State::InRange | State::OutOfRange => {
            element.is_html("input") && (document.in_range)(document, id) == Some(state == State::InRange)
        }
        State::Defined => {
            !is_html
                || !(is_custom_element_name(&element.name) || element.is_value().is_some())
                || element.extra.as_ref().is_some_and(|e| e.defined)
        }
        State::PopoverOpen => element.extra.as_ref().is_some_and(|e| e.popover_open),
        State::Modal => element.extra.as_ref().is_some_and(|e| e.modal),
        State::Fullscreen => element.extra.as_ref().is_some_and(|e| e.fullscreen),
        State::Open => {
            is_one(&["details", "dialog"]) && element.attr("open").is_some() || element.is_picker_open()
        }
        State::Playing
        | State::Paused
        | State::Seeking
        | State::Muted
        | State::Buffering
        | State::Stalled => {
            let media = element.media_state();
            let is_so = match state {
                State::Playing => media.plays,
                State::Paused => !media.plays,
                State::Seeking => media.is_seeking,
                State::Muted => media.is_muted,
                State::Buffering => media.is_buffering,
                _ => media.is_stalled,
            };
            is_so && is_one(&["audio", "video"])
        }
        State::Scope => document.scope.get().map_or_else(|| is_root(document, id), |scope| scope == id),
    }
}

#[test]
fn language_uses_the_xml_namespace() {
    use spook_dom::{Attribute, Element, Namespace};
    let mut p = Element::new("p", vec![Attribute::new("xml:lang", "en")]);
    assert_eq!(p.declared_language(), None);
    p.attributes.push(Attribute::new("lang", "nl"));
    assert_eq!(p.declared_language(), Some("nl"));
    let xml = Attribute { namespace: Some(Namespace::XML.into()), ..Attribute::new("xml:lang", "tr") };
    p.attributes.push(xml);
    assert_eq!(p.declared_language(), Some("tr"));
}

/// Whether a language is in a range:
/// <https://drafts.csswg.org/selectors/#lang-pseudo>
pub(crate) fn speaks(language: &str, range: &str) -> bool {
    if language.is_empty() || range.is_empty() {
        return language.is_empty() && range.is_empty();
    }
    let mut tags = language.split('-');
    let mut wanted = range.split('-');
    let (first, tag) = (wanted.next(), tags.next());
    if first != tag && first != Some("*") {
        return false;
    }
    // Tags in between do not matter, unless they start an extension.
    wanted.all(|wanted| {
        wanted == "*"
            || tags.by_ref().take_while(|tag| *tag == wanted || tag.len() > 1).any(|tag| tag == wanted)
    })
}

/// Counts the steps that matching takes, in tests of this crate.
pub(crate) mod work {
    #[cfg(test)]
    thread_local! {
        pub static STEPS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
        pub static EXTRAS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
        pub static COMPUTED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    }

    #[inline(always)]
    pub fn step() {
        #[cfg(test)]
        STEPS.set(STEPS.get() + 1);
    }

    /// Counts work that plain pages should not cause.
    #[inline(always)]
    pub fn extra() {
        #[cfg(test)]
        EXTRAS.set(EXTRAS.get() + 1);
    }

    /// Counts elements whose style is worked out rather than shared.
    #[inline(always)]
    pub fn compute() {
        #[cfg(test)]
        COMPUTED.set(COMPUTED.get() + 1);
    }
}

#[cfg(test)]
mod tests {
    use super::work::{COMPUTED, EXTRAS, STEPS};
    use crate::{StyleEngine, StyleInput, Styles, Viewport, parse_stylesheet};
    use spook_dom::Interaction;
    use std::rc::Rc;

    /// How many steps it takes to find the styles of a document.
    fn steps(css: &str, html: &str) -> u64 {
        let document = spook_html::parse(html);
        let engine = StyleEngine::new([parse_stylesheet(css).into()]);
        STEPS.set(0);
        engine
            .style(&document, (document.root(), None), Viewport::screen(800.0, 600.0), &|font, _| font.size);
        STEPS.get()
    }

    /// Whether twice as much takes about twice as many steps.
    fn is_linear(steps: impl Fn(usize) -> u64, size: usize) {
        let (once, twice) = (steps(size), steps(size * 2));
        assert!(once >= size as u64 && twice < once * 5 / 2, "{once} steps, then {twice}");
    }

    #[test]
    fn attributes_are_looked_up_without_the_rest() {
        let html = "<ul data-id=1><li data-id=1 class=a TITLE=X><li data-id=12 lang=en-us><li><input type=Text>\
            <svg viewBox='0 0 1 1' data-id=1 xlink:href='#a'></svg></ul>";
        let document = spook_html::parse(html);
        let tree = crate::SelectorTree::scoped(&document, document.root());
        let selectors = [
            "[data-id='1']",
            "li[data-id='1']",
            "LI.a[DATA-ID='1'][title]",
            "[data-id^='1']",
            "[lang|=en]",
            "[title=x]",
            "[title=x i]",
            "[type=text]",
            "[viewBox]",
            "[viewbox]",
            "[*|href]",
            "[href]",
        ];
        for css in selectors {
            let list = crate::parse_selector_list(css).unwrap();
            let all = || document.descendants(document.root()).elements();
            let slow: Vec<_> = all().map(|(id, _)| id).filter(|id| list.matches(&tree, *id)).collect();
            STEPS.set(0);
            let plain = list.plain().expect(css);
            let found: Vec<_> = all().filter(|(_, e)| plain.matches(e)).map(|(id, _)| id).collect();
            assert_eq!((found, STEPS.get()), (slow, 0), "{css}");
        }
        assert!(crate::parse_selector_list("ul [data-id='1']").unwrap().plain().is_none());
        assert!(crate::parse_selector_list("[data-id='1']:first-child").unwrap().plain().is_none());
    }

    #[test]
    fn has_is_not_quadratic() {
        let css = "b:has(i):has(~ b, u) i:has(b b ~ u):nth-child(odd of :has(b)){color:green}".repeat(3);
        let html = |size| format!("<p></p>{}{}", "<b><i>".repeat(size), "</i><u>".repeat(size));
        is_linear(|size| steps(&css, &html(size)), 1000);
    }

    #[test]
    fn scopes_in_scopes_are_not_exponential() {
        let html = format!("{}<p>", "<div>".repeat(100));
        let css = |depth| {
            let (rules, ends) = ("@scope (*) to (.x) { ".repeat(depth), "}".repeat(depth));
            format!("{rules} :scope * {{ color: red }} {ends}")
        };
        is_linear(|depth| steps(&css(depth), &html), 10);
    }

    /// How many steps it takes when the mouse moves from the first paragraph,
    /// which is in a list with many other elements, to the second.
    fn steps_of_a_move(css: &str) -> u64 {
        let html = format!("<div>{}<p class=a></div><p class=a>", "<i class=b><b></b></i>".repeat(1000));
        steps_between(css, &html, "p")
    }

    /// How many steps it takes when the mouse moves to the last of the elements
    /// with a name from the one before.
    fn steps_between(css: &str, html: &str, name: &str) -> u64 {
        let mut document = spook_html::parse(html);
        let engine = Rc::new(StyleEngine::new([parse_stylesheet(css).into()]));
        let mut styles = Styles::default();
        let texts: Vec<_> = document
            .descendants(document.root())
            .filter(|id| document.element(*id).is_some_and(|element| element.name == name))
            .collect();
        for text in texts {
            document.set_interaction(Interaction { hovered: Some(text), ..Interaction::default() });
            STEPS.set(0);
            EXTRAS.set(0);
            styles.update(&StyleInput {
                engine: &engine,
                document: &document,
                root: document.root(),
                container: None,
                viewport: Viewport::screen(800.0, 600.0),
                units: &|font, _| font.size,
                fonts: 0,
            });
        }
        STEPS.get()
    }

    #[test]
    fn only_rules_for_an_element_matter_when_the_mouse_moves() {
        let css = ".a:hover .b{color:red} .c:is(:hover,:focus) .b{color:red} .a:has(.b:hover) .b{color:red}";
        let steps = steps_of_a_move(css);
        assert!(steps < 50, "{steps} steps");
        let steps = steps_of_a_move("div:hover .b{color:red}");
        assert!(steps >= 1000, "{steps} steps");
    }

    #[test]
    fn highlights_do_not_go_through_the_same_rules_for_each_ancestor() {
        let paint = |css: &str| {
            let document = spook_html::parse(&format!("{}<p>text", "<div>".repeat(50)));
            let engine = Rc::new(StyleEngine::new([parse_stylesheet(css).into()]));
            let mut styles = Styles::default();
            styles.update(&StyleInput {
                engine: &engine,
                document: &document,
                root: document.root(),
                container: None,
                viewport: Viewport::screen(800.0, 600.0),
                units: &|font, _| font.size,
                fonts: 0,
            });
            let is_text = |id: &spook_dom::NodeId| document.element(*id).is_some_and(|e| e.name == "p");
            let text = document.descendants(document.root()).find(is_text).unwrap();
            EXTRAS.set(0);
            let paint = styles.highlight_paint(&document, text, None, &|font, _| font.size).unwrap();
            (EXTRAS.get(), paint.background.map(|color| color.r), paint.ink.map(|color| color.g))
        };
        assert_eq!(paint("::selection{background:#100000;color:#002000}"), (1, Some(16), Some(32)));
        // What others say around it still counts.
        let css = "::selection{color:#002000} div::selection{background:#100000;color:#003000}";
        assert_eq!(paint(css), (2, Some(16), Some(32)));
    }

    /// Pages can have a form for each of many things.
    #[test]
    fn typing_only_checks_the_groups_that_a_field_is_in() {
        use spook_dom::{Document, NodeId};
        thread_local! {
            static ASKED: std::cell::RefCell<Vec<NodeId>> = const { std::cell::RefCell::new(Vec::new()) };
        }
        fn validity(document: &Document, id: NodeId) -> Option<bool> {
            ASKED.with_borrow_mut(|asked| asked.push(id));
            let is_wrong = |node: NodeId| {
                let extra = document.element(node).and_then(|element| element.extra.as_ref());
                extra.is_some_and(|extra| extra.value.as_deref() == Some("wrong"))
            };
            let is_own = |node: NodeId| spook_dom::forms::owner(document, node) == Some(id);
            let is_form = document.element(id)?.is_html("form");
            Some(match is_form {
                true => !document.descendants(document.root()).any(|node| is_own(node) && is_wrong(node)),
                false => !document.descendants(id).any(is_wrong),
            })
        }
        let others = "<form><fieldset><input></fieldset></form>".repeat(50);
        let html = format!(
            "<!doctype html>{others}<form id=own><fieldset id=set><input id=in></fieldset></form>
            <input id=out form=own>{others}"
        );
        let mut document = spook_html::parse(&html);
        document.validity = validity;
        let find = |document: &Document, id| document.element_by_id(document.root(), id).unwrap();
        // A fieldset does not get the color of its form.
        let css = "fieldset { color: #000000 } form:invalid, fieldset:invalid { color: #100000 }";
        let engine = Rc::new(StyleEngine::new([parse_stylesheet(css).into()]));
        let mut styles = Styles::default();
        let mut update = |document: &Document| {
            ASKED.with_borrow_mut(Vec::clear);
            styles.update(&StyleInput {
                engine: &engine,
                document,
                root: document.root(),
                container: None,
                viewport: Viewport::screen(800.0, 600.0),
                units: &|font, _| font.size,
                fonts: 0,
            });
            let is_red = |id| styles.map().get(&find(document, id)).unwrap().color.r == 16;
            (ASKED.with_borrow(Vec::clone), [is_red("own"), is_red("set")])
        };
        let (asked, are_red) = update(&document);
        assert!(asked.len() >= 200 && are_red == [false; 2], "{}", asked.len());
        for (field, value, expected) in [
            ("in", "wrong", [true, true]),
            ("in", "right", [false, false]),
            ("out", "wrong", [true, false]),
            ("out", "right", [false, false]),
        ] {
            let node = find(&document, field);
            document.element_mut(node).unwrap().extra_mut().value = Some(value.to_owned());
            let (asked, are_red) = update(&document);
            assert_eq!(are_red, expected, "{field} {value}");
            let groups = [find(&document, "own"), find(&document, "set")];
            assert!(asked.iter().all(|node| groups.contains(node)), "{field} {value}: {}", asked.len());
        }
    }

    #[test]
    fn elements_with_equal_attributes_share_a_style() {
        use crate::{LengthPercentage, Size};
        let computed = |row: &str, count: usize| {
            COMPUTED.set(0);
            steps("li{color:red} path{stroke:blue}", &format!("<ul>{}</ul>", row.repeat(count)));
            COMPUTED.get()
        };
        for row in [
            "<li style='margin:1px'><b>a</b>",
            "<li><svg width=10 height=10 fill=red><g fill=blue><path d='M0 0h1' /></g></svg>",
            "<li><svg style='width:3px'><path d='M0 0h1' transform='scale(2)' /></svg><i>a</i>",
        ] {
            assert_eq!(computed(row, 2), computed(row, 50), "{row}");
        }
        // Whatever makes a difference counts.
        let html = "<svg width=10></svg><svg width=20></svg><svg width=10 style='width:30px'></svg>
            <svg width=10><svg width=10></svg></svg><p style='width:40px'></p><p style='width:50px'></p>";
        let document = spook_html::parse(html);
        let engine = StyleEngine::new([]);
        let styles =
            engine.style(&document, (document.root(), None), Viewport::screen(800.0, 600.0), &|font, _| {
                font.size
            });
        let widths: Vec<_> = document
            .descendants(document.root())
            .filter(|id| document.element(*id).is_some_and(|e| matches!(&*e.name, "svg" | "p")))
            .map(|id| styles.get(&id).unwrap().width.clone())
            .collect();
        let fixed = |width| Size::Fixed(LengthPercentage::Px(width));
        let expected = [10.0, 20.0, 30.0, 10.0].map(fixed);
        assert_eq!(widths[..4], expected);
        assert_ne!(widths[4], fixed(10.0));
        assert_eq!(widths[5..], [40.0, 50.0].map(fixed));
    }

    #[test]
    fn styles_that_no_element_has_any_more_go() {
        let mut document = spook_html::parse("<p style='width:0'><b>a</b></p><p style='top:0'>b</p>");
        let engine = Rc::new(StyleEngine::new([parse_stylesheet("b{color:red}").into()]));
        let mut styles = Styles::default();
        let rows: Vec<_> = document
            .descendants(document.root())
            .filter(|id| document.element(*id).is_some_and(|e| matches!(&*e.name, "p" | "b")))
            .collect();
        let mut seen = Vec::new();
        for step in 0..5000 {
            let moved = document.element_mut(rows[0]).unwrap();
            let style = moved.attributes.iter_mut().find(|attribute| attribute.name == "style").unwrap();
            style.value = format!("width:{step}px");
            styles.update(&StyleInput {
                engine: &engine,
                document: &document,
                root: document.root(),
                container: None,
                viewport: Viewport::screen(800.0, 600.0),
                units: &|font, _| font.size,
                fonts: 0,
            });
            seen.push(Rc::downgrade(styles.map().get(&rows[0]).unwrap()));
        }
        let left = seen.iter().filter(|style| style.strong_count() > 0).count();
        assert!((1..=1100).contains(&left), "{left} styles");
        assert!(rows.iter().all(|id| styles.map().get(id).is_some()));
    }

    #[test]
    fn rows_that_leave_together_are_looked_for_once() {
        let extras = |count: usize| {
            let rows: String = (0..count).map(|index| format!("<li id=r{index} class=c{index}>")).collect();
            let mut document = spook_html::parse(&format!("<ul>{rows}</ul>"));
            // All rows have names that some rule asks for.
            let names: String =
                (0..count).map(|index| format!("#r{index}{{top:0}} .c{index}{{top:0}}")).collect();
            let css = format!("{names} ul:has(li){{color:#100000}}");
            let engine = Rc::new(StyleEngine::new([parse_stylesheet(&css).into()]));
            let mut styles = Styles::default();
            let mut red = |document: &spook_dom::Document, list| {
                EXTRAS.set(0);
                styles.update(&StyleInput {
                    engine: &engine,
                    document,
                    root: document.root(),
                    container: None,
                    viewport: Viewport::screen(800.0, 600.0),
                    units: &|font, _| font.size,
                    fonts: 0,
                });
                (styles.map().get(&list).unwrap().color.r, EXTRAS.get())
            };
            let is_list = |id: &spook_dom::NodeId| document.element(*id).is_some_and(|e| e.name == "ul");
            let list = document.descendants(document.root()).find(is_list).unwrap();
            assert_eq!(red(&document, list).0, 16);
            for row in document.children(list).collect::<Vec<_>>() {
                document.detach(row);
            }
            let (red, extras) = red(&document, list);
            assert_eq!(red, 0);
            extras
        };
        is_linear(extras, 100);
    }

    #[test]
    fn a_window_that_is_dragged_matches_nothing_again() {
        use crate::{LengthPercentage, Size};
        let document = spook_html::parse(&format!("<div>{}</div>", "<p class=a>x</p>".repeat(20)));
        let css = "div .a{width:50vw} @media (max-width:500px){div .a{color:#100000}}";
        let engine = Rc::new(StyleEngine::new([parse_stylesheet(css).into()]));
        let mut styles = Styles::default();
        let is_text = |id: &spook_dom::NodeId| document.element(*id).is_some_and(|e| e.name == "p");
        let text = document.descendants(document.root()).find(is_text).unwrap();
        for (width, matches, red) in
            [(800.0, true, 0), (700.0, false, 0), (400.0, true, 16), (300.0, false, 16), (600.0, true, 0)]
        {
            STEPS.set(0);
            styles.update(&StyleInput {
                engine: &engine,
                document: &document,
                root: document.root(),
                container: None,
                viewport: Viewport::screen(width, 600.0),
                units: &|font, _| font.size,
                fonts: 0,
            });
            assert_eq!(STEPS.get() > 0, matches, "{width}");
            let style = styles.map().get(&text).unwrap();
            assert_eq!(style.color.r, red, "{width}");
            assert_eq!(style.width, Size::Fixed(LengthPercentage::Px(width / 2.0)), "{width}");
        }
    }

    /// How much a document takes that plain ones do not.
    fn extras(css: &str, html: &str) -> u64 {
        EXTRAS.set(0);
        steps(css, html);
        EXTRAS.get()
    }

    #[test]
    fn properties_only_look_for_cycles_if_there_are_any() {
        let html = "<div><p>a</div>";
        assert_eq!(extras("p{--a:1px;--b:var(--a);--c:var(--b);top:var(--c)}", html), 0);
        // The last one is on its own, and gets its fallback.
        let css = "p{--a:var(--b);--b:var(--a);--c:var(--a,1px)}";
        assert!(extras(css, html) > 0);
    }

    #[test]
    fn pictures_are_only_copied_to_pass_something_on() {
        let html = "<div><p>a</div>";
        assert_eq!(extras("p{background:url(a.png)}", html), 0);
        for css in
            ["background:url(a.svg);link-parameters:param(color)", "background:url('a.svg' param(color))"]
        {
            assert!(extras(&format!("p{{{css}}}"), html) > 0, "{css}");
        }
    }

    #[test]
    fn pseudo_elements_without_content_take_nothing() {
        let html = "<div><p>a</div>";
        assert_eq!(extras("*,::before,::after{box-sizing:border-box}", html), 0);
        assert!(extras("*,::before,::after{content:'x'}", html) > 0);
    }

    #[test]
    fn only_parts_look_for_their_hosts() {
        let html = |inside| format!("<x-a><template shadowrootmode=open><b>{inside}</b></template></x-a>");
        let css = "x-a::part(p){color:red}";
        assert_eq!(extras(css, &html("<i>x</i>")), 0);
        assert!(extras(css, &html("<i part=p>x</i>")) > 0);
    }

    #[test]
    fn options_that_change_together_look_at_their_list_once() {
        let extras = |count: usize| {
            let mut document = spook_html::parse(&format!("<select multiple>{}", "<option>a".repeat(count)));
            let engine = Rc::new(StyleEngine::new([parse_stylesheet("option:checked{color:red}").into()]));
            let mut styles = Styles::default();
            let mut update = |document: &spook_dom::Document| {
                EXTRAS.set(0);
                styles.update(&StyleInput {
                    engine: &engine,
                    document,
                    root: document.root(),
                    container: None,
                    viewport: Viewport::screen(800.0, 600.0),
                    units: &|font, _| font.size,
                    fonts: 0,
                });
            };
            update(&document);
            let options: Vec<_> = document
                .descendants(document.root())
                .filter(|id| document.element(*id).is_some_and(|element| element.name == "option"))
                .collect();
            for option in options {
                let attribute = spook_dom::Attribute::new("selected", "");
                document.element_mut(option).unwrap().attributes.push(attribute);
            }
            update(&document);
            EXTRAS.get()
        };
        is_linear(extras, 100);
    }

    /// Scripts fill tables with stripes, and lists that go on forever.
    #[test]
    fn rows_that_come_and_go_together_look_at_each_other_once() {
        let css = "li:nth-child(even){color:#100000} li:nth-last-child(3){color:#200000}";
        let extras = |count: usize| {
            let mut document = spook_html::parse(&format!("<ul>{}", "<li>a</li>".repeat(count)));
            let engine = Rc::new(StyleEngine::new([parse_stylesheet(css).into()]));
            let mut styles = Styles::default();
            let mut update = |document: &spook_dom::Document| {
                EXTRAS.set(0);
                styles.update(&StyleInput {
                    engine: &engine,
                    document,
                    root: document.root(),
                    container: None,
                    viewport: Viewport::screen(800.0, 600.0),
                    units: &|font, _| font.size,
                    fonts: 0,
                });
                let is_row = |id: &spook_dom::NodeId| document.element(*id).is_some_and(|e| e.name == "li");
                let rows: Vec<_> = document.descendants(document.root()).filter(is_row).collect();
                for (index, row) in rows.iter().enumerate() {
                    let red = match index {
                        _ if index + 3 == rows.len() => 32,
                        _ if index % 2 == 1 => 16,
                        _ => 0,
                    };
                    assert_eq!(styles.map().get(row).unwrap().color.r, red, "{index} of {}", rows.len());
                }
                (EXTRAS.get(), rows)
            };
            let (_, rows) = update(&document);
            let list = document.parent(rows[0]).unwrap();
            for _ in 0..count + 1 {
                let row = document.create_element("li", Vec::new());
                document.append(list, row);
            }
            let (came, _) = update(&document);
            for row in &rows[..count - 1] {
                document.detach(*row);
            }
            came + update(&document).0
        };
        is_linear(extras, 100);
    }

    #[test]
    fn our_rules_for_lists_do_not_matter_when_the_mouse_moves() {
        let extras = |css| {
            steps_of_a_move(css);
            EXTRAS.get()
        };
        assert_eq!(extras("select:hover{color:red}"), 0);
        for css in ["p:hover{color:red}", ":hover{color:red}", "div:has(:hover){color:red}"] {
            assert!(extras(css) > 0, "{css}");
        }
    }

    /// Our rules for lists that pages can style cost nothing in other documents.
    #[test]
    fn plain_selects_do_not_care_about_the_mouse() {
        let html = "<select><option>a<option>b</select><select><option>c</select>";
        let styled = "select{appearance:base-select}";
        for name in ["select", "option"] {
            for css in ["", "::picker(select){appearance:base-select}", "p{appearance:base-select}"] {
                assert_eq!(steps_between(css, html, name), 0, "{name} {css}");
            }
            assert!(steps_between(styled, html, name) > 0, "{name}");
        }
        assert!(steps("", html) < steps(styled, html));
    }
}
