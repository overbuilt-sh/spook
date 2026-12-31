//! Grid lanes: <https://drafts.csswg.org/css-grid-3/>.

use super::areas::{GridLines, placeholders};
use super::baselines::{Reaches, reach_down, shims};
use super::{Grid, Item, Lanes};
use crate::Rect;
use crate::block::{Contents, Intrinsic, Layout, Sizing, Space};
use crate::boxes::BoxNode;
use crate::breaks::Groups;
use crate::flex::distribute;
use crate::position::relative_offset;
use spook_css::align::{Alignment, Direction, Place};
use spook_css::grid::{Breadth, FitTolerance};
use spook_css::{Align, ComputedStyle};
use std::collections::VecDeque;
use std::ops::Range;
use std::rc::Rc;

/// Reversing the search changes flow-relative alignment, but not grid line numbers.
pub(super) fn flow(mut how: Alignment, reverse: bool) -> Alignment {
    if reverse {
        how.place = match how.place {
            Place::FlexStart => Place::End,
            Place::FlexEnd => Place::Start,
            other => other,
        };
    }
    how
}

/// Find the lowest available run of consecutive tracks. Within the fit
/// tolerance, prefer the first candidate at or after the placement cursor.
fn choose(ends: &[f32], span: usize, cursor: usize, tolerance: f32) -> usize {
    if ends.len() == span {
        return 0;
    }
    // Sliding maxima keep wide spans linear in the number of columns.
    let mut levels = Vec::new();
    let heights = if span == 1 {
        ends
    } else {
        let mut maxima = VecDeque::new();
        for (i, &end) in ends.iter().enumerate() {
            if maxima.front().is_some_and(|&j| j + span <= i) {
                maxima.pop_front();
            }
            while maxima.back().is_some_and(|&j| ends[j] <= end) {
                maxima.pop_back();
            }
            maxima.push_back(i);
            if i + 1 >= span {
                levels.push(ends[maxima[0]]);
            }
        }
        &levels
    };
    let best = heights.iter().copied().fold(f32::INFINITY, f32::min);
    let eligible = |i: &usize| heights[*i].is_finite() && heights[*i] <= best + tolerance;
    let count = heights.len();
    (cursor..count).chain(0..cursor.min(count)).find(eligible).unwrap_or(0)
}

fn hole_alignment(style: &ComputedStyle, item: &Item, across: bool) -> f32 {
    if !style.grid.lane_dense {
        return 0.0;
    }
    let own = &item.node.style.flex;
    let how = if across { style.flex.justify_of(own) } else { style.flex.align_of(own) };
    let ends = super::own_ends(&item.node.style, style.writing);
    let direction = Direction {
        rtl: across && style.rtl,
        item_rtl: ends[usize::from(!across)],
        reversed: style.grid.lane_direction.reverse_fill,
    };
    match how.item(direction, 0.0) {
        Align::Center => 0.5,
        Align::End => 1.0,
        _ => 0.0,
    }
}

struct Packing {
    reverse: bool,
    ends: Vec<f32>,
    // Sorted free intervals below each frontier, in search order. Like
    // `ends`, the start already accounts for the preceding gutter.
    holes: Vec<Vec<Range<f32>>>,
    hole_count: usize,
    hole_limit: usize,
    cursor: usize,
    tolerance: f32,
    bottom: f32,
}

impl Packing {
    fn skip_collapsed(&mut self, grid: &Grid, axis: usize) {
        let explicit = if axis == 0 { &grid.rows } else { &grid.columns };
        if explicit.collapsing.is_empty() {
            return;
        }
        let n = self.ends.len();
        for (i, hidden) in grid.collapsed(axis).into_iter().enumerate() {
            if hidden {
                self.ends[if self.reverse { n - 1 - i } else { i }] = f32::INFINITY;
            }
        }
    }

    fn new(style: &ComputedStyle, count: usize, basis: f32, items: usize) -> Self {
        let tolerance = match &style.grid.fit_tolerance {
            FitTolerance::Normal => style.font_size,
            FitTolerance::Infinite => f32::INFINITY,
            FitTolerance::Length(v) => v.resolve(basis).max(0.0),
        };
        let reverse = style.grid.lane_direction.reverse_tracks;
        Self {
            ends: vec![0.0; count],
            holes: if style.grid.lane_dense { vec![Vec::new(); count] } else { Vec::new() },
            hole_count: 0,
            // Alternating wide spans can leave a quadratic number of
            // intervals. Beyond this budget leave new voids unavailable.
            hole_limit: count.saturating_add(items.saturating_mul(8)),
            cursor: 0,
            tolerance,
            bottom: 0.0,
            reverse,
        }
    }

    fn next(&self, item: &Item, axis: usize) -> (Range<usize>, f32, bool) {
        let range = &item.place[axis];
        let span = range.len();
        let lines = super::lines(&item.node.style.grid)[axis];
        let auto = lines.iter().all(|line| matches!(line, super::GridLine::Auto | super::GridLine::Span(..)));
        let start = if auto {
            choose(&self.ends, span, self.cursor, self.tolerance)
        } else if self.reverse {
            self.ends.len() - range.end
        } else {
            range.start
        };
        let taken = start..start + span;
        let at = self.ends[taken.clone()].iter().copied().fold(0.0, f32::max);
        (taken, at, auto)
    }

    fn physical(&self, taken: &Range<usize>) -> Range<usize> {
        let n = self.ends.len();
        if self.reverse { n - taken.end..n - taken.start } else { taken.clone() }
    }

    // Intersect the free intervals of all tracks in the span. On a
    // conflict jump to the next possible start and recheck earlier tracks.
    fn fit(&self, tracks: Range<usize>, need: f32, limit: f32) -> Option<f32> {
        let mut at = 0.0;
        'search: while at < limit {
            for i in tracks.clone() {
                if at >= self.ends[i] {
                    continue;
                }
                let holes = &self.holes[i];
                let first = holes.partition_point(|h| h.end <= at);
                let next = holes[first..]
                    .iter()
                    .find(|h| at.max(h.start) + need <= h.end)
                    .map_or(self.ends[i], |h| at.max(h.start));
                if next > at {
                    at = next;
                    continue 'search;
                }
            }
            // A lower open frontier alone isn't a hole: respect the
            // original cursor and fit tolerance for ordinary placement.
            return tracks.clone().any(|i| at < self.ends[i]).then_some(at);
        }
        None
    }

    fn advance(
        &mut self,
        initial: (Range<usize>, f32, bool),
        size: f32,
        gap: f32,
        lanes: Option<&Lanes>,
        alignment: f32,
    ) -> (Range<usize>, f32) {
        let (mut taken, mut at, auto) = initial;
        let need = (size + gap).max(0.0);
        let mut filled = false;
        if self.hole_count != 0 && at > 0.0 {
            let span = taken.len();
            let starts = if auto { 0..self.ends.len() - span + 1 } else { taken.start..taken.start + 1 };
            let extent = lanes.map(|l| l.length(&self.physical(&taken)));
            for start in starts {
                let candidate = start..start + span;
                // Moving an already measured box must preserve its containing size.
                if let (Some(lanes), Some(extent)) = (lanes, extent)
                    && (lanes.length(&self.physical(&candidate)) - extent).abs() > 0.001
                {
                    continue;
                }
                if let Some(pos) = self.fit(candidate.clone(), need, at) {
                    taken = candidate;
                    at = pos;
                    filled = true;
                    if at == 0.0 {
                        break;
                    }
                }
            }
        }
        if !filled {
            self.cursor = taken.end;
        } else if alignment > 0.0 {
            // The first occupied edge across the span bounds the opening.
            let limit = taken
                .clone()
                .filter(|&i| at < self.ends[i])
                .map(|i| {
                    let holes = &self.holes[i];
                    holes[holes.partition_point(|h| h.end <= at)].end
                })
                .fold(f32::INFINITY, f32::min);
            if limit.is_finite() {
                let aligned = at + (limit - at - need).max(0.0) * alignment;
                if aligned + need <= limit {
                    at = aligned;
                }
            }
        }
        self.bottom = self.bottom.max(at + size);
        let end = at + need;
        if self.holes.is_empty() {
            self.ends[taken.clone()].fill(at.max(at + size + gap));
        } else {
            for i in taken.clone() {
                let holes = &mut self.holes[i];
                if at >= self.ends[i] {
                    if at > self.ends[i] && self.hole_count < self.hole_limit {
                        holes.push(self.ends[i]..at);
                        self.hole_count += 1;
                    }
                    self.ends[i] = end;
                } else if end > at {
                    let j = holes.partition_point(|h| h.end <= at);
                    let old = holes.remove(j);
                    self.hole_count -= 1;
                    if end < old.end {
                        holes.insert(j, end..old.end);
                        self.hole_count += 1;
                    }
                    if old.start < at && self.hole_count < self.hole_limit {
                        holes.insert(j, old.start..at);
                        self.hole_count += 1;
                    }
                }
            }
        }
        (taken, at)
    }
}

impl Layout<'_> {
    /// Measure a single repetition. Spanning items contribute only the
    /// portion not already covered by fixed tracks and intervening gutters.
    pub(super) fn repeat_size(
        &self,
        nodes: &[Rc<BoxNode>],
        style: &ComputedStyle,
        axis: usize,
        room: f32,
        gap: f32,
    ) -> f32 {
        let template = if axis == 0 { &style.grid.rows } else { &style.grid.columns };
        let explicit = super::Explicit::new(template, 1, &style.grid.areas, axis == 0, super::MAX_TRACKS);
        let repeated = &template.repeated.as_ref().unwrap().section.tracks;
        // Prefix sums let a span cross the repetition boundary without
        // materializing more tracks or scanning each window separately.
        let mut prefix = vec![(0.0, 0usize)];
        let mut kind = Intrinsic::Min;
        for track in repeated {
            let (mut fixed, mut flexible) = *prefix.last().unwrap();
            match (&track.max, &track.min) {
                (Breadth::Fixed(v), _) | (_, Breadth::Fixed(v)) => fixed += v.resolve(room),
                _ => {
                    flexible += 1;
                    if !matches!(track.max, Breadth::MinContent) {
                        kind = Intrinsic::Max;
                    }
                }
            }
            prefix.push((fixed, flexible));
        }
        let (fixed, flexible) = prefix[repeated.len()];
        let mut largest = 1.0f32;
        for node in nodes.iter().filter(|n| !n.style.position.leaves_flow()) {
            let (start, span) = explicit.resolve(super::lines(&node.style.grid)[axis]);
            let size = if axis == 1 {
                self.outer_intrinsic(node, kind)
            } else {
                let space =
                    Space::new(self.outer_intrinsic(node, Intrinsic::Max), None, Sizing::ShrinkToFit, true);
                let margin = &node.style.margin;
                self.measure(node, space).height
                    + margin.top.resolve(space.width).unwrap_or(0.0)
                    + margin.bottom.resolve(space.width).unwrap_or(0.0)
            };
            let span = span as usize;
            let cycles = span / repeated.len();
            let part = span % repeated.len();
            let remaining = size - gap * (span - 1) as f32 - cycles as f32 * fixed;
            let n = repeated.len();
            let first =
                start.map_or(0, |line| (line - template.before.len() as i32).rem_euclid(n as i32) as usize);
            let positions = if start.is_some() || part == 0 || flexible == n { 1 } else { n };
            for i in first..first + positions {
                let end = i + part;
                let wrap = end / n;
                let (width, count) = prefix[end % n];
                let count = (cycles + wrap) * flexible + count - prefix[i].1;
                if count > 0 {
                    let taken = wrap as f32 * fixed + width - prefix[i].0;
                    largest = largest.max((remaining - taken) / count as f32);
                }
            }
        }
        fixed + largest * flexible as f32 + gap * repeated.len() as f32
    }

    fn intrinsic_rows(&self, grid: &Grid, style: &ComputedStyle) -> Option<Lanes> {
        if !grid.items.iter().any(|item| item.node.style.grid.rows.subgrid.is_some()) {
            return None;
        }
        let axis = grid.axis(0, &style.grid.auto_rows, &[]);
        let gap = style.flex.row_gap.resolve(0.0);
        let mut spans = Vec::new();
        let mut heights = Vec::new();
        for item in &grid.items {
            let width = self.outer_intrinsic(item.node, Intrinsic::Max);
            let space = self.item_space(item, width);
            if item.node.style.grid.rows.subgrid.is_some() {
                self.subgrid_rows((item, None), &space, gap, &mut spans, &mut heights, true);
            }
            spans.push(item.place[0].clone());
            heights.push(self.measure(item.node, space).height);
        }
        // Lanes have an entry for each track.
        let sizes = super::size_tracks(&axis, super::Room::Open, gap, false, &spans, &|i, _| heights[i]);
        Some(Lanes::new(&axis, &sizes, gap, (Alignment::START, false), None))
    }

    pub(super) fn packed_width(&self, grid: &Grid, style: &ComputedStyle, gap: f32, kind: Intrinsic) -> f32 {
        let mut packing = Packing::new(style, grid.placement.count[0], 0.0, grid.items.len());
        packing.skip_collapsed(grid, 0);
        let rows = grid.fixed_rows(style).or_else(|| self.intrinsic_rows(grid, style));
        for item in &grid.items {
            let initial = packing.next(item, 0);
            let inherited = rows.as_ref().and_then(|rows| {
                let mut placed = item.clone();
                placed.place[0] = packing.physical(&initial.0);
                let axes = [Some((rows, &grid.rows, grid.placement.before[0])), None];
                super::subgrid::inherit(&placed, 0.0, axes, Some(&Reaches::new()))
            });
            let node = inherited.as_ref().unwrap_or(item.node);
            let alignment = hole_alignment(style, item, true);
            packing.advance(initial, self.outer_intrinsic(node, kind), gap, rows.as_ref(), alignment);
        }
        packing.bottom
    }

    pub(super) fn pack(
        &self,
        grid: Grid<'_>,
        (shared, reaches): (&Rc<Lanes>, Reaches),
        nodes: &[Rc<BoxNode>],
        style: &ComputedStyle,
        (width, height): (f32, Option<f32>),
        limits: (f32, f32),
    ) -> Contents {
        let lanes: &Lanes = shared;
        let basis = height.unwrap_or(0.0);
        let across = grid.row_lanes;
        let reverse = style.grid.lane_direction.reverse_fill;
        let gap =
            if across { style.flex.column_gap.resolve(width) } else { style.flex.row_gap.resolve(basis) };
        let extent = if across { width } else { basis };
        let mut packing = Packing::new(style, lanes.tracks.len(), extent, grid.items.len());
        packing.skip_collapsed(&grid, usize::from(!across));
        let mut fragments = Vec::with_capacity(nodes.len());
        let decorations = crate::gaps::Decorations::new(style);
        let collapsed = decorations.as_ref().map(|_| grid.collapsed(usize::from(!across)));
        let mut placed = Vec::new();
        use spook_css::ReadingFlow;
        let flow = style.flex.reading_flow;
        let mut reading = Vec::new();
        let mut first = None;
        let mut last = None;
        let mut spans = Vec::new();
        // Which lane an item is in decides what it shares a baseline with, so
        // that waits until all of them have one.
        let axis = usize::from(!across);
        let shares = grid.items.iter().any(|item| item.baselines[axis].is_some());
        // Those of subgrids are only known before if all lanes are.
        let is_settled = !style.grid.inherited_tracks[axis] && !grid.items.iter().any(|item| item.is_loose);
        let mut most = if is_settled { reaches } else { Reaches::new() };
        let mut aligned = Vec::new();
        for mut item in grid.items {
            let initial = packing.next(&item, usize::from(!across));
            let range = packing.physical(&initial.0);
            let [start, end] = lanes.span(&range);
            item.place[usize::from(!across)] = range;
            let area = if across {
                Rect { x: 0.0, y: start, width, height: end - start }
            } else {
                item.align = Align::Start;
                let x = if style.rtl { width - end } else { start };
                Rect { x, y: initial.1, width: end - start, height: basis }
            };
            let before = grid.placement.before;
            let axes = if across {
                [Some((lanes, &grid.rows, before[0])), None]
            } else {
                [None, Some((lanes, &grid.columns, before[1]))]
            };
            let inherited = super::subgrid::inherit(&item, area.width, axes, Some(&most));
            let own = item;
            let bound = inherited.as_ref().map(|node| Item { node, ..own.clone() });
            let item = bound.as_ref().unwrap_or(&own);
            let space = self.item_space(item, area.width);
            let mut area = area;
            if !across && height.is_none() && item.node.across().is_some() {
                area.height = self.measure(item.node, space).height;
            }
            let laid = self.grid_item(item, space, area);
            let mut fragment = laid.fragment;
            super::keep_basis(&mut fragment, &item.node.style, area.width);
            let rect = &mut fragment.rect;
            let size = if across {
                rect.width + laid.margin.left + laid.margin.right
            } else {
                rect.height + laid.margin.top + laid.margin.bottom
            };
            let alignment = hole_alignment(style, item, across);
            let (taken, at) = packing.advance(initial, size, gap, Some(lanes), alignment);
            let tracks = packing.physical(&taken);
            let shift = lanes.span(&tracks)[0] - start;
            if across {
                rect.y += shift;
                rect.x = if style.rtl != reverse {
                    width - at - rect.width - laid.margin.right
                } else {
                    at + laid.margin.left
                };
            } else {
                rect.x += if style.rtl { -shift } else { shift };
                rect.y = if reverse { -at - rect.height - laid.margin.bottom } else { at + laid.margin.top };
            }
            if self.cutting.get() && !across {
                spans.push((item.index, tracks.clone()));
            }
            if decorations.is_some() {
                placed.push(super::rules::Placed { tracks: tracks.clone(), at, size });
            }
            if matches!(
                flow,
                ReadingFlow::GridLanesTrack | ReadingFlow::GridLanesFlow | ReadingFlow::GridLanesOrder
            ) && let Some(node) = item.node.node
            {
                // Cross-track regions follow the border box. A negative start
                // margin can pull a spanner into an earlier region without
                // moving the packing frontier back with it.
                let (at, size) = if flow != ReadingFlow::GridLanesFlow {
                    (at, size)
                } else if across {
                    let margin = if style.rtl != reverse { laid.margin.right } else { laid.margin.left };
                    (at + margin, rect.width)
                } else {
                    (at + if reverse { laid.margin.bottom } else { laid.margin.top }, rect.height)
                };
                reading.push((
                    tracks.start,
                    if reverse { -at - size } else { at },
                    size.max(0.0),
                    node,
                    tracks.end,
                ));
            }
            first.get_or_insert(rect.y + laid.first_baseline.unwrap_or(rect.height));
            last = Some(rect.y + laid.last_baseline.unwrap_or(rect.height));
            let size = [rect.width, rect.height];
            let block = if across { Some(area.height) } else { height };
            fragment.relate(relative_offset(&item.node.style, area.width, block, style.rtl));
            fragments.push((item.index, fragment));
            if shares {
                let mut own = own.clone();
                own.place[axis] = tracks;
                let baselines = [laid.first_baseline, laid.last_baseline];
                aligned.push((own, inherited, area.width, size, baselines));
            }
        }
        if shares {
            let bound = aligned.iter().map(|(own, inherited, ..)| Item {
                node: inherited.as_ref().unwrap_or(own.node),
                ..own.clone()
            });
            let items: Vec<Item> = bound.collect();
            let shims = shims(&items, axis, &mut most, |index, baseline| {
                let (_, _, width, size, at) = &aligned[index];
                if across {
                    let at = at[usize::from(baseline.last)];
                    reach_down((baseline, at), &items[index], style, *width, size[1])
                } else {
                    self.reach_across(baseline, &items[index], style, *width, *size)
                }
            });
            let shifts: Vec<f32> =
                items.iter().zip(shims).map(|(item, shim)| item.shift(axis, shim)).collect();
            for ((_, fragment), shift) in fragments.iter_mut().zip(&shifts) {
                if across {
                    fragment.rect.y += shift;
                } else {
                    fragment.rect.x += shift;
                }
            }
            if across {
                first = first.zip(shifts.first()).map(|(at, shift)| at + shift);
                last = last.zip(shifts.last()).map(|(at, shift)| at + shift);
            }
        }
        let bottom = packing.bottom;
        let height = height.unwrap_or_else(|| bottom.min(limits.1).max(limits.0));
        let free = if across { width } else { height } - bottom;
        let align = if across { style.flex.justify_content } else { style.flex.align_content };
        let direction = Direction { rtl: across && style.rtl, reversed: reverse, ..Direction::default() };
        let how = align.content(direction, free);
        let offset = distribute(how, free, 1).0;
        let dy = if across {
            0.0
        } else if reverse {
            height - offset
        } else {
            offset
        };
        for (_, fragment) in &mut fragments {
            fragment.rect.y += dy;
            if across {
                fragment.rect.x += if style.rtl != reverse { -offset } else { offset };
            }
        }
        let area = Rect { x: 0.0, y: 0.0, width, height };
        // Boxes deeper inside only get their place once all others have one.
        let is_open = fragments.iter().any(|(_, fragment)| fragment.children.summary().is_open);
        let is_asked = is_open || nodes.iter().any(|node| node.style.position.leaves_flow());
        let grid_lines = (is_asked && style.contains_absolute()).then(|| GridLines {
            explicit: [grid.rows, grid.columns],
            lanes: [across, !across].map(|has_lines| has_lines.then(|| shared.clone())),
            before: grid.placement.before,
            width,
            rtl: style.rtl,
        });
        fragments.extend(placeholders(nodes, style, area, grid_lines.as_ref()));
        fragments.sort_by_key(|(index, _)| *index);
        for (index, _) in &mut spans {
            let item = *index;
            *index = fragments.partition_point(|(other, _)| *other < item);
        }
        let mut contents = Contents {
            groups: if spans.is_empty() { Groups::Unknown } else { Groups::Spans(spans) },
            height,
            fragments: fragments.into_iter().map(|(_, fragment)| fragment).collect(),
            first_baseline: first.map(|v| v + dy),
            last_baseline: last.map(|v| v + dy),
            tracks: Some(if across { [bottom, lanes.size] } else { [lanes.size, bottom] }),
            grid_lines: grid_lines.filter(|_| is_open).map(|lines| (Rc::new(lines), [0.0; 2])),
            ..Contents::default()
        };
        if !reading.is_empty() {
            if flow == ReadingFlow::GridLanesTrack {
                reading.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
            } else if flow == ReadingFlow::GridLanesFlow {
                // The first remaining item in each occupied lane seeds the
                // region. A spanner can seed several lanes but is read once.
                reading.sort_by(|a, b| a.1.total_cmp(&b.1));
                let mut tracks = vec![VecDeque::new(); lanes.tracks.len()];
                let mut extra = reading.len().saturating_mul(8);
                for (i, &(start, _, _, _, end)) in reading.iter().enumerate() {
                    // Bound auxiliary storage even for many full-width items.
                    let more = (end - start - 1).min(extra);
                    extra -= more;
                    for track in &mut tracks[start..=start + more] {
                        track.push_back(i);
                    }
                }
                tracks.retain(|track| !track.is_empty());
                let mut rows = vec![usize::MAX; reading.len()];
                let mut row = 0;
                while !tracks.is_empty() {
                    let end = tracks
                        .iter()
                        .map(|track| {
                            let item = reading[track[0]];
                            item.1 + item.2
                        })
                        .fold(f32::NEG_INFINITY, f32::max);
                    for track in &mut tracks {
                        while let Some(&i) = track.front() {
                            let (_, at, length, _, _) = reading[i];
                            if at + length * (2.0 / 3.0) > end && rows[i] == usize::MAX {
                                break;
                            }
                            rows[i] = rows[i].min(row);
                            track.pop_front();
                        }
                    }
                    tracks.retain(|track| !track.is_empty());
                    row += 1;
                }
                let mut indices: Vec<_> = (0..reading.len()).collect();
                indices.sort_by_key(|&i| (rows[i], reading[i].0));
                reading = indices.into_iter().map(|i| reading[i]).collect();
            }
            contents.reading = Some(Rc::new(reading.into_iter().map(|item| item.3).collect()));
        }
        if let (Some(mut decorations), Some(collapsed)) = (decorations, collapsed) {
            let stack = super::rules::Stack {
                across,
                rtl: style.rtl,
                reverse: reverse ^ (across && style.rtl),
                reverse_tracks: style.grid.lane_direction.reverse_tracks,
                gap,
                offset,
                size: if across { width } else { height },
                width,
                extent: bottom,
            };
            super::rules::packed(&mut decorations, lanes, &placed, stack, &collapsed);
            decorations.paint(&mut contents);
        }
        contents
    }
}
