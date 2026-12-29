//! Resolve a subgrid against the tracks it actually occupies. Keep the
//! original computed style and measurement cache independent of placement.

use super::{Explicit, Grid, Item, Lanes};
use crate::block::{Layout, Space, inset};
use crate::boxes::{BoxContent, BoxNode};
use spook_css::container::ContainerType;
use spook_css::grid::{Breadth, Track};
use spook_css::{ComputedStyle, LengthPercentage};
use std::ops::Range;
use std::rc::Rc;

fn independent(style: &ComputedStyle) -> bool {
    let contain = style.containment(false);
    contain.layout || contain.paint || style.container_type != ContainerType::Normal
}

pub(super) struct Contribution<'a> {
    pub node: &'a BoxNode,
    pub span: Range<usize>,
    pub extra: f32,
}

impl Layout<'_> {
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
        let rows = &mut Rc::make_mut(&mut inner.grid).rows;
        rows.before.tracks = vec![Track::AUTO; span.len()];
        rows.before.names = rows.subgrid.take().unwrap_or_default();
        rows.before.names.resize_with(span.len() + 1, Vec::new);
        let grid = Grid::new(children, &inner, [1, 1]);
        let edges = inset(style, space.width);
        let width = (space.exact_width.unwrap_or(space.width) - edges.left - edges.right).max(0.0);
        let column_gap = style.flex.column_gap.resolve(width);
        let hidden = grid.collapsed(1);
        let sizes = self.column_sizes(&grid, style, super::Room::Exactly(width), column_gap, &hidden);
        let columns =
            Lanes::new(&sizes, &hidden, column_gap, (style.flex.justify_content, style.rtl), Some(width));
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
) {
    let style = &node.style;
    if let Some(names) = &style.grid.columns.subgrid
        && let BoxContent::Grid(children) = &node.content
        && !children.is_empty()
        && !style.containment(false).width
        && !independent(style)
    {
        let mut inner = (**style).clone();
        let template = &mut Rc::make_mut(&mut inner.grid).columns;
        template.subgrid = None;
        template.before.tracks = vec![Track::AUTO; span.len()];
        template.before.names.clone_from(names);
        template.before.names.resize_with(span.len() + 1, Vec::new);
        let grid = Grid::new(children, &inner, [1, 1]);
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
            contribute(out, child.node, span.start + start..span.start + end, extra, own_gap, root_rtl);
        }
    } else {
        out.push(Contribution { node, span, extra: edges[0] + edges[1] });
    }
}

pub(super) fn inherit(
    item: &Item,
    width: f32,
    axes: [Option<(&Lanes, &Explicit, usize)>; 2],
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
        let Some(mut names) = template.subgrid.take() else { continue };
        grid.inherited_tracks[axis] = true;
        let tracks = &lanes.tracks[item.place[axis].clone()];
        let count = tracks.len();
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
        let fixed = |(i, &[_, length]): (usize, &[f32; 2])| {
            let first = if i == 0 { -before } else { 0.0 };
            let last = if i + 1 == count { -after } else { 0.0 };
            let size = Breadth::Fixed(LengthPercentage::Px((length + first + last).max(0.0)));
            Track { min: size.clone(), max: size, limit: None }
        };
        template.before.tracks = tracks.iter().enumerate().map(fixed).collect();
        if reverse {
            template.before.tracks.reverse();
        }
        names.resize_with(count + 1, Vec::new);
        // Areas crossing a subgrid boundary still define both of their
        // implicit lines within the part of the area the subgrid covers.
        let span = &item.place[axis];
        for (name, [start, end]) in &explicit.areas {
            let start = start + before_lines;
            let end = end + before_lines;
            if start < span.end && end > span.start {
                if start < span.start {
                    names[if reverse { count } else { 0 }].push(Rc::from(format!("{name}-start")));
                }
                if end > span.end {
                    names[if reverse { 0 } else { count }].push(Rc::from(format!("{name}-end")));
                }
            }
        }
        for (name, lines) in &explicit.names {
            for &line in lines {
                let index = line as usize + before_lines;
                let span = &item.place[axis];
                if (span.start..=span.end).contains(&index) {
                    let at = if reverse { span.end - index } else { index - span.start };
                    names[at].push(Rc::from(name.as_str()));
                }
            }
        }
        template.before.names = names;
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
