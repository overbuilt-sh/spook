//! Values that can be mixed and added:
//! <https://svgwg.org/specs/animations/#AnimationAttributesAndProperties>

use crate::scene::Side;
use spook_css::Color;
use spook_css::path::{Segment, absolute, checked, text as path_text};
use spook_css::svg::{leading_number, numbers};

/// What the values of an attribute are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Color,
    /// As many numbers as there are.
    Numbers,
    Number,
    /// One or two numbers.
    Pair,
    Integer,
    IntegerPair,
    Points,
    /// The four numbers of `viewBox`.
    Area,
    Length(Side),
    Lengths(Side),
    Path,
    Angle,
    /// One that is not mixed.
    Word,
}

/// What an attribute of an element, or the property with its name, holds.
pub fn kind(tag: &str, name: &str) -> Kind {
    let is_text = matches!(tag, "text" | "tspan" | "tref" | "altGlyph");
    let is_light = matches!(tag, "fePointLight" | "feSpotLight");
    match name {
        "fill" | "stroke" | "color" | "stop-color" | "flood-color" | "lighting-color" => Kind::Color,
        "x" | "dx" if is_text => Kind::Lengths(Side::Width),
        "y" | "dy" if is_text => Kind::Lengths(Side::Height),
        "x" | "y" | "z" if is_light => Kind::Number,
        "dx" | "dy" => Kind::Number,
        "rotate" => Kind::Numbers,
        "x" | "width" | "cx" | "rx" | "x1" | "x2" | "fx" | "refX" | "markerWidth" | "textLength"
        | "startOffset" => Kind::Length(Side::Width),
        "y" | "height" | "cy" | "ry" | "y1" | "y2" | "fy" | "refY" | "markerHeight" => {
            Kind::Length(Side::Height)
        }
        "r" | "fr" | "stroke-width" | "stroke-dashoffset" | "font-size" | "letter-spacing"
        | "word-spacing" | "baseline-shift" => Kind::Length(Side::Both),
        "stroke-dasharray" => Kind::Lengths(Side::Both),
        "points" => Kind::Points,
        "d" => Kind::Path,
        "path" if tag == "textPath" => Kind::Path,
        "viewBox" => Kind::Area,
        "orient" => Kind::Angle,
        "opacity" | "fill-opacity" | "stroke-opacity" | "stop-opacity" | "flood-opacity"
        | "stroke-miterlimit" | "pathLength" | "offset" | "k1" | "k2" | "k3" | "k4" | "scale" | "seed"
        | "surfaceScale" | "specularConstant" | "specularExponent" | "diffuseConstant" | "azimuth"
        | "elevation" | "pointsAtX" | "pointsAtY" | "pointsAtZ" | "limitingConeAngle" | "slope"
        | "intercept" | "amplitude" | "exponent" | "divisor" | "bias" => Kind::Number,
        "values" | "tableValues" | "kernelMatrix" => Kind::Numbers,
        "stdDeviation" | "baseFrequency" | "radius" | "kernelUnitLength" => Kind::Pair,
        "numOctaves" | "targetX" | "targetY" => Kind::Integer,
        "order" => Kind::IntegerPair,
        _ => Kind::Word,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// Red, green and blue up to 255, and how opaque it is up to 1.
    Color([f32; 4]),
    Numbers(Vec<f32>),
    Integers(Vec<f32>),
    /// Numbers with their units.
    Lengths(Vec<(f32, String)>),
    Path(Vec<Segment>),
    Word(String),
}

/// How many pixels, or degrees, a unit is.
pub type Units<'a> = &'a dyn Fn(&str) -> f32;

fn length(text: &str) -> Option<(f32, String)> {
    const UNITS: [&str; 16] =
        ["", "px", "%", "em", "ex", "ch", "rem", "in", "cm", "mm", "q", "pt", "pc", "vw", "vh", "lh"];
    let (number, unit) = leading_number(text.trim_ascii())?;
    let unit = unit.to_ascii_lowercase();
    UNITS.contains(&unit.as_str()).then_some((number, unit))
}

pub fn color(text: &str) -> Option<Value> {
    let Color { r, g, b, a } = Color::from_css(text)?;
    Some(Value::Color([r.into(), g.into(), b.into(), f32::from(a) / 255.0]))
}

/// `None` if the text is not right.
pub fn parse(kind: Kind, text: &str) -> Option<Value> {
    let count = |counts: &[usize]| numbers(text).filter(|list| counts.contains(&list.len()));
    let twice = |list: Vec<f32>| if let [one] = list[..] { vec![one, one] } else { list };
    Some(match kind {
        Kind::Color => color(text)?,
        Kind::Numbers => Value::Numbers(numbers(text)?),
        Kind::Number => match text.trim_ascii().strip_suffix('%') {
            Some(percent) => match numbers(percent)?[..] {
                [number] => Value::Numbers(vec![number / 100.0]),
                _ => return None,
            },
            None => Value::Numbers(count(&[1])?),
        },
        Kind::Pair => Value::Numbers(twice(count(&[1, 2])?)),
        Kind::Integer => Value::Integers(count(&[1])?),
        Kind::IntegerPair => Value::Integers(twice(count(&[1, 2])?)),
        Kind::Points => Value::Numbers(numbers(text).filter(|list| list.len() % 2 == 0)?),
        Kind::Area => Value::Numbers(count(&[4])?),
        Kind::Length(_) => Value::Lengths(vec![length(text)?]),
        Kind::Lengths(_) => {
            let words = text.split(|c: char| c == ',' || c.is_ascii_whitespace());
            Value::Lengths(words.filter(|word| !word.is_empty()).map(length).collect::<Option<_>>()?)
        }
        Kind::Path => match text.trim_ascii() {
            "none" => Value::Path(Vec::new()),
            // How it is as the value of a property.
            text if text.starts_with("path(") => {
                let inside = text["path(".len()..].strip_suffix(')')?.trim_ascii();
                Value::Path(absolute(checked(inside.trim_matches(['"', '\'']))?))
            }
            text => Value::Path(absolute(checked(text)?)),
        },
        Kind::Angle => {
            let (number, unit) = match text.trim_ascii() {
                word @ ("auto" | "auto-start-reverse") => return Some(Value::Word(word.to_owned())),
                text => leading_number(text)?,
            };
            matches!(unit, "" | "deg" | "rad" | "grad" | "turn")
                .then(|| Value::Lengths(vec![(number, unit.to_owned())]))?
        }
        Kind::Word => Value::Word(text.to_owned()),
    })
}

fn joined<T>(list: &[T], write: impl Fn(&T) -> String) -> String {
    list.iter().map(write).collect::<Vec<_>>().join(" ")
}

impl Value {
    pub fn text(&self) -> String {
        match self {
            Self::Color([r, g, b, a]) => {
                let [r, g, b] = [r, g, b].map(|n| n.round().clamp(0.0, 255.0));
                format!("rgba({r}, {g}, {b}, {})", a.clamp(0.0, 1.0))
            }
            Self::Numbers(list) => joined(list, |n| (n + 0.0).to_string()),
            Self::Integers(list) => joined(list, |n| (n.round() + 0.0).to_string()),
            Self::Lengths(list) => joined(list, |(n, unit)| format!("{}{unit}", n + 0.0)),
            Self::Path(list) => path_text(list),
            Self::Word(word) => word.clone(),
        }
    }

    pub fn is_word(&self) -> bool {
        matches!(self, Self::Word(_))
    }

    /// A value between two. `None` if they do not go together.
    pub fn mix(&self, to: &Self, share: f64, units: Units) -> Option<Self> {
        let mix = |a: f32, b: f32| (f64::from(a) + (f64::from(b) - f64::from(a)) * share) as f32;
        self.combine(to, share <= 0.5, units, &mix)
    }

    /// This and some times another one.
    pub fn add(&self, other: &Self, times: f32, units: Units) -> Option<Self> {
        self.combine(other, true, units, &|a, b| a + b * times)
    }

    fn combine(
        &self,
        other: &Self,
        mostly_this: bool,
        units: Units,
        mix: &dyn Fn(f32, f32) -> f32,
    ) -> Option<Self> {
        let all = |a: &[f32], b: &[f32]| -> Option<Vec<f32>> {
            (a.len() == b.len()).then(|| a.iter().zip(b).map(|(a, b)| mix(*a, *b)).collect())
        };
        Some(match (self, other) {
            (Self::Color(a), Self::Color(b)) => Self::Color(std::array::from_fn(|n| mix(a[n], b[n]))),
            (Self::Numbers(a), Self::Numbers(b)) => Self::Numbers(all(a, b)?),
            (Self::Integers(a), Self::Integers(b)) => Self::Integers(all(a, b)?),
            (Self::Lengths(a), Self::Lengths(b)) if a.len() == b.len() => {
                let one = |((a, a_unit), (b, b_unit)): (&(f32, String), &(f32, String))| {
                    if a_unit == b_unit {
                        return (mix(*a, *b), a_unit.clone());
                    }
                    let unit = if mostly_this { a_unit } else { b_unit };
                    let size = units(unit);
                    let sum = mix(a * units(a_unit), b * units(b_unit));
                    (if size == 0.0 { 0.0 } else { sum / size }, unit.clone())
                };
                Self::Lengths(a.iter().zip(b).map(one).collect())
            }
            (Self::Path(a), Self::Path(b)) if a.len() == b.len() && !a.is_empty() => {
                let one = |(a, b): (&Segment, &Segment)| {
                    let mut mixed = *a;
                    if a.command != b.command {
                        return None;
                    }
                    let is_arc = a.command == b'A';
                    for (n, (to, from)) in mixed.values_mut().iter_mut().zip(b.values()).enumerate() {
                        *to = match is_arc && matches!(n, 3 | 4) {
                            // Flags do not mix.
                            true => {
                                if mostly_this {
                                    *to
                                } else {
                                    *from
                                }
                            }
                            false => mix(*to, *from),
                        };
                    }
                    Some(mixed)
                };
                Self::Path(a.iter().zip(b).map(one).collect::<Option<_>>()?)
            }
            _ => return None,
        })
    }

    /// How far two values are from each other, if that means anything.
    pub fn distance(&self, to: &Self, units: Units) -> Option<f32> {
        let far = |a: &[f32], b: &[f32]| {
            let squares = a.iter().zip(b).map(|(a, b)| (a - b) * (a - b));
            (a.len() == b.len()).then(|| squares.sum::<f32>().sqrt())
        };
        match (self, to) {
            (Self::Color(a), Self::Color(b)) => far(&a[..3], &b[..3]),
            (Self::Numbers(a), Self::Numbers(b)) | (Self::Integers(a), Self::Integers(b)) => far(a, b),
            (Self::Lengths(a), Self::Lengths(b)) => {
                let pixels = |list: &[(f32, String)]| -> Vec<f32> {
                    list.iter().map(|(n, unit)| n * units(unit)).collect()
                };
                far(&pixels(a), &pixels(b))
            }
            _ => None,
        }
    }

    /// Nothing, for adding to it.
    pub fn zero(&self) -> Self {
        match self {
            Self::Color(_) => Self::Color([0.0; 4]),
            Self::Numbers(list) => Self::Numbers(vec![0.0; list.len()]),
            Self::Integers(list) => Self::Integers(vec![0.0; list.len()]),
            Self::Lengths(list) => Self::Lengths(list.iter().map(|(_, unit)| (0.0, unit.clone())).collect()),
            Self::Path(list) => {
                let mut list = list.clone();
                list.iter_mut().for_each(|segment| segment.values_mut().fill(0.0));
                Self::Path(list)
            }
            Self::Word(_) => Self::Word(String::new()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mixed(kind: Kind, from: &str, to: &str, share: f64) -> Option<String> {
        let units = |unit: &str| if unit == "em" { 10.0 } else { 1.0 };
        Some(parse(kind, from)?.mix(&parse(kind, to)?, share, &units)?.text())
    }

    #[test]
    fn values_mix() {
        assert_eq!(mixed(Kind::Color, "red", "#0000ff", 0.5).unwrap(), "rgba(128, 0, 128, 1)");
        assert_eq!(mixed(Kind::Length(Side::Width), "100px", "20em", 0.25).unwrap(), "125px");
        assert_eq!(mixed(Kind::Length(Side::Width), "100px", "20em", 0.75).unwrap(), "17.5em");
        assert_eq!(mixed(Kind::Pair, "5", "15 25", 0.5).unwrap(), "10 15");
        assert_eq!(mixed(Kind::Path, "M0 0L10 10", "m2 2l0 10", 0.5).unwrap(), "M 1 1 L 6 11");
        assert_eq!(mixed(Kind::Path, "M0 0L10 10", "M2 2H10", 0.5), None);
        assert_eq!(mixed(Kind::Lengths(Side::Width), "1 2", "3", 0.5), None);
        assert_eq!(parse(Kind::Length(Side::Width), "100 px"), None);
        assert_eq!(parse(Kind::Length(Side::Width), "100px ERROR"), None);
    }
}
