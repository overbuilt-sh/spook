//! Subgrids, which use the tracks of the grid that they are in:
//! <https://drafts.csswg.org/css-grid-2/#subgrids>
//!
//! What is in a subgrid counts for the tracks of the outer grid as if it was
//! there itself, with the edges of the subgrid added where it touches them.
//!
//! Known gap: a subgrid whose text runs across that of the grid around it has
//! tracks of its own.

use super::place::{Edges, Explicit, Place};
use crate::block::inset;
use crate::boxes::{BoxContent, BoxNode};
use spook_css::ComputedStyle;
use spook_css::grid::{LineNames, Names};
use std::ops::Range;

pub const ROWS: usize = 0;
pub const COLUMNS: usize = 1;

/// The tracks that a subgrid gets in one direction.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Given {
    /// Where each starts and ends, from the start of the subgrid's content.
    pub tracks: Vec<[f32; 2]>,
    /// Of the lines around them.
    pub names: Vec<Names>,
    pub areas: Vec<Edges>,
    /// How far the shared baselines of each row are from its top and bottom.
    pub baselines: Vec<[f32; 2]>,
}

/// The same for rows and columns.
pub type Passed = [Option<Given>; 2];

/// The names of a box that uses the tracks around it, if it is in a grid.
pub fn names(node: &BoxNode, axis: usize) -> Option<&LineNames> {
    let grid = &node.style.grid;
    let template = if axis == ROWS { &grid.rows } else { &grid.columns };
    let names = template.subgrid.as_deref()?;
    let is_grid = matches!(node.content, BoxContent::Grid(_)) && node.replaced.is_none();
    let containment = node.style.containment(false);
    // These have to be laid out on their own.
    (is_grid && !containment.layout && !containment.paint && !node.style.position.leaves_flow())
        .then_some(names)
}

/// How much a subgrid takes from the tracks that it touches: its margins,
/// borders and padding, and half of what its gaps are larger.
#[derive(Clone, Copy, Debug)]
pub struct Rim {
    /// At the start and end of the grid around it.
    pub ends: [f32; 2],
    pub between: f32,
}

impl Rim {
    /// `gap` is that of the grid around it, `width` that of its area, and `rtl`
    /// whether columns there count from the right.
    pub fn new(style: &ComputedStyle, axis: usize, (gap, width, rtl): (f32, f32, bool)) -> Self {
        let inset = inset(style, width);
        let margin = style.margin.map(|margin| margin.resolve(width).unwrap_or(0.0));
        let sides = [
            [margin.top + inset.top, margin.bottom + inset.bottom],
            [margin.left + inset.left, margin.right + inset.right],
        ];
        let mut ends = sides[axis];
        if axis == COLUMNS && rtl {
            ends.reverse();
        }
        Self { ends, between: own_gap(style, axis, width).map_or(0.0, |own| (own - gap) / 2.0) }
    }

    /// What is added to something in `span`, one of `count` tracks.
    pub fn around(&self, span: &Range<usize>, count: usize) -> [f32; 2] {
        let start = if span.start == 0 { self.ends[0] } else { self.between };
        [start, if span.end == count { self.ends[1] } else { self.between }]
    }
}

/// `None` if it is that of the grid around it.
fn own_gap(style: &ComputedStyle, axis: usize, width: f32) -> Option<f32> {
    let flex = &style.flex;
    let gap = if axis == ROWS { &flex.row_gap } else { &flex.column_gap };
    let basis = if axis == ROWS { 0.0 } else { width };
    (!flex.normal_gap[axis]).then(|| gap.resolve(basis))
}

/// The tracks of `explicit` that an item gets. Their sizes may not be known
/// yet. `before` is how many there are before the explicit ones, and `mirrored`
/// whether the item counts from the other end.
pub fn hand_down(
    explicit: &Explicit,
    before: usize,
    place: &Range<usize>,
    lanes: Option<&[[f32; 2]]>,
    baselines: Option<&[[f32; 2]]>,
    (style, axis, rim, width): (&ComputedStyle, usize, Rim, f32),
    mirrored: bool,
) -> Given {
    let count = place.len();
    let [start, end] = [place.start, place.end].map(|line| line as i32 - before as i32);
    let name = |line: i32| {
        usize::try_from(line).ok().and_then(|line| explicit.lines.get(line)).cloned().unwrap_or_default()
    };
    let mut names: Vec<Names> = (start..=end).map(name).collect();
    let inside = explicit.areas.iter().filter(|(_, [first, last])| *first < end && *last > start);
    let mut areas: Vec<Edges> = inside
        .map(|(name, [first, last])| {
            (name.clone(), [(first - start).max(0), (last - start).min(count as i32)])
        })
        .collect();
    let mut tracks = vec![[0.0; 2]; count];
    if let Some(outer) = lanes.map(|lanes| &lanes[place.clone()]) {
        let gap = own_gap(style, axis, width);
        let origin = outer[0][0] + rim.ends[0];
        for (index, track) in tracks.iter_mut().enumerate() {
            let [mut from, mut to] = outer[index];
            if index == 0 {
                from = origin;
            } else if let Some(gap) = gap {
                // The middle of a gap stays where it is.
                from = (outer[index - 1][1] + from + gap) / 2.0;
            }
            if index + 1 == count {
                to -= rim.ends[1];
            } else if let Some(gap) = gap {
                to = (to + outer[index + 1][0] - gap) / 2.0;
            }
            if to < from {
                // Larger gaps than there is room for leave the ends in place.
                let at = match index {
                    0 => from,
                    _ if index + 1 == count => to.max(origin),
                    _ => (from + to) / 2.0,
                };
                (from, to) = (at, at);
            }
            *track = [from - origin, to - origin];
        }
    }
    let baselines = baselines.map_or_else(Vec::new, |baselines| {
        let own = |(index, [first, last]): (usize, &[f32; 2])| {
            let [top, bottom] = rim.around(&(index..index + 1), count);
            [first - top, last - bottom]
        };
        baselines[place.clone()].iter().enumerate().map(own).collect()
    });
    if mirrored {
        let whole = tracks.last().map_or(0.0, |track| track[1]);
        names.reverse();
        areas.iter_mut().for_each(|(_, [first, last])| {
            (*first, *last) = (count as i32 - *last, count as i32 - *first);
        });
        tracks.reverse();
        tracks.iter_mut().for_each(|[from, to]| (*from, *to) = (whole - *to, whole - *from));
    }
    Given { tracks, names, areas, baselines }
}

/// Moves what is in a subgrid to the tracks of the grid around it.
pub fn outward(span: &Range<usize>, place: &Range<usize>, mirrored: bool) -> Range<usize> {
    let (start, end) = match mirrored {
        true => (place.len() - span.end, place.len() - span.start),
        false => (span.start, span.end),
    };
    place.start + start..place.start + end
}

/// Items of a subgrid never leave it, wherever they ask to be.
pub fn clamp(places: &mut [Place], axis: usize, before: usize, count: usize) {
    for place in places {
        let span = &mut place[axis];
        let end = span.end.saturating_sub(before).clamp(1, count);
        *span = span.start.saturating_sub(before).min(end - 1)..end;
    }
}
