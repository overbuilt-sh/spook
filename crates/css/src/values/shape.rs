//! Basic shapes and `clip-path`: <https://drafts.csswg.org/css-shapes/>,
//! <https://drafts.fxtf.org/css-masking/#the-clip-path>
//!
//! Known gap: the control points of `shape()` cannot say what they are
//! relative to.

use super::calc::Calc;
use super::image::{from_end, position};
use super::property::{corner_radii, keyword, length, non_negative_length};
use super::{Length, LengthPercentage};
use crate::syntax::{Cursor, Token};
use std::fmt::Write;
use std::rc::Rc;

/// `L` is the kind of length, which differs between written and computed
/// values.
#[derive(Clone, Debug, PartialEq)]
pub struct ClipPath<L> {
    /// Without a shape it is that of the box itself.
    pub shape: Option<BasicShape<L>>,
    pub area: ShapeBox,
    /// The address of a `<clipPath>` element to use instead.
    pub url: Option<Rc<str>>,
}

/// The box that a shape is placed in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShapeBox {
    Margin,
    Border,
    /// Along the middle of the border.
    HalfBorder,
    Padding,
    Content,
}

#[derive(Clone, Debug, PartialEq)]
pub enum BasicShape<L> {
    /// Distances from the top, right, bottom and left, and the radii of the
    /// corners.
    Inset {
        edges: [L; 4],
        radii: [[L; 2]; 4],
    },
    /// Horizontal and vertical radii, which are the same in a circle.
    Ellipse {
        circle: bool,
        radii: [Radius<L>; 2],
        at: [L; 2],
    },
    Polygon {
        even_odd: bool,
        points: Vec<[L; 2]>,
    },
    /// Written like the `d` attribute in SVG.
    Path {
        even_odd: bool,
        data: Rc<str>,
    },
    /// The same with units. Each item is written as a letter and what follows.
    Shape {
        even_odd: bool,
        commands: Vec<(char, Vec<Argument<L>>)>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Radius<L> {
    ClosestSide,
    FarthestSide,
    ClosestCorner,
    FarthestCorner,
    Length(L),
}

/// Part of a command, by what its percentages are of.
#[derive(Clone, Debug, PartialEq)]
pub enum Argument<L> {
    Across(L),
    Down(L),
    Radius(L),
    Number(f32),
}

fn pair<L, M>([a, b]: &[L; 2], length: impl Fn(&L) -> M) -> [M; 2] {
    [length(a), length(b)]
}

impl ClipPath<Length> {
    /// Computes the lengths in this.
    pub fn map<M>(&self, length: &impl Fn(&Length) -> M) -> ClipPath<M> {
        ClipPath {
            shape: self.shape.as_ref().map(|shape| shape.map(length)),
            area: self.area,
            url: self.url.clone(),
        }
    }
}

impl BasicShape<Length> {
    fn map<M>(&self, length: &impl Fn(&Length) -> M) -> BasicShape<M> {
        match self {
            Self::Inset { edges, radii } => BasicShape::Inset {
                edges: edges.each_ref().map(length),
                radii: radii.each_ref().map(|radius| pair(radius, length)),
            },
            Self::Ellipse { circle, radii, at } => BasicShape::Ellipse {
                circle: *circle,
                radii: radii.each_ref().map(|radius| match radius {
                    Radius::ClosestSide => Radius::ClosestSide,
                    Radius::FarthestSide => Radius::FarthestSide,
                    Radius::ClosestCorner => Radius::ClosestCorner,
                    Radius::FarthestCorner => Radius::FarthestCorner,
                    Radius::Length(radius) => Radius::Length(length(radius)),
                }),
                at: pair(at, length),
            },
            Self::Polygon { even_odd, points } => BasicShape::Polygon {
                even_odd: *even_odd,
                points: points.iter().map(|point| pair(point, length)).collect(),
            },
            Self::Path { even_odd, data } => BasicShape::Path { even_odd: *even_odd, data: data.clone() },
            Self::Shape { even_odd, commands } => {
                let argument = |argument: &Argument<Length>| match argument {
                    Argument::Across(x) => Argument::Across(length(x)),
                    Argument::Down(y) => Argument::Down(length(y)),
                    Argument::Radius(radius) => Argument::Radius(length(radius)),
                    Argument::Number(n) => Argument::Number(*n),
                };
                let commands = commands
                    .iter()
                    .map(|(letter, arguments)| (*letter, arguments.iter().map(argument).collect()))
                    .collect();
                BasicShape::Shape { even_odd: *even_odd, commands }
            }
        }
    }
}

/// Writes the commands of a `shape()` like the `d` attribute in SVG.
pub fn path_data(commands: &[(char, Vec<Argument<LengthPercentage>>)], [width, height]: [f32; 2]) -> String {
    let diagonal = width.hypot(height) / std::f32::consts::SQRT_2;
    let mut out = String::new();
    for (letter, arguments) in commands {
        out.push(*letter);
        for argument in arguments {
            let number = match argument {
                Argument::Across(x) => x.resolve(width),
                Argument::Down(y) => y.resolve(height),
                Argument::Radius(radius) => radius.resolve(diagonal),
                Argument::Number(n) => *n,
            };
            // Writing to a string cannot fail.
            let _ = write!(out, "{number} ");
        }
    }
    out
}

/// Reads `clip-path`. `None` inside is for `none`.
pub fn clip_path(mut cursor: Cursor) -> Option<Option<ClipPath<Length>>> {
    if keyword(&mut cursor, &[("none", ())]).is_some() {
        return cursor.is_empty().then_some(None);
    }
    if let Some(url) = super::content::url(&mut cursor) {
        return Some(Some(ClipPath { shape: None, area: ShapeBox::Border, url: Some(url) }));
    }
    let boxes = [
        ("margin-box", ShapeBox::Margin),
        ("border-box", ShapeBox::Border),
        ("half-border-box", ShapeBox::HalfBorder),
        ("padding-box", ShapeBox::Padding),
        ("content-box", ShapeBox::Content),
        // Those of SVG, as they apply to other boxes.
        ("fill-box", ShapeBox::Content),
        ("stroke-box", ShapeBox::Border),
        ("view-box", ShapeBox::Border),
    ];
    let mut area = keyword(&mut cursor, &boxes);
    cursor.skip_whitespace();
    let shape = if cursor.is_empty() { None } else { Some(basic_shape(&mut cursor)?) };
    cursor.skip_whitespace();
    if area.is_none() && !cursor.is_empty() {
        area = keyword(&mut cursor, &boxes);
    }
    let area = area.unwrap_or(ShapeBox::Border);
    cursor.is_empty().then_some(Some(ClipPath { shape, area, url: None }))
}

fn basic_shape(cursor: &mut Cursor) -> Option<BasicShape<Length>> {
    let Token::Function(name) = cursor.next()? else { return None };
    let mut body = cursor.block(&Token::CloseParen);
    body.trim();
    let shape = match name.to_ascii_lowercase().as_str() {
        "inset" => {
            let edges = lengths(&mut body, false)?;
            let edges = super::property::four_sides(&edges)?.try_into().ok()?;
            BasicShape::Inset { edges, radii: rounding(&mut body)? }
        }
        "rect" => {
            let [top, right, bottom, left] = <[_; 4]>::try_from(lengths(&mut body, true)?).ok()?;
            let far = |edge: Length| if edge == AUTO { AUTO } else { from_end(edge) };
            BasicShape::Inset { edges: [top, far(right), far(bottom), left], radii: rounding(&mut body)? }
        }
        "xywh" => {
            let [x, y, width, height] = <[_; 4]>::try_from(lengths(&mut body, false)?).ok()?;
            let far = |start: &Length, size| {
                let sum = vec![Calc::Length(start.clone()), Calc::Length(size)];
                from_end(Length::Calc(Calc::Sum(sum).into()))
            };
            let edges = [y.clone(), far(&x, width), far(&y, height), x];
            BasicShape::Inset { edges, radii: rounding(&mut body)? }
        }
        name @ ("circle" | "ellipse") => {
            let circle = name == "circle";
            let mut radii = Vec::new();
            while let Some(radius) = radius(&mut body) {
                radii.push(radius);
                body.skip_whitespace();
            }
            let radii = match radii.as_slice() {
                [] => [Radius::ClosestSide, Radius::ClosestSide],
                [radius] if circle => [radius.clone(), radius.clone()],
                [x, y] if !circle => [x.clone(), y.clone()],
                _ => return None,
            };
            let mut at = [Length::Percent(50.0), Length::Percent(50.0)];
            if keyword(&mut body, &[("at", ())]).is_some() {
                body.skip_whitespace();
                at = position(&mut body)?;
            }
            BasicShape::Ellipse { circle, radii, at }
        }
        "polygon" => {
            let mut parts = body.split_commas();
            let mut first = *parts.first()?;
            first.trim();
            let even_odd = rule(&mut first);
            if even_odd.is_some() {
                if !first.is_empty() {
                    return None;
                }
                parts.remove(0);
            }
            let point = |mut part: Cursor| {
                part.trim();
                let point = coordinates(&mut part)?;
                part.is_empty().then_some(point)
            };
            let points = parts.into_iter().map(point).collect::<Option<Vec<_>>>()?;
            return Some(BasicShape::Polygon { even_odd: even_odd.unwrap_or(false), points });
        }
        "path" => {
            let even_odd = rule(&mut body);
            body.skip_whitespace();
            if even_odd.is_some() {
                comma(&mut body)?;
            }
            let Token::String(data) = body.next()? else { return None };
            BasicShape::Path { even_odd: even_odd.unwrap_or(false), data: data.as_str().into() }
        }
        "shape" => return shape(body),
        _ => return None,
    };
    body.skip_whitespace();
    body.is_empty().then_some(shape)
}

/// The edge of the box itself, written as `auto`.
const AUTO: Length = Length::Px(0.0);

/// Up to four lengths.
fn lengths(cursor: &mut Cursor, auto: bool) -> Option<Vec<Length>> {
    let mut out = Vec::new();
    while out.len() < 4 {
        let word = if auto { keyword(cursor, &[("auto", AUTO)]) } else { None };
        // Zero from the far side is not the same as `auto`.
        let zero = |length| if auto && length == AUTO { Length::Percent(0.0) } else { length };
        let Some(length) = word.or_else(|| length(cursor).map(zero)) else { break };
        out.push(length);
        cursor.skip_whitespace();
    }
    Some(out).filter(|out| !out.is_empty())
}

/// The corners after `round`, if there are any.
fn rounding(cursor: &mut Cursor) -> Option<[[Length; 2]; 4]> {
    cursor.skip_whitespace();
    if keyword(cursor, &[("round", ())]).is_none() {
        return Some([const { [AUTO, AUTO] }; 4]);
    }
    corner_radii(cursor.take_until(|_| false))
}

fn radius(cursor: &mut Cursor) -> Option<Radius<Length>> {
    let words = [
        ("closest-side", Radius::ClosestSide),
        ("farthest-side", Radius::FarthestSide),
        ("closest-corner", Radius::ClosestCorner),
        ("farthest-corner", Radius::FarthestCorner),
    ];
    keyword(cursor, &words).or_else(|| non_negative_length(cursor).map(Radius::Length))
}

/// Whether the even-odd rule is asked for, if any rule is.
fn rule(cursor: &mut Cursor) -> Option<bool> {
    keyword(cursor, &[("nonzero", false), ("evenodd", true)])
}

fn comma(cursor: &mut Cursor) -> Option<()> {
    cursor.skip_whitespace();
    matches!(cursor.next()?, Token::Comma).then(|| cursor.skip_whitespace()).map(|_| ())
}

fn coordinates(cursor: &mut Cursor) -> Option<[Length; 2]> {
    let x = length(cursor)?;
    cursor.skip_whitespace();
    Some([x, length(cursor)?])
}

/// The commands of `shape()`, as those of an SVG path:
/// <https://drafts.csswg.org/css-shapes-2/#shape-function>
fn shape(body: Cursor) -> Option<BasicShape<Length>> {
    let mut parts = body.split_commas().into_iter();
    let mut first = parts.next()?;
    first.trim();
    let even_odd = rule(&mut first).unwrap_or(false);
    first.skip_whitespace();
    keyword(&mut first, &[("from", ())])?;
    first.skip_whitespace();
    let point = |[x, y]: [Length; 2]| [Argument::Across(x), Argument::Down(y)];
    let mut commands = vec![('M', point(position(&mut first)?).to_vec())];
    if !first.is_empty() {
        return None;
    }
    for mut part in parts {
        part.trim();
        let words =
            ["move", "line", "hline", "vline", "curve", "smooth", "arc", "close"].map(|word| (word, word));
        let name = keyword(&mut part, &words)?;
        part.skip_whitespace();
        if name == "close" {
            commands.push(('Z', Vec::new()));
            if part.is_empty() {
                continue;
            }
            return None;
        }
        let relative = keyword(&mut part, &[("to", false), ("by", true)])?;
        part.skip_whitespace();
        // Only places on the box itself have names.
        let place = |cursor: &mut Cursor| {
            let place = if relative { coordinates(cursor) } else { position(cursor) };
            cursor.skip_whitespace();
            place.map(point)
        };
        let axis = |cursor: &mut Cursor, near: &str, far: &str| match relative {
            true => length(cursor),
            false => super::image::offset(cursor, near, far),
        };
        let (letter, arguments) = match name {
            "move" => ('M', place(&mut part)?.to_vec()),
            "line" => ('L', place(&mut part)?.to_vec()),
            "hline" => ('H', vec![Argument::Across(axis(&mut part, "left", "right")?)]),
            "vline" => ('V', vec![Argument::Down(axis(&mut part, "top", "bottom")?)]),
            "arc" => {
                let end = place(&mut part)?;
                arc(&mut part, end)?
            }
            name => {
                let end = place(&mut part)?;
                let mut controls = Vec::new();
                if keyword(&mut part, &[("with", ())]).is_some() {
                    part.skip_whitespace();
                    controls.push(place(&mut part)?);
                    if part.peek() == Some(&Token::Delim('/')) {
                        part.next();
                        part.skip_whitespace();
                        controls.push(place(&mut part)?);
                    }
                }
                let letter = match (name, controls.len()) {
                    ("curve", 1) => 'Q',
                    ("curve", 2) => 'C',
                    ("smooth", 0) => 'T',
                    ("smooth", 1) => 'S',
                    _ => return None,
                };
                controls.push(end);
                (letter, controls.into_iter().flatten().collect())
            }
        };
        part.skip_whitespace();
        if !part.is_empty() {
            return None;
        }
        commands.push((if relative { letter.to_ascii_lowercase() } else { letter }, arguments));
    }
    Some(BasicShape::Shape { even_odd, commands })
}

fn arc(cursor: &mut Cursor, end: [Argument<Length>; 2]) -> Option<(char, Vec<Argument<Length>>)> {
    keyword(cursor, &[("of", ())])?;
    cursor.skip_whitespace();
    let x = length(cursor)?;
    cursor.skip_whitespace();
    let y = length(cursor).unwrap_or_else(|| x.clone());
    let (mut clockwise, mut large, mut angle) = (None, None, None);
    loop {
        cursor.skip_whitespace();
        if clockwise.is_none()
            && let Some(sweep) = keyword(cursor, &[("cw", 1.0), ("ccw", 0.0)])
        {
            clockwise = Some(sweep);
        } else if large.is_none()
            && let Some(size) = keyword(cursor, &[("large", 1.0), ("small", 0.0)])
        {
            large = Some(size);
        } else if angle.is_none() && keyword(cursor, &[("rotate", ())]).is_some() {
            cursor.skip_whitespace();
            angle = Some(super::image::angle(cursor)?.to_degrees());
        } else {
            break;
        }
    }
    let numbers = [angle, large, clockwise].map(|number| Argument::Number(number.unwrap_or(0.0)));
    let mut arguments = vec![Argument::Radius(x), Argument::Radius(y)];
    arguments.extend(numbers.into_iter().chain(end));
    Some(('A', arguments))
}
