//! Places where scrolling likes to end: <https://drafts.csswg.org/css-scroll-snap-1/>

use crate::scroll::{Bounds, clamp, join};
use spook_css::scroll::{ScrollStyle, SnapAlign, SnapAxis};
use spook_css::{ComputedStyle, Edges, LengthPercentage, WritingMode};
use spook_dom::NodeId;
use spook_layout::Rect;
use std::cmp::Ordering;
use std::collections::HashMap;

/// What is snapped to in the block and in the inline direction.
type Targets = [Option<NodeId>; 2];

/// What decides between boxes that are in the same place.
pub struct Order<'a> {
    /// The highest one goes first.
    pub rank: &'a dyn Fn(NodeId) -> u8,
    /// Whether the first one is around the second one.
    pub holds: &'a dyn Fn(NodeId, NodeId) -> bool,
}

/// Where to go after a layout.
pub struct Again {
    pub to: [f32; 2],
    /// The boxes that this stays with.
    pub kept: Targets,
}

/// Last delivered predictions and settled targets. Keep only the final
/// destination of repeated scroll requests within a rendering update.
#[derive(Default)]
pub struct Events {
    seen: HashMap<Option<NodeId>, [Targets; 2]>,
    pending: Vec<(Option<NodeId>, Targets, bool)>,
    /// What had the focus, and what the addresses pointed at, when all that
    /// was chosen.
    marked: (Option<NodeId>, Vec<NodeId>),
}

impl Events {
    pub fn clear_missing(&mut self, tree: &crate::scroll::Tree) {
        let missing = |node| match node {
            Some(node) => tree.of_node(node).is_none_or(|(_, s)| s.snaps.is_none()),
            None => tree.snaps.is_none(),
        };
        self.pending.retain(|item| !missing(item.0));
        for &node in self.seen.keys() {
            if missing(node) {
                self.pending.push((node, [None; 2], true));
            }
        }
    }

    /// Everything has to be chosen again if something else has the focus.
    pub fn mark(&mut self, focused: Option<NodeId>, targets: Vec<NodeId>) -> bool {
        let marked = (focused, targets);
        let is_same = self.marked == marked;
        self.marked = marked;
        is_same
    }

    /// What was snapped to last, which goes before others that come to the same
    /// place later.
    pub fn chosen(&self, node: Option<NodeId>) -> Targets {
        let pending = self.pending.iter().find(|item| item.0 == node && item.2).map(|item| item.1);
        pending.or_else(|| Some(self.seen.get(&node)?[1])).unwrap_or_default()
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub fn update(&mut self, node: Option<NodeId>, targets: Targets, settled: bool) {
        if let Some(item) = self.pending.iter_mut().find(|item| item.0 == node) {
            *item = (node, targets, settled);
            return;
        }
        let [prediction, actual] = self.seen.get(&node).copied().unwrap_or_default();
        if prediction != targets || (settled && actual != targets) {
            self.pending.push((node, targets, settled));
        }
    }

    pub fn take(&mut self) -> Vec<spook_bindings::SnapChange> {
        let mut changes = Vec::new();
        for (container, targets, settled) in self.pending.drain(..) {
            let [prediction, actual] = self.seen.get(&container).copied().unwrap_or_default();
            let changing = prediction != targets;
            let changed = settled && actual != targets;
            if changing || changed {
                changes.push(spook_bindings::SnapChange { container, targets, changing, changed });
            }
            if settled && targets == [None; 2] {
                self.seen.remove(&container);
            } else {
                self.seen.insert(container, [targets, if settled { targets } else { actual }]);
            }
        }
        changes
    }
}

/// Which part of the view something has to be away at most, to attract it
/// without having to.
const NEAR: f32 = 1.0 / 3.0;
/// Places that are this close, in pixels, are the same.
const CLOSE: f32 = 0.5;

/// A box that wants to be at some place in the view.
pub struct Area {
    pub node: Option<NodeId>,
    pub bounds: Bounds,
    margin: Edges<f32>,
    /// In the block and the inline direction of the box that scrolls.
    align: [Option<SnapAlign>; 2],
    always: bool,
}

impl Area {
    pub fn new(node: Option<NodeId>, style: &ScrollStyle, bounds: Bounds) -> Option<Self> {
        style.snap_align.iter().any(Option::is_some).then(|| Self {
            node,
            bounds,
            margin: style.margin.map(|margin| margin.resolve(0.0)),
            align: style.snap_align,
            always: style.snap_always,
        })
    }
}

/// What one of them means for scrolling. All of it is in offsets, across and down.
struct Stop {
    node: Option<NodeId>,
    /// Where it is as it wants to be.
    at: [Option<f32>; 2],
    /// Where its start and its end reach the start of the view.
    span: [[f32; 2]; 2],
    always: bool,
}

/// Where a box likes to be scrolled to.
pub struct Snaps {
    vertical: bool,
    /// Whether it has to end at one of them, for axes that care at all.
    is_mandatory: [Option<bool>; 2],
    /// The size of the view.
    size: [f32; 2],
    stops: Vec<Stop>,
}

/// Where scrolling wants to go.
#[derive(Clone, Copy, Debug)]
pub struct Aim {
    pub from: [f32; 2],
    pub to: [f32; 2],
    /// Whether it goes some way from where it is, so that it must not end there
    /// again if there is something on the way.
    pub is_directed: bool,
}

impl Snaps {
    /// Column markers share a node, so resolve the individual box before
    /// normal snap collection merges fragments by node.
    pub fn marker(group: &ComputedStyle, port: Rect, range: [[f32; 2]; 2], area: Area) -> [Option<f32>; 2] {
        Self::new(group, port, range, vec![area]).map_or([None; 2], |s| s.stops[0].at)
    }

    /// Returns `None` if the box does not care.
    pub fn new(style: &ComputedStyle, port: Rect, range: [[f32; 2]; 2], areas: Vec<Area>) -> Option<Self> {
        let kind = style.scroll.snap_type.filter(|_| !areas.is_empty())?;
        let is_vertical = style.writing.is_vertical();
        let axes = match kind.axis {
            SnapAxis::X => [true, false],
            SnapAxis::Y => [false, true],
            SnapAxis::Block => [is_vertical, !is_vertical],
            SnapAxis::Inline => [!is_vertical, is_vertical],
            SnapAxis::Both => [true; 2],
        };
        // Whether things start at the right or at the bottom.
        let is_turned = match style.writing {
            WritingMode::HorizontalTb => [style.rtl, false],
            WritingMode::VerticalRl | WritingMode::SidewaysRl => [true, style.rtl],
            WritingMode::VerticalLr => [false, style.rtl],
            WritingMode::SidewaysLr => [false, !style.rtl],
        };
        let of = |length: &Option<LengthPercentage>, size: f32| {
            length.as_ref().map_or(0.0, |length| length.resolve(size))
        };
        let Edges { top, right, bottom, left } = &style.scroll.padding;
        let (start, before, after) = (
            [port.x, port.y],
            [of(left, port.width), of(top, port.height)],
            [of(right, port.width), of(bottom, port.height)],
        );
        let size =
            [(port.width - before[0] - after[0]).max(0.0), (port.height - before[1] - after[1]).max(0.0)];
        // A box can have several pieces.
        let mut whole: Vec<Area> = Vec::with_capacity(areas.len());
        for area in areas {
            match whole.last_mut().filter(|last| last.node.is_some() && last.node == area.node) {
                Some(last) => last.bounds = join(last.bounds, area.bounds),
                None => whole.push(area),
            }
        }
        let stop = |area: Area| {
            let Area { node, bounds: [left, top, right, bottom], margin, align, always } = area;
            let edges =
                [[left - margin.left, right + margin.right], [top - margin.top, bottom + margin.bottom]];
            let span = [0, 1].map(|axis| edges[axis].map(|edge| edge - start[axis] - before[axis]));
            let at = [0, 1].map(|axis| {
                let align = align[usize::from((axis == 0) != is_vertical)].filter(|_| axes[axis])?;
                let [first, last] = [span[axis][0], span[axis][1] - size[axis]];
                let at = match align {
                    SnapAlign::Center => f32::midpoint(first, last),
                    SnapAlign::Start if is_turned[axis] => last,
                    SnapAlign::Start => first,
                    SnapAlign::End if is_turned[axis] => first,
                    SnapAlign::End => last,
                };
                Some(at.clamp(range[axis][0], range[axis][1]))
            });
            Stop { node, at, span, always }
        };
        let stops = whole.into_iter().map(stop).collect();
        let is_mandatory = axes.map(|cares| cares.then_some(kind.is_mandatory));
        Some(Self { vertical: is_vertical, is_mandatory, size, stops })
    }

    pub fn targets(&self, at: [f32; 2], order: &Order, chosen: Targets) -> Targets {
        let axes = if self.vertical { [0, 1] } else { [1, 0] };
        axes.map(|axis| self.snapped(axis, at, order, chosen).map(|(node, _)| node))
    }

    /// Where the target of an axis is in `Targets`.
    fn direction(&self, axis: usize) -> usize {
        usize::from((axis == 0) != self.vertical)
    }

    /// The closest place of all, for scrolling that has to end at one if none
    /// of them would be seen.
    fn anywhere(&self, to: [f32; 2]) -> [f32; 2] {
        if self.is_mandatory != [Some(true); 2] {
            return to;
        }
        let way = |stop: &Stop| -> f32 {
            (0..2).filter_map(|axis| Some((stop.at[axis]? - to[axis]).powi(2))).sum()
        };
        let stops = self.stops.iter().filter(|stop| stop.at != [None; 2]);
        let nearest = stops.min_by(|a, b| way(a).total_cmp(&way(b)));
        nearest.map_or(to, |stop| [0, 1].map(|axis| stop.at[axis].unwrap_or(to[axis])))
    }

    /// Where scrolling should end instead.
    pub fn place(&self, aim: Aim) -> [f32; 2] {
        let across = self.along(0, aim, aim.to[1]);
        let mut place = [across.map_or(aim.to[0], |(at, _)| at), aim.to[1]];
        let down = self.along(1, aim, place[0]);
        if across.is_none() && down.is_none() {
            return self.anywhere(place);
        }
        if let Some((down, _)) = down {
            place[1] = down;
        }
        // What it is next to may not be seen anymore.
        if across.and_then(|(_, stop)| stop).is_some_and(|stop| !self.is_seen(stop, 1, place[1])) {
            place[0] = self.along(0, aim, place[1]).map_or(aim.to[0], |(at, _)| at);
        }
        place
    }

    /// A fragment or `scrollIntoView` names a particular box. Even if another
    /// box is closer, it is this one's snap position that must be used.
    /// <https://drafts.csswg.org/css-scroll-snap-1/#choosing>
    pub fn for_element(&self, node: NodeId, aim: Aim, align: bool) -> Option<[f32; 2]> {
        let stop = self.stops.iter().find(|stop| stop.node == Some(node) && stop.at != [None; 2])?;
        let Aim { from, to, .. } = aim;
        let mut place = [0, 1].map(|axis| stop.at[axis].unwrap_or(to[axis]));
        for axis in 0..2 {
            let other = place[1 - axis];
            // Conditional reveals can ask for a small correction to a
            // partially visible card. An explicit alignment, even on the
            // other axis, requests the named box's own snap position.
            let partial = !align && from[axis] != to[axis] && self.is_seen(stop, axis, from[axis]);
            if stop.at[axis].is_none() || partial {
                // Neither an independent snap nor a correction may hide the target.
                if let Some((at, _)) = self.along(axis, aim, other)
                    && self.is_seen(stop, axis, at)
                {
                    place[axis] = at;
                } else if partial && self.is_mandatory[axis] == Some(false) {
                    place[axis] = to[axis];
                }
            } else if self.covers(stop, axis, to[axis]) && self.has_room(axis, to[axis], other) {
                place[axis] = to[axis];
            }
        }
        Some(place)
    }

    fn is_seen(&self, stop: &Stop, axis: usize, at: f32) -> bool {
        stop.span[axis][0] < at + self.size[axis] && stop.span[axis][1] > at
    }

    fn candidates(&self, axis: usize, other: f32) -> impl DoubleEndedIterator<Item = (f32, &Stop)> {
        self.stops
            .iter()
            .filter(move |stop| self.is_seen(stop, 1 - axis, other))
            .filter_map(move |stop| Some((stop.at[axis]?, stop)))
    }

    fn covers(&self, stop: &Stop, axis: usize, at: f32) -> bool {
        let [start, end] = stop.span[axis];
        let size = self.size[axis];
        end - start > size && start <= at && end >= at + size
    }

    /// Inside a large snap area, free scrolling is allowed only where the
    /// neighboring snap positions are farther apart than the snapport.
    fn has_room(&self, axis: usize, at: f32, other: f32) -> bool {
        let (mut before, mut after) = (f32::NEG_INFINITY, f32::INFINITY);
        for (there, _) in self.candidates(axis, other) {
            if there <= at {
                before = before.max(there);
            }
            if there >= at {
                after = after.min(there);
            }
        }
        after - before > self.size[axis]
    }

    /// The same for one axis, if anything there attracts it. `other` is where it
    /// goes on the other one.
    fn along(&self, axis: usize, aim: Aim, other: f32) -> Option<(f32, Option<&Stop>)> {
        let is_mandatory = self.is_mandatory[axis]?;
        let (from, to, size) = (aim.from[axis], aim.to[axis], self.size[axis]);
        let stops = || self.candidates(axis, other);
        let way = if aim.is_directed { to - from } else { 0.0 };
        let is_ahead = |at: f32| (at - from) * way.signum() > CLOSE;
        if way != 0.0 {
            let on_the_way = |at: f32| is_ahead(at) && (to - at) * way.signum() >= 0.0;
            let first = stops()
                .filter(|(at, stop)| stop.always && on_the_way(*at))
                .min_by(|(a, _), (b, _)| (a - from).abs().total_cmp(&(b - from).abs()));
            if let Some((at, stop)) = first {
                return Some((at, Some(stop)));
            }
        }
        // Something larger than the view can be read in peace.
        if stops().any(|(_, stop)| self.covers(stop, axis, to)) && self.has_room(axis, to, other) {
            return Some((to, None));
        }
        // Both ends of something larger than the view are good places, too.
        let ends = || {
            let large = stops().filter(|(_, stop)| stop.span[axis][1] - stop.span[axis][0] > size);
            large.flat_map(|(_, stop)| [(stop.span[axis][0], stop), (stop.span[axis][1] - size, stop)])
        };
        let nearest = |ahead: bool| {
            { stops().chain(ends()) }
                .filter(|(at, _)| !ahead || is_ahead(*at))
                .min_by(|(a, _), (b, _)| (a - to).abs().total_cmp(&(b - to).abs()))
        };
        let (at, stop) =
            Some(way != 0.0).filter(|ahead| *ahead).and_then(nearest).or_else(|| nearest(false))?;
        (is_mandatory || (at - to).abs() <= size * NEAR).then_some((at, Some(stop)))
    }

    /// Which box was snapped, and how far into it if it filled the snapport
    /// without being at its specified alignment.
    fn snapped(
        &self,
        axis: usize,
        at: [f32; 2],
        order: &Order,
        chosen: Targets,
    ) -> Option<(NodeId, Option<f32>)> {
        self.is_mandatory[axis]?;
        let other = at[1 - axis];
        let aligned =
            |stop: &Stop, axis: usize| stop.at[axis].is_some_and(|there| (there - at[axis]).abs() < CLOSE);
        // Overlapping areas share the same gap between neighboring stops.
        let mut room = None;
        let there = self.candidates(axis, other).map(|(_, stop)| stop).filter(|stop| {
            aligned(stop, axis)
                || self.covers(stop, axis, at[axis])
                    && *room.get_or_insert_with(|| self.has_room(axis, at[axis], other))
        });
        let there: Vec<(u8, &Stop)> = there.map(|stop| (stop.node.map_or(0, order.rank), stop)).collect();
        let chosen = chosen[self.direction(axis)];
        let known = there.iter().find(|(_, stop)| chosen.is_some() && stop.node == chosen);
        let stop = match known {
            Some((_, stop)) => *stop,
            None => {
                let best = there.iter().map(|(rank, _)| *rank).max()?;
                // The first one of the best.
                let first = |inside: Option<NodeId>| {
                    let is_inside = |stop: &Stop| match (inside, stop.node) {
                        (Some(outer), Some(node)) => outer != node && (order.holds)(outer, node),
                        (outer, _) => outer.is_none(),
                    };
                    let all = there.iter().rev().filter(|(rank, stop)| *rank == best && is_inside(stop));
                    all.map(|(_, stop)| *stop).max_by_key(|stop| aligned(stop, 1 - axis))
                };
                let mut stop = first(None)?;
                // What is in it says more about the place.
                while let Some(inner) = stop.node.and_then(|node| first(Some(node))) {
                    stop = inner;
                }
                stop
            }
        };
        let inside = (!aligned(stop, axis)).then_some(at[axis] - stop.span[axis][0]);
        Some((stop.node?, inside))
    }

    /// Where to go from `at`, which was right for `before`, now that everything
    /// may be elsewhere. Of several boxes that were there, the one that was
    /// `chosen` counts, or else the first by `order`.
    pub fn again(
        &self,
        before: Option<&Self>,
        at: [f32; 2],
        range: [[f32; 2]; 2],
        order: &Order,
        chosen: Targets,
    ) -> Again {
        let base = clamp(at, range);
        // Recover both boxes before checking visibility: a box snapped in
        // both axes can move to a different row and column at the same time.
        let mut keep = [0, 1].map(|axis| {
            let (node, inside) = before?.snapped(axis, at, order, chosen)?;
            let stop = self.stops.iter().find(|stop| stop.node == Some(node))?;
            let aligned = stop.at[axis]?;
            let [start, end] = stop.span[axis];
            let [least, most] = range[axis];
            let first = start.max(least);
            let last = (end - self.size[axis]).min(most);
            // Only the side that it wants to be at is another one, and it can
            // still be read.
            let is_turned = || {
                let was = before.and_then(|b| b.stops.iter().find(|stop| stop.node == Some(node)));
                was.is_some_and(|was| was.span[axis] == stop.span[axis] && was.at[axis] != stop.at[axis])
            };
            let position = match inside {
                Some(by) if first <= last => (start + by).clamp(first, last),
                None if self.covers(stop, axis, base[axis]) && is_turned() => base[axis],
                _ => aligned,
            };
            Some((stop, aligned, position))
        });
        let mut to = [0, 1].map(|axis| keep[axis].map_or(base[axis], |(_, _, position)| position));
        // If two boxes went too far apart, the better one counts for both axes.
        if let [Some((across, ..)), Some((down, ..))] = keep
            && across.node != down.node
            && !(self.is_seen(across, 1, to[1]) && self.is_seen(down, 0, to[0]))
        {
            let rank = |stop: &Stop| stop.node.map_or(0, order.rank);
            let (axis, stop) = match rank(across).cmp(&rank(down)) {
                Ordering::Greater => (0, across),
                Ordering::Equal if self.vertical => (0, across),
                _ => (1, down),
            };
            keep[1 - axis] = stop.at[1 - axis].map(|at| (stop, at, at));
            to[1 - axis] = stop.at[1 - axis].unwrap_or(base[1 - axis]);
        }
        let (mut kept, mut is_found) = ([None; 2], false);
        for axis in 0..2 {
            let other = to[1 - axis];
            if let Some((stop, aligned, position)) = keep[axis]
                && self.is_seen(stop, 1 - axis, other)
            {
                if position != aligned && !self.has_room(axis, position, other) {
                    to[axis] = aligned;
                }
                kept[self.direction(axis)] = stop.node;
                is_found = true;
                continue;
            }
            to[axis] = base[axis];
            if self.is_mandatory[axis] == Some(true) {
                let aim = Aim { from: to, to, is_directed: false };
                if let Some((there, _)) = self.along(axis, aim, other) {
                    (to[axis], is_found) = (there, true);
                }
            }
        }
        if !is_found {
            to = self.anywhere(to);
        }
        Again { to, kept }
    }
}
