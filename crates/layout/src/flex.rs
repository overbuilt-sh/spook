//! Flexible boxes: <https://drafts.csswg.org/css-flexbox/#layout-algorithm>
//!
//! The main axis is the one items follow each other along; the cross axis is
//! the other one. Sizes here are border boxes unless they say otherwise.
//!
//! Known gap: `start` and `end` mean `flex-start` and `flex-end`.

use crate::align::{Baseline, clamp_baseline, own_ends, synthesized};
use crate::block::{
    Contents, Intrinsic, LaidOut, Layout, Measured, Sizing, Space, asks_for_height, content_size, inset,
    is_by_content,
};
use crate::boxes::{BoxContent, BoxNode, InlineItem};
use crate::breaks::{Groups, Row};
use crate::flex_lines::{balanced, filled};
use crate::position::{keep_safe, placeholder, relative_offset};
use crate::replaced::{Proportion, stretched};
use crate::{Fragment, FragmentContent, Rect};
use spook_css::align::{Alignment, Direction, Place};
use spook_css::{Align, ComputedStyle, Distribute, Edges, FlexWrap, LengthPercentage, Position, Size};
use std::rc::Rc;

/// Sizes and spaces along one axis of an item.
#[derive(Clone, Copy, Default)]
struct Axis {
    size: f32,
    min: f32,
    max: f32,
    /// Margins before and after. Auto margins are zero until space is shared.
    margin: [f32; 2],
    auto: [bool; 2],
    /// Where the border box starts, once known.
    position: f32,
}

impl Axis {
    fn clamp(&self, size: f32) -> f32 {
        size.min(self.max).max(self.min)
    }

    fn margins(&self) -> f32 {
        self.margin[0] + self.margin[1]
    }

    fn outer(&self) -> f32 {
        self.size + self.margins()
    }

    /// Gives `spare` space to auto margins, and returns whether there are any.
    fn fill_margins(&mut self, spare: f32) -> bool {
        let count = self.auto.iter().filter(|auto| **auto).count();
        for (margin, _) in self.margin.iter_mut().zip(self.auto).filter(|(_, auto)| *auto) {
            *margin = spare.max(0.0) / count as f32;
        }
        count > 0
    }
}

struct Item<'a> {
    index: usize,
    node: &'a BoxNode,
    main: Axis,
    cross: Axis,
    /// The main size before growing or shrinking.
    base: f32,
    /// Main axis border and padding, which never shrink.
    inset: f32,
    align: Align,
    /// The same if there is not enough room.
    tight: Align,
    /// Whether the item takes the height or width of its line.
    stretch: bool,
    /// What `stretch` as its size or limit across the lines takes, too.
    keyword: Option<Keyword>,
    baseline: Option<Baseline>,
}

/// The use of `stretch` in one axis of an item.
#[derive(Clone, Copy)]
struct Keyword {
    /// Whether that is the size, the least size and the greatest size.
    parts: [bool; 3],
    /// The size without limits, if it does not depend on the content.
    size: Option<f32>,
    /// Border and padding, which never shrink.
    inset: f32,
}

/// The largest distances from a shared baseline to the two margin edges.
#[derive(Clone, Copy)]
struct BaselineGroup {
    before: f32,
    after: f32,
}

#[derive(Default)]
struct Line<'a> {
    items: Vec<Item<'a>>,
    cross: f32,
    groups: [Option<BaselineGroup>; 2],
    /// Children that only keep the line as high as it was with them.
    collapsed: Vec<usize>,
}

impl Line<'_> {
    /// <https://drafts.csswg.org/css-flexbox/#cross-sizing>
    fn measure(&mut self, layout: &Layout, container: &Container) {
        let is_known = container.row && !container.wraps && container.height.is_some();
        for item in &mut self.items {
            // The line is as high as the container and the item as the line, so its
            // content has no say. Then that is only laid out once it has its height.
            if is_known && item.stretch && item.baseline.is_none() && item.keyword.is_none() {
                continue;
            }
            layout.measure_cross(item, container);
            let outer = item.cross.outer();
            if let Some(baseline) = item.baseline {
                let before = item.cross.margin[0] + baseline.offset;
                let after = outer - before;
                let group = self.groups[baseline.group()].get_or_insert(BaselineGroup { before, after });
                group.before = group.before.max(before);
                group.after = group.after.max(after);
                self.cross = self.cross.max(group.before + group.after);
            } else {
                self.cross = self.cross.max(outer);
            }
        }
    }

    /// Positions in the line, after it has taken its share of any extra room.
    fn baselines(&self, wrap_reverse: bool) -> [Option<f32>; 2] {
        [false, true].map(|end| {
            let group = self.groups[usize::from(end)]?;
            Some(if end != wrap_reverse { self.cross - group.after } else { group.before })
        })
    }
}

/// The container, as its items need to know it.
#[derive(Clone, Copy)]
struct Container<'a> {
    style: &'a ComputedStyle,
    width: f32,
    height: Option<f32>,
    /// The width that items of a column have, next to those of as many other
    /// lines as there should be.
    room: f32,
    row: bool,
    wraps: bool,
    /// Whether this only looks for the natural width of a column, so that
    /// `width` is no more than what its widest item asks for.
    is_natural: bool,
}

/// Space before the first of `count` things, and extra space between them.
pub fn distribute(how: Distribute, free: f32, count: usize) -> (f32, f32) {
    let n = count as f32;
    match how {
        Distribute::Center => (free / 2.0, 0.0),
        Distribute::End => (free, 0.0),
        Distribute::Start | Distribute::Stretch => (0.0, 0.0),
        // With too little space these start at the start.
        _ if free <= 0.0 || count == 0 => (0.0, 0.0),
        Distribute::SpaceBetween if count == 1 => (0.0, 0.0),
        Distribute::SpaceBetween => (0.0, free / (n - 1.0)),
        Distribute::SpaceAround => (free / n / 2.0, free / n),
        Distribute::SpaceEvenly => (free / (n + 1.0), free / (n + 1.0)),
    }
}

/// Whether items and lines come from the right or the bottom.
fn directions(style: &ComputedStyle) -> [bool; 2] {
    let flex = &style.flex;
    let [main, cross] = [flex.reverse, style.line_wrap() == FlexWrap::WrapReverse];
    if flex.column { [main, cross != style.rtl] } else { [main != style.rtl, cross] }
}

/// How alignment works along the lines of a container, and across them for an
/// item.
fn axes(style: &ComputedStyle, item: &ComputedStyle) -> [Direction; 2] {
    let flex = &style.flex;
    let (row, column) = (!flex.column, flex.column);
    let wrap_reverse = style.line_wrap() == FlexWrap::WrapReverse;
    let item_rtl = own_ends(item, style.writing)[usize::from(row)];
    [
        Direction { reversed: flex.reverse, rtl: row && style.rtl, item_rtl: false },
        Direction { reversed: wrap_reverse, rtl: column && style.rtl, item_rtl },
    ]
}

/// How items share a line. Columns only have a left and a right if blocks go
/// that way: <https://drafts.csswg.org/css-align/#positional-values>
fn justified(style: &ComputedStyle) -> Alignment {
    let mut how = style.flex.justify_content;
    if style.flex.column && matches!(how.place, Place::Left | Place::Right) {
        let is_end = match style.writing.side(0) {
            1 => how.place == Place::Left,
            3 => how.place == Place::Right,
            _ => false,
        };
        how.place = if is_end { Place::End } else { Place::Start };
    }
    how
}

/// Where an absolutely positioned child goes if nothing else says so: as if it
/// were the only item.
/// <https://drafts.csswg.org/css-flexbox/#abspos-items>
fn static_alignment(node: &BoxNode, container: &ComputedStyle) -> [f32; 2] {
    let flex = &container.flex;
    let [along, across] = axes(container, &node.style);
    let main = match justified(container).content(along, 0.0) {
        Distribute::Center | Distribute::SpaceAround | Distribute::SpaceEvenly => 0.5,
        Distribute::End => 1.0,
        _ => 0.0,
    };
    let cross = match flex.align_of(&node.style.flex).item(across, 0.0) {
        Align::Center => 0.5,
        Align::End => 1.0,
        // This falls back to `start`, which stays where it is.
        Align::Baseline if container.line_wrap() == FlexWrap::WrapReverse => 1.0,
        _ => 0.0,
    };
    let [reverse, wrap_reverse] = directions(container);
    let main = if reverse { 1.0 - main } else { main };
    let cross = if wrap_reverse { 1.0 - cross } else { cross };
    if flex.column { [cross, main] } else { [main, cross] }
}

/// Whether an item takes no room along its line.
pub fn is_collapsed(node: &BoxNode) -> bool {
    node.style.table.collapsed && !node.style.position.leaves_flow()
}

/// Whether being given a height changes anything inside a box.
pub fn height_matters(node: &BoxNode) -> bool {
    let asks = |style: &ComputedStyle| {
        let is_moved = style.position == Position::Relative
            && [&style.inset.top, &style.inset.bottom].iter().any(|size| size.has_percentage());
        asks_for_height(style) || is_moved
    };
    let is_relative = |node: &BoxNode| {
        asks(&node.style)
            || match &node.content {
                BoxContent::Captioned(captioned) => captioned.table.style.height.has_percentage(),
                // Anonymous boxes let percentages through.
                _ => node.is_anonymous() && height_matters(node),
            }
    };
    match &node.content {
        _ if node.is_centered || node.replaced.is_some() => true,
        _ if !node.style.flex.align_content.is_normal() => true,
        _ if node.legend.as_deref().is_some_and(is_relative) => true,
        BoxContent::Inlines(items) => items.iter().any(|item| match item {
            InlineItem::Atomic(node) | InlineItem::Float(node) => is_relative(node),
            InlineItem::Open { style, .. } => asks(style),
            _ => false,
        }),
        BoxContent::Blocks(blocks) => {
            blocks.iter().any(|block| !block.style.position.leaves_flow() && is_relative(block))
        }
        _ => true,
    }
}

impl Layout<'_> {
    /// Lays out a flex container's items. `limits` are the least and greatest
    /// height of its content box, for when `height` is up to the content.
    pub fn flex(
        &self,
        nodes: &[Rc<BoxNode>],
        style: &ComputedStyle,
        width: f32,
        height: Option<f32>,
        limits: (f32, f32),
    ) -> Contents {
        let flex = &style.flex;
        let row = !flex.column;
        let row_gap = flex.row_gap.resolve(height.unwrap_or(0.0));
        let column_gap = flex.column_gap.resolve(width);
        let wraps = style.line_wrap() != FlexWrap::NoWrap;
        let count = if row || !wraps { 1 } else { flex.line_count };
        let room = (width - column_gap * (count - 1) as f32) / count as f32;
        let container =
            Container { style, width, height, room: room.max(0.0), row, wraps, is_natural: false };
        let (main_gap, cross_gap) = if row { (column_gap, row_gap) } else { (row_gap, column_gap) };
        let inner_main = if row { Some(width) } else { height };
        let clamp_height = |height: f32| height.min(limits.1).max(limits.0);
        // The first round only finds how much room collapsed items keep.
        // <https://drafts.csswg.org/css-flexbox/#visibility-collapse>
        let has_collapsed = nodes.iter().any(|node| is_collapsed(node));
        let mut struts: Option<Vec<(usize, f32)>> = None;
        let (mut lines, inner_main, inner_cross, how, free) = loop {
            let skips = struts.is_some();
            let (mut lines, inner_main) =
                self.flex_lines(nodes, &container, main_gap, (inner_main, limits), skips);
            lines.iter_mut().for_each(|line| line.measure(self, &container));
            for (index, strut) in struts.iter().flatten() {
                let is_before = |line: &Line| line.items.first().is_some_and(|item| item.index < *index);
                let at = lines.partition_point(is_before).max(1) - 1;
                lines[at].cross = lines[at].cross.max(*strut);
                lines[at].collapsed.push(*index);
            }

            // Lines share the container's cross size.
            let inner_cross = if row { height } else { Some(width) };
            let cross_gaps = cross_gap * (lines.len() - 1) as f32;
            let content_cross = lines.iter().map(|l| l.cross).sum::<f32>() + cross_gaps;
            let inner_cross = inner_cross.unwrap_or_else(|| clamp_height(content_cross));
            let mut free = inner_cross - content_cross;
            let how = flex.align_content.content(axes(style, style)[1], free);
            if !container.wraps {
                lines[0].cross = inner_cross;
                free = 0.0;
            } else if how == Distribute::Stretch && free > 0.0 {
                let share = free / lines.len() as f32;
                lines.iter_mut().for_each(|line| line.cross += share);
                let last = lines.len() - 1;
                let others = lines[..last].iter().fold(0.0, |at, line| at + (line.cross + cross_gap));
                lines[last].cross = inner_cross - others;
                free = 0.0;
            }
            if skips || !has_collapsed {
                break (lines, inner_main, inner_cross, how, free);
            }
            let kept = lines.iter().flat_map(|line| line.items.iter().map(move |item| (item, line.cross)));
            struts = Some(
                kept.filter(|(item, _)| is_collapsed(item.node))
                    .map(|(item, cross)| (item.index, cross))
                    .collect(),
            );
        };
        // The last line ends exactly where the container does.
        let is_even = how == Distribute::SpaceBetween && free > 0.0 && lines.len() > 1;
        let (mut line_start, between) = distribute(how, free, lines.len());

        let mut contents = Contents::default();
        let mut fragments = Vec::with_capacity(nodes.len());
        let mut groups = Vec::new();
        let wrap_reverse = style.line_wrap() == FlexWrap::WrapReverse;
        if matches!(flex.reading_flow, spook_css::ReadingFlow::FlexVisual | spook_css::ReadingFlow::FlexFlow)
        {
            let visual = flex.reading_flow == spook_css::ReadingFlow::FlexVisual;
            let mut reading = Vec::new();
            for i in 0..lines.len() {
                let line = &lines[if visual && wrap_reverse { lines.len() - 1 - i } else { i }];
                let from = reading.len();
                reading.extend(line.items.iter().filter_map(|item| nodes[item.index].node));
                if visual && flex.reverse {
                    reading[from..].reverse();
                }
            }
            contents.reading = Some(Rc::new(reading));
        }
        let reverse_cross = directions(style)[1];
        let last_line = lines.len() - 1;
        let sources = if wrap_reverse { [last_line, 0] } else { [0, last_line] };
        for (index, line) in lines.iter_mut().enumerate() {
            if is_even && index == last_line {
                line_start = inner_cross - line.cross;
            }
            let start = if reverse_cross { inner_cross - line_start - line.cross } else { line_start };
            let mut own = Row { top: start, ..Row::default() };
            place_main(line, inner_main, main_gap, style);
            let baselines = line.baselines(wrap_reverse);
            let mut natural = [None; 2];
            let mut edges = [None; 2];
            for item in &mut line.items {
                align_cross(item, line.cross, baselines, reverse_cross);
                item.cross.position += start;

                let laid = self.flex_final(item, &container);
                let mut fragment = laid.fragment;
                let (x, y) = if row {
                    (item.main.position, item.cross.position)
                } else {
                    (item.cross.position, item.main.position)
                };
                fragment.rect = Rect { x, y, ..fragment.rect };
                fragment.relate(relative_offset(&item.node.style, width, height, style.rtl));
                // The first and last items in visual order can differ from
                // the first and last ones with a natural baseline.
                for (side, at) in [laid.first_baseline, laid.last_baseline].into_iter().enumerate() {
                    if sources[side] != index {
                        continue;
                    }
                    let replace = (side == 1) != flex.reverse;
                    let size = fragment.rect.height;
                    let at = at.map(|b| clamp_baseline(b, size, item.node.style.overflow_y.scrolls()));
                    if let Some(b) = at
                        && (replace || natural[side].is_none())
                    {
                        natural[side] = Some(b + y);
                    }
                    if replace || edges[side].is_none() {
                        edges[side] = Some(y + at.unwrap_or_else(|| synthesized(style, true, size)));
                    }
                }
                own.children.push(item.index);
                fragments.push((item.index, fragment));
            }
            for index in &line.collapsed {
                let mut fragment = placeholder(&nodes[*index], Rect::default(), [0.0; 2]);
                (fragment.node, fragment.content) = (nodes[*index].node, FragmentContent::Box);
                *(if row { &mut fragment.rect.y } else { &mut fragment.rect.x }) = start;
                own.children.push(*index);
                fragments.push((*index, fragment));
            }
            // <https://drafts.csswg.org/css-flexbox/#flex-baselines>
            // A row prefers a shared baseline. A column uses its edge item.
            let export = |side: usize| {
                if row {
                    baselines[side]
                        .or(baselines[1 - side])
                        .map(|b| start + b)
                        .or(natural[side])
                        .or(edges[side])
                } else {
                    edges[side]
                }
            };
            if index == sources[0] {
                contents.first_baseline = export(0);
            }
            if index == sources[1] {
                contents.last_baseline = export(1);
            }
            own.bottom = own.top + line.cross;
            groups.push(own);
            line_start += line.cross + cross_gap + between;
        }
        contents.height = if row { inner_cross } else { inner_main };
        let area = Rect { x: 0.0, y: 0.0, width, height: contents.height };
        for (index, node) in nodes.iter().enumerate().filter(|(_, node)| node.style.position.leaves_flow()) {
            let mut fragment = placeholder(node, area, static_alignment(node, style));
            let is_safe = |how: Alignment| how.safe == Some(true);
            let [along, across] = [is_safe(justified(style)), is_safe(flex.align_of(&node.style.flex))];
            keep_safe(&mut fragment, if row { [along, across] } else { [across, along] }, style);
            fragments.push((index, fragment));
        }
        // Lines may be in reverse, but painting follows the order of the items.
        fragments.sort_by_key(|(index, _)| *index);
        contents.fragments = fragments.into_iter().map(|(_, fragment)| fragment).collect();
        if let Some(mut decorations) = crate::gaps::Decorations::new(style) {
            let [reverse, wrap_reverse] = directions(style);
            let mut previous: Option<&Row> = None;
            let mut previous_gaps = Vec::new();
            let count = lines.iter().map(|l| l.items.len().saturating_sub(1)).sum();
            let mut assigned = 0;
            for (i, (line, group)) in lines.iter().zip(&groups).enumerate() {
                let mut gaps = Vec::new();
                let margin_box = |item: &Item| {
                    let start = item.main.position - item.main.margin[0];
                    [start, start + item.main.outer()]
                };
                for pair in line.items.windows(2) {
                    let [first, last] = if reverse { [&pair[1], &pair[0]] } else { [&pair[0], &pair[1]] };
                    let gap = [margin_box(first)[1], margin_box(last)[0]];
                    let at = (gap[0] + gap[1]) / 2.;
                    let mut edges = [i.checked_sub(1), (i + 1 < lines.len()).then_some(i)].map(|index| {
                        index
                            .map(|j| {
                                crate::gaps::Crossing::new(
                                    cross_gap + between,
                                    decorations.rules(row),
                                    j,
                                    lines.len() - 1,
                                )
                            })
                            .unwrap_or_default()
                    });
                    if wrap_reverse {
                        edges.reverse();
                    }
                    decorations.between(
                        !row,
                        (assigned, count),
                        at,
                        [group.top, group.bottom],
                        &mut [],
                        edges,
                    );
                    assigned += 1;
                    gaps.push(gap);
                }
                if let Some(before) = previous {
                    let center = if wrap_reverse {
                        (group.bottom + before.top) / 2.
                    } else {
                        (before.bottom + group.top) / 2.
                    };
                    if decorations.rules(row).breaks == "intersection" {
                        previous_gaps.extend_from_slice(&gaps);
                    } else {
                        previous_gaps.clear();
                    }
                    decorations.line(
                        row,
                        i - 1,
                        lines.len() - 1,
                        center,
                        [0., inner_main],
                        &mut previous_gaps,
                    );
                }
                previous_gaps = gaps;
                previous = Some(group);
            }
            if self.cutting.get() {
                contents.groups = grouped(groups, &contents.fragments, row);
            }
            decorations.paint(&mut contents);
        } else if self.cutting.get() {
            contents.groups = grouped(groups, &contents.fragments, row);
        }
        contents
    }

    /// Collects items into lines and flexes them. `main` is the main size of
    /// the container, if it is known, and else its limits. Returns the one that
    /// it gets as well. `skips` leaves out collapsed items.
    fn flex_lines<'a>(
        &self,
        nodes: &'a [Rc<BoxNode>],
        container: &Container,
        gap: f32,
        (main, limits): (Option<f32>, (f32, f32)),
        skips: bool,
    ) -> (Vec<Line<'a>>, f32) {
        // A column still wraps at its greatest height if it has no exact one.
        let wrap_at = main.unwrap_or(limits.1);
        let is_item = |node: &BoxNode| !node.style.position.leaves_flow() && !(skips && is_collapsed(node));
        let items = nodes.iter().enumerate().filter(|(_, node)| is_item(node));
        let items: Vec<_> = items.map(|(index, node)| self.flex_item(index, node, container)).collect();
        let sizes = items.iter().map(|item| item.main.outer());
        let flex = &container.style.flex;
        let counts = if !container.wraps {
            vec![items.len()]
        } else if flex.balance {
            let sizes: Vec<_> = sizes.map(|size| size.max(0.0)).collect();
            balanced(&sizes, gap, wrap_at, flex.line_count as usize)
        } else {
            filled(&sizes.collect::<Vec<_>>(), gap, wrap_at, 1)
        };
        let mut items = items.into_iter();
        let line = |count: usize| Line { items: items.by_ref().take(count).collect(), ..Line::default() };
        let mut lines: Vec<_> = counts.into_iter().map(line).collect();
        if lines.is_empty() {
            lines.push(Line::default());
        }

        let gaps = |line: &Line| gap * line.items.len().saturating_sub(1) as f32;
        let main = main.unwrap_or_else(|| {
            let length = |line: &Line| line.items.iter().map(|i| i.main.outer()).sum::<f32>() + gaps(line);
            lines.iter().map(length).fold(0.0, f32::max).min(limits.1).max(limits.0)
        });
        for line in &mut lines {
            let available = main - gaps(line);
            resolve_lengths(&mut line.items, available);
        }
        (lines, main)
    }

    /// The natural width of a column that wraps, which has all its lines beside
    /// each other. `widest` is what the widest item asks for, and `height` the
    /// height of the container, if that is known.
    /// <https://drafts.csswg.org/css-flexbox/#intrinsic-cross-sizes>
    pub fn wrapped_width(
        &self,
        nodes: &[Rc<BoxNode>],
        style: &ComputedStyle,
        height: Option<f32>,
        widest: f32,
    ) -> f32 {
        let edges = inset(style, 0.0);
        let limit = |size: &Size| content_size(size, None, edges.top + edges.bottom, style);
        let least = limit(&style.min_height).unwrap_or(0.0);
        let limits = (least, limit(&style.max_height).unwrap_or(f32::INFINITY).max(least));
        let is_shifted = |node: &Rc<BoxNode>| style.flex.align_of(&node.style.flex).is_baseline();
        let is_balanced = style.flex.balance && style.flex.line_count > 1;
        let is_long = height.is_none() && limits.1 == f32::INFINITY;
        if is_long && !is_balanced && !nodes.iter().any(is_shifted) {
            return widest;
        }
        let container = Container {
            style,
            width: widest,
            height,
            room: widest,
            row: false,
            wraps: true,
            is_natural: true,
        };
        let gap = style.flex.row_gap.resolve(height.unwrap_or(0.0));
        let (mut lines, _) = self.flex_lines(nodes, &container, gap, (height, limits), true);
        lines.iter_mut().for_each(|line| line.measure(self, &container));
        let gaps = style.flex.column_gap.resolve(0.0) * (lines.len() - 1) as f32;
        lines.iter().map(|line| line.cross).sum::<f32>() + gaps
    }

    /// Works out an item's base size and limits.
    fn flex_item<'a>(&self, index: usize, node: &'a BoxNode, container: &Container) -> Item<'a> {
        let style = &node.style;
        let Container { width, height, row, .. } = *container;
        let edges = inset(style, width);
        let (horizontal, vertical) = (edges.left + edges.right, edges.top + edges.bottom);
        let margins = [&style.margin.left, &style.margin.right].map(|m| m.resolve(width).unwrap_or(0.0));
        // Percentages still refer to all of the width.
        let room = if row { width } else { container.room };
        let available = (room - margins[0] - margins[1] - horizontal).max(0.0);
        // Intrinsic widths describe the content box even under border-box sizing.
        let measure_width = |size: &Size| {
            let content = match size {
                Size::MinContent => self.intrinsic(node, Intrinsic::Min),
                Size::MaxContent => self.intrinsic(node, Intrinsic::Max),
                Size::FitContentLimit(limit) => self.fit_width(node, limit, width, horizontal),
                _ => self.fit_content(node, available),
            };
            content + horizontal
        };
        let intrinsic_width = |size: &Size| self.within_box(node, (width, height), || measure_width(size));
        // The size of the border box that a property asks for.
        let across = |size: &Size| match size {
            Size::Stretch => Some((room - margins[0] - margins[1]).max(horizontal)),
            size => content_size(size, Some(width), horizontal, style).map(|size| size + horizontal),
        };
        let down = |size: &Size| match (size, height) {
            (Size::Stretch, Some(height)) => {
                Some(stretched(style, width, height, &edges, [false; 2]) + vertical)
            }
            _ => content_size(size, height, vertical, style).map(|size| size + vertical),
        };
        let border_size = |size: &Size, row: bool| if row { across(size) } else { down(size) };
        let axis = |min: &Size, max: &Size, row: bool, before: &Size, after: &Size| {
            let inset = if row { horizontal } else { vertical };
            let limit = |size: &Size| {
                if row && is_by_content(size) { Some(intrinsic_width(size)) } else { border_size(size, row) }
            };
            Axis {
                size: 0.0,
                min: limit(min).unwrap_or(0.0).max(inset),
                max: limit(max).unwrap_or(f32::INFINITY),
                margin: [before, after].map(|m| m.resolve(width).unwrap_or(0.0)),
                auto: [before, after].map(|m| *m == Size::Auto),
                position: 0.0,
            }
        };
        let Edges { top, right, bottom, left } = &style.margin;
        let sides = axis(&style.min_width, &style.max_width, true, left, right);
        let ends = axis(&style.min_height, &style.max_height, false, top, bottom);
        let (mut main, mut cross) = if row { (sides, ends) } else { (ends, sides) };
        let (inset, size, min_size, [cross_size, cross_min, cross_max]) = if row {
            let cross = [&style.height, &style.min_height, &style.max_height];
            (horizontal, &style.width, &style.min_width, cross)
        } else {
            (vertical, &style.height, &style.min_height, [&style.width, &style.min_width, &style.max_width])
        };
        let parts = [cross_size, cross_min, cross_max].map(|size| *size == Size::Stretch);
        let keyword = parts.contains(&true).then(|| Keyword {
            parts,
            size: border_size(cross_size, !row),
            inset: if row { vertical } else { horizontal },
        });
        let alignment = container.style.flex.align_of(&style.flex);
        let [_, across_lines] = axes(container.style, style);
        let align = alignment.item(across_lines, 0.0);
        let stretch = matches!(align, Align::Stretch | Align::Normal)
            && *cross_size == Size::Auto
            && cross.auto == [false; 2];

        if !row {
            // Heights depend on the width, so that comes first.
            let preferred = match across(&style.width) {
                // Percentages have nothing to refer to yet.
                _ if container.is_natural => {
                    cross.margin = [left, right].map(|margin| margin.resolve(0.0).unwrap_or(0.0));
                    let outer = self.within(height, false, || self.outer_intrinsic(node, Intrinsic::Max));
                    outer - cross.margins()
                }
                Some(width) => width,
                None if stretch && !container.wraps => available + horizontal,
                None => intrinsic_width(&style.width),
            };
            cross.size = cross.clamp(preferred);
            // All of these are the height of the content.
            let by_content = || {
                let space = Space {
                    exact_width: Some(cross.size),
                    ignore_height: true,
                    ignore_limits: true,
                    ..Space::new(width, height, Sizing::ShrinkToFit, true)
                };
                self.turned_height(node, space).unwrap_or_else(|| self.measure(node, space).height)
            };
            if is_by_content(&style.min_height) {
                main.min = by_content();
            }
            if is_by_content(&style.max_height) {
                main.max = by_content();
            }
        }
        // What a known cross size makes of the main size.
        let proportion = Proportion::new(style, node.replaced.as_ref(), &edges);
        let filled = height.filter(|_| stretch && !container.wraps);
        let known = match row {
            true => down(&style.height)
                .or(filled.map(|height| height - cross.margins()))
                .map(|size| cross.clamp(size)),
            false => Some(cross.size),
        };
        let by_ratio = proportion.zip(known).map(|(proportion, cross)| match row {
            true => proportion.across(cross - vertical) + horizontal,
            false => proportion.down(cross - horizontal) + vertical,
        });
        let inner = if node.replaced.is_some() { height } else { known.map(|known| known - vertical) };
        // The item's own size and limits only come in later.
        let content = |intrinsic| {
            if let Some(natural) = &node.replaced {
                let mut bare = ComputedStyle::clone(style);
                let sizes = match row {
                    true => [&mut bare.width, &mut bare.min_width, &mut bare.max_width],
                    false => [&mut bare.height, &mut bare.min_height, &mut bare.max_height],
                };
                sizes.into_iter().for_each(|size| *size = Size::Auto);
                if row {
                    natural.used_width(&bare, (None, inner), &edges, Some(available)) + inset
                } else {
                    natural.height_for(&bare, cross.size - horizontal, proportion) + inset
                }
            } else if row {
                self.within(inner, false, || self.intrinsic(node, intrinsic)) + inset
            } else {
                let space = Space {
                    exact_width: Some(cross.size),
                    ignore_height: true,
                    ignore_limits: true,
                    ..Space::new(width, height, Sizing::ShrinkToFit, true)
                };
                self.turned_height(node, space).unwrap_or_else(|| self.measure(node, space).height)
            }
        };
        let own_size = border_size(size, row);
        let basis = match &style.flex.basis {
            Size::Auto => size,
            other => other,
        };
        // Use the same cross-size basis as the automatic minimum, including
        // the definite stretched height of a single-line row.
        let base = border_size(basis, row).or(by_ratio).unwrap_or_else(|| {
            if row && is_by_content(basis) {
                self.within(inner, false, || measure_width(basis))
            } else {
                content(Intrinsic::Max)
            }
        });
        let overflow = if row { style.overflow_x } else { style.overflow_y };
        if min_size.is_automatic() && !overflow.scrolls() && !container.style.is_old_box() {
            // <https://drafts.csswg.org/css-flexbox/#min-size-auto>
            let mut least = content(Intrinsic::Min);
            if let Some(proportion) = proportion {
                let bound = |cross: f32| match row {
                    true => proportion.across(cross - vertical) + horizontal,
                    false => proportion.down(cross - horizontal) + vertical,
                };
                least = least.min(bound(cross.max)).max(if cross.min > 0.0 { bound(cross.min) } else { 0.0 });
                if let Some(size) = by_ratio {
                    least = if node.replaced.is_some() { least.min(size) } else { least.max(size) };
                }
            }
            // Controls get as small as what is not in percent, as they need no room
            // for any content.
            let squeezed = (own_size.is_some() && node.is_sized_control() && size.has_percentage())
                .then(|| content_size(size, Some(0.0), inset, style).unwrap_or(0.0) + inset);
            let least = squeezed.unwrap_or(least.min(own_size.unwrap_or(f32::INFINITY))).min(main.max);
            main.min = main.min.max(least);
        }
        if matches!(node.content, BoxContent::Table(_) | BoxContent::Captioned(_)) {
            // Tables never get smaller than what is in them.
            main.min = main.min.max(content(Intrinsic::Min));
        }
        main.size = main.clamp(base);
        let tight = alignment.item(across_lines, -1.0);
        let last = alignment.place == Place::LastBaseline;
        let baseline = (alignment.is_baseline() && cross.auto == [false; 2])
            .then(|| Baseline::new((container.style, container.row), style, last));
        Item { index, node, main, cross, base, inset, align, tight, stretch, keyword, baseline }
    }

    /// Finds the cross size an item would like, given its main size.
    fn measure_cross(&self, item: &mut Item, container: &Container) {
        let style = &item.node.style;
        let at = if container.row {
            let space = row_space(item, container);
            let height = item.baseline.is_none().then(|| self.turned_height(item.node, space)).flatten();
            let measured = height.map_or_else(|| self.measure(item.node, space), Measured::of_height);
            item.cross.size = measured.height;
            item.baseline.and_then(|b| b.select(measured))
        } else {
            let edges = inset(style, container.width);
            let proportion = Proportion::new(style, item.node.replaced.as_ref(), &edges);
            if let Some(proportion) = proportion.filter(|_| style.width == Size::Auto)
                && (container.wraps || !item.stretch)
            {
                // The width follows the height that the item ended up with.
                let width = proportion.across(item.main.size - edges.top - edges.bottom);
                item.cross.size = item.cross.clamp(width + edges.left + edges.right);
            }
            let Some(baseline) = item.baseline else { return };
            self.baseline_across(item.node, baseline, &edges, [item.cross.size, item.main.size])
        };
        if let Some(baseline) = &mut item.baseline {
            let overflow = if container.row { style.overflow_y } else { style.overflow_x };
            let size = item.cross.size;
            let at = at.unwrap_or_else(|| synthesized(container.style, container.row, size));
            baseline.offset = clamp_baseline(at, size, overflow.scrolls());
        }
    }

    pub fn measure(&self, node: &BoxNode, space: Space) -> Measured {
        let is_same = |(of, rough, _): &&(Space, Option<bool>, Measured)| {
            *of == space && rough.is_none_or(|rough| rough == self.rough.get())
        };
        if let Some((_, rough, measured)) = node.cache.measured.borrow().iter().find(is_same) {
            self.follows.set(self.follows.get() || rough.is_some());
            return *measured;
        }
        let follows = self.follows.replace(false);
        let laid = self.block(node, space);
        let rough = self.follows.get().then_some(self.rough.get());
        self.follows.set(follows || rough.is_some());
        let measured = Measured {
            height: laid.fragment.rect.height,
            natural: laid.natural,
            baseline: laid.first_baseline,
            last_baseline: laid.last_baseline,
        };
        node.cache.measured.borrow_mut().push((space, rough, measured));
        measured
    }

    fn flex_final(&self, item: &Item, container: &Container) -> LaidOut {
        if !container.row {
            let style = &item.node.style;
            // <https://drafts.csswg.org/css-flexbox/#definite-sizes>
            let basis = if style.flex.basis == Size::Auto { &style.height } else { &style.flex.basis };
            let is_known = container.height.is_some()
                || content_size(basis, None, 0.0, style).is_some()
                || style.aspect_ratio.ratio.is_some();
            let space = Space {
                exact_width: Some(item.cross.size),
                exact_height: Some(item.main.size),
                is_loose: !is_known,
                ..Space::new(container.width, container.height, Sizing::ShrinkToFit, true)
            };
            return self.block(item.node, space);
        }
        let space = row_space(item, container);
        if !item.stretch && item.keyword.is_none() {
            return self.block(item.node, space);
        }
        if item.keyword.is_some() || height_matters(item.node) {
            return self.block(item.node, Space { exact_height: Some(item.cross.size), ..space });
        }
        let mut laid = self.block(item.node, space);
        crate::breaks::stretch(&mut laid.fragment, item.cross.size);
        laid
    }

    /// What an item adds to the natural width of a row.
    pub fn flex_contribution(&self, node: &BoxNode, container: &ComputedStyle, intrinsic: Intrinsic) -> f32 {
        let flex = &node.style.flex;
        let margin = &node.style.margin;
        let align = container.flex.align_of(flex).item(axes(container, &node.style)[1], 0.0);
        let fills = container.line_wrap() == FlexWrap::NoWrap
            && matches!(align, Align::Stretch | Align::Normal)
            && ![&margin.top, &margin.bottom].contains(&&Size::Auto);
        let own = self.contribution(node, intrinsic, fills);
        let Some(Size::Fixed(LengthPercentage::Px(_))) = Some(&flex.basis) else { return own };
        let basis = self.outer_width(node, intrinsic, |inset| {
            content_size(&flex.basis, None, inset, &node.style).unwrap_or(0.0)
        });
        // The basis is a limit in whichever direction the item cannot flex.
        let own = if flex.grow == 0.0 { own.min(basis) } else { own };
        let own = if flex.shrink == 0.0 { own.max(basis) } else { own };
        if !node.style.min_width.is_automatic() || node.style.overflow_x.scrolls() || container.is_old_box() {
            return own;
        }
        // <https://drafts.csswg.org/css-flexbox/#min-size-auto>
        let content = self.outer_width(node, Intrinsic::Min, |_| self.intrinsic(node, Intrinsic::Min));
        own.max(content.min(self.contribution(node, Intrinsic::Min, fills)))
    }
}

/// Tells how a container can be cut in pieces, given its lines.
fn grouped(mut lines: Vec<Row>, fragments: &[Fragment], row: bool) -> Groups {
    if row {
        lines.sort_by(|a, b| a.top.total_cmp(&b.top));
        return Groups::Rows(lines);
    }
    let top = |index: &usize| fragments[*index].rect.y;
    for line in &mut lines {
        line.children.sort_by(|a, b| top(a).total_cmp(&top(b)));
    }
    Groups::Lanes(lines.into_iter().map(|line| line.children).collect())
}

fn row_space(item: &Item, container: &Container) -> Space {
    Space {
        exact_width: Some(item.main.size),
        ..Space::new(container.width, container.height, Sizing::ShrinkToFit, true)
    }
}

/// Grows or shrinks items to fill the line:
/// <https://drafts.csswg.org/css-flexbox/#resolve-flexible-lengths>
fn resolve_lengths(items: &mut [Item], available: f32) {
    let growing = items.iter().map(|i| i.main.outer()).sum::<f32>() < available;
    let factor = |item: &Item| {
        let flex = &item.node.style.flex;
        if growing { flex.grow } else { flex.shrink * (item.base - item.inset).max(0.0) }
    };
    let plain_factor = |item: &Item| {
        let flex = &item.node.style.flex;
        if growing { flex.grow } else { flex.shrink }
    };
    // Items that cannot move keep their clamped base size.
    let mut frozen: Vec<bool> = items
        .iter()
        .map(|i| plain_factor(i) == 0.0 || if growing { i.base > i.main.size } else { i.base < i.main.size })
        .collect();
    let free = |items: &[Item], frozen: &[bool]| {
        let taken = items
            .iter()
            .zip(frozen)
            .map(|(item, frozen)| item.main.margins() + if *frozen { item.main.size } else { item.base });
        available - taken.sum::<f32>()
    };
    let initial = free(items, &frozen);
    // Each round freezes at least one item.
    while frozen.contains(&false) {
        let unfrozen = || items.iter().zip(&frozen).filter(|(_, frozen)| !**frozen).map(|(item, _)| item);
        let mut remaining = free(items, &frozen);
        let sum: f32 = unfrozen().map(plain_factor).sum();
        if sum < 1.0 && (initial * sum).abs() < remaining.abs() {
            remaining = initial * sum;
        }
        // Sums of huge ones would be infinite.
        let most = unfrozen().map(factor).fold(0.0, f32::max);
        let factor = |item: &Item| if most > 1e30 { factor(item) / most } else { factor(item) };
        let total: f32 = unfrozen().map(factor).sum();
        // The sign must match the direction: growing never takes space away.
        let remaining = if growing { remaining.max(0.0) } else { remaining.min(0.0) };
        let targets: Vec<f32> = items
            .iter()
            .map(|item| item.base + if total > 0.0 { remaining * factor(item) / total } else { 0.0 })
            .collect();
        let mut violation = 0.0;
        for ((item, target), frozen) in items.iter_mut().zip(&targets).zip(&frozen) {
            if !frozen {
                item.main.size = item.main.clamp(*target);
                violation += item.main.size - target;
            }
        }
        for ((item, target), frozen) in items.iter().zip(&targets).zip(&mut frozen) {
            let own = item.main.size - target;
            *frozen |= violation == 0.0 || (violation > 0.0 && own > 0.0) || (violation < 0.0 && own < 0.0);
        }
        // Rounding or absurd sizes must not keep this going.
        if !violation.is_finite() {
            break;
        }
    }
}

fn place_main(line: &mut Line, inner: f32, gap: f32, style: &ComputedStyle) {
    let count = line.items.len();
    let gaps = gap * count.saturating_sub(1) as f32;
    let mut free = inner - gaps - line.items.iter().map(|i| i.main.outer()).sum::<f32>();
    let autos = line.items.iter().flat_map(|i| i.main.auto).filter(|auto| *auto).count();
    if autos > 0 {
        let share = free.max(0.0) / autos as f32;
        for item in &mut line.items {
            let own = item.main.auto.iter().filter(|auto| **auto).count();
            item.main.fill_margins(share * own as f32);
        }
        free = free.min(0.0);
    }
    // Whether the last item ends exactly where the line does.
    let how = justified(style).content(axes(style, style)[0], free);
    let is_even = autos > 0 && free == 0.0 || how == Distribute::SpaceBetween && free > 0.0 && count > 1;
    let (mut position, between) = distribute(how, free, count);
    let is_reversed = directions(style)[0];
    for (index, item) in line.items.iter_mut().enumerate() {
        let outer = item.main.outer();
        let start = if is_reversed { inner - position - outer } else { position };
        item.main.position = match is_even && index + 1 == count {
            true if is_reversed => item.main.margin[0],
            true => inner - item.main.margin[1] - item.main.size,
            false => start + item.main.margin[0],
        };
        position += outer + gap + between;
    }
}

fn align_cross(item: &mut Item, line: f32, baselines: [Option<f32>; 2], reverse: bool) {
    if let Some(Keyword { parts, size, inset }) = item.keyword {
        // Until now that was about the whole container.
        let room = (line - item.cross.margins()).max(inset);
        if parts[1] {
            item.cross.min = room;
        }
        if parts[2] {
            item.cross.max = room;
        }
        let size = if parts[0] { room } else { size.unwrap_or(item.cross.size) };
        item.cross.size = item.cross.clamp(size);
    }
    if let Some(baseline) = item.baseline
        && let Some(at) = baselines[baseline.group()]
    {
        item.cross.position = at - baseline.offset;
        return;
    }
    if item.stretch {
        item.cross.size = item.cross.clamp(line - item.cross.margins());
    }
    let spare = line - item.cross.outer();
    let offset = if item.cross.fill_margins(spare) {
        0.0
    } else {
        match if spare < 0.0 { item.tight } else { item.align } {
            Align::Normal | Align::Stretch | Align::Start | Align::Baseline => 0.0,
            Align::Center => spare / 2.0,
            Align::End => spare,
        }
    };
    let offset = if reverse { line - item.cross.outer() - offset } else { offset };
    item.cross.position = offset + item.cross.margin[0];
}
