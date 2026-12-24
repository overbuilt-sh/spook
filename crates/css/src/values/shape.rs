//! Basic shapes and `clip-path`: <https://drafts.csswg.org/css-shapes/>,
//! <https://drafts.fxtf.org/css-masking/#the-clip-path>

use super::calc::Calc;
use super::image::{Image, from_end, offset, position};
use super::path::{Pen, Segment};
use super::property::{corner_radii, keyword, length, non_negative_length, number};
use super::{Length, LengthPercentage, path};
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

/// What text flows around, for a floating box.
#[derive(Clone, Debug, PartialEq)]
pub struct FlowShape {
    pub shape: Option<ClipPath<LengthPercentage>>,
    /// The picture that is the shape instead.
    pub picture: Option<Image<LengthPercentage>>,
    pub margin: LengthPercentage,
    /// How opaque the parts of a picture are that count.
    pub threshold: f32,
}

impl Default for FlowShape {
    fn default() -> Self {
        Self { shape: None, picture: None, margin: LengthPercentage::ZERO, threshold: 0.0 }
    }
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
    /// The viewport that an SVG element is in, and the border box of others.
    View,
}

#[derive(Clone, Debug, PartialEq)]
pub enum BasicShape<L> {
    /// Distances from the top, right, bottom and left, and the radii of the
    /// corners.
    Inset { edges: [L; 4], radii: [[L; 2]; 4] },
    /// Horizontal and vertical radii, which are the same in a circle.
    Ellipse {
        circle: bool,
        radii: [Radius<L>; 2],
        /// The middle if left out.
        at: Option<[L; 2]>,
    },
    Polygon {
        even_odd: bool,
        /// The radius of the corners.
        round: L,
        points: Vec<[L; 2]>,
    },
    /// Written like the `d` attribute in SVG.
    Path { even_odd: bool, data: Rc<str> },
    /// The same with units. Each item is written as a letter and what follows.
    Shape { even_odd: bool, commands: Vec<Command<L>> },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Radius<L> {
    ClosestSide,
    FarthestSide,
    ClosestCorner,
    FarthestCorner,
    Length(L),
}

/// The letter of a command in a path, and what follows it.
pub type Command<L> = (char, Vec<Argument<L>>);

/// Part of a command, by what its percentages are of.
#[derive(Clone, Debug, PartialEq)]
pub enum Argument<L> {
    Across(L),
    Down(L),
    Radius(L),
    Number(f32),
    /// What the control point before this is relative to, if that is not what
    /// the command is relative to.
    From(Anchor),
}

/// What a control point can be relative to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Anchor {
    Start,
    End,
    Origin,
}

impl Anchor {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::End => "end",
            Self::Origin => "origin",
        }
    }
}

fn pair<L, M>([a, b]: &[L; 2], length: impl Fn(&L) -> M) -> [M; 2] {
    [length(a), length(b)]
}

impl ClipPath<LengthPercentage> {
    /// The same for a box this many times as large.
    pub fn zoomed(&self, by: f32) -> Self {
        let mut clip = self.map(&|length| length.zoomed(by));
        clip.zoom_path(by);
        clip
    }

    /// Makes only a path larger, whose lengths are not told apart.
    pub fn zoom_path(&mut self, by: f32) {
        if let Some(BasicShape::Path { data, .. }) = &mut self.shape {
            *data = path::zoomed(data, by).into();
        }
    }
}

impl<L> ClipPath<L> {
    /// Computes the lengths in this.
    pub fn map<M>(&self, length: &impl Fn(&L) -> M) -> ClipPath<M> {
        ClipPath {
            shape: self.shape.as_ref().map(|shape| shape.map(length)),
            area: self.area,
            url: self.url.clone(),
        }
    }
}

impl<L> BasicShape<L> {
    fn map<M>(&self, length: &impl Fn(&L) -> M) -> BasicShape<M> {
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
                at: at.as_ref().map(|at| pair(at, length)),
            },
            Self::Polygon { even_odd, round, points } => BasicShape::Polygon {
                even_odd: *even_odd,
                round: length(round),
                points: points.iter().map(|point| pair(point, length)).collect(),
            },
            Self::Path { even_odd, data } => BasicShape::Path { even_odd: *even_odd, data: data.clone() },
            Self::Shape { even_odd, commands } => {
                let argument = |argument: &Argument<L>| match argument {
                    Argument::Across(x) => Argument::Across(length(x)),
                    Argument::Down(y) => Argument::Down(length(y)),
                    Argument::Radius(radius) => Argument::Radius(length(radius)),
                    Argument::Number(n) => Argument::Number(*n),
                    Argument::From(anchor) => Argument::From(*anchor),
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

impl BasicShape<LengthPercentage> {
    /// The rectangle, `[x, y, width, height]`, and the radii of an `inset()` or
    /// ellipse in a box of this size.
    pub fn rounded(&self, [width, height]: [f32; 2]) -> Option<([f32; 4], [[f32; 2]; 4])> {
        match self {
            Self::Inset { edges, radii } => {
                let [mut top, mut bottom] = [&edges[0], &edges[2]].map(|edge| edge.resolve(height));
                let [mut right, mut left] = [&edges[1], &edges[3]].map(|edge| edge.resolve(width));
                // Edges that would cross each other meet instead.
                for (start, end, size) in [(&mut left, &mut right, width), (&mut top, &mut bottom, height)] {
                    if *start + *end > size {
                        let share = size / (*start + *end);
                        (*start, *end) = (*start * share, *end * share);
                    }
                }
                let size = [width - left - right, height - top - bottom].map(|side| side.max(0.0));
                let radii =
                    radii.each_ref().map(|[x, y]| [x.resolve(width).max(0.0), y.resolve(height).max(0.0)]);
                Some(([left, top, size[0], size[1]], radii))
            }
            Self::Ellipse { circle, radii, at } => {
                let [x, y] = match at {
                    Some([x, y]) => [x.resolve(width), y.resolve(height)],
                    None => [width / 2.0, height / 2.0],
                };
                let [rx, ry] = ellipse(radii, *circle, [x, y], [width, height]);
                Some(([x - rx, y - ry, 2.0 * rx, 2.0 * ry], [[rx, ry]; 4]))
            }
            _ => None,
        }
    }
}

fn ellipse(radii: &[Radius<LengthPercentage>; 2], circle: bool, at: [f32; 2], size: [f32; 2]) -> [f32; 2] {
    let near = [0, 1].map(|axis| at[axis].abs().min((size[axis] - at[axis]).abs()));
    let far = [0, 1].map(|axis| at[axis].abs().max((size[axis] - at[axis]).abs()));
    if circle {
        let radius = match &radii[0] {
            Radius::ClosestSide => near[0].min(near[1]),
            Radius::FarthestSide => far[0].max(far[1]),
            Radius::ClosestCorner => near[0].hypot(near[1]),
            Radius::FarthestCorner => far[0].hypot(far[1]),
            Radius::Length(radius) => radius.resolve(size[0].hypot(size[1]) / std::f32::consts::SQRT_2),
        };
        return [radius.max(0.0); 2];
    }
    [0, 1].map(|axis| match &radii[axis] {
        Radius::ClosestSide => near[axis],
        Radius::FarthestSide => far[axis],
        Radius::ClosestCorner => near[0].hypot(near[1]),
        Radius::FarthestCorner => far[0].hypot(far[1]),
        Radius::Length(radius) => radius.resolve(size[axis]).max(0.0),
    })
}

/// Writes the commands of a `shape()` like the `d` attribute in SVG.
pub fn path_data(commands: &[Command<LengthPercentage>], [width, height]: [f32; 2]) -> String {
    let diagonal = width.hypot(height) / std::f32::consts::SQRT_2;
    let mut out = String::new();
    let mut pen = Pen::default();
    for (letter, arguments) in commands {
        let mut numbers: Vec<f32> = Vec::new();
        let mut moved = Vec::new();
        for argument in arguments {
            numbers.push(match argument {
                Argument::Across(x) => x.resolve(width),
                Argument::Down(y) => y.resolve(height),
                Argument::Radius(radius) => radius.resolve(diagonal),
                Argument::Number(n) => *n,
                Argument::From(anchor) => {
                    moved.push((numbers.len().saturating_sub(2), *anchor));
                    continue;
                }
            });
        }
        // Where control points are measured from, as the command sees it.
        let is_relative = letter.is_ascii_lowercase();
        let own = if is_relative { pen.at } else { [0.0; 2] };
        let end = numbers.last_chunk::<2>().copied().unwrap_or_default();
        for (index, anchor) in moved {
            for axis in [0, 1] {
                numbers[index + axis] += match anchor {
                    Anchor::Start => pen.at[axis] - own[axis],
                    Anchor::End => end[axis],
                    Anchor::Origin => -own[axis],
                };
            }
        }
        if let Some(segment) = u8::try_from(*letter).ok().and_then(|letter| Segment::new(letter, &numbers)) {
            pen.absolute(segment);
        }
        out.push(*letter);
        // Writing to a string cannot fail.
        numbers.iter().for_each(|number| _ = write!(out, "{number} "));
    }
    out
}

/// The corners of a polygon with a radius, each as a cubic curve. Smaller
/// ones where the lines between them are too short.
pub fn round_corners(points: &[[f32; 2]], radius: f32) -> Vec<[[f32; 2]; 4]> {
    let count = points.len();
    let corner = |index: usize| {
        let at = points[index];
        // The nearest corners that are somewhere else.
        let towards = |step: usize| {
            let others = (1..count).map(|n| points[(index + n * step) % count]);
            let mut lines = others.map(|to| [to[0] - at[0], to[1] - at[1]]);
            let line = lines.find(|[x, y]| *x != 0.0 || *y != 0.0)?;
            let length = line[0].hypot(line[1]);
            Some(([line[0] / length, line[1] / length], length))
        };
        let (Some((back, before)), Some((ahead, after))) = (towards(count - 1), towards(1)) else {
            return [at; 4];
        };
        let angle = (back[0] * ahead[0] + back[1] * ahead[1]).clamp(-1.0, 1.0).acos();
        let slope = (angle / 2.0).tan();
        let distance = (radius / slope).min(before.min(after) / 2.0);
        if !(distance.is_finite() && distance > 0.0) {
            return [at; 4];
        }
        let handle = 4.0 / 3.0 * ((std::f32::consts::PI - angle) / 4.0).tan() * distance * slope;
        let place = |way: [f32; 2], far: f32| [at[0] + way[0] * far, at[1] + way[1] * far];
        [
            place(back, distance),
            place(back, distance - handle),
            place(ahead, distance - handle),
            place(ahead, distance),
        ]
    };
    (0..count).map(corner).collect()
}

/// Reads `clip-path`. `None` inside is for `none`.
/// A corner shape, as the parameter of its superellipse:
/// <https://drafts.csswg.org/css-borders-4/#typedef-corner-shape-value>
pub fn corner_shape(cursor: &mut Cursor) -> Option<f32> {
    if let Some(Token::Ident(word)) = cursor.peek() {
        let k = match word.to_ascii_lowercase().as_str() {
            "round" => 1.0,
            "scoop" => -1.0,
            "bevel" => 0.0,
            "notch" => f32::NEG_INFINITY,
            "square" => f32::INFINITY,
            "squircle" => 2.0,
            _ => return None,
        };
        cursor.next();
        return Some(k);
    }
    let Some(Token::Function(name)) = cursor.peek() else { return None };
    if !name.eq_ignore_ascii_case("superellipse") {
        return None;
    }
    let mut next = *cursor;
    next.next();
    let mut inside = next.block(&Token::CloseParen);
    inside.trim();
    let k = match inside.peek() {
        Some(Token::Ident(word)) if word.eq_ignore_ascii_case("infinity") => {
            inside.next();
            f32::INFINITY
        }
        Some(Token::Ident(word)) if word.eq_ignore_ascii_case("-infinity") => {
            inside.next();
            f32::NEG_INFINITY
        }
        _ => number(&mut inside)?,
    };
    inside.skip_whitespace();
    if !inside.is_empty() || k.is_nan() {
        return None;
    }
    *cursor = next;
    Some(k)
}

/// What scripts read back for a corner shape: its superellipse.
pub fn corner_shape_text(k: f32) -> String {
    if k.is_infinite() {
        let sign = if k > 0.0 { "" } else { "-" };
        format!("superellipse({sign}infinity)")
    } else {
        format!("superellipse({})", crate::cssom::number(k))
    }
}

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
        ("view-box", ShapeBox::View),
    ];
    shape_in_box(cursor, &boxes, ShapeBox::Border).map(Some)
}

/// Reads `shape-outside`, except for pictures:
/// <https://drafts.csswg.org/css-shapes/#shape-outside-property>
pub fn shape_outside(mut cursor: Cursor) -> Option<Option<ClipPath<Length>>> {
    if keyword(&mut cursor, &[("none", ())]).is_some() {
        return cursor.is_empty().then_some(None);
    }
    let boxes = [
        ("margin-box", ShapeBox::Margin),
        ("border-box", ShapeBox::Border),
        ("half-border-box", ShapeBox::HalfBorder),
        ("padding-box", ShapeBox::Padding),
        ("content-box", ShapeBox::Content),
    ];
    shape_in_box(cursor, &boxes, ShapeBox::Margin).map(Some)
}

/// Reads a shape and the box it is in, in any order. Either can be missing.
fn shape_in_box(mut cursor: Cursor, boxes: &[(&str, ShapeBox)], usual: ShapeBox) -> Option<ClipPath<Length>> {
    let mut area = keyword(&mut cursor, boxes);
    cursor.skip_whitespace();
    let shape = if cursor.is_empty() { None } else { Some(basic_shape(&mut cursor)?) };
    cursor.skip_whitespace();
    if area.is_none() && !cursor.is_empty() {
        area = keyword(&mut cursor, boxes);
    }
    (cursor.is_empty() && (shape.is_some() || area.is_some())).then_some(ClipPath {
        shape,
        area: area.unwrap_or(usual),
        url: None,
    })
}

fn basic_shape(cursor: &mut Cursor) -> Option<BasicShape<Length>> {
    let Token::Function(name) = cursor.next()? else { return None };
    let mut body = cursor.block(&Token::CloseParen);
    body.trim();
    let shape = match name.to_ascii_lowercase().as_str() {
        "inset" => {
            let edges: Option<Vec<_>> = lengths(&mut body, false)?.into_iter().collect();
            let edges = super::property::four_sides(&edges?)?.try_into().ok()?;
            BasicShape::Inset { edges, radii: rounding(&mut body)? }
        }
        "rect" => {
            let [top, right, bottom, left] = <[_; 4]>::try_from(lengths(&mut body, true)?).ok()?;
            let near = |edge: Option<Length>| edge.unwrap_or(Length::Percent(0.0));
            let far = |edge: Option<Length>| near(edge.map(from_end));
            let edges = [near(top), far(right), far(bottom), near(left)];
            BasicShape::Inset { edges, radii: rounding(&mut body)? }
        }
        "xywh" => {
            let sides: Option<Vec<_>> = lengths(&mut body, false)?.into_iter().collect();
            let [x, y, width, height] = <[_; 4]>::try_from(sides?).ok()?;
            if [&width, &height].into_iter().any(is_negative) {
                return None;
            }
            let far = |start: &Length, size| {
                let sum = vec![Calc::from(start.clone()), Calc::from(size)];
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
                // The same way in both directions.
                [both] => [both.clone(), both.clone()],
                _ => return None,
            };
            let mut at = None;
            if keyword(&mut body, &[("at", ())]).is_some() {
                body.skip_whitespace();
                at = Some(position(&mut body)?);
            }
            BasicShape::Ellipse { circle, radii, at }
        }
        "polygon" => {
            let mut parts = body.split_commas();
            let mut first = *parts.first()?;
            first.trim();
            let even_odd = rule(&mut first);
            first.skip_whitespace();
            let mut round = None;
            if keyword(&mut first, &[("round", ())]).is_some() {
                first.skip_whitespace();
                let radius = non_negative_length(&mut first)?;
                let is_share = match &radius {
                    Length::Percent(_) => true,
                    Length::Calc(calc) => calc.has_percentage(),
                    _ => false,
                };
                round = (!is_share).then_some(radius);
                round.as_ref()?;
            }
            if even_odd.is_some() || round.is_some() {
                if !first.is_empty() {
                    return None;
                }
                parts.remove(0);
            }
            if parts.is_empty() {
                return None;
            }
            let point = |mut part: Cursor| {
                part.trim();
                let point = coordinates(&mut part)?;
                part.is_empty().then_some(point)
            };
            let points = parts.into_iter().map(point).collect::<Option<Vec<_>>>()?;
            let round = round.unwrap_or(Length::Px(0.0));
            return Some(BasicShape::Polygon { even_odd: even_odd.unwrap_or(false), round, points });
        }
        "path" => {
            let even_odd = rule(&mut body);
            body.skip_whitespace();
            if even_odd.is_some() {
                comma(&mut body)?;
            }
            let Token::String(data) = body.next()? else { return None };
            if super::path::checked(data)?.is_empty() {
                return None;
            }
            BasicShape::Path { even_odd: even_odd.unwrap_or(false), data: data.as_str().into() }
        }
        "shape" => return shape(body),
        _ => return None,
    };
    body.skip_whitespace();
    body.is_empty().then_some(shape)
}

/// Up to four lengths. `None` is for `auto`, the edge of the box itself.
fn lengths(cursor: &mut Cursor, auto: bool) -> Option<Vec<Option<Length>>> {
    let mut out = Vec::new();
    while out.len() < 4 {
        let word = if auto { keyword(cursor, &[("auto", None)]) } else { None };
        let Some(length) = word.or_else(|| length(cursor).map(Some)) else { break };
        out.push(length);
        cursor.skip_whitespace();
    }
    Some(out).filter(|out| !out.is_empty())
}

fn is_negative(length: &Length) -> bool {
    matches!(length, Length::Px(n) | Length::Percent(n) | Length::Em(n) if *n < 0.0)
}

/// The corners after `round`, if there are any.
fn rounding(cursor: &mut Cursor) -> Option<[[Length; 2]; 4]> {
    cursor.skip_whitespace();
    if keyword(cursor, &[("round", ())]).is_none() {
        return Some([const { [Length::Px(0.0), Length::Px(0.0)] }; 4]);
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
        let axis = |cursor: &mut Cursor, [near, far]: [&str; 2], [start, end]: [&str; 2]| match relative {
            true => length(cursor),
            false => offset(cursor, near, far).or_else(|| offset(cursor, start, end)),
        };
        // Leaves out what goes without saying.
        let usual = if relative { Anchor::Start } else { Anchor::Origin };
        let control = |cursor: &mut Cursor| {
            let mut point = place(cursor)?.to_vec();
            if keyword(cursor, &[("from", ())]).is_some() {
                cursor.skip_whitespace();
                let anchors = [Anchor::Start, Anchor::End, Anchor::Origin].map(|a| (a.name(), a));
                let anchor = keyword(cursor, &anchors)?;
                point.extend((anchor != usual).then_some(Argument::From(anchor)));
                cursor.skip_whitespace();
            }
            Some(point)
        };
        let (letter, arguments) = match name {
            "move" => ('M', place(&mut part)?.to_vec()),
            "line" => ('L', place(&mut part)?.to_vec()),
            "hline" => {
                ('H', vec![Argument::Across(axis(&mut part, ["left", "right"], ["x-start", "x-end"])?)])
            }
            "vline" => ('V', vec![Argument::Down(axis(&mut part, ["top", "bottom"], ["y-start", "y-end"])?)]),
            "arc" => {
                let end = place(&mut part)?;
                arc(&mut part, end)?
            }
            name => {
                let end = place(&mut part)?;
                let mut controls = Vec::new();
                if keyword(&mut part, &[("with", ())]).is_some() {
                    part.skip_whitespace();
                    controls.push(control(&mut part)?);
                    if part.peek() == Some(&Token::Delim('/')) {
                        part.next();
                        part.skip_whitespace();
                        controls.push(control(&mut part)?);
                    }
                }
                let letter = match (name, controls.len()) {
                    ("curve", 1) => 'Q',
                    ("curve", 2) => 'C',
                    ("smooth", 0) => 'T',
                    ("smooth", 1) => 'S',
                    _ => return None,
                };
                controls.push(end.to_vec());
                (letter, controls.into_iter().flatten().collect())
            }
        };
        part.skip_whitespace();
        if !part.is_empty() {
            return None;
        }
        commands.push((if relative { letter.to_ascii_lowercase() } else { letter }, arguments));
    }
    if commands.len() < 2 {
        return None;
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
            // Without what changing the unit adds.
            angle = Some((super::image::angle(cursor)?.to_degrees() * 1e4).round() / 1e4);
        } else {
            break;
        }
    }
    let numbers = [angle, large, clockwise].map(|number| Argument::Number(number.unwrap_or(0.0)));
    let mut arguments = vec![Argument::Radius(x), Argument::Radius(y)];
    arguments.extend(numbers.into_iter().chain(end));
    Some(('A', arguments))
}
