//! Cutting content off after some lines:
//! <https://drafts.csswg.org/css-overflow-4/#line-clamp>

use super::property::{Longhand, Value, keyword};
use crate::syntax::{Cursor, Token};
use std::rc::Rc;

/// The `continue` property.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Continue {
    #[default]
    Auto,
    /// Drops what does not fit.
    Collapse,
    /// The same, but only for the boxes that `-webkit-line-clamp` was made for.
    Legacy,
}

/// How to cut off the content of a box.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LineClamp {
    /// Without a number it is up to the height of the box.
    pub lines: Option<u32>,
    /// What ends the last line.
    pub ellipsis: Option<Rc<str>>,
    pub mode: Continue,
}

pub fn max_lines(cursor: &mut Cursor) -> Option<Value> {
    if keyword(cursor, &[("none", ())]).is_some() {
        return Some(Value::MaxLines(None));
    }
    let Token::Number(n) = *cursor.peek()? else { return None };
    if n < 1.0 || n.fract() != 0.0 {
        return None;
    }
    cursor.next();
    Some(Value::MaxLines(Some(n as u32)))
}

pub fn block_ellipsis(cursor: &mut Cursor) -> Option<Value> {
    if let Some(Token::String(text)) = cursor.peek() {
        cursor.next();
        return Some(Value::BlockEllipsis(Some(text.as_str().into())));
    }
    let dots = || Some("…".into());
    let words = [("auto", dots()), ("ellipsis", dots()), ("no-ellipsis", None), ("none", None)];
    keyword(cursor, &words).map(Value::BlockEllipsis)
}

pub fn continues(cursor: &mut Cursor) -> Option<Value> {
    let words = [
        ("auto", Continue::Auto),
        ("collapse", Continue::Collapse),
        ("discard", Continue::Collapse),
        ("-webkit-legacy", Continue::Legacy),
    ];
    keyword(cursor, &words).map(Value::Continue)
}

type Parsed = Option<Vec<(Longhand, Value)>>;

/// `line-clamp`, or `-webkit-line-clamp` if it is `legacy`.
pub fn line_clamp(mut cursor: Cursor, legacy: bool) -> Parsed {
    let mut lines = Value::MaxLines(None);
    let mut ellipsis = Value::BlockEllipsis(Some("…".into()));
    let mut mode = if legacy { Continue::Legacy } else { Continue::Collapse };
    if keyword(&mut cursor, &[("none", ())]).is_some() {
        (ellipsis, mode) = (Value::BlockEllipsis(None), Continue::Auto);
    } else if legacy {
        lines = max_lines(&mut cursor)?;
    } else {
        let (mut has_lines, mut has_ellipsis) = (false, false);
        while !cursor.is_empty() {
            if !has_lines && let Some(value) = max_lines(&mut cursor) {
                (lines, has_lines) = (value, true);
            } else if keyword(&mut cursor, &[("-webkit-legacy", ())]).is_some() {
                mode = Continue::Legacy;
            } else if !has_ellipsis && let Some(value) = block_ellipsis(&mut cursor) {
                (ellipsis, has_ellipsis) = (value, true);
            } else {
                return None;
            }
            cursor.skip_whitespace();
        }
        if !has_lines && !has_ellipsis {
            return None;
        }
    }
    cursor.is_empty().then(|| {
        vec![
            (Longhand::MaxLines, lines),
            (Longhand::BlockEllipsis, ellipsis),
            (Longhand::Continue, Value::Continue(mode)),
        ]
    })
}
