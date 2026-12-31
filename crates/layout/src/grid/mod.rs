//! Grids: <https://drafts.csswg.org/css-grid/>
//!
//! Known gaps: intrinsic contributions across subgrids, dense lane packing, and
//! turned subgrids of lanes.

mod areas;
mod axis;
mod baselines;
mod packing;
mod place;
mod rules;
mod subgrid;
mod tracks;

use crate::Rect;
use crate::align::{Baseline, clamp_baseline, own_ends};
use crate::block::{
    Contents, Intrinsic, Layout, Measured, Sizing, Space, asks_for_height, content_size, inset,
};
use crate::boxes::BoxNode;
use crate::breaks::{Groups, Row};
use crate::counts::{self, Work};
use crate::flex::{distribute, height_matters};
use crate::fragment::UsedTracks;
use crate::position::relative_offset;
use crate::replaced::{Proportion, transferred};
pub use areas::{GridLines, keep_basis};
pub use axis::Stretch;
use axis::{Axis, stretch_at};
use place::{Explicit, Place, Placement, place};
use spook_css::align::{Alignment, Direction};
use spook_css::grid::{Breadth, GridLine, GridStyle, MAX_TRACKS, Template, Track};
use spook_css::{Align, ComputedStyle, LengthPercentage, Size};
use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::ops::Range;
use std::rc::Rc;
use tracks::{Demand, Room, size_tracks};

/// Store start and size separately so a subgrid far from the origin
/// inherits the same track sizes as one at the origin.
#[derive(Clone, Debug)]
struct Lanes {
    /// Where each entry of an [`Axis`] first starts, and its size.
    tracks: Vec<[f32; 2]>,
    /// The same as in the axis, so empty if each track has an entry.
    stretches: Rc<[Stretch]>,
    /// How far from each other the times are in each stretch.
    steps: Vec<f32>,
    /// How many tracks there are.
    count: usize,
    gap: f32,
    /// From the first line to the last.
    size: f32,
}

/// The size of each track if those of the entries are known.
pub(crate) fn stretch_sizes(sizes: &[f32], stretches: &[Stretch]) -> Vec<f32> {
    if stretches.is_empty() {
        return sizes.to_vec();
    }
    let own = |s: &Stretch| sizes[s.first..s.first + s.len].iter().copied().cycle().take(s.count);
    stretches.iter().flat_map(own).collect()
}

impl Lanes {
    fn used(&self, before: usize, repeats: usize, inherited: bool) -> UsedTracks {
        let sizes = self.tracks.iter().map(|t| t[1].max(0.0)).collect();
        UsedTracks { sizes, stretches: self.stretches.clone(), before, repeats, inherited }
    }

    fn new(axis: &Axis, sizes: &[f32], gap: f32, (how, rtl): (Alignment, bool), room: Option<f32>) -> Self {
        let seen = axis.times.iter().zip(&axis.hidden).filter(|(_, hidden)| !**hidden);
        let count: usize = seen.map(|(times, _)| times).sum();
        let size = axis.total(sizes, gap);
        let spare = room.map_or(0.0, |room| room - size);
        let direction = Direction { rtl, ..Direction::default() };
        let (mut at, between) = distribute(how.content(direction, spare), spare, count);
        let mut tracks = Vec::with_capacity(sizes.len());
        let mut started = false;
        let mut put = |at: &mut f32, entries: Range<usize>| {
            for (size, hidden) in sizes[entries.clone()].iter().zip(&axis.hidden[entries]) {
                if !hidden {
                    *at += if started { gap + between } else { 0.0 };
                    started = true;
                }
                tracks.push([*at, *size]);
                *at += size;
            }
        };
        let mut steps = Vec::with_capacity(axis.stretches.len());
        if axis.stretches.is_empty() {
            put(&mut at, 0..sizes.len());
        }
        for stretch in axis.stretches.iter() {
            let entries = stretch.first..stretch.first + stretch.len;
            put(&mut at, entries.clone());
            let gaps = if axis.hidden[stretch.first] { 0.0 } else { (gap + between) * stretch.len as f32 };
            let step = sizes[entries.clone()].iter().sum::<f32>() + gaps;
            steps.push(step);
            // So far that is the end of the first time.
            let (more, left) = (stretch.count / stretch.len - 1, stretch.count % stretch.len);
            let part = sizes[entries].iter().take(left).sum::<f32>();
            let gaps = if gaps == 0.0 { 0.0 } else { (gap + between) * left as f32 };
            at += step * more as f32 + part + gaps;
        }
        let count = axis.times.iter().sum();
        Self { tracks, stretches: axis.stretches.clone(), steps, count, size, gap: gap + between }
    }

    /// Where a track starts, and its size.
    fn track(&self, index: usize) -> [f32; 2] {
        if self.stretches.is_empty() {
            return self.tracks[index];
        }
        let at = stretch_at(&self.stretches, index);
        let stretch = &self.stretches[at];
        let (time, own) = ((index - stretch.line) / stretch.len, (index - stretch.line) % stretch.len);
        let [start, size] = self.tracks[stretch.first + own];
        [start + self.steps[at] * time as f32, size]
    }

    /// The sizes of the tracks between the edges of an item, and how often they
    /// come. The first and the last are never with others.
    fn lengths(&self, range: &Range<usize>) -> Vec<(Vec<f32>, usize)> {
        if self.stretches.is_empty() {
            return vec![(self.tracks[range.clone()].iter().map(|track| track[1]).collect(), 1)];
        }
        let mut parts = Vec::new();
        let mut from = range.start;
        while from < range.end {
            let stretch = &self.stretches[stretch_at(&self.stretches, from)];
            let end = range.end.min(stretch.line + stretch.count);
            let own: Vec<f32> =
                (from..end.min(from + stretch.len)).map(|index| self.track(index)[1]).collect();
            let mut times = (end - from) / own.len();
            let left = (end - from) % own.len();
            if from == range.start {
                parts.push((own.clone(), 1));
                times -= 1;
            }
            let is_last = end == range.end && left == 0 && times > 0;
            if times > usize::from(is_last) {
                parts.push((own.clone(), times - usize::from(is_last)));
            }
            if is_last {
                parts.push((own.clone(), 1));
            }
            if left > 0 {
                parts.push((own[..left].to_vec(), 1));
            }
            from = end;
        }
        parts
    }

    fn end(&self, line: usize) -> f32 {
        let [start, size] = self.track(line - 1);
        start + size
    }

    fn last(&self) -> f32 {
        // In a large grid, the last one has an entry of its own.
        self.tracks.last().map_or(0.0, |[start, size]| start + size)
    }

    /// A different subgrid gap moves only internal edges. A large gutter
    /// may invert a single track but must not enlarge a multi-track span.
    /// The first and the last track have entries of their own.
    fn inset(mut self, half: f32) -> Self {
        if half != 0.0 {
            let count = self.tracks.len();
            self.gap += 2.0 * half;
            for (i, [start, length]) in self.tracks.iter_mut().enumerate() {
                if i != 0 {
                    *start += half;
                    *length -= half;
                }
                if i + 1 != count {
                    *length -= half;
                }
            }
        }
        self
    }

    fn span(&self, range: &Range<usize>) -> [f32; 2] {
        let start = self.track(range.start)[0];
        [start, self.end(range.end).max(start)]
    }

    fn length(&self, range: &Range<usize>) -> f32 {
        if range.len() == 1 {
            return self.track(range.start)[1].max(0.0);
        }
        let [start, end] = self.span(range);
        end - start
    }
}

/// The size that `repeat(auto-fill)` goes by if there are only limits. The
/// least one wins, as it does for the box.
fn clamped(most: Option<f32>, least: Option<f32>) -> Option<f32> {
    most.map(|most| most.max(least.unwrap_or(0.0))).or(least)
}

/// How many tracks a grid can have that needs an entry for each, if it has no
/// items. Each of those allows for a few more, so that boxes inside of each
/// other take no more time than their number explains.
const OPEN_TRACKS: usize = 1000;

/// How often `repeat(auto-fill)` fits. `least` is whether to fill the space
/// rather than stay inside it.
fn repetitions(
    template: &Template<LengthPercentage>,
    room: Option<f32>,
    gap: f32,
    least: bool,
    intrinsic: impl FnOnce(f32) -> f32,
) -> usize {
    let (Some(repeated), Some(room)) = (&template.repeated, room) else { return 1 };
    let size = |track: &Track<LengthPercentage>| {
        let fixed = |breadth: &Breadth<LengthPercentage>| match breadth {
            Breadth::Fixed(length) => Some(length.resolve(room)),
            _ => None,
        };
        let (min, max) = (fixed(&track.min), fixed(&track.max));
        max.map(|max| max.max(min.unwrap_or(0.0))).or(min).unwrap_or(0.0) + gap
    };
    let others = template.before.kinds().chain(template.after.kinds());
    let others = others.map(|(track, times)| size(track) * times as f32).sum::<f32>();
    let one = if template.repeats_intrinsic() {
        intrinsic(room)
    } else {
        repeated.section.tracks.iter().map(size).sum::<f32>()
    };
    let one = one.max(1.0);
    let count = (room + gap - others) / one;
    let count = if least { (count - 0.001).ceil() } else { (count + 0.001).floor() };
    (count.max(1.0) as usize).min(MAX_TRACKS)
}

#[derive(Clone)]
struct Item<'a> {
    /// What it shares with others in its row and in its column.
    baselines: [Option<Baseline>; 2],
    index: usize,
    node: &'a Rc<BoxNode>,
    place: Place,
    align: Align,
    justify: Align,
    /// Whether the columns count from the right.
    rtl: bool,
    /// Whether it never starts before its area, down and across.
    safe: [bool; 2],
    /// Whether it can end up in other lanes than `place` says.
    is_loose: bool,
}

impl Item<'_> {
    fn stretches_across(&self) -> bool {
        let margin = &self.node.style.margin;
        matches!(self.justify, Align::Stretch | Align::Normal)
            && margin.left != Size::Auto
            && margin.right != Size::Auto
    }

    /// Whether its height is that of its area. Pictures keep their own
    /// unless they were told to stretch, as `normal` is `start` for them.
    fn stretches_down(&self) -> bool {
        let style = &self.node.style;
        matches!(self.align, Align::Stretch | Align::Normal)
            && (style.height == Size::Auto || style.height == Size::Stretch && self.node.replaced.is_none())
            && style.margin.top != Size::Auto
            && style.margin.bottom != Size::Auto
    }

    /// Whether its lines go down the rows, and only the room there and what they
    /// hold decide how long they are.
    fn is_turned_freely(&self) -> bool {
        let style = &self.node.style;
        self.node.across().is_some() && style.height == Size::Auto && style.aspect_ratio.ratio.is_none()
    }

    /// How high it is, and its baselines if anyone asks for those.
    fn measure(&self, layout: &Layout, space: Space) -> Measured {
        let is_plain = self.baselines[0].is_none();
        let height = is_plain.then(|| layout.turned_height(self.node, space)).flatten();
        height.map_or_else(|| layout.measure(self.node, space), Measured::of_height)
    }

    /// Whether its ratio makes it as wide as the height of its rows asks for, or
    /// its lines are as long as those are high while it shares the columns.
    /// What is in it can also be as wide as its height asks for.
    fn follows_rows(&self) -> bool {
        let style = &self.node.style;
        if self.node.across().is_some() {
            return subgrid::shares(self.node, 1)
                || style.width == Size::Auto && self.is_turned_freely() && !self.node.turns_too_often();
        }
        let has_height = asks_for_height(style) || self.stretches_down();
        let is_plain = self.node.replaced.is_none() && self.node.across().is_none();
        if has_height && is_plain && self.node.cache.width_relied() {
            return true;
        }
        style.width == Size::Auto
            && self.node.across().is_none()
            && (self.node.replaced.is_some() || style.aspect_ratio.ratio.is_some())
            && has_height
    }

    /// The width of the content that a height of the content asks for, if
    /// nothing but the ratio of the box decides about it.
    fn width_by_ratio(&self, height: f32, basis: f32) -> Option<f32> {
        let style = &self.node.style;
        // Being told to stretch in one direction goes before the usual in the other.
        let fills = self.stretches_across() && (self.justify, self.align) != (Align::Normal, Align::Stretch);
        if style.width != Size::Auto || fills || self.node.across().is_some() {
            return None;
        }
        let proportion = Proportion::new(style, self.node.replaced.as_ref(), &inset(style, basis))?;
        Some(proportion.across(height))
    }
}

/// The height of the content of an item that fills an area of this size.
fn height_in(style: &ComputedStyle, width: f32, height: f32) -> f32 {
    let inset = inset(style, width);
    let vertical = inset.top + inset.bottom;
    let margins = [&style.margin.top, &style.margin.bottom];
    let taken: f32 = margins.iter().filter_map(|m| m.resolve(width)).sum();
    let room = height - taken - vertical;
    let limit = |size: &Size| match size {
        Size::Stretch => Some(room),
        size => content_size(size, Some(height), vertical, style),
    };
    room.min(limit(&style.max_height).unwrap_or(f32::INFINITY)).max(limit(&style.min_height).unwrap_or(0.0))
}

/// Everything about a grid that does not depend on its size.
struct Grid<'a> {
    row_lanes: bool,
    items: Vec<Item<'a>>,
    rows: Explicit,
    columns: Explicit,
    placement: Placement,
    /// Whether each track needs an entry of its own.
    is_open: bool,
}

fn lines(style: &GridStyle) -> [&[GridLine; 2]; 2] {
    [&style.row, &style.column]
}

impl<'a> Grid<'a> {
    /// A single-track auto-placed item can land on any live lane. Combine
    /// their demands once, avoiding a copy of every item for each track.
    fn lane_demands(
        &self,
        axis: usize,
        spans: &[Range<usize>],
        hidden: &[bool],
        demand: &dyn Fn(usize, Demand) -> f32,
        size: impl FnOnce(&[Range<usize>], &dyn Fn(usize, Demand) -> f32) -> Vec<f32>,
    ) -> Vec<f32> {
        let mut largest = [0.0f32; 3];
        for (i, item) in self.items.iter().enumerate() {
            let auto = lines(&item.node.style.grid)[axis]
                .iter()
                .all(|line| matches!(line, GridLine::Auto | GridLine::Span(..)));
            if auto && spans[i].len() == 1 {
                for kind in [Demand::Least, Demand::Min, Demand::Max] {
                    largest[kind as usize] = largest[kind as usize].max(demand(i, kind));
                }
            }
        }
        if largest == [0.0; 3] {
            return size(spans, demand);
        }
        let mut all = spans.to_vec();
        all.extend((0..hidden.len()).filter(|&i| !hidden[i]).map(|i| i..i + 1));
        size(&all, &|i, kind| if i < spans.len() { demand(i, kind) } else { largest[kind as usize] })
    }

    /// Definite row sizes are available before measuring inline contributions.
    fn fixed_rows(&self, style: &ComputedStyle) -> Option<Lanes> {
        let asks = |item: &Item| {
            let style = &item.node.style;
            style.grid.rows.subgrid.is_some()
                || style.grid.columns.subgrid.is_some()
                || style.aspect_ratio.ratio.is_some()
                || asks_for_height(style)
                || item.is_turned_freely()
                || match item.node.replaced {
                    Some(_) => item.stretches_down(),
                    None => height_matters(item.node),
                }
        };
        if !self.items.iter().any(asks) {
            return None;
        }
        let mut axis = self.axis(0, &style.grid.auto_rows, &[]);
        axis.hidden.fill(false);
        let sizes = axis
            .tracks
            .iter()
            .map(|track| match &track.min {
                Breadth::Fixed(v) if !v.has_percentage() && track.min == track.max => Some(v.resolve(0.0)),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()?;
        let gap = style.flex.row_gap.resolve(0.0);
        Some(
            Lanes::new(&axis, &sizes, gap, (Alignment::START, false), None)
                .inset(style.grid.subgrid_inset[0]),
        )
    }

    fn new(nodes: &'a [Rc<BoxNode>], style: &ComputedStyle, repeats: [usize; 2]) -> Self {
        let grid = &style.grid;
        // Any track can be the one for an item in lanes, and all of them are
        // between decorations.
        let is_open = style.display.is_grid_lanes() || crate::gaps::Decorations::new(style).is_some();
        let limit = |axis: usize| match is_open && !grid.inherited_tracks[axis] {
            true => (OPEN_TRACKS + 10 * nodes.len()).min(MAX_TRACKS),
            false => MAX_TRACKS,
        };
        let mut rows = Explicit::new(&grid.rows, repeats[0], &grid.areas, true, limit(0));
        let mut columns = Explicit::new(&grid.columns, repeats[1], &grid.areas, false, limit(1));
        // Subgrids have no implicit tracks. Even items that are completely out of
        // range are in the nearest track, and in the way of others there.
        for (axis, explicit) in [&mut rows, &mut columns].into_iter().enumerate() {
            if grid.inherited_tracks[axis] && !explicit.tracks.is_empty() {
                explicit.close();
            }
        }
        let inside = || nodes.iter().enumerate().filter(|(_, node)| !node.style.position.leaves_flow());
        let lanes = style.display.is_grid_lanes();
        let across =
            lanes && grid.lane_direction.rows.unwrap_or(!rows.tracks.is_empty() && columns.tracks.is_empty());
        let reverse = lanes && grid.lane_direction.reverse_tracks;
        let auto = [GridLine::Auto, GridLine::Auto];
        let wanted: Vec<_> = inside()
            .map(|(_, node)| {
                let [row, column] = lines(&node.style.grid);
                if across { [row, &auto] } else { [if lanes { &auto } else { row }, column] }
            })
            .collect();
        let mut placement = place(&wanted, [&rows, &columns], across || !lanes && grid.by_column, grid.dense);
        // Automatic places can still be beyond the last track.
        for (axis, explicit) in [&rows, &columns].into_iter().enumerate() {
            if grid.inherited_tracks[axis] && !explicit.tracks.is_empty() {
                let count = explicit.tracks.len();
                let before = placement.before[axis];
                for place in &mut placement.places {
                    let span = &mut place[axis];
                    span.start = span.start.saturating_sub(before).min(count - 1);
                    span.end = span.end.saturating_sub(before).clamp(span.start + 1, count);
                }
                placement.before[axis] = 0;
                placement.count[axis] = count;
            }
        }
        // During lane sizing automatic spans reserve consecutive tracks
        // from the search origin, independently of definite placements.
        let axis = usize::from(!across);
        let fit = if across { &rows } else { &columns };
        let mut loose = vec![false; wanted.len()];
        if lanes {
            let count = placement.count[axis];
            let mut cursor = 0;
            for ((lines, place), is_loose) in wanted.iter().zip(&mut placement.places).zip(&mut loose) {
                if fit.resolve(lines[axis]).0.is_some() {
                    continue;
                }
                let span = place[axis].len();
                *is_loose = span < count;
                if cursor + span > count {
                    cursor = 0;
                }
                let start = if reverse { count - cursor - span } else { cursor };
                place[axis] = start..start + span;
                cursor += span;
            }
        }
        // A lone row item owns the full stacking extent. With competing
        // items, the space available for stretch isn't known until packing.
        let lone = placement.places.len() == 1;
        let places = std::mem::take(&mut placement.places).into_iter().zip(loose);
        let items = inside().zip(places).map(|((index, node), (place, is_loose))| {
            let own = &node.style.flex;
            let replaced = node.replaced.is_some();
            // Pictures do not stretch unless they are told to.
            let has_ratio = replaced || node.style.aspect_ratio.ratio.is_some();
            // Others with a ratio are as long as their lines can be, and that decides
            // the rest: <https://drafts.csswg.org/css-grid/#grid-item-sizing>
            let is_natural = match node.across() {
                Some(_) => [replaced, has_ratio],
                None => [has_ratio, replaced],
            };
            let used = |align, natural| if align == Align::Normal && natural { Align::Start } else { align };
            let (align, justify) = (style.flex.align_of(own), style.flex.justify_of(own));
            let align = packing::flow(align, across && reverse);
            let justify = packing::flow(justify, !across && reverse);
            let ends = own_ends(&node.style, style.writing);
            let down = Direction { item_rtl: ends[1], ..Direction::default() };
            let direction = Direction { rtl: style.rtl, item_rtl: ends[0], reversed: false };
            // Subgrids always fill the tracks that they share, which in lanes are
            // only those of one axis.
            let fills = [0, 1].map(|own| (!lanes || own == axis) && subgrid::shares(node, own));
            let mut item = Item {
                baselines: [None; 2],
                index,
                node,
                place,
                align: if fills[0] { Align::Stretch } else { used(align.item(down, 0.0), is_natural[0]) },
                justify: if across && !(lone && justify.place == spook_css::align::Place::Stretch) {
                    Align::Start
                } else if fills[1] {
                    Align::Stretch
                } else {
                    used(justify.item(direction, 0.0), is_natural[1])
                },
                safe: [align, justify].map(|how| how.safe == Some(true)),
                rtl: style.rtl,
                is_loose,
            };
            // In lanes items only share the tracks, as they stack in the other
            // direction: <https://drafts.csswg.org/css-grid-3/#masonry-baseline-alignment>
            let axes: &[usize] = match (lanes, across) {
                (false, _) => &[0, 1],
                (true, true) => &[0],
                (true, false) => &[1],
            };
            for axis in axes.iter().filter(|axis| !fills[**axis]) {
                item.find_baselines([align, justify], &[*axis], style);
            }
            item
        });
        Self { items: items.collect(), rows, columns, placement, row_lanes: across, is_open }
    }

    /// `inside` has the tracks of what is not an item, but in one.
    fn axis(&self, axis: usize, auto: &[Track<LengthPercentage>], inside: &[Range<usize>]) -> Axis {
        let explicit = if axis == 0 { &self.rows } else { &self.columns };
        let places: Vec<_> = self.items.iter().map(|item| item.place[axis].clone()).collect();
        let range = (self.placement.before[axis], self.placement.count[axis]);
        Axis::new(explicit, auto, range, &places, inside, self.is_open)
    }

    /// Which tracks are not there. Only for grids with an entry for each.
    fn collapsed(&self, axis: usize) -> Vec<bool> {
        self.axis(axis, &[], &[]).hidden
    }
}

impl Layout<'_> {
    /// Lays out a grid container's items. `limits` are the least and greatest
    /// height of its content box, for when `height` is up to the content.
    pub fn grid(
        &self,
        nodes: &[Rc<BoxNode>],
        style: &ComputedStyle,
        width: f32,
        height: Option<f32>,
        limits: (f32, f32),
    ) -> Contents {
        self.grid_around(nodes, style, (width, height), limits, None, None)
    }

    /// The same if it may already be known how high the rows get. If only that
    /// is `asked` for, there is nothing else in what this returns.
    fn grid_around(
        &self,
        nodes: &[Rc<BoxNode>],
        style: &ComputedStyle,
        (width, height): (f32, Option<f32>),
        limits: (f32, f32),
        known: Option<&Lanes>,
        asked: Option<&OnceCell<Lanes>>,
    ) -> Contents {
        let flex = &style.flex;
        let column_gap = flex.column_gap.resolve(width);
        let row_gap = flex.row_gap.resolve(height.unwrap_or(0.0));
        let most = Some(limits.1).filter(|most| most.is_finite());
        let least = Some(limits.0).filter(|least| *least > 0.0);
        let fills = height.is_none() && most.is_none();
        let row_room = height.or(clamped(most, least));
        let row_repeats = repetitions(&style.grid.rows, row_room, row_gap, fills, |room| {
            self.repeat_size(nodes, style, 0, room, row_gap)
        });
        let column_repeats = repetitions(&style.grid.columns, Some(width), column_gap, false, |room| {
            self.repeat_size(nodes, style, 1, room, column_gap)
        });
        let mut inherited_columns = Vec::new();
        let mut shared_across = baselines::Reaches::new();
        let mut grid = Grid::new(nodes, style, [row_repeats, column_repeats]);
        grid.skip_cycles(1, &style.grid.auto_columns, |item| item.node.across().is_none());
        let inherited = style.grid.inherited_tracks;
        let Placement { before, count, .. } = grid.placement;

        let across = grid.row_lanes;
        let reverse = style.display.is_grid_lanes() && style.grid.lane_direction.reverse_tracks;
        let (axis, sizes) = if across {
            (grid.axis(1, &style.grid.auto_columns, &[]), vec![width; count[1]])
        } else {
            let (axis, sizes, shared) =
                self.column_sizes(&grid, style, Room::Exactly(width), column_gap, known);
            shared_across = shared;
            (axis, sizes)
        };
        // Pictures can get wider or narrower with their rows, and the columns
        // with them, but only once:
        // <https://drafts.csswg.org/css-grid/#algo-overview>
        let follows = known.is_none()
            && !across
            && grid
                .items
                .iter()
                .any(|item| item.follows_rows() && !axis.is_fixed(&axis.entries(&item.place[1])));
        let justify = packing::flow(flex.justify_content, reverse && !across);
        let columns = Lanes::new(&axis, &sizes, column_gap, (justify, style.rtl), Some(width))
            .inset(style.grid.subgrid_inset[1]);
        let column_sizes = sizes;
        if style.display.is_grid_lanes() && !across {
            let columns = Rc::new(columns);
            let mut result =
                self.pack(grid, (&columns, shared_across), nodes, style, (width, height), limits);
            let used = columns.used(before[1], column_repeats, inherited[1]);
            result.grid = Some(Rc::new([UsedTracks::default(), used]));
            return result;
        }

        let is_rough = self.rough.get();
        if follows && !is_rough {
            self.rough.set(true);
            self.follows.set(false);
        }

        // Rows follow from how high the items are at the width they got.
        // Bind columns before measuring line wrapping. Keep the same boxes
        // and caches for final layout unless they also inherit rows.
        if !across {
            for (index, item) in grid.items.iter().enumerate() {
                if subgrid::shares(item.node, 1) {
                    let width = columns.length(&item.place[1]);
                    let axes = [None, Some((&columns, &grid.columns, before[1]))];
                    if let Some(node) = subgrid::inherit(item, width, axes, Some(&shared_across)) {
                        inherited_columns.push((index, node));
                    }
                }
            }
            for (index, node) in &inherited_columns {
                grid.items[*index].node = node;
            }
        }
        let spaces: Vec<Space> =
            grid.items.iter().map(|item| self.item_space(item, columns.length(&item.place[1]))).collect();
        let measured: Vec<_> =
            grid.items.iter().zip(&spaces).map(|(item, space)| item.measure(self, *space)).collect();
        let margins: Vec<[f32; 2]> = grid
            .items
            .iter()
            .map(|item| {
                let basis = columns.length(&item.place[1]);
                let margin = &item.node.style.margin;
                [&margin.top, &margin.bottom].map(|m| m.resolve(basis).unwrap_or(0.0))
            })
            .collect();
        let mut made_up = measured.iter().map(|size| size.baseline.is_none());
        grid.skip_cycles(0, &style.grid.auto_rows, |_| made_up.next() == Some(true));
        // What subgrids see as the gap around them, as this can be one as well.
        let seen_gap = row_gap + 2.0 * style.grid.subgrid_inset[0];
        // Items in subgrids share baselines with those around them.
        let mut nested = Vec::new();
        // Those with turned subgrids are found in another way.
        let is_turned: Vec<bool> =
            grid.items.iter().map(|item| !item.is_loose && subgrid::has_turned(item.node, 0)).collect();
        let mut turned = Vec::new();
        let mut opened: Vec<_> = grid.items.iter().map(|_| None).collect();
        for (index, (item, space)) in grid.items.iter().zip(&spaces).enumerate() {
            if is_turned[index] {
                let span = &item.place[0];
                let edges = vec![[0.0; 2]; span.len()];
                let way = subgrid::Way {
                    first: span.start,
                    edges: &edges,
                    gap: seen_gap,
                    is_mirrored: false,
                    is_rtl: false,
                };
                let inset = inset(&item.node.style, space.width);
                let room = space.exact_width.map(|width| (width - inset.left - inset.right).max(0.0));
                self.gather((item.node, &item.place), 0, way, (space.width, room, None), &mut turned);
            } else if !item.is_loose && subgrid::has_baselines(item.node) {
                let span = &item.place[0];
                let edges = vec![[0.0; 2]; span.len()];
                if let Some(own) = self.open_rows(item, space) {
                    self.nested_baselines((item, &own), space, seen_gap, (span.start, &edges), &mut nested);
                    opened[index] = Some(own);
                }
            }
        }
        let mut most: baselines::Reaches = style.grid.shared_baselines[0].iter().copied().collect();
        let is_shared =
            !most.is_empty() || !nested.is_empty() || turned.iter().any(|item| item.baseline.is_some());
        for own in &nested {
            let most = most.entry(own.group).or_insert(f32::NEG_INFINITY);
            *most = own.reach.max(*most);
        }
        subgrid::reach_furthest(&turned, &mut most);
        let shims = baselines::shims(&grid.items, 0, &mut most, |index, baseline| {
            let (item, size) = (&grid.items[index], measured[index]);
            let width = columns.length(&item.place[1]);
            baselines::reach_down((baseline, baseline.select(size)), item, style, width, size.height)
        });
        let mut spans: Vec<Range<usize>> = grid.items.iter().map(|item| item.place[0].clone()).collect();
        // Turned text can have shorter lines in rows that are not that high.
        let shortest: Vec<f32> = grid
            .items
            .iter()
            .zip(&measured)
            .zip(&spaces)
            .map(|((item, size), space)| match item.node.across() {
                Some(inner) if item.is_turned_freely() => {
                    self.turned_least(item.node, inner, space.width).min(size.height)
                }
                _ => size.height,
            })
            .collect();
        let mut extra = Vec::new();
        for (index, (item, space)) in grid.items.iter().zip(&spaces).enumerate() {
            if !is_turned[index] && item.node.style.grid.rows.subgrid.is_some() {
                let item = (item, opened[index].take());
                self.subgrid_rows(item, space, seen_gap, &mut spans, &mut extra, across);
            }
        }
        for own in nested {
            extra.push(own.height + most[&own.group] - own.reach);
            spans.push(own.span);
        }
        for own in turned {
            let size = own.size.unwrap_or_else(|| self.contribution(own.node, Intrinsic::Max, false));
            extra.push(size + own.extra + own.shim(&most));
            spans.push(own.span);
        }
        let axis = grid.axis(0, &style.grid.auto_rows, &spans);
        let entries: Vec<_> = spans.iter().map(|span| axis.entries(span)).collect();
        let rows_in = |room: Room| {
            let known = if let Room::Exactly(size) = room { Some(size) } else { None };
            let demand = |index: usize, demand: Demand| {
                if index >= grid.items.len() {
                    return extra[index - grid.items.len()];
                }
                if is_turned[index] {
                    // All that counts is what is in there.
                    return 0.0;
                }
                let node = &grid.items[index].node;
                let around = margins[index][0] + margins[index][1] + shims[index];
                let height = if demand == Demand::Max { measured[index].height } else { shortest[index] };
                let content = height + around;
                if demand != Demand::Least {
                    return content;
                }
                let style = &node.style;
                let auto = |size: &Size| *size == Size::Auto || size.has_percentage();
                if !auto(&style.height) {
                    return content;
                }
                let inset = inset(style, columns.length(&grid.items[index].place[1]));
                let vertical = inset.top + inset.bottom;
                let least = Some(&style.min_height).filter(|least| !least.is_automatic());
                if let Some(min) = least.and_then(|least| content_size(least, Some(0.0), vertical, style)) {
                    return min + vertical + around;
                }
                let scrolls = style.overflow_y.scrolls() && node.replaced.is_none();
                if scrolls || !axis.needs_content(&entries[index]) {
                    return vertical + around;
                }
                content.min(axis.fixed_limit(&entries[index], known).max(vertical + around))
            };
            let gap = flex.row_gap.resolve(known.unwrap_or(0.0));
            let stretch = flex.align_content.stretches();
            let size = |items: &[Range<usize>], ask: &dyn Fn(usize, Demand) -> f32| {
                size_tracks(&axis, room, gap, stretch, items, ask)
            };
            let sizes = if across && axis.tracks.iter().any(|t| t.max == Breadth::Auto) {
                grid.lane_demands(0, &entries, &axis.hidden, &demand, size)
            } else {
                size(&entries, &demand)
            };
            (sizes, gap)
        };
        let mut rows = rows_in(height.map_or(Room::Open, Room::Exactly));
        let used_height = height.unwrap_or_else(|| {
            // Empty row lanes have no in-flow items contributing block size.
            // Keep the explicit tracks for positioning and CSSOM, even when
            // their combined size exceeds the container's minimum height.
            // Size containment measures an explicit grid without its children;
            // the track sizes and gutters still contribute in that pass.
            let empty_lanes =
                across && grid.items.is_empty() && !inherited[0] && !style.containment(false).height;
            let natural = if empty_lanes { 0.0 } else { axis.total(&rows.0, rows.1) };
            let used = natural.min(limits.1).max(limits.0);
            // Flexible and relative rows can only settle now.
            let relative = |track: &Track<LengthPercentage>| {
                [&track.min, &track.max].iter().any(|b| matches!(b, Breadth::Fixed(l) if l.has_percentage()))
            };
            // Shares that do not add up to one leave some of the height, which
            // so far only came from the content, and limits take some away.
            let shares = axis.tracks.iter().zip(&axis.times).filter_map(|(track, times)| match track.max {
                Breadth::Fraction(share) => Some(share * *times as f32),
                _ => None,
            });
            let flexible = shares.clone().next().is_some() && (used < natural || shares.sum::<f32>() < 1.0);
            let relative = axis.tracks.iter().any(relative) || flex.row_gap.has_percentage();
            if used > natural || relative || flexible {
                rows = rows_in(Room::Exactly(used));
            }
            used
        });
        let (sizes, row_gap) = rows;
        let align = packing::flow(flex.align_content, reverse && across);
        let rows = Lanes::new(&axis, &sizes, row_gap, (align, false), Some(used_height))
            .inset(style.grid.subgrid_inset[0]);
        if let Some(asked) = asked {
            let _ = asked.set(rows);
            return Contents::default();
        }
        if across {
            let rows = Rc::new(rows);
            let most = if is_shared { most } else { Default::default() };
            let size = (width, Some(used_height));
            let mut result = self.pack(grid, (&rows, most), nodes, style, size, limits);
            let used = rows.used(before[0], row_repeats, inherited[0]);
            result.grid = Some(Rc::new([used, UsedTracks::default()]));
            return result;
        }

        let has_rough = follows && self.follows.replace(true);
        if follows && !is_rough {
            counts::count(Work::Again);
            self.rough.set(false);
            let (_, again, _) =
                self.column_sizes(&grid, style, Room::Exactly(width), column_gap, Some(&rows));
            // Grids in there may still have to do the same.
            if has_rough || again.iter().zip(&column_sizes).any(|(new, old)| (new - old).abs() > 0.01) {
                return self.grid_around(nodes, style, (width, height), limits, Some(&rows), None);
            }
        }

        let across = if style.rtl { width - columns.last() } else { columns.last() };
        let tracks = Some([across, rows.last()]);
        let mut contents = Contents { height: used_height, tracks, ..Contents::default() };
        use spook_css::ReadingFlow;
        if matches!(
            style.flex.reading_flow,
            ReadingFlow::GridRows | ReadingFlow::GridColumns | ReadingFlow::GridOrder
        ) {
            let mut items: Vec<_> = grid.items.iter().collect();
            if style.flex.reading_flow != ReadingFlow::GridOrder {
                let major = usize::from(style.flex.reading_flow == ReadingFlow::GridColumns);
                items.sort_by_key(|item| (item.place[major].start, item.place[1 - major].start));
            }
            contents.reading = Some(Rc::new(items.into_iter().filter_map(|item| item.node.node).collect()));
        }
        contents.grid = Some(Rc::new([
            rows.used(before[0], row_repeats, inherited[0]),
            columns.used(before[1], column_repeats, inherited[1]),
        ]));
        let mut boxes = Vec::with_capacity(grid.items.len());
        let mut groups: BTreeMap<usize, Row> = BTreeMap::new();
        let item_rows = &spans[..grid.items.len()];
        let first_row = item_rows.iter().map(|span| span.start).min();
        let mut first: Option<(i32, f32)> = None;
        let last_row = item_rows.iter().map(|span| span.end).max();
        let mut last: Option<(i32, f32)> = None;
        for (index, item) in grid.items.iter().enumerate() {
            let ([left, right], [top, _]) = (columns.span(&item.place[1]), rows.span(&item.place[0]));
            let x = if style.rtl { width - right } else { left };
            let area = Rect {
                x,
                y: top,
                width: columns.length(&item.place[1]),
                height: rows.length(&item.place[0]),
            };
            let axes = [Some((&rows, &grid.rows, before[0])), None];
            let inherited = subgrid::inherit(item, area.width, axes, Some(&most));
            let bound = inherited.as_ref().map(|node| Item { node, ..item.clone() });
            let space = match &bound {
                Some(item) if !item.stretches_across() => self.item_space(item, area.width),
                _ => spaces[index],
            };
            boxes.push((area, self.grid_item(bound.as_ref().unwrap_or(item), space, area)));
            if self.cutting.get() {
                let start = item.place[0].start;
                let [_, end] = rows.span(&(start..start + 1));
                let row = || Row { children: Vec::new(), top, bottom: end, is_spanned: true };
                groups.entry(start).or_insert_with(row).children.push(item.index);
            }
        }
        // Percentages may only have got their final size now, so that is what
        // the items are moved by.
        let mut most = if is_shared { most } else { Default::default() };
        let down = baselines::shims(&grid.items, 0, &mut most, |index, baseline| {
            let (area, laid) = &boxes[index];
            let at = if baseline.last { laid.last_baseline } else { laid.first_baseline };
            let height = laid.fragment.rect.height;
            baselines::reach_down((baseline, at), &grid.items[index], style, area.width, height)
        });
        let across = baselines::shims(&grid.items, 1, &mut shared_across, |index, baseline| {
            let (area, laid) = &boxes[index];
            let Rect { width, height, .. } = laid.fragment.rect;
            self.reach_across(baseline, &grid.items[index], style, area.width, [width, height])
        });
        let mut fragments = Vec::with_capacity(nodes.len());
        for (index, (item, (area, mut laid))) in grid.items.iter().zip(boxes).enumerate() {
            laid.fragment.rect.x += item.shift(1, across[index]);
            laid.fragment.rect.y += item.shift(0, down[index]);
            let rect = laid.fragment.rect;
            let export = |baseline: Option<f32>| {
                let scrolls = item.node.style.overflow_y.scrolls();
                rect.y + clamp_baseline(baseline.unwrap_or(rect.height), rect.height, scrolls)
            };
            let rank = |side: usize| match item.shares_baseline(side) {
                true => 2,
                false => i32::from(item.shares_baseline(1 - side)),
            };
            if Some(item.place[0].start) == first_row {
                // The first row decides, and in it those aligned by baseline.
                if first.is_none_or(|(known, _)| rank(0) > known) {
                    first = Some((rank(0), export(laid.first_baseline)));
                }
            }
            if Some(item.place[0].end) == last_row && last.is_none_or(|(known, _)| rank(1) >= known) {
                last = Some((rank(1), export(laid.last_baseline)));
            }
            let mut fragment = laid.fragment;
            keep_basis(&mut fragment, &item.node.style, area.width);
            fragment.relate(relative_offset(&item.node.style, area.width, Some(area.height), style.rtl));
            fragments.push((item.index, fragment));
        }
        contents.first_baseline = first.map(|(_, baseline)| baseline);
        contents.last_baseline = last.map(|(_, baseline)| baseline);

        let decorations = crate::gaps::Decorations::new(style).map(|mut decorations| {
            rules::grid(&mut decorations, &grid, [&rows, &columns], width, style.rtl);
            decorations
        });
        // Boxes deeper inside only get their place once all others have one.
        let is_open = fragments.iter().any(|(_, fragment)| fragment.children.summary().is_open);
        let is_asked = is_open || nodes.iter().any(|node| node.style.position.leaves_flow());
        let grid_lines = (is_asked && style.contains_absolute()).then_some(GridLines {
            explicit: [grid.rows, grid.columns],
            lanes: [rows, columns].map(|lanes| Some(Rc::new(lanes))),
            before,
            width,
            rtl: style.rtl,
        });
        let whole = Rect { x: 0.0, y: 0.0, width, height: used_height };
        fragments.extend(areas::placeholders(nodes, style, whole, grid_lines.as_ref()));
        // Painting follows the order of the items.
        fragments.sort_by_key(|(index, _)| *index);
        contents.fragments = fragments.into_iter().map(|(_, fragment)| fragment).collect();
        contents.groups = Groups::Rows(groups.into_values().collect());
        contents.grid_lines = grid_lines.filter(|_| is_open).map(|lines| (Rc::new(lines), [0.0; 2]));
        if let Some(decorations) = decorations {
            decorations.paint(&mut contents);
        }
        contents
    }

    /// The natural width of a grid. `height` is that of its content, if it is
    /// known and there are items in it that are turned.
    pub fn grid_width(
        &self,
        nodes: &[Rc<BoxNode>],
        style: &ComputedStyle,
        intrinsic: Intrinsic,
        height: Option<f32>,
    ) -> f32 {
        let edges = inset(style, 0.0);
        let fixed = |size: &Size| content_size(size, None, edges.left + edges.right, style);
        let (mut most, mut least) = (fixed(&style.max_width), fixed(&style.min_width));
        if style.grid.columns.repeated.is_some() {
            // Limits of the height are some of the width too if there is a ratio.
            let limits = transferred(style, Proportion::new(style, None, &edges), (None, None), &edges);
            if limits.max.is_finite() {
                most = Some(most.map_or(limits.max, |most| most.min(limits.max)));
            }
            if limits.min > 0.0 {
                least = Some(least.map_or(limits.min, |least| least.max(limits.min)));
            }
        }
        let width = self.grid_intrinsic(nodes, style, intrinsic, most, least);
        height.map_or(width, |height| self.width_after_rows(nodes, style, intrinsic, [width, height]))
    }

    /// The natural width of a grid of this height if its items know their rows.
    /// Without that it is `width`.
    /// <https://drafts.csswg.org/css-grid/#algo-overview>
    #[inline(never)]
    fn width_after_rows(
        &self,
        nodes: &[Rc<BoxNode>],
        style: &ComputedStyle,
        intrinsic: Intrinsic,
        [width, height]: [f32; 2],
    ) -> f32 {
        let own = &style.grid;
        let repeats = own.rows.repeated.is_some() || own.columns.repeated.is_some();
        if repeats || own.inherited_tracks != [false; 2] || style.display.is_grid_lanes() {
            return width;
        }
        // Both kinds go by the same rows if there are more such grids inside, which
        // then only have to know one height.
        let nests = |node: &Rc<BoxNode>| node.across().is_none() && node.cache.width_relied();
        let width = if intrinsic == Intrinsic::Min && nodes.iter().any(nests) {
            self.grid_intrinsic(nodes, style, Intrinsic::Max, None, None)
        } else {
            width
        };
        let rows = OnceCell::new();
        let rough = self.rough.replace(true);
        self.grid_around(nodes, style, (width, Some(height)), (0.0, f32::INFINITY), None, Some(&rows));
        self.rough.set(rough);
        let mut grid = Grid::new(nodes, style, [1, 1]);
        grid.skip_cycles(1, &own.auto_columns, |item| item.node.across().is_none());
        let gap = style.flex.column_gap.resolve(0.0);
        let room = if intrinsic == Intrinsic::Min { Room::Min } else { Room::Max };
        let (axis, sizes, _) = self.column_sizes(&grid, style, room, gap, rows.get());
        axis.total(&sizes, gap)
    }

    /// The same if the limits are only known now.
    pub(super) fn grid_width_within(
        &self,
        nodes: &[Rc<BoxNode>],
        style: &ComputedStyle,
        intrinsic: Intrinsic,
        (least, most): (f32, f32),
    ) -> f32 {
        self.grid_intrinsic(nodes, style, intrinsic, most.is_finite().then_some(most), Some(least))
    }

    /// Percentage constraints become definite once the containing block is sized.
    pub(super) fn grid_fit_width(
        &self,
        nodes: &[Rc<BoxNode>],
        style: &ComputedStyle,
        available: f32,
        least: f32,
        most: f32,
    ) -> f32 {
        let measure = |kind| self.grid_width_within(nodes, style, kind, (least, most));
        let widest = measure(Intrinsic::Max);
        if widest <= available { widest } else { measure(Intrinsic::Min).max(available) }
    }

    fn grid_intrinsic(
        &self,
        nodes: &[Rc<BoxNode>],
        style: &ComputedStyle,
        intrinsic: Intrinsic,
        most: Option<f32>,
        least: Option<f32>,
    ) -> f32 {
        let gap = style.flex.column_gap.resolve(0.0);
        let repeats = repetitions(&style.grid.columns, clamped(most, least), gap, most.is_none(), |room| {
            self.repeat_size(nodes, style, 1, room, gap)
        });
        let mut grid = Grid::new(nodes, style, [1, repeats]);
        grid.skip_cycles(1, &style.grid.auto_columns, |item| item.node.across().is_none());
        if grid.row_lanes {
            return self.packed_width(&grid, style, gap, intrinsic);
        }
        let room = if intrinsic == Intrinsic::Min { Room::Min } else { Room::Max };
        let (axis, sizes, _) = self.column_sizes(&grid, style, room, gap, None);
        let size = axis.total(&sizes, gap);
        if repeats > 1 && style.grid.columns.repeats_intrinsic() && most.is_none() {
            let per_repeat = self.repeat_size(nodes, style, 1, least.unwrap_or_default(), gap);
            return size.max(per_repeat * repeats as f32 - gap);
        }
        size
    }

    /// Also returns what the sizes are of, and how far baselines reach that
    /// others in subgrids share. `rows` are those that the items will be in, if
    /// that is known.
    fn column_sizes(
        &self,
        grid: &Grid,
        style: &ComputedStyle,
        room: Room,
        gap: f32,
        rows: Option<&Lanes>,
    ) -> (Axis, Vec<f32>, baselines::Reaches) {
        let before = grid.placement.before;
        let fixed = if rows.is_none() { grid.fixed_rows(style) } else { None };
        let rows = rows.or(fixed.as_ref());
        let mut contributions = Vec::new();
        let mut most: baselines::Reaches = style.grid.shared_baselines[1].iter().copied().collect();
        let in_lanes = style.display.is_grid_lanes();
        let shares = |item: &Item| match in_lanes {
            true if item.is_loose => item.node.style.grid.columns.subgrid.is_some(),
            _ => subgrid::shares(item.node, 1),
        };
        if grid.items.iter().any(shares) {
            let mut own = Vec::new();
            let gap = gap + 2.0 * style.grid.subgrid_inset[1];
            for item in &grid.items {
                let span = item.place[1].clone();
                let around = subgrid::Around {
                    rows: rows.filter(|_| !in_lanes),
                    place: &item.place[0],
                    fills: item.node.replaced.is_none() && item.stretches_down(),
                    is_loose: item.is_loose,
                };
                own.push(contributions.len());
                self.contribute(&mut contributions, (item.node, span), [0.0; 2], gap, style.rtl, around);
            }
            if contributions.iter().any(|item| item.baseline.is_some()) {
                for (item, index) in grid.items.iter().zip(own) {
                    let Some(baseline) = item.baselines[1] else { continue };
                    let group = (baseline.group(), item.track(1, baseline.group()));
                    let reach = self.natural_reach(baseline, item, style, Intrinsic::Max);
                    contributions[index].baseline = Some((group, reach));
                }
                subgrid::reach_furthest(&contributions, &mut most);
                for item in &mut contributions {
                    item.extra += item.shim(&most);
                }
            }
        }
        let spans: Vec<Range<usize>> = if contributions.is_empty() {
            grid.items.iter().map(|item| item.place[1].clone()).collect()
        } else {
            contributions.iter().map(|item| item.span.clone()).collect()
        };
        let axis = grid.axis(1, &style.grid.auto_columns, &spans);
        let spans: Vec<_> = spans.iter().map(|span| axis.entries(span)).collect();
        let known = if let Room::Exactly(size) = room { Some(size) } else { None };
        let rows = rows.filter(|_| contributions.is_empty());
        let demand = |index: usize, demand: Demand| {
            let node = match contributions.get(index) {
                Some(item) => item.node,
                None => grid.items[index].node.as_ref(),
            };
            // An item that fills a row of a known height has that height too.
            let fills = match contributions.get(index) {
                Some(item) => item.fills,
                None => {
                    let item = &grid.items[index];
                    let fills = item.stretches_down() || item.is_turned_freely();
                    rows.is_some() && node.replaced.is_none() && fills
                }
            };
            match demand {
                Demand::Min => self.contribution(node, Intrinsic::Min, fills),
                Demand::Max => self.contribution(node, Intrinsic::Max, fills),
                Demand::Least => {
                    let style = &node.style;
                    let auto = |size: &Size| *size == Size::Auto || size.has_percentage();
                    let is_picture = node.replaced.is_some();
                    // These follow the width of the area, however narrow:
                    // https://drafts.csswg.org/css-sizing-3/#compressible-replaced-elements
                    if node.is_compressible()
                        && (style.width.has_percentage() || style.max_width.has_percentage())
                    {
                        return self.outer_intrinsic(node, Intrinsic::Min);
                    }
                    if !auto(&style.width) || !style.min_width.is_automatic() {
                        let set = !auto(&style.width);
                        return self.outer_width(node, Intrinsic::Min, |inset| match set {
                            true => content_size(&style.width, None, inset, style)
                                .unwrap_or_else(|| self.intrinsic(node, Intrinsic::Min)),
                            // Percentages are of nothing until tracks have a size.
                            false => content_size(&style.min_width, Some(0.0), inset, style).unwrap_or(0.0),
                        });
                    }
                    let nothing = self.outer_width(node, Intrinsic::Min, |_| 0.0);
                    let scrolls = style.overflow_x.scrolls() && !is_picture;
                    if scrolls || !axis.needs_content(&spans[index]) {
                        return nothing;
                    }
                    let content = self.contribution(node, Intrinsic::Min, fills);
                    content.min(axis.fixed_limit(&spans[index], known).max(nothing))
                }
            }
        };
        let stretch = style.flex.justify_content.stretches();
        let inherited = rows.map(|rows| {
            let axes = [Some((rows, &grid.rows, before[0])), None];
            grid.items
                .iter()
                .map(|item| subgrid::inherit(item, 0.0, axes, (!in_lanes).then_some(&Default::default())))
                .collect::<Vec<_>>()
        });
        let own = |i: usize, kind| {
            if let Some(rows) = rows {
                let item = &grid.items[i];
                if let Some(node) = inherited.as_ref().and_then(|items| items[i].as_ref()) {
                    let intrinsic = if kind == Demand::Max { Intrinsic::Max } else { Intrinsic::Min };
                    let content = self.outer_intrinsic(node, intrinsic);
                    if kind == Demand::Least {
                        let nothing = self.outer_width(node, intrinsic, |_| 0.0);
                        if node.style.overflow_x.scrolls() || !axis.needs_content(&spans[i]) {
                            return nothing;
                        }
                        return content.min(axis.fixed_limit(&spans[i], known).max(nothing));
                    }
                    return content;
                }
                if item.node.style.aspect_ratio.ratio.is_some() {
                    let height = rows.length(&item.place[0]);
                    let style = &item.node.style;
                    let size = self.within(Some(height), false, || demand(i, kind));
                    // With both dimensions automatic, a preferred ratio can
                    // use the definite block space for its max-content width.
                    if kind == Demand::Max && style.width == Size::Auto && style.height == Size::Auto {
                        let edges = inset(style, 0.0);
                        if let Some(ratio) = Proportion::new(style, None, &edges) {
                            let margins = [&style.margin.top, &style.margin.bottom];
                            let taken: f32 = margins.iter().filter_map(|m| m.resolve(0.0)).sum();
                            let vertical = edges.top + edges.bottom;
                            let available = (height - vertical - taken).max(0.0);
                            let limit = content_size(&style.max_height, Some(height), vertical, style);
                            let width = ratio.across(available.min(limit.unwrap_or(available)));
                            return size.max(self.outer_width(item.node, Intrinsic::Max, |_| width));
                        }
                    }
                    return size;
                }
                let height = rows.length(&item.place[0]);
                let height = match item.node.across() {
                    // Its lines are no longer than they need to be.
                    Some(inner) if item.is_turned_freely() && !item.stretches_down() => {
                        self.turned_fit(item.node, inner, height)
                    }
                    _ => height,
                };
                if item.node.replaced.is_some() && item.stretches_down() {
                    let style = &item.node.style;
                    let auto = style.width == Size::Auto && !style.max_width.has_percentage();
                    let ratio = Proportion::new(style, item.node.replaced.as_ref(), &inset(style, 0.0));
                    if let Some(ratio) = ratio.filter(|_| auto) {
                        let width = ratio.across(height_in(style, 0.0, height));
                        let content = self.outer_width(item.node, Intrinsic::Max, |_| width);
                        if kind != Demand::Least {
                            return content;
                        }
                        let nothing = self.outer_width(item.node, Intrinsic::Min, |_| 0.0);
                        return match axis.needs_content(&spans[i]) {
                            true => content.min(axis.fixed_limit(&spans[i], known).max(nothing)),
                            false => nothing,
                        };
                    }
                }
                return self.within(Some(height), false, || demand(i, kind));
            }
            let Some(item) = contributions.get(i) else { return demand(i, kind) };
            if let Some(size) = item.size {
                return size + item.extra;
            }
            item.extra
                + match item.height {
                    Some(height) => self.within(Some(height), false, || demand(i, kind)),
                    None => demand(i, kind),
                }
        };
        let shims = [Intrinsic::Min, Intrinsic::Max].map(|kind| {
            // What a subgrid adds is not for one item.
            let items = if contributions.is_empty() { &grid.items[..] } else { &[] };
            baselines::shims(items, 1, &mut Default::default(), |index, baseline| {
                self.natural_reach(baseline, &items[index], style, kind)
            })
        });
        let outer = |i: usize, kind| {
            own(i, kind) + shims[usize::from(kind == Demand::Max)].get(i).copied().unwrap_or(0.0)
        };
        if style.display.is_grid_lanes()
            && !grid.row_lanes
            && contributions.is_empty()
            && axis.tracks.iter().any(|t| t.max == Breadth::Auto)
        {
            let sizes = grid.lane_demands(1, &spans, &axis.hidden, &outer, |items, ask| {
                size_tracks(&axis, room, gap, stretch, items, ask)
            });
            return (axis, sizes, most);
        }
        let sizes = size_tracks(&axis, room, gap, stretch, &spans, &outer);
        (axis, sizes, most)
    }

    /// The width of an item in an area of this width, while its height is up
    /// to its content.
    fn item_space(&self, item: &Item, width: f32) -> Space {
        let mut space = Space::new(width, None, Sizing::ShrinkToFit, true);
        space.exact_width = Some(self.item_width(item, width, None));
        space
    }

    /// The width of its border box if percentages of its height are of `height`.
    fn item_width(&self, item: &Item, width: f32, height: Option<f32>) -> f32 {
        let style = &item.node.style;
        let inset = inset(style, width);
        let margins = [&style.margin.left, &style.margin.right];
        let taken: f32 = margins.iter().filter_map(|m| m.resolve(width)).sum();
        let horizontal = inset.left + inset.right;
        let stretch = item.stretches_across();
        let sizing = if stretch { Sizing::Stretch } else { Sizing::ShrinkToFit };
        let available = (width - taken - horizontal).max(0.0);
        // Being told to stretch goes before a ratio.
        let content = match item.justify == Align::Stretch && stretch && style.width == Size::Auto {
            true => available
                .min(content_size(&style.max_width, Some(width), horizontal, style).unwrap_or(f32::INFINITY))
                .max(content_size(&style.min_width, Some(width), horizontal, style).unwrap_or(0.0)),
            false => self.content_width(item.node, (width, height), available, sizing),
        };
        content + horizontal
    }

    /// Lays out an item for good and puts it in its area.
    fn grid_item(&self, item: &Item, mut space: Space, area: Rect) -> crate::block::LaidOut {
        let style = &item.node.style;
        let inset = inset(style, area.width);
        let vertical = inset.top + inset.bottom;
        let margin = &style.margin;
        let sides = [&margin.left, &margin.right, &margin.top, &margin.bottom];
        let [left, right, top, bottom] = sides.map(|m| m.resolve(area.width));
        let height = item.stretches_down().then(|| height_in(style, area.width, area.height));
        let stretched = height.map(|height| height + vertical);
        // The height that an item is stretched to is as good as one it sets,
        // so the ratio goes from there to the width.
        if let Some(width) = height.and_then(|height| item.width_by_ratio(height, area.width)) {
            let horizontal = inset.left + inset.right;
            let limit = |size: &Size| content_size(size, Some(area.width), horizontal, style);
            let grows =
                item.node.replaced.is_none() && style.min_width == Size::Auto && !style.overflow_x.scrolls();
            let least = if grows { self.intrinsic(item.node, Intrinsic::Min) } else { 0.0 };
            let width = width
                .max(least)
                .min(limit(&style.max_width).unwrap_or(f32::INFINITY))
                .max(limit(&style.min_width).unwrap_or(0.0));
            space.exact_width = Some(width + horizontal);
        } else if asks_for_height(style)
            && item.node.across().is_none()
            && Proportion::new(style, item.node.replaced.as_ref(), &inset).is_some()
        {
            // Only now is it known what a percentage of the height comes to.
            space.exact_width = Some(self.item_width(item, area.width, Some(area.height)));
        } else if style.width == Size::Auto
            && !item.stretches_across()
            && (height.is_some() || asks_for_height(style))
            && item.node.replaced.is_none()
            && item.node.across().is_none()
            && item.node.cache.width_relied()
        {
            // The same for one in there, which makes the item wider or narrower.
            let around = (area.width, Some(area.height));
            let inner = height.or_else(|| self.inner_height(item.node, around, false).0);
            let horizontal = inset.left + inset.right;
            let available = area.width - left.unwrap_or(0.0) - right.unwrap_or(0.0) - horizontal;
            let sizing = Sizing::ShrinkToFit;
            let content = self.content_width_in(item.node, around, available.max(0.0), sizing, inner);
            space.exact_width = Some(content + horizontal);
        }
        let relative = [&style.height, &style.min_height, &style.max_height];
        let is_turned_by_ratio = item.node.across().is_some() && style.aspect_ratio.ratio.is_some();
        if height_matters(item.node)
            || stretched.is_some() && (item.node.replaced.is_some() || is_turned_by_ratio)
            || relative.iter().any(|size| size.has_percentage() || **size == Size::Stretch)
        {
            space.height = Some(area.height);
            space.exact_height = stretched;
            // For orthogonal text the row determines the line length. Let
            // the resulting line count decide the width now that rows are sized.
            if style.width == Size::Auto && item.node.across().is_some() && !item.stretches_across() {
                space.exact_width = None;
            }
        }
        let mut laid = self.block(item.node, space);
        if let Some(height) = stretched {
            crate::breaks::stretch(&mut laid.fragment, height);
        }
        let rect = &mut laid.fragment.rect;
        let position = |[before, after]: [Option<f32>; 2], align: Align, room: f32, start: Option<Align>| {
            let spare = room - before.unwrap_or(0.0) - after.unwrap_or(0.0);
            let align = start.filter(|_| spare < 0.0).unwrap_or(align);
            match (before, after) {
                (None, None) => spare.max(0.0) / 2.0,
                (None, _) => spare.max(0.0),
                (Some(before), None) => before,
                (Some(before), Some(_)) => match align {
                    Align::Center => before + spare / 2.0,
                    Align::End => before + spare,
                    _ => before,
                },
            }
        };
        let justify = match item.justify {
            Align::Center => Align::Center,
            Align::End if item.rtl => Align::Start,
            _ if item.rtl => Align::End,
            justify => justify,
        };
        let down = item.safe[0].then_some(Align::Start);
        let start = item.safe[1].then_some(if item.rtl { Align::End } else { Align::Start });
        rect.x = area.x + position([left, right], justify, area.width - rect.width, start);
        rect.y = area.y + position([top, bottom], item.align, area.height - rect.height, down);
        laid
    }
}
