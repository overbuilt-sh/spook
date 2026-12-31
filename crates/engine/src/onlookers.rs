//! Who sees a picture that moves. It only moves for somebody.

use spook_dom::NodeId;
use std::cell::{Cell, RefCell};

/// More elements than this are not looked for.
const MAX_NODES: usize = 16;

/// How well something can be seen, the best first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Sight {
    #[default]
    Seen,
    /// It may come into view soon.
    Near,
    Away,
}

/// What shows a picture in the last frame of the page.
#[derive(Default)]
pub struct Onlookers {
    is_shown: Cell<bool>,
    nodes: RefCell<Vec<NodeId>>,
    /// Whether something shows it that nobody can look for.
    has_others: Cell<bool>,
    /// Whether it is known what is about to show it.
    is_named: Cell<bool>,
    sight: Cell<Sight>,
}

impl Onlookers {
    /// Notes that the box of an element is about to show it.
    pub fn name(&self, node: NodeId) {
        let mut nodes = self.nodes.borrow_mut();
        let is_known = nodes.contains(&node);
        if !is_known && nodes.len() < MAX_NODES {
            nodes.push(node);
        }
        self.is_named.set(is_known || nodes.last() == Some(&node));
    }

    /// Notes that it is drawn.
    pub fn add(&self) {
        self.is_shown.set(true);
        if !self.is_named.take() {
            self.has_others.set(true);
        }
    }

    pub fn forget(&self) {
        self.is_shown.set(false);
        self.nodes.borrow_mut().clear();
        self.has_others.set(false);
        self.is_named.set(false);
    }

    /// The elements that it matters for how well one can see them.
    pub fn nodes(&self) -> Vec<NodeId> {
        match self.is_shown.get() && !self.has_others.get() {
            true => self.nodes.borrow().clone(),
            false => Vec::new(),
        }
    }

    /// Finds out how well it can be seen. Returns whether that got better.
    pub fn look(&self, sight: impl Fn(NodeId) -> Sight) -> bool {
        let best = match (self.is_shown.get(), self.has_others.get()) {
            (false, _) => Sight::Away,
            (true, true) => Sight::Seen,
            (true, false) => self.nodes.borrow().iter().map(|node| sight(*node)).min().unwrap_or_default(),
        };
        self.sight.replace(best) > best
    }

    /// Whether nobody sees it, and it takes more than a little scrolling to.
    pub fn is_away(&self) -> bool {
        !self.is_shown.get() || self.sight.get() == Sight::Away
    }

    pub fn is_seen(&self) -> bool {
        self.is_shown.get() && self.sight.get() == Sight::Seen
    }
}
