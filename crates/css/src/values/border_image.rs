//! Pictures instead of borders:
//! <https://drafts.csswg.org/css-backgrounds/#border-images>

use super::image::{Image, image};
use super::property::{Longhand, Value, keyword, non_negative_length, number};
use super::{Color, Length, LengthPercentage};
use crate::syntax::{Cursor, Token};
use std::rc::Rc;

/// The properties that `border-image` stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BorderImagePart {
    Source,
    Slice,
    Width,
    Outset,
    Repeat,
    /// All of them, which `border` sets back.
    All,
}

impl BorderImagePart {
    pub const ALL: [Self; 5] = [Self::Source, Self::Slice, Self::Width, Self::Outset, Self::Repeat];
}

/// How far something is from an edge.
#[derive(Clone, Debug, PartialEq)]
pub enum EdgeSize<L> {
    /// As large as that part of the picture.
    Auto,
    /// Pixels of the picture, or a multiple of the width of the border.
    Number(f32),
    Length(L),
}

/// How a part of the picture fills the place that it has.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Filling {
    #[default]
    Stretch,
    Repeat,
    Round,
    Space,
}

/// Sides are clockwise from the top.
#[derive(Clone, Debug, PartialEq)]
pub struct BorderImage<L> {
    pub source: Image<L>,
    pub slice: [EdgeSize<L>; 4],
    /// Whether the middle of the picture shows.
    pub fills: bool,
    pub width: [EdgeSize<L>; 4],
    pub outset: [EdgeSize<L>; 4],
    /// From left to right and from top to bottom.
    pub repeat: [Filling; 2],
}

pub type BorderImageStyle = BorderImage<LengthPercentage>;

impl Default for BorderImage<LengthPercentage> {
    fn default() -> Self {
        Self {
            source: Image::None,
            slice: [const { EdgeSize::Length(LengthPercentage::Percent(100.0)) }; 4],
            fills: false,
            width: [const { EdgeSize::Number(1.0) }; 4],
            outset: [const { EdgeSize::Number(0.0) }; 4],
            repeat: [Filling::Stretch; 2],
        }
    }
}

/// No distance here is negative.
pub(crate) fn positive(length: LengthPercentage) -> LengthPercentage {
    match length {
        LengthPercentage::Px(n) => LengthPercentage::Px(n.max(0.0)),
        LengthPercentage::Percent(n) => LengthPercentage::Percent(n.max(0.0)),
        length => length,
    }
}

/// The value of one of the properties.
#[derive(Clone, Debug, PartialEq)]
pub enum BorderImageValue {
    Source(Image<Length>),
    Slice([EdgeSize<Length>; 4], bool),
    Width([EdgeSize<Length>; 4]),
    Outset([EdgeSize<Length>; 4]),
    Repeat([Filling; 2]),
}

impl BorderImageStyle {
    pub fn set(
        &mut self,
        value: &BorderImageValue,
        color: Color,
        length: &impl Fn(&Length) -> LengthPercentage,
    ) {
        let edges = |edges: &[EdgeSize<Length>; 4]| {
            edges.each_ref().map(|edge| match edge {
                EdgeSize::Auto => EdgeSize::Auto,
                EdgeSize::Number(n) => EdgeSize::Number(*n),
                EdgeSize::Length(own) => EdgeSize::Length(positive(length(own))),
            })
        };
        match value {
            BorderImageValue::Source(image) => self.source = image.map(color, length),
            BorderImageValue::Slice(slice, fills) => (self.slice, self.fills) = (edges(slice), *fills),
            BorderImageValue::Width(width) => self.width = edges(width),
            BorderImageValue::Outset(outset) => self.outset = edges(outset),
            BorderImageValue::Repeat(repeat) => self.repeat = *repeat,
        }
    }

    pub fn copy(&mut self, part: BorderImagePart, from: &Self) {
        match part {
            BorderImagePart::Source => self.source.clone_from(&from.source),
            BorderImagePart::Slice => {
                self.slice.clone_from(&from.slice);
                self.fills = from.fills;
            }
            BorderImagePart::Width => self.width.clone_from(&from.width),
            BorderImagePart::Outset => self.outset.clone_from(&from.outset),
            BorderImagePart::Repeat => self.repeat = from.repeat,
            BorderImagePart::All => self.clone_from(from),
        }
    }

    /// The same with all lengths changed.
    pub fn map_lengths(&mut self, change: &impl Fn(&LengthPercentage) -> LengthPercentage) {
        self.source = self.source.map(Color::BLACK, change);
        for edge in self.width.iter_mut().chain(&mut self.outset) {
            if let EdgeSize::Length(length) = edge {
                *length = change(length);
            }
        }
    }
}

/// Reads one to four values for the sides.
fn sides(
    cursor: &mut Cursor,
    read: impl Fn(&mut Cursor) -> Option<EdgeSize<Length>>,
) -> Option<[EdgeSize<Length>; 4]> {
    let mut found = vec![read(cursor)?];
    while found.len() < 4 {
        let mut ahead = *cursor;
        ahead.skip_whitespace();
        let Some(next) = read(&mut ahead) else { break };
        *cursor = ahead;
        found.push(next);
    }
    let pick = [0, 1, 2, 3].map(|side| match (side, found.len()) {
        (_, 1) => 0,
        (side, 2) => side % 2,
        (3, 3) => 1,
        (side, _) => side,
    });
    Some(pick.map(|at| found[at].clone()))
}

fn positive_number(cursor: &mut Cursor) -> Option<EdgeSize<Length>> {
    let mut ahead = *cursor;
    let is_calc = matches!(ahead.peek(), Some(Token::Function(_)));
    let found = number(&mut ahead)?;
    let found = if is_calc { found.max(0.0) } else { found };
    *cursor = ahead;
    (found >= 0.0).then_some(EdgeSize::Number(found))
}

fn slice(cursor: &mut Cursor) -> Option<BorderImageValue> {
    let mut fills = keyword(cursor, &[("fill", ())]).is_some();
    cursor.skip_whitespace();
    let edges = sides(cursor, |cursor| {
        positive_number(cursor).or_else(|| {
            let mut ahead = *cursor;
            let length = non_negative_length(&mut ahead)?;
            let is_percentage = match &length {
                Length::Percent(_) => true,
                Length::Calc(calc) => calc.has_percentage(),
                _ => false,
            };
            is_percentage.then(|| {
                *cursor = ahead;
                EdgeSize::Length(length)
            })
        })
    })?;
    if !fills {
        let mut ahead = *cursor;
        ahead.skip_whitespace();
        if keyword(&mut ahead, &[("fill", ())]).is_some() {
            (*cursor, fills) = (ahead, true);
        }
    }
    Some(BorderImageValue::Slice(edges, fills))
}

fn width(cursor: &mut Cursor) -> Option<BorderImageValue> {
    sides(cursor, |cursor| {
        keyword(cursor, &[("auto", EdgeSize::Auto)])
            .or_else(|| positive_number(cursor))
            .or_else(|| non_negative_length(cursor).map(EdgeSize::Length))
    })
    .map(BorderImageValue::Width)
}

fn outset(cursor: &mut Cursor) -> Option<BorderImageValue> {
    sides(cursor, |cursor| {
        positive_number(cursor).or_else(|| {
            let mut ahead = *cursor;
            let length = Length::without_percentages(&mut ahead)?;
            let is_negative = matches!(length, Length::Px(n) | Length::Em(n) | Length::Rem(n) if n < 0.0);
            (!is_negative).then(|| {
                *cursor = ahead;
                EdgeSize::Length(length)
            })
        })
    })
    .map(BorderImageValue::Outset)
}

fn repeat(cursor: &mut Cursor) -> Option<BorderImageValue> {
    let one = |cursor: &mut Cursor| {
        keyword(
            cursor,
            &[
                ("stretch", Filling::Stretch),
                ("repeat", Filling::Repeat),
                ("round", Filling::Round),
                ("space", Filling::Space),
            ],
        )
    };
    let across = one(cursor)?;
    let mut ahead = *cursor;
    ahead.skip_whitespace();
    let down = one(&mut ahead);
    if down.is_some() {
        *cursor = ahead;
    }
    Some(BorderImageValue::Repeat([across, down.unwrap_or(across)]))
}

pub fn longhand(cursor: &mut Cursor, part: BorderImagePart) -> Option<Value> {
    let value = match part {
        BorderImagePart::Source => BorderImageValue::Source(image(cursor)?),
        BorderImagePart::Slice => slice(cursor)?,
        BorderImagePart::Width => width(cursor)?,
        BorderImagePart::Outset => outset(cursor)?,
        BorderImagePart::Repeat => repeat(cursor)?,
        BorderImagePart::All => return None,
    };
    Some(Value::BorderImage(value.into()))
}

/// `border-image`: a picture, how to repeat it, and up to three lists of sizes
/// with slashes in between.
pub fn shorthand(mut cursor: Cursor) -> Option<Vec<(Longhand, Value)>> {
    let mut found: [Option<BorderImageValue>; 5] = Default::default();
    while !cursor.is_empty() {
        if found[0].is_none()
            && let Some(source) = image(&mut cursor)
        {
            found[0] = Some(BorderImageValue::Source(source));
        } else if found[4].is_none()
            && let Some(value) = repeat(&mut cursor)
        {
            found[4] = Some(value);
        } else if found[1].is_none()
            && let Some(value) = slice(&mut cursor)
        {
            found[1] = Some(value);
            cursor.skip_whitespace();
            if cursor.eat(&Token::Delim('/')) {
                cursor.skip_whitespace();
                found[2] = width(&mut cursor);
                cursor.skip_whitespace();
                if cursor.eat(&Token::Delim('/')) {
                    cursor.skip_whitespace();
                    found[3] = Some(outset(&mut cursor)?);
                } else if found[2].is_none() {
                    return None;
                }
            }
        } else {
            return None;
        }
        cursor.skip_whitespace();
    }
    if found.iter().all(Option::is_none) {
        return None;
    }
    let value = |value: Option<BorderImageValue>| {
        value.map_or(Value::Initial, |value| Value::BorderImage(Rc::new(value)))
    };
    let parts = BorderImagePart::ALL.map(Longhand::BorderImage);
    Some(parts.into_iter().zip(found.map(value)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::tokenize;

    fn read(css: &str) -> Option<Vec<(Longhand, Value)>> {
        shorthand(Cursor::new(&tokenize(css)))
    }

    #[test]
    fn shorthands_have_parts_in_any_order() {
        for css in [
            "none",
            "url(a) 1 2 3 4 fill",
            "fill 1 2% / auto round url(a)",
            "1 / / 2px",
            "stretch",
            "linear-gradient(red, blue) 30 / 1px 2% auto 4 / 0 space round",
        ] {
            assert!(read(css).is_some(), "{css}");
        }
        for css in ["", "1px", "1 /", "1 / 1 /", "url(a) url(b)", "-1", "1 / -1px", "1 / 1 / 1%", "1 round 2"]
        {
            assert!(read(css).is_none(), "{css}");
        }
    }
}
