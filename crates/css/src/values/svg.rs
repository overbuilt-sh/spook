//! The properties of SVG: <https://svgwg.org/svg2-draft/propidx.html>, with
//! those that filters and masks add.
//!
//! Most elements set none of them, so an element only stores those that differ
//! from what they are at first.

use super::color::parse_any;
use super::color_space::AnyColor;
use super::property::{
    Value, exact_color, keyword, length, non_negative_length, non_negative_number, number,
};
use super::{Color, Length, LengthPercentage, calc, path};
use crate::syntax::{Cursor, Token, tokenize};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SvgProperty {
    Fill,
    FillOpacity,
    FillRule,
    Stroke,
    StrokeOpacity,
    StrokeWidth,
    StrokeLinecap,
    StrokeLinejoin,
    StrokeMiterlimit,
    StrokeDasharray,
    StrokeDashoffset,
    ClipRule,
    MarkerStart,
    MarkerMid,
    MarkerEnd,
    PaintOrder,
    TextAnchor,
    DominantBaseline,
    ColorInterpolation,
    ColorInterpolationFilters,
    ShapeRendering,
    TextRendering,
    ImageRendering,
    /// Whether pictures turn the way that the camera says.
    ImageOrientation,
    /// Whether pictures with frames move.
    ImageAnimation,
    /// These are for text outside of SVG.
    TextFillColor,
    TextStrokeWidth,
    TextStrokeColor,
    CaretColor,
    AccentColor,
    // Not inherited.
    X,
    Y,
    Cx,
    Cy,
    R,
    Rx,
    Ry,
    D,
    PathLength,
    StopColor,
    StopOpacity,
    FloodColor,
    FloodOpacity,
    LightingColor,
    VectorEffect,
    MaskType,
    TransformBox,
}

use SvgProperty as P;

/// What a property can be.
enum Grammar {
    Paint,
    Color,
    Opacity,
    /// Not negative.
    Number,
    Words(&'static [&'static str]),
    /// Whether it can be negative, and whether plain numbers are pixels.
    Length {
        negative: bool,
        plain: bool,
        words: &'static [&'static str],
    },
    /// The width of a line, as borders have.
    Line,
    /// A color for the caret and maybe one for the letter in it.
    Caret,
    /// One color or `auto`.
    Accent,
    Dashes,
    Url,
    Order,
    Path,
}

const BASELINES: &[&str] = &[
    "auto",
    "text-bottom",
    "alphabetic",
    "ideographic",
    "middle",
    "central",
    "mathematical",
    "hanging",
    "text-top",
    "text-before-edge",
    "text-after-edge",
];
const PLACE: Grammar = Grammar::Length { negative: true, plain: false, words: &[] };
const RADIUS: Grammar = Grammar::Length { negative: false, plain: false, words: &["auto"] };

/// By name, with what it is at first.
const PROPERTIES: [(SvgProperty, &str, Grammar, &str); 47] = [
    (P::Fill, "fill", Grammar::Paint, "rgb(0, 0, 0)"),
    (P::FillOpacity, "fill-opacity", Grammar::Opacity, "1"),
    (P::FillRule, "fill-rule", Grammar::Words(&["nonzero", "evenodd"]), "nonzero"),
    (P::Stroke, "stroke", Grammar::Paint, "none"),
    (P::StrokeOpacity, "stroke-opacity", Grammar::Opacity, "1"),
    (P::StrokeWidth, "stroke-width", Grammar::Length { negative: false, plain: true, words: &[] }, "1px"),
    (P::StrokeLinecap, "stroke-linecap", Grammar::Words(&["butt", "round", "square"]), "butt"),
    (
        P::StrokeLinejoin,
        "stroke-linejoin",
        Grammar::Words(&["miter", "miter-clip", "round", "bevel", "arcs"]),
        "miter",
    ),
    (P::StrokeMiterlimit, "stroke-miterlimit", Grammar::Number, "4"),
    (P::StrokeDasharray, "stroke-dasharray", Grammar::Dashes, "none"),
    (
        P::StrokeDashoffset,
        "stroke-dashoffset",
        Grammar::Length { negative: true, plain: true, words: &[] },
        "0px",
    ),
    (P::ClipRule, "clip-rule", Grammar::Words(&["nonzero", "evenodd"]), "nonzero"),
    (P::MarkerStart, "marker-start", Grammar::Url, "none"),
    (P::MarkerMid, "marker-mid", Grammar::Url, "none"),
    (P::MarkerEnd, "marker-end", Grammar::Url, "none"),
    (P::PaintOrder, "paint-order", Grammar::Order, "normal"),
    (P::TextAnchor, "text-anchor", Grammar::Words(&["start", "middle", "end"]), "start"),
    (P::DominantBaseline, "dominant-baseline", Grammar::Words(BASELINES), "auto"),
    (P::ColorInterpolation, "color-interpolation", Grammar::Words(&["auto", "srgb", "linearrgb"]), "srgb"),
    (
        P::ColorInterpolationFilters,
        "color-interpolation-filters",
        Grammar::Words(&["auto", "srgb", "linearrgb"]),
        "linearrgb",
    ),
    (
        P::ShapeRendering,
        "shape-rendering",
        Grammar::Words(&["auto", "optimizespeed", "crispedges", "geometricprecision"]),
        "auto",
    ),
    (
        P::TextRendering,
        "text-rendering",
        Grammar::Words(&["auto", "optimizespeed", "optimizelegibility", "geometricprecision"]),
        "auto",
    ),
    (
        P::ImageRendering,
        "image-rendering",
        Grammar::Words(&[
            "auto",
            "smooth",
            "high-quality",
            "pixelated",
            "crisp-edges",
            "optimizequality",
            "optimizespeed",
        ]),
        "auto",
    ),
    (P::ImageOrientation, "image-orientation", Grammar::Words(&["from-image", "none"]), "from-image"),
    (
        P::ImageAnimation,
        "image-animation",
        Grammar::Words(&["normal", "paused", "stopped", "running"]),
        "normal",
    ),
    (P::TextFillColor, "-webkit-text-fill-color", Grammar::Color, "currentcolor"),
    (P::TextStrokeWidth, "-webkit-text-stroke-width", Grammar::Line, "0px"),
    (P::TextStrokeColor, "-webkit-text-stroke-color", Grammar::Color, "currentcolor"),
    (P::CaretColor, "caret-color", Grammar::Caret, "auto"),
    (P::AccentColor, "accent-color", Grammar::Accent, "auto"),
    (P::X, "x", PLACE, "0px"),
    (P::Y, "y", PLACE, "0px"),
    (P::Cx, "cx", PLACE, "0px"),
    (P::Cy, "cy", PLACE, "0px"),
    (P::R, "r", Grammar::Length { negative: false, plain: false, words: &[] }, "0px"),
    (P::Rx, "rx", RADIUS, "auto"),
    (P::Ry, "ry", RADIUS, "auto"),
    (P::D, "d", Grammar::Path, "none"),
    (
        P::PathLength,
        "path-length",
        Grammar::Length { negative: false, plain: false, words: &["none"] },
        "none",
    ),
    (P::StopColor, "stop-color", Grammar::Color, "rgb(0, 0, 0)"),
    (P::StopOpacity, "stop-opacity", Grammar::Opacity, "1"),
    (P::FloodColor, "flood-color", Grammar::Color, "rgb(0, 0, 0)"),
    (P::FloodOpacity, "flood-opacity", Grammar::Opacity, "1"),
    (P::LightingColor, "lighting-color", Grammar::Color, "rgb(255, 255, 255)"),
    (
        P::VectorEffect,
        "vector-effect",
        Grammar::Words(&["none", "non-scaling-stroke", "non-scaling-size", "non-rotation", "fixed-position"]),
        "none",
    ),
    (P::MaskType, "mask-type", Grammar::Words(&["luminance", "alpha"]), "luminance"),
    (
        P::TransformBox,
        "transform-box",
        Grammar::Words(&["view-box", "border-box", "fill-box", "content-box", "stroke-box"]),
        "view-box",
    ),
];

impl SvgProperty {
    pub const MARKERS: [Self; 3] = [P::MarkerStart, P::MarkerMid, P::MarkerEnd];

    pub fn from_name(name: &str) -> Option<Self> {
        PROPERTIES.iter().find(|property| property.1 == name).map(|property| property.0)
    }

    fn grammar(self) -> &'static Grammar {
        &PROPERTIES[self as usize].2
    }

    /// What it is at first, as text.
    fn initial(self) -> &'static str {
        PROPERTIES[self as usize].3
    }

    /// The same as a value.
    pub(crate) fn initial_value(self) -> Option<SvgValue<LengthPercentage>> {
        let tokens = tokenize(self.initial());
        let length = |length: &Length| match length {
            Length::Px(px) => LengthPercentage::Px(*px),
            _ => LengthPercentage::ZERO,
        };
        value(Cursor::new(&tokens), self).map(|value| value.compute(self, Color::BLACK, length))
    }

    /// Whether this is a number from 0 to 1.
    pub(crate) fn is_share(self) -> bool {
        matches!(self.grammar(), Grammar::Opacity)
    }

    pub(crate) fn can_be_negative(self) -> bool {
        matches!(self.grammar(), Grammar::Length { negative: true, .. })
    }

    pub fn is_inherited(self) -> bool {
        self < P::X
    }

    /// Whether plain numbers stand for pixels in the attribute of this name.
    pub fn is_length(self) -> bool {
        matches!(self.grammar(), Grammar::Length { .. })
    }
}

/// `L` is the kind of length, which differs between written and computed
/// values.
#[derive(Clone, Debug, PartialEq)]
pub enum SvgValue<L> {
    Word(&'static str),
    Number(f32),
    Length(L),
    Lengths(Rc<[L]>),
    Color(SvgColor),
    Colors([SvgColor; 2]),
    /// An element to paint with, and what to use without it.
    Server(Rc<str>, Option<SvgColor>),
    Url(Rc<str>),
    Path {
        even_odd: bool,
        data: Rc<str>,
    },
}

/// What an area is filled with, if not with an element.
#[derive(Clone, Debug, PartialEq)]
pub enum SvgColor {
    None,
    Current,
    Color(Color),
    System(Color),
    /// Made from the current color, or in a color space of its own.
    Mixed(Rc<[Token]>),
    /// The result of that, if it goes by the current color.
    Derived(AnyColor),
    /// The result of that otherwise.
    Exact(AnyColor),
    /// What the element fills with that refers to this one.
    ContextFill,
    ContextStroke,
}

impl SvgColor {
    pub fn resolve(&self, current: Color) -> Option<Color> {
        match self {
            Self::Color(color) | Self::System(color) => Some(*color),
            Self::Derived(color) | Self::Exact(color) => Some(color.to_srgb()),
            Self::Current => Some(current),
            _ => None,
        }
    }

    /// The same in the color space that it is in.
    pub(crate) fn exact(&self, current: AnyColor) -> Option<AnyColor> {
        match self {
            Self::Color(color) | Self::System(color) => Some((*color).into()),
            Self::Derived(color) | Self::Exact(color) => Some(*color),
            Self::Current => Some(current),
            _ => None,
        }
    }
}

fn paint(cursor: &mut Cursor) -> Option<SvgColor> {
    let words = [
        ("none", SvgColor::None),
        ("context-fill", SvgColor::ContextFill),
        ("context-stroke", SvgColor::ContextStroke),
    ];
    keyword(cursor, &words).or_else(|| plain_color(cursor))
}

pub(super) fn plain_color(cursor: &mut Cursor) -> Option<SvgColor> {
    Some(match exact_color(cursor)? {
        Value::Color(color) => SvgColor::Color(color),
        Value::MixedColor(tokens) => SvgColor::Mixed(tokens),
        _ => SvgColor::Current,
    })
}

fn word(cursor: &mut Cursor, words: &[&'static str]) -> Option<SvgValue<Length>> {
    let Some(Token::Ident(name)) = cursor.peek() else { return None };
    let word = words.iter().find(|word| word.eq_ignore_ascii_case(name))?;
    cursor.next();
    Some(SvgValue::Word(word))
}

/// A length or, if `plain`, a number of pixels.
fn any_length(cursor: &mut Cursor, negative: bool, plain: bool) -> Option<Length> {
    // What math functions make less than nothing is nothing.
    let is_math = matches!(cursor.peek(), Some(Token::Function(_)));
    let mut ahead = *cursor;
    let read = if negative || is_math { length } else { non_negative_length };
    let found = read(&mut ahead);
    if found.is_some() {
        *cursor = ahead;
        return found;
    }
    let number = if plain { number(cursor)? } else { return None };
    (negative || is_math || number >= 0.0).then_some(Length::Px(number))
}

pub(super) fn value(mut cursor: Cursor, property: SvgProperty) -> Option<SvgValue<Length>> {
    let value = match property.grammar() {
        Grammar::Words(words) => word(&mut cursor, words)?,
        Grammar::Opacity => SvgValue::Number(calc::share(&mut cursor)?),
        Grammar::Number => SvgValue::Number(non_negative_number(&mut cursor)?),
        Grammar::Color => SvgValue::Color(plain_color(&mut cursor)?),
        Grammar::Paint => match super::content::url(&mut cursor) {
            Some(address) => {
                cursor.skip_whitespace();
                SvgValue::Server(address, if cursor.is_empty() { None } else { Some(paint(&mut cursor)?) })
            }
            None => SvgValue::Color(paint(&mut cursor)?),
        },
        Grammar::Url => match super::content::url(&mut cursor) {
            Some(address) => SvgValue::Url(address),
            None => word(&mut cursor, &["none"])?,
        },
        Grammar::Length { negative, plain, words } => {
            if let Some(word) = word(&mut cursor, words) {
                word
            } else {
                let length = any_length(&mut cursor, *negative, *plain)?;
                let is_fixed = !matches!(&length, Length::Percent(_))
                    && !matches!(&length, Length::Calc(calc) if calc.has_percentage());
                if property == P::PathLength && !is_fixed {
                    return None;
                }
                SvgValue::Length(length)
            }
        }
        Grammar::Caret => match word(&mut cursor, &["auto"]) {
            Some(auto) => auto,
            None => {
                let first = plain_color(&mut cursor)?;
                cursor.skip_whitespace();
                match cursor.is_empty() || word(&mut cursor, &["auto"]).is_some() {
                    true => SvgValue::Color(first),
                    false => SvgValue::Colors([first, plain_color(&mut cursor)?]),
                }
            }
        },
        Grammar::Accent => match word(&mut cursor, &["auto"]) {
            Some(auto) => auto,
            None => SvgValue::Color(plain_color(&mut cursor)?),
        },
        Grammar::Line => match super::property::border_width(&mut cursor)? {
            Value::Length(width) => SvgValue::Length(width),
            _ => return None,
        },
        Grammar::Dashes => return dashes(cursor),
        Grammar::Order => SvgValue::Word(order(&mut cursor)?),
        Grammar::Path => return path(cursor),
    };
    cursor.skip_whitespace();
    cursor.is_empty().then_some(value)
}

fn dashes(mut cursor: Cursor) -> Option<SvgValue<Length>> {
    if let Some(none) = word(&mut cursor, &["none"]) {
        return cursor.is_empty().then_some(none);
    }
    let mut lengths = Vec::new();
    while !cursor.is_empty() {
        if !lengths.is_empty() {
            // White space, a comma or both.
            cursor.eat(&Token::Comma);
            cursor.skip_whitespace();
        }
        lengths.push(any_length(&mut cursor, false, true)?);
        cursor.skip_whitespace();
    }
    (!lengths.is_empty()).then(|| SvgValue::Lengths(lengths.into()))
}

/// The shortest way to write an order: <https://svgwg.org/svg2-draft/painting.html#PaintOrder>
fn order(cursor: &mut Cursor) -> Option<&'static str> {
    if keyword(cursor, &[("normal", ())]).is_some() {
        return Some("normal");
    }
    let mut parts: Vec<&str> = Vec::new();
    while let Some(part) = keyword(cursor, &["fill", "stroke", "markers"].map(|word| (word, word))) {
        if parts.contains(&part) {
            return None;
        }
        parts.push(part);
        cursor.skip_whitespace();
    }
    Some(match parts.as_slice() {
        [] => return None,
        ["fill", "markers", ..] => "fill markers",
        ["fill", ..] => "fill",
        ["stroke", "markers", ..] => "stroke markers",
        ["stroke", ..] => "stroke",
        ["markers", "stroke", ..] => "markers stroke",
        _ => "markers",
    })
}

fn path(mut cursor: Cursor) -> Option<SvgValue<Length>> {
    if let Some(none) = word(&mut cursor, &["none"]) {
        return cursor.is_empty().then_some(none);
    }
    let Token::Function(name) = cursor.next()? else { return None };
    let mut body = cursor.block(&Token::CloseParen);
    if !name.eq_ignore_ascii_case("path") || !cursor.is_empty() {
        return None;
    }
    body.trim();
    let [Token::String(data)] = body.tokens() else { return None };
    let segments = path::checked(data)?;
    Some(match segments.is_empty() {
        true => SvgValue::Word("none"),
        false => SvgValue::Path { even_odd: false, data: path::text(&segments).into() },
    })
}

/// The `d` attribute, which has no `path()` around it.
pub(crate) fn path_attribute(data: &str) -> SvgValue<Length> {
    if data.trim() == "none" {
        return SvgValue::Word("none");
    }
    SvgValue::Path { even_odd: false, data: data.into() }
}

impl SvgValue<Length> {
    pub(crate) fn compute(
        &self,
        property: SvgProperty,
        current: Color,
        length: impl Fn(&Length) -> LengthPercentage,
    ) -> SvgValue<LengthPercentage> {
        let color = |color: &SvgColor| match color {
            SvgColor::Mixed(tokens) => match parse_any(&mut Cursor::new(tokens), None, 0) {
                Some(color) => SvgColor::Exact(color),
                None => {
                    let color = parse_any(&mut Cursor::new(tokens), Some(current), 0);
                    SvgColor::Derived(color.unwrap_or_else(|| current.into()))
                }
            },
            other => other.clone(),
        };
        let can_be_negative = property.can_be_negative();
        let length = |written: &Length| match length(written) {
            LengthPercentage::Px(n) if n < 0.0 && !can_be_negative => LengthPercentage::ZERO,
            length => length,
        };
        match self {
            Self::Word(word) => SvgValue::Word(word),
            Self::Number(n) if matches!(property.grammar(), Grammar::Opacity) => {
                SvgValue::Number(n.clamp(0.0, 1.0))
            }
            Self::Number(n) => SvgValue::Number(*n),
            Self::Length(written) => SvgValue::Length(length(written)),
            Self::Lengths(list) => SvgValue::Lengths(list.iter().map(length).collect()),
            Self::Color(own) => SvgValue::Color(color(own)),
            Self::Colors(both) => SvgValue::Colors(both.each_ref().map(color)),
            Self::Server(address, other) => SvgValue::Server(address.clone(), other.as_ref().map(color)),
            Self::Url(address) => SvgValue::Url(address.clone()),
            Self::Path { even_odd, data } => SvgValue::Path { even_odd: *even_odd, data: data.clone() },
        }
    }
}

type Entry = (SvgProperty, SvgValue<LengthPercentage>);

/// The SVG properties of an element, in order, without those that are what
/// they are at first.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SvgStyle {
    inherited: Option<Rc<Vec<Entry>>>,
    own: Option<Rc<Vec<Entry>>>,
}

impl SvgStyle {
    /// What children start with.
    pub(crate) fn inherit(&self) -> Self {
        Self { inherited: self.inherited.clone(), own: None }
    }

    /// Changes all lengths.
    pub(crate) fn zoom(&mut self, length: &impl Fn(&LengthPercentage) -> LengthPercentage) {
        for list in [&mut self.inherited, &mut self.own].into_iter().flatten() {
            for (_, value) in Rc::make_mut(list) {
                match value {
                    SvgValue::Length(own) => *own = length(own),
                    SvgValue::Lengths(all) => *all = all.iter().map(length).collect(),
                    _ => {}
                }
            }
        }
    }

    pub fn get(&self, property: SvgProperty) -> Option<&SvgValue<LengthPercentage>> {
        let list = if property.is_inherited() { &self.inherited } else { &self.own };
        list.as_ref()?.iter().find(|entry| entry.0 == property).map(|entry| &entry.1)
    }

    pub(crate) fn set(&mut self, property: SvgProperty, value: Option<SvgValue<LengthPercentage>>) {
        let list = if property.is_inherited() { &mut self.inherited } else { &mut self.own };
        if value.is_none() && list.is_none() {
            return;
        }
        let entries = Rc::make_mut(list.get_or_insert_default());
        match (entries.binary_search_by_key(&property, |entry| entry.0), value) {
            (Ok(at), Some(value)) => entries[at].1 = value,
            (Err(at), Some(value)) => entries.insert(at, (property, value)),
            (Ok(at), None) => _ = entries.remove(at),
            (Err(_), None) => {}
        }
    }

    /// The keyword of a property that has one now.
    pub fn word(&self, property: SvgProperty) -> &'static str {
        match self.get(property) {
            Some(SvgValue::Word(word)) => word,
            Some(_) => "",
            None => property.initial(),
        }
    }

    /// `None` is for `auto` and for lengths that were not set.
    pub fn length(&self, property: SvgProperty, basis: f32) -> Option<f32> {
        match self.get(property)? {
            SvgValue::Length(length) => Some(length.resolve(basis)),
            _ => None,
        }
    }

    pub fn number(&self, property: SvgProperty) -> Option<f32> {
        match self.get(property)? {
            SvgValue::Number(number) => Some(*number),
            _ => None,
        }
    }

    pub fn url(&self, property: SvgProperty) -> Option<&Rc<str>> {
        match self.get(property)? {
            SvgValue::Url(address) => Some(address),
            _ => None,
        }
    }

    /// The color of a property that is always one.
    pub fn color(&self, property: SvgProperty, current: Color) -> Color {
        let initial = match property {
            P::LightingColor => Color::WHITE,
            P::TextFillColor | P::TextStrokeColor | P::CaretColor => current,
            _ => Color::BLACK,
        };
        match self.get(property) {
            Some(SvgValue::Color(color) | SvgValue::Colors([color, _])) => {
                color.resolve(current).unwrap_or(initial)
            }
            _ => initial,
        }
    }

    /// The computed value as text.
    pub(crate) fn text(&self, property: SvgProperty, write: &Writer) -> String {
        let color = |color: &SvgColor| match color {
            SvgColor::None => "none".to_owned(),
            SvgColor::ContextFill => "context-fill".to_owned(),
            SvgColor::ContextStroke => "context-stroke".to_owned(),
            other => {
                let color = other.exact(write.current).unwrap_or_else(|| Color::BLACK.into());
                color.text().unwrap_or_else(|| (write.color)(color.to_srgb()))
            }
        };
        match self.get(property) {
            None if property.initial() == "currentcolor" => color(&SvgColor::Current),
            None | Some(SvgValue::Word(_)) if property == P::CaretColor => color(&SvgColor::Current),
            None => property.initial().to_owned(),
            Some(SvgValue::Word(word)) => (*word).to_owned(),
            Some(SvgValue::Number(n)) => (write.number)(*n),
            Some(SvgValue::Length(length)) => (write.length)(length),
            Some(SvgValue::Lengths(list)) => list.iter().map(write.length).collect::<Vec<_>>().join(", "),
            Some(SvgValue::Color(own)) => color(own),
            Some(SvgValue::Colors([first, second])) => format!("{} {}", color(first), color(second)),
            Some(SvgValue::Server(address, None)) => format!("url({})", (write.string)(address)),
            Some(SvgValue::Server(address, Some(other))) => {
                format!("url({}) {}", (write.string)(address), color(other))
            }
            Some(SvgValue::Url(address)) => format!("url({})", (write.string)(address)),
            Some(SvgValue::Path { data, .. }) => {
                let segments = path::absolute(path::segments(data));
                match segments.is_empty() {
                    true => "none".to_owned(),
                    false => format!("path({})", (write.string)(&path::text(&segments))),
                }
            }
        }
    }
}

/// How to write the parts of a value.
pub(crate) struct Writer<'a> {
    pub current: AnyColor,
    pub color: &'a dyn Fn(Color) -> String,
    pub number: &'a dyn Fn(f32) -> String,
    pub length: &'a dyn Fn(&LengthPercentage) -> String,
    pub string: &'a dyn Fn(&str) -> String,
}

/// The `transform` attribute, which allows less space between functions but
/// more ways to write their arguments:
/// <https://drafts.csswg.org/css-transforms/#svg-syntax>
pub fn transform_attribute(value: &str) -> Option<[f32; 6]> {
    let functions = transform_functions(value)?;
    Some(functions.iter().fold([1.0, 0.0, 0.0, 1.0, 0.0, 0.0], |all, (_, _, own)| multiply(all, *own)))
}

pub use crate::cascade::is_attribute;

/// The name of a function, its arguments and what it does.
pub type TransformFunction<'a> = (&'a str, Vec<f32>, [f32; 6]);

/// The single functions of a `transform` attribute. `None` if one is wrong.
pub fn transform_functions(value: &str) -> Option<Vec<TransformFunction<'_>>> {
    let mut functions = Vec::new();
    let mut rest = value.trim_ascii();
    while !rest.is_empty() {
        if !functions.is_empty() {
            rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == ',');
        }
        let (name, after) = rest.split_once('(')?;
        let (arguments, after) = after.split_once(')')?;
        let (name, numbers) = (name.trim_ascii(), numbers(arguments)?);
        let own = match (name, numbers.as_slice()) {
            ("matrix", [a, b, c, d, e, f]) => [*a, *b, *c, *d, *e, *f],
            ("translate", [x]) => [1.0, 0.0, 0.0, 1.0, *x, 0.0],
            ("translate", [x, y]) => [1.0, 0.0, 0.0, 1.0, *x, *y],
            ("scale", [s]) => [*s, 0.0, 0.0, *s, 0.0, 0.0],
            ("scale", [x, y]) => [*x, 0.0, 0.0, *y, 0.0, 0.0],
            ("rotate", [angle]) => rotation(*angle, 0.0, 0.0),
            ("rotate", [angle, x, y]) => rotation(*angle, *x, *y),
            ("skewX", [angle]) => [1.0, 0.0, angle.to_radians().tan(), 1.0, 0.0, 0.0],
            ("skewY", [angle]) => [1.0, angle.to_radians().tan(), 0.0, 1.0, 0.0, 0.0],
            _ => return None,
        };
        functions.push((name, numbers, own));
        rest = after.trim_ascii_start();
    }
    Some(functions)
}

fn rotation(angle: f32, x: f32, y: f32) -> [f32; 6] {
    // Right angles have to be exact.
    let (sin, cos) = match angle.rem_euclid(360.0) {
        0.0 => (0.0, 1.0),
        90.0 => (1.0, 0.0),
        180.0 => (0.0, -1.0),
        270.0 => (-1.0, 0.0),
        _ => angle.to_radians().sin_cos(),
    };
    [cos, sin, -sin, cos, x - x * cos + y * sin, y - x * sin - y * cos]
}

/// The matrix that applies `b` first, and then `a`.
pub fn multiply(a: [f32; 6], b: [f32; 6]) -> [f32; 6] {
    [
        a[0] * b[0] + a[2] * b[1],
        a[1] * b[0] + a[3] * b[1],
        a[0] * b[2] + a[2] * b[3],
        a[1] * b[2] + a[3] * b[3],
        a[0] * b[4] + a[2] * b[5] + a[4],
        a[1] * b[4] + a[3] * b[5] + a[5],
    ]
}

/// Numbers between white space and single commas. `None` if anything else is
/// there.
pub fn numbers(text: &str) -> Option<Vec<f32>> {
    let mut found = Vec::new();
    let mut rest = text.trim_ascii();
    while !rest.is_empty() {
        let (number, after) = leading_number(rest)?;
        found.push(number);
        rest = after.trim_ascii_start();
        if let Some(after) = rest.strip_prefix(',') {
            rest = after.trim_ascii_start();
            if rest.is_empty() {
                return None;
            }
        }
    }
    Some(found)
}

/// The number that a text starts with, and what follows.
pub fn leading_number(text: &str) -> Option<(f32, &str)> {
    let bytes = text.as_bytes();
    let digits = |from: usize| bytes[from..].iter().take_while(|b| b.is_ascii_digit()).count();
    let mut end = usize::from(matches!(bytes.first(), Some(b'+' | b'-')));
    let whole = digits(end);
    end += whole;
    let mut part = 0;
    if bytes.get(end) == Some(&b'.') {
        part = digits(end + 1);
        if part > 0 {
            end += 1 + part;
        }
    }
    if whole + part == 0 {
        return None;
    }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let sign = usize::from(matches!(bytes.get(end + 1), Some(b'+' | b'-')));
        let power = digits(end + 1 + sign);
        // Otherwise this is the start of a unit.
        if power > 0 {
            end += 1 + sign + power;
        }
    }
    Some((text[..end].parse().ok()?, &text[end..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn properties_are_in_order() {
        for (index, (property, ..)) in PROPERTIES.iter().enumerate() {
            assert_eq!(*property as usize, index);
        }
    }

    #[test]
    fn transforms_are_read() {
        assert_eq!(transform_attribute("translate(1 2)scale(2)"), Some([2.0, 0.0, 0.0, 2.0, 1.0, 2.0]));
        assert_eq!(transform_attribute(" rotate( 90 , 1 1 ) "), Some([0.0, 1.0, -1.0, 0.0, 2.0, 0.0]));
        assert_eq!(transform_attribute("scale(2) nonsense"), None);
        assert_eq!(transform_attribute("translate(1px)"), None);
    }

    #[test]
    fn numbers_end_where_they_have_to() {
        assert_eq!(numbers("1-2.5.5,3e1"), Some(vec![1.0, -2.5, 0.5, 30.0]));
        assert_eq!(leading_number("2em"), Some((2.0, "em")));
        assert_eq!(numbers("1,,2"), None);
    }
}
