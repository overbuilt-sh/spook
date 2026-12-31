//! Lines on text: <https://drafts.csswg.org/css-text-decor-4/>

use super::property::{Longhand, Value, color, keyword, length};
use super::{Color, LengthPercentage};
use crate::FontRequest;
use crate::syntax::Cursor;

/// Where lines go.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Lines {
    pub under: bool,
    pub over: bool,
    pub through: bool,
    /// Which are not drawn.
    pub blink: bool,
    pub spelling: bool,
    pub grammar: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LineStyle {
    #[default]
    Solid,
    Double,
    Dotted,
    Dashed,
    Wavy,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Thickness {
    #[default]
    Auto,
    FromFont,
    /// Percentages are of the font size.
    Length(LengthPercentage),
}

/// How far the ends of lines are moved, inwards if this is positive:
/// <https://drafts.csswg.org/css-text-decor-4/#text-decoration-inset-property>
#[derive(Clone, Debug, PartialEq)]
pub enum Inset {
    /// Enough to tell the lines of two elements next to each other apart.
    Auto,
    /// At the start and at the end. Percentages are of the length of the box.
    By([LengthPercentage; 2]),
}

impl Default for Inset {
    fn default() -> Self {
        Self::By([LengthPercentage::ZERO; 2])
    }
}

/// Where underlines go if there is no offset.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UnderlinePosition {
    #[default]
    Auto,
    FromFont,
    /// Below all letters.
    Under,
}

/// The side of vertical text that has the underline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnderlineSide {
    Left,
    Right,
}

/// The computed text of `text-underline-position`.
pub(crate) fn underline_position_text(position: UnderlinePosition, side: Option<UnderlineSide>) -> String {
    let position = match position {
        UnderlinePosition::Auto => None,
        UnderlinePosition::FromFont => Some("from-font"),
        UnderlinePosition::Under => Some("under"),
    };
    let side = side.map(|side| match side {
        UnderlineSide::Left => "left",
        UnderlineSide::Right => "right",
    });
    let words: Vec<&str> = position.into_iter().chain(side).collect();
    if words.is_empty() { "auto".to_owned() } else { words.join(" ") }
}

impl AppliedDecoration {
    /// Where underlines go in text whose letters stand on each other or lie on
    /// their side, and whether that is where overlines are otherwise. These
    /// change places with them then.
    /// <https://drafts.csswg.org/css-text-decor-4/#text-underline-position-property>
    pub fn beside(&self) -> (UnderlinePosition, bool) {
        let is_upright = self.font.vertical.is_some();
        match self.side {
            Some(side) => (UnderlinePosition::Under, side == UnderlineSide::Right),
            None if is_upright => {
                (UnderlinePosition::Under, matches!(self.font.language.name(), "ja" | "ko"))
            }
            None => (self.position, false),
        }
    }
}

/// The lines that an element asks for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextDecoration {
    pub lines: Lines,
    pub style: LineStyle,
    pub color: Option<Color>,
    pub thickness: Thickness,
    pub inset: Inset,
}

/// The same with all that they need to know about the element, for the text in
/// it: <https://drafts.csswg.org/css-text-decor/#decorating-box>
#[derive(Clone, Debug, PartialEq)]
pub struct AppliedDecoration {
    pub lines: Lines,
    pub style: LineStyle,
    pub color: Color,
    pub thickness: Thickness,
    /// How far underlines are below the baseline.
    pub offset: Option<LengthPercentage>,
    pub position: UnderlinePosition,
    pub side: Option<UnderlineSide>,
    /// Whether lines stop around letters that they would cross.
    pub skips_ink: bool,
    pub inset: Inset,
    pub font: FontRequest,
}

pub fn lines(cursor: &mut Cursor) -> Option<Value> {
    let words =
        [("none", (false, false)), ("spelling-error", (true, false)), ("grammar-error", (false, true))];
    if let Some((spelling, grammar)) = keyword(cursor, &words) {
        return Some(Value::DecorationLines(Lines { spelling, grammar, ..Lines::default() }));
    }
    let mut lines = Lines::default();
    let mut any = false;
    let words = [("underline", 0), ("overline", 1), ("line-through", 2), ("blink", 3)];
    while let Some(word) = keyword(cursor, &words) {
        let line = match word {
            0 => &mut lines.under,
            1 => &mut lines.over,
            2 => &mut lines.through,
            _ => &mut lines.blink,
        };
        if std::mem::replace(line, true) {
            return None;
        }
        any = true;
        cursor.skip_whitespace();
    }
    any.then_some(Value::DecorationLines(lines))
}

pub fn style(cursor: &mut Cursor) -> Option<Value> {
    let words = [
        ("solid", LineStyle::Solid),
        ("double", LineStyle::Double),
        ("dotted", LineStyle::Dotted),
        ("dashed", LineStyle::Dashed),
        ("wavy", LineStyle::Wavy),
    ];
    keyword(cursor, &words).map(Value::DecorationStyle)
}

/// A thickness or an offset.
pub fn thickness(cursor: &mut Cursor) -> Option<Value> {
    let words = [("auto", Value::Auto), ("from-font", Value::FromFont)];
    keyword(cursor, &words).or_else(|| length(cursor).map(Value::Length))
}

pub fn inset(cursor: &mut Cursor) -> Option<Value> {
    if keyword(cursor, &[("auto", ())]).is_some() {
        return Some(Value::Auto);
    }
    let start = length(cursor)?;
    cursor.skip_whitespace();
    let end = if cursor.is_empty() { start.clone() } else { length(cursor)? };
    Some(Value::Spacing([start, end]))
}

pub fn underline_position(cursor: &mut Cursor) -> Option<Value> {
    let mut position = None;
    let mut side = None;
    while !cursor.is_empty() {
        let words = [
            ("auto", UnderlinePosition::Auto),
            ("from-font", UnderlinePosition::FromFont),
            ("under", UnderlinePosition::Under),
        ];
        if let Some(found) = keyword(cursor, &words) {
            if position.replace(found).is_some() {
                return None;
            }
        } else {
            let sides = [("left", UnderlineSide::Left), ("right", UnderlineSide::Right)];
            if side.replace(keyword(cursor, &sides)?).is_some() {
                return None;
            }
        }
        cursor.skip_whitespace();
    }
    if side.is_some() && position == Some(UnderlinePosition::Auto) {
        return None;
    }
    Some(Value::UnderlinePosition(position.unwrap_or_default(), side))
}

/// The `text-decoration` shorthand.
pub fn text_decoration(mut cursor: Cursor) -> Option<Vec<(Longhand, Value)>> {
    let mut parts: [Option<Value>; 4] = Default::default();
    while !cursor.is_empty() {
        let readers = [lines, style, color, thickness];
        let (index, value) = readers.iter().enumerate().find_map(|(index, read)| {
            let mut ahead = cursor;
            let value = parts[index].is_none().then(|| read(&mut ahead)).flatten()?;
            cursor = ahead;
            Some((index, value))
        })?;
        parts[index] = Some(value);
        cursor.skip_whitespace();
    }
    let targets = [
        Longhand::DecorationLine,
        Longhand::DecorationStyle,
        Longhand::DecorationColor,
        Longhand::DecorationThickness,
    ];
    if parts.iter().all(Option::is_none) {
        return None;
    }
    Some(targets.into_iter().zip(parts.map(|part| part.unwrap_or(Value::Initial))).collect())
}
