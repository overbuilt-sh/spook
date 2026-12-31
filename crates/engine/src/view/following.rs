//! What animations follow when something scrolls:
//! <https://drafts.csswg.org/scroll-animations-1/>
//!
//! This only knows where things are. When that counts is up to frames, so that
//! nothing here ever asks for one.

use super::View;
use crate::laid::{Laid, all_around};
use crate::scroll::{Bounds, Hold, ends, join};
use spook_animation::{Line, LineKind, LineSource, Place, Stuck, Subject, Target};
use spook_css::timeline::{Axis, Declared, Extent, Timeline};
use spook_css::{ComputedStyle, StyleMap, WritingMode};
use spook_dom::{Document, NodeId};
use spook_layout::Fragment;
use std::cell::OnceCell;
use std::collections::HashSet;
use std::rc::Rc;

/// A box that scrolls, along one axis. All places are from where its content
/// starts, which can be at the right or at the bottom.
struct Room {
    along: usize,
    is_turned: bool,
    at: f64,
    limits: [f64; 2],
    /// Where the padding box is on the page, and how long.
    start: f64,
    size: f64,
    /// `scroll-padding`
    padding: [f64; 2],
}

impl Room {
    /// Two places on the page, in the order in which they are scrolled to.
    fn ends_from_start(&self, ends: [f32; 2]) -> [f64; 2] {
        let [from, to] = ends.map(|at| f64::from(at) - self.start);
        if self.is_turned { [self.size - to, self.size - from] } else { [from, to] }
    }

    fn stuck(&self, hold: &Hold) -> Stuck {
        let [start, end] = self.ends_from_start(hold.edges);
        let [first, last] = self.ends_from_start(hold.inside);
        let line = |line: Option<f32>| line.map(|at| self.ends_from_start([at, at])[0]);
        let mut lines = hold.lines.map(line);
        if self.is_turned {
            lines.reverse();
        }
        Stuck {
            until: lines[1].map_or(f64::NEG_INFINITY, |line| end - line),
            above: (start - first).max(0.0),
            from: lines[0].map_or(f64::INFINITY, |line| start - line),
            below: (last - end).max(0.0),
        }
    }
}

/// The box of what is in view, without any transforms, and what moves it.
struct Seen {
    bounds: Bounds,
    mover: Option<u32>,
}

/// Whether an axis goes across or down.
fn along(axis: Axis, writing: WritingMode) -> usize {
    match axis {
        Axis::X => 0,
        Axis::Y => 1,
        Axis::Inline => usize::from(writing.is_vertical()),
        Axis::Block => usize::from(!writing.is_vertical()),
    }
}

fn declared(style: Option<&Rc<ComputedStyle>>) -> Option<&Rc<Declared>> {
    style?.motion.as_ref()?.declared.as_ref()
}

/// What a name in the style of something stands for.
fn declared_by(target: Target, timeline: Timeline) -> Option<LineKind> {
    match timeline {
        Timeline::Scroll(_, axis) => Some(LineKind::Scroll(LineSource::Own(target), axis)),
        Timeline::View(axis, inset) => Some(LineKind::View(target, axis, inset)),
        _ => None,
    }
}

/// Finds the box with a style, and where it is in the one around it.
fn inside<'a>(
    fragment: &'a Fragment,
    style: &Rc<ComputedStyle>,
    [x, y]: [f32; 2],
) -> Option<(&'a Fragment, [f32; 2])> {
    let mut children = fragment.children.iter();
    children.find_map(|child| {
        let at = [x + child.rect.x, y + child.rect.y];
        if Rc::ptr_eq(&child.style, style) {
            return Some((child, at));
        }
        let is_own = child.node.is_none() || child.node == fragment.node;
        if is_own { inside(child, style, at) } else { None }
    })
}

impl View {
    /// Finds out what styles want animations to follow, as names and what is
    /// around an element can mean something else by now.
    pub(super) fn follow_names(&self) {
        let key = {
            let animations = self.motion.animations.borrow();
            if !animations.has_askers() {
                return;
            }
            let key = [self.restyled.get(), self.document.borrow().version()];
            if !animations.has_new_askers() && self.followed.get() == Some(key) {
                return;
            }
            key
        };
        self.followed.set(Some(key));
        let askers = self.motion.animations.borrow_mut().askers();
        let (document, styles) = (self.document.borrow(), self.styles.borrow());
        let named = OnceCell::new();
        for (handle, owner, wanted) in askers {
            let kind = match wanted {
                Timeline::Auto | Timeline::None => None,
                Timeline::Scroll(scroller, axis) => {
                    use spook_css::timeline::Scroller::{Nearest, Own, Root};
                    let source = match scroller {
                        Nearest => LineSource::Nearest(owner),
                        Root => LineSource::Root,
                        Own => LineSource::Own(owner),
                    };
                    Some(LineKind::Scroll(source, axis))
                }
                Timeline::View(axis, inset) => Some(LineKind::View(owner, axis, inset)),
                Timeline::Named(name) => self.find_named(&document, styles.map(), owner, &name, &named),
            };
            self.motion.animations.borrow_mut().follow(&handle, kind);
        }
    }

    /// <https://drafts.csswg.org/scroll-animations-1/#timeline-scoping>
    fn find_named(
        &self,
        document: &Document,
        styles: &StyleMap,
        (node, part): Target,
        name: &str,
        named: &OnceCell<Vec<NodeId>>,
    ) -> Option<LineKind> {
        let of_part = || declared(styles.get(&node)?.parts.as_ref()?.get(part?))?.find(name);
        if let Some(found) = of_part() {
            return declared_by((node, part), found);
        }
        let hides = |node: NodeId| declared(styles.get(&node)).is_some_and(|own| own.scope.covers(name));
        for around in document.flat_ancestors(node) {
            if let Some(found) = declared(styles.get(&around)).and_then(|own| own.find(name)) {
                return declared_by((around, None), found);
            }
            let is_top = document.flat_parent(around).is_none_or(|up| up == self.root);
            if !is_top && !hides(around) {
                continue;
            }
            // The last one in there that no other scope keeps to itself.
            let all = named.get_or_init(|| self.with_names(document, styles));
            return all.iter().rev().find_map(|inner| {
                let found = declared(styles.get(inner))?.find(name)?;
                let mut way = document.flat_ancestors(*inner);
                let end = way.find(|step| *step == around || hides(*step));
                if end == Some(around) { declared_by((*inner, None), found) } else { None }
            });
        }
        None
    }

    /// The elements that give timelines a name, in the order of the tree.
    fn with_names(&self, document: &Document, styles: &StyleMap) -> Vec<NodeId> {
        let all: HashSet<NodeId> = styles.timeline_namers().collect();
        // Scrolling can ask for this in each frame, so the rest is left out.
        let around = all_around(document, &all);
        let mut found = Vec::new();
        let mut open = vec![self.root];
        while let Some(node) = open.pop() {
            #[cfg(test)]
            tests::VISITED.set(tests::VISITED.get() + 1);
            if all.contains(&node) {
                found.push(node);
            }
            let start = open.len();
            open.extend(document.flat_children(node).filter(|child| around.contains(child)));
            open[start..].reverse();
        }
        found
    }

    /// Finds out how far everything is that animations follow. Once a frame
    /// began it `is_late`: only what has other boxes than before counts then,
    /// and animations go on at once. Returns whether anything has changed.
    pub(super) fn sample(&self, is_late: bool) -> bool {
        if !self.motion.animations.borrow().has_lines() {
            return false;
        }
        let laid = self.ranged();
        self.follow_names();
        let lines = self.motion.animations.borrow_mut().take_lines();
        let mut is_new = false;
        for line in lines {
            is_new |= line.set_place(self.place_of(&laid, &line), is_late);
        }
        if is_new && is_late {
            self.motion.animations.borrow_mut().catch_up();
        }
        is_new
    }

    /// The same for one that a script has just made.
    pub(super) fn sample_line(&self, line: &Rc<Line>) {
        self.motion.animations.borrow_mut().add_line(line);
        let laid = self.ranged();
        line.set_place(self.place_of(&laid, line), false);
    }

    /// What scrolls something along, or `Some(None)` for the page. `None` if
    /// there is nothing.
    pub(super) fn source_of(&self, laid: &Laid, line: &Line) -> Option<Option<NodeId>> {
        let nearest = |target: Target, axis: Axis| {
            let seen = self.seen(laid, target)?;
            Some(self.nearest(laid, seen.mover, axis))
        };
        match &line.kind {
            LineKind::Scroll(LineSource::Nothing, _) => None,
            LineKind::Scroll(LineSource::Root, _) => Some(None),
            LineKind::Scroll(LineSource::Own((node, _)), _) => Some(Some(*node)),
            LineKind::Scroll(LineSource::Nearest(target), axis) | LineKind::View(target, axis, _) => {
                nearest(*target, *axis)
            }
        }
    }

    fn place_of(&self, laid: &Laid, line: &Line) -> Option<Place> {
        let source = self.source_of(laid, line)?;
        let (target, axis, inset) = match &line.kind {
            // Nobody knows the boxes of parts well enough to scroll them.
            LineKind::Scroll(LineSource::Own((_, Some(_))), _) => return None,
            LineKind::Scroll(_, axis) => {
                let Room { at, limits, .. } = self.room(laid, source, *axis)?;
                return Some(Place { at, limits, subject: None });
            }
            LineKind::View(target, axis, inset) => (*target, *axis, inset),
        };
        let room = self.room(laid, source, axis)?;
        let Seen { bounds, mover } = self.seen(laid, target)?;
        let edges = room.ends_from_start([bounds[room.along], bounds[room.along + 2]]);
        let mut stuck = [None; 2];
        // What sticks in a box that scrolls the other way does not move with this one.
        if self.nearest_of_all(laid, mover) == source {
            let held = laid.movers.sticky_around(mover, room.along).map(|hold| room.stuck(&hold));
            stuck.iter_mut().zip(held).for_each(|(place, held)| *place = Some(held));
        }
        // Styles have counted that already.
        let zoom = if line.is_styled { 1.0 } else { self.zoom_of(target.0) };
        let cut = |side: &Option<Extent>, usual: f64| match side {
            Some(side) => f64::from(side.computed().zoomed(zoom).resolve(room.size as f32)),
            None => usual,
        };
        let port = [cut(&inset[0], room.padding[0]), room.size - cut(&inset[1], room.padding[1])];
        Some(Place { at: room.at, limits: room.limits, subject: Some(Subject { edges, port, stuck }) })
    }

    fn room(&self, laid: &Laid, scroller: Option<NodeId>, axis: Axis) -> Option<Room> {
        // The element around everything stands for the page.
        let scroller = scroller.filter(|node| self.document.borrow().parent(*node) != Some(self.root));
        let (style, own) = match scroller {
            Some(node) => {
                let style = self.styles.borrow().map().get(&node)?.clone();
                (style, Some(laid.movers.of_node(node)?.1))
            }
            // All of a page is on paper, so that nothing scrolls it.
            None if laid.is_print => return None,
            None => (laid.tree.root.as_ref()?.style.clone(), None),
        };
        let along = along(axis, style.writing);
        if own.is_some_and(|own| !own.overflow[along].scrolls()) {
            return None;
        }
        let port = own.map_or_else(|| laid.movers.port(None), |own| own.port);
        let [least, most] = own.map_or(laid.movers.range, |own| own.range)[along].map(f64::from);
        let is_turned = if own.is_some() { ends(&style)[along] } else { least < 0.0 };
        let (start, size) = if along == 0 { (port.x, port.width) } else { (port.y, port.height) };
        let sides = &style.scroll.padding;
        let sides = if along == 0 { [&sides.left, &sides.right] } else { [&sides.top, &sides.bottom] };
        let mut padding = sides.map(|side| side.as_ref().map_or(0.0, |side| f64::from(side.resolve(size))));
        let at = f64::from(self.offset(scroller)[along]);
        let (mut at, mut limits) = (at, [least, most]);
        if is_turned {
            padding.reverse();
            (at, limits) = (0.0 - at, [0.0 - most, 0.0 - least]);
        }
        Some(Room { along, is_turned, at, limits, start: start.into(), size: size.into(), padding })
    }

    /// The closest box from `mover` outwards that scrolls in any direction, or
    /// `None` for the page.
    fn nearest_of_all(&self, laid: &Laid, mover: Option<u32>) -> Option<NodeId> {
        laid.movers.scroller_around(mover).and_then(|index| laid.movers.movers[index as usize].node)
    }

    /// The closest box from `mover` outwards that scrolls along an axis, or
    /// `None` for the page.
    fn nearest(&self, laid: &Laid, mut mover: Option<u32>, axis: Axis) -> Option<NodeId> {
        let styles = self.styles.borrow();
        while let Some(index) = laid.movers.scroller_around(mover) {
            let found = &laid.movers.movers[index as usize];
            if let (Some(node), Some(scroller)) = (found.node, found.scroller())
                && let Some(style) = styles.map().get(&node)
                && scroller.overflow[along(axis, style.writing)].scrolls()
            {
                return Some(node);
            }
            mover = found.around.mover;
        }
        None
    }

    fn seen(&self, laid: &Laid, (node, part): Target) -> Option<Seen> {
        let document = self.document.borrow();
        let places = laid.places(&document, node);
        let first = places.first()?;
        let bounds = |[x, y]: [f32; 2], [width, height]: [f32; 2]| [x, y, x + width, y + height];
        let Some(part) = part else {
            let start = bounds(first.corner, first.size);
            let all = places.iter().fold(start, |all, place| join(all, bounds(place.corner, place.size)));
            return Some(Seen { bounds: all, mover: first.link.mover });
        };
        let (fragment, _, link) = laid.locate(&document, node)?;
        let style = self.styles.borrow().map().get(&node)?.parts.as_ref()?.get(part)?.clone();
        let (own, at) = inside(fragment, &style, first.corner)?;
        // Parts are in the element, so that this can scroll them.
        let mover = laid.movers.scroller(fragment).or(link.mover);
        Some(Seen { bounds: bounds(at, [own.rect.width, own.rect.height]), mover })
    }
}

#[cfg(test)]
mod tests {
    use crate::Page;
    use std::cell::Cell;

    thread_local! {
        /// How many nodes were looked at for the names of timelines.
        pub static VISITED: Cell<usize> = const { Cell::new(0) };
    }

    #[test]
    fn names_of_timelines_are_not_looked_for_in_the_whole_page() {
        let mut page = Page::new(200.0, 200.0);
        page.load_html(
            "<!doctype html><style>
            @keyframes k { from { opacity: 0 } to { opacity: 1 } }
            body { margin: 0; timeline-scope: --it }
            #box { height: 100px; overflow: auto; scroll-timeline: --it }
            #in { height: 1100px }
            #t { animation: k linear both; animation-timeline: --it }
            </style><p id=t>text</p><section><div id=box><div id=in></div></div></section>
            <main></main><script>
                document.querySelector('main').innerHTML = '<p>row</p>'.repeat(3000);
            </script>",
            None,
        );
        page.wait();
        page.scene(1.0);
        VISITED.set(0);
        for step in 1..5 {
            page.evaluate(&format!("box.scrollTop = {step}00; 0")).unwrap();
            page.wait();
            page.scene(1.0);
            let now: f32 = page.evaluate("getComputedStyle(t).opacity").unwrap().parse().unwrap();
            assert!((now - step as f32 / 10.0).abs() < 0.01, "{now} at {step}");
        }
        let visited = VISITED.get();
        assert!(visited > 0 && visited < 200, "{visited} nodes for four steps");
    }
}
