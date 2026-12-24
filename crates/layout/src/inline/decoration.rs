//! Placing the lines on a text:
//! <https://drafts.csswg.org/css-text-decor-4/#line-position>
//!

use super::OpenBox;
use crate::{TextLine, TextLines};
use spook_css::decoration::{
    AppliedDecoration, LineStyle, SkipSpaces, Thickness, UnderlineLine, UnderlineSide,
};
use spook_css::{ComputedStyle, WritingMode};
use spook_text::{FontMetrics, ShapedText, TextShaper};

/// The lines on a text in a box. `open` are the boxes around it on this line,
/// `block` is the one around the line with its baseline, and `baseline` is
/// that of the text.
pub fn lines(
    decorations: &[AppliedDecoration],
    open: &[OpenBox],
    block: (&ComputedStyle, f32),
    (baseline, metrics): (f32, &FontMetrics),
    place: &Placement,
) -> TextLines {
    let Placement { shaper, basis, spans, bounds, x } = *place;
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
        let span = bounds.get(index).and_then(|span| *span);
        let rtl = span.map_or_else(|| owner.map_or(block.0.rtl, |open| open.style.rtl), |span| span.rtl);
        let writing = owner.map_or(block.0.writing, |open| open.style.writing);
        let box_basis = span.map_or(basis, |span| span.max - span.min);
        let (start_trim, end_trim) = match &decoration.inset {
            Some([start, end]) => (start.resolve(box_basis), end.resolve(box_basis)),
            None => (font.size * 0.1, font.size * 0.1),
        };
        let (start_trim, end_trim) = if rtl { (end_trim, start_trim) } else { (start_trim, end_trim) };
        // Only the fragments at the two ends of the decorating box are trimmed.
        let (left, right) = match span {
            Some(span) => {
                let at_start = (x - span.min).abs() <= 0.01;
                let at_end = (x + basis - span.max).abs() <= 0.01;
                (if at_start { start_trim } else { 0.0 }, if at_end { end_trim } else { 0.0 })
            }
            None => (start_trim, end_trim),
        };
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
            let mut pieces: Vec<(f32, f32)> = Vec::new();
            let (from, to) = (left, basis - right);
            if to > from {
                match spans {
                    Some(spans) => {
                        for &(start, end) in spans {
                            let (a, b) = (start.max(from), end.min(to));
                            if b > a {
                                pieces.push((a, b));
                            }
                        }
                    }
                    None => pieces.push((from, to)),
                }
            }
            for (a, b) in pieces {
                let (left, right) = (a, basis - b);
                let line = |y, style| TextLine {
                    y,
                    thickness,
                    style,
                    color: decoration.color,
                    skips_ink: decoration.skips_ink,
                    left,
                    right,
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
            }
        };
        if decoration.lines.under {
            let side = decoration.position.side.filter(|_| writing.is_vertical());
            let y = if let Some(side) = side {
                // Local y grows towards the left in vertical text, except in sideways-lr.
                let positive_is_left = writing != WritingMode::SidewaysLr;
                let positive_side = if positive_is_left { UnderlineSide::Left } else { UnderlineSide::Right };
                let offset = decoration.offset.as_ref().map_or(0.0, |offset| offset.resolve(font.size));
                if side == positive_side { own.descent + offset } else { -(own.ascent + thickness) - offset }
            } else {
                match (&decoration.offset, decoration.position.line) {
                    (offset, UnderlineLine::Under) => {
                        own.descent + offset.as_ref().map_or(0.0, |offset| offset.resolve(font.size))
                    }
                    (Some(offset), _) => offset.resolve(font.size),
                    (None, UnderlineLine::FromFont) => own.underline[0],
                    (None, UnderlineLine::Auto) => font.size * 0.1,
                }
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

/// What places a line of decorated text.
pub struct Placement<'a> {
    pub shaper: &'a dyn TextShaper,
    pub basis: f32,
    pub spans: Option<&'a [(f32, f32)]>,
    pub bounds: &'a [Option<DecorationSpan>],
    pub x: f32,
}

/// The extent of a decoration's text on one line.
#[derive(Clone, Copy, Debug)]
pub struct DecorationSpan {
    pub min: f32,
    pub max: f32,
    pub rtl: bool,
}

/// Parts of a text that decoration lines cover, skipping spaces at its ends or
/// between words: <https://drafts.csswg.org/css-text-decor-4/#text-decoration-skip-spaces>
pub fn skip_spans(
    style: &ComputedStyle,
    text: &str,
    shaped: &ShapedText,
    shaper: &dyn TextShaper,
    rtl: bool,
    (at_start, at_end): (bool, bool),
) -> Option<Vec<(f32, f32)>> {
    let is_space = |c: char| c.is_whitespace() && c != '\u{202f}';
    let skip = style.text.skips_spaces;
    if matches!(skip, SkipSpaces::None) {
        return None;
    }
    let chars: Vec<char> = text.chars().collect();
    let starts: Option<Vec<f32>> = if !rtl {
        let glyphs: Vec<f32> = shaped.runs.iter().flat_map(|run| run.glyphs.iter().map(|g| g.x)).collect();
        (glyphs.len() == chars.len()).then(|| {
            let mut starts = glyphs;
            starts.push(shaped.width);
            starts
        })
    } else {
        None
    };
    let measure = |slice: &str| shaper.shape(&style.font(), slice).width;
    match skip {
        SkipSpaces::None => None,
        SkipSpaces::Ends { start, end } => {
            let leading = chars.iter().position(|c| !is_space(*c)).unwrap_or(chars.len());
            let trailing = chars.iter().rposition(|c| !is_space(*c)).map_or(0, |at| at + 1);
            let (want_start, want_end) =
                (start && at_start && leading > 0, end && at_end && trailing < chars.len());
            if !want_start && !want_end {
                return None;
            }
            let from = if want_start {
                match &starts {
                    Some(starts) => starts[leading],
                    None => {
                        measure(&text[..text.char_indices().nth(leading).map_or(text.len(), |(at, _)| at)])
                    }
                }
            } else {
                0.0
            };
            let to = if want_end {
                match &starts {
                    Some(starts) => starts[trailing],
                    None => {
                        let at = text.char_indices().nth(trailing).map_or(text.len(), |(at, _)| at);
                        shaped.width - measure(&text[at..])
                    }
                }
            } else {
                shaped.width
            };
            if to <= from {
                return Some(Vec::new());
            }
            let span = if rtl { (shaped.width - to, shaped.width - from) } else { (from, to) };
            Some(vec![span])
        }
        SkipSpaces::All => {
            let mut spans: Vec<(f32, f32)> = Vec::new();
            let mut at = 0;
            while at < chars.len() {
                let space = is_space(chars[at]);
                let begin = at;
                while at < chars.len() && is_space(chars[at]) == space {
                    at += 1;
                }
                if space {
                    continue;
                }
                let (from, to) = match &starts {
                    Some(starts) => (starts[begin], starts[at]),
                    None => {
                        let bytes =
                            |end: usize| text.char_indices().nth(end).map_or(text.len(), |(at, _)| at);
                        let x0 = measure(&text[..bytes(begin)]);
                        let x1 = x0 + measure(&text[bytes(begin)..bytes(at)]);
                        (x0, x1)
                    }
                };
                spans.push((from, to));
            }
            if spans.is_empty() {
                return Some(spans);
            }
            let trailing = style.text.letter_spacing.resolve(style.font_size);
            if trailing > 0.0
                && let Some(last) = spans.last_mut()
            {
                last.1 = (last.1 - trailing).max(last.0);
            }
            if rtl {
                spans = spans.into_iter().rev().map(|(a, b)| (shaped.width - b, shaped.width - a)).collect();
            }
            Some(spans)
        }
    }
}
