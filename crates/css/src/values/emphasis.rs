//! Per-character marks: <https://drafts.csswg.org/css-text-decor/#emphasis-marks>

use super::property::{Longhand, Value, keyword, single};
use crate::syntax::{Cursor, Token};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Dot,
    Circle,
    DoubleCircle,
    Triangle,
    Sesame,
}

impl Shape {
    pub fn name(self) -> &'static str {
        match self {
            Self::Dot => "dot",
            Self::Circle => "circle",
            Self::DoubleCircle => "double-circle",
            Self::Triangle => "triangle",
            Self::Sesame => "sesame",
        }
    }

    fn marks(self) -> [&'static str; 2] {
        match self {
            Self::Dot => ["•", "◦"],
            Self::Circle => ["●", "○"],
            Self::DoubleCircle => ["◉", "◎"],
            Self::Triangle => ["▲", "△"],
            Self::Sesame => ["﹅", "﹆"],
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Style {
    #[default]
    None,
    /// A missing shape is resolved before inheritance, in the writing mode
    /// of the element that specified the fill.
    Keyword {
        open: bool,
        shape: Option<Shape>,
    },
    String(Rc<str>),
}

impl Style {
    pub(crate) fn computed(&self, vertical: bool) -> Self {
        match self {
            Self::Keyword { open, shape: None } => {
                let shape = if vertical { Shape::Sesame } else { Shape::Circle };
                Self::Keyword { open: *open, shape: Some(shape) }
            }
            other => other.clone(),
        }
    }

    /// The mark to shape, before truncating a custom string to one grapheme.
    pub fn mark(&self) -> Option<&str> {
        match self {
            Self::Keyword { open, shape: Some(shape) } => Some(shape.marks()[usize::from(*open)]),
            Self::String(text) => Some(text),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Position {
    #[default]
    Auto,
    Sides {
        under: bool,
        left: bool,
    },
}

impl Position {
    pub fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Sides { under: false, left: false } => "over",
            Self::Sides { under: true, left: false } => "under",
            Self::Sides { under: false, left: true } => "over left",
            Self::Sides { under: true, left: true } => "under left",
        }
    }
}

pub(crate) fn position(cursor: &mut Cursor) -> Option<Position> {
    if keyword(cursor, &[("auto", ())]).is_some() {
        return Some(Position::Auto);
    }
    let sides = [("right", false), ("left", true)];
    let left = keyword(cursor, &sides);
    cursor.skip_whitespace();
    let under = keyword(cursor, &[("over", false), ("under", true)])?;
    cursor.skip_whitespace();
    let left = left.or_else(|| keyword(cursor, &sides)).unwrap_or(false);
    Some(Position::Sides { under, left })
}

pub(crate) fn style(cursor: &mut Cursor) -> Option<Style> {
    if let Some(Token::String(text)) = cursor.peek() {
        cursor.next();
        return Some(Style::String(text.as_str().into()));
    }
    if keyword(cursor, &[("none", ())]).is_some() {
        return Some(Style::None);
    }
    let fills = [("filled", false), ("open", true)];
    let shapes = [Shape::Dot, Shape::Circle, Shape::DoubleCircle, Shape::Triangle, Shape::Sesame];
    let open = keyword(cursor, &fills);
    cursor.skip_whitespace();
    let shape = keyword(cursor, &shapes.map(|shape| (shape.name(), shape)));
    if open.is_none() && shape.is_none() {
        return None;
    }
    cursor.skip_whitespace();
    let open = open.or_else(|| keyword(cursor, &fills)).unwrap_or(false);
    Some(Style::Keyword { open, shape })
}

/// Separate the style and the color, retaining the original color tokens for
/// CSSOM. A color is one component value, even when it is a function.
pub(crate) fn parts(mut cursor: Cursor<'_>) -> Option<(Style, Cursor<'_>)> {
    if let Some(mark) = style(&mut cursor) {
        cursor.skip_whitespace();
        return Some((mark, cursor));
    }
    let all = cursor.tokens();
    if matches!(cursor.next()?, Token::Function(_)) {
        cursor.block(&Token::CloseParen);
    }
    let color = Cursor::new(&all[..all.len() - cursor.tokens().len()]);
    cursor.skip_whitespace();
    let mark = if cursor.is_empty() { Style::None } else { style(&mut cursor)? };
    cursor.skip_whitespace();
    cursor.is_empty().then_some((mark, color))
}

pub(super) fn shorthand(cursor: Cursor) -> Option<[Value; 2]> {
    let (mark, color) = parts(cursor)?;
    let color = if color.is_empty() { Value::CurrentColor } else { single(color, Longhand::EmphasisColor)? };
    Some([Value::EmphasisStyle(mark), color])
}
