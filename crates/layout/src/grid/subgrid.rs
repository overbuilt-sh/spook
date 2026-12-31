//! Resolve a subgrid against the tracks it actually occupies. Keep the
//! original computed style and measurement cache independent of placement.

use super::baselines::{Reaches, reach_down};
use super::place::Place;
use super::tracks::{Room, size_tracks};
use super::{Explicit, Grid, Item, Lanes, height_in};
use crate::block::{Intrinsic, Layout, Space, content_size, inset};
use crate::boxes::{BoxContent, BoxNode};
use crate::counts::{self, Work};
use crate::turn::turn;
use spook_css::grid::{Breadth, GridStyle, Sections, Track};
use spook_css::{ComputedStyle, Edges, LengthPercentage, Size};
use std::ops::Range;
use std::rc::Rc;

/// The gap that a subgrid has itself, in a grid with the gap `around`.
fn own_gap(style: &ComputedStyle, axis: usize, around: f32) -> f32 {
    let flex = &style.flex;
    if flex.normal_gap[axis] { around } else { [&flex.row_gap, &flex.column_gap][axis].resolve(0.0) }
}

fn independent(style: &ComputedStyle) -> bool {
    let contain = style.containment(false);
    contain.layout || contain.paint || style.container_type.has_size()
}

/// The content of a grid that may be turned.
fn content(node: &BoxNode) -> &BoxNode {
    match &node.content {
        BoxContent::Turned(inner, _) => inner,
        _ => node,
    }
}

/// Which tracks of a box follow each other along the rows (0) or the columns (1)
/// around it.
fn own_axis(node: &BoxNode, axis: usize) -> usize {
    if node.across().is_some() { 1 - axis } else { axis }
}

/// Whether the top or left of a box, as the one around it sees it, is the bottom
/// or right for what is in there.
fn is_mirrored(node: &BoxNode, axis: usize) -> bool {
    let BoxContent::Turned(inner, around) = &node.content else { return false };
    let start = Edges { top: axis == 0, right: false, bottom: false, left: axis == 1 };
    let seen = turn(start, *around, inner.style.writing);
    seen.bottom || seen.right
}

/// Whether a box has the rows (0) or columns (1) of the grid around it.
pub(super) fn shares(node: &BoxNode, axis: usize) -> bool {
    let grid = &node.style.grid;
    let own = [&grid.rows, &grid.columns][own_axis(node, axis)];
    own.subgrid.is_some() && node.style.display.is_grid() && !independent(&node.style)
}

/// What is in such a box, if that counts for the size of the tracks.
fn sharing(node: &BoxNode, axis: usize) -> Option<&[Rc<BoxNode>]> {
    let contain = node.style.containment(false);
    match &content(node).content {
        BoxContent::Grid(children)
            if shares(node, axis)
                && !children.is_empty()
                && !node.style.display.is_grid_lanes()
                && ![contain.height, contain.width][axis] =>
        {
            Some(children)
        }
        _ => None,
    }
}

/// What boxes in a subgrid are searched for. Everything around them asks, so each
/// box remembers the answer. The first two are for one axis or the other.
#[derive(Clone, Copy)]
enum Sought {
    Turned = 0,
    Shared = 2,
    Baselines = 4,
}

fn search(node: &BoxNode, what: Sought, axis: usize, look: impl FnOnce() -> bool) -> bool {
    let known = &node.cache.sought[what as usize + axis];
    known.get().unwrap_or_else(|| {
        counts::count(Work::Search);
        let found = look();
        known.set(Some(found));
        found
    })
}

/// Whether there are turned boxes among those that share these tracks.
pub(super) fn has_turned(node: &BoxNode, axis: usize) -> bool {
    let Some(children) = sharing(node, axis) else { return false };
    let own = own_axis(node, axis);
    let is_turned = matches!(node.content, BoxContent::Turned(..));
    search(node, Sought::Turned, axis, || is_turned || children.iter().any(|child| has_turned(child, own)))
}

/// Whether items in there can share baselines with those outside.
fn has_baselines_in(node: &BoxNode, axis: usize) -> bool {
    let Some(children) = sharing(node, axis) else { return false };
    let own = own_axis(node, axis);
    let flex = &content(node).style.flex;
    let is_aligned = |child: &Rc<BoxNode>| {
        let how = [flex.align_of(&child.style.flex), flex.justify_of(&child.style.flex)][own];
        !child.style.position.leaves_flow() && (how.is_baseline() || has_baselines_in(child, own))
    };
    search(node, Sought::Shared, axis, || children.iter().any(is_aligned))
}

/// Stands in for the tracks of the grid around, whose sizes are not known yet.
fn open_tracks(grid: &mut GridStyle, axis: usize, count: usize) {
    let template = if axis == 0 { &mut grid.rows } else { &mut grid.columns };
    let Some(names) = template.subgrid.take() else { return };
    template.before = Sections::named(vec![(vec![Track::AUTO], count)], &names.lines(count + 1));
    grid.inherited_tracks[axis] = true;
}

/// How a box in subgrids sees the tracks that are sized.
#[derive(Clone, Copy)]
pub(super) struct Way<'e> {
    /// The first track that it is in.
    pub first: usize,
    /// What the boxes around take of each of those, before and after.
    pub edges: &'e [[f32; 2]],
    pub gap: f32,
    /// Whether its top or left is at the bottom or right of the outermost grid.
    pub is_mirrored: bool,
    /// Whether that grid has columns that count from the right.
    pub is_rtl: bool,
}

pub(super) struct Contribution<'a> {
    pub node: &'a BoxNode,
    pub span: Range<usize>,
    pub extra: f32,
    /// How much room it takes, if that is not its width.
    pub size: Option<f32>,
    /// The edge that its baseline keeps to and the track, and how far it is from
    /// there.
    pub baseline: Option<((usize, usize), f32)>,
    /// How high its area is, if that is known before the columns are.
    pub height: Option<f32>,
    /// Whether it is as high as that.
    pub fills: bool,
}

impl Contribution<'_> {
    /// How far it has to move for its baseline to meet the others.
    pub fn shim(&self, most: &Reaches) -> f32 {
        self.baseline.and_then(|(group, reach)| Some(most.get(&group)? - reach)).unwrap_or(0.0)
    }
}

/// Adds how far the baselines of these reach.
pub(super) fn reach_furthest(items: &[Contribution], most: &mut Reaches) {
    for (group, reach) in items.iter().filter_map(|item| item.baseline) {
        let most = most.entry(group).or_insert(f32::NEG_INFINITY);
        *most = reach.max(*most);
    }
}

/// The rows that an item is in, if their sizes do not depend on its columns.
#[derive(Clone, Copy)]
pub(super) struct Around<'a> {
    pub rows: Option<&'a Lanes>,
    pub place: &'a Range<usize>,
    /// Whether the item is as high as its area.
    pub fills: bool,
    /// Whether it can end up in other lanes, so that turned boxes share nothing.
    pub is_loose: bool,
}

impl Around<'_> {
    fn height(&self) -> Option<f32> {
        self.rows.map(|rows| rows.length(self.place))
    }

    /// The part of the rows that a subgrid has. They are its columns if it is
    /// turned, which `axis` says.
    fn inherit(&self, style: &ComputedStyle, axis: usize) -> Option<Lanes> {
        let rows = self.rows.filter(|rows| rows.stretches.is_empty())?;
        let own_gap = own_gap(style, axis, rows.gap);
        let edges = inset(style, 0.0);
        let [top, bottom] = [(&style.margin.top, edges.top), (&style.margin.bottom, edges.bottom)]
            .map(|(margin, edge)| edge + margin.resolve(0.0).unwrap_or(0.0));
        let mut tracks = rows.tracks[self.place.clone()].to_vec();
        if let Some([start, size]) = tracks.first_mut() {
            (*start, *size) = (*start + top, *size - top);
        }
        if let Some([_, size]) = tracks.last_mut() {
            *size -= bottom;
        }
        let half = (own_gap - rows.gap) / 2.0;
        let size = tracks.iter().map(|track| track[1]).sum();
        let count = tracks.len();
        Some(
            Lanes { tracks, stretches: Rc::from([]), steps: Vec::new(), count, gap: rows.gap, size }
                .inset(half),
        )
    }

    /// The rows that a grid in there has of its own, unless they depend on what
    /// is in them.
    fn own(&self, grid: &Grid, style: &ComputedStyle) -> Option<Lanes> {
        if style.display.is_grid_lanes() || style.grid.rows.repeated.is_some() {
            return None;
        }
        let edges = inset(style, 0.0);
        let vertical = edges.top + edges.bottom;
        let around = self.height();
        let limit = |size| content_size(size, around, vertical, style);
        let height = match limit(&style.height) {
            Some(height) => {
                let most = limit(&style.max_height).unwrap_or(f32::INFINITY);
                Some(height.min(most).max(limit(&style.min_height).unwrap_or(0.0)))
            }
            None => around.filter(|_| self.fills).map(|around| height_in(style, 0.0, around)),
        };
        let axis = grid.axis(0, &style.grid.auto_rows, &[]);
        let is_known = |track: &Track<LengthPercentage>| match (&track.min, &track.max) {
            (Breadth::Fixed(min), Breadth::Fixed(max)) => {
                height.is_some() || min == max && !min.has_percentage()
            }
            (_, Breadth::Fraction(_)) => height.is_some(),
            _ => false,
        };
        if !axis.tracks.iter().all(is_known) {
            return None;
        }
        let gap = style.flex.row_gap.resolve(height.unwrap_or(0.0));
        let room = height.map_or(Room::Open, Room::Exactly);
        let sizes = size_tracks(&axis, room, gap, false, &[], &|_, _| 0.0);
        Some(Lanes::new(&axis, &sizes, gap, (style.flex.align_content, false), height))
    }
}

/// An item in a subgrid that shares a baseline with others in its row.
pub(super) struct Nested {
    /// Its rows in the outermost grid.
    pub span: Range<usize>,
    /// How much of those it takes, with the edges of the subgrids around it.
    pub height: f32,
    /// The edge that its baseline keeps to, and the row.
    pub group: (usize, usize),
    /// How far that is from the edge.
    pub reach: f32,
}

/// Whether items in a subgrid can share baselines with those outside of it.
pub(super) fn has_baselines(node: &BoxNode) -> bool {
    let style = &node.style;
    let BoxContent::Grid(children) = &node.content else { return false };
    let is_aligned = |child: &Rc<BoxNode>| {
        !child.style.position.leaves_flow()
            && (style.flex.align_of(&child.style.flex).is_baseline() || has_baselines(child))
    };
    style.grid.rows.subgrid.is_some()
        && !style.display.is_grid_lanes()
        && !style.containment(false).height
        && !independent(style)
        && search(node, Sought::Baselines, 0, || children.iter().any(is_aligned))
}

impl Layout<'_> {
    /// The items of a subgrid that does not know its rows yet, and its columns.
    pub(super) fn open_rows<'a>(&self, item: &Item<'a>, space: &Space) -> Option<(Grid<'a>, Lanes)> {
        let BoxContent::Grid(children) = &item.node.content else { return None };
        let style = &item.node.style;
        let count = item.place[0].len();
        let mut inner = (**style).clone();
        let own = Rc::make_mut(&mut inner.grid);
        own.inherited_tracks[0] = true;
        let names = own.rows.subgrid.take().unwrap_or_default().lines(count + 1);
        own.rows.before = Sections::named(vec![(vec![Track::AUTO], count)], &names);
        let grid = Grid::new(children, &inner, [1, 1]);
        let inset = inset(style, space.width);
        let width = (space.exact_width.unwrap_or(space.width) - inset.left - inset.right).max(0.0);
        let gap = style.flex.column_gap.resolve(width);
        let (axis, sizes, _) = self.column_sizes(&grid, style, Room::Exactly(width), gap, None);
        let justify = (style.flex.justify_content, style.rtl);
        let columns = Lanes::new(&axis, &sizes, gap, justify, Some(width));
        Some((grid, columns))
    }

    /// Finds the items in a subgrid that share baselines with others in the
    /// rows of the grid around it. `edges` is what is above and below its
    /// content in each of its rows, from `first` on, without its own part, and
    /// `grid` and `columns` are from [`Self::open_rows`].
    pub(super) fn nested_baselines(
        &self,
        (item, (grid, columns)): (&Item, &(Grid, Lanes)),
        space: &Space,
        gap: f32,
        (first, edges): (usize, &[[f32; 2]]),
        out: &mut Vec<Nested>,
    ) {
        let style = &item.node.style;
        let inset = inset(style, space.width);
        let columns = columns.clone().inset(style.grid.subgrid_inset[1]);
        let own_gap = if style.flex.normal_gap[0] { gap } else { style.flex.row_gap.resolve(0.0) };
        let half = (own_gap - gap) / 2.0;
        let outer = [
            inset.top + style.margin.top.resolve(space.width).unwrap_or(0.0),
            inset.bottom + style.margin.bottom.resolve(space.width).unwrap_or(0.0),
        ];
        let last = edges.len() - 1;
        let edges: Vec<[f32; 2]> = edges
            .iter()
            .enumerate()
            .map(|(row, [above, below])| {
                let is_edge = [row == 0, row == last];
                let own = |side: usize| if is_edge[side] { outer[side] } else { half };
                [above + own(0), below + own(1)]
            })
            .collect();
        for child in &grid.items {
            let width = columns.length(&child.place[1]);
            let axes = [None, Some((&columns, &grid.columns, grid.placement.before[1]))];
            let bound = inherit(child, width, axes, Some(&Reaches::new()));
            let bound = bound.as_ref().map(|node| Item { node, ..child.clone() });
            let child = bound.as_ref().unwrap_or(child);
            let space = self.item_space(child, width);
            let rows = child.place[0].clone();
            let span = first + rows.start..first + rows.end;
            if has_baselines(child.node)
                && let Some(own) = self.open_rows(child, &space)
            {
                let edges = (span.start, &edges[rows.clone()]);
                self.nested_baselines((child, &own), &space, own_gap, edges, out);
            }
            let Some(baseline) = child.baselines[0] else { continue };
            let size = self.measure(child.node, space);
            let at = baseline.select(size);
            let own = &child.node.style;
            if at.is_none()
                && [&own.height, &own.min_height, &own.max_height].iter().any(|size| size.has_percentage())
            {
                continue;
            }
            let row = child.track(0, baseline.group());
            let reach = reach_down((baseline, at), child, style, width, size.height);
            let margins = [&own.margin.top, &own.margin.bottom].map(|m| m.resolve(width).unwrap_or(0.0));
            let around = margins[0] + margins[1] + edges[rows.start][0] + edges[rows.end - 1][1];
            out.push(Nested {
                span,
                height: size.height + around,
                group: (baseline.group(), first + row),
                reach: reach + edges[row][baseline.group()],
            });
        }
    }

    /// Finds what is in a box that shares the rows (0) or columns (1) around it,
    /// however often boxes in there are turned. `area` is the width of its area
    /// and that of its content, or the height of that if only the columns are
    /// shared, and the tracks that it has of the grid around it the other way.
    pub(super) fn gather<'a>(
        &self,
        (node, place): (&'a BoxNode, &Place),
        axis: usize,
        way: Way,
        (width, room, others): (f32, Option<f32>, Option<&Lanes>),
        out: &mut Vec<Contribution<'a>>,
    ) {
        let Some(children) = sharing(node, axis) else { return };
        let (style, inner) = (&node.style, content(node));
        let own = own_axis(node, axis);
        let mut open = (*inner.style).clone();
        let tracks = Rc::make_mut(&mut open.grid);
        open_tracks(tracks, own, place[axis].len());
        open_tracks(tracks, 1 - own, place[1 - axis].len());
        let grid = Grid::new(children, &open, [1, 1]);

        // What the box itself takes at both ends, and between its tracks.
        let inset = inset(style, width);
        let margin = |size: &Size| size.resolve(width).unwrap_or(0.0);
        let mut ends = match axis {
            0 => [margin(&style.margin.top) + inset.top, margin(&style.margin.bottom) + inset.bottom],
            _ => [margin(&style.margin.left) + inset.left, margin(&style.margin.right) + inset.right],
        };
        if way.is_mirrored != way.is_rtl {
            ends.reverse();
        }
        let gap = own_gap(&inner.style, own, way.gap);
        let half = (gap - way.gap) / 2.0;
        let count = way.edges.len();
        let edges: Vec<[f32; 2]> = way
            .edges
            .iter()
            .enumerate()
            .map(|(index, [before, after])| {
                let own = [index == 0, index + 1 == count];
                let own = [0, 1].map(|end| if own[end] { ends[end] } else { half });
                [before + own[0], after + own[1]]
            })
            .collect();
        // Those are there without any items as well.
        for (index, extra) in [(0, edges[0][0]), (count - 1, edges[count - 1][1])] {
            let span = way.first + index..way.first + index + 1;
            let (size, baseline) = (Some(0.0), None);
            out.push(Contribution { node, span, extra, size, baseline, height: None, fills: false });
        }

        let is_mirrored = way.is_mirrored != is_mirrored(node, axis);
        let is_reversed = (is_mirrored != way.is_rtl) != (own == 1 && inner.style.rtl);
        let flip = |range: &Range<usize>| match is_reversed {
            true => count - range.end.min(count)..count - range.start,
            false => range.start..range.end.min(count),
        };
        // Heights depend on how wide the columns in there are.
        let columns = (own == 0 && others.is_none()).then(|| {
            let gap = open.flex.column_gap.resolve(room.unwrap_or(0.0));
            let (axis, sizes, _) =
                self.column_sizes(&grid, &open, room.map_or(Room::Max, Room::Exactly), gap, None);
            let how = (open.flex.justify_content, open.rtl);
            Lanes::new(&axis, &sizes, gap, how, room).inset(open.grid.subgrid_inset[1])
        });
        let others_reversed =
            others.is_some() && self::is_mirrored(node, 1 - axis) != (own == 0 && inner.style.rtl);
        for child in &grid.items {
            let across = &child.place[1];
            let width = match (&columns, others) {
                (Some(columns), _) => columns.length(across),
                (None, Some(others)) if own == 0 => {
                    let across = across.start..across.end.min(others.count);
                    match others_reversed {
                        true => others.length(&(others.count - across.end..others.count - across.start)),
                        false => others.length(&across),
                    }
                }
                _ => 0.0,
            };
            let bound = columns.as_ref().and_then(|columns| {
                let axes = [None, Some((columns, &grid.columns, grid.placement.before[1]))];
                inherit(child, width, axes, Some(&Reaches::new()))
            });
            let place = flip(&child.place[own]);
            if sharing(child.node, own).is_some() {
                let style = &child.node.style;
                let edges_across = crate::block::inset(style, width);
                let room = match own {
                    0 => self
                        .item_space(child, width)
                        .exact_width
                        .map(|width| (width - edges_across.left - edges_across.right).max(0.0)),
                    _ => content_size(&style.height, None, edges_across.top + edges_across.bottom, style),
                };
                let first = way.first + place.start;
                let way = Way { first, edges: &edges[place], gap, is_mirrored, is_rtl: way.is_rtl };
                self.gather((child.node, &child.place), own, way, (width, room, None), out);
                continue;
            }
            let baseline = child.baselines[own];
            let is_cyclic = |sizes: [&Size; 3]| sizes.iter().any(|size| size.has_percentage());
            let style = &child.node.style;
            let (size, reach) = if own == 0 {
                let bound = bound.as_ref().map(|node| Item { node, ..child.clone() });
                let child = bound.as_ref().unwrap_or(child);
                let size = self.measure(child.node, self.item_space(child, width));
                let margins = margin_sum([&style.margin.top, &style.margin.bottom], width);
                let reach = baseline.and_then(|baseline| {
                    let at = baseline.select(size);
                    let is_out =
                        at.is_none() && is_cyclic([&style.height, &style.min_height, &style.max_height]);
                    (!is_out).then(|| reach_down((baseline, at), child, &open, width, size.height))
                });
                (Some(size.height + margins), reach)
            } else {
                let is_out = child.node.across().is_none()
                    && is_cyclic([&style.width, &style.min_width, &style.max_width]);
                let baseline = baseline.filter(|_| !is_out);
                (None, baseline.map(|own| self.natural_reach(own, child, &open, Intrinsic::Max)))
            };
            let baseline = baseline.zip(reach).map(|(baseline, reach)| {
                let track = child.track(own, baseline.group());
                let track = flip(&(track..track + 1)).start;
                let side = usize::from((baseline.group() == 1) != is_mirrored);
                let end = usize::from((side == 1) != way.is_rtl);
                ((side, way.first + track), reach + edges[track][end])
            });
            out.push(Contribution {
                node: child.node,
                extra: edges[place.start][0] + edges[place.end - 1][1],
                span: way.first + place.start..way.first + place.end,
                size,
                baseline,
                height: None,
                fills: false,
            });
        }
    }

    /// Size automatic parent rows from the child rows before distributing
    /// any remaining space across the full span of the subgrid. `known` is from
    /// [`Self::open_rows`], if that was needed before.
    pub(super) fn subgrid_rows(
        &self,
        (item, known): (&Item, Option<(Grid, Lanes)>),
        space: &Space,
        gap: f32,
        spans: &mut Vec<Range<usize>>,
        heights: &mut Vec<f32>,
        packed: bool,
    ) {
        let span = &item.place[0];
        let style = &item.node.style;
        if style.containment(false).height || independent(style) {
            return;
        }
        let Some((grid, columns)) = known.or_else(|| self.open_rows(item, space)) else { return };
        let columns = columns.inset(style.grid.subgrid_inset[1]);
        let edges = inset(style, space.width);
        let top = edges.top + style.margin.top.resolve(space.width).unwrap_or(0.0);
        let bottom = edges.bottom + style.margin.bottom.resolve(space.width).unwrap_or(0.0);
        let half = if style.flex.normal_gap[0] { 0.0 } else { (style.flex.row_gap.resolve(0.0) - gap) / 2.0 };
        let mut automatic_height = 0.0f32;
        let auto_parent = packed && grid.rows.resolve(&style.grid.row).0.is_none();
        for child in &grid.items {
            let range = &child.place[0];
            let start = range.start.min(span.len() - 1);
            let end = range.end.min(span.len());
            let width = columns.length(&child.place[1]);
            // Its items are not all in one column if it shares those as well.
            let axes = [None, Some((&columns, &grid.columns, grid.placement.before[1]))];
            let bound = inherit(child, width, axes, Some(&Reaches::new()));
            let bound = bound.as_ref().map(|node| Item { node, ..child.clone() });
            let child = bound.as_ref().unwrap_or(child);
            let measured = self.measure(child.node, self.item_space(child, width));
            let margin = &child.node.style.margin;
            let above = if start == 0 { top } else { half } + margin.top.resolve(width).unwrap_or(0.0);
            let below =
                if end == span.len() { bottom } else { half } + margin.bottom.resolve(width).unwrap_or(0.0);
            let row = &child.node.style.grid.row;
            if auto_parent && range.len() == 1 {
                // Until the parent is packed, its single-row descendants
                // contribute to each candidate lane, even with a local line.
                automatic_height = automatic_height.max(measured.height + above + below);
            } else if grid.row_lanes && grid.rows.resolve(row).0.is_none() && range.len() == 1 {
                // An automatic child can touch either edge of its subgrid.
                // A one-row subgrid contributes both edges at once.
                let height = measured.height + above + below;
                let extra = if end < span.len() { bottom - half } else { 0.0 };
                automatic_height = automatic_height.max(height + extra);
            } else {
                spans.push(span.start + start..span.start + end);
                heights.push(measured.height + above + below);
            }
        }
        if automatic_height > 0.0 {
            for row in span.clone() {
                spans.push(row..row + 1);
                heights.push(automatic_height);
            }
        }
    }

    /// A subgrid's children participate directly in sizing their ancestor's
    /// tracks. Apply the container's edges only to items touching those edges.
    pub(super) fn contribute<'a>(
        &self,
        out: &mut Vec<Contribution<'a>>,
        (node, span): (&'a BoxNode, Range<usize>),
        edges: [f32; 2],
        gap: f32,
        root_rtl: bool,
        around: Around,
    ) {
        let style = &node.style;
        let is_turned = matches!(node.content, BoxContent::Turned(..));
        if !around.is_loose && (is_turned && sharing(node, 1).is_some() || has_baselines_in(node, 1)) {
            let mut ends = edges;
            if root_rtl {
                ends.reverse();
            }
            let mut edges = vec![[0.0; 2]; span.len()];
            edges[0][0] = ends[0];
            edges[span.len() - 1][1] = ends[1];
            let way = Way { first: span.start, edges: &edges, gap, is_mirrored: false, is_rtl: root_rtl };
            let inset = inset(style, 0.0);
            // Only those that are turned have lines as long as this.
            let height = content_size(&style.height, None, inset.top + inset.bottom, style)
                .or_else(|| Some(height_in(style, 0.0, around.height().filter(|_| around.fills)?)));
            let own = own_axis(node, 0);
            let others = around.inherit(style, own).filter(|_| own == 1 && shares(node, 0));
            let columns = 0..span.len();
            let place = [around.place.clone(), columns];
            self.gather((node, &place), 1, way, (0.0, height, others.as_ref()), out);
            return;
        }
        if let Some(names) = &style.grid.columns.subgrid
            && let BoxContent::Grid(children) = &node.content
            && !children.is_empty()
            && !style.containment(false).width
            && !independent(style)
        {
            let mut inner = (**style).clone();
            let own = Rc::make_mut(&mut inner.grid);
            own.inherited_tracks[1] = true;
            let template = &mut own.columns;
            template.subgrid = None;
            let names = names.lines(span.len() + 1);
            template.before = Sections::named(vec![(vec![Track::AUTO], span.len())], &names);
            let shared = style.grid.rows.subgrid.as_ref().and_then(|names| {
                let rows = around.inherit(style, 0)?;
                own.inherited_tracks[0] = true;
                own.rows.subgrid = None;
                let names = names.lines(rows.count + 1);
                own.rows.before = Sections::named(vec![(vec![Track::AUTO], rows.count)], &names);
                Some(rows)
            });
            let grid = Grid::new(children, &inner, [1, 1]);
            let rows = match style.grid.rows.subgrid {
                Some(_) => shared,
                None => around.own(&grid, style),
            };
            let inset = inset(style, 0.0);
            let left = edges[0] + inset.left + style.margin.left.resolve(0.0).unwrap_or(0.0);
            let right = edges[1] + inset.right + style.margin.right.resolve(0.0).unwrap_or(0.0);
            let own_gap = if style.flex.normal_gap[1] { gap } else { style.flex.column_gap.resolve(0.0) };
            let half = (own_gap - gap) / 2.0;
            for child in grid.items {
                let range = &child.place[1];
                let mut start = range.start.min(span.len() - 1);
                let mut end = range.end.min(span.len());
                if style.rtl != root_rtl {
                    (start, end) = (span.len() - end, span.len() - start);
                }
                let (at_left, at_right) =
                    if root_rtl { (end == span.len(), start == 0) } else { (start == 0, end == span.len()) };
                let extra = [if at_left { left } else { half }, if at_right { right } else { half }];
                let fills = child.node.replaced.is_none() && child.stretches_down();
                let is_loose = around.is_loose || child.is_loose;
                let around = Around { rows: rows.as_ref(), place: &child.place[0], fills, is_loose };
                let span = span.start + start..span.start + end;
                self.contribute(out, (child.node, span), extra, own_gap, root_rtl, around);
            }
        } else {
            let height = around.height();
            let fills = around.fills && height.is_some();
            let extra = edges[0] + edges[1];
            out.push(Contribution { node, span, extra, size: None, baseline: None, height, fills });
        }
    }
}

fn margin_sum(margins: [&Size; 2], width: f32) -> f32 {
    margins.iter().filter_map(|margin| margin.resolve(width)).sum()
}

/// Gives a subgrid the tracks that it is in. `shared` is how far baselines in
/// those reach, or `None` to leave out turned boxes.
pub(super) fn inherit(
    item: &Item,
    width: f32,
    axes: [Option<(&Lanes, &Explicit, usize)>; 2],
    shared: Option<&Reaches>,
) -> Option<Rc<BoxNode>> {
    let source = &item.node.style;
    let grid = &source.grid;
    if !source.display.is_grid()
        || grid.rows.subgrid.is_none() && grid.columns.subgrid.is_none()
        || independent(source)
        || shared.is_none() && item.node.across().is_some()
    {
        return None;
    }
    let mut style = (**source).clone();
    let edges = inset(&style, width);
    let margin = &style.margin;
    let sides = [
        [(&margin.top, edges.top), (&margin.bottom, edges.bottom)],
        [(&margin.left, edges.left), (&margin.right, edges.right)],
    ];
    let rtl = content(item.node).style.rtl;
    let mut is_bound = [false; 2];
    for (axis, lanes) in axes.into_iter().enumerate() {
        let Some((lanes, explicit, before_lines)) = lanes else { continue };
        // The tracks of a turned box can go the other way, or across.
        let own = own_axis(item.node, axis);
        let is_mirrored = is_mirrored(item.node, axis);
        let grid = Rc::make_mut(&mut style.grid);
        let template = if own == 0 { &mut grid.rows } else { &mut grid.columns };
        let Some(names) = template.subgrid.take() else { continue };
        grid.inherited_tracks[own] = true;
        is_bound[axis] = true;
        let span = &item.place[axis];
        let count = span.len();
        if own == 0 {
            grid.areas.rows = grid.areas.rows.min(count);
        } else {
            grid.areas.columns = grid.areas.columns.min(count);
        }
        for area in &mut grid.areas.named {
            let lines = if own == 0 { &mut area.rows } else { &mut area.columns };
            *lines = lines.map(|line| line.min(count));
        }
        let [before, after] = sides[axis].map(|(margin, edge)| edge + margin.resolve(width).unwrap_or(0.0));
        let (before, after) = if axis == 1 && item.rtl { (after, before) } else { (before, after) };
        let reverse = ((axis == 1 && item.rtl) != is_mirrored) != (own == 1 && rtl);
        let normal = style.flex.normal_gap[own];
        let gap = if own == 0 { &mut style.flex.row_gap } else { &mut style.flex.column_gap };
        let parent_gap = lanes.gap;
        grid.subgrid_inset[own] = if normal { 0.0 } else { (gap.resolve(width) - parent_gap) / 2.0 };
        *gap = LengthPercentage::Px(parent_gap);
        if let Some(shared) = shared {
            let half = grid.subgrid_inset[own];
            // Only those in there, as a grid can have many.
            let inside =
                [0usize, 1].into_iter().flat_map(|side| shared.range((side, span.start)..(side, span.end)));
            let reaches = inside.inspect(|_| counts::count(Work::Baseline)).map(|((side, track), reach)| {
                let index = track - span.start;
                let is_end = (*side == 1) != (axis == 1 && item.rtl);
                let edge = match is_end {
                    false if index == 0 => before,
                    true if index + 1 == count => after,
                    _ => half,
                };
                let side = usize::from((*side == 1) != is_mirrored);
                ((side, if reverse { count - 1 - index } else { index }), reach - edge)
            });
            grid.shared_baselines[own] = reaches.collect();
        }
        let mut parts = lanes.lengths(span);
        if let Some(first) = parts.first_mut().and_then(|(lengths, _)| lengths.first_mut()) {
            *first -= before;
        }
        if let Some(last) = parts.last_mut().and_then(|(lengths, _)| lengths.last_mut()) {
            *last -= after;
        }
        if reverse {
            parts.reverse();
            parts.iter_mut().for_each(|(lengths, _)| lengths.reverse());
        }
        let fixed = |length: f32| {
            let size = Breadth::Fixed(LengthPercentage::Px(length.max(0.0)));
            Track { min: size.clone(), max: size, limit: None }
        };
        let parts = parts
            .into_iter()
            .map(|(lengths, times)| (lengths.into_iter().map(fixed).collect::<Vec<_>>(), times));
        let mut names = names.lines(count + 1);
        // Areas crossing a subgrid boundary still define both of their
        // implicit lines within the part of the area the subgrid covers.
        let outer = [span.start, span.end].map(|line| line as i32 - before_lines as i32);
        if outer[1] >= 0 {
            let outer = outer.map(|line| line.max(0) as usize);
            for (line, name) in explicit.names(outer) {
                let index = line + before_lines;
                let at = if reverse { span.end - index } else { index - span.start };
                names.entry(at).or_default().push(name);
            }
        }
        template.before = Sections::named(parts.collect(), &names);
    }
    if shared.is_some() {
        // It fills those tracks, whatever its sizes and margins say.
        let fill = |margin: &mut Size| {
            if *margin == Size::Auto {
                *margin = Size::Fixed(LengthPercentage::ZERO);
            }
        };
        if is_bound[0] {
            (style.height, style.min_height, style.max_height) = (Size::Auto, Size::Auto, Size::Auto);
            fill(&mut style.margin.top);
            fill(&mut style.margin.bottom);
        }
        if is_bound[1] {
            (style.width, style.min_width, style.max_width) = (Size::Auto, Size::Auto, Size::Auto);
            fill(&mut style.margin.left);
            fill(&mut style.margin.right);
        }
    }
    Some(item.node.bind(style))
}
