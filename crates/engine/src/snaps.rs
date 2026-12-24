//! Places where scrolling likes to end: <https://drafts.csswg.org/css-scroll-snap-1/>

use crate::scroll::{Bounds, clamp, join};
use spook_css::scroll::{ScrollStyle, SnapAlign, SnapAxis};
use spook_css::{ComputedStyle, Edges, LengthPercentage, WritingMode};
use spook_dom::NodeId;
use spook_layout::Rect;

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
        Some(Self { is_mandatory: axes.map(|cares| cares.then_some(kind.is_mandatory)), size, stops })
    }

    /// Where scrolling should end instead.
    pub fn place(&self, aim: Aim) -> [f32; 2] {
        let across = self.along(0, aim, aim.to[1]);
        let mut place = [across.map_or(aim.to[0], |(at, _)| at), aim.to[1]];
        if let Some((down, _)) = self.along(1, aim, place[0]) {
            place[1] = down;
        }
        // What it is next to may not be seen anymore.
        if across.and_then(|(_, stop)| stop).is_some_and(|stop| !self.is_seen(stop, 1, place[1])) {
            place[0] = self.along(0, aim, place[1]).map_or(aim.to[0], |(at, _)| at);
        }
        place
    }

    fn is_seen(&self, stop: &Stop, axis: usize, at: f32) -> bool {
        stop.span[axis][0] < at + self.size[axis] && stop.span[axis][1] > at
    }

    /// The same for one axis, if anything there attracts it. `other` is where it
    /// goes on the other one.
    fn along(&self, axis: usize, aim: Aim, other: f32) -> Option<(f32, Option<&Stop>)> {
        let is_mandatory = self.is_mandatory[axis]?;
        let (from, to, size) = (aim.from[axis], aim.to[axis], self.size[axis]);
        let seen = || self.stops.iter().filter(|stop| self.is_seen(stop, 1 - axis, other));
        let stops = || seen().filter_map(|stop| Some((stop.at[axis]?, stop)));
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
        let is_covered = stops().any(|(_, stop)| {
            let [start, end] = stop.span[axis];
            end - start > size && start <= to && end >= to + size
        });
        if is_covered {
            let before = stops().map(|(at, _)| at).filter(|at| *at <= to).fold(f32::NEG_INFINITY, f32::max);
            let after = stops().map(|(at, _)| at).filter(|at| *at >= to).fold(f32::INFINITY, f32::min);
            if after - before > size {
                return Some((to, None));
            }
        }
        // Both ends of something larger than the view are good places, too.
        let ends = || {
            let large = seen()
                .filter(|stop| stop.at[axis].is_some() && stop.span[axis][1] - stop.span[axis][0] > size);
            large.flat_map(|stop| [(stop.span[axis][0], stop), (stop.span[axis][1] - size, stop)])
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

    /// Where to go from `at`, which was right for `before`, now that everything
    /// may be elsewhere. Of several boxes that were there, the one with the
    /// highest `rank` counts.
    pub fn again(
        &self,
        before: Option<&Self>,
        at: [f32; 2],
        range: [[f32; 2]; 2],
        rank: &dyn Fn(NodeId) -> u8,
    ) -> [f32; 2] {
        let mut to = clamp(at, range);
        for axis in 0..2 {
            let is_there = |stop: &Stop, axis: usize| {
                stop.at[axis].is_some_and(|there| (there - at[axis]).abs() < CLOSE)
            };
            let known = before.and_then(|before| {
                let there = before
                    .stops
                    .iter()
                    .filter(|stop| is_there(stop, axis) && before.is_seen(stop, 1 - axis, at[1 - axis]));
                // The first one of the best.
                there.rev().max_by_key(|stop| (stop.node.map_or(0, rank), is_there(stop, 1 - axis)))?.node
            });
            let is_known = |stop: &&Stop| known.is_some() && stop.node == known;
            if let Some(there) = self.stops.iter().find(is_known).and_then(|stop| stop.at[axis]) {
                to[axis] = there;
            } else if self.is_mandatory[axis] == Some(true) {
                let aim = Aim { from: to, to, is_directed: false };
                to[axis] = self.along(axis, aim, to[1 - axis]).map_or(to[axis], |(there, _)| there);
            }
        }
        to
    }
}
