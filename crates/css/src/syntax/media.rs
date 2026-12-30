//! <https://drafts.csswg.org/mediaqueries/>

use super::condition::{Condition, eat_word};
use super::{Cursor, Token};
use crate::Viewport;
use crate::values::{Length, media_length, media_pixels};
use std::cmp::Ordering;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Quantity {
    Width,
    Height,
    AspectRatio,
}

#[derive(Clone, Debug, PartialEq)]
enum Limit {
    Ratio(f32),
    Length(Length),
}

#[derive(Clone, Debug, PartialEq)]
enum Feature {
    Fixed(bool),
    /// Whether the quantity compares to each value in one of the ways listed.
    Range(Quantity, Vec<(&'static [Ordering], Limit)>),
    Landscape(bool),
    Dark(bool),
    LessMotion(bool),
    MoreContrast(bool),
    ForcedColors(bool),
}

/// A media type.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    All,
    Screen,
    Print,
    /// One that is not known.
    Other,
}

#[derive(Clone, Debug, PartialEq)]
struct MediaQuery {
    negated: bool,
    kind: Kind,
    condition: Option<Condition<Feature>>,
}

/// An empty list always matches.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MediaQueryList(Vec<MediaQuery>);

impl MediaQueryList {
    pub fn parse(mut cursor: Cursor) -> Self {
        cursor.trim();
        if cursor.is_empty() {
            return Self(Vec::new());
        }
        // An invalid query never matches, but the others still count.
        let never = MediaQuery { negated: false, kind: Kind::Other, condition: None };
        Self(cursor.split_commas().into_iter().map(|c| parse_query(c).unwrap_or(never.clone())).collect())
    }

    pub fn matches(&self, viewport: Viewport) -> bool {
        self.0.is_empty() || self.0.iter().any(|q| q.matches(viewport))
    }
}

impl MediaQuery {
    fn matches(&self, viewport: Viewport) -> bool {
        let condition = self.condition.as_ref();
        let Some(condition) = condition.map_or(Some(true), |c| c.evaluate(&|f| f.matches(viewport))) else {
            return false;
        };
        let is_right = match self.kind {
            Kind::All => true,
            Kind::Screen => viewport.paper.is_none(),
            Kind::Print => viewport.paper.is_some(),
            Kind::Other => false,
        };
        (is_right && condition) != self.negated
    }
}

impl Feature {
    fn matches(&self, viewport: Viewport) -> bool {
        let Viewport { width, height, dark, paper, needs } = viewport;
        let [width, height] = paper.unwrap_or([width, height]);
        match self {
            Self::Fixed(value) => *value,
            Self::Dark(wanted) => dark == *wanted,
            Self::LessMotion(wanted) => needs.less_motion == *wanted,
            Self::MoreContrast(wanted) => needs.more_contrast == *wanted,
            Self::ForcedColors(wanted) => needs.forced_colors == *wanted,
            Self::Landscape(landscape) => (width > height) == *landscape,
            Self::Range(quantity, limits) => {
                let actual = match quantity {
                    Quantity::Width => width,
                    Quantity::Height => height,
                    Quantity::AspectRatio => width / height.max(1.0),
                };
                limits.iter().all(|(allowed, limit)| {
                    let limit = match limit {
                        Limit::Ratio(ratio) => *ratio,
                        Limit::Length(length) => media_pixels(length, [width, height]),
                    };
                    actual.partial_cmp(&limit).is_some_and(|o| allowed.contains(&o))
                })
            }
        }
    }
}

fn parse_query(mut cursor: Cursor) -> Option<MediaQuery> {
    cursor.trim();
    let mut ahead = cursor;
    let negated = eat_word(&mut ahead, "not");
    if !negated {
        eat_word(&mut ahead, "only");
    }
    let Some(Token::Ident(kind)) = ahead.next() else {
        let condition = Condition::parse(cursor, &parse_feature)?;
        return Some(MediaQuery { negated: false, kind: Kind::All, condition: Some(condition) });
    };
    let kind = kind.to_ascii_lowercase();
    if matches!(kind.as_str(), "and" | "or" | "not" | "only" | "layer") {
        return None;
    }
    ahead.skip_whitespace();
    let condition = if ahead.is_empty() {
        None
    } else if eat_word(&mut ahead, "and") {
        Some(Condition::parse(ahead, &parse_feature)?)
    } else {
        return None;
    };
    let kind = match kind.as_str() {
        "all" => Kind::All,
        "screen" => Kind::Screen,
        "print" => Kind::Print,
        _ => Kind::Other,
    };
    Some(MediaQuery { negated, kind, condition })
}

const LESS: &[Ordering] = &[Ordering::Less];
const AT_MOST: &[Ordering] = &[Ordering::Less, Ordering::Equal];
const EQUAL: &[Ordering] = &[Ordering::Equal];
const AT_LEAST: &[Ordering] = &[Ordering::Greater, Ordering::Equal];
const GREATER: &[Ordering] = &[Ordering::Greater];

fn parse_feature(function: Option<&str>, mut cursor: Cursor) -> Option<Feature> {
    if function.is_some() {
        return None;
    }
    cursor.trim();
    let mut ahead = cursor;
    if let Some(Token::Ident(name)) = ahead.next() {
        let name = name.to_ascii_lowercase();
        ahead.skip_whitespace();
        if ahead.is_empty() {
            return bare(&name);
        }
        if ahead.eat(&Token::Colon) {
            ahead.skip_whitespace();
            return plain(&name, ahead);
        }
    }
    range(cursor)
}

/// `(color)`: whether the feature is anything but zero or `none`.
fn bare(name: &str) -> Option<Feature> {
    if name == "prefers-reduced-motion" {
        return Some(Feature::LessMotion(true));
    }
    if name == "prefers-contrast" {
        return Some(Feature::MoreContrast(true));
    }
    if name == "forced-colors" {
        return Some(Feature::ForcedColors(true));
    }
    let present = match name {
        "width"
        | "height"
        | "aspect-ratio"
        | "color"
        | "hover"
        | "any-hover"
        | "pointer"
        | "any-pointer"
        | "orientation"
        | "resolution"
        | "update"
        | "prefers-color-scheme"
        | "overflow-block"
        | "overflow-inline"
        | "scripting" => true,
        "monochrome"
        | "grid"
        | "color-index"
        | "inverted-colors"
        | "prefers-reduced-transparency" => false,
        _ => return None,
    };
    Some(Feature::Fixed(present))
}

fn plain(name: &str, mut value: Cursor) -> Option<Feature> {
    let (limit, base) = match name {
        _ if name.starts_with("min-") => (AT_LEAST, &name[4..]),
        _ if name.starts_with("max-") => (AT_MOST, &name[4..]),
        _ => (EQUAL, name),
    };
    if let Some(quantity) = quantity(base) {
        let limit = (limit, read_value(quantity, &mut value)?);
        return value.is_empty().then(|| Feature::Range(quantity, vec![limit]));
    }
    let word = match value.next()? {
        Token::Ident(word) => word.to_ascii_lowercase(),
        Token::Number(n) => n.to_string(),
        _ => return None,
    };
    let word = word.as_str();
    // Pages are always shown on a screen, with a mouse
    // and with scripts.
    let actual = match name {
        "orientation" => return Some(Feature::Landscape(word == "landscape")),
        "prefers-color-scheme" if matches!(word, "light" | "dark") => {
            return Some(Feature::Dark(word == "dark"));
        }
        "prefers-color-scheme" => false,
        "prefers-reduced-motion" if matches!(word, "reduce" | "no-preference") => {
            return Some(Feature::LessMotion(word == "reduce"));
        }
        "prefers-reduced-motion" => false,
        // Systems have nothing for the others, which are "less" and "custom".
        "prefers-contrast" if matches!(word, "more" | "no-preference") => {
            return Some(Feature::MoreContrast(word == "more"));
        }
        "prefers-contrast" => false,
        "prefers-reduced-transparency" => word == "no-preference",
        "hover" | "any-hover" => word == "hover",
        "pointer" | "any-pointer" => word == "fine",
        "scripting" => word == "enabled",
        "forced-colors" if matches!(word, "active" | "none") => {
            return Some(Feature::ForcedColors(word == "active"));
        }
        "forced-colors" => false,
        "inverted-colors" => word == "none",
        "grid" | "monochrome" => word == "0",
        "color-gamut" => word == "srgb",
        "update" => word == "fast",
        "min-color" | "color" => word.parse::<u32>().ok()? <= 8,
        _ => return None,
    };
    Some(Feature::Fixed(actual))
}

fn quantity(name: &str) -> Option<Quantity> {
    Some(match name {
        "width" => Quantity::Width,
        "height" => Quantity::Height,
        "aspect-ratio" => Quantity::AspectRatio,
        _ => return None,
    })
}

fn read_value(quantity: Quantity, cursor: &mut Cursor) -> Option<Limit> {
    if quantity == Quantity::AspectRatio {
        let Token::Number(width) = cursor.next()? else { return None };
        cursor.skip_whitespace();
        if !cursor.eat(&Token::Delim('/')) {
            return Some(Limit::Ratio(*width));
        }
        cursor.skip_whitespace();
        let Token::Number(height) = cursor.next()? else { return None };
        return Some(Limit::Ratio(width / height));
    }
    // Relative units in media queries use the initial font size.
    media_length(cursor).map(Limit::Length)
}

/// `(width >= 600px)` and `(400px < width <= 700px)`.
fn range(mut cursor: Cursor) -> Option<Feature> {
    let name = cursor.tokens().iter().find_map(|token| match token {
        Token::Ident(name) => quantity(&name.to_ascii_lowercase()),
        _ => None,
    })?;
    let mut limits = Vec::new();
    let mut ahead = cursor;
    if !matches!(ahead.next(), Some(Token::Ident(_))) {
        let value = read_value(name, &mut cursor)?;
        cursor.skip_whitespace();
        // The value is on the left, so the comparison reads backwards.
        limits.push((
            match comparison(&mut cursor)? {
                LESS => GREATER,
                AT_MOST => AT_LEAST,
                AT_LEAST => AT_MOST,
                GREATER => LESS,
                equal => equal,
            },
            value,
        ));
        cursor.skip_whitespace();
    }
    cursor.next();
    cursor.skip_whitespace();
    if !cursor.is_empty() {
        let allowed = comparison(&mut cursor)?;
        cursor.skip_whitespace();
        limits.push((allowed, read_value(name, &mut cursor)?));
    }
    cursor.skip_whitespace();
    (cursor.is_empty() && !limits.is_empty()).then_some(Feature::Range(name, limits))
}

fn comparison(cursor: &mut Cursor) -> Option<&'static [Ordering]> {
    let Token::Delim(sign) = cursor.next()? else { return None };
    Some(match (sign, *sign != '=' && cursor.eat(&Token::Delim('='))) {
        ('<', false) => LESS,
        ('<', true) => AT_MOST,
        ('=', _) => EQUAL,
        ('>', true) => AT_LEAST,
        ('>', false) => GREATER,
        _ => return None,
    })
}
