//! Lines on text and emphasis marks: <https://drafts.csswg.org/css-text-decor-4/>

use super::property::{Longhand, Value, color, keyword, length};
use super::{Color, LengthPercentage};
use crate::FontRequest;
use crate::syntax::{Cursor, Token};
use std::rc::Rc;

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

/// Where underlines go if there is no offset.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UnderlineLine {
    #[default]
    Auto,
    FromFont,
    /// Below all letters.
    Under,
}

/// Which side of vertical text an underline is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnderlineSide {
    Left,
    Right,
}

/// `text-underline-position`, which can pick a side of vertical text as well
/// as the line's place.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UnderlinePosition {
    pub line: UnderlineLine,
    pub side: Option<UnderlineSide>,
}

/// What skips spaces along a line, and whether only at its ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkipSpaces {
    None,
    All,
    Ends { start: bool, end: bool },
}

impl Default for SkipSpaces {
    fn default() -> Self {
        Self::Ends { start: true, end: true }
    }
}

/// The shapes that emphasis marks can have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmphasisShape {
    Dot,
    Circle,
    DoubleCircle,
    Triangle,
    Sesame,
}

/// What an emphasis mark looks like. A shape without one says which it is by
/// the writing mode.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum EmphasisStyle {
    #[default]
    None,
    Shape {
        shape: Option<EmphasisShape>,
        open: bool,
    },
    Text(Rc<str>),
}

/// Where emphasis marks go around horizontal and vertical text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmphasisPosition {
    Auto,
    Over { left: bool },
    Under { left: bool },
}

impl Default for EmphasisPosition {
    fn default() -> Self {
        Self::Over { left: false }
    }
}

/// All that an element says about emphasis marks, shared until something
/// changes it.
#[derive(Clone, Debug, PartialEq)]
pub struct Emphasis {
    pub style: EmphasisStyle,
    pub color: Option<Color>,
    pub position: EmphasisPosition,
}

impl Default for Emphasis {
    fn default() -> Self {
        Self { style: EmphasisStyle::None, color: None, position: EmphasisPosition::default() }
    }
}

/// The lines that an element asks for.
#[derive(Clone, Debug, PartialEq)]
pub struct TextDecoration {
    pub lines: Lines,
    pub style: LineStyle,
    pub color: Option<Color>,
    pub thickness: Thickness,
    /// How far lines are trimmed from their two ends. `None` is `auto`.
    pub inset: Option<[LengthPercentage; 2]>,
}

impl Default for TextDecoration {
    fn default() -> Self {
        Self {
            lines: Lines::default(),
            style: LineStyle::default(),
            color: None,
            thickness: Thickness::default(),
            inset: Some([LengthPercentage::ZERO; 2]),
        }
    }
}

/// The same with all that they need to know about the element, for the text in
/// it: <https://drafts.csswg.org/css-text-decor/#decorating-box>
#[derive(Clone, Debug, PartialEq)]
pub struct AppliedDecoration {
    pub lines: Lines,
    pub style: LineStyle,
    pub color: Color,
    pub thickness: Thickness,
    pub inset: Option<[LengthPercentage; 2]>,
    /// How far underlines are below the baseline.
    pub offset: Option<LengthPercentage>,
    pub position: UnderlinePosition,
    /// Whether lines stop around letters that they would cross.
    pub skips_ink: bool,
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

/// A thickness of a line.
pub fn thickness(cursor: &mut Cursor) -> Option<Value> {
    let words = [("auto", Value::Auto), ("from-font", Value::FromFont)];
    keyword(cursor, &words).or_else(|| length(cursor).map(Value::Length))
}

/// How far an underline is moved from its place.
pub fn underline_offset(cursor: &mut Cursor) -> Option<Value> {
    let words = [("auto", Value::Auto)];
    keyword(cursor, &words).or_else(|| length(cursor).map(Value::Length))
}

pub fn underline_position(cursor: &mut Cursor) -> Option<Value> {
    let mut position = UnderlinePosition::default();
    let mut auto = false;
    let mut line = false;
    let mut side = false;
    while !cursor.is_empty() {
        if keyword(cursor, &[("auto", ())]).is_some() {
            if auto || line || side {
                return None;
            }
            auto = true;
        } else if let Some(found) =
            keyword(cursor, &[("from-font", UnderlineLine::FromFont), ("under", UnderlineLine::Under)])
        {
            if auto || line {
                return None;
            }
            position.line = found;
            line = true;
        } else {
            let found = keyword(cursor, &[("left", UnderlineSide::Left), ("right", UnderlineSide::Right)])?;
            if auto || side {
                return None;
            }
            position.side = Some(found);
            side = true;
        }
        cursor.skip_whitespace();
    }
    (auto || line || side).then_some(Value::UnderlinePosition(position))
}

pub fn skip_spaces(cursor: &mut Cursor) -> Option<Value> {
    let words = [("none", SkipSpaces::None), ("all", SkipSpaces::All)];
    if let Some(value) = keyword(cursor, &words) {
        return Some(Value::SkipSpaces(value));
    }
    let (mut start, mut end) = (false, false);
    while !cursor.is_empty() {
        let word = keyword(cursor, &[("start", 0), ("end", 1)])?;
        let slot = if word == 0 { &mut start } else { &mut end };
        if std::mem::replace(slot, true) {
            return None;
        }
        cursor.skip_whitespace();
    }
    (start || end).then_some(Value::SkipSpaces(SkipSpaces::Ends { start, end }))
}

/// `text-decoration-inset`: `auto` or one or two lengths.
pub fn inset(cursor: &mut Cursor) -> Option<Value> {
    if keyword(cursor, &[("auto", ())]).is_some() {
        return Some(Value::DecorationInset(None));
    }
    let first = length(cursor)?;
    cursor.skip_whitespace();
    let second = if cursor.is_empty() { first.clone() } else { length(cursor)? };
    Some(Value::DecorationInset(Some([first, second])))
}

pub fn emphasis_style(cursor: &mut Cursor) -> Option<Value> {
    if keyword(cursor, &[("none", ())]).is_some() {
        return Some(Value::EmphasisStyle(EmphasisStyle::None));
    }
    if let Some(Token::String(text)) = cursor.peek().cloned() {
        cursor.next();
        return Some(Value::EmphasisStyle(EmphasisStyle::Text(text.into())));
    }
    let (mut open, mut shape) = (None, None);
    loop {
        if let Some(value) = keyword(cursor, &[("filled", false), ("open", true)]) {
            if open.replace(value).is_some() {
                return None;
            }
        } else if let Some(value) = keyword(
            cursor,
            &[
                ("dot", EmphasisShape::Dot),
                ("circle", EmphasisShape::Circle),
                ("double-circle", EmphasisShape::DoubleCircle),
                ("triangle", EmphasisShape::Triangle),
                ("sesame", EmphasisShape::Sesame),
            ],
        ) {
            if shape.replace(value).is_some() {
                return None;
            }
        } else {
            break;
        }
        cursor.skip_whitespace();
    }
    if open.is_none() && shape.is_none() {
        return None;
    }
    Some(Value::EmphasisStyle(EmphasisStyle::Shape { shape, open: open.unwrap_or(false) }))
}

pub fn emphasis_position(cursor: &mut Cursor) -> Option<Value> {
    if keyword(cursor, &[("auto", EmphasisPosition::Auto)]).is_some() {
        cursor.skip_whitespace();
        return cursor.is_empty().then_some(Value::EmphasisPosition(EmphasisPosition::Auto));
    }
    let (mut over, mut left) = (None, None);
    while !cursor.is_empty() {
        if let Some(value) = keyword(cursor, &[("over", true), ("under", false)]) {
            if over.replace(value).is_some() {
                return None;
            }
        } else {
            let value = keyword(cursor, &[("left", true), ("right", false)])?;
            if left.replace(value).is_some() {
                return None;
            }
        }
        cursor.skip_whitespace();
    }
    Some(Value::EmphasisPosition(match over? {
        true => EmphasisPosition::Over { left: left.unwrap_or(false) },
        false => EmphasisPosition::Under { left: left.unwrap_or(false) },
    }))
}

/// The `text-emphasis` shorthand.
pub fn emphasis(mut cursor: Cursor) -> Option<Vec<(Longhand, Value)>> {
    let (mut style, mut own_color) = (None, None);
    while !cursor.is_empty() {
        if style.is_none() {
            let mut ahead = cursor;
            if let Some(value) = emphasis_style(&mut ahead) {
                cursor = ahead;
                cursor.skip_whitespace();
                style = Some(value);
                continue;
            }
        }
        if own_color.is_none() {
            let mut ahead = cursor;
            if let Some(value) = color(&mut ahead) {
                cursor = ahead;
                cursor.skip_whitespace();
                own_color = Some(value);
                continue;
            }
        }
        return None;
    }
    if style.is_none() && own_color.is_none() {
        return None;
    }
    Some(vec![
        (Longhand::EmphasisStyle, style.unwrap_or(Value::Initial)),
        (Longhand::EmphasisColor, own_color.unwrap_or(Value::Initial)),
    ])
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

/// The words of an underline's position, as short as they can be.
pub fn underline_position_text(position: UnderlinePosition) -> String {
    let line = match position.line {
        UnderlineLine::Auto => "auto",
        UnderlineLine::FromFont => "from-font",
        UnderlineLine::Under => "under",
    };
    let side = match position.side {
        Some(UnderlineSide::Left) => Some("left"),
        Some(UnderlineSide::Right) => Some("right"),
        None => None,
    };
    match (position.line, side) {
        (UnderlineLine::Auto, None) => "auto".to_owned(),
        (_, None) => line.to_owned(),
        (UnderlineLine::Auto, Some(side)) => side.to_owned(),
        (_, Some(side)) => format!("{line} {side}"),
    }
}

pub fn skip_spaces_text(spaces: SkipSpaces) -> String {
    match spaces {
        SkipSpaces::None => "none".to_owned(),
        SkipSpaces::All => "all".to_owned(),
        SkipSpaces::Ends { start: true, end: true } => "start end".to_owned(),
        SkipSpaces::Ends { start: true, end: false } => "start".to_owned(),
        SkipSpaces::Ends { start: false, end: true } => "end".to_owned(),
        SkipSpaces::Ends { start: false, end: false } => "none".to_owned(),
    }
}

pub fn emphasis_position_text(position: EmphasisPosition) -> String {
    match position {
        EmphasisPosition::Auto => "auto".to_owned(),
        EmphasisPosition::Over { left: false } => "over".to_owned(),
        EmphasisPosition::Over { left: true } => "over left".to_owned(),
        EmphasisPosition::Under { left: false } => "under".to_owned(),
        EmphasisPosition::Under { left: true } => "under left".to_owned(),
    }
}

pub fn emphasis_shape_name(shape: EmphasisShape) -> &'static str {
    match shape {
        EmphasisShape::Dot => "dot",
        EmphasisShape::Circle => "circle",
        EmphasisShape::DoubleCircle => "double-circle",
        EmphasisShape::Triangle => "triangle",
        EmphasisShape::Sesame => "sesame",
    }
}

/// The lines of a decoration in the order they are written.
pub fn line_words(lines: Lines) -> Vec<&'static str> {
    let mut words = Vec::new();
    for (on, name) in [
        (lines.under, "underline"),
        (lines.over, "overline"),
        (lines.through, "line-through"),
        (lines.blink, "blink"),
        (lines.spelling, "spelling-error"),
        (lines.grammar, "grammar-error"),
    ] {
        if on {
            words.push(name);
        }
    }
    words
}

pub fn style_name(style: LineStyle) -> &'static str {
    match style {
        LineStyle::Solid => "solid",
        LineStyle::Double => "double",
        LineStyle::Dotted => "dotted",
        LineStyle::Dashed => "dashed",
        LineStyle::Wavy => "wavy",
    }
}

/// The `text-decoration` shorthand as it was written, put in canonical order.
pub fn specified_text(tokens: &[Token]) -> Option<String> {
    let mut cursor = Cursor::new(tokens);
    let (mut any, mut own_lines) = (false, None);
    let (mut own_thickness, mut own_style, mut own_color) = (None, None, None);
    while !cursor.is_empty() {
        cursor.skip_whitespace();
        if cursor.is_empty() {
            break;
        }
        let before = cursor.tokens().len();
        let mut ahead = cursor;
        if own_lines.is_none()
            && let Some(Value::DecorationLines(found)) = lines(&mut ahead)
        {
            own_lines = Some(found);
            cursor = ahead;
            cursor.skip_whitespace();
            any = true;
            continue;
        }
        let mut ahead = cursor;
        if own_thickness.is_none() && thickness(&mut ahead).is_some() {
            let used = &cursor.tokens()[..before - ahead.tokens().len()];
            let raw = crate::cssom::write_tokens(used);
            own_thickness = Some(if raw == "auto" { String::new() } else { length_token(&raw) });
            cursor = ahead;
            cursor.skip_whitespace();
            any = true;
            continue;
        }
        let mut ahead = cursor;
        if own_style.is_none()
            && let Some(Value::DecorationStyle(found)) = style(&mut ahead)
        {
            own_style = Some(found);
            cursor = ahead;
            cursor.skip_whitespace();
            any = true;
            continue;
        }
        let mut ahead = cursor;
        if own_color.is_none()
            && let Some(found) = color(&mut ahead)
        {
            let used = &cursor.tokens()[..before - ahead.tokens().len()];
            let raw = crate::cssom::write_tokens(used);
            own_color = match found {
                Value::CurrentColor => Some(String::new()),
                _ => Some(raw),
            };
            cursor = ahead;
            cursor.skip_whitespace();
            any = true;
            continue;
        }
        return None;
    }
    if !any {
        return None;
    }
    let mut words: Vec<String> = Vec::new();
    if let Some(lines) = own_lines {
        words.extend(line_words(lines).into_iter().map(str::to_owned));
    }
    if let Some(text) = own_thickness.filter(|text| !text.is_empty()) {
        words.push(text);
    }
    if let Some(chosen) = own_style
        && chosen != LineStyle::Solid
    {
        words.push(style_name(chosen).to_owned());
    }
    if let Some(text) = own_color.filter(|text| !text.is_empty()) {
        words.push(text);
    }
    if words.is_empty() { Some("none".to_owned()) } else { Some(words.join(" ")) }
}

/// A single length component, with zero written as a length.
fn length_token(raw: &str) -> String {
    if raw == "0" || raw == "-0" { "0px".to_owned() } else { raw.to_owned() }
}

/// `text-decoration-inset` as it was written, with one value if both agree.
pub fn inset_text(tokens: &[Token]) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    let mut part: Vec<Token> = Vec::new();
    let mut depth = 0usize;
    let flush = |part: &mut Vec<Token>, parts: &mut Vec<String>| {
        if part.is_empty() {
            return true;
        }
        let raw = crate::cssom::write_tokens(part);
        if raw == "auto" {
            if parts.is_empty() {
                parts.push(raw);
            } else {
                return false;
            }
        } else {
            parts.push(length_token(&raw));
        }
        part.clear();
        true
    };
    for token in tokens {
        match token {
            Token::Function(_) | Token::OpenParen | Token::OpenSquare | Token::OpenCurly => {
                depth += 1;
                part.push(token.clone());
            }
            Token::CloseParen | Token::CloseSquare | Token::CloseCurly => {
                depth = depth.saturating_sub(1);
                part.push(token.clone());
            }
            Token::Whitespace if depth == 0 => {
                if !flush(&mut part, &mut parts) {
                    return None;
                }
            }
            token => part.push(token.clone()),
        }
    }
    if !flush(&mut part, &mut parts) || parts.is_empty() || parts.len() > 2 {
        return None;
    }
    if parts.first() == Some(&"auto".to_owned()) && parts.len() > 1 {
        return None;
    }
    if parts.len() == 2 && parts[0] == parts[1] {
        parts.truncate(1);
    }
    Some(parts.join(" "))
}
