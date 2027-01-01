//! How what is on a line is aligned, and what is trimmed from its edges:
//! <https://drafts.csswg.org/css-inline-3/>

use super::property::{Longhand, Value, integer, keyword, length, number};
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
    /// The baseline itself, for the middle of a box.
    Halfway,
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

/// How large a first letter is, in lines:
/// <https://drafts.csswg.org/css-inline-3/#sizing-drop-initials>
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InitialLetter {
    /// How many lines it is as high as.
    pub size: f32,
    pub sink: Sink,
}

/// How many lines a first letter goes down.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sink {
    /// The same as [`Self::Drop`], but not written.
    Auto,
    Drop,
    Raise,
    Lines(u32),
}

impl InitialLetter {
    /// The line whose baseline the letter is on.
    pub fn sink(&self) -> f32 {
        match self.sink {
            Sink::Auto | Sink::Drop => self.size.floor(),
            Sink::Raise => 1.0,
            Sink::Lines(lines) => lines as f32,
        }
    }

    /// How many lines the letter sticks out of the text at the top.
    pub fn raised(&self) -> f32 {
        (self.size - self.sink()).max(0.0)
    }
}

const SINKS: [(&str, Sink); 2] = [("drop", Sink::Drop), ("raise", Sink::Raise)];

const SOURCES: [(&str, BaselineSource); 3] =
    [("auto", BaselineSource::Auto), ("first", BaselineSource::First), ("last", BaselineSource::Last)];

/// The names of baselines. SVG has more for some.
const BASELINES: [(&str, Baseline); 14] = [
    ("baseline", Baseline::Own),
    ("text-bottom", Baseline::TextBottom),
    ("alphabetic", Baseline::Alphabetic),
    ("ideographic", Baseline::Ideographic),
    ("middle", Baseline::Middle),
    ("central", Baseline::Central),
    ("mathematical", Baseline::Mathematical),
    ("hanging", Baseline::Hanging),
    ("text-top", Baseline::TextTop),
    ("-webkit-baseline-middle", Baseline::Halfway),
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

/// Those of `margin-trim`, whose last two can also be written together.
const MARGIN_TRIMS: [(&str, [bool; 2]); 4] = [
    ("none", [false, false]),
    ("block", [true, true]),
    ("block-start", [true, false]),
    ("block-end", [false, true]),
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

/// A number that is at least one. Math functions are clamped.
fn one_or_more(cursor: &mut Cursor, is_whole: bool) -> Option<f32> {
    let is_plain = matches!(cursor.peek(), Some(Token::Number(_)));
    let number = if is_whole {
        let Value::Number(number) = integer(cursor)? else { return None };
        number
    } else {
        number(cursor)?
    };
    (!is_plain || number >= 1.0).then(|| number.max(1.0))
}

fn initial_letter(cursor: &mut Cursor) -> Option<InitialLetter> {
    let before = keyword(cursor, &SINKS);
    cursor.skip_whitespace();
    let size = one_or_more(cursor, false)?;
    cursor.skip_whitespace();
    let sink = match before.or_else(|| keyword(cursor, &SINKS)) {
        Some(sink) => sink,
        None if cursor.is_empty() => Sink::Auto,
        None => Sink::Lines(one_or_more(cursor, true)? as u32),
    };
    Some(InitialLetter { size, sink })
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
        Longhand::InitialLetter => {
            let normal = keyword(cursor, &[("normal", Value::InitialLetter(None))]);
            normal.or_else(|| initial_letter(cursor).map(|letter| Value::InitialLetter(Some(letter))))
        }
        Longhand::TextBoxTrim => keyword(cursor, &TRIMS).map(Value::TextBoxTrim),
        Longhand::MarginTrim => {
            let sides = keyword(cursor, &MARGIN_TRIMS)?;
            cursor.skip_whitespace();
            let other =
                MARGIN_TRIMS.iter().find(|(_, trims)| sides[0] != sides[1] && *trims == sides.map(|is| !is));
            let both = other.and_then(|other| keyword(cursor, &[(other.0, [true; 2])]));
            Some(Value::MarginTrim(both.unwrap_or(sides)))
        }
        _ => {
            let auto = keyword(cursor, &[("auto", Value::TextBoxEdge(None))]);
            auto.or_else(|| edges(cursor).map(|edges| Value::TextBoxEdge(Some(edges))))
        }
    }
}

/// `vertical-align`, whose three parts come in any order.
pub(super) fn vertical_align(mut cursor: Cursor) -> Option<[Value; 3]> {
    let (mut source, mut line, mut moved) = (None, None, None);
    while !cursor.is_empty() {
        if let Some(value) = keyword(&mut cursor, &SOURCES[1..]).filter(|_| source.is_none()) {
            source = Some(Value::BaselineSource(value));
        } else if let Some(value) = keyword(&mut cursor, &BASELINES[..10]).filter(|_| line.is_none()) {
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

    pub fn initial_letter(value: Option<InitialLetter>) -> String {
        let Some(InitialLetter { size, sink }) = value else { return "normal".to_owned() };
        let size = crate::cssom::number(size);
        match sink {
            Sink::Auto => size,
            Sink::Lines(lines) => format!("{size} {lines}"),
            sink => format!("{size} {}", name_of(&SINKS, &sink)),
        }
    }

    pub fn trim(value: [bool; 2]) -> &'static str {
        name_of(&TRIMS, &value)
    }

    pub fn margin_trim(value: [bool; 2]) -> &'static str {
        name_of(&MARGIN_TRIMS, &value)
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
        is("margin-trim", "none", Some("none"));
        is("margin-trim", "block-end", Some("block-end"));
        is("margin-trim", "block-end block-start", Some("block"));
        is("margin-trim", "block-start block-start", None);
        is("margin-trim", "block block-end", None);
        is("margin-trim", "none block", None);
        is("margin-trim", "inline", None);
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
