//! Finds the boxes of elements in a layout.

use crate::geometry::{self, Placed, Places};
use crate::scroll::{Link, Tree};
use crate::selecting::Texts;
use crate::view::{Nearby, is_checking};
use spook_bindings::Rect;
use spook_css::{ComputedStyle, Viewport};
use spook_dom::{Document, NodeId};
use spook_layout::{Anchored, Fragment, LayoutTree};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Finding this many single elements is about as much work as finding all.
const MAX_SEARCHES: u32 = 16;
/// The same for texts.
const MAX_GLANCES: u32 = 16;
/// How many elements a layout remembers for the next one.
const MAX_ASKED: usize = 1000;

/// Whoever watches elements asks for the same ones after each layout. So they
/// are all looked for at once, and nothing else is.
#[derive(Default)]
struct Asked {
    /// Those that somebody wanted to know of this layout.
    here: HashSet<NodeId>,
    /// Those of the one before.
    before: HashSet<NodeId>,
    /// Where the latter are, once somebody asked.
    found: Option<Places>,
}

pub struct Laid {
    pub tree: LayoutTree,
    /// What scrolls and sticks in it.
    pub movers: Arc<Tree>,
    /// Whether this is for paper, where nobody scrolls.
    pub is_print: bool,
    /// No other layout has the same.
    pub number: u64,
    places: RefCell<Option<Rc<Places>>>,
    searches: Cell<u32>,
    asked: RefCell<Asked>,
    /// Only made once somebody selects text.
    texts: OnceCell<Texts>,
    /// How often some of these were looked for.
    glances: Cell<u32>,
    /// The boxes that only count while they are near, once somebody looked.
    pub nearby: RefCell<Option<Rc<Nearby>>>,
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
            places: RefCell::default(),
            searches: Cell::new(0),
            asked: RefCell::default(),
            texts: OnceCell::new(),
            glances: Cell::new(0),
            nearby: RefCell::default(),
        }
    }

    /// Expects the same questions as the layout before this.
    pub fn follow(&self, old: &Self) {
        let old = old.asked.borrow();
        let before = if old.here.is_empty() { &old.before } else { &old.here };
        self.asked.borrow_mut().before = before.clone();
    }

    /// Has everything looked for again after these were turned.
    pub fn forget_places<'a>(&self, mut turned: impl Iterator<Item = &'a NodeId>) {
        // Something can turn all the time next to thousands of others.
        self.nearby.borrow_mut().take_if(|nearby| turned.any(|node| nearby.is_moved_by(*node)));
        self.places.take();
        self.asked.borrow_mut().found = None;
        self.searches.set(0);
    }

    pub fn texts(&self) -> &Texts {
        let find = || self.tree.root.as_ref().map(|root| Texts::of(root, &self.movers));
        self.texts.get_or_init(|| find().unwrap_or_default())
    }

    /// The texts that are in some nodes, given with all that is around them, and
    /// maybe others. The user types in one place, while a page can be long.
    pub fn texts_in(&self, around: &HashSet<NodeId>) -> SomeTexts<'_> {
        let Some(root) = self.tree.root.as_ref().filter(|_| {
            self.texts.get().is_none() && self.glances.replace(self.glances.get() + 1) < MAX_GLANCES
        }) else {
            return SomeTexts::All(self.texts());
        };
        let some = Texts::within(root, &self.movers, around);
        if is_checking() {
            some.check(&Texts::of(root, &self.movers), around);
        }
        SomeTexts::Some(some)
    }

    /// The pieces of the box of an element.
    pub fn places(&self, document: &Document, node: NodeId) -> Vec<Placed> {
        let Some(root) = &self.tree.root else { return Vec::new() };
        self.note(node);
        if self.places.borrow().is_none()
            && let Some(places) = self.search(root, document, node)
        {
            if is_checking() {
                let all = geometry::places(root, &self.movers).remove(&node).unwrap_or_default();
                assert_eq!(format!("{places:?}"), format!("{all:?}"), "not all of {node:?} was found");
            }
            return places;
        }
        let find = || geometry::places(root, &self.movers).into();
        let places = self.places.borrow_mut().get_or_insert_with(find).clone();
        places.get(&node).cloned().unwrap_or_default()
    }

    fn note(&self, node: NodeId) {
        let mut asked = self.asked.borrow_mut();
        if asked.here.len() < MAX_ASKED {
            asked.here.insert(node);
        }
    }

    /// Finds an element without looking at all of them, unless that was done too
    /// often.
    fn search(&self, root: &Fragment, document: &Document, node: NodeId) -> Option<Vec<Placed>> {
        let mut asked = self.asked.borrow_mut();
        let Asked { before, found, .. } = &mut *asked;
        if before.contains(&node) {
            let find = || {
                let around = all_around(document, &*before);
                geometry::places_of(root, &self.movers, &around, &|node| before.contains(&node))
            };
            return Some(found.get_or_insert_with(find).get(&node).cloned().unwrap_or_default());
        }
        if self.searches.replace(self.searches.get() + 1) >= MAX_SEARCHES {
            return None;
        }
        let around = around(document, node);
        geometry::places_of(root, &self.movers, &around, &|it| it == node).remove(&node).or(Some(Vec::new()))
    }

    /// The first piece of an element's box. What a block leaves of the inline
    /// element around it can have no size, and is not where that is seen.
    pub fn place(&self, document: &Document, node: NodeId) -> Option<Placed> {
        let places = self.places(document, node);
        places.iter().find(|place| place.size != [0.0; 2]).or(places.first()).copied()
    }

    /// The first piece of the box of each of these elements that has one.
    pub fn first_places(&self, document: &Document, nodes: &[NodeId]) -> Vec<(NodeId, Placed)> {
        let Some(root) = &self.tree.root else { return Vec::new() };
        geometry::first_places(root, &self.movers, &all_around(document, nodes), nodes)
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

    /// Whether an element does not show because its box, or one around it, is not
    /// next to its anchor: <https://drafts.csswg.org/css-anchor-position-1/#position-visibility>
    pub fn hides(&self, document: &Document, node: NodeId) -> bool {
        self.movers.hides_any()
            && document
                .flat_ancestors(node)
                .filter_map(|node| self.find(document, node))
                .any(|fragment| self.movers.hides(fragment))
    }

    /// The box of an element, the way from its corner to the page before
    /// anything scrolls, and what moves it.
    pub fn locate(&self, document: &Document, node: NodeId) -> Option<(&Fragment, [f32; 6], Link)> {
        geometry::locate(self.tree.root.as_ref()?, &self.movers, &around(document, node), node)
    }

    /// Where the first line of a text in the document is, like `locate`.
    pub fn locate_text(&self, document: &Document, node: NodeId) -> Option<(&Fragment, [f32; 6], Link)> {
        geometry::locate_text(self.tree.root.as_ref()?, &self.movers, &around(document, node), node)
    }

    /// The outermost bounds of a box in the window. `scroll` is that of the page.
    pub fn on_window(&self, place: &Placed, scroll: [f32; 2]) -> Rect {
        let [x, y] = self.movers.on_window(place.link, scroll).map(f64::from);
        Rect { x: place.rect.x + x, y: place.rect.y + y, ..place.rect }
    }
}

/// The texts of a layout, or those that somebody asked for.
pub enum SomeTexts<'a> {
    All(&'a Texts),
    Some(Texts),
}

impl std::ops::Deref for SomeTexts<'_> {
    type Target = Texts;

    fn deref(&self) -> &Texts {
        match self {
            Self::All(texts) => texts,
            Self::Some(texts) => texts,
        }
    }
}

/// Some elements, and those whose boxes they can be in.
pub fn all_around<'a>(document: &Document, nodes: impl IntoIterator<Item = &'a NodeId>) -> HashSet<NodeId> {
    let mut all = HashSet::new();
    for node in nodes {
        // What is around one that is known is known as well.
        let _ = document.flat_ancestors(*node).try_for_each(|node| all.insert(node).then_some(()));
    }
    all
}

/// The elements whose boxes an element can be in, and itself.
pub fn around(document: &Document, node: NodeId) -> HashSet<NodeId> {
    document.flat_ancestors(node).collect()
}
