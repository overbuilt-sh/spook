//! <https://drafts.csswg.org/mediaqueries/>

use super::condition::{Condition, eat_word};
use super::{Cursor, Token};
use crate::Viewport;
use crate::values::{Length, calc, media_length, media_pixels, non_negative_number, number};
use std::cell::Cell;
use std::cmp::Ordering;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Quantity {
    Width,
    Height,
    AspectRatio,
    DeviceWidth,
    DeviceHeight,
    DeviceAspectRatio,
    Resolution,
    /// Bits of each color, entries of a table of colors and bits of a gray.
    Color,
    ColorIndex,
    Monochrome,
}

#[derive(Clone, Debug, PartialEq)]
enum Limit {
    Ratio([f32; 2]),
    Length(Length),
    Number(f32),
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
    /// Whether what does not fit goes to other pages.
    Paged(bool),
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
        let Viewport { width, height, dark, paper, needs, density, window } = viewport;
        let [width, height] = paper.unwrap_or([width, height]);
        match self {
            Self::Fixed(value) => *value,
            Self::Dark(wanted) => dark == *wanted,
            Self::Paged(wanted) => paper.is_some() == *wanted,
            Self::LessMotion(wanted) => needs.less_motion == *wanted,
            Self::MoreContrast(wanted) => needs.more_contrast == *wanted,
            Self::ForcedColors(wanted) => needs.forced_colors == *wanted,
            Self::Landscape(landscape) => (width > height) == *landscape,
            Self::Range(quantity, limits) => {
                // Pages do not learn how large the screen really is.
                let device = window.unwrap_or([width, height]);
                let (actual, size) = match quantity {
                    Quantity::Width => (width, [0.0; 2]),
                    Quantity::Height => (height, [0.0; 2]),
                    Quantity::DeviceWidth => (device[0], [0.0; 2]),
                    Quantity::DeviceHeight => (device[1], [0.0; 2]),
                    Quantity::AspectRatio => (0.0, [width, height]),
                    Quantity::DeviceAspectRatio => (0.0, device),
                    Quantity::Resolution => (density, [0.0; 2]),
                    Quantity::Color => (8.0, [0.0; 2]),
                    Quantity::ColorIndex | Quantity::Monochrome => (0.0, [0.0; 2]),
                };
                limits.iter().all(|(allowed, limit)| {
                    let order = match limit {
                        // This way, all have an order, also those with a zero.
                        Limit::Ratio([across, down]) => {
                            // Nothing by nothing is as wide as it gets.
                            let across = if *across == 0.0 && *down == 0.0 { &1.0 } else { across };
                            let [width, height] = size.map(f64::from);
                            (width * f64::from(*down)).partial_cmp(&(height * f64::from(*across)))
                        }
                        Limit::Length(length) => actual.partial_cmp(&media_pixels(length, [width, height])),
                        // Different units of a resolution do not come to quite the same.
                        Limit::Number(n) if (actual - n).abs() <= 1e-5 * actual.abs() => {
                            Some(Ordering::Equal)
                        }
                        Limit::Number(n) => actual.partial_cmp(n),
                    };
                    order.is_some_and(|order| allowed.contains(&order))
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
        // `or` would not say whether it also takes in the type.
        let mut rest = ahead;
        rest.take_until(|t| matches!(t, Token::Ident(word) if word.eq_ignore_ascii_case("or")));
        if !rest.is_empty() {
            return None;
        }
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

/// The part of a query that scripts see, or `None` if it is not valid:
/// <https://drafts.csswg.org/cssom/#serialize-a-media-query>
pub(crate) fn seen(mut query: Cursor) -> Option<Cursor> {
    query.trim();
    parse_query(query)?;
    let mut ahead = query;
    // This says nothing in front of a condition.
    let is_all = eat_word(&mut ahead, "all") && eat_word(&mut ahead, "and");
    Some(if is_all { ahead } else { query })
}

const LESS: &[Ordering] = &[Ordering::Less];
const AT_MOST: &[Ordering] = &[Ordering::Less, Ordering::Equal];
const EQUAL: &[Ordering] = &[Ordering::Equal];
const AT_LEAST: &[Ordering] = &[Ordering::Greater, Ordering::Equal];
const GREATER: &[Ordering] = &[Ordering::Greater];
const OTHER: &[Ordering] = &[Ordering::Less, Ordering::Greater];

fn parse_feature(function: Option<&str>, cursor: Cursor) -> Option<Feature> {
    if function.is_some() {
        return None;
    }
    let is_sign = |token: &Token| matches!(token, Token::Function(name) if name.eq_ignore_ascii_case("sign"));
    if !cursor.tokens().iter().any(is_sign) {
        return feature(cursor);
    }
    // Known gap: signs of what depends on the size of the viewport, which is not
    // known yet.
    let depends = Cell::new(false);
    let tokens = calc::with_signs(cursor.tokens(), &|length| {
        let is_fixed = |length: &Length| {
            matches!(
                length,
                Length::Px(_) | Length::Em(_) | Length::Rem(_) | Length::Font(..) | Length::RootFont(..)
            )
        };
        let is_known = match length {
            Length::Calc(calc) => calc.all(&is_fixed),
            length => is_fixed(length),
        };
        depends.set(depends.get() || !is_known);
        media_pixels(length, [0.0; 2])
    })?;
    if depends.get() { None } else { feature(Cursor::new(&tokens)) }
}

fn feature(mut cursor: Cursor) -> Option<Feature> {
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
    if let Some(quantity) = quantity(name).filter(|quantity| *quantity != Quantity::Resolution) {
        let limit = match quantity {
            Quantity::AspectRatio | Quantity::DeviceAspectRatio => return Some(Feature::Fixed(true)),
            _ => Limit::Number(0.0),
        };
        return Some(Feature::Range(quantity, vec![(OTHER, limit)]));
    }
    let present = match name {
        "hover"
        | "any-hover"
        | "pointer"
        | "any-pointer"
        | "orientation"
        | "resolution"
        | "-webkit-device-pixel-ratio"
        | "update"
        | "prefers-color-scheme"
        | "overflow-block"
        | "overflow-inline"
        | "scripting" => true,
        "grid" | "inverted-colors" | "prefers-reduced-transparency" => false,
        _ => return None,
    };
    Some(Feature::Fixed(present))
}

fn plain(name: &str, mut value: Cursor) -> Option<Feature> {
    // An older name of the resolution: <https://compat.spec.whatwg.org/#css-media-queries>
    if let Some(end) = name.strip_prefix("-webkit-")
        && let Some(limit) = match end {
            "device-pixel-ratio" => Some(EQUAL),
            "min-device-pixel-ratio" => Some(AT_LEAST),
            "max-device-pixel-ratio" => Some(AT_MOST),
            _ => None,
        }
    {
        let limits = vec![(limit, Limit::Number(number(&mut value)?))];
        value.skip_whitespace();
        return value.is_empty().then_some(Feature::Range(Quantity::Resolution, limits));
    }
    let (limit, base) = match name {
        _ if name.starts_with("min-") => (AT_LEAST, &name[4..]),
        _ if name.starts_with("max-") => (AT_MOST, &name[4..]),
        _ => (EQUAL, name),
    };
    if let Some(quantity) = quantity(base) {
        let limit = (limit, read_value(quantity, &mut value)?);
        value.skip_whitespace();
        return value.is_empty().then(|| Feature::Range(quantity, vec![limit]));
    }
    let start = value;
    let word = match value.next()? {
        Token::Ident(word) => word.to_ascii_lowercase(),
        Token::Number(n) => n.to_string(),
        Token::Function(_) => {
            value = start;
            whole(&mut value)?.to_string()
        }
        _ => return None,
    };
    value.skip_whitespace();
    if !value.is_empty() {
        return None;
    }
    let word = word.as_str();
    // A value that a feature does not have makes the test unknown, not false.
    let one_of = |words: &[(&str, bool)]| {
        words.iter().find(|(own, _)| *own == word).map(|(_, is_so)| Feature::Fixed(*is_so))
    };
    // Pages are always shown on a screen, with a mouse
    // and with scripts.
    match name {
        "orientation" => match word {
            "landscape" => Some(Feature::Landscape(true)),
            "portrait" => Some(Feature::Landscape(false)),
            _ => None,
        },
        "prefers-color-scheme" => matches!(word, "light" | "dark").then_some(Feature::Dark(word == "dark")),
        "prefers-reduced-motion" => {
            matches!(word, "reduce" | "no-preference").then_some(Feature::LessMotion(word == "reduce"))
        }
        "prefers-contrast" => match word {
            "more" => Some(Feature::MoreContrast(true)),
            "no-preference" => Some(Feature::MoreContrast(false)),
            // Systems have nothing for these.
            "less" | "custom" => Some(Feature::Fixed(false)),
            _ => None,
        },
        "forced-colors" => {
            matches!(word, "active" | "none").then_some(Feature::ForcedColors(word == "active"))
        }
        "prefers-reduced-transparency" => one_of(&[("no-preference", true), ("reduce", false)]),
        "hover" | "any-hover" => one_of(&[("hover", true), ("none", false)]),
        "pointer" | "any-pointer" => one_of(&[("fine", true), ("coarse", false), ("none", false)]),
        "scripting" => one_of(&[("enabled", true), ("initial-only", false), ("none", false)]),
        "inverted-colors" => one_of(&[("none", true), ("inverted", false)]),
        "update" => one_of(&[("fast", true), ("slow", false), ("none", false)]),
        "color-gamut" => one_of(&[("srgb", true), ("p3", false), ("rec2020", false)]),
        "overflow-block" => match word {
            "scroll" => Some(Feature::Paged(false)),
            "paged" => Some(Feature::Paged(true)),
            "none" => Some(Feature::Fixed(false)),
            _ => None,
        },
        // There is nowhere to scroll to on paper.
        "overflow-inline" => match word {
            "scroll" => Some(Feature::Paged(false)),
            "none" => Some(Feature::Paged(true)),
            _ => None,
        },
        "grid" => one_of(&[("0", true), ("1", false)]),
        _ => None,
    }
}

fn quantity(name: &str) -> Option<Quantity> {
    Some(match name {
        "width" => Quantity::Width,
        "height" => Quantity::Height,
        "aspect-ratio" => Quantity::AspectRatio,
        "device-width" => Quantity::DeviceWidth,
        "device-height" => Quantity::DeviceHeight,
        "device-aspect-ratio" => Quantity::DeviceAspectRatio,
        "resolution" => Quantity::Resolution,
        "color" => Quantity::Color,
        "color-index" => Quantity::ColorIndex,
        "monochrome" => Quantity::Monochrome,
        _ => return None,
    })
}

/// Reads a whole number. The results of math functions are rounded.
fn whole(cursor: &mut Cursor) -> Option<f32> {
    let is_plain = matches!(cursor.peek(), Some(Token::Number(_)));
    let n = number(cursor)?;
    if is_plain { (n.fract() == 0.0).then_some(n) } else { Some((n + 0.5).floor()) }
}

fn read_value(quantity: Quantity, cursor: &mut Cursor) -> Option<Limit> {
    match quantity {
        Quantity::AspectRatio | Quantity::DeviceAspectRatio => {
            let width = non_negative_number(cursor)?;
            cursor.skip_whitespace();
            if !cursor.eat(&Token::Delim('/')) {
                return Some(Limit::Ratio([width, 1.0]));
            }
            cursor.skip_whitespace();
            Some(Limit::Ratio([width, non_negative_number(cursor)?]))
        }
        Quantity::Resolution => calc::parse_resolution(cursor).map(Limit::Number),
        Quantity::Color | Quantity::ColorIndex | Quantity::Monochrome => whole(cursor).map(Limit::Number),
        // Relative units in media queries use the initial font size.
        _ => media_length(cursor).map(Limit::Length),
    }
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
    // With two of them, one has to be below and the other one above.
    if let [(first, _), (second, _)] = &limits[..] {
        let is = |allowed: &[Ordering], way| allowed.contains(&way);
        let (less, more) = (Ordering::Less, Ordering::Greater);
        if !(is(first, less) && is(second, more) || is(first, more) && is(second, less)) {
            return None;
        }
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
