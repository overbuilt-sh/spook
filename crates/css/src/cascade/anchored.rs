//! Styles whose sizes depend on anchors:
//! <https://drafts.csswg.org/css-anchor-position/#anchor-pos>

use super::computed::ComputedStyle;
use crate::values::anchor::AnchorFunction;
use crate::values::{Longhand, Size};
use std::rc::Rc;

/// What a value with a function about anchors is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnchorUse {
    /// Sides are clockwise from the top.
    Inset(u8),
    Margin(u8),
    Width,
    Height,
}

impl AnchorUse {
    pub fn is_vertical(self) -> bool {
        match self {
            Self::Inset(side) | Self::Margin(side) => side % 2 == 0,
            Self::Width => false,
            Self::Height => true,
        }
    }
}

impl ComputedStyle {
    /// Whether a size or place depends on another box.
    pub fn has_anchor_functions(&self) -> bool {
        self.anchor.as_ref().is_some_and(|anchor| anchor.has_functions)
    }

    /// Takes note of such functions in a property that was mixed from others.
    pub(super) fn note_anchors(&mut self, property: Longhand) {
        use Longhand as L;
        let has = |size: &Size| matches!(size, Size::Fixed(length) if length.has_anchor());
        let has_some = match property {
            L::Inset(side) => has(self.inset.get(side)),
            L::Margin(side) => has(self.margin.get(side)),
            L::Width => has(&self.width),
            L::Height => has(&self.height),
            L::MinWidth => has(&self.min_width),
            L::MinHeight => has(&self.min_height),
            L::MaxWidth => has(&self.max_width),
            L::MaxHeight => has(&self.max_height),
            _ => false,
        };
        if has_some && !self.has_anchor_functions() {
            Rc::make_mut(self.anchor.get_or_insert_default()).has_functions = true;
        }
    }

    /// Puts pixels in the place of all functions about anchors. A value with
    /// one that has neither those nor a fallback is as if it was never there.
    pub fn resolve_anchors(&mut self, find: impl Fn(AnchorUse, &AnchorFunction) -> Option<f32>) {
        let resolve = |size: &mut Size, of: AnchorUse, unset: Size| {
            if let Size::Fixed(length) = size
                && length.has_anchor()
            {
                *size = length.anchored(&|function| find(of, function)).map_or(unset, Size::Fixed);
            }
        };
        for side in 0..4 {
            resolve(self.inset.side(side), AnchorUse::Inset(side), Size::Auto);
            let zero = Size::Fixed(crate::values::LengthPercentage::ZERO);
            resolve(self.margin.side(side), AnchorUse::Margin(side), zero);
        }
        for size in [&mut self.width, &mut self.min_width, &mut self.max_width] {
            resolve(size, AnchorUse::Width, Size::Auto);
        }
        for size in [&mut self.height, &mut self.min_height, &mut self.max_height] {
            resolve(size, AnchorUse::Height, Size::Auto);
        }
        // No size is negative, whatever came out.
        for size in [&mut self.width, &mut self.min_width, &mut self.max_width].into_iter().chain([
            &mut self.height,
            &mut self.min_height,
            &mut self.max_height,
        ]) {
            if let Size::Fixed(crate::values::LengthPercentage::Px(px)) = size {
                *px = px.max(0.0);
            }
        }
    }
}
