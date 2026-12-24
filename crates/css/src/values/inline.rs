//! How what is on a line is aligned, and what is trimmed from its edges:
//! <https://drafts.csswg.org/css-inline-3/>

use super::property::{Longhand, Value, keyword, length, number};
use super::{Length, LengthPercentage};
use crate::syntax::{Cursor, Token};

/// How a box is aligned on a line, or the content of a cell.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VerticalAlign {
    pub source: BaselineSource,
    pub line: Baseline,
    pub shift: Shift<LengthPercentage>,
}

impl VerticalAlign {
    /// Whether a box is where the baseline puts it.
    pub fn is_plain(&self) -> bool {
        self.line == Baseline::Own && self.shift.is_none()
    }

    /// How much of the room in a cell of a table is above its content, unless
    /// that is up to the baseline of its row.
    pub fn in_cell(&self) -> Option<f32> {
        match (&self.shift, self.line) {
            (Shift::Top, _) => Some(0.0),
            (Shift::Bottom, _) => Some(1.0),
            (Shift::Center, _) | (_, Baseline::Middle) => Some(0.5),
            _ => None,
        }
    }
}

/// Which line of a box counts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BaselineSource {
    #[default]
    Auto,
    First,
    Last,
}

/// The lines in a font that others can be aligned to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Baseline {
    /// What `dominant-baseline` of the box around it says.
    #[default]
    Own,
    TextBottom,
    Alphabetic,
    Ideographic,
    Middle,
    Central,
    Mathematical,
    Hanging,
    TextTop,
}

/// How far a box is moved from its baseline, upwards.
#[derive(Clone, Debug, PartialEq)]
pub enum Shift<L> {
    /// Percentages are of the line height.
    By(L),
    Sub,
    Super,
    Top,
    Center,
    Bottom,
}

impl Default for Shift<LengthPercentage> {
    fn default() -> Self {
        Self::By(LengthPercentage::ZERO)
    }
}

impl Shift<LengthPercentage> {
    fn is_none(&self) -> bool {
        matches!(self, Self::By(length) if *length == LengthPercentage::ZERO)
    }
}

/// How deep a dropped initial letter sinks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InitialLetterSink {
    Drop,
    Raise,
    Lines(u32),
}

/// `initial-letter`, which makes a dropped or raised first letter.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum InitialLetter {
    #[default]
    Normal,
    Size {
        size: f32,
        sink: Option<InitialLetterSink>,
    },
}

/// Where the text of a line starts or ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextEdge {
    Text,
    Ideographic,
    IdeographicInk,
    Cap,
    Ex,
    Alphabetic,
}

const SOURCES: [(&str, BaselineSource); 3] =
    [("auto", BaselineSource::Auto), ("first", BaselineSource::First), ("last", BaselineSource::Last)];

/// The names of baselines. SVG has more for some.
const BASELINES: [(&str, Baseline); 13] = [
    ("baseline", Baseline::Own),
    ("text-bottom", Baseline::TextBottom),
    ("alphabetic", Baseline::Alphabetic),
    ("ideographic", Baseline::Ideographic),
    ("middle", Baseline::Middle),
    ("central", Baseline::Central),
    ("mathematical", Baseline::Mathematical),
    ("hanging", Baseline::Hanging),
    ("text-top", Baseline::TextTop),
    ("before-edge", Baseline::TextTop),
    ("text-before-edge", Baseline::TextTop),
    ("after-edge", Baseline::TextBottom),
    ("text-after-edge", Baseline::TextBottom),
];

const SHIFTS: [(&str, Shift<Length>); 5] = [
    ("sub", Shift::Sub),
    ("super", Shift::Super),
    ("top", Shift::Top),
    ("center", Shift::Center),
    ("bottom", Shift::Bottom),
];

const TRIMS: [(&str, [bool; 2]); 4] = [
    ("none", [false, false]),
    ("trim-start", [true, false]),
    ("trim-end", [false, true]),
    ("trim-both", [true, true]),
];

/// The first four can be at the end too.
const EDGES: [(&str, TextEdge); 6] = [
    ("text", TextEdge::Text),
    ("ideographic", TextEdge::Ideographic),
    ("ideographic-ink", TextEdge::IdeographicInk),
    ("alphabetic", TextEdge::Alphabetic),
    ("cap", TextEdge::Cap),
    ("ex", TextEdge::Ex),
];

fn name_of<T: PartialEq>(names: &[(&'static str, T)], value: &T) -> &'static str {
    names.iter().find(|(_, known)| known == value).map_or("", |(name, _)| name)
}

impl Baseline {
    /// By the name that `dominant-baseline` gives it.
    pub fn named(name: &str) -> Self {
        BASELINES.iter().find(|(known, _)| *known == name).map_or(Self::Own, |(_, line)| *line)
    }
}

fn shift(cursor: &mut Cursor) -> Option<Value> {
    if let Some(shift) = keyword(cursor, &SHIFTS) {
        return Some(Value::BaselineShift(shift));
    }
    length(cursor).map(|by| Value::BaselineShift(Shift::By(by)))
}

fn edges(cursor: &mut Cursor) -> Option<[TextEdge; 2]> {
    let start = keyword(cursor, &EDGES)?;
    cursor.skip_whitespace();
    if let Some(end) = keyword(cursor, &EDGES[..4]) {
        return (start != TextEdge::Alphabetic || end == start).then_some([start, end]);
    }
    Some(match start {
        TextEdge::Cap | TextEdge::Ex => [start, TextEdge::Text],
        TextEdge::Alphabetic => [TextEdge::Text, start],
        edge => [edge; 2],
    })
}

pub(super) fn parse(cursor: &mut Cursor, property: Longhand) -> Option<Value> {
    match property {
        Longhand::BaselineSource => keyword(cursor, &SOURCES).map(Value::BaselineSource),
        Longhand::AlignmentBaseline => keyword(cursor, &BASELINES).map(Value::Baseline),
        Longhand::BaselineShift => {
            // The initial value in SVG 1.1.
            let none = keyword(cursor, &[("baseline", Value::Initial)]);
            none.or_else(|| shift(cursor))
        }
        Longhand::TextBoxTrim => keyword(cursor, &TRIMS).map(Value::TextBoxTrim),
        Longhand::InitialLetter => initial_letter(cursor).map(Value::InitialLetter),
        _ => {
            let auto = keyword(cursor, &[("auto", Value::TextBoxEdge(None))]);
            auto.or_else(|| edges(cursor).map(|edges| Value::TextBoxEdge(Some(edges))))
        }
    }
}

fn initial_letter(cursor: &mut Cursor) -> Option<InitialLetter> {
    if keyword(cursor, &[("normal", ())]).is_some() {
        return Some(InitialLetter::Normal);
    }
    let mut sink = None;
    if let Some(found) =
        keyword(cursor, &[("drop", InitialLetterSink::Drop), ("raise", InitialLetterSink::Raise)])
    {
        sink = Some(found);
        cursor.skip_whitespace();
    }
    let size = number(cursor)?;
    if size.is_nan() || size < 1.0 {
        return None;
    }
    if sink.is_some() {
        return Some(InitialLetter::Size { size, sink });
    }
    cursor.skip_whitespace();
    if cursor.is_empty() {
        return Some(InitialLetter::Size { size, sink: None });
    }
    if let Some(found) =
        keyword(cursor, &[("drop", InitialLetterSink::Drop), ("raise", InitialLetterSink::Raise)])
    {
        return Some(InitialLetter::Size { size, sink: Some(found) });
    }
    let plain = matches!(cursor.peek(), Some(Token::Number(_)));
    let lines = number(cursor)?;
    if lines.is_nan() || lines < 1.0 || (plain && lines.fract() != 0.0) {
        return None;
    }
    let lines = lines.round();
    if lines > 1_000_000.0 {
        return None;
    }
    Some(InitialLetter::Size { size, sink: Some(InitialLetterSink::Lines(lines as u32)) })
}

/// Splits tokens into their top-level words, keeping functions whole.
fn top_level_words(tokens: &[Token]) -> Vec<&[Token]> {
    let mut words = Vec::new();
    let (mut start, mut depth) = (0usize, 0usize);
    for (index, token) in tokens.iter().enumerate() {
        match token {
            Token::Function(_) | Token::OpenParen | Token::OpenSquare | Token::OpenCurly => depth += 1,
            Token::CloseParen | Token::CloseSquare | Token::CloseCurly => depth = depth.saturating_sub(1),
            Token::Whitespace if depth == 0 => {
                if index > start {
                    words.push(&tokens[start..index]);
                }
                start = index + 1;
            }
            _ => {}
        }
    }
    if start < tokens.len() {
        words.push(&tokens[start..]);
    }
    words
}

/// `initial-letter` as it was written, with the size first and its sink after.
pub fn initial_letter_text(tokens: &[Token]) -> Option<String> {
    let words = top_level_words(tokens);
    let text = |word: &[Token]| crate::cssom::write_tokens(word);
    match words[..] {
        [one] => {
            let word = text(one);
            (word == "normal" || !matches!(one, [Token::Ident(_)])).then_some(word)
        }
        [first, second] => {
            let (first, second) = (text(first), text(second));
            let is_sink = |word: &str| word == "drop" || word == "raise";
            match (is_sink(&first), is_sink(&second)) {
                (true, false) => Some(format!("{second} {first}")),
                (false, _) => Some(format!("{first} {second}")),
                _ => None,
            }
        }
        _ => None,
    }
}

/// `vertical-align`, whose three parts come in any order.
pub(super) fn vertical_align(mut cursor: Cursor) -> Option<[Value; 3]> {
    let (mut source, mut line, mut moved) = (None, None, None);
    while !cursor.is_empty() {
        if let Some(value) = keyword(&mut cursor, &SOURCES[1..]).filter(|_| source.is_none()) {
            source = Some(Value::BaselineSource(value));
        } else if let Some(value) = keyword(&mut cursor, &BASELINES[..9]).filter(|_| line.is_none()) {
            line = Some(Value::Baseline(value));
        } else {
            moved = Some(shift(&mut cursor).filter(|_| moved.is_none())?);
        }
        cursor.skip_whitespace();
    }
    let is_empty = source.is_none() && line.is_none() && moved.is_none();
    (!is_empty).then(|| [source, line, moved].map(|value| value.unwrap_or(Value::Initial)))
}

/// `text-box`, which sets what to trim and up to where.
pub(super) fn text_box(mut cursor: Cursor) -> Option<[Value; 2]> {
    if keyword(&mut cursor, &[("normal", ())]).is_some() {
        cursor.skip_whitespace();
        return cursor.is_empty().then_some([Value::TextBoxTrim([false; 2]), Value::TextBoxEdge(None)]);
    }
    let (mut trim, mut edge) = (None, None);
    while !cursor.is_empty() {
        if let Some(value) = keyword(&mut cursor, &TRIMS).filter(|_| trim.is_none()) {
            trim = Some(value);
        } else {
            edge = Some(parse(&mut cursor, Longhand::TextBoxEdge).filter(|_| edge.is_none())?);
        }
        cursor.skip_whitespace();
    }
    if trim.is_none() && edge.is_none() {
        return None;
    }
    Some([Value::TextBoxTrim(trim.unwrap_or([true; 2])), edge.unwrap_or(Value::TextBoxEdge(None))])
}

/// Values as text, as short as they can be.
pub mod write {
    use super::*;

    pub fn source(value: BaselineSource) -> &'static str {
        name_of(&SOURCES, &value)
    }

    pub fn baseline(value: Baseline) -> &'static str {
        name_of(&BASELINES, &value)
    }

    pub fn shift<L: PartialEq + Clone>(value: &Shift<L>, length: impl Fn(&L) -> String) -> String {
        let word = match value {
            Shift::By(by) => return length(by),
            Shift::Sub => "sub",
            Shift::Super => "super",
            Shift::Top => "top",
            Shift::Center => "center",
            Shift::Bottom => "bottom",
        };
        word.to_owned()
    }

    pub fn trim(value: [bool; 2]) -> &'static str {
        name_of(&TRIMS, &value)
    }

    pub fn edges(value: Option<[TextEdge; 2]>) -> String {
        let name = |edge| name_of(&EDGES, &edge);
        match value {
            None => "auto".to_owned(),
            Some([TextEdge::Text, TextEdge::Alphabetic]) => "alphabetic".to_owned(),
            Some([start @ (TextEdge::Cap | TextEdge::Ex), TextEdge::Text]) => name(start).to_owned(),
            Some([start, end]) if start == end => name(start).to_owned(),
            Some([start, end]) => format!("{} {}", name(start), name(end)),
        }
    }

    /// `text-box` from its parts.
    pub fn text_box(value: [bool; 2], edge: Option<[TextEdge; 2]>) -> String {
        match (value, edge) {
            ([false, false], None) => "normal".to_owned(),
            (value, None) => trim(value).to_owned(),
            ([true, true], edge) => edges(edge),
            (value, edge) => format!("{} {}", trim(value), edges(edge)),
        }
    }

    /// `vertical-align` from its parts, of which `shift` is empty for none.
    pub fn vertical_align(source: &str, line: &str, shift: &str) -> String {
        let is_set = |word: &&str| !matches!(*word, "" | "auto" | "baseline" | "0px");
        let parts: Vec<&str> = [source, line, shift].into_iter().filter(is_set).collect();
        if parts.is_empty() { "baseline".to_owned() } else { parts.join(" ") }
    }

    /// The parts of `vertical-align` in the words of its value.
    pub fn vertical_align_parts<'a>(words: &[&'a str]) -> [&'a str; 3] {
        let mut parts = ["auto", "baseline", "0px"];
        for word in words {
            let is_source = SOURCES[1..].iter().any(|(name, _)| name == word);
            let is_line = BASELINES.iter().any(|(name, _)| name == word);
            let at = if is_source { 0 } else { 2 - usize::from(is_line) };
            parts[at] = if *word == "0" { "0px" } else { word };
        }
        parts
    }
}

#[cfg(test)]
mod tests {
    use crate::{declaration_texts, find_sided, value_text};

    #[test]
    fn values_are_written_as_short_as_possible() {
        let is = |name: &str, value: &str, text: Option<&str>| {
            assert_eq!(value_text(name, value).as_deref(), text, "{name}: {value}");
        };
        is("vertical-align", "super middle first", Some("first middle super"));
        is("vertical-align", "0px baseline", Some("baseline"));
        is("vertical-align", "sub 10px", None);
        is("text-box", "text alphabetic trim-both", Some("alphabetic"));
        is("text-box", "none auto", Some("normal"));
        is("text-box", "cap none alphabetic", None);
        is("text-box-edge", "text cap", None);
    }

    #[test]
    fn shorthands_have_parts() {
        let find = |css: &str, name: &str| find_sided(&declaration_texts(css), name).map(|d| d.value);
        assert_eq!(find("text-box: cap", "text-box-trim").as_deref(), Some("trim-both"));
        assert_eq!(find("text-box: trim-end", "text-box-edge").as_deref(), Some("auto"));
        assert_eq!(find("vertical-align: last 2px", "baseline-shift").as_deref(), Some("2px"));
        let parts = "text-box-trim: trim-start; text-box-edge: ex";
        assert_eq!(find(parts, "text-box").as_deref(), Some("trim-start ex"));
    }
}
