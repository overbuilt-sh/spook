//! Resolve a subgrid against the tracks it actually occupies. Keep the
//! original computed style and measurement cache independent of placement.

use super::baselines::{Reaches, reach_down};
use super::tracks::{Room, size_tracks};
use super::{Explicit, Grid, Item, Lanes, height_in};
use crate::block::{Layout, Space, content_size, inset};
use crate::boxes::{BoxContent, BoxNode};
use spook_css::grid::{Breadth, Sections, Track};
use spook_css::{ComputedStyle, LengthPercentage};
use std::ops::Range;
use std::rc::Rc;

fn independent(style: &ComputedStyle) -> bool {
    let contain = style.containment(false);
    contain.layout || contain.paint || style.container_type.has_size()
}

pub(super) struct Contribution<'a> {
    pub node: &'a BoxNode,
    pub span: Range<usize>,
    pub extra: f32,
    /// How high its area is, if that is known before the columns are.
    pub height: Option<f32>,
    /// Whether it is as high as that.
    pub fills: bool,
}

/// The rows that an item is in, if their sizes do not depend on its columns.
#[derive(Clone, Copy)]
pub(super) struct Around<'a> {
    pub rows: Option<&'a Lanes>,
    pub place: &'a Range<usize>,
    /// Whether the item is as high as its area.
    pub fills: bool,
}

impl Around<'_> {
    fn height(&self) -> Option<f32> {
        self.rows.map(|rows| rows.length(self.place))
    }

    /// The part of the rows that a subgrid has.
    fn inherit(&self, style: &ComputedStyle) -> Option<Lanes> {
        let rows = self.rows.filter(|rows| rows.stretches.is_empty())?;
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
        let half = match style.flex.normal_gap[0] {
            true => 0.0,
            false => (style.flex.row_gap.resolve(0.0) - rows.gap) / 2.0,
        };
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
        && children.iter().any(is_aligned)
}

impl Layout<'_> {
    /// Finds the items in a subgrid that share baselines with others in the
    /// rows of the grid around it. `edges` is what is above and below its
    /// content in each of its rows, from `first` on, without its own part.
    pub(super) fn nested_baselines(
        &self,
        item: &Item,
        space: &Space,
        gap: f32,
        (first, edges): (usize, &[[f32; 2]]),
        out: &mut Vec<Nested>,
    ) {
        let BoxContent::Grid(children) = &item.node.content else { return };
        let style = &item.node.style;
        let mut inner = (**style).clone();
        let own = Rc::make_mut(&mut inner.grid);
        own.inherited_tracks[0] = true;
        let names = own.rows.subgrid.take().unwrap_or_default().lines(edges.len() + 1);
        own.rows.before = Sections::named(vec![(vec![Track::AUTO], edges.len())], &names);
        let grid = Grid::new(children, &inner, [1, 1]);
        let inset = inset(style, space.width);
        let width = (space.exact_width.unwrap_or(space.width) - inset.left - inset.right).max(0.0);
        let column_gap = style.flex.column_gap.resolve(width);
        let (axis, sizes) = self.column_sizes(&grid, style, Room::Exactly(width), column_gap, None);
        let justify = (style.flex.justify_content, style.rtl);
        let columns =
            Lanes::new(&axis, &sizes, column_gap, justify, Some(width)).inset(style.grid.subgrid_inset[1]);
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
            let bound = inherit(child, width, axes, &Reaches::new());
            let bound = bound.as_ref().map(|node| Item { node, ..child.clone() });
            let child = bound.as_ref().unwrap_or(child);
            let space = self.item_space(child, width);
            let rows = child.place[0].clone();
            let span = first + rows.start..first + rows.end;
            if has_baselines(child.node) {
                self.nested_baselines(child, &space, own_gap, (span.start, &edges[rows.clone()]), out);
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

    /// Size automatic parent rows from the child rows before distributing
    /// any remaining space across the full span of the subgrid.
    pub(super) fn subgrid_rows(
        &self,
        item: &Item,
        space: &Space,
        gap: f32,
        spans: &mut Vec<Range<usize>>,
        heights: &mut Vec<f32>,
        packed: bool,
    ) {
        let BoxContent::Grid(children) = &item.node.content else { return };
        let span = &item.place[0];
        let style = &item.node.style;
        if style.containment(false).height || independent(style) {
            return;
        }
        let mut inner = (**style).clone();
        let own = Rc::make_mut(&mut inner.grid);
        own.inherited_tracks[0] = true;
        let rows = &mut own.rows;
        let names = rows.subgrid.take().unwrap_or_default().lines(span.len() + 1);
        rows.before = Sections::named(vec![(vec![Track::AUTO], span.len())], &names);
        let grid = Grid::new(children, &inner, [1, 1]);
        let edges = inset(style, space.width);
        let width = (space.exact_width.unwrap_or(space.width) - edges.left - edges.right).max(0.0);
        let column_gap = style.flex.column_gap.resolve(width);
        let (axis, sizes) = self.column_sizes(&grid, style, super::Room::Exactly(width), column_gap, None);
        let columns =
            Lanes::new(&axis, &sizes, column_gap, (style.flex.justify_content, style.rtl), Some(width));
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
}

/// A subgrid's children participate directly in sizing their ancestor's
/// tracks. Apply the container's edges only to items touching those edges.
pub(super) fn contribute<'a>(
    out: &mut Vec<Contribution<'a>>,
    node: &'a BoxNode,
    span: Range<usize>,
    edges: [f32; 2],
    gap: f32,
    root_rtl: bool,
    around: Around,
) {
    let style = &node.style;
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
            let rows = around.inherit(style)?;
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
            let around = Around { rows: rows.as_ref(), place: &child.place[0], fills };
            let span = span.start + start..span.start + end;
            contribute(out, child.node, span, extra, own_gap, root_rtl, around);
        }
    } else {
        let height = around.height();
        let fills = around.fills && height.is_some();
        out.push(Contribution { node, span, extra: edges[0] + edges[1], height, fills });
    }
}

/// Gives a subgrid the tracks that it is in. `shared` is how far baselines in
/// the rows reach.
pub(super) fn inherit(
    item: &Item,
    width: f32,
    axes: [Option<(&Lanes, &Explicit, usize)>; 2],
    shared: &Reaches,
) -> Option<Rc<BoxNode>> {
    let source = &item.node.style;
    let grid = &source.grid;
    if !source.display.is_grid()
        || grid.rows.subgrid.is_none() && grid.columns.subgrid.is_none()
        || independent(source)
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
    for (axis, lanes) in axes.into_iter().enumerate() {
        let Some((lanes, explicit, before_lines)) = lanes else { continue };
        let grid = Rc::make_mut(&mut style.grid);
        let template = if axis == 0 { &mut grid.rows } else { &mut grid.columns };
        let Some(names) = template.subgrid.take() else { continue };
        grid.inherited_tracks[axis] = true;
        let span = &item.place[axis];
        let count = span.len();
        if axis == 0 {
            grid.areas.rows = grid.areas.rows.min(count);
        } else {
            grid.areas.columns = grid.areas.columns.min(count);
        }
        for area in &mut grid.areas.named {
            let lines = if axis == 0 { &mut area.rows } else { &mut area.columns };
            *lines = lines.map(|line| line.min(count));
        }
        let [before, after] = sides[axis].map(|(margin, edge)| edge + margin.resolve(width).unwrap_or(0.0));
        let (before, after) = if axis == 1 && item.rtl { (after, before) } else { (before, after) };
        let reverse = axis == 1 && item.rtl != style.rtl;
        let normal = style.flex.normal_gap[axis];
        let gap = if axis == 0 { &mut style.flex.row_gap } else { &mut style.flex.column_gap };
        let parent_gap = lanes.gap;
        grid.subgrid_inset[axis] = if normal { 0.0 } else { (gap.resolve(width) - parent_gap) / 2.0 };
        *gap = LengthPercentage::Px(parent_gap);
        if axis == 0 {
            let half = grid.subgrid_inset[0];
            let own = shared.iter().filter(|((_, row), _)| span.contains(row)).map(|((side, row), reach)| {
                let index = row - span.start;
                let edge = match side {
                    0 if index == 0 => before,
                    1 if index + 1 == count => after,
                    _ => half,
                };
                ((*side, index), reach - edge)
            });
            grid.shared_baselines = own.collect();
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
    let mut bound = item.node.with_style(Rc::new(style));
    if let BoxContent::Turned(inner, _) = &mut bound.content
        && item.node.across().is_none()
    {
        let mut own = (*inner.style).clone();
        own.grid = bound.style.grid.clone();
        own.flex = bound.style.flex.clone();
        *inner = Rc::new(inner.with_style(Rc::new(own)));
    }
    Some(Rc::new(bound))
}
