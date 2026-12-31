//! Finds only the text that matters for a caret or a selection. With every letter
//! that someone types there is a new layout, and gathering all text of a long page
//! for each takes long. What is found this way knows where it ends, so that whoever
//! needs more looks through everything instead.

use super::{Paragraph, Point, TextStep, Texts, View, around, leads_to};
use crate::geometry::{Around, bounds};
use crate::laid::Laid;
use crate::scroll::Tree;
use crate::view::is_checking;
use spook_css::Viewport;
use spook_dom::{Document, NodeId};
use spook_layout::{Fragment, FragmentContent};
use std::collections::HashSet;

/// Blocks with more nodes than this are not looked at on their own.
const MAX_NODES: usize = 4096;
/// How many pieces of text to find on each side of a paragraph. Lines without text
/// count too, and are all passed at once.
const MORE: usize = 16;

/// Which boxes to look for text in.
pub enum Choice<'a> {
    All,
    /// Those of these elements.
    Elements(&'a HashSet<NodeId>),
    Boxes(&'a HashSet<*const Fragment>),
    /// Those of these nodes, and others unless they are on one side of an area.
    Band(&'a HashSet<NodeId>, &'a dyn Fn(&Fragment, Around) -> Option<usize>),
}

/// Whether to go into a box.
pub enum Course {
    In,
    Past,
    /// There is text on this side, 0 or 1, which is left out.
    Beyond(usize),
}

impl Choice<'_> {
    pub fn way(&self, child: &Fragment, around: Around) -> Course {
        let is_in = match self {
            Self::All => true,
            Self::Elements(elements) => leads_to(child, elements),
            Self::Boxes(boxes) => boxes.contains(&std::ptr::from_ref(child)),
            Self::Band(near, side) => match is_of(child, near) {
                Some(true) => true,
                _ => return side(child, around).map_or(Course::In, Course::Beyond),
            },
        };
        if is_in { Course::In } else { Course::Past }
    }
}

/// Whether a box belongs to one of these nodes, or a piece of text is from one.
/// Some boxes belong to none.
fn is_of(fragment: &Fragment, nodes: &HashSet<NodeId>) -> Option<bool> {
    let node = match &fragment.content {
        FragmentContent::Text { origin: Some(origin), .. } => Some(origin.node),
        _ => fragment.node,
    };
    node.map(|node| nodes.contains(&node))
}

/// Whether a fragment is text that is part of [`Texts`]. `None` if it is no text.
fn is_shown_text(fragment: &Fragment) -> Option<bool> {
    match &fragment.content {
        FragmentContent::Text { origin, .. } => Some(origin.is_some() && fragment.style.visible),
        _ => None,
    }
}

/// Chooses the boxes with text of some nodes, and with some more before and after.
struct Beside<'a> {
    near: &'a HashSet<NodeId>,
    movers: &'a Tree,
    chosen: HashSet<*const Fragment>,
    /// How many more to find on each side.
    left: [usize; 2],
    /// Whether something else is between those of the nodes.
    has_gap: bool,
}

impl Beside<'_> {
    fn find(&mut self, fragment: &Fragment) -> bool {
        if self.movers.hides(fragment) {
            return false;
        }
        if let Some(is_shown) = is_shown_text(fragment) {
            if is_shown {
                self.chosen.insert(fragment);
            }
            return is_shown;
        }
        let children = &*fragment.children;
        let mut ends: Option<[usize; 2]> = None;
        for (index, child) in children.iter().enumerate() {
            if is_of(child, self.near) == Some(false) || !self.find(child) {
                continue;
            }
            if let Some([_, last]) = ends {
                self.has_gap |= children[last + 1..index].iter().any(|child| self.has_text(child));
            }
            ends = Some([ends.map_or(index, |[first, _]| first), index]);
        }
        let Some([first, last]) = ends else { return false };
        for child in children[..first].iter().rev() {
            self.take(child, 0);
        }
        for child in &children[last + 1..] {
            self.take(child, 1);
        }
        self.chosen.insert(fragment);
        true
    }

    /// Chooses the text in a box that is nearest to one side, as much as is left.
    /// Returns whether there was any.
    fn take(&mut self, fragment: &Fragment, side: usize) -> bool {
        if self.left[side] == 0 || self.movers.hides(fragment) {
            return false;
        }
        let has_any = match is_shown_text(fragment) {
            Some(is_shown) => {
                self.left[side] -= usize::from(is_shown);
                is_shown
            }
            None => {
                let children = fragment.children.iter();
                match side {
                    0 => children.rev().filter(|child| self.take(child, side)).count() > 0,
                    _ => children.filter(|child| self.take(child, side)).count() > 0,
                }
            }
        };
        if has_any {
            self.chosen.insert(fragment);
        }
        has_any
    }

    fn has_text(&self, fragment: &Fragment) -> bool {
        !self.movers.hides(fragment)
            && is_shown_text(fragment)
                .unwrap_or_else(|| fragment.children.iter().any(|child| self.has_text(child)))
    }
}

/// The texts of some nodes, whose ancestors have to be there too, and `more` pieces
/// of text on both sides. `None` if none of the nodes shows any.
pub fn beside(laid: &Laid, near: &HashSet<NodeId>, more: usize) -> Option<Texts> {
    let root = laid.tree.root.as_ref()?;
    let chosen = HashSet::new();
    let mut beside = Beside { near, movers: &laid.movers, chosen, left: [more; 2], has_gap: false };
    let has_any = beside.find(root);
    let mut texts = Texts { missing: beside.left.map(|left| left == 0), ..Texts::default() };
    if has_any {
        texts.walk(root, &laid.movers, Around::default(), &Choice::Boxes(&beside.chosen));
    }
    if is_checking() {
        texts.check(&Texts::of(root, &laid.movers), near);
    }
    (has_any && (more == 0 || !beside.has_gap)).then_some(texts)
}

/// The texts of one node.
pub fn only(laid: &Laid, document: &Document, node: NodeId) -> Option<Texts> {
    beside(laid, &around(document, node), 0)
}

/// Some nodes with all that is in them and around them, if that is not too much.
pub fn subtrees(document: &Document, roots: &[NodeId]) -> Option<HashSet<NodeId>> {
    let mut near: HashSet<NodeId> = roots.iter().flat_map(|node| document.flat_ancestors(*node)).collect();
    let mut work = roots.to_vec();
    let mut count = 0;
    while let Some(next) = work.pop() {
        near.insert(next);
        for child in document.flat_children(next) {
            count += 1;
            if count > MAX_NODES {
                return None;
            }
            work.push(child);
        }
    }
    Some(near)
}

impl Texts {
    /// Makes sure that nothing of these nodes is missing.
    fn check(&self, all: &Self, nodes: &HashSet<NodeId>) {
        let runs = |texts: &Self, node: &NodeId| {
            let own = texts.of_node.get(node).into_iter().flatten();
            own.map(|run| texts.runs[*run].address).collect::<Vec<_>>()
        };
        for node in nodes {
            assert_eq!(runs(self, node), runs(all, node), "not all text of {node:?} was found");
        }
    }

    /// The node at a place in the order, where `None` is before the first one.
    pub fn node_at(&self, index: Option<usize>) -> Option<NodeId> {
        let node = index.and_then(|index| self.order.get(index)).copied();
        if node.is_none() && self.missing[usize::from(index.is_some())] {
            self.lacks.set(true);
        }
        node
    }

    /// Whether these are not all texts of the page.
    pub fn is_partial(&self) -> bool {
        self.missing != [false; 2]
    }

    /// Whether the nearest line in the box of an element may be another one than that
    /// which was found, so far away from the caret, or that there is none.
    pub fn may_miss_line(&self, node: NodeId, forward: bool, by: Option<f32>) -> bool {
        match by {
            Some(by) => self.reach.is_some_and(|reach| by > reach),
            None => self.cut.get(&node).is_some_and(|cut| cut[usize::from(forward)]),
        }
    }
}

impl View {
    /// The place where a caret shows that is somewhere in the document, and the text
    /// there. `None` if that takes more than the text next to it, or if all texts are
    /// known already.
    pub(super) fn caret_texts(&self, laid: &Laid, document: &Document, at: Point) -> Option<(Texts, Point)> {
        if laid.has_texts() {
            return None;
        }
        let find = |roots: &[NodeId], more: usize| beside(laid, &subtrees(document, roots)?, more);
        let texts = match document.text(at.0) {
            // Where a line ends, the caret may be in what comes next.
            Some(text) => find(&[at.0], usize::from(text.ends_with('\n'))).or_else(|| {
                let sides = [document.previous_sibling(at.0), document.next_sibling(at.0)];
                find(&sides.into_iter().flatten().collect::<Vec<_>>(), 0)
            }),
            None => {
                let first = (at.1 as usize).saturating_sub(1);
                let count = if at.1 == 0 { 1 } else { 2 };
                let mut roots: Vec<NodeId> = document.children(at.0).skip(first).take(count).collect();
                if roots.is_empty() {
                    roots.push(at.0);
                }
                find(&roots, 0)
            }
        }?;
        let to = texts.resolve(document, at)?;
        if texts.lacks.get() {
            return None;
        }
        if is_checking() {
            let all = Texts::of(laid.tree.root.as_ref()?, &laid.movers);
            assert_eq!(Some(to), all.resolve(document, at), "the caret at {at:?} shows somewhere else");
        }
        Some((texts, to))
    }

    /// Where a place in the text goes with a key, if the text next to it is enough to
    /// know that.
    pub(super) fn step_near(
        &self,
        laid: &Laid,
        from: Point,
        step: TextStep,
        forward: bool,
        window: Viewport,
    ) -> Option<Option<Point>> {
        let to = self.find_step(laid, from, step, forward, window)?;
        if is_checking() {
            let all = Texts::of(laid.tree.root.as_ref()?, &laid.movers);
            let expected = self.step_through(laid, &all, from, step, forward);
            assert_eq!(to, expected, "{step:?} from {from:?} goes somewhere else");
        }
        Some(to)
    }

    fn find_step(
        &self,
        laid: &Laid,
        from: Point,
        step: TextStep,
        forward: bool,
        window: Viewport,
    ) -> Option<Option<Point>> {
        if step == TextStep::Document {
            return None;
        }
        let document = &*self.document.borrow();
        let (_, from) = self.caret_texts(laid, document, from)?;
        let near = subtrees(document, &[Paragraph::block(document, self, from.0)?])?;
        let mut texts = beside(laid, &near, 0)?;
        if step == TextStep::Line {
            let (index, at) = texts.run_of(document, from)?;
            let run = &texts.runs[index];
            let along = run.extent(&self.fonts, at..at)[0];
            let axis = usize::from(!run.style.writing.is_vertical());
            let [x, y, width, height] = self.area_of(laid, run, [along; 2]);
            let middle = [x + width / 2.0, y + height / 2.0][axis];
            texts = self.texts_within(laid, &near, axis, middle, [window.width, window.height][axis])?;
        }
        let to = self.step_among(laid, &texts, from, step, forward);
        if !texts.lacks.get() {
            return Some(to);
        }
        // It goes on in the next paragraph, or in one after that.
        let texts = beside(laid, &near, MORE).filter(|_| step != TextStep::Line)?;
        let to = self.step_among(laid, &texts, from, step, forward);
        (!texts.lacks.get()).then_some(to)
    }

    /// The texts of some nodes, and all others with a middle that is not further from
    /// a place than that.
    fn texts_within(
        &self,
        laid: &Laid,
        near: &HashSet<NodeId>,
        axis: usize,
        middle: f32,
        reach: f32,
    ) -> Option<Texts> {
        // Some more, as lines can be high.
        let [top, bottom] = [middle - 2.0 * reach, middle + 2.0 * reach];
        let side = |fragment: &Fragment, mut around: Around| {
            let inside = fragment.children.summary();
            if !fragment.is_simple() || !inside.is_simple {
                return None;
            }
            let link = around.enter(&laid.movers, fragment);
            let [left, upper, right, lower] = inside.reach;
            let (left, upper) = (left.min(0.0), upper.min(0.0));
            let (right, lower) = (right.max(fragment.rect.width), lower.max(fragment.rect.height));
            let [a, b, c, d, e, f] = around.matrix();
            let corner = [a, b, c, d, a * left + c * upper + e, b * left + d * upper + f];
            let area = bounds(corner, right - left, lower - upper);
            let start = [area.x, area.y][axis] as f32 + self.moved(laid, link)[axis];
            let end = start + [area.width, area.height][axis] as f32;
            if end < top { Some(0) } else { (start > bottom).then_some(1) }
        };
        let root = laid.tree.root.as_ref()?;
        let mut texts = Texts { reach: Some(reach), ..Texts::default() };
        let cut = texts.walk(root, &laid.movers, Around::default(), &Choice::Band(near, &side));
        // They are not one after the other then.
        texts.missing = [cut != [false; 2]; 2];
        Some(texts)
    }
}
