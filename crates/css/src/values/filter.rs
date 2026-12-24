//! Filters: <https://drafts.fxtf.org/filter-effects/>, and blend modes:
//! <https://drafts.fxtf.org/compositing/>

use super::property::{Value, color, keyword, length, non_negative_length};
use super::{Color, Length, calc};
use crate::syntax::{Cursor, Token};
use std::sync::Arc;

/// What each channel of a pixel is made of: shares of red, green, blue and
/// alpha, and a constant.
pub type ColorMatrix = [[f32; 5]; 4];

/// How a filter that changes colors was written. Angles are in degrees.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Effect {
    pub name: &'static str,
    pub amount: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Filter<L> {
    Color(ColorMatrix, Effect),
    /// The standard deviation.
    Blur(L),
    Shadow {
        offset: [L; 2],
        deviation: L,
        /// `None` is the color of the text.
        color: Option<Color>,
    },
    /// An SVG filter.
    Reference(Arc<str>),
}

impl<L> Filter<L> {
    /// One that changes colors.
    pub fn color(name: &'static str, amount: f32) -> Self {
        if name == "hue-rotate" {
            return Self::Color(hue_rotation(amount.to_radians()), Effect { name, amount });
        }
        let is_limited = !matches!(name, "brightness" | "contrast" | "saturate");
        let amount = if is_limited { amount.clamp(0.0, 1.0) } else { amount.max(0.0) };
        Self::Color(color_matrix(name, amount).unwrap_or_else(|| linear(1.0, 0.0)), Effect { name, amount })
    }

    /// The amount with which one that changes colors does nothing.
    pub fn neutral(name: &str) -> f32 {
        if matches!(name, "brightness" | "contrast" | "opacity" | "saturate") { 1.0 } else { 0.0 }
    }
}

impl Filter<Length> {
    pub fn map(&self, pixels: impl Fn(&Length) -> f32) -> Filter<f32> {
        match self {
            Self::Color(matrix, effect) => Filter::Color(*matrix, *effect),
            Self::Blur(deviation) => Filter::Blur(pixels(deviation)),
            Self::Shadow { offset, deviation, color } => Filter::Shadow {
                offset: offset.each_ref().map(&pixels),
                deviation: pixels(deviation),
                color: *color,
            },
            Self::Reference(address) => Filter::Reference(address.clone()),
        }
    }
}

/// The same filters, with shadows that have the color of the text in `current`.
pub fn colored(filters: &Arc<[Filter<f32>]>, current: Color) -> Arc<[Filter<f32>]> {
    let is_open = |filter: &Filter<f32>| matches!(filter, Filter::Shadow { color: None, .. });
    if !filters.iter().any(is_open) {
        return filters.clone();
    }
    let color = |filter: &Filter<f32>| match filter {
        Filter::Shadow { offset, deviation, color: None } => {
            Filter::Shadow { offset: *offset, deviation: *deviation, color: Some(current) }
        }
        filter => filter.clone(),
    };
    filters.iter().map(color).collect()
}

pub fn filters(mut cursor: Cursor) -> Option<Vec<Filter<Length>>> {
    if keyword(&mut cursor, &[("none", ())]).is_some() {
        return cursor.is_empty().then(Vec::new);
    }
    let mut list = Vec::new();
    while !cursor.is_empty() {
        list.push(match cursor.next()? {
            Token::Url(address) => Filter::Reference(address.as_str().into()),
            Token::Function(name) => {
                let mut body = cursor.block(&Token::CloseParen);
                body.trim();
                function(&name.to_ascii_lowercase(), body)?
            }
            _ => return None,
        });
        cursor.skip_whitespace();
    }
    (!list.is_empty()).then_some(list)
}

fn function(name: &str, mut body: Cursor) -> Option<Filter<Length>> {
    let filter = match name {
        "url" => match body.next()? {
            Token::String(address) => Filter::Reference(address.as_str().into()),
            _ => return None,
        },
        "blur" if body.is_empty() => Filter::Blur(Length::Px(0.0)),
        "blur" => Filter::Blur(absolute(non_negative_length(&mut body)?)?),
        "drop-shadow" => return shadow(body),
        "hue-rotate" => {
            let angle = if body.is_empty() { 0.0 } else { super::image::angle(&mut body)? };
            // Degrees that were written as such stay round.
            let amount = (angle.to_degrees() * 1e4).round() / 1e4;
            Filter::Color(hue_rotation(angle), Effect { name: "hue-rotate", amount })
        }
        _ => {
            let name = COLOR_EFFECTS.into_iter().find(|known| *known == name)?;
            let mut amount = if body.is_empty() { 1.0 } else { amount(&mut body)? };
            if !matches!(name, "brightness" | "contrast" | "saturate") {
                amount = amount.min(1.0);
            }
            Filter::Color(color_matrix(name, amount)?, Effect { name, amount })
        }
    };
    body.is_empty().then_some(filter)
}

fn absolute(length: Length) -> Option<Length> {
    (!matches!(length, Length::Percent(_))).then_some(length)
}

fn shadow(mut body: Cursor) -> Option<Filter<Length>> {
    let mut shade = None;
    let mut lengths = None;
    while !body.is_empty() {
        if shade.is_none()
            && let Some(value) = color(&mut body)
        {
            shade = Some(value);
        } else if lengths.is_none() {
            let x = absolute(length(&mut body)?)?;
            body.skip_whitespace();
            let y = absolute(length(&mut body)?)?;
            body.skip_whitespace();
            let deviation = non_negative_length(&mut body).unwrap_or(Length::Px(0.0));
            lengths = Some(([x, y], absolute(deviation)?));
        } else {
            return None;
        }
        body.skip_whitespace();
    }
    let (offset, deviation) = lengths?;
    let color = if let Some(Value::Color(color)) = shade { Some(color) } else { None };
    Some(Filter::Shadow { offset, deviation, color })
}

const COLOR_EFFECTS: [&str; 7] =
    ["brightness", "contrast", "grayscale", "invert", "opacity", "saturate", "sepia"];

/// What `calc()` makes less than nothing is nothing.
fn amount(cursor: &mut Cursor) -> Option<f32> {
    let is_math = matches!(cursor.peek(), Some(Token::Function(_)));
    let amount = calc::share(cursor)?;
    (is_math || amount >= 0.0).then_some(amount.max(0.0))
}

/// How bright each channel looks.
const RED: f32 = 0.213;
const GREEN: f32 = 0.715;
const BLUE: f32 = 0.072;

const UNCHANGED: [f32; 5] = [0.0, 0.0, 0.0, 1.0, 0.0];

fn of_colors(rows: [[f32; 3]; 3]) -> ColorMatrix {
    let [red, green, blue] = rows.map(|[r, g, b]| [r, g, b, 0.0, 0.0]);
    [red, green, blue, UNCHANGED]
}

/// The same linear change for each color.
fn linear(factor: f32, constant: f32) -> ColorMatrix {
    let mut matrix = of_colors([[factor, 0.0, 0.0], [0.0, factor, 0.0], [0.0, 0.0, factor]]);
    matrix[..3].iter_mut().for_each(|row| row[4] = constant);
    matrix
}

pub fn saturation(s: f32) -> ColorMatrix {
    let own = |weight: f32| weight + (1.0 - weight) * s;
    let other = |weight: f32| weight - weight * s;
    of_colors([
        [own(RED), other(GREEN), other(BLUE)],
        [other(RED), own(GREEN), other(BLUE)],
        [other(RED), other(GREEN), own(BLUE)],
    ])
}

/// <https://drafts.fxtf.org/filter-effects/#attr-valuedef-type-huerotate>
pub fn hue_rotation(angle: f32) -> ColorMatrix {
    let (sin, cos) = angle.sin_cos();
    let mix = |weight: f32, own: bool, by_sin: f32| {
        weight + cos * (if own { 1.0 - weight } else { -weight }) + sin * by_sin
    };
    of_colors([
        [mix(RED, true, -RED), mix(GREEN, false, -GREEN), mix(BLUE, false, 1.0 - BLUE)],
        [mix(RED, false, 0.143), mix(GREEN, true, 0.140), mix(BLUE, false, -0.283)],
        [mix(RED, false, RED - 1.0), mix(GREEN, false, GREEN), mix(BLUE, true, BLUE)],
    ])
}

/// <https://drafts.fxtf.org/filter-effects/#ShorthandEquivalents>
fn color_matrix(name: &str, amount: f32) -> Option<ColorMatrix> {
    let part = amount.min(1.0);
    Some(match name {
        "brightness" => linear(amount, 0.0),
        "contrast" => linear(amount, 0.5 - 0.5 * amount),
        "invert" => linear(1.0 - 2.0 * part, part),
        "saturate" => saturation(amount),
        "grayscale" => {
            let (rest, red, green, blue) = (1.0 - part, 0.2126, 0.7152, 0.0722);
            let row = |own: usize| {
                let weights: [f32; 3] = [red, green, blue];
                std::array::from_fn(|i| {
                    if i == own {
                        weights[i] + (1.0 - weights[i]) * rest
                    } else {
                        weights[i] - weights[i] * rest
                    }
                })
            };
            of_colors([row(0), row(1), row(2)])
        }
        "sepia" => {
            let rest = 1.0 - part;
            of_colors([
                [0.393 + 0.607 * rest, 0.769 - 0.769 * rest, 0.189 - 0.189 * rest],
                [0.349 - 0.349 * rest, 0.686 + 0.314 * rest, 0.168 - 0.168 * rest],
                [0.272 - 0.272 * rest, 0.534 - 0.534 * rest, 0.131 + 0.869 * rest],
            ])
        }
        "opacity" => {
            let mut matrix = linear(1.0, 0.0);
            matrix[3][3] = part;
            matrix
        }
        _ => return None,
    })
}

/// How a picture goes together with what is below it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BlendMode {
    #[default]
    Normal,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Hue,
    Saturation,
    Color,
    Luminosity,
    PlusLighter,
}

const BLEND_MODES: [(&str, BlendMode); 17] = [
    ("normal", BlendMode::Normal),
    ("multiply", BlendMode::Multiply),
    ("screen", BlendMode::Screen),
    ("overlay", BlendMode::Overlay),
    ("darken", BlendMode::Darken),
    ("lighten", BlendMode::Lighten),
    ("color-dodge", BlendMode::ColorDodge),
    ("color-burn", BlendMode::ColorBurn),
    ("hard-light", BlendMode::HardLight),
    ("soft-light", BlendMode::SoftLight),
    ("difference", BlendMode::Difference),
    ("exclusion", BlendMode::Exclusion),
    ("hue", BlendMode::Hue),
    ("saturation", BlendMode::Saturation),
    ("color", BlendMode::Color),
    ("luminosity", BlendMode::Luminosity),
    ("plus-lighter", BlendMode::PlusLighter),
];

impl BlendMode {
    pub(crate) fn name(self) -> &'static str {
        BLEND_MODES.iter().find(|(_, mode)| *mode == self).map_or("normal", |(name, _)| name)
    }
}

pub fn blend_mode(cursor: &mut Cursor) -> Option<BlendMode> {
    keyword(cursor, &BLEND_MODES)
}
