//! Cutting content off after some lines:
//! <https://drafts.csswg.org/css-overflow-4/#line-clamp>

use super::property::{Longhand, Value, keyword};
use crate::syntax::{Cursor, Token, tokenize};
use std::rc::Rc;

/// What `line-clamp` and `-webkit-line-clamp` stand for.
pub const PARTS: [&str; 3] = ["max-lines", "block-ellipsis", "continue"];

/// The `continue` property.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Continue {
    #[default]
    Normal,
    /// Hides what does not fit.
    Collapse,
    /// Drops it, which is not different yet.
    Discard,
    /// The same, but only for the boxes that `-webkit-line-clamp` was made for.
    Legacy,
}

impl Continue {
    pub fn name(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Collapse => "collapse",
            Self::Discard => "discard",
            Self::Legacy => "-webkit-legacy",
        }
    }
}

/// How to cut off the content of a box.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LineClamp {
    pub lines: Option<u32>,
    /// Whether the height of the box counts too. It always does without a number.
    pub fits: bool,
    /// What ends the last line.
    pub ellipsis: Option<Rc<str>>,
    pub mode: Continue,
}

impl LineClamp {
    /// What `line-clamp` or, if it is `legacy`, `-webkit-line-clamp` is set to.
    pub fn read(text: &str, legacy: bool) -> Option<Self> {
        let mut clamp = Self::default();
        line_clamp(Cursor::new(&tokenize(text)), legacy)?.into_iter().for_each(|(_, value)| clamp.set(value));
        Some(clamp)
    }

    /// From the values of [`PARTS`].
    pub fn join(parts: &[String]) -> Option<Self> {
        let mut clamp = Self::default();
        for (parse, text) in [max_lines, block_ellipsis, continues].into_iter().zip(parts) {
            clamp.set(parse(&mut Cursor::new(&tokenize(text)))?);
        }
        Some(clamp)
    }

    fn set(&mut self, value: Value) {
        match value {
            Value::MaxLines(lines, fits) => (self.lines, self.fits) = (lines, fits),
            Value::BlockEllipsis(ellipsis) => self.ellipsis = ellipsis,
            Value::Continue(mode) => self.mode = mode,
            _ => {}
        }
    }

    /// The values of [`PARTS`].
    pub fn parts(&self) -> [String; 3] {
        [self.lines_text(), self.ellipsis_text(), self.mode.name().to_owned()]
    }

    /// What `max-lines` is.
    pub fn lines_text(&self) -> String {
        match self.lines {
            Some(lines) if self.fits => format!("{lines} auto"),
            Some(lines) => lines.to_string(),
            None => "auto".to_owned(),
        }
    }

    /// What `block-ellipsis` is.
    pub fn ellipsis_text(&self) -> String {
        match self.ellipsis.as_deref() {
            None => "no-ellipsis".to_owned(),
            Some("…") => "ellipsis".to_owned(),
            Some(text) => crate::cssom::quoted(text),
        }
    }

    /// What `line-clamp` is, or `-webkit-line-clamp` if it is `legacy`. That
    /// may have no way to say it.
    pub fn text(&self, legacy: bool) -> String {
        let ellipsis = self.ellipsis_text();
        if self.mode == Continue::Discard {
            return String::new();
        }
        if self.mode == Continue::Normal {
            let is_none = self.lines.is_none() && self.ellipsis.is_none();
            return if is_none { "none".to_owned() } else { String::new() };
        }
        if legacy {
            let is_plain = self.mode == Continue::Legacy && !self.fits && ellipsis == "ellipsis";
            return self.lines.filter(|_| is_plain).map_or_else(String::new, |lines| lines.to_string());
        }
        let mut text = self.lines_text();
        if ellipsis != "ellipsis" {
            text = format!("{text} {ellipsis}");
        }
        if self.mode == Continue::Legacy { format!("{text} -webkit-legacy") } else { text }
    }
}

pub fn max_lines(cursor: &mut Cursor) -> Option<Value> {
    let (mut lines, mut fits) = (None, false);
    while !cursor.is_empty() {
        if lines.is_none()
            && let Some(count) = count(cursor)
        {
            lines = Some(count);
        } else if !fits && keyword(cursor, &[("auto", ())]).is_some() {
            fits = true;
        } else {
            return None;
        }
        cursor.skip_whitespace();
    }
    (fits || lines.is_some()).then_some(Value::MaxLines(lines, fits))
}

fn count(cursor: &mut Cursor) -> Option<u32> {
    let Token::Number(n) = *cursor.peek()? else { return None };
    if n < 1.0 || n.fract() != 0.0 {
        return None;
    }
    cursor.next();
    Some(n as u32)
}

pub fn block_ellipsis(cursor: &mut Cursor) -> Option<Value> {
    if let Some(Token::String(text)) = cursor.peek() {
        cursor.next();
        return Some(Value::BlockEllipsis(Some(text.as_str().into())));
    }
    let words = [("ellipsis", Some("…".into())), ("no-ellipsis", None)];
    keyword(cursor, &words).map(Value::BlockEllipsis)
}

pub fn continues(cursor: &mut Cursor) -> Option<Value> {
    let words = [
        ("normal", Continue::Normal),
        ("collapse", Continue::Collapse),
        ("discard", Continue::Discard),
        ("-webkit-legacy", Continue::Legacy),
    ];
    keyword(cursor, &words).map(Value::Continue)
}

type Parsed = Option<Vec<(Longhand, Value)>>;

/// `line-clamp`, or `-webkit-line-clamp` if it is `legacy`.
pub fn line_clamp(mut cursor: Cursor, legacy: bool) -> Parsed {
    let (mut lines, mut fits) = (None, false);
    let mut ellipsis = Value::BlockEllipsis(Some("…".into()));
    let mut mode = if legacy { Continue::Legacy } else { Continue::Collapse };
    if keyword(&mut cursor, &[("none", ())]).is_some() {
        (ellipsis, mode) = (Value::BlockEllipsis(None), Continue::Normal);
    } else if legacy {
        lines = Some(count(&mut cursor)?);
    } else {
        let mut has_ellipsis = false;
        while !cursor.is_empty() {
            if mode == Continue::Legacy {
                return None;
            }
            if lines.is_none()
                && let Some(value) = count(&mut cursor)
            {
                lines = Some(value);
            } else if !fits && keyword(&mut cursor, &[("auto", ())]).is_some() {
                fits = true;
            } else if keyword(&mut cursor, &[("-webkit-legacy", ())]).is_some() {
                mode = Continue::Legacy;
            } else if !has_ellipsis && let Some(value) = block_ellipsis(&mut cursor) {
                (ellipsis, has_ellipsis) = (value, true);
            } else {
                return None;
            }
            cursor.skip_whitespace();
        }
        if lines.is_none() && !fits && !has_ellipsis {
            return None;
        }
    }
    cursor.is_empty().then(|| {
        vec![
            (Longhand::MaxLines, Value::MaxLines(lines, fits)),
            (Longhand::BlockEllipsis, ellipsis),
            (Longhand::Continue, Value::Continue(mode)),
        ]
    })
}
