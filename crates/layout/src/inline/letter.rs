//! First letters that are several lines high:
//! <https://drafts.csswg.org/css-inline-3/#initial-letter-styling>

use super::text;
use crate::block::{Layout, inset};
use crate::boxes::{BoxContent, BoxNode, InlineItem};
use spook_css::text::TextIndent;
use spook_css::{ComputedStyle, LengthPercentage, LineHeight, Size};
use std::rc::Rc;

/// Any size will do to find out what part of it capitals are.
const PROBE: f32 = 100.0;

impl Layout<'_> {
    /// Makes such a letter as large as the lines of the block around it ask for,
    /// and moves it to its line. Its box is as high as what is seen of it. Other
    /// floats stay as they are.
    pub(super) fn sized_letter(&self, node: &Rc<BoxNode>, block: &ComputedStyle, basis: f32) -> Rc<BoxNode> {
        let BoxContent::Inlines(items) = &node.content else { return node.clone() };
        let Some(letter) = node.style.initial_letter.filter(|_| node.is_letter) else { return node.clone() };
        let mut style = (*node.style).clone();
        style.font_size = PROBE;
        let capitals = self.shaper.exact_metrics(&style.font()).cap_height / PROBE;
        if capitals <= 0.0 {
            return node.clone();
        }
        // Its top is that of capitals on the first line, and its baseline that of
        // the last one.
        let line = self.extent(block);
        let line_height = line.above + line.below;
        style.font_size = ((letter.size - 1.0) * line_height + line.metrics.cap_height).max(0.0) / capitals;
        style.text_indent = TextIndent::default();
        let metrics = self.shaper.metrics(&style.font());
        let (text, ..) = text::collect(items, &style);
        let ink = self.shaper.ink(&style.font(), &self.shape(&style, &text, u8::from(style.rtl)));

        // Where lines follow each other the other way, all of this is upside down.
        let is_flipped = block.writing.is_flipped();
        let turned = |[above, below]: [f32; 2]| if is_flipped { [below, above] } else { [above, below] };
        let [before, after] = turned([ink.above, ink.below]);
        let half = before - turned([metrics.ascent, metrics.descent])[0];
        style.line_height = LineHeight::Px((metrics.ascent + metrics.descent + 2.0 * half).max(0.0));
        // Where its baseline really is, as that is at whole pixels.
        let own = self.extent(&style);
        let before = turned([own.above, own.below])[0];

        let mut baseline = turned([line.above, line.below])[0];
        if metrics.sunk != 0.0 {
            // This baseline is in the middle of the letter.
            baseline += (letter.size - 1.0) / 2.0 * line_height;
        } else if !is_flipped {
            baseline += (letter.size - 1.0) * line_height;
        }
        let indent = block.text_indent.starts(basis)[0];
        let start = if style.rtl { &mut style.margin.right } else { &mut style.margin.left };
        let own = start.resolve(basis).unwrap_or(0.0);
        *start = Size::Fixed(LengthPercentage::Px(own + indent));
        let fixed = |px: f32| Size::Fixed(LengthPercentage::Px(px));
        let margin = style.margin.top.resolve(basis).unwrap_or(0.0);
        style.margin.top = fixed(margin + baseline - before - inset(&style, basis).top);
        style.height = fixed((before + after).max(0.0));
        if letter.sink() > letter.size {
            // The lines under it that it sinks into are beside it as well.
            let below = letter.sink() * line_height - baseline - after - inset(&style, basis).bottom;
            let margin = style.margin.bottom.resolve(basis).unwrap_or(0.0);
            style.margin.bottom = fixed(margin + below.max(0.0));
        }
        // What is turned is painted in the style it was turned from.
        let size = style.font_size;
        if let Some(upright) = &mut style.upright {
            Rc::make_mut(upright).font_size = size;
        }
        let style = Rc::new(style);
        let items = items.iter().cloned().map(|item| match item {
            InlineItem::Text { text, node, origin, .. } => {
                InlineItem::Text { text, node, style: style.clone(), origin }
            }
            item => item,
        });
        let content = BoxContent::Inlines(items.collect());
        let mut sized = BoxNode::new(node.node, style.clone(), content);
        sized.is_letter = true;
        sized.into()
    }
}
