//! Placing the lines on a text:
//! <https://drafts.csswg.org/css-text-decor-4/#line-position>
//!
//! Known gaps: `text-decoration-inset` and `text-decoration-skip-spaces`.

use super::OpenBox;
use crate::{TextLine, TextLines};
use spook_css::ComputedStyle;
use spook_css::decoration::{AppliedDecoration, LineStyle, Thickness, UnderlinePosition};
use spook_text::{FontMetrics, TextShaper};

/// The lines on a text in a box. `open` are the boxes around it on this line,
/// `block` is the one around the line with its baseline, and `baseline` is
/// that of the text.
pub fn lines(
    decorations: &[AppliedDecoration],
    open: &[OpenBox],
    block: (&ComputedStyle, f32),
    (baseline, metrics): (f32, &FontMetrics),
    shaper: &dyn TextShaper,
) -> TextLines {
    let mut lines = TextLines::default();
    for (index, decoration) in decorations.iter().enumerate() {
        // Lines stay straight in boxes that are higher or lower.
        let sets = |style: &ComputedStyle| style.decorations.as_ref().is_some_and(|list| list.len() > index);
        let owner = open.iter().find(|open| sets(&open.style)).filter(|_| !sets(block.0));
        let base = owner.map_or(block.1, |open| open.baseline) - baseline;
        // Lines from further out are drawn by the block, with its font.
        let block_font;
        let font = match owner {
            Some(_) => &decoration.font,
            None => {
                block_font = block.0.font();
                &block_font
            }
        };
        let own = shaper.metrics(font);
        let thickness = match &decoration.thickness {
            Thickness::Auto => font.size / 16.0,
            Thickness::FromFont => own.underline[1],
            Thickness::Length(length) => length.resolve(font.size),
        };
        let thickness = thickness.floor().max(1.0);
        // Waves and second lines need more room.
        let room = match decoration.style {
            LineStyle::Double => 2.0 * thickness,
            LineStyle::Wavy => 1.5 * thickness.max(2.0),
            _ => 0.0,
        };
        let add = |list: &mut Vec<TextLine>, y: f32, away: f32| {
            let line = |y, style| TextLine {
                y,
                thickness,
                style,
                color: decoration.color,
                skips_ink: decoration.skips_ink,
            };
            match decoration.style {
                LineStyle::Double if away == 0.0 => {
                    list.push(line(y - thickness, LineStyle::Solid));
                    list.push(line(y + thickness, LineStyle::Solid));
                }
                LineStyle::Double => {
                    list.push(line(y, LineStyle::Solid));
                    list.push(line(y + away * room, LineStyle::Solid));
                }
                style => list.push(line(y + away * room, style)),
            }
        };
        if decoration.lines.under {
            let y = match (&decoration.offset, decoration.position) {
                (offset, UnderlinePosition::Under) => {
                    own.descent + offset.as_ref().map_or(0.0, |offset| offset.resolve(font.size))
                }
                (Some(offset), _) => offset.resolve(font.size),
                (None, UnderlinePosition::FromFont) => own.underline[0],
                (None, UnderlinePosition::Auto) => font.size * 0.1,
            };
            add(&mut lines.below, base + y, 1.0);
        }
        if decoration.lines.over {
            add(&mut lines.below, base - own.ascent - thickness, -1.0);
        }
        if decoration.lines.through {
            // This one is about the letters that it goes through.
            add(&mut lines.above, -(metrics.ascent + thickness * 1.5) / 3.0, 0.0);
        }
    }
    lines
}
