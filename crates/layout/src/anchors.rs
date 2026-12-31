//! Boxes that are placed next to others:
//! <https://drafts.csswg.org/css-anchor-position/>
//!
//! These wait until all others have their place. Then the ones that others can
//! refer to are collected, and the waiting ones follow in the order of the
//! document. When one of those is an anchor itself, all after it wait for
//! another round. Everything here is as it is on the page, whatever the writing
//! mode. While something scrolls, boxes are laid out as if that had not begun:
//! those who draw move them along with their anchors.

use crate::block::Layout;
use crate::boxes::BoxNode;
use crate::fragment::{Anchored, Fragment, FragmentContent, Rect};
use crate::position::{Containing, Hold, Surroundings};
use spook_css::align::Place;
use spook_css::anchor::{
    AnchorAsk, AnchorFunction, AnchorLength, AnchorScope, AnchorSide, AnchorStyle, Base, DefaultAnchor, Flow,
    Names, Track,
};
use spook_css::position_try::{MostSpace, Try};
use spook_css::{AnchorUse, ComputedStyle, LengthPercentage, Position, Size, WritingMode, tree_at};
use spook_dom::{Document, NodeId};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

/// More rounds than this are not worth it.
const MAX_ROUNDS: usize = 32;

/// The page as boxes in some writing mode see it, from the corner that their
/// places are relative to.
#[derive(Clone, Copy)]
pub struct Frame {
    pub page: Rect,
    pub writing: WritingMode,
}

impl Frame {
    fn to_page(self, rect: Rect) -> Rect {
        let Rect { x, y, width, height } = self.page;
        rect.translate(-x, -y).turned([width, height], self.writing, WritingMode::HorizontalTb)
    }

    fn to_own(self, rect: Rect) -> Rect {
        let Rect { x, y, width, height } = self.page;
        let size = crate::turn::turn_size([width, height], self.writing, WritingMode::HorizontalTb);
        rect.turned(size, WritingMode::HorizontalTb, self.writing).translate(x, y)
    }

    /// The same from the corner of a box with another writing mode.
    pub fn turned(self, corner: Rect, writing: WritingMode) -> Self {
        let page = self.page.translate(-corner.x, -corner.y);
        Self { page: page.turned([corner.width, corner.height], self.writing, writing), writing }
    }

    /// Which part of a length on the page is before something here.
    fn part(self, axis: usize, part: f32) -> f32 {
        let mut point = Rect::default();
        *(if axis == 0 { &mut point.x } else { &mut point.y }) = part;
        let turned = point.turned([1.0; 2], WritingMode::HorizontalTb, self.writing);
        if self.axis(axis) == 0 { turned.x } else { turned.y }
    }

    /// What an axis of the page is here.
    fn axis(self, axis: usize) -> usize {
        if self.writing.is_vertical() { 1 - axis } else { axis }
    }
}

/// How far each box in question had scrolled away from what it is next to when
/// it first showed, by its element, by whether it is a part of that, and by the
/// anchor.
pub type Remembered = HashMap<(NodeId, bool), Known>;

/// What stays as it is for a box from one layout to the next.
#[derive(Clone, Default)]
pub struct Known {
    moved: Ways,
    chosen: Option<Choice>,
    /// The last one that the user could see, and how far the anchors had
    /// scrolled for that. Layouts in between do not count.
    shown: Option<(Choice, Ways)>,
}

/// The style of a box, and which of the options in that it uses.
type Choice = (Rc<ComputedStyle>, usize);

/// How far anchors have scrolled.
type Ways = Vec<(NodeId, [f32; 2])>;

impl Known {
    /// Notes that the user sees the box now.
    pub fn show(&mut self) {
        if let Some(chosen) = &self.chosen {
            self.shown = Some((chosen.clone(), self.moved.clone()));
        }
    }

    /// Whether the user has not seen the box where it is now.
    pub fn is_new(&self) -> bool {
        self.chosen.as_ref().map(|(_, index)| index) != self.shown.as_ref().map(|((_, index), _)| index)
    }
}

/// How far everything is scrolled.
#[derive(Clone, Copy)]
pub struct Scrolls<'a> {
    pub page: [f32; 2],
    pub offset: &'a dyn Fn(NodeId) -> [f32; 2],
    /// Whether nothing is scrolling. Boxes only move along with their anchors
    /// for as long as that goes on, and are laid out from there afterwards.
    pub is_at_rest: bool,
    pub remembered: &'a RefCell<Remembered>,
}

/// A box that others can be placed next to.
struct Anchor {
    node: NodeId,
    style: Rc<ComputedStyle>,
    rect: Rect,
    around: Trail,
    /// The tree of the rule that gave it its names.
    tree: Option<NodeId>,
    scopes: Vec<Scope>,
}

/// An element with `anchor-scope`, and the tree of the rule that says so.
type Scope = (NodeId, AnchorScope, Option<NodeId>);

/// What is around a box, from the outside in.
#[derive(Clone, Default)]
struct Trail {
    /// Those that contain absolutely positioned boxes, and whether they contain
    /// fixed ones.
    containing: Vec<(Option<NodeId>, bool)>,
    /// Transforms of boxes, by how many of those are around each.
    transforms: Vec<(usize, [f32; 6])>,
    /// Boxes that scroll, by the same, and in which axes.
    scrollers: Vec<(usize, NodeId, [bool; 2])>,
    /// Whether it stays where it is when the page scrolls.
    is_pinned: bool,
    /// Absolutely positioned boxes, by the same, and when they come in the
    /// document.
    absolute: Vec<(usize, Order)>,
    /// Which of the elements on top of the page it is in, from 1, or 0.
    layer: usize,
}

/// The layer of a box, and when it comes in the document.
type Order = (usize, usize);

/// All that is known about anchors in a document.
#[derive(Default)]
pub struct Anchors {
    /// Whether they are collected.
    is_ready: Cell<bool>,
    /// Whether something still waits.
    is_awaited: Cell<bool>,
    /// Whether nothing may wait any longer.
    is_last: Cell<bool>,
    /// Whether only those in a strip of columns are known. Boxes that ask for
    /// others get their place later.
    is_strip: Cell<bool>,
    /// Whether the last box asked for one that is not known.
    is_missing: Cell<bool>,
    found: RefCell<Vec<Anchor>>,
    /// When each box that waits comes in the document.
    waiting: RefCell<Vec<(NodeId, Order)>>,
    /// Elements that are anchors without a name.
    wanted: RefCell<Vec<NodeId>>,
    /// What to know for the next layout.
    remembered: RefCell<Remembered>,
    /// The anchors that boxes move along with.
    pub used: RefCell<Vec<NodeId>>,
}

/// What says which anchor to take.
enum Specifier {
    None,
    Name(Rc<str>, Option<NodeId>),
    Element(Option<NodeId>),
}

/// The box to place, and what it is in.
struct Asking<'a> {
    style: &'a AnchorStyle,
    own: Flow,
    around: Flow,
    /// The element that makes its containing block, unless it is the window.
    containing: Option<NodeId>,
    area: Rect,
    default: Option<(NodeId, Rect)>,
    /// The tree of the rule that has functions.
    tree: Option<NodeId>,
    /// When it comes in the document.
    order: Option<Order>,
    /// Its element, whether it is a part of that and whether it stays where it
    /// is when the page scrolls.
    key: Option<(NodeId, bool)>,
    is_pinned: bool,
    scrolls: Option<Scrolls<'a>>,
    /// Whether what is known from before does not count.
    is_fresh: bool,
    scopes: Vec<Scope>,
}

/// The tree that a rule for an element is from, if there is more than one.
fn tree_of(document: &Document, node: Option<NodeId>, depth: u32) -> Option<NodeId> {
    node.filter(|_| document.has_shadow_roots()).map(|node| tree_at(document, node, depth))
}

fn end(rect: Rect, axis: usize) -> f32 {
    start(rect, axis) + size(rect, axis)
}

fn start(rect: Rect, axis: usize) -> f32 {
    if axis == 0 { rect.x } else { rect.y }
}

fn size(rect: Rect, axis: usize) -> f32 {
    if axis == 0 { rect.width } else { rect.height }
}

fn between(x: [f32; 2], y: [f32; 2]) -> Rect {
    Rect { x: x[0], y: y[0], width: (x[1] - x[0]).max(0.0), height: (y[1] - y[0]).max(0.0) }
}

fn join(a: Rect, b: Rect) -> Rect {
    let along = |axis| [start(a, axis).min(start(b, axis)), end(a, axis).max(end(b, axis))];
    between(along(0), along(1))
}

/// The box around a rectangle after a transform.
fn transformed(rect: Rect, [a, b, c, d, e, f]: [f32; 6]) -> Rect {
    let corners = [[0, 0], [0, 1], [1, 0], [1, 1]].map(|[across, down]| {
        let x = [rect.x, rect.x + rect.width][across];
        let y = [rect.y, rect.y + rect.height][down];
        [a * x + c * y + e, b * x + d * y + f]
    });
    let along = |axis: usize| {
        let all = corners.map(|corner| corner[axis]);
        [all.into_iter().fold(f32::INFINITY, f32::min), all.into_iter().fold(f32::NEG_INFINITY, f32::max)]
    };
    between(along(0), along(1))
}

impl Anchor {
    /// How many of those around it are not in the containing block.
    fn outside(&self, asking: &Asking) -> Option<usize> {
        let Some(node) = asking.containing else { return Some(0) };
        Some(self.around.containing.iter().rposition(|(own, _)| *own == Some(node))? + 1)
    }
}

impl Anchors {
    /// Whether boxes are being placed next to others.
    pub fn is_known(&self) -> bool {
        self.is_ready.get()
    }

    /// Notes that a box has no place yet.
    pub fn wait(&self) {
        self.is_ready.set(false);
        self.is_awaited.set(true);
    }

    /// Finds all anchors. `corner` is where the parent of a fragment is.
    fn collect(
        &self,
        layout: &Layout,
        fragment: &Fragment,
        ([x, y], mut frame): ([f32; 2], Frame),
        trail: &mut Trail,
    ) {
        let count = self.waiting.borrow().len() + self.found.borrow().len();
        if let FragmentContent::OutOfFlow(waiting) = &fragment.content {
            if let Some(node) = waiting.node.node {
                let is_on_top = waiting.node.style.is_on_top;
                let layer = if is_on_top { layout.layer(Some(node)) } else { trail.layer };
                self.waiting.borrow_mut().push((node, (layer, count)));
            }
            return;
        }
        let style = &fragment.style;
        let rect = fragment.rect.translate(x, y);
        let is_box = fragment.is_box() || fragment.is_replaced();
        let mut outer = None;
        if is_box {
            outer = Some(trail.clone());
            if style.is_on_top {
                *trail = Trail { layer: layout.layer(fragment.node), ..Trail::default() };
                trail.is_pinned = style.position == Position::Fixed;
            } else if style.position == Position::Fixed {
                let kept = trail.containing.iter().rposition(|(_, fixed)| *fixed).map_or(0, |at| at + 1);
                trail.containing.truncate(kept);
                trail.is_pinned |= kept == 0;
            }
            let depth = trail.containing.len();
            if style.position.leaves_flow() {
                trail.absolute.push((depth, (trail.layer, count)));
                trail.scrollers.retain(|(own, ..)| *own < depth);
            }
            // Boxes in columns only get to their relative place at the end.
            let later = fragment.breaking.as_ref().map(|breaking| breaking.moved);
            if let Some([x, y]) = later.filter(|by| *by != [0.0; 2] && !frame.writing.is_vertical()) {
                trail.transforms.push((depth, [1.0, 0.0, 0.0, 1.0, x, y]));
            }
            if let Some([a, b, c, d, e, f]) = fragment.transform().filter(|_| !frame.writing.is_vertical()) {
                let corner = frame.to_page(rect);
                let (x, y) = (corner.x, corner.y);
                trail.transforms.push((depth, [a, b, c, d, x + e - a * x - c * y, y + f - b * x - d * y]));
            }
            let has_name = style.anchor.as_ref().is_some_and(|anchor| anchor.names.is_some());
            if let Some(node) = fragment.node
                && (has_name || self.wanted.borrow().contains(&node))
            {
                let mut found = self.found.borrow_mut();
                let rect = frame.to_page(rect);
                match found.iter_mut().find(|own| own.node == node && Rc::ptr_eq(&own.style, style)) {
                    Some(known) => known.rect = join(known.rect, rect),
                    None => {
                        let depth = style.anchor.as_ref().map_or(0, |anchor| anchor.depths.names);
                        let tree = tree_of(layout.document, Some(node), depth);
                        let scopes = layout.scopes(Some(node));
                        let style = style.clone();
                        found.push(Anchor { node, style, rect, around: trail.clone(), tree, scopes });
                    }
                }
            }
            let scrolls = [style.overflow_x, style.overflow_y].map(|overflow| overflow.scrolls());
            if let Some(node) = fragment.node.filter(|_| scrolls.contains(&true)) {
                trail.scrollers.push((depth, node, scrolls));
            }
            if style.contains_absolute() {
                trail.containing.push((fragment.node, style.contains_fixed()));
            }
        }
        let mut corner = [rect.x, rect.y];
        if style.writing != frame.writing && !fragment.children.is_empty() {
            frame = frame.turned(rect, style.writing);
            corner = [0.0; 2];
        }
        for child in &fragment.children {
            self.collect(layout, child, (corner, frame), trail);
        }
        if let Some(outer) = outer {
            *trail = outer;
        }
    }

    /// The place of an anchor for a box, if it can be one for that.
    fn accept(&self, anchor: &Anchor, asking: &Asking) -> Option<Rect> {
        let around = &anchor.around;
        let outside = anchor.outside(asking)?;
        let absolute = around.absolute.iter().find(|(depth, _)| *depth == outside);
        if absolute.is_some_and(|(_, at)| asking.order.is_some_and(|order| *at > order)) {
            return None;
        }
        let transforms = around.transforms.iter().rev().filter(|(depth, _)| *depth >= outside);
        let rect = transforms.fold(anchor.rect, |rect, (_, matrix)| transformed(rect, *matrix));
        let [x, y] = self.moved(anchor, asking, outside);
        Some(rect.translate(x, y))
    }

    /// How far an anchor had moved away from where layout puts it, as seen from
    /// the containing block of a box, when that box first showed.
    fn moved(&self, anchor: &Anchor, asking: &Asking, outside: usize) -> [f32; 2] {
        let (Some(scrolls), Some(key)) = (asking.scrolls, asking.key) else { return [0.0; 2] };
        let find = |known: &Remembered| {
            let known = known.get(&key)?;
            let moved = known.shown.as_ref().map_or(&known.moved, |(_, moved)| moved);
            moved.iter().find(|(node, _)| *node == anchor.node).map(|(_, moved)| *moved)
        };
        if let Some(moved) = find(&self.remembered.borrow()) {
            return moved;
        }
        let is_fresh = asking.is_fresh || scrolls.is_at_rest;
        let known = if is_fresh { None } else { find(&scrolls.remembered.borrow()) };
        let moved = known.unwrap_or_else(|| self.moved_now(anchor, asking, outside));
        self.remembered.borrow_mut().entry(key).or_default().moved.push((anchor.node, moved));
        moved
    }

    /// How far an anchor had moved when a box was laid out in this round.
    fn known_way(&self, of: (NodeId, bool), anchor: NodeId) -> [f32; 2] {
        let remembered = self.remembered.borrow();
        let known =
            remembered.get(&of).and_then(|known| known.moved.iter().find(|(node, _)| *node == anchor));
        known.map_or([0.0; 2], |(_, moved)| *moved)
    }

    /// The same as it is now.
    fn moved_now(&self, anchor: &Anchor, asking: &Asking, outside: usize) -> [f32; 2] {
        let Some(scrolls) = asking.scrolls else { return [0.0; 2] };
        let inside = anchor.around.scrollers.iter().filter(|(depth, ..)| *depth >= outside);
        let [mut x, mut y] = inside.fold([0.0; 2], |[x, y], (_, node, axes)| {
            let [across, down] = (scrolls.offset)(*node);
            [if axes[0] { x - across } else { x }, if axes[1] { y - down } else { y }]
        });
        if asking.containing.is_none() {
            let page = f32::from(asking.is_pinned) - f32::from(anchor.around.is_pinned);
            (x, y) = (x - page * scrolls.page[0], y - page * scrolls.page[1]);
        }
        [x, y]
    }

    /// Whether an anchor stays where it is when the page scrolls.
    fn is_pinned(&self, node: NodeId) -> bool {
        self.found.borrow().iter().any(|anchor| anchor.node == node && anchor.around.is_pinned)
    }

    /// Whether two anchors scroll with the same box in an axis.
    fn scroll_together(&self, one: NodeId, other: NodeId, axis: usize) -> bool {
        let found = self.found.borrow();
        let scroller = |node: NodeId| {
            let around = &found.iter().find(|anchor| anchor.node == node)?.around;
            let inner = around.scrollers.iter().rev().find(|(.., axes)| axes[axis]);
            Some((inner.map(|(_, node, _)| *node), around.is_pinned))
        };
        one == other || scroller(one) == scroller(other)
    }

    /// The last element with a name. The draft now prefers elements around the box,
    /// but no browser does so yet, and neither do the tests.
    fn named(
        &self,
        document: &Document,
        name: &str,
        tree: Option<NodeId>,
        asking: &Asking,
    ) -> Option<(NodeId, Rect)> {
        let scope_of = |scopes: &[Scope], tree: Option<NodeId>| {
            let applies = |(_, scope, from): &&Scope| {
                *from == tree
                    && match scope {
                        AnchorScope::None => false,
                        AnchorScope::All => true,
                        AnchorScope::Names(names) => names.iter().any(|own| **own == *name),
                    }
            };
            scopes.iter().find(applies).map(|(node, ..)| *node)
        };
        // Rules in shadow trees also know the names from around those.
        let outer = |tree: NodeId| document.host(tree).map(|host| document.root_of(host));
        let trees: Vec<NodeId> = std::iter::successors(tree, |tree| outer(*tree)).collect();
        for anchor in self.found.borrow().iter().rev() {
            let has = |names: &Names| names.iter().any(|own| **own == *name);
            let names = anchor.style.anchor.as_ref().and_then(|anchor| anchor.names.as_ref());
            let is_known = anchor.tree.is_none_or(|tree| trees.contains(&tree));
            if !is_known || !names.is_some_and(has) {
                continue;
            }
            // Both have to be in the same one.
            if scope_of(&anchor.scopes, anchor.tree) != scope_of(&asking.scopes, anchor.tree) {
                continue;
            }
            if let Some(rect) = self.accept(anchor, asking) {
                return Some((anchor.node, rect));
            }
        }
        None
    }
}

impl Layout<'_> {
    /// Gives everything on a page its place.
    pub fn settle_all(&self, root: &mut Fragment, mut around: Surroundings) {
        around.reach(root.rect);
        for round in 0..=MAX_ROUNDS {
            self.anchors.is_awaited.set(false);
            self.anchors.is_last.set(round == MAX_ROUNDS);
            self.settle(root, 0.0, 0.0, around);
            if !self.anchors.is_awaited.get() {
                break;
            }
            self.anchors.found.borrow_mut().clear();
            self.anchors.waiting.borrow_mut().clear();
            if let Some(frame) = around.frame() {
                self.anchors.collect(self, root, ([0.0; 2], frame), &mut Trail::default());
            }
            self.anchors.is_ready.set(true);
        }
        self.anchors.is_ready.set(false);
        self.anchors.is_last.set(false);
        // Those that do not show any more start over the next time.
        if let Some(scrolls) = self.scrolls {
            scrolls.remembered.replace(self.anchors.remembered.take());
        }
    }

    /// Gives boxes in a strip of columns their place next to others in it, so
    /// that breaks cut them in the same way.
    /// <https://drafts.csswg.org/css-anchor-position-1/#fragmentation>
    pub fn settle_columns(&self, strip: &mut Fragment, writing: WritingMode) {
        let page = Rect { x: 0.0, y: 0.0, ..strip.rect };
        let (around, own) = (Surroundings::strip(page, writing), &self.anchors);
        // The strip can be in a box that gets its own place just now.
        let flags = [&own.is_ready, &own.is_awaited, &own.is_last, &own.is_strip, &own.is_missing];
        let outer = (flags.map(|flag| flag.replace(false)), own.found.take(), own.waiting.take());
        own.is_strip.set(true);
        for round in 0..=MAX_ROUNDS {
            own.is_awaited.set(false);
            own.is_last.set(round == MAX_ROUNDS);
            self.settle_strip(strip, around);
            if !own.is_awaited.get() {
                break;
            }
            own.found.borrow_mut().clear();
            own.waiting.borrow_mut().clear();
            for child in &strip.children {
                own.collect(self, child, ([0.0; 2], Frame { page, writing }), &mut Trail::default());
            }
            own.is_ready.set(true);
        }
        let (values, found, waiting) = outer;
        flags.into_iter().zip(values).for_each(|(flag, value)| flag.set(value));
        own.found.replace(found);
        own.waiting.replace(waiting);
    }

    /// How far a box has gone with its default anchor since that was laid out.
    fn shift(&self, asking: &Asking, follows: [bool; 2], moved: [f32; 2]) -> [f32; 2] {
        let found = self.anchors.found.borrow();
        let now = asking.default.and_then(|(node, _)| {
            let anchor = found.iter().find(|anchor| anchor.node == node)?;
            Some(self.anchors.moved_now(anchor, asking, anchor.outside(asking)?))
        });
        let now = now.unwrap_or(moved);
        [0, 1].map(|axis| if follows[axis] { now[axis] - moved[axis] } else { 0.0 })
    }

    /// Which of the elements on top of the page this is, from 1.
    fn layer(&self, node: Option<NodeId>) -> usize {
        let at = self.document.top_layer().iter().position(|top| node == Some(*top));
        at.map_or(0, |at| at + 1)
    }

    /// Which elements around an element keep names to themselves, from the
    /// inside out.
    fn scopes(&self, node: Option<NodeId>) -> Vec<Scope> {
        let around = node.into_iter().flat_map(|node| self.document.flat_ancestors(node));
        let scope = |node| {
            let anchor = self.styles.get(&node)?.anchor.as_ref()?;
            let is_one = anchor.scope != AnchorScope::None;
            let tree = || tree_of(self.document, Some(node), anchor.depths.scope);
            is_one.then(|| (node, anchor.scope.clone(), tree()))
        };
        around.filter_map(scope).collect()
    }

    /// The default anchor of an element, or of a pseudo-element of it, by its
    /// name or by itself.
    fn default_anchor(&self, node: Option<NodeId>, is_pseudo: bool, style: &AnchorStyle) -> Specifier {
        match &style.anchor {
            DefaultAnchor::Normal if style.area.is_none() => Specifier::None,
            DefaultAnchor::None => Specifier::None,
            DefaultAnchor::Normal | DefaultAnchor::Auto if is_pseudo => Specifier::Element(node),
            DefaultAnchor::Normal | DefaultAnchor::Auto => {
                Specifier::Element(node.and_then(|node| self.document.implicit_anchor(node)))
            }
            DefaultAnchor::Name(name) => {
                Specifier::Name(name.clone(), tree_of(self.document, node, style.depths.anchor))
            }
            DefaultAnchor::Parent => {
                let parent = if is_pseudo { node } else { node.and_then(|id| self.document.flat_parent(id)) };
                let style = parent.and_then(|node| self.styles.get(&node)?.anchor.as_ref());
                style.map_or(Specifier::None, |style| self.default_anchor(parent, false, style))
            }
        }
    }

    /// Whether a box is of a pseudo-element, which has the node of its element.
    fn is_pseudo(&self, node: &BoxNode) -> bool {
        let own = node.style.upright.as_ref().unwrap_or(&node.style);
        let element = node.node.and_then(|id| self.styles.get(&id));
        element.and_then(|style| style.parts.as_ref()).is_some_and(|parts| {
            [&parts.before, &parts.after, &parts.backdrop, &parts.marker, &parts.picker]
                .into_iter()
                .flatten()
                .any(|part| Rc::ptr_eq(part, own))
        })
    }

    /// Lays out a box that depends on others. `None` if it has to wait.
    #[inline(never)]
    pub fn anchored(
        &self,
        node: &BoxNode,
        surroundings: (&Containing, Frame),
        place: Rect,
        align: [f32; 2],
    ) -> Option<Fragment> {
        let base = node.style.upright.as_ref().unwrap_or(&node.style);
        let key = node.node.map(|id| (id, self.is_pseudo(node)));
        let attempt = |style: &Rc<ComputedStyle>, is_fresh: bool| {
            self.attempt(node, (style, key, is_fresh), surroundings, (place, align))
        };
        let anchor = base.anchor.as_ref();
        let Some(tries) = anchor.and_then(|anchor| anchor.tries.as_ref()) else {
            return attempt(base, false).map(|(fragment, _)| fragment);
        };
        let around = surroundings.0.flow;
        // Missing named rules are skipped. Keep the original position for
        // anchored queries, separately from the remembered candidate index.
        let options: Vec<_> = (0..=tries.len())
            .filter_map(|index| Some((index.checked_sub(1), option(base, index, around)?)))
            .take(MAX_OPTIONS)
            .collect();
        let known = self.scrolls.zip(key).and_then(|(scrolls, key)| {
            let remembered = scrolls.remembered.borrow();
            let ((style, index), _) = remembered.get(&key)?.shown.as_ref()?;
            style.has_same_place(base).then_some(*index).filter(|index| *index < options.len())
        });
        let first = known.unwrap_or(0);
        let (fragment, room) = attempt(&options[first].1, known.is_none())?;
        let order = anchor.and_then(|anchor| anchor.order);
        let (mut best, mut choice) = (fragment, first);
        if known.is_none() && order.is_some() || !room.fits() {
            let kept = key.and_then(|key| self.anchors.remembered.borrow_mut().remove(&key));
            let mut others: Vec<(usize, Fragment, Room, Option<Known>)> = Vec::new();
            for (index, (_, option)) in options.iter().enumerate() {
                // The base comes in its place if there is an order.
                if index == first && (known.is_some() || order.is_none()) {
                    continue;
                }
                let (fragment, room) = attempt(option, true)?;
                let own = key.and_then(|key| self.anchors.remembered.borrow_mut().remove(&key));
                let fits = room.fits();
                others.push((index, fragment, room, own));
                if fits && order.is_none() {
                    break;
                }
            }
            if let Some(order) = order {
                let axis = match order {
                    MostSpace::Width => 0,
                    MostSpace::Height => 1,
                    MostSpace::Block => usize::from(!around.writing.is_vertical()),
                    MostSpace::Inline => usize::from(around.writing.is_vertical()),
                };
                others.sort_by(|(_, _, a, _), (_, _, b, _)| b.size[axis].total_cmp(&a.size[axis]));
            }
            let found = others.into_iter().find(|(_, _, room, _)| room.fits());
            let own = match found {
                Some((index, fragment, _, own)) => {
                    (best, choice) = (fragment, index);
                    own
                }
                None => kept,
            };
            if let Some((key, own)) = key.zip(own) {
                self.anchors.remembered.borrow_mut().insert(key, own);
            }
        }
        if let Some(key) = key.filter(|_| self.scrolls.is_some()) {
            let mut remembered = self.anchors.remembered.borrow_mut();
            let known = remembered.entry(key).or_default();
            known.chosen = Some((base.clone(), choice));
            let before = self.scrolls.map(|scrolls| scrolls.remembered.borrow());
            known.shown = before.and_then(|before| before.get(&key)?.shown.clone());
        }
        if let Some(anchored) = best.scrolling.as_mut().and_then(|s| s.anchored.as_mut()) {
            anchored.fallback = options[choice].0;
        }
        Some(best)
    }

    /// Lays out a box with one of its styles.
    fn attempt(
        &self,
        node: &BoxNode,
        (upright, key, is_fresh): (&Rc<ComputedStyle>, Option<(NodeId, bool)>, bool),
        (containing, frame): (&Containing, Frame),
        (place, align): (Rect, [f32; 2]),
    ) -> Option<(Fragment, Room)> {
        let anchor_style = upright.anchor.clone().unwrap_or_default();
        let is_pseudo = key.is_some_and(|(_, is_pseudo)| is_pseudo);
        let default = self.default_anchor(node.node, is_pseudo, &anchor_style);
        let mut is_new = false;
        if let Specifier::Element(Some(node)) = default {
            let mut wanted = self.anchors.wanted.borrow_mut();
            is_new = !wanted.contains(&node);
            wanted.extend(is_new.then_some(node));
        }
        if (is_new || !self.anchors.is_ready.get()) && !self.anchors.is_last.get() {
            self.anchors.wait();
            return None;
        }

        let mut asking = Asking {
            style: &anchor_style,
            own: Flow { writing: upright.writing, rtl: upright.rtl },
            around: containing.flow,
            containing: containing.node,
            area: frame.to_page(containing.area),
            default: None,
            order: node.node.and_then(|node| {
                let waiting = self.anchors.waiting.borrow();
                waiting.iter().find(|(own, _)| *own == node).map(|(_, order)| *order)
            }),
            key,
            is_pinned: upright.position == Position::Fixed,
            scrolls: self.scrolls,
            is_fresh,
            scopes: self.scopes(node.node),
            tree: tree_of(self.document, node.node, anchor_style.depths.functions),
        };
        let is_named = matches!(default, Specifier::Name(..) | Specifier::Element(Some(_)));
        asking.default = match default {
            Specifier::Name(name, tree) => self.anchors.named(self.document, &name, tree, &asking),
            Specifier::Element(Some(node)) => {
                let found = self.anchors.found.borrow();
                let anchor = found.iter().find(|anchor| anchor.node == node);
                anchor.and_then(|anchor| Some((node, self.anchors.accept(anchor, &asking)?)))
            }
            _ => None,
        };
        self.anchors.is_missing.set(is_named && asking.default.is_none());
        let (fragment, room) = self.next_to(node, upright, &asking, (containing, frame), (place, align));
        if self.anchors.is_strip.get() && self.anchors.is_missing.get() {
            return None;
        }
        if has_names(&fragment) {
            // Those after this one may be placed next to it.
            self.anchors.is_ready.set(false);
        }
        Some((fragment, room))
    }

    /// Lays out a box, given its default anchor.
    fn next_to(
        &self,
        node: &BoxNode,
        upright: &Rc<ComputedStyle>,
        asking: &Asking,
        (containing, frame): (&Containing, Frame),
        (place, align): (Rect, [f32; 2]),
    ) -> (Fragment, Room) {
        let default = asking.default;
        let mut style = ComputedStyle::clone(upright);
        let mut containing = *containing;
        let mut block = asking.area;
        if containing.node.is_none() {
            let (area, page) = (containing.area, containing.reach);
            containing.scrolls = match upright.position {
                // The page is just as wide and high as what is on it.
                Position::Absolute => [true; 2],
                // This only gets to the rest of the page with its anchor.
                _ if default.is_some_and(|(anchor, _)| self.anchors.is_pinned(anchor)) => [false; 2],
                _ => [
                    page.x < area.x || page.x + page.width > area.x + area.width,
                    page.y < area.y || page.y + page.height > area.y + area.height,
                ],
            };
        }
        if default.is_some()
            && containing.scrolls.contains(&true)
            && (containing.node.is_some() || upright.position == Position::Absolute)
        {
            // All that can be scrolled to is there for it.
            containing.area = union(containing.area, containing.reach);
            block = frame.to_page(containing.area);
        }
        let mut follows = [false; 2];
        // Outside of a grid area it can still be in the grid.
        let limits = if containing.node.is_some() { containing.reach } else { containing.area };
        let mut hold = Hold { limits: Some(union(containing.area, limits)), ..Hold::default() };
        let mut area = block;
        if let (Some(tracks), Some((_, anchor))) =
            (asking.style.area.map(|area| area.tracks(asking.around, asking.own)), default)
        {
            // What goes along all of the area is not next to anything.
            follows = [0, 1].map(|axis| tracks[axis] != Track::All);
            let along = |axis: usize| {
                let lines = [start(block, axis), start(anchor, axis), end(anchor, axis), end(block, axis)];
                let [first, near, far, last] = lines;
                let (first, last) = (first.min(near), last.max(far));
                match tracks[axis] {
                    Track::Start => [first, near],
                    Track::SpanStart => [first, far],
                    Track::Center => [near, far],
                    Track::SpanEnd => [near, last],
                    Track::End => [far, last],
                    Track::All => [first, last],
                }
            };
            area = between(along(0), along(1));
            for (axis, track) in tracks.into_iter().enumerate() {
                let own = frame.axis(axis);
                let [near, far] = if axis == 0 { [3, 1] } else { [0, 2] };
                let is_auto = [near, far].map(|side| *style.inset.get(side) == Size::Auto);
                hold.parts[own] = match (is_auto, track) {
                    ([true, false], _) => Some((frame.part(axis, 1.0), true)),
                    ([false, true], _) => Some((frame.part(axis, 0.0), true)),
                    (_, Track::Start | Track::SpanStart) => Some((frame.part(axis, 1.0), false)),
                    (_, Track::End | Track::SpanEnd) => Some((frame.part(axis, 0.0), false)),
                    (_, Track::Center) => Some((0.5, false)),
                    (_, Track::All) => None,
                };
                hold.is_centered[own] = hold.parts[own].is_none();
            }
        }
        if let Some((_, anchor)) = default {
            let local = frame.to_own(anchor);
            hold.centers = Some([local.x + local.width / 2.0, local.y + local.height / 2.0]);
        }

        // The functions are about the containing block that all this leaves.
        let follow = Cell::new([false; 2]);
        let is_lost = Cell::new(asking.style.area.is_some() && default.is_none());
        style.resolve_anchors(|of, function| {
            let (found, mut anchor) = match &function.name {
                Some(name) => {
                    let found = self.anchors.named(self.document, name, asking.tree, asking);
                    let is_missing = &self.anchors.is_missing;
                    is_missing.set(is_missing.get() || found.is_none());
                    found?
                }
                None => {
                    is_lost.set(is_lost.get() || default.is_none());
                    default?
                }
            };
            if let AnchorUse::Inset(side) = of
                && matches!(function.ask, AnchorAsk::Place(_))
                && let Some((default, _)) = default
            {
                let axis = usize::from(side % 2 == 0);
                if self.anchors.scroll_together(default, found, axis) {
                    let mut axes = follow.get();
                    axes[axis] = true;
                    follow.set(axes);
                } else if let Some(key) = asking.key {
                    // It does not go along with this one, so that has to be
                    // where it is without any scrolling.
                    let [x, y] = self.anchors.known_way(key, found);
                    anchor = if axis == 0 { anchor.translate(-x, 0.0) } else { anchor.translate(0.0, -y) };
                }
            }
            measure(of, function, asking, area, anchor)
        });
        for (axis, follows) in follows.iter_mut().enumerate() {
            *follows |= follow.get()[axis];
            let is_block = (axis == 0) == asking.around.writing.is_vertical();
            let how = if is_block { style.flex.align_self } else { style.flex.justify_self };
            let centers = how.place == Place::AnchorCenter && default.is_some();
            is_lost.set(is_lost.get() || how.place == Place::AnchorCenter && default.is_none());
            *follows |= centers;
            if centers || asking.style.area.is_some() && default.is_some() {
                let sides: [u8; 2] = if axis == 0 { [3, 1] } else { [0, 2] };
                for side in sides {
                    for size in [style.inset.side(side), style.margin.side(side)] {
                        if *size == Size::Auto {
                            *size = Size::Fixed(LengthPercentage::ZERO);
                        }
                    }
                }
            }
        }
        containing.area = frame.to_own(area);

        let style = Rc::new(style);
        let placed = node.with_style(style.turned(frame.writing));
        let mut fragment = self.absolute(&placed, (&containing, frame.writing), place, align, &hold);
        if Rc::ptr_eq(&fragment.style, &placed.style) {
            fragment.style = node.style.clone();
        }
        let anchor = default.map(|(anchor, _)| anchor).filter(|_| follows.contains(&true));
        let hides = asking.style.hides;
        let needs = default.map(|(anchor, _)| anchor).filter(|_| hides.with_anchor);
        let mut used = self.anchors.used.borrow_mut();
        if let Some(anchor) = anchor.or(needs).filter(|anchor| !used.contains(anchor)) {
            used.push(anchor);
        }
        let around = [area.width, area.height];
        let moved = default
            .zip(asking.key)
            .map_or([0.0; 2], |((anchor, _), key)| self.anchors.known_way(key, anchor));
        let room = Room::new(&style, area, frame.to_page(fragment.rect), self.shift(asking, follows, moved));
        let has_tries = asking.style.tries.is_some();
        let room_left = (has_tries || hides.when_too_large).then_some(room.left);
        fragment.scrolling.get_or_insert_default().anchored = Some(Anchored {
            anchor,
            axes: follows,
            moved,
            style,
            around,
            room: room_left,
            fallback: None,
            needs_room: hides.when_too_large,
            needs,
            is_lost: hides.without_anchor && is_lost.get(),
        });
        (fragment, room)
    }
}

fn union(a: Rect, b: Rect) -> Rect {
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    let (right, bottom) = ((a.x + a.width).max(b.x + b.width), (a.y + a.height).max(b.y + b.height));
    Rect { x, y, width: right - x, height: bottom - y }
}

/// More options than this are not tried.
const MAX_OPTIONS: usize = 32;

/// What a box has around it in its area.
struct Room {
    /// How far it could still go up, to the right, down and to the left.
    left: [f32; 4],
    /// How far it has gone with its anchor since that was laid out.
    shift: [f32; 2],
    size: [f32; 2],
}

impl Room {
    fn new(style: &ComputedStyle, area: Rect, rect: Rect, shift: [f32; 2]) -> Self {
        let of = |size: &Size, length: f32| size.resolve(length).unwrap_or(0.0);
        let inset = |side: u8| {
            let length = if side.is_multiple_of(2) { area.height } else { area.width };
            of(style.inset.get(side), length)
        };
        let ends = [inset(0), area.width - inset(1), area.height - inset(2), inset(3)];
        let size = [ends[1] - ends[3], ends[2] - ends[0]];
        let margin = [0, 1, 2, 3].map(|side| of(style.margin.get(side), area.width));
        let left = if size.iter().any(|size| *size < 0.0) {
            [f32::NEG_INFINITY; 4]
        } else {
            let (x, y) = (rect.x - area.x, rect.y - area.y);
            [
                y - margin[0] - ends[0],
                ends[1] - x - rect.width - margin[1],
                ends[2] - y - rect.height - margin[2],
                x - margin[3] - ends[3],
            ]
        };
        Self { left, shift, size }
    }

    fn fits(&self) -> bool {
        has_room(self.left, self.shift)
    }
}

/// Whether a box can move that far with this much room.
pub fn has_room([top, right, bottom, left]: [f32; 4], [x, y]: [f32; 2]) -> bool {
    // Rounding is no reason to go somewhere else.
    const ENOUGH: f32 = -0.02;
    top + y >= ENOUGH && right - x >= ENOUGH && bottom - y >= ENOUGH && left + x >= ENOUGH
}

/// One of the styles that a box can have: its own, or those of what it tries.
fn option(base: &Rc<ComputedStyle>, index: usize, around: Flow) -> Option<Rc<ComputedStyle>> {
    let Some(index) = index.checked_sub(1) else { return Some(base.clone()) };
    let anchor = base.anchor.as_ref()?;
    let mut style = ComputedStyle::clone(base);
    match &anchor.tries.as_ref()?[index] {
        Try::Area(area) => Rc::make_mut(style.anchor.get_or_insert_default()).area = Some(*area),
        Try::Turned(name, tactics) => {
            if name.is_some() {
                style.take_place(anchor.options.as_ref()?.get(index)?.as_ref()?);
            }
            tactics.iter().for_each(|tactic| style.turn_around(*tactic, around));
        }
    }
    Some(style.into())
}

/// Whether others could be placed next to something in here.
fn has_names(fragment: &Fragment) -> bool {
    fragment.style.anchor.as_ref().is_some_and(|anchor| anchor.names.is_some())
        || fragment.children.iter().any(has_names)
}

/// What a function comes to, given the containing block and the anchor.
fn measure(
    of: AnchorUse,
    function: &AnchorFunction,
    asking: &Asking,
    block: Rect,
    anchor: Rect,
) -> Option<f32> {
    let axis = usize::from(of.is_vertical());
    let flow = |base| if base == Base::Own { asking.own } else { asking.around };
    match function.ask {
        AnchorAsk::Size(length) => {
            let axis = match length {
                None => axis,
                Some(AnchorLength::Width) => 0,
                Some(AnchorLength::Height) => 1,
                Some(AnchorLength::Block(base)) => usize::from(!flow(base).writing.is_vertical()),
                Some(AnchorLength::Inline(base)) => usize::from(flow(base).writing.is_vertical()),
            };
            Some(size(anchor, axis))
        }
        AnchorAsk::Place(side) => {
            let AnchorUse::Inset(property) = of else { return None };
            let is_end = matches!(property, 1 | 2);
            let part = match side {
                AnchorSide::Inside => f32::from(is_end),
                AnchorSide::Outside => f32::from(!is_end),
                AnchorSide::Side(side) if side % 2 == property % 2 => f32::from(matches!(side, 1 | 2)),
                AnchorSide::Side(_) => return None,
                AnchorSide::Part(part, base) => {
                    if flow(base).ends()[axis] {
                        1.0 - part
                    } else {
                        part
                    }
                }
            };
            let line = start(anchor, axis) + size(anchor, axis) * part;
            Some(if is_end { end(block, axis) - line } else { line - start(block, axis) })
        }
    }
}
