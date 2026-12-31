//! Items that share a baseline in their row or column:
//! <https://drafts.csswg.org/css-grid/#algo-baseline-shims>

use super::{Grid, Item};
use crate::align::{Baseline, clamp_baseline, synthesized};
use crate::block::{Intrinsic, Layout, Sizing, Space, inset};
use spook_css::align::{Alignment, Place};
use spook_css::grid::{Breadth, Track};
use spook_css::{Align, ComputedStyle, LengthPercentage, Size, WritingMode};
use std::collections::BTreeMap;

impl Item<'_> {
    /// `how` is its alignment down and across, and `axes` those of the two that
    /// can have baselines.
    pub(super) fn find_baselines(&mut self, how: [Alignment; 2], axes: &[usize], around: &ComputedStyle) {
        let style = &self.node.style;
        let margin = &style.margin;
        let sides = [[&margin.top, &margin.bottom], [&margin.left, &margin.right]];
        for axis in axes.iter().copied() {
            if !how[axis].is_baseline() {
                continue;
            }
            let last = how[axis].place == Place::LastBaseline;
            let baseline = Baseline::new((around, axis == 0), style, last);
            // Without anything to share, it stays at the edge it faces.
            let is_end = baseline.group() == 1;
            if axis == 0 {
                self.align = if is_end { Align::End } else { Align::Start };
            } else {
                self.justify = if is_end != self.rtl { Align::End } else { Align::Start };
            }
            self.baselines[axis] = (!sides[axis].contains(&&Size::Auto)).then_some(baseline);
        }
    }

    pub(super) fn shares_baseline(&self, group: usize) -> bool {
        self.baselines[0].is_some_and(|baseline| baseline.group() == group)
    }

    /// Which way a shim moves it.
    pub(super) fn shift(&self, axis: usize, shim: f32) -> f32 {
        match self.baselines[axis] {
            Some(baseline) if baseline.group() == 1 => -shim,
            _ => shim,
        }
    }

    /// The track at the edge that those in a group keep to.
    pub(super) fn track(&self, axis: usize, group: usize) -> usize {
        let place = &self.place[axis];
        let is_start = (group == 0) != (axis == 1 && self.rtl);
        if is_start { place.start } else { place.end - 1 }
    }
}

impl Grid<'_> {
    /// Leaves out items whose size is a percentage of tracks that are sized
    /// by their content, if their baseline is made up from that size.
    pub(super) fn skip_cycles(
        &mut self,
        axis: usize,
        auto: &[Track<LengthPercentage>],
        mut is_made_up: impl FnMut(&Item) -> bool,
    ) {
        if self.items.iter().all(|item| item.baselines[axis].is_none()) {
            return;
        }
        let tracks = self.axis(axis, auto, &[]);
        for item in &mut self.items {
            let style = &item.node.style;
            let sizes = match axis {
                0 => [&style.height, &style.min_height, &style.max_height],
                _ => [&style.width, &style.min_width, &style.max_width],
            };
            let is_fixed =
                |track: &Track<_>| matches!((&track.min, &track.max), (Breadth::Fixed(_), Breadth::Fixed(_)));
            let is_made_up = is_made_up(item);
            if is_made_up
                && sizes.iter().any(|size| size.has_percentage())
                && !tracks.tracks[tracks.entries(&item.place[axis])].iter().all(is_fixed)
            {
                item.baselines[axis] = None;
            }
        }
    }
}

/// How far the furthest baseline of each group is from the edge of its track.
pub(super) type Reaches = BTreeMap<(usize, usize), f32>;

/// How far each item has to move from its edge to meet the others in its
/// group. `reach` is how far a baseline is from that edge, and `most` what is
/// known of others.
pub(super) fn shims(
    items: &[Item],
    axis: usize,
    most: &mut Reaches,
    reach: impl Fn(usize, Baseline) -> f32,
) -> Vec<f32> {
    let mut shims: Vec<f32> = vec![0.0; items.len()];
    let shared = || {
        items.iter().enumerate().filter_map(|(index, item)| {
            let baseline = item.baselines[axis]?;
            Some((index, baseline, (baseline.group(), item.track(axis, baseline.group()))))
        })
    };
    for (index, baseline, group) in shared() {
        shims[index] = reach(index, baseline);
        let most = most.entry(group).or_insert(f32::NEG_INFINITY);
        *most = shims[index].max(*most);
    }
    for (index, _, group) in shared() {
        shims[index] = most[&group] - shims[index];
    }
    shims
}

/// How far a baseline is from the edge of the margins that its group keeps to.
fn reach(baseline: Baseline, at: f32, [before, after]: [f32; 2], size: f32) -> f32 {
    if baseline.group() == 0 { before + at } else { after + size - at }
}

/// The same for one in a row. `at` is where the item itself has it, and
/// `width` that of its area.
pub(super) fn reach_down(
    (baseline, at): (Baseline, Option<f32>),
    item: &Item,
    around: &ComputedStyle,
    width: f32,
    height: f32,
) -> f32 {
    let style = &item.node.style;
    let at = at.unwrap_or_else(|| synthesized(around, true, height));
    let margins = [&style.margin.top, &style.margin.bottom].map(|m| m.resolve(width).unwrap_or(0.0));
    reach(baseline, clamp_baseline(at, height, style.overflow_y.scrolls()), margins, height)
}

impl Layout<'_> {
    /// The same for one in a column, for an item with a border box of this
    /// size. `width` is that of its area.
    pub(super) fn reach_across(
        &self,
        baseline: Baseline,
        item: &Item,
        around: &ComputedStyle,
        width: f32,
        size: [f32; 2],
    ) -> f32 {
        let style = &item.node.style;
        let at = self.baseline_across(item.node, baseline, &inset(style, width), size);
        let at = at.unwrap_or_else(|| synthesized_across(around, size[0]));
        let margins = [&style.margin.left, &style.margin.right].map(|m| m.resolve(width).unwrap_or(0.0));
        reach(baseline, clamp_baseline(at, size[0], style.overflow_x.scrolls()), margins, size[0])
    }

    /// The same before the columns have a size.
    pub(super) fn natural_reach(
        &self,
        baseline: Baseline,
        item: &Item,
        around: &ComputedStyle,
        intrinsic: Intrinsic,
    ) -> f32 {
        let margin = &item.node.style.margin;
        let taken: f32 = [&margin.left, &margin.right].iter().filter_map(|m| m.resolve(0.0)).sum();
        let width = (self.outer_intrinsic(item.node, intrinsic) - taken).max(0.0);
        let height = item.node.across().and_then(|inner| {
            let mut space = Space::new(0.0, None, Sizing::ShrinkToFit, true);
            space.exact_width = Some(width);
            self.turned_space(item.node, inner, space).exact_height
        });
        self.reach_across(baseline, item, around, 0.0, [width, height.unwrap_or(0.0)])
    }
}

/// Where an item without lines along its column has a baseline, from its left.
fn synthesized_across(around: &ComputedStyle, width: f32) -> f32 {
    let writing = around.writing;
    let has_center = writing.stacks_letters() && around.font().vertical.is_some();
    // Sideways text rests on the bottom, which is where these lines end.
    if writing.is_vertical() && writing != WritingMode::SidewaysLr && !has_center {
        width
    } else {
        synthesized(around, false, width)
    }
}
