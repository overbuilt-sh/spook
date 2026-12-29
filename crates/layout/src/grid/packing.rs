//! Grid lanes: <https://drafts.csswg.org/css-grid-3/>.

use super::{Grid, Item, Lanes};
use crate::Rect;
use crate::block::{Contents, Intrinsic, Layout};
use crate::boxes::BoxNode;
use crate::flex::distribute;
use crate::position::{placeholder, relative_offset};
use spook_css::align::{Alignment, Direction, Place};
use spook_css::grid::FitTolerance;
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
    let eligible = |i: &usize| heights[*i] <= best + tolerance;
    let count = heights.len();
    (cursor..count).chain(0..cursor.min(count)).find(eligible).unwrap_or(0)
}

struct Packing {
    reverse: bool,
    ends: Vec<f32>,
    cursor: usize,
    tolerance: f32,
    bottom: f32,
}

impl Packing {
    fn new(style: &ComputedStyle, count: usize, basis: f32) -> Self {
        let tolerance = match &style.grid.fit_tolerance {
            FitTolerance::Normal => style.font_size,
            FitTolerance::Infinite => f32::INFINITY,
            FitTolerance::Length(v) => v.resolve(basis).max(0.0),
        };
        let reverse = style.grid.lane_direction.reverse_tracks;
        Self { ends: vec![0.0; count], cursor: 0, tolerance, bottom: 0.0, reverse }
    }

    fn next(&mut self, item: &Item, axis: usize) -> (Range<usize>, f32) {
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
        self.cursor = taken.end;
        let at = self.ends[taken.clone()].iter().copied().fold(0.0, f32::max);
        (taken, at)
    }

    fn advance(&mut self, taken: Range<usize>, at: f32, size: f32, gap: f32) {
        self.bottom = self.bottom.max(at + size);
        self.ends[taken].fill(at.max(at + size + gap));
    }
}

impl Layout<'_> {
    pub(super) fn packed_width(&self, grid: &Grid, style: &ComputedStyle, gap: f32, kind: Intrinsic) -> f32 {
        let mut packing = Packing::new(style, grid.placement.count[0], 0.0);
        let rows = grid.fixed_rows(style);
        for item in &grid.items {
            let (taken, at) = packing.next(item, 0);
            let inherited = rows.as_ref().and_then(|rows| {
                let mut placed = item.clone();
                let n = rows.tracks.len();
                placed.place[0] =
                    if packing.reverse { n - taken.end..n - taken.start } else { taken.clone() };
                let axes = [Some((rows, &grid.rows, grid.placement.before[0])), None];
                super::subgrid::inherit(&placed, 0.0, axes)
            });
            let node = inherited.as_ref().unwrap_or(item.node);
            packing.advance(taken, at, self.outer_intrinsic(node, kind), gap);
        }
        packing.bottom
    }

    pub(super) fn pack(
        &self,
        grid: Grid<'_>,
        lanes: &Lanes,
        nodes: &[Rc<BoxNode>],
        style: &ComputedStyle,
        (width, height): (f32, Option<f32>),
        limits: (f32, f32),
    ) -> Contents {
        let basis = height.unwrap_or(0.0);
        let across = grid.row_lanes;
        let reverse = style.grid.lane_direction.reverse_fill;
        let gap =
            if across { style.flex.column_gap.resolve(width) } else { style.flex.row_gap.resolve(basis) };
        let mut packing = Packing::new(style, lanes.tracks.len(), if across { width } else { basis });
        let mut fragments = Vec::with_capacity(nodes.len());
        let mut first = None;
        let mut last = None;
        for mut item in grid.items {
            let (taken, at) = packing.next(&item, usize::from(!across));
            let range = if packing.reverse {
                let n = lanes.tracks.len();
                n - taken.end..n - taken.start
            } else {
                taken.clone()
            };
            let [start, end] = lanes.span(&range);
            item.place[usize::from(!across)] = range;
            let area = if across {
                Rect { x: 0.0, y: start, width, height: end - start }
            } else {
                item.align = Align::Start;
                let x = if style.rtl { width - end } else { start };
                Rect { x, y: at, width: end - start, height: basis }
            };
            let before = grid.placement.before;
            let axes = if across {
                [Some((lanes, &grid.rows, before[0])), None]
            } else {
                [None, Some((lanes, &grid.columns, before[1]))]
            };
            let inherited = super::subgrid::inherit(&item, area.width, axes);
            let bound = inherited.as_ref().map(|node| Item { node, ..item.clone() });
            let item = bound.as_ref().unwrap_or(&item);
            let space = self.item_space(item, area.width);
            let laid = self.grid_item(item, space, area, 0.0);
            let mut fragment = laid.fragment;
            let rect = &mut fragment.rect;
            let size = if across {
                rect.x = if style.rtl != reverse {
                    width - at - rect.width - laid.margin.right
                } else {
                    at + laid.margin.left
                };
                rect.width + laid.margin.left + laid.margin.right
            } else {
                rect.y = if reverse { -at - rect.height - laid.margin.bottom } else { at + laid.margin.top };
                rect.height + laid.margin.top + laid.margin.bottom
            };
            packing.advance(taken, at, size, gap);
            first.get_or_insert(rect.y + laid.first_baseline.unwrap_or(rect.height));
            last = Some(rect.y + laid.last_baseline.unwrap_or(rect.height));
            let block = if across { Some(area.height) } else { height };
            fragment.relate(relative_offset(&item.node.style, area.width, block, style.rtl));
            fragments.push((item.index, fragment));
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
        for (index, node) in nodes.iter().enumerate().filter(|(_, n)| n.style.position.leaves_flow()) {
            fragments.push((index, placeholder(node, area, [f32::from(style.rtl), 0.0])));
        }
        fragments.sort_by_key(|(index, _)| *index);
        Contents {
            height,
            fragments: fragments.into_iter().map(|(_, fragment)| fragment).collect(),
            first_baseline: first.map(|v| v + dy),
            last_baseline: last.map(|v| v + dy),
            tracks: Some(if across { [bottom, lanes.size] } else { [lanes.size, bottom] }),
            ..Contents::default()
        }
    }
}
