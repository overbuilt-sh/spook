//! Gradients as WebKit had them first, which many old sites still use:
//! <https://compat.spec.whatwg.org/#css-image-type>

use super::Length;
use super::image::{CENTER, Extent, Gradient, Shape, Stop, StopColor, angle, fraction, position, stop_color};
use super::property::{keyword, non_negative_length, number};
use crate::syntax::{Cursor, Token};
use std::f32::consts::FRAC_PI_2;

/// The shape of a gradient whose name starts with `-webkit-`, and how many of the
/// parts were about that.
pub fn shape(kind: &str, parts: &[Cursor]) -> Option<(Shape<Length>, usize)> {
    match kind {
        "linear-gradient" => linear(*parts.first()?),
        "radial-gradient" => radial(parts),
        _ => None,
    }
}

/// Words say where it comes from. Angles go the other way around, from the right.
fn linear(mut cursor: Cursor) -> Option<(Shape<Length>, usize)> {
    if let Some(angle) = angle(&mut cursor) {
        cursor.skip_whitespace();
        return cursor.is_empty().then_some((Shape::Linear(FRAC_PI_2 - angle), 1));
    }
    let sides = [("left", (0, -1.0)), ("right", (0, 1.0)), ("top", (1, -1.0)), ("bottom", (1, 1.0))];
    let mut from = [0.0f32; 2];
    while let Some((axis, side)) = keyword(&mut cursor, &sides) {
        if from[axis] != 0.0 {
            return None;
        }
        from[axis] = side;
        cursor.skip_whitespace();
    }
    match from {
        [0.0, 0.0] => Some((Shape::Corner([0.0, 1.0]), 0)),
        _ if !cursor.is_empty() => None,
        // From one corner right to the other one.
        [x, y] if x != 0.0 && y != 0.0 => {
            let place = |side: f32| Length::Percent(50.0 + 50.0 * side);
            Some((Shape::Between([place(x), place(y)], [place(-x), place(-y)]), 1))
        }
        [x, y] => Some((Shape::Corner([0.0 - x, 0.0 - y]), 1)),
    }
}

fn radial(parts: &[Cursor]) -> Option<(Shape<Length>, usize)> {
    let mut used = 0;
    let whole = |mut cursor: Cursor| {
        let at = position(&mut cursor)?;
        cursor.skip_whitespace();
        cursor.is_empty().then_some(at)
    };
    let at = parts.first().and_then(|part| whole(*part));
    used += usize::from(at.is_some());
    let form = parts.get(used).and_then(|part| form(*part));
    used += usize::from(form.is_some());
    let (circle, size) = form.unwrap_or((false, Extent::FarthestCorner));
    Some((Shape::Radial { circle, size, at: at.unwrap_or(CENTER) }, used))
}

/// Whether it is a circle, and how far it reaches.
fn form(mut cursor: Cursor) -> Option<(bool, Extent<Length>)> {
    if let Some(x) = non_negative_length(&mut cursor) {
        cursor.skip_whitespace();
        let y = non_negative_length(&mut cursor)?;
        cursor.skip_whitespace();
        return cursor.is_empty().then_some((false, Extent::Radii([x, y])));
    }
    let sizes = [
        ("closest-side", Extent::ClosestSide),
        ("contain", Extent::ClosestSide),
        ("farthest-side", Extent::FarthestSide),
        ("closest-corner", Extent::ClosestCorner),
        ("farthest-corner", Extent::FarthestCorner),
        ("cover", Extent::FarthestCorner),
    ];
    let (mut circle, mut size) = (None, None);
    while !cursor.is_empty() {
        if let Some(shape) = keyword(&mut cursor, &[("circle", true), ("ellipse", false)]) {
            if circle.replace(shape).is_some() {
                return None;
            }
        } else if size.replace(keyword(&mut cursor, &sizes)?).is_some() {
            return None;
        }
        cursor.skip_whitespace();
    }
    Some((circle.unwrap_or(false), size.unwrap_or(Extent::FarthestCorner)))
}

/// What is in the parentheses of `-webkit-gradient()`, which goes from one point or
/// circle to another one. Circles have to be around the same point.
pub fn between(body: Cursor) -> Option<Gradient<Length>> {
    let mut parts = body.split_commas();
    parts.iter_mut().for_each(Cursor::trim);
    let mut parts = parts.into_iter();
    let is_radial = {
        let mut kind = parts.next()?;
        let is_radial = keyword(&mut kind, &[("linear", false), ("radial", true)])?;
        kind.is_empty().then_some(is_radial)?
    };
    let start = point(parts.next()?)?;
    let first = if is_radial { radius(parts.next()?)? } else { 0.0 };
    let end = point(parts.next()?)?;
    let last = if is_radial { radius(parts.next()?)? } else { 0.0 };
    let mut stops = parts.map(stop).collect::<Option<Vec<_>>>()?;
    if stops.is_empty() {
        return None;
    }
    stops.sort_by(|a, b| a.0.total_cmp(&b.0));
    let shape = if !is_radial {
        Shape::Between(start, end)
    } else if start == end {
        let radius = Length::Px(first.max(last));
        Shape::Radial { circle: true, size: Extent::Radii([radius.clone(), radius]), at: start }
    } else {
        return None;
    };
    if is_radial && last < first {
        stops.reverse();
    }
    let place = |at: f32| match is_radial {
        true => Length::Px(first + (last - first) * at),
        false => Length::Percent(at * 100.0),
    };
    let stops = stops.into_iter().map(|(at, color)| Stop { color, at: Some(place(at)), turned: false });
    Some(Gradient { shape, repeating: false, mixing: None, stops: stops.collect() })
}

/// Numbers are pixels.
fn point(mut cursor: Cursor) -> Option<[Length; 2]> {
    let mut next = |near: &str, far: &str| {
        cursor.skip_whitespace();
        if let Some(Token::Percentage(percent)) = cursor.peek() {
            cursor.next();
            return Some(Length::Percent(*percent));
        }
        let words = [(near, 0.0), ("center", 50.0), (far, 100.0)];
        let word = keyword(&mut cursor, &words).map(Length::Percent);
        word.or_else(|| number(&mut cursor).map(Length::Px))
    };
    let point = [next("left", "right")?, next("top", "bottom")?];
    cursor.is_empty().then_some(point)
}

fn radius(mut cursor: Cursor) -> Option<f32> {
    let radius = number(&mut cursor).filter(|radius| *radius >= 0.0)?;
    cursor.is_empty().then_some(radius)
}

/// `from(red)`, `to(red)` or `color-stop(50%, red)`
fn stop(mut cursor: Cursor) -> Option<(f32, StopColor)> {
    let Token::Function(name) = cursor.next()? else { return None };
    let mut body = cursor.block(&Token::CloseParen);
    if !cursor.is_empty() {
        return None;
    }
    let at = match name.to_ascii_lowercase().as_str() {
        "from" => 0.0,
        "to" => 1.0,
        "color-stop" => {
            body.skip_whitespace();
            let at = fraction(&mut body)?;
            body.skip_whitespace();
            matches!(body.next()?, Token::Comma).then_some(at)?
        }
        _ => return None,
    };
    body.trim();
    let color = stop_color(&mut body)?;
    body.is_empty().then_some((at, color))
}
