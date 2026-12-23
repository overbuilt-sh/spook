use super::{
    AttributeMatch, AttributeSelector, Combinator, Compound, PseudoClass, Selector, SelectorList, State,
};
use spook_dom::{Document, Element, Namespace, NodeData, NodeId, is_custom_element_name};
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::Deref;
use std::rc::Rc;

/// A document that remembers where elements are among their siblings, and what
/// `:has()` is true for. Selectors have to stay where they are in the meantime.
pub struct Tree<'a> {
    document: &'a Document,
    positions: RefCell<HashMap<(NodeId, bool, Counted), i64>>,
    /// By selector, and the top of the tree.
    having: RefCell<HashMap<(*const Selector, NodeId), Found>>,
    /// What `&` is true for. Rules can be nested in each other so deeply that
    /// finding out again would take forever.
    nesting: RefCell<HashMap<Nested, bool>>,
    /// The element whose shadow tree has the style sheet that a selector is
    /// from. From in there it is not like other elements.
    host: Cell<Option<NodeId>>,
    /// What `:scope` stands for, if not the root element.
    scope: Option<NodeId>,
}

/// The selectors, the element, and the host that they are seen from.
type Nested = (*const SelectorList, NodeId, Option<NodeId>);
type Found = Rc<HashSet<NodeId>>;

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
            having: RefCell::default(),
            nesting: RefCell::default(),
            host: Cell::new(None),
            scope: None,
        }
    }

    /// For looking up elements from a node.
    pub fn scoped(document: &'a Document, node: NodeId) -> Self {
        Self { scope: document.element(node).map(|_| node), ..Self::new(document) }
    }

    /// Matches selectors from the style sheets of an element's shadow tree.
    pub fn seen_from<T>(&self, host: Option<NodeId>, find: impl FnOnce() -> T) -> T {
        let before = self.host.replace(host);
        let found = find();
        self.host.set(before);
        found
    }

    /// The element around one. The top of a shadow tree is in its host.
    fn outer(&self, id: NodeId) -> Option<NodeId> {
        let host = self.host.get();
        if host == Some(id) {
            return None;
        }
        let parent = self.parent(id)?;
        if self.element(parent).is_some() { Some(parent) } else { host.filter(|_| self.host(parent) == host) }
    }

    /// The element before one. A host has nothing next to it.
    fn before_it(&self, id: NodeId) -> Option<NodeId> {
        if self.host.get() == Some(id) { None } else { self.previous_element(id) }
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
            if counts(sibling) {
                if let Some(known) = self.positions.borrow().get(&(sibling, from_end, counted)) {
                    count = *known;
                    break;
                }
                uncounted.push(sibling);
            }
            next = if from_end { self.next_element(sibling) } else { self.previous_element(sibling) };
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
    fn has(&self, id: NodeId, (first, selector): &(Combinator, Selector)) -> bool {
        let is_host = self.host.get() == Some(id);
        let top = self.shadow_root(id).filter(|_| is_host).unwrap_or_else(|| self.root_of(id));
        let key = (std::ptr::from_ref(selector), top);
        if let Some(known) = self.having.borrow().get(&key) {
            return known.contains(&id);
        }
        let all = std::iter::once(top).chain(self.descendants(top));
        let mut found: HashSet<NodeId> =
            all.filter(|id| matches_compound(&selector.subject, self, *id)).collect();
        for (combinator, compound) in &selector.ancestry {
            found = self.before(&found, *combinator);
            found.retain(|id| matches_compound(compound, self, *id));
        }
        let found = self.before(&found, *first);
        let is_found = found.contains(&id);
        self.having.borrow_mut().insert(key, found.into());
        is_found
    }

    /// The elements that have one of these after a combinator.
    fn before(&self, elements: &HashSet<NodeId>, combinator: Combinator) -> HashSet<NodeId> {
        let mut found = HashSet::new();
        for id in elements {
            let mut current = *id;
            while let Some(next) = match combinator {
                Combinator::Descendant | Combinator::Child => self.outer(current),
                Combinator::NextSibling | Combinator::SubsequentSibling => self.before_it(current),
            } {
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
    if document.host.get() == Some(id) {
        return matches_host(compound, document, id);
    }
    let Some(element) = document.element(id) else { return false };
    compound.tag.as_ref().is_none_or(|tag| *named(tag, element) == element.name)
        && compound.ids.iter().all(|i| element.attr("id") == Some(i))
        && compound.classes.iter().all(|c| element.has_class(c))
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

/// From inside its shadow tree, an element has no features of its own:
/// <https://drafts.csswg.org/css-scoping/#host-element-in-tree>
fn matches_host(compound: &Compound, document: &Tree, id: NodeId) -> bool {
    let is_bare = compound.tag.is_none()
        && compound.ids.is_empty()
        && compound.classes.is_empty()
        && compound.attributes.is_empty();
    let outside = |list: &SelectorList, id| document.seen_from(None, || list.matches(document, id));
    is_bare
        && compound.names_host()
        && compound.pseudo_classes.iter().all(|pseudo| match pseudo {
            PseudoClass::Host(None) | PseudoClass::Nesting(None) | PseudoClass::State(State::Scope) => true,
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

fn matches_attribute(selector: &AttributeSelector, element: &Element) -> bool {
    let Some(actual) = element.attr(&named(&selector.name, element)) else { return false };
    let (actual, expected) = if selector.ignore_case {
        (actual.to_ascii_lowercase(), selector.value.to_ascii_lowercase())
    } else {
        (actual.to_owned(), selector.value.clone())
    };
    let expected = expected.as_str();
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
        PseudoClass::Dir(rtl) => document.is_rtl(id) == *rtl,
        PseudoClass::Lang(ranges) => {
            let language = language(document, id).unwrap_or_default().to_ascii_lowercase();
            ranges.iter().any(|range| speaks(&language, range))
        }
        PseudoClass::Root => is_root(document, id),
        PseudoClass::Empty => document
            .children(id)
            .all(|c| document.element(c).is_none() && document.text(c).is_none_or(str::is_empty)),
        PseudoClass::Link => matches!(element.name.as_str(), "a" | "area") && element.attr("href").is_some(),
        PseudoClass::OnlyChild => {
            document.previous_element(id).is_none() && document.next_element(id).is_none()
        }
        PseudoClass::OnlyOfType => {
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
            let position = document.position(id, *from_end, *of_type, of.as_ref());
            let (a, offset) = (i64::from(*a), position - i64::from(*b));
            if a == 0 { offset == 0 } else { offset % a == 0 && offset / a >= 0 }
        }
        PseudoClass::Not(list) => !list.0.iter().any(|s| matches(s, document, id)),
        PseudoClass::Nesting(None) => matches_state(State::Scope, document, id, element),
        PseudoClass::Nesting(Some(list)) => {
            let key = (Rc::as_ptr(list), id, document.host.get());
            let known = document.nesting.borrow().get(&key).copied();
            known.unwrap_or_else(|| {
                let is_match = list.matches(document, id);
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

/// <https://html.spec.whatwg.org/multipage/semantics-other.html#pseudo-classes>
fn matches_state(state: State, document: &Tree, id: NodeId, element: &Element) -> bool {
    let now = document.interaction();
    let around = |inner: Option<NodeId>| inner.is_some_and(|n| document.flat_ancestors(n).any(|n| n == id));
    let is_html = element.namespace == Namespace::Html;
    let is_one = |names: &[&str]| is_html && names.contains(&element.name.as_str());
    let can_be_disabled =
        || is_one(&["button", "input", "select", "textarea", "optgroup", "option", "fieldset"]);
    let is_button = |kind: &str| is_one(&["input"]) && element.input_type() == kind;
    let is_read_write = || {
        if element.is_text_control() {
            return element.attr("readonly").is_none() && !document.is_disabled(id);
        }
        let mut around = std::iter::once(id).chain(document.ancestors(id));
        let editable = around.find_map(|n| document.element(n)?.attr("contenteditable"));
        editable.is_some_and(|v| !v.eq_ignore_ascii_case("false"))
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
        State::Active => around(now.active),
        State::Focus => is_focused(),
        State::FocusVisible => is_focused() && now.focus_visible,
        State::FocusWithin => around(now.focused),
        State::Target => now.target == Some(id),
        State::Checked => {
            ((is_button("checkbox") || is_button("radio")) && element.is_checked())
                || (is_one(&["option"]) && document.is_selected(id))
        }
        State::Indeterminate => {
            (is_button("checkbox") && element.extra.as_ref().is_some_and(|e| e.indeterminate))
                || (is_one(&["progress"]) && element.attr("value").is_none())
        }
        State::Enabled => can_be_disabled() && !document.is_disabled(id),
        State::Disabled => can_be_disabled() && document.is_disabled(id),
        State::PlaceholderShown => {
            element.is_text_control()
                && element.attr("placeholder").is_some()
                && document.control_value(id).is_empty()
        }
        State::ReadWrite => is_read_write(),
        State::ReadOnly => !is_read_write(),
        State::Required => is_one(&["input", "select", "textarea"]) && element.attr("required").is_some(),
        State::Optional => is_one(&["input", "select", "textarea"]) && element.attr("required").is_none(),
        State::Defined => {
            !is_html
                || !(is_custom_element_name(&element.name) || element.attr("is").is_some())
                || element.extra.as_ref().is_some_and(|e| e.defined)
        }
        State::PopoverOpen => element.extra.as_ref().is_some_and(|e| e.popover_open),
        State::Modal => element.extra.as_ref().is_some_and(|e| e.modal),
        State::Open => is_one(&["details", "dialog"]) && element.attr("open").is_some(),
        State::Scope => document.scope.map_or_else(|| is_root(document, id), |scope| scope == id),
    }
}

/// The language of an element's text, which is that of the nearest element
/// that says so: <https://html.spec.whatwg.org/multipage/dom.html#language>
pub fn language(document: &Document, id: NodeId) -> Option<&str> {
    let declared = |id: NodeId| {
        let element = document.element(id)?;
        element.attr("xml:lang").or_else(|| element.attr("lang"))
    };
    std::iter::once(id).chain(document.ancestors(id)).find_map(declared)
}

/// Whether a language is in a range:
/// <https://drafts.csswg.org/selectors/#lang-pseudo>
fn speaks(language: &str, range: &str) -> bool {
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
