//! Finds the boxes of elements in a layout.

use crate::geometry::{self, Placed, Places};
use crate::scroll::{Link, Tree};
use crate::selecting::Texts;
use crate::view::is_checking;
use spook_bindings::Rect;
use spook_css::{ComputedStyle, Viewport};
use spook_dom::{Document, NodeId};
use spook_layout::{Anchored, Fragment, LayoutTree};
use std::cell::{Cell, OnceCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Finding this many single elements is about as much work as finding all.
const MAX_SEARCHES: u32 = 16;

pub struct Laid {
    pub tree: LayoutTree,
    /// What scrolls and sticks in it.
    pub movers: Arc<Tree>,
    /// Whether this is for paper, where nobody scrolls.
    pub is_print: bool,
    /// No other layout has the same.
    pub number: u64,
    places: OnceCell<Places>,
    searches: Cell<u32>,
    /// Only made once somebody selects text.
    texts: OnceCell<Texts>,
}

impl Laid {
    pub fn new(document: &Document, tree: LayoutTree, viewport: Viewport) -> Self {
        static LAST: AtomicU64 = AtomicU64::new(0);
        let number = LAST.fetch_add(1, Ordering::Relaxed) + 1;
        let movers = Arc::new(Tree::new(document, &tree, viewport));
        Self {
            tree,
            movers,
            is_print: viewport.paper.is_some(),
            number,
            places: OnceCell::new(),
            searches: Cell::new(0),
            texts: OnceCell::new(),
        }
    }

    pub fn texts(&self) -> &Texts {
        let find = || self.tree.root.as_ref().map(|root| Texts::of(root, &self.movers));
        self.texts.get_or_init(|| find().unwrap_or_default())
    }

    /// The pieces of the box of an element.
    pub fn places(&self, document: &Document, node: NodeId) -> Vec<Placed> {
        let Some(root) = &self.tree.root else { return Vec::new() };
        if self.places.get().is_none() && self.searches.replace(self.searches.get() + 1) < MAX_SEARCHES {
            let places = geometry::places_of(root, &self.movers, &around(document, node), node);
            if is_checking() {
                let all = geometry::places(root, &self.movers).remove(&node).unwrap_or_default();
                assert_eq!(format!("{places:?}"), format!("{all:?}"), "not all of {node:?} was found");
            }
            return places;
        }
        let places = self.places.get_or_init(|| geometry::places(root, &self.movers));
        places.get(&node).cloned().unwrap_or_default()
    }

    pub fn place(&self, document: &Document, node: NodeId) -> Option<Placed> {
        self.places(document, node).first().copied()
    }

    /// The first piece of the box of each of these elements that has one.
    pub fn first_places(&self, document: &Document, nodes: &[NodeId]) -> Vec<(NodeId, Placed)> {
        let Some(root) = &self.tree.root else { return Vec::new() };
        let around = nodes.iter().flat_map(|node| document.flat_ancestors(*node)).collect();
        geometry::first_places(root, &self.movers, &around, nodes)
    }

    /// How the box with this style was placed next to another one.
    pub fn anchored(
        &self,
        document: &Document,
        node: NodeId,
        style: &Rc<ComputedStyle>,
    ) -> Option<&Anchored> {
        geometry::anchored(self.tree.root.as_ref()?, &around(document, node), node, style)
    }

    pub fn find(&self, document: &Document, node: NodeId) -> Option<&Fragment> {
        self.locate(document, node).map(|(fragment, ..)| fragment)
    }

    /// The box of an element, the way from its corner to the page before
    /// anything scrolls, and what moves it.
    pub fn locate(&self, document: &Document, node: NodeId) -> Option<(&Fragment, [f32; 6], Link)> {
        geometry::locate(self.tree.root.as_ref()?, &self.movers, &around(document, node), node)
    }

    /// The outermost bounds of a box in the window. `scroll` is that of the page.
    pub fn on_window(&self, place: &Placed, scroll: [f32; 2]) -> Rect {
        let [x, y] = self.movers.on_window(place.link, scroll).map(f64::from);
        Rect { x: place.rect.x + x, y: place.rect.y + y, ..place.rect }
    }
}

/// The elements whose boxes an element can be in, and itself.
pub fn around(document: &Document, node: NodeId) -> HashSet<NodeId> {
    document.flat_ancestors(node).collect()
}
