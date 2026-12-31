//! What roles, names and states are worked out from.

use crate::{Role, Shown};
use spook_css::{CounterStyles, Display, StyleMap};
use spook_dom::{Document, Element, NodeId};
use spook_layout::Spoken;
use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet};

/// Elements further inside than this do not show, so nobody hears of them.
pub(crate) const MAX_DEPTH: usize = 512;

/// What only the page around a document knows.
pub trait Host {
    /// Whether an element can have the focus, as long as it shows and is not
    /// disabled.
    fn takes_focus(&self, node: NodeId) -> bool;

    /// Whether nothing of an element shows because of where it is, whatever its
    /// style says about what is in it.
    fn hides(&self, _node: NodeId) -> bool {
        false
    }

    /// The elements that an attribute names, or that a script gave for it.
    /// `None` if there is no such attribute.
    fn linked(&self, node: NodeId, attribute: &str) -> Option<Vec<NodeId>>;

    /// The control that a `<label>` is for.
    fn labeled(&self, label: NodeId) -> Option<NodeId>;

    /// What a form control holds, as its form would send it.
    fn value(&self, node: NodeId) -> String;

    /// What a custom element says about itself, by the name of an attribute.
    fn default_of(&self, _node: NodeId, _attribute: &str) -> Option<String> {
        None
    }

    /// Where the document is from.
    fn address(&self) -> String {
        String::new()
    }

    /// The document that an element shows, such as a frame.
    fn document_in(&self, _node: NodeId) -> Option<NodeId> {
        None
    }

    /// Where an element is in the document, however far that is scrolled: `x`,
    /// `y`, width and height. The document itself is as large as its window.
    fn area(&self, _node: NodeId) -> Option<[f32; 4]> {
        None
    }

    /// The lines of a text or a field, in the order of the text.
    fn lines(&self, _node: NodeId) -> Vec<Shown> {
        Vec::new()
    }

    /// How far the document is scrolled.
    fn scroll(&self) -> [f32; 2] {
        [0.0; 2]
    }

    /// Where the selection starts and ends, in nodes and UTF-16 units or
    /// children. That is the same if it only is a caret.
    fn selection(&self) -> Option<[(NodeId, u32); 2]> {
        None
    }
}

/// A document with its styles.
#[derive(Clone, Copy)]
pub struct Source<'a> {
    pub document: &'a Document,
    /// The document node.
    pub root: NodeId,
    pub styles: &'a StyleMap,
    pub counter_styles: &'a CounterStyles,
    pub host: &'a dyn Host,
}

/// Whether something is there for screen readers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Showing {
    Yes,
    /// It is not, but elements in it may be.
    Invisible,
    No,
}

/// Elements that `aria-owns` moved elsewhere.
#[derive(Default)]
struct Moved {
    owners: HashMap<NodeId, NodeId>,
    owned: HashMap<NodeId, Vec<NodeId>>,
}

/// Works out roles, names and states of a document that stays as it is
/// meanwhile, and remembers what it needs several times.
pub struct Reader<'a> {
    pub(crate) source: Source<'a>,
    spoken: OnceCell<Spoken>,
    labels: OnceCell<HashMap<NodeId, Vec<NodeId>>>,
    moved: OnceCell<Moved>,
    /// `None` while the role is worked out, as that can depend on itself.
    pub(crate) roles: RefCell<HashMap<NodeId, Option<Role>>>,
}

impl<'a> Reader<'a> {
    pub fn new(source: Source<'a>) -> Self {
        Self {
            source,
            spoken: OnceCell::new(),
            labels: OnceCell::new(),
            moved: OnceCell::new(),
            roles: RefCell::default(),
        }
    }

    pub(crate) fn element(&self, node: NodeId) -> Option<&'a Element> {
        self.source.document.element(node)
    }

    /// An attribute, or what a custom element says in place of it.
    pub(crate) fn attribute(&self, node: NodeId, name: &str) -> Option<String> {
        let own = self.element(node)?.attr(name).map(str::to_owned);
        own.or_else(|| self.source.host.default_of(node, name))
    }

    /// The same without spaces around it, if there is anything left.
    pub(crate) fn words(&self, node: NodeId, name: &str) -> Option<String> {
        let text = self.attribute(node, name)?;
        let text = text.trim();
        (!text.is_empty()).then(|| text.to_owned())
    }

    pub(crate) fn is_html(&self, node: NodeId, name: &str) -> bool {
        self.element(node).is_some_and(|element| element.is_html(name))
    }

    /// The first child of that name.
    pub(crate) fn child_named(&self, node: NodeId, name: &str) -> Option<NodeId> {
        self.source.document.children(node).find(|child| self.is_html(*child, name))
    }

    /// What style sheets add to elements.
    pub(crate) fn spoken(&self) -> &Spoken {
        let Source { document, root, styles, counter_styles, .. } = self.source;
        self.spoken.get_or_init(|| spook_layout::spoken(document, root, styles, counter_styles))
    }

    /// The `<label>` elements of a control, in order.
    pub(crate) fn labels(&self, control: NodeId) -> &[NodeId] {
        let Source { document, root, host, .. } = self.source;
        let labels = self.labels.get_or_init(|| {
            let mut found: HashMap<NodeId, Vec<NodeId>> = HashMap::new();
            for node in document.shadow_including_descendants(root) {
                if self.is_html(node, "label")
                    && let Some(control) = host.labeled(node)
                {
                    found.entry(control).or_default().push(node);
                }
            }
            found
        });
        labels.get(&control).map_or(&[], |labels| labels)
    }

    /// Whether style sheets keep an element out of the page.
    pub(crate) fn has_no_box(&self, node: NodeId) -> bool {
        let style = self.source.styles.get(&node);
        // What an `<area>` is for shows in the picture.
        style.is_none_or(|style| style.display == Display::None) && !self.is_html(node, "area")
    }

    /// Whether an element itself is there, wherever it is.
    pub(crate) fn showing(&self, node: NodeId) -> Showing {
        let Some(element) = self.element(node) else { return Showing::Yes };
        if self.has_no_box(node)
            || self.source.host.hides(node)
            || element.attr("aria-hidden").is_some_and(|v| v.eq_ignore_ascii_case("true"))
        {
            return Showing::No;
        }
        let is_visible = self.source.styles.get(&node).is_none_or(|style| style.visible);
        if is_visible { Showing::Yes } else { Showing::Invisible }
    }

    /// Whether what is in an element does not show for now.
    pub(crate) fn skips_content(&self, node: NodeId) -> bool {
        self.source.styles.get(&node).is_some_and(|style| style.skips_content())
    }

    /// Whether a child does not show because this is a closed `<details>`.
    pub(crate) fn folds_away(&self, node: NodeId, child: NodeId) -> bool {
        let Source { document, styles, .. } = self.source;
        styles.get(&node).is_some_and(|style| style.folds_away(document, child))
    }

    /// Whether something is not there for screen readers because of itself or
    /// what it is in.
    pub(crate) fn is_hidden(&self, node: NodeId) -> bool {
        if self.element(node).is_some() && self.showing(node) != Showing::Yes {
            return true;
        }
        let mut next = node;
        while let Some(around) = self.parent(next) {
            let skips = self.skips_content(around) || self.folds_away(around, next);
            if skips || self.showing(around) == Showing::No {
                return true;
            }
            next = around;
        }
        next != self.source.root
    }

    fn moved(&self) -> &Moved {
        let Source { document, root, host, .. } = self.source;
        self.moved.get_or_init(|| {
            let mut found = Moved::default();
            let mut next = vec![root];
            let mut owners = Vec::new();
            while let Some(node) = next.pop() {
                if self.showing(node) == Showing::No {
                    continue;
                }
                if self.element(node).is_some_and(|element| element.attr("aria-owns").is_some()) {
                    owners.push(node);
                }
                let first = next.len();
                let is_there =
                    |child: &NodeId| self.element(*child).is_some() && !self.folds_away(node, *child);
                next.extend(document.flat_children(node).filter(is_there));
                next[first..].reverse();
            }
            for owner in owners {
                for node in host.linked(owner, "aria-owns").unwrap_or_default() {
                    let around = |node: &NodeId| {
                        found.owners.get(node).copied().or_else(|| document.flat_parent(*node))
                    };
                    let is_around = std::iter::successors(Some(owner), around).any(|around| around == node);
                    // Something stays hidden wherever it is said to be.
                    let mut before = document.flat_ancestors(node).filter(|n| self.element(*n).is_some());
                    let is_hidden = before.any(|around| self.has_no_box(around))
                        || self.source.styles.is_skipped(document, node);
                    if !is_around && !found.owners.contains_key(&node) && !is_hidden {
                        found.owners.insert(node, owner);
                        found.owned.entry(owner).or_default().push(node);
                    }
                }
            }
            found
        })
    }

    /// What something is in, unless `aria-owns` moved it.
    pub(crate) fn parent(&self, node: NodeId) -> Option<NodeId> {
        self.moved().owners.get(&node).copied().or_else(|| self.source.document.flat_parent(node))
    }

    /// What is around something, the innermost first.
    pub(crate) fn ancestors(&self, node: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        std::iter::successors(self.parent(node), |node| self.parent(*node))
    }

    /// What is in something, in the order that it is read.
    pub(crate) fn children(&self, node: NodeId) -> Vec<NodeId> {
        // What is in these is only for those who cannot show them.
        const CLOSED: [&str; 6] = ["audio", "embed", "iframe", "input", "textarea", "video"];
        if self.element(node).is_some_and(|e| CLOSED.iter().any(|name| e.is_html(name))) {
            return Vec::new();
        }
        let moved = self.moved();
        let own = self.source.document.flat_children(node).filter(|child| !moved.owners.contains_key(child));
        own.chain(moved.owned.get(&node).into_iter().flatten().copied()).collect()
    }

    /// Whether the user can give something the focus.
    pub(crate) fn is_focusable(&self, node: NodeId) -> bool {
        let Source { document, host, .. } = self.source;
        self.element(node).is_some() && host.takes_focus(node) && !document.is_disabled(node)
    }

    /// The elements that an attribute names, each of them once.
    pub(crate) fn linked(&self, node: NodeId, attribute: &str) -> Vec<NodeId> {
        let mut seen = HashSet::new();
        let linked = self.source.host.linked(node, attribute).unwrap_or_default();
        linked.into_iter().filter(|node| seen.insert(*node)).collect()
    }
}
