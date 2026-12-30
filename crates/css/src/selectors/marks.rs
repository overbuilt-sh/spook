//! What selectors looked at to find out whether they match. When that changes,
//! they may match other elements.

use crate::hash::{FastMap, FastSet};
use spook_dom::NodeId;
use std::cell::{Cell, RefCell};

use super::{Combinator, Selector};

/// What about the children of an element mattered, or about an element itself.
pub mod mark {
    /// Which ones come right before others.
    pub const ADJACENT: u8 = 1;
    /// Which ones come anywhere before others.
    pub const PREVIOUS: u8 = 2;
    /// Which ones come after others.
    pub const NEXT: u8 = 4;
    pub const FIRST: u8 = 8;
    pub const LAST: u8 = 16;
    /// Whether anything is in this one.
    pub const EMPTY: u8 = 32;
    /// It mattered for elements inside of those children.
    pub const INSIDE: u8 = 64;
    /// It mattered for others near them.
    pub const AROUND: u8 = 128;
}

/// What is inside of a `:has()`, one of its selectors.
pub type Relative = (Combinator, Selector);

/// Lives as long as the styles of a document.
#[derive(Default)]
pub struct Marks {
    /// By the index of a node.
    children: RefCell<Vec<u8>>,
    /// What each `:has()` was for an element. Selectors stay where they are as
    /// long as their style engine exists.
    has: RefCell<FastMap<NodeId, Vec<Answer>>>,
    /// Only groups whose validity a rule asked about. Their answer can
    /// change when another element changes, even outside their subtree.
    pub(crate) validity_groups: RefCell<FastSet<NodeId>>,
    /// Submitters for which a rule checked :default, including earlier
    /// candidates whose form or position in the tree can change.
    pub(crate) submitters: RefCell<FastSet<NodeId>>,
    pub subject: Cell<Subject>,
}

/// What a `:has()` was, seen from a host or not.
pub type Answer = (*const Relative, Option<NodeId>, bool);

/// The element whose style selectors are matched for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Subject {
    #[default]
    Nobody,
    One(NodeId),
    /// The answer is kept for others.
    Anybody,
}

impl Marks {
    pub fn add(&self, node: NodeId, marks: u8) {
        let mut children = self.children.borrow_mut();
        if children.len() <= node.index() {
            children.resize(node.index() + 1, 0);
        }
        children[node.index()] |= marks;
    }

    pub fn of(&self, node: NodeId) -> u8 {
        self.children.borrow().get(node.index()).copied().unwrap_or(0)
    }

    pub fn clear(&self, node: NodeId) {
        if let Some(marks) = self.children.borrow_mut().get_mut(node.index()) {
            *marks = 0;
        }
        self.has.borrow_mut().remove(&node);
        self.validity_groups.borrow_mut().remove(&node);
        self.submitters.borrow_mut().remove(&node);
    }

    /// What a `:has()` was for an element, seen from each host.
    pub fn answers(&self, node: NodeId, relative: *const Relative) -> Vec<Answer> {
        let has = self.has.borrow();
        let answers = has.get(&node).into_iter().flatten();
        answers.filter(|(other, ..)| std::ptr::eq(*other, relative)).copied().collect()
    }

    /// All elements that some `:has()` was asked about.
    pub fn answered(&self) -> Vec<NodeId> {
        self.has.borrow().keys().copied().collect()
    }

    pub fn note_has(&self, node: NodeId, relative: &Relative, host: Option<NodeId>, is_match: bool) {
        let mut has = self.has.borrow_mut();
        let known = has.entry(node).or_default();
        let relative = std::ptr::from_ref(relative);
        match known.iter_mut().find(|(other, from, _)| (*other, *from) == (relative, host)) {
            Some((.., known)) => *known = is_match,
            None => known.push((relative, host, is_match)),
        }
    }
}
