//! What came before flexible boxes, and many old sites still ask for:
//! <https://compat.spec.whatwg.org/#css-properties-flex--webkit-box>
//!
//! These properties have no effect on other containers, as sites declare them
//! next to the current ones. The boxes are flexible ones all the same.

use super::ComputedStyle;
use crate::Display;
use crate::values::FlexWrap;
use crate::values::align::{Alignment, Place};
use std::rc::Rc;

/// What `-webkit-box-align` and those like it say.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct OldBox {
    pub align: Alignment,
    pub pack: Alignment,
    /// `-webkit-box-direction`
    pub reverse: bool,
    /// `-webkit-box-flex`
    pub flex: f32,
    /// `-webkit-box-ordinal-group`
    pub group: i32,
}

impl Default for OldBox {
    fn default() -> Self {
        Self {
            align: Alignment::plain(Place::Stretch),
            pack: Alignment::plain(Place::FlexStart),
            reverse: false,
            flex: 0.0,
            group: 1,
        }
    }
}

impl ComputedStyle {
    pub(super) fn old_box(&self) -> OldBox {
        self.old_box.as_deref().copied().unwrap_or_default()
    }

    pub(super) fn old_box_mut(&mut self) -> &mut OldBox {
        Rc::make_mut(self.old_box.get_or_insert_default())
    }

    /// Whether this lays out what is in it as `-webkit-box` does. Its items get
    /// as small as they have to if they flex, whatever is in them.
    pub fn is_old_box(&self) -> bool {
        self.legacy_box && matches!(self.display, Display::Flex | Display::InlineFlex)
    }

    /// Has the old properties count instead of the current ones, for the box and
    /// for what is right in it.
    pub(super) fn settle_old_box(&mut self, parent: &Self) {
        let (is_box, is_item) = (self.is_old_box(), parent.is_old_box());
        if !is_box && !is_item {
            return;
        }
        self.declared_flex = Some(self.flex.clone().into());
        let own = self.old_box();
        let flex = &mut self.flex;
        if is_box {
            (flex.column, flex.reverse) = (self.vertical_box, own.reverse);
            (flex.wrap, flex.balance) = (FlexWrap::NoWrap, false);
            (flex.align_items, flex.justify_content) = (own.align, own.pack);
        }
        if is_item {
            (flex.grow, flex.shrink) = (own.flex, own.flex);
            flex.basis = crate::Size::Auto;
            flex.align_self = Alignment::AUTO;
            // Text without an element is in the first group.
            flex.order = own.group - 1;
        }
    }
}
