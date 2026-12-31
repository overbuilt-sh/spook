//! Flexible boxes: <https://drafts.csswg.org/css-flexbox/#layout-algorithm>
//!
//! The main axis is the one items follow each other along; the cross axis is
//! the other one. Sizes here are border boxes unless they say otherwise.
//!
//! Known gap: `start` and `end` mean `flex-start` and `flex-end`.

use crate::align::{clamp_baseline, own_ends};
use crate::block::{Contents, Intrinsic, LaidOut, Layout, Measured, Sizing, Space, content_size, inset};
use crate::boxes::{BoxContent, BoxNode, InlineItem};
use crate::breaks::{Groups, Row};
use crate::position::{placeholder, relative_offset};
use crate::replaced::{Proportion, stretched};
use crate::{Fragment, Rect};
use spook_css::align::{Direction, Place};
use spook_css::{Align, ComputedStyle, Distribute, Edges, FlexWrap, LengthPercentage, Size, WritingMode};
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

/// An item shares a baseline with others facing the same edge. In opposite
/// writing modes, a first baseline can thus meet a last baseline.
#[derive(Clone, Copy)]
struct Baseline {
    last: bool,
    /// Whether the item's lines start at the bottom (right in a column).
    reversed: bool,
    /// From the top (left in a column) of the border box.
    offset: f32,
}

impl Baseline {
    fn new(container: &Container, item: &ComputedStyle, last: bool) -> Self {
        // If the item's lines don't run along the main axis, assume a
        // compatible writing mode for the baseline we synthesize.
        // <https://drafts.csswg.org/css-align/#synthesize-baseline>
        let around = container.style.writing;
        let parallel = item.writing.is_vertical() == around.is_vertical();
        let writing = match (container.row, parallel) {
            (true, true) | (false, false) => item.writing,
            (true, false) => around,
            (false, true) if item.writing.is_vertical() => WritingMode::HorizontalTb,
            (false, true) if item.rtl => WritingMode::VerticalRl,
            (false, true) => WritingMode::VerticalLr,
        };
        let reversed = writing.side(0) == around.side(if container.row { 2 } else { 1 });
        Self { last, reversed, offset: 0.0 }
    }

    fn group(self) -> usize {
        usize::from(self.last != self.reversed)
    }

    fn select(self, measured: Measured) -> Option<f32> {
        if self.last { measured.last_baseline } else { measured.baseline }
    }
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
}

impl Line<'_> {
    /// <https://drafts.csswg.org/css-flexbox/#cross-sizing>
    fn measure(&mut self, layout: &Layout, container: &Container) {
        for item in &mut self.items {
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
    row: bool,
    wraps: bool,
}

/// <https://drafts.csswg.org/css-align/#synthesize-baseline>
fn synthesized(style: &ComputedStyle, row: bool, size: f32) -> f32 {
    if style.writing.stacks_letters() && style.font().vertical.is_some() {
        size / 2.0
    } else if row && !style.writing.is_flipped() {
        size
    } else {
        0.0
    }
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
    let [main, cross] = [flex.reverse, flex.wrap == FlexWrap::WrapReverse];
    if flex.column { [main, cross != style.rtl] } else { [main != style.rtl, cross] }
}

/// How alignment works along the lines of a container, and across them for an
/// item.
fn axes(style: &ComputedStyle, item: &ComputedStyle) -> [Direction; 2] {
    let flex = &style.flex;
    let (row, column) = (!flex.column, flex.column);
    let wrap_reverse = flex.wrap == FlexWrap::WrapReverse;
    let item_rtl = own_ends(item, style.writing)[usize::from(row)];
    [
        Direction { reversed: flex.reverse, rtl: row && style.rtl, item_rtl: false },
        Direction { reversed: wrap_reverse, rtl: column && style.rtl, item_rtl },
    ]
}

/// Where an absolutely positioned child goes if nothing else says so: as if it
/// were the only item.
/// <https://drafts.csswg.org/css-flexbox/#abspos-items>
fn static_alignment(node: &BoxNode, container: &ComputedStyle) -> [f32; 2] {
    let flex = &container.flex;
    let [along, across] = axes(container, &node.style);
    let main = match flex.justify_content.content(along, 0.0) {
        Distribute::Center | Distribute::SpaceAround | Distribute::SpaceEvenly => 0.5,
        Distribute::End => 1.0,
        _ => 0.0,
    };
    let cross = match flex.align_of(&node.style.flex).item(across, 0.0) {
        Align::Center => 0.5,
        Align::End => 1.0,
        _ => 0.0,
    };
    let [reverse, wrap_reverse] = directions(container);
    let main = if reverse { 1.0 - main } else { main };
    let cross = if wrap_reverse { 1.0 - cross } else { cross };
    if flex.column { [cross, main] } else { [main, cross] }
}

/// Whether being given a height changes anything inside a box.
pub fn height_matters(node: &BoxNode) -> bool {
    let is_relative = |node: &BoxNode| {
        let style = &node.style;
        [&style.height, &style.min_height, &style.max_height]
            .iter()
            .any(|size| size.has_percentage() || **size == Size::Stretch)
            || match &node.content {
                BoxContent::Captioned(captioned) => captioned.table.style.height.has_percentage(),
                // Anonymous boxes let percentages through.
                _ => node.is_anonymous() && height_matters(node),
            }
    };
    match &node.content {
        _ if node.is_centered || !node.style.flex.align_content.is_normal() => true,
        BoxContent::Inlines(items) => items.iter().any(
            |item| matches!(item, InlineItem::Atomic(node) | InlineItem::Float(node) if is_relative(node)),
        ),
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
        let container = Container { style, width, height, row, wraps: flex.wrap != FlexWrap::NoWrap };
        let row_gap = flex.row_gap.resolve(height.unwrap_or(0.0));
        let column_gap = flex.column_gap.resolve(width);
        let (main_gap, cross_gap) = if row { (column_gap, row_gap) } else { (row_gap, column_gap) };
        let inner_main = if row { Some(width) } else { height };
        let clamp_height = |height: f32| height.min(limits.1).max(limits.0);

        // A column still wraps at its greatest height if it has no exact one.
        let wrap_at = inner_main.unwrap_or(limits.1);
        let mut lines = vec![Line::default()];
        let mut used = 0.0;
        for (index, node) in nodes.iter().enumerate() {
            if node.style.position.leaves_flow() {
                continue;
            }
            let item = self.flex_item(index, node, &container);
            let outer = item.main.outer();
            let line = lines.last_mut().expect("there is always a line");
            if container.wraps && !line.items.is_empty() && used + main_gap + outer > wrap_at + 0.01 {
                lines.push(Line { items: vec![item], ..Line::default() });
                used = outer;
            } else {
                used += outer + if line.items.is_empty() { 0.0 } else { main_gap };
                line.items.push(item);
            }
        }

        let gaps = |line: &Line| main_gap * line.items.len().saturating_sub(1) as f32;
        let inner_main = inner_main.unwrap_or_else(|| {
            let length = |line: &Line| line.items.iter().map(|i| i.main.outer()).sum::<f32>() + gaps(line);
            clamp_height(lines.iter().map(length).fold(0.0, f32::max))
        });
        for line in &mut lines {
            let available = inner_main - gaps(line);
            resolve_lengths(&mut line.items, available);
            line.measure(self, &container);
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
            free = 0.0;
        }
        let (mut line_start, between) = distribute(how, free, lines.len());

        let mut contents = Contents::default();
        let mut fragments = Vec::with_capacity(nodes.len());
        let mut groups = Vec::new();
        let wrap_reverse = flex.wrap == FlexWrap::WrapReverse;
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
            fragments.push((index, placeholder(node, area, static_alignment(node, style))));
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

    /// Works out an item's base size and limits.
    fn flex_item<'a>(&self, index: usize, node: &'a BoxNode, container: &Container) -> Item<'a> {
        let style = &node.style;
        let Container { width, height, row, .. } = *container;
        let edges = inset(style, width);
        let (horizontal, vertical) = (edges.left + edges.right, edges.top + edges.bottom);
        let margins = [&style.margin.left, &style.margin.right].map(|m| m.resolve(width).unwrap_or(0.0));
        let available = (width - margins[0] - margins[1] - horizontal).max(0.0);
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
            Size::Stretch => Some((width - margins[0] - margins[1]).max(horizontal)),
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
                if row && crate::block::is_by_content(size) {
                    Some(intrinsic_width(size))
                } else {
                    border_size(size, row)
                }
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
                Some(width) => width,
                None if stretch && !container.wraps => available + horizontal,
                None => intrinsic_width(&style.width),
            };
            cross.size = cross.clamp(preferred);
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
        let content = |intrinsic| {
            if row {
                self.within(inner, false, || self.intrinsic(node, intrinsic)) + inset
            } else {
                let space = Space {
                    exact_width: Some(cross.size),
                    ignore_height: true,
                    ..Space::new(width, height, Sizing::ShrinkToFit, true)
                };
                self.measure(node, space).height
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
            if row && crate::block::is_by_content(basis) {
                self.within(inner, false, || measure_width(basis))
            } else {
                content(Intrinsic::Max)
            }
        });
        let overflow = if row { style.overflow_x } else { style.overflow_y };
        if *min_size == Size::Auto && !overflow.scrolls() {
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
            let least = least.min(own_size.unwrap_or(f32::INFINITY)).min(main.max);
            main.min = main.min.max(least);
        }
        main.size = main.clamp(base);
        let tight = alignment.item(across_lines, -1.0);
        let last = alignment.place == Place::LastBaseline;
        let baseline = (alignment.is_baseline() && cross.auto == [false; 2])
            .then(|| Baseline::new(container, style, last));
        Item { index, node, main, cross, base, inset, align, tight, stretch, keyword, baseline }
    }

    /// Finds the cross size an item would like, given its main size.
    fn measure_cross(&self, item: &mut Item, container: &Container) {
        let style = &item.node.style;
        let at = if container.row {
            let measured = self.measure(item.node, row_space(item, container));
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
            // A column can use the lines of an orthogonal item. Measure them
            // in their own writing mode, then count from the left border.
            item.node.across().filter(|_| !style.containment(false).layout).and_then(|inner| {
                let length = (item.main.size - edges.top - edges.bottom).max(0.0);
                let extent = (item.cross.size - edges.left - edges.right).max(0.0);
                let measured = self.measure(inner, crate::turn::inner_space(length, Some(extent)));
                let at = baseline.select(measured)?;
                Some(if baseline.reversed { item.cross.size - edges.right - at } else { edges.left + at })
            })
        };
        if let Some(baseline) = &mut item.baseline {
            let overflow = if container.row { style.overflow_y } else { style.overflow_x };
            let size = item.cross.size;
            let at = at.unwrap_or_else(|| synthesized(container.style, container.row, size));
            baseline.offset = clamp_baseline(at, size, overflow.scrolls());
        }
    }

    pub fn measure(&self, node: &BoxNode, space: Space) -> Measured {
        if let Some((_, measured)) = node.cache.measured.borrow().iter().find(|(s, _)| *s == space) {
            return *measured;
        }
        let laid = self.block(node, space);
        let measured = Measured {
            height: laid.fragment.rect.height,
            natural: laid.natural,
            baseline: laid.first_baseline,
            last_baseline: laid.last_baseline,
        };
        node.cache.measured.borrow_mut().push((space, measured));
        measured
    }

    fn flex_final(&self, item: &Item, container: &Container) -> LaidOut {
        if !container.row {
            let space = Space {
                exact_width: Some(item.cross.size),
                exact_height: Some(item.main.size),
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
        laid.fragment.rect.height = item.cross.size;
        laid
    }

    /// What an item adds to the natural width of a row.
    pub fn flex_contribution(&self, node: &BoxNode, container: &ComputedStyle, intrinsic: Intrinsic) -> f32 {
        let flex = &node.style.flex;
        let margin = &node.style.margin;
        let align = container.flex.align_of(flex).item(axes(container, &node.style)[1], 0.0);
        let fills = container.flex.wrap == FlexWrap::NoWrap
            && matches!(align, Align::Stretch | Align::Normal)
            && ![&margin.top, &margin.bottom].contains(&&Size::Auto);
        let own = self.contribution(node, intrinsic, fills);
        let Some(Size::Fixed(LengthPercentage::Px(_))) = Some(&flex.basis) else { return own };
        let basis = self.outer_width(node, intrinsic, |inset| {
            content_size(&flex.basis, None, inset, &node.style).unwrap_or(0.0)
        });
        // The basis is a limit in whichever direction the item cannot flex.
        let own = if flex.grow == 0.0 { own.min(basis) } else { own };
        if flex.shrink == 0.0 { own.max(basis) } else { own }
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
    let (mut position, between) =
        distribute(style.flex.justify_content.content(axes(style, style)[0], free), free, count);
    for item in &mut line.items {
        let outer = item.main.outer();
        let start = if directions(style)[0] { inner - position - outer } else { position };
        item.main.position = start + item.main.margin[0];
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
