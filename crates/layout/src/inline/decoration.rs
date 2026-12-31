//! Placing the lines on a text:
//! <https://drafts.csswg.org/css-text-decor-4/#line-position>
//!
//! Known gap: `text-decoration-skip-spaces`.

use super::{Group, Level, OpenBox};
use crate::{Emphasis, TextLine, TextLines};
use spook_css::decoration::{
    AppliedDecoration, Inset, LineStyle, TextDecoration, Thickness, UnderlinePosition,
};
use spook_css::emphasis::Position;
use spook_css::font::{self, FeatureGroup};
use spook_css::writing::Orientation;
use spook_css::{ComputedStyle, LengthPercentage};
use spook_text::{FontMetrics, TextShaper, takes_emphasis};
use unicode_segmentation::UnicodeSegmentation;

/// Reserve only the space the mark needs beyond the existing line leading.
/// In line coordinates the right side of upright vertical text is above it.
/// Columns of ruby have the marks of their base further away, and reserve it.
pub(super) fn emphasis(
    style: &ComputedStyle,
    text: &str,
    shaper: &dyn TextShaper,
    group: &mut Group,
    level: Level,
) -> Option<Emphasis> {
    let mark = style.text.emphasis_style.mark()?.graphemes(true).next()?;
    if style.font_size <= 0.0 || !text.graphemes(true).any(takes_emphasis) {
        return None;
    }
    let mut font = style.font();
    let vertical = font.vertical.is_some();
    // Also for letters that all lie on their side.
    let has_sides = style.writing.stacks_letters();
    let below = match style.text.emphasis_position {
        Position::Auto => !has_sides && matches!(font.language.name(), "zh" | "yue" | "cmn"),
        Position::Sides { left, .. } if has_sides => left,
        Position::Sides { under, .. } => under,
    };
    font.size *= 0.5;
    font.letter_spacing = 0.0;
    font.word_spacing = 0.0;
    font.vertical = vertical.then_some(Orientation::Upright);
    font::change(&mut font.options, |options| {
        options.features[FeatureGroup::EastAsian as usize].push((*b"ruby", 1));
    });
    let metrics = shaper.metrics(&font);
    let reserves = !style.text.ruby.lifts_marks;
    let y = if below {
        let y = level.metrics.descent + metrics.ascent;
        if reserves {
            group.below = group.below.max(level.shift + y + metrics.descent);
        }
        y
    } else {
        let y = -level.metrics.ascent - metrics.descent;
        if reserves {
            group.above = group.above.max(metrics.ascent - y - level.shift);
        }
        y
    };
    let extent = [metrics.ascent, metrics.descent];
    Some(Emphasis { shaped: shaper.shape(&font, mark), size: font.size, y, extent })
}

/// A highlight decorates the covered text at its own baseline without
/// introducing a layout box or changing the line height. Its underlines are as
/// far away as those of the text unless it says how far.
pub fn highlight_lines(
    style: &ComputedStyle,
    (decoration, offset): (&TextDecoration, Option<&Option<LengthPercentage>>),
    ink: Option<spook_css::Color>,
    shaper: &dyn TextShaper,
) -> TextLines {
    let font = style.font();
    let metrics = shaper.metrics(&font);
    let line = AppliedDecoration {
        lines: decoration.lines,
        style: decoration.style,
        color: decoration.color.or(ink).unwrap_or_else(|| style.text_paint()),
        thickness: decoration.thickness.clone(),
        offset: offset.unwrap_or(&style.text.underline_offset).clone(),
        position: style.text.underline_position,
        side: style.text.underline_side,
        skips_ink: style.text.skips_ink,
        inset: Inset::default(),
        font,
    };
    lines(&[line], &[], (style, 0.0), (0.0, &metrics), shaper)
}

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
                inset: (decoration.inset != Inset::default()).then_some(index),
                // Lines through the letters never stop around them.
                skips_ink: away != 0.0 && decoration.skips_ink,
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
        let (position, is_turned) = match block.0.writing.stacks_letters() {
            true => decoration.beside(),
            false => (decoration.position, false),
        };
        if decoration.lines.under {
            let y = match (&decoration.offset, position) {
                (offset, UnderlinePosition::Under) => {
                    own.descent + offset.as_ref().map_or(0.0, |offset| offset.resolve(font.size))
                }
                (Some(offset), _) => offset.resolve(font.size),
                (None, UnderlinePosition::FromFont) => own.underline[0],
                (None, UnderlinePosition::Auto) => font.size * 0.1,
            };
            match is_turned {
                true => add(&mut lines.below, base - own.ascent - (y - own.descent) - thickness, -1.0),
                false => add(&mut lines.below, base + y, 1.0),
            }
        }
        if decoration.lines.over {
            match is_turned {
                true => add(&mut lines.overlines, base + own.descent, 1.0),
                false => add(&mut lines.overlines, base - own.ascent - thickness, -1.0),
            }
        }
        if decoration.lines.through {
            // This one is about the letters that it goes through.
            add(&mut lines.above, -(metrics.ascent + thickness * 1.5) / 3.0, 0.0);
        }
    }
    lines
}
