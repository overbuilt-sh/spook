//! Where a box goes in the room that it has:
//! <https://drafts.csswg.org/css-align/#self-alignment>
//!
//! Flex and grid containers do this for their items by themselves.

use crate::block::{Layout, Measured, Sizing, Space};
use crate::boxes::BoxNode;
use crate::turn::turn;
use spook_css::align::{Alignment, Place};
use spook_css::{ComputedStyle, Edges, WritingMode};

/// Whether each axis starts at its end, as another writing mode sees it.
pub fn turn_ends([right, bottom]: [bool; 2], from: WritingMode, to: WritingMode) -> [bool; 2] {
    if from == to {
        return [right, bottom];
    }
    let ends = turn(Edges { top: bottom, right: !right, bottom: !bottom, left: right }, from, to);
    [ends.left, ends.top]
}

/// Whether a box itself starts on the right and at the bottom, for those who
/// see it in this writing mode.
pub fn own_ends(style: &ComputedStyle, writing: WritingMode) -> [bool; 2] {
    turn_ends([style.rtl, false], style.writing, writing)
}

/// Baselines outside a scroll container stop at its border edges.
/// <https://drafts.csswg.org/css-align/#baseline-export>
pub fn clamp_baseline(at: f32, size: f32, scrolls: bool) -> f32 {
    if scrolls { at.clamp(0.0, size.max(0.0)) } else { at }
}

/// An item shares a baseline with others facing the same edge. In opposite
/// writing modes, a first baseline can thus meet a last baseline.
#[derive(Clone, Copy)]
pub struct Baseline {
    pub last: bool,
    /// Whether the item's lines start at the bottom, or on the right for those
    /// that share a column.
    pub reversed: bool,
    /// From the top of the border box, or from its left.
    pub offset: f32,
}

impl Baseline {
    /// `row` is whether items next to each other share it in a box with the
    /// style `around`, and not those above each other.
    pub fn new((around, row): (&ComputedStyle, bool), item: &ComputedStyle, last: bool) -> Self {
        // If the item's lines run the other way, assume a compatible writing
        // mode for the baseline we synthesize.
        // <https://drafts.csswg.org/css-align/#synthesize-baseline>
        let around = around.writing;
        let parallel = item.writing.is_vertical() == around.is_vertical();
        let writing = match (row, parallel) {
            (true, true) | (false, false) => item.writing,
            (true, false) => around,
            (false, true) if item.writing.is_vertical() => WritingMode::HorizontalTb,
            (false, true) if item.rtl => WritingMode::VerticalRl,
            (false, true) => WritingMode::VerticalLr,
        };
        let reversed = writing.side(0) == around.side(if row { 2 } else { 1 });
        Self { last, reversed, offset: 0.0 }
    }

    /// 0 for those that keep to the top or left, 1 for the bottom or right.
    pub fn group(self) -> usize {
        usize::from(self.last != self.reversed)
    }

    pub fn select(self, measured: Measured) -> Option<f32> {
        if self.last { measured.last_baseline } else { measured.baseline }
    }
}

/// <https://drafts.csswg.org/css-align/#synthesize-baseline>
pub fn synthesized(style: &ComputedStyle, row: bool, size: f32) -> f32 {
    if style.writing.stacks_letters() && style.font().vertical.is_some() {
        size / 2.0
    } else if row && !style.writing.is_flipped() {
        size
    } else {
        0.0
    }
}

/// What starts at the right, or the bottom.
#[derive(Clone, Copy, Default)]
pub struct Ends {
    pub around: bool,
    pub item: bool,
    /// The left, for those who read the lines around.
    pub left: bool,
}

/// How much of the free room goes before a box, or `None` if nothing says so.
pub fn part(how: Alignment, ends: Ends) -> Option<f32> {
    let is_last = match how.place {
        Place::Auto | Place::Normal | Place::Stretch => return None,
        Place::Center | Place::AnchorCenter | Place::SpaceAround | Place::SpaceEvenly => return Some(0.5),
        Place::Start | Place::FlexStart | Place::Baseline | Place::SpaceBetween => ends.around,
        Place::End | Place::FlexEnd | Place::LastBaseline => !ends.around,
        Place::SelfStart => ends.item,
        Place::SelfEnd => !ends.item,
        Place::Left => ends.left,
        Place::Right => !ends.left,
    };
    Some(f32::from(is_last))
}

/// The room that blocks above each other give to one of them.
pub fn block_space(
    block: &BoxNode,
    parent: &ComputedStyle,
    (width, height): (f32, Option<f32>),
    isolated: bool,
) -> Space {
    let mut space = Space::new(width, height, Sizing::Stretch, isolated);
    space.rtl = parent.rtl;
    let own = &block.style.flex;
    // What an inline box says about its items does not count.
    let how = if block.is_in_inline.get() { own.justify_self } else { parent.flex.justify_of(own) };
    if matches!(how.place, Place::Auto | Place::Normal) || block.is_anonymous() || block.node.is_none() {
        space.align = parent.text_align.of_blocks().map(|part| [part, 0.0]);
        return space;
    }
    let start = f32::from(parent.rtl);
    let item = own_ends(&block.style, parent.writing)[0];
    let part = part(how, Ends { around: parent.rtl, item, left: false });
    space.sizing = if part.is_some() { Sizing::ShrinkToFit } else { Sizing::Fill };
    let part = part.unwrap_or(start);
    space.align = Some([part, if how.safe == Some(true) { start } else { part }]);
    space
}

/// The room that a fieldset gives to the legend over its border. Only the legend
/// itself says where in there it goes.
pub fn legend_space(
    legend: &BoxNode,
    fieldset: &ComputedStyle,
    (width, height): (f32, Option<f32>),
) -> Space {
    let mut space = Space::new(width, height, Sizing::ShrinkToFit, true);
    space.rtl = fieldset.rtl;
    let start = f32::from(fieldset.rtl);
    let how = legend.style.flex.justify_self;
    let item = own_ends(&legend.style, fieldset.writing)[0];
    let part = part(how, Ends { around: fieldset.rtl, item, left: false }).unwrap_or(start);
    space.align = Some([part, if how.safe == Some(true) { start } else { part }]);
    space
}

/// Where an absolutely positioned block goes that has no place of its own: next
/// to a line across the block around it. `start` is where that begins.
pub fn static_part(node: &BoxNode, parent: &ComputedStyle, start: bool) -> [f32; 2] {
    let item = own_ends(&node.style, parent.writing);
    let across = parent.flex.justify_of(&node.style.flex);
    let across = part(across, Ends { around: start, item: item[0], left: false });
    let down = part(node.style.flex.align_self, Ends { item: item[1], ..Ends::default() });
    [across.unwrap_or(f32::from(start)), down.unwrap_or(0.0)]
}

impl Layout<'_> {
    /// Where an item whose lines run across those around it has its baseline,
    /// from the left of its border box, which has this size.
    pub fn baseline_across(
        &self,
        node: &BoxNode,
        baseline: Baseline,
        edges: &Edges<f32>,
        [width, height]: [f32; 2],
    ) -> Option<f32> {
        let inner = node.across().filter(|_| !node.style.containment(false).layout)?;
        // Measure the lines in their own writing mode.
        let length = (height - edges.top - edges.bottom).max(0.0);
        let extent = (width - edges.left - edges.right).max(0.0);
        let at = baseline.select(self.measure(inner, crate::turn::inner_space(length, Some(extent))))?;
        Some(if baseline.reversed { width - edges.right - at } else { edges.left + at })
    }
}
