//! Pictures and gradients: <https://drafts.csswg.org/css-images/>

use super::calc::{self, Calc};
use super::color::{interpolation, parse_any};
use super::color_space::{AnyColor, HueMethod, Space};
use super::content::url;
use super::property::{keyword, length, non_negative_length, number};
use super::{Color, Length};
use crate::syntax::{Cursor, Token};
use std::rc::Rc;

/// `L` is the kind of length, which differs between written and computed
/// values.
#[derive(Clone, Debug, PartialEq)]
pub enum Image<L> {
    None,
    Url(Rc<str>),
    Gradient(Rc<Gradient<L>>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Gradient<L> {
    pub shape: Shape<L>,
    pub repeating: bool,
    /// Where to mix the colors, if not in the default space.
    pub mixing: Option<(Space, HueMethod)>,
    pub stops: Vec<Stop<L>>,
}

/// Where a gradient goes. Angles are in radians, clockwise from the top.
#[derive(Clone, Debug, PartialEq)]
pub enum Shape<L> {
    Linear(f32),
    /// Towards a side or corner, given as -1, 0 or 1 for each axis.
    Corner([f32; 2]),
    Radial {
        circle: bool,
        size: Extent<L>,
        at: [L; 2],
    },
    Conic {
        from: f32,
        at: [L; 2],
    },
}

/// How far a radial gradient reaches.
#[derive(Clone, Debug, PartialEq)]
pub enum Extent<L> {
    ClosestSide,
    FarthestSide,
    ClosestCorner,
    FarthestCorner,
    Radii([L; 2]),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Stop<L> {
    pub color: StopColor,
    /// Percentages are of the whole gradient, or of a full turn.
    pub at: Option<L>,
    /// Whether it was written as an angle.
    pub turned: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StopColor {
    Color(AnyColor),
    Current,
    /// Not a color, but where the two around it are mixed evenly.
    Hint,
}

/// How a picture fills the box of its element.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ObjectFit {
    #[default]
    Fill,
    Contain,
    Cover,
    None,
    ScaleDown,
}

impl<L> Image<L> {
    /// Computes the lengths in this, and fills in the current color.
    pub fn map<M>(&self, current: Color, length: &impl Fn(&L) -> M) -> Image<M> {
        let gradient = match self {
            Self::None => return Image::None,
            Self::Url(address) => return Image::Url(address.clone()),
            Self::Gradient(gradient) => gradient,
        };
        let pair = |[x, y]: &[L; 2]| [length(x), length(y)];
        let shape = match &gradient.shape {
            Shape::Linear(angle) => Shape::Linear(*angle),
            Shape::Corner(corner) => Shape::Corner(*corner),
            Shape::Radial { circle, size, at } => Shape::Radial {
                circle: *circle,
                size: match size {
                    Extent::ClosestSide => Extent::ClosestSide,
                    Extent::FarthestSide => Extent::FarthestSide,
                    Extent::ClosestCorner => Extent::ClosestCorner,
                    Extent::FarthestCorner => Extent::FarthestCorner,
                    Extent::Radii(radii) => Extent::Radii(pair(radii)),
                },
                at: pair(at),
            },
            Shape::Conic { from, at } => Shape::Conic { from: *from, at: pair(at) },
        };
        let stop = |stop: &Stop<L>| Stop {
            color: if stop.color == StopColor::Current {
                StopColor::Color(current.into())
            } else {
                stop.color
            },
            at: stop.at.as_ref().map(length),
            turned: stop.turned,
        };
        let stops = gradient.stops.iter().map(stop).collect();
        Image::Gradient(
            Gradient { shape, repeating: gradient.repeating, mixing: gradient.mixing, stops }.into(),
        )
    }
}

/// Reads one picture, or leaves the cursor where it was.
pub fn image(cursor: &mut Cursor) -> Option<Image<Length>> {
    if let Some(address) = url(cursor) {
        return Some(Image::Url(address));
    }
    let mut ahead = *cursor;
    let image = match ahead.next()? {
        Token::Ident(word) if word.eq_ignore_ascii_case("none") => Image::None,
        Token::Function(name) => {
            let name = name.to_ascii_lowercase();
            let body = ahead.block(&Token::CloseParen);
            match name.as_str() {
                "image" => {
                    let mut body = body;
                    body.trim();
                    let color = match parse_any(&mut body, None, 0) {
                        Some(color) => StopColor::Color(color),
                        None => keyword(&mut body, &[("currentcolor", ())]).map(|()| StopColor::Current)?,
                    };
                    let stops = vec![Stop { color, at: None, turned: false }];
                    let shape = Shape::Linear(0.0);
                    let gradient = Gradient { shape, repeating: false, mixing: None, stops };
                    body.is_empty().then(|| Image::Gradient(gradient.into()))?
                }
                "image-set" | "-webkit-image-set" => image_set(body)?,
                _ => Image::Gradient(gradient(&name, body)?.into()),
            }
        }
        _ => return None,
    };
    *cursor = ahead;
    Some(image)
}

/// Picks the picture made for a density of one, or the next higher one.
fn image_set(body: Cursor) -> Option<Image<Length>> {
    let mut best: Option<(f32, Image<Length>)> = None;
    for mut part in body.split_commas() {
        part.trim();
        let option = match part.peek()? {
            Token::String(address) => {
                part.next();
                Image::Url(address.as_str().into())
            }
            // Sets do not nest, and are never nothing.
            Token::Function(name) if name.to_ascii_lowercase().ends_with("image-set") => return None,
            _ => image(&mut part).filter(|image| *image != Image::None)?,
        };
        let (mut density, mut known) = (1.0, true);
        while part.skip_whitespace() {
            match part.next()? {
                Token::Dimension(n, unit) => {
                    density = match unit.as_str() {
                        "x" | "dppx" => *n,
                        "dpi" => n / 96.0,
                        "dpcm" => n * 2.54 / 96.0,
                        _ => return None,
                    }
                }
                Token::Function(name) if name.eq_ignore_ascii_case("type") => {
                    let mut kind = part.block(&Token::CloseParen);
                    kind.trim();
                    let Some(Token::String(kind)) = kind.next() else { return None };
                    let kinds = ["png", "jpeg", "gif", "webp", "bmp", "svg+xml"];
                    known = kind.strip_prefix("image/").is_some_and(|kind| kinds.contains(&kind));
                }
                _ => return None,
            }
        }
        if !part.is_empty() || density < 0.0 {
            return None;
        }
        let better = best.as_ref().is_none_or(|(other, _)| {
            if *other >= 1.0 { (1.0..*other).contains(&density) } else { density > *other }
        });
        if known && better {
            best = Some((density, option));
        }
    }
    Some(best.map_or(Image::None, |(_, image)| image))
}

/// Reads an angle, in radians.
pub fn angle(cursor: &mut Cursor) -> Option<f32> {
    let angle = match cursor.peek()? {
        Token::Number(n) if *n == 0.0 => 0.0,
        Token::Dimension(n, unit) => calc::angle(*n, unit)?,
        // Math functions already turn angles into numbers.
        _ => return calc::parse_number(cursor),
    };
    cursor.next();
    Some(angle)
}

fn word(cursor: &mut Cursor, expected: &str) -> bool {
    let found = matches!(cursor.peek(), Some(Token::Ident(word)) if word.eq_ignore_ascii_case(expected));
    if found {
        cursor.next();
        cursor.skip_whitespace();
    }
    found
}

fn gradient(name: &str, body: Cursor) -> Option<Gradient<Length>> {
    let (repeating, kind) = match name.strip_prefix("repeating-") {
        Some(kind) => (true, kind),
        None => (false, name),
    };
    let mut parts = body.split_commas();
    parts.iter_mut().for_each(Cursor::trim);
    let mut first = *parts.first()?;
    let mut mixing = interpolation(&mut first)?;
    let (shape, given) = match kind {
        "linear-gradient" => linear(&mut first)?,
        "radial-gradient" => radial(&mut first)?,
        "conic-gradient" => conic(&mut first)?,
        _ => return None,
    };
    if mixing.is_none() {
        // It can also come last.
        first.skip_whitespace();
        mixing = interpolation(&mut first)?;
    }
    if mixing.is_some() || given {
        if !first.is_empty() {
            return None;
        }
        parts.remove(0);
    }
    let conic = kind == "conic-gradient";
    let mut stops = Vec::new();
    for mut part in parts {
        let mut has_angle = false;
        let mut position = |cursor: &mut Cursor| {
            cursor.skip_whitespace();
            let mut ahead = *cursor;
            let turned = if conic { angle(&mut ahead) } else { None };
            let Some(angle) = turned else { return length(cursor).filter(|l| !conic || is_percentage(l)) };
            *cursor = ahead;
            has_angle = true;
            Some(Length::Percent(angle.to_degrees() / 3.6))
        };
        let mut at = position(&mut part);
        part.skip_whitespace();
        if at.is_some() && part.is_empty() {
            stops.push(Stop { color: StopColor::Hint, at, turned: has_angle });
            continue;
        }
        let color = match parse_any(&mut part, None, 0) {
            Some(color) => StopColor::Color(color),
            None => keyword(&mut part, &[("currentcolor", ())]).map(|()| StopColor::Current)?,
        };
        if at.is_none() {
            at = position(&mut part);
        }
        let second = at.as_ref().and_then(|_| position(&mut part));
        part.skip_whitespace();
        if !part.is_empty() {
            return None;
        }
        stops.push(Stop { color, at, turned: has_angle });
        if second.is_some() {
            stops.push(Stop { color, at: second, turned: has_angle });
        }
    }
    let hint = |stop: &Stop<Length>| stop.color == StopColor::Hint;
    let lonely = stops.first().is_none_or(hint) || stops.last().is_none_or(hint);
    if lonely || stops.windows(2).any(|pair| pair.iter().all(hint)) {
        return None;
    }
    Some(Gradient { shape, repeating, mixing, stops })
}

/// The space that colors mix in when a gradient does not say.
pub fn usual_space<L>(stops: &[Stop<L>]) -> Space {
    let is_old = |stop: &Stop<L>| !matches!(stop.color, StopColor::Color(color) if !color.legacy);
    if stops.iter().all(is_old) { Space::Srgb } else { Space::Oklab }
}

/// A gradient as a script wrote it, without what is the same as saying nothing:
/// <https://drafts.csswg.org/css-images-4/#serialization>
pub fn specified_gradient(name: &str, body: &[Token]) -> Option<String> {
    let parsed = gradient(name, Cursor::new(body))?;
    let kind = name.strip_prefix("repeating-").unwrap_or(name);
    let mut parts = Cursor::new(body).split_commas();
    parts.iter_mut().for_each(Cursor::trim);
    let first = *parts.first()?;
    // The mixing method can come before or after the shape.
    let mut start = first;
    let leading = interpolation(&mut start)?;
    let mut shape_cursor = start;
    let tokens = shape_cursor.tokens();
    let (shape, given) = match kind {
        "linear-gradient" => linear(&mut shape_cursor)?,
        "radial-gradient" => radial(&mut shape_cursor)?,
        "conic-gradient" => conic(&mut shape_cursor)?,
        _ => return None,
    };
    let used = &tokens[..tokens.len() - shape_cursor.tokens().len()];
    shape_cursor.skip_whitespace();
    let trailing = if leading.is_none() { interpolation(&mut shape_cursor)? } else { None };
    let mut head = if given { crate::cssom::write_tokens(used) } else { String::new() };
    // Two radii say that the shape is an ellipse.
    if matches!(shape, Shape::Radial { size: Extent::Radii(_), .. })
        && let Some(rest) = head.strip_prefix("ellipse ")
    {
        head = rest.to_owned();
    }
    let usual = usual_space(&parsed.stops);
    if let Some((space, method)) = parsed.mixing.filter(|pair| *pair != (usual, HueMethod::Shorter)) {
        if !head.is_empty() {
            head.push(' ');
        }
        head += &format!("in {}{}", space.name(), way(method));
    }
    let mut written: Vec<String> = Vec::new();
    if !head.is_empty() {
        written.push(head);
    }
    let drops_first = leading.is_some() || trailing.is_some() || given || parsed.mixing.is_some();
    for part in parts.iter().skip(usize::from(drops_first)) {
        written.push(crate::cssom::write_tokens(part.tokens()));
    }
    let name = name.to_ascii_lowercase();
    Some(format!("{name}({})", written.join(", ")))
}

/// The way between two hues, as it follows the name of a space.
pub fn way(method: HueMethod) -> &'static str {
    match method {
        HueMethod::Shorter => "",
        HueMethod::Longer => " longer hue",
        HueMethod::Increasing => " increasing hue",
        HueMethod::Decreasing => " decreasing hue",
    }
}

fn is_percentage(length: &Length) -> bool {
    matches!(length, Length::Percent(_) | Length::Calc(_))
}

/// The shape, and whether anything was there to describe it.
type Described = Option<(Shape<Length>, bool)>;

fn linear(cursor: &mut Cursor) -> Described {
    if let Some(angle) = angle(cursor) {
        cursor.skip_whitespace();
        return Some((Shape::Linear(angle), true));
    }
    if !word(cursor, "to") {
        return Some((Shape::Corner([0.0, 1.0]), false));
    }
    let mut corner = [0.0f32; 2];
    while let Some((axis, side)) =
        keyword(cursor, &[("left", (0, -1.0)), ("right", (0, 1.0)), ("top", (1, -1.0)), ("bottom", (1, 1.0))])
    {
        if corner[axis] != 0.0 {
            return None;
        }
        corner[axis] = side;
        cursor.skip_whitespace();
    }
    (corner != [0.0, 0.0]).then_some((Shape::Corner(corner), true))
}

const CENTER: [Length; 2] = [Length::Percent(50.0), Length::Percent(50.0)];

fn radial(cursor: &mut Cursor) -> Described {
    let (mut circle, mut size, mut radii) = (None, None, Vec::new());
    let before = cursor.tokens().len();
    loop {
        if circle.is_none()
            && let Some(shape) = keyword(cursor, &[("circle", true), ("ellipse", false)])
        {
            circle = Some(shape);
        } else if size.is_none()
            && let Some(extent) = keyword(
                cursor,
                &[
                    ("closest-side", Extent::ClosestSide),
                    ("farthest-side", Extent::FarthestSide),
                    ("closest-corner", Extent::ClosestCorner),
                    ("farthest-corner", Extent::FarthestCorner),
                ],
            )
        {
            size = Some(extent);
        } else if radii.len() < 2
            && let Some(radius) = non_negative_length(cursor)
        {
            radii.push(radius);
        } else {
            break;
        }
        cursor.skip_whitespace();
    }
    let size = match (size, radii.as_slice()) {
        (size, []) => size.unwrap_or(Extent::FarthestCorner),
        (None, [radius]) if circle != Some(false) && !matches!(radius, Length::Percent(_)) => {
            circle = Some(true);
            Extent::Radii([radius.clone(), radius.clone()])
        }
        (None, [x, y]) if circle != Some(true) => Extent::Radii([x.clone(), y.clone()]),
        _ => return None,
    };
    let at = if word(cursor, "at") { position(cursor)? } else { CENTER };
    cursor.skip_whitespace();
    let given = cursor.tokens().len() != before;
    Some((Shape::Radial { circle: circle.unwrap_or(false), size, at }, given))
}

fn conic(cursor: &mut Cursor) -> Described {
    let before = cursor.tokens().len();
    let from = if word(cursor, "from") { angle(cursor)? } else { 0.0 };
    cursor.skip_whitespace();
    let at = if word(cursor, "at") { position(cursor)? } else { CENTER };
    cursor.skip_whitespace();
    Some((Shape::Conic { from, at }, cursor.tokens().len() != before))
}

/// A distance from the far edge, as one from the near edge.
pub(super) fn from_end(length: Length) -> Length {
    let inner = match length {
        Length::Percent(n) => return Length::Percent(100.0 - n),
        Length::Calc(calc) => (*calc).clone(),
        length => Calc::Length(length),
    };
    let whole = Calc::Length(Length::Percent(100.0));
    Length::Calc(Calc::Sum(vec![whole, Calc::Scale(-1.0, inner.into())]).into())
}

/// Part of a position: a word with its axis, or a length.
#[derive(Clone, Debug)]
enum Part {
    /// The axis is 0 or 1, and missing for `center`.
    Word(Option<usize>, f32),
    Length(Length),
}

fn position_part(cursor: &mut Cursor) -> Option<Part> {
    let words = [
        ("left", (Some(0), 0.0)),
        ("right", (Some(0), 100.0)),
        ("top", (Some(1), 0.0)),
        ("bottom", (Some(1), 100.0)),
        ("center", (None, 50.0)),
    ];
    keyword(cursor, &words)
        .map(|(axis, percent)| Part::Word(axis, percent))
        .or_else(|| length(cursor).map(Part::Length))
}

/// <https://drafts.csswg.org/css-values/#typedef-position>, as the offsets of
/// each axis. Percentages are of the space left over.
pub fn position(cursor: &mut Cursor) -> Option<[Length; 2]> {
    let mut parts = *cursor;
    let place = background_position(cursor)?;
    let mut count = 0;
    parts.skip_whitespace();
    while position_part(&mut parts).is_some() {
        count += 1;
        parts.skip_whitespace();
    }
    (count != 3).then_some(place)
}

/// The same with three parts allowed, which only backgrounds have.
pub fn background_position(cursor: &mut Cursor) -> Option<[Length; 2]> {
    let mut parts = Vec::new();
    while parts.len() < 4 {
        let mut ahead = *cursor;
        ahead.skip_whitespace();
        let Some(part) = position_part(&mut ahead) else { break };
        parts.push(part);
        *cursor = ahead;
    }
    let axis = |part: &Part| if let Part::Word(axis, _) = part { *axis } else { None };
    let plain = |part: Part| match part {
        Part::Word(_, percent) => Length::Percent(percent),
        Part::Length(length) => length,
    };
    if let [x, y] = parts.as_slice() {
        let words = parts.iter().all(|part| matches!(part, Part::Word(..)));
        let swapped = axis(x) == Some(1) || axis(y) == Some(0);
        if swapped && (!words || (axis(x).is_some() && axis(x) == axis(y))) {
            return None;
        }
        if swapped {
            parts.swap(0, 1);
        }
    }
    let count = parts.len();
    let mut parts = parts.into_iter();
    match count {
        0 => None,
        1 => {
            let part = parts.next()?;
            let down = axis(&part) == Some(1);
            let value = plain(part);
            Some(if down { [Length::Percent(50.0), value] } else { [value, Length::Percent(50.0)] })
        }
        2 => Some([plain(parts.next()?), plain(parts.next()?)]),
        _ => {
            // Words that may each have an offset after them.
            let mut found: Vec<(Option<usize>, Length)> = Vec::new();
            let mut open = None;
            for part in parts {
                match (part, open.take()) {
                    (Part::Word(axis, percent), _) => {
                        found.push((axis, Length::Percent(percent)));
                        open = axis.map(|_| percent > 0.0);
                    }
                    (Part::Length(length), Some(far)) => {
                        found.last_mut()?.1 = if far { from_end(length) } else { length };
                    }
                    _ => return None,
                }
            }
            let [(first, a), (second, b)] = <[_; 2]>::try_from(found).ok()?;
            match (first, second) {
                (Some(0) | None, Some(1) | None) => Some([a, b]),
                (Some(1) | None, Some(0) | None) => Some([b, a]),
                _ => None,
            }
        }
    }
}

/// A position along one axis, whose words are `near` and `far`.
pub fn offset(cursor: &mut Cursor, near: &str, far: &str) -> Option<Length> {
    if let Some(length) = length(cursor) {
        return Some(length);
    }
    let percent = keyword(cursor, &[(near, 0.0), (far, 100.0), ("center", 50.0)])?;
    let mut ahead = *cursor;
    ahead.skip_whitespace();
    if percent != 50.0
        && let Some(length) = length(&mut ahead)
    {
        *cursor = ahead;
        return Some(if percent > 0.0 { from_end(length) } else { length });
    }
    Some(Length::Percent(percent))
}

/// A number, or a percentage as a fraction.
pub fn fraction(cursor: &mut Cursor) -> Option<f32> {
    if let Some(Token::Percentage(percent)) = cursor.peek() {
        cursor.next();
        return Some(percent / 100.0);
    }
    number(cursor)
}
