//! Items whose width follows from the height of their area, by their ratio.

use super::{Inside, Item, Prepared, Range};
use crate::block::{content_size, inset};
use crate::boxes::BoxNode;
use crate::replaced::{Proportion, stretched, transferred};
use crate::{block::Layout, grid::Given};
use spook_css::grid::Breadth;
use spook_css::{Align, ComputedStyle, Size};

/// How high some rows are together, if that is known.
pub type Heights<'a> = &'a dyn Fn(&Range<usize>) -> Option<f32>;

pub fn has_ratio(node: &BoxNode) -> bool {
    let own = node.replaced.is_some_and(|natural| natural.ratio.is_some());
    own || node.style.aspect_ratio.ratio.is_some()
}

impl Item<'_> {
    fn stretches(&self) -> bool {
        let margin = &self.node.style.margin;
        let is_free = margin.top == Size::Auto || margin.bottom == Size::Auto;
        self.align == Align::Stretch && self.node.style.height == Size::Auto && !is_free
    }

    pub fn follows_height(&self) -> bool {
        let style = &self.node.style;
        let is_set = |size: &Size| size.has_percentage() || *size == Size::Stretch;
        let is_wide = self.justify == Align::Stretch
            && style.margin.left != Size::Auto
            && style.margin.right != Size::Auto;
        style.width == Size::Auto
            && !is_wide
            && !self.is_subgrid.contains(&true)
            && has_ratio(self.node)
            && (is_set(&style.height) || self.stretches())
    }

    /// The width of the content in an area of this height, and of this width if
    /// that is known. `least` finds how narrow the content can get.
    pub fn width_by_height(
        &self,
        width: Option<f32>,
        height: f32,
        least: &dyn Fn(&BoxNode) -> f32,
    ) -> Option<f32> {
        let style = &self.node.style;
        let inset = inset(style, width.unwrap_or(0.0));
        let proportion = Proportion::new(style, self.node.replaced.as_ref(), &inset)?;
        let by_ratio = transferred(style, Some(proportion), (width, Some(height)), &inset);
        let own = by_ratio.width.or_else(|| {
            let height = stretched(style, width.unwrap_or(0.0), height, &inset);
            self.stretches().then(|| proportion.across(height))
        })?;
        let limit = |size: &Size| content_size(size, width, inset.left + inset.right, style);
        let most = limit(&style.max_width).unwrap_or(f32::INFINITY);
        let grows =
            self.node.replaced.is_none() && style.min_width == Size::Auto && !style.overflow_x.scrolls();
        let least = if grows { least(self.node) } else { 0.0 };
        let least = limit(&style.min_width).unwrap_or(least.min(most));
        Some(own.min(by_ratio.max).max(by_ratio.min).min(most).max(least))
    }
}

impl Prepared<'_> {
    /// Whether something is so for an item of this grid or of its subgrids.
    pub fn has(&self, is_so: &dyn Fn(&Item) -> bool) -> bool {
        self.grid.items.iter().zip(&self.contents).any(|(item, inside)| {
            // What is in a subgrid stands in some of the same rows.
            is_so(item)
                || matches!(inside, Inside::Subgrid(inner, _) if inner.has(&|item| item.follows_height()))
        })
    }
}

impl Layout<'_> {
    /// The height of rows that does not depend on what is in them.
    pub fn known_height(
        &self,
        style: &ComputedStyle,
        height: Option<f32>,
        given: Option<&Given>,
        rows: &Range<usize>,
    ) -> Option<f32> {
        if let Some(given) = given {
            return Some(given.tracks[rows.end - 1][1] - given.tracks[rows.start][0]);
        }
        let template = &style.grid.rows;
        if template.repeated.is_some() || template.subgrid.is_some() {
            return None;
        }
        let gap = style.flex.row_gap.resolve(height.unwrap_or(0.0)) * (rows.len() - 1) as f32;
        let fixed = |row: usize| match template.before.tracks.get(row) {
            Some(track) if track.min == track.max => match &track.max {
                Breadth::Fixed(size) if height.is_some() || !size.has_percentage() => {
                    Some(size.resolve(height.unwrap_or(0.0)))
                }
                _ => None,
            },
            _ => None,
        };
        Some(rows.clone().map(fixed).sum::<Option<f32>>()? + gap)
    }
}
