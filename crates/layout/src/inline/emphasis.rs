//! Marks beside emphasis text: <https://drafts.csswg.org/css-text-decor-4/#emphasis-marks>

use crate::EmphasisMark;
use spook_css::ComputedStyle;
use spook_css::decoration::{EmphasisPosition, EmphasisShape, EmphasisStyle};
use spook_css::writing::WritingMode;
use spook_text::{ShapedText, TextShaper};
use std::sync::Arc;
use unicode_properties::{GeneralCategoryGroup, UnicodeGeneralCategory};
use unicode_segmentation::UnicodeSegmentation;

/// Whether marks are drawn on the side of the text above the baseline in the
/// line's own coordinates.
fn on_top(style: &ComputedStyle, position: EmphasisPosition) -> bool {
    let writing = style.writing;
    if writing.is_vertical() {
        let side_right = match position {
            EmphasisPosition::Over { left } | EmphasisPosition::Under { left } => !left,
            EmphasisPosition::Auto => true,
        };
        let positive_is_left = writing != WritingMode::SidewaysLr;
        if positive_is_left { side_right } else { !side_right }
    } else {
        !matches!(position, EmphasisPosition::Under { .. })
    }
}

fn skipped(c: char) -> bool {
    let group = c.general_category_group();
    match group {
        GeneralCategoryGroup::Separator | GeneralCategoryGroup::Other => true,
        GeneralCategoryGroup::Punctuation => !matches!(
            c,
            '#' | '%' | '‰' | '‱' | '٪' | '؉' | '؊' | '&' | '⁊' | '@' | '§' | '¶' | '⁋' | '⁓' | '〽'
        ),
        _ => false,
    }
}

fn shape_char(shape: EmphasisShape, open: bool) -> char {
    let (filled, hollow) = match shape {
        EmphasisShape::Dot => (0x2022, 0x25e6),
        EmphasisShape::Circle => (0x25cf, 0x25cb),
        EmphasisShape::DoubleCircle => (0x25c9, 0x25ce),
        EmphasisShape::Triangle => (0x25b2, 0x25b3),
        EmphasisShape::Sesame => (0xfe45, 0xfe46),
    };
    char::from_u32(if open { hollow } else { filled }).unwrap_or('•')
}

/// The room that marks ask for above and below the baseline.
pub fn extent(style: &ComputedStyle, shaper: &dyn TextShaper) -> Option<[f32; 2]> {
    let emphasis = style.text.emphasis.as_deref()?;
    if emphasis.style == EmphasisStyle::None {
        return None;
    }
    let font = style.font();
    let metrics = shaper.metrics(&font);
    let mut mark_font = font.clone();
    mark_font.size = style.font_size * 0.5;
    mark_font.letter_spacing = 0.0;
    mark_font.word_spacing = 0.0;
    let mark = shaper.metrics(&mark_font);
    let height = mark.ascent + mark.descent;
    if on_top(style, emphasis.position) {
        Some([metrics.ascent + height, 0.0])
    } else {
        Some([0.0, metrics.descent + height])
    }
}

/// The marks over or under a piece of text.
pub fn marks(
    style: &ComputedStyle,
    text: &str,
    shaped: &ShapedText,
    shaper: &dyn TextShaper,
) -> Option<Vec<EmphasisMark>> {
    let emphasis = style.text.emphasis.as_deref()?;
    if emphasis.style == EmphasisStyle::None {
        return None;
    }
    let font = style.font();
    let metrics = shaper.metrics(&font);
    let mut mark_font = font.clone();
    mark_font.size = style.font_size * 0.5;
    mark_font.letter_spacing = 0.0;
    mark_font.word_spacing = 0.0;
    let mark_metrics = shaper.metrics(&mark_font);
    let mark_text = match &emphasis.style {
        EmphasisStyle::Text(text) => text.to_string(),
        EmphasisStyle::Shape { shape, open } => {
            let shape = shape.unwrap_or(if style.writing.is_vertical() {
                EmphasisShape::Sesame
            } else {
                EmphasisShape::Circle
            });
            shape_char(shape, *open).to_string()
        }
        EmphasisStyle::None => return None,
    };
    if mark_text.is_empty() {
        return None;
    }
    let shaped_mark: Arc<ShapedText> = shaper.shape(&mark_font, &mark_text);
    let top = on_top(style, emphasis.position);
    let y =
        if top { -(metrics.ascent + mark_metrics.descent) } else { metrics.descent + mark_metrics.ascent };
    let color = emphasis.color.unwrap_or(style.color);
    let glyphs: Vec<f32> =
        shaped.runs.iter().flat_map(|run| run.glyphs.iter().map(|glyph| glyph.x)).collect();
    let chars: Vec<char> = text.chars().collect();
    let starts: Option<Vec<f32>> = (glyphs.len() == chars.len()).then(|| {
        let mut starts = glyphs;
        starts.push(shaped.width);
        starts
    });
    let mut marks = Vec::new();
    let mut measured = 0.0;
    for (at, grapheme) in text.grapheme_indices(true) {
        let Some(first) = grapheme.chars().next() else { continue };
        let (from, to) = match &starts {
            Some(starts) => {
                let begin = text[..at].chars().count();
                let end = begin + grapheme.chars().count();
                (starts[begin], starts[end])
            }
            None => {
                let width = shaper.shape(&font, grapheme).width;
                let span = (measured, measured + width);
                measured += width;
                span
            }
        };
        if skipped(first) {
            continue;
        }
        let advance = to - from;
        let x = from + (advance - shaped_mark.width) / 2.0;
        marks.push(EmphasisMark { shaped: shaped_mark.clone(), x, y, size: mark_font.size, color });
    }
    (!marks.is_empty()).then_some(marks)
}
