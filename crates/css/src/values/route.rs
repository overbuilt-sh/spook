//! Paths that boxes are placed along: <https://drafts.fxtf.org/motion-1/>

use super::image::{angle, position};
use super::mix::How;
use super::property::{Longhand, Value, keyword, length, single};
use super::shape::{ClipPath, ShapeBox, basic_shape};
use super::{Length, LengthPercentage};
use crate::syntax::{Cursor, Token};
use std::f32::consts::PI;
use std::rc::Rc;

/// The value of `offset-path`. `L` is the kind of length, which differs between
/// written and computed values.
#[derive(Clone, Debug, PartialEq)]
pub struct Route<L> {
    pub way: Way<L>,
    /// The box that the path is placed in, if one is named.
    pub area: Option<RouteBox>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Way<L> {
    Ray(Ray<L>),
    /// The outline of a shape, of an element or of the box itself. The box in
    /// there does not count.
    Outline(ClipPath<L>),
}

/// A line from one point in some direction.
#[derive(Clone, Debug, PartialEq)]
pub struct Ray<L> {
    /// In radians, where 0 is up.
    pub angle: f32,
    pub size: RaySize,
    /// Whether the line is shorter, so that the box stays inside.
    pub contain: bool,
    /// Where it starts, if not where `offset-position` says.
    pub at: Option<[L; 2]>,
}

/// What percentages along a ray are of: the distance to one of these.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RaySize {
    ClosestSide,
    ClosestCorner,
    FarthestSide,
    FarthestCorner,
    /// Where the ray leaves the box.
    Sides,
}

const SIZES: [(&str, RaySize); 5] = [
    ("closest-side", RaySize::ClosestSide),
    ("closest-corner", RaySize::ClosestCorner),
    ("farthest-side", RaySize::FarthestSide),
    ("farthest-corner", RaySize::FarthestCorner),
    ("sides", RaySize::Sides),
];

impl RaySize {
    pub(crate) fn name(self) -> &'static str {
        SIZES.iter().find(|(_, size)| *size == self).map_or("", |(name, _)| name)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteBox {
    Content,
    Padding,
    Border,
    Fill,
    Stroke,
    View,
}

const BOXES: [(&str, RouteBox); 6] = [
    ("content-box", RouteBox::Content),
    ("padding-box", RouteBox::Padding),
    ("border-box", RouteBox::Border),
    ("fill-box", RouteBox::Fill),
    ("stroke-box", RouteBox::Stroke),
    ("view-box", RouteBox::View),
];

impl RouteBox {
    pub(crate) fn name(self) -> &'static str {
        BOXES.iter().find(|(_, area)| *area == self).map_or("", |(name, _)| name)
    }
}

/// The value of `offset-rotate`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Facing {
    /// Whether the box turns with the path.
    pub follows: bool,
    /// How far it is turned besides that, in radians.
    pub angle: f32,
}

impl Default for Facing {
    fn default() -> Self {
        Self { follows: true, angle: 0.0 }
    }
}

impl<L> Route<L> {
    /// Computes the lengths in this.
    pub fn map<M>(&self, length: &impl Fn(&L) -> M) -> Route<M> {
        let way = match &self.way {
            Way::Ray(ray) => Way::Ray(Ray {
                angle: ray.angle,
                size: ray.size,
                contain: ray.contain,
                at: ray.at.as_ref().map(|at| at.each_ref().map(length)),
            }),
            Way::Outline(shape) => Way::Outline(shape.map(length)),
        };
        Route { way, area: self.area }
    }

    /// The address of the element whose outline this is, if it is one.
    pub fn url(&self) -> Option<&Rc<str>> {
        match &self.way {
            Way::Outline(shape) => shape.url.as_ref(),
            Way::Ray(_) => None,
        }
    }
}

impl Route<LengthPercentage> {
    /// Makes only a path larger, whose lengths are not told apart.
    pub(crate) fn zoom_path(&mut self, by: f32) {
        if let Way::Outline(shape) = &mut self.way {
            shape.zoom_path(by);
        }
    }

    /// <https://drafts.fxtf.org/motion-1/#offset-path-property>: only rays with
    /// the same words, and shapes of the same kind, have something in between.
    pub(crate) fn mix(&self, other: &Self, how: How) -> Option<Self> {
        let area = |route: &Self| route.area.filter(|area| *area != RouteBox::Border);
        if area(self) != area(other) {
            return None;
        }
        let way = match (&self.way, &other.way) {
            (Way::Ray(a), Way::Ray(b)) if (a.size, a.contain) == (b.size, b.contain) => {
                let at = match (&a.at, &b.at) {
                    (None, None) => None,
                    (Some(a), Some(b)) => Some(how.lengths(a, b)),
                    _ => return None,
                };
                Way::Ray(Ray { angle: how.number(a.angle, b.angle), at, ..*a })
            }
            (Way::Outline(a), Way::Outline(b)) => Way::Outline(how.clip_path(a, b)?),
            _ => return None,
        };
        Some(Self { way, area: self.area })
    }
}

/// Reads `offset-path`. `None` inside is for `none`.
pub fn route(cursor: &mut Cursor) -> Option<Option<Route<Length>>> {
    if keyword(cursor, &[("none", ())]).is_some() {
        return Some(None);
    }
    let mut area = keyword(cursor, &BOXES);
    cursor.skip_whitespace();
    let mut ahead = *cursor;
    let way = way(&mut ahead);
    if way.is_some() {
        *cursor = ahead;
        if area.is_none() {
            ahead.skip_whitespace();
            area = keyword(&mut ahead, &BOXES);
            if area.is_some() {
                *cursor = ahead;
            }
        }
    }
    let way = match way {
        Some(way) => way,
        None => area.map(|_| Way::Outline(outline(None, None)))?,
    };
    Some(Some(Route { way, area }))
}

fn outline(shape: Option<super::shape::BasicShape<Length>>, url: Option<Rc<str>>) -> ClipPath<Length> {
    ClipPath { shape, area: ShapeBox::Border, url }
}

fn way(cursor: &mut Cursor) -> Option<Way<Length>> {
    if let Some(url) = super::content::url(cursor) {
        return Some(Way::Outline(outline(None, Some(url))));
    }
    match cursor.peek()? {
        Token::Function(name) if name.eq_ignore_ascii_case("ray") => {
            cursor.next();
            ray(cursor.block(&Token::CloseParen)).map(Way::Ray)
        }
        // A way has no inside, so it takes no rule for that:
        // <https://github.com/w3c/fxtf-drafts/issues/512>
        Token::Function(name) if name.eq_ignore_ascii_case("path") && has_rule(*cursor) => None,
        Token::Function(_) => basic_shape(cursor).map(|shape| Way::Outline(outline(Some(shape), None))),
        _ => None,
    }
}

/// Whether a function starts with a word.
fn has_rule(mut function: Cursor) -> bool {
    function.next();
    let mut body = function.block(&Token::CloseParen);
    body.trim();
    matches!(body.peek(), Some(Token::Ident(_)))
}

/// An angle with a unit, which 0 needs here too.
fn turn(cursor: &mut Cursor) -> Option<f32> {
    if matches!(cursor.peek()?, Token::Number(_)) { None } else { angle(cursor) }
}

/// The parts of a ray can be in any order.
fn ray(mut body: Cursor) -> Option<Ray<Length>> {
    let (mut angle, mut size, mut contain, mut at) = (None, None, None, None);
    body.trim();
    while !body.is_empty() {
        if size.is_none()
            && let Some(word) = keyword(&mut body, &SIZES)
        {
            size = Some(word);
        } else if contain.is_none() && keyword(&mut body, &[("contain", ())]).is_some() {
            contain = Some(());
        } else if at.is_none() && keyword(&mut body, &[("at", ())]).is_some() {
            body.skip_whitespace();
            at = Some(position(&mut body)?);
        } else if angle.is_none() {
            angle = Some(turn(&mut body)?);
        } else {
            return None;
        }
        body.skip_whitespace();
    }
    let size = size.unwrap_or(RaySize::ClosestSide);
    Some(Ray { angle: angle?, size, contain: contain.is_some(), at })
}

/// Reads `offset-rotate`: a word, an angle, or both.
pub fn facing(cursor: &mut Cursor) -> Option<Facing> {
    let (mut word, mut own) = (None, None);
    loop {
        let mut ahead = *cursor;
        ahead.skip_whitespace();
        if word.is_none()
            && let Some(more) = keyword(&mut ahead, &[("auto", 0.0), ("reverse", PI)])
        {
            word = Some(more);
        } else if own.is_none()
            && let Some(angle) = turn(&mut ahead)
        {
            own = Some(angle);
        } else {
            break;
        }
        *cursor = ahead;
    }
    (word.is_some() || own.is_some())
        .then(|| Facing { follows: word.is_some(), angle: word.unwrap_or(0.0) + own.unwrap_or(0.0) })
}

/// What `offset` sets, in the order of its values.
pub const PARTS: [&str; 5] =
    ["offset-position", "offset-path", "offset-distance", "offset-rotate", "offset-anchor"];

/// What these are if `offset` leaves them out.
pub const INITIAL: [&str; 5] = ["normal", "none", "0px", "auto", "auto"];

const LONGHANDS: [Longhand; 5] = [
    Longhand::OffsetPosition,
    Longhand::OffsetPath,
    Longhand::OffsetDistance,
    Longhand::OffsetRotate,
    Longhand::OffsetAnchor,
];

/// Takes the value of `offset` apart. What is left out is empty.
pub fn split<'a>(mut cursor: Cursor<'a>) -> Option<[&'a [Token]; 5]> {
    fn take<'a>(cursor: &mut Cursor<'a>, read: impl FnOnce(&mut Cursor<'a>) -> bool) -> &'a [Token] {
        let before = cursor.tokens();
        let mut ahead = *cursor;
        if !read(&mut ahead) {
            return &[];
        }
        let used = before.len() - ahead.tokens().len();
        ahead.skip_whitespace();
        *cursor = ahead;
        &before[..used]
    }
    let mut parts: [&'a [Token]; 5] = [&[]; 5];
    cursor.trim();
    parts[0] = take(&mut cursor, |cursor| {
        keyword(cursor, &[("auto", ()), ("normal", ())]).is_some() || position(cursor).is_some()
    });
    parts[1] = take(&mut cursor, |cursor| route(cursor).is_some());
    if !parts[1].is_empty() {
        loop {
            let distance = parts[2].is_empty();
            let found = take(&mut cursor, |cursor| distance && length(cursor).is_some());
            if !found.is_empty() {
                parts[2] = found;
                continue;
            }
            let turns = parts[3].is_empty();
            let found = take(&mut cursor, |cursor| turns && facing(cursor).is_some());
            if found.is_empty() {
                break;
            }
            parts[3] = found;
        }
    }
    if parts[0].is_empty() && parts[1].is_empty() {
        return None;
    }
    if cursor.eat(&Token::Delim('/')) {
        cursor.skip_whitespace();
        parts[4] = take(&mut cursor, |cursor| {
            keyword(cursor, &[("auto", ())]).is_some() || position(cursor).is_some()
        });
        if parts[4].is_empty() {
            return None;
        }
    }
    cursor.is_empty().then_some(parts)
}

pub fn shorthand(cursor: Cursor) -> Option<Vec<(Longhand, Value)>> {
    let parts = split(cursor)?;
    let one = |(property, part): (Longhand, &[Token])| {
        let value = if part.is_empty() { Value::Initial } else { single(Cursor::new(part), property)? };
        Some((property, value))
    };
    LONGHANDS.into_iter().zip(parts).map(one).collect()
}
