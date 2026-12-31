//! Cuts outlines to where they can be seen. The rasterizer computes with
//! 16-bit coordinates, and fails for outlines that are much larger.

use std::borrow::Cow;
use tiny_skia::{Path, PathBuilder, PathSegment, Point, Stroke, StrokeDash};

/// Outlines within this many pixels stay as they are.
pub const LIMIT: f32 = 8000.0;
/// How far around the visible area outlines are kept, which is enough for any
/// shadow.
const MARGIN: f64 = 1000.0;
const MAX_STEPS: f64 = 256.0;

type Place = [f64; 2];

fn is_large(path: &Path) -> bool {
    let b = path.bounds();
    [b.left(), b.top(), b.right(), b.bottom()].iter().any(|n| n.abs() > LIMIT)
}

/// Returns an outline that is filled in the same way within the given width
/// and height, or `None` if there is nothing to fill.
pub fn trimmed(path: &Path, width: u32, height: u32) -> Option<Cow<'_, Path>> {
    if !is_large(path) {
        return Some(Cow::Borrowed(path));
    }
    let mut out = PathBuilder::new();
    let mut polygon = Vec::new();
    let mut finish = |polygon: &mut Vec<Place>| {
        for (axis, limit, sign) in [
            (0, -MARGIN, 1.0),
            (1, -MARGIN, 1.0),
            (0, f64::from(width) + MARGIN, -1.0),
            (1, f64::from(height) + MARGIN, -1.0),
        ] {
            *polygon = cut(polygon, axis, limit, sign);
        }
        let mut points = polygon.drain(..).map(|[x, y]| (x as f32, y as f32));
        if let Some((x, y)) = points.next() {
            out.move_to(x, y);
            points.for_each(|(x, y)| out.line_to(x, y));
            out.close();
        }
    };
    let place = |p: Point| [f64::from(p.x), f64::from(p.y)];
    for segment in path.segments() {
        let from = polygon.last().copied().unwrap_or_default();
        match segment {
            PathSegment::MoveTo(p) => {
                finish(&mut polygon);
                polygon.push(place(p));
            }
            PathSegment::LineTo(p) => polygon.push(place(p)),
            PathSegment::QuadTo(a, p) => {
                let (a, p) = (place(a), place(p));
                flatten(&mut polygon, [from, middle(from, a), middle(p, a), p]);
            }
            PathSegment::CubicTo(a, b, p) => flatten(&mut polygon, [from, place(a), place(b), place(p)]),
            // What follows starts where this part did.
            PathSegment::Close => {
                let start = polygon.first().copied();
                finish(&mut polygon);
                polygon.extend(start);
            }
        }
    }
    finish(&mut polygon);
    out.finish().map(Cow::Owned)
}

/// Splits long curves. The rasterizer is up to an eighth of a pixel off for any
/// of them, which shows where they are nearly flat.
pub fn fine(path: Cow<'_, Path>) -> Cow<'_, Path> {
    /// Curves that bend less than this many pixels stay as they are.
    const SMALL: f64 = 4.0;
    /// How far off lines may be.
    const TOLERANCE: f64 = 0.02;
    let bend = |a: Place, b: Place, c: Place| (a[0] - 2.0 * b[0] + c[0]).hypot(a[1] - 2.0 * b[1] + c[1]);
    let place = |p: Point| [f64::from(p.x), f64::from(p.y)];
    let bends = |from: Point, segment: PathSegment| {
        let from = place(from);
        match segment {
            PathSegment::QuadTo(a, p) => 2.0 * bend(from, place(a), place(p)),
            PathSegment::CubicTo(a, b, p) => {
                let (a, b, p) = (place(a), place(b), place(p));
                6.0 * bend(from, a, b).max(bend(a, b, p))
            }
            _ => 0.0,
        }
    };
    // Where a segment ends, if its part of the path has started at a point.
    let end = |segment: PathSegment, start: Point| match segment {
        PathSegment::MoveTo(p)
        | PathSegment::LineTo(p)
        | PathSegment::QuadTo(_, p)
        | PathSegment::CubicTo(_, _, p) => p,
        PathSegment::Close => start,
    };
    let (mut start, mut from) = (Point::zero(), Point::zero());
    let is_split = path.segments().any(|segment| {
        if let PathSegment::MoveTo(p) = segment {
            start = p;
        }
        let last = std::mem::replace(&mut from, end(segment, start));
        bends(last, segment) > 8.0 * SMALL
    });
    if !is_split {
        return path;
    }
    let mut out = PathBuilder::new();
    let mut points = Vec::new();
    (start, from) = (Point::zero(), Point::zero());
    for segment in path.segments() {
        // This is the most that the second derivative can be.
        let most = bends(from, segment);
        let steps = (most / (8.0 * TOLERANCE)).sqrt().ceil().min(MAX_STEPS);
        let (is_long, last) = (most > 8.0 * SMALL, place(from));
        match segment {
            PathSegment::MoveTo(p) => {
                out.move_to(p.x, p.y);
                start = p;
            }
            PathSegment::LineTo(p) => out.line_to(p.x, p.y),
            PathSegment::QuadTo(a, p) if is_long => {
                let (a, p) = (place(a), place(p));
                divide(&mut points, [last, middle(last, a), middle(p, a), p], steps);
            }
            PathSegment::CubicTo(a, b, p) if is_long => {
                divide(&mut points, [last, place(a), place(b), place(p)], steps);
            }
            PathSegment::QuadTo(a, p) => out.quad_to(a.x, a.y, p.x, p.y),
            PathSegment::CubicTo(a, b, p) => out.cubic_to(a.x, a.y, b.x, b.y, p.x, p.y),
            PathSegment::Close => out.close(),
        }
        points.drain(..).for_each(|[x, y]| out.line_to(x as f32, y as f32));
        from = end(segment, start);
    }
    out.finish().map_or(path, Cow::Owned)
}

/// Two thirds of the way.
fn middle(from: Place, to: Place) -> Place {
    [0, 1].map(|axis| from[axis] + (to[axis] - from[axis]) * 2.0 / 3.0)
}

/// Returns the outline of a stroke. Its own dash pattern is not used, and
/// `dash` only if that makes a reasonable number of dashes.
pub fn stroked(path: &Path, stroke: &Stroke, dash: Option<(&StrokeDash, f32)>, scale: f32) -> Option<Path> {
    const MAX_DASHES: f32 = 100_000.0;
    let scale = if scale.is_finite() { scale.clamp(1e-3, 1e3) } else { 1.0 };
    let flat = if is_large(path) { Some(flattened(path)?) } else { None };
    let path = flat.as_ref().unwrap_or(path);
    let dash = dash.filter(|(_, period)| length(path) / period <= MAX_DASHES);
    let dashed = match dash {
        Some((dash, _)) => Some(path.dash(dash, scale)?),
        None => None,
    };
    let stroke = Stroke { width: stroke.width.min(FAR), dash: None, ..stroke.clone() };
    dashed.as_ref().unwrap_or(path).stroke(&stroke, scale)
}

/// How far away a line that is stroked may go.
const FAR: f32 = 1e6;

/// Strokes of huge curves cannot be computed, but those of lines can.
fn flattened(path: &Path) -> Option<Path> {
    let mut out = PathBuilder::new();
    let (mut start, mut last) = ([0.0; 2], [0.0; 2]);
    let near = |[x, y]: Place| [x as f32, y as f32].map(|n| n.clamp(-FAR, FAR));
    let place = |p: Point| [f64::from(p.x), f64::from(p.y)];
    for segment in path.segments() {
        let mut points = Vec::new();
        match segment {
            PathSegment::MoveTo(p) => {
                (start, last) = (place(p), place(p));
                let [x, y] = near(last);
                out.move_to(x, y);
            }
            PathSegment::LineTo(p) => points.push(place(p)),
            PathSegment::QuadTo(a, p) => {
                let (a, p) = (place(a), place(p));
                flatten(&mut points, [last, middle(last, a), middle(p, a), p]);
            }
            PathSegment::CubicTo(a, b, p) => flatten(&mut points, [last, place(a), place(b), place(p)]),
            PathSegment::Close => {
                out.close();
                last = start;
            }
        }
        for point in points {
            let [x, y] = near(point);
            out.line_to(x, y);
            last = point;
        }
    }
    out.finish()
}

/// The length of a path, or somewhat more if it has curves.
fn length(path: &Path) -> f32 {
    let points = path.points();
    points.windows(2).map(|pair| (pair[1].x - pair[0].x).hypot(pair[1].y - pair[0].y)).sum()
}

fn flatten(polygon: &mut Vec<Place>, curve: [Place; 4]) {
    let [a, b, c, d] = curve;
    let size =
        [b, c, d].iter().flat_map(|p| [p[0] - a[0], p[1] - a[1]]).fold(0.0, |most: f64, n| most.max(n.abs()));
    divide(polygon, curve, size.sqrt().clamp(8.0, MAX_STEPS).ceil());
}

/// Adds the ends of a number of lines that are along a curve.
fn divide(polygon: &mut Vec<Place>, [a, b, c, d]: [Place; 4], steps: f64) {
    for step in 1..=steps as u32 {
        let t = f64::from(step) / steps;
        let s = 1.0 - t;
        polygon.push([0, 1].map(|axis| {
            s * s * s * a[axis] + 3.0 * s * s * t * b[axis] + 3.0 * s * t * t * c[axis] + t * t * t * d[axis]
        }));
    }
}

/// Keeps what is on one side of a line, as Sutherland and Hodgman do.
fn cut(polygon: &[Place], axis: usize, limit: f64, sign: f64) -> Vec<Place> {
    let is_inside = |p: &Place| (p[axis] - limit) * sign >= 0.0;
    let mut kept = Vec::with_capacity(polygon.len());
    let Some(mut last) = polygon.last() else { return kept };
    for point in polygon {
        if is_inside(point) != is_inside(last) {
            let t = (limit - last[axis]) / (point[axis] - last[axis]);
            let mut crossing = [0, 1].map(|axis| last[axis] + (point[axis] - last[axis]) * t);
            crossing[axis] = limit;
            kept.push(crossing);
        }
        if is_inside(point) {
            kept.push(*point);
        }
        last = point;
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;
    use tiny_skia::{FillRule, Mask, Transform};

    #[test]
    fn the_visible_part_stays() {
        // A triangle whose long side goes through the middle.
        let mut path = PathBuilder::new();
        path.move_to(-1e6, -1e6);
        path.line_to(1e6, 1e6);
        path.line_to(-1e6, 1e6);
        path.close();
        let path = path.finish().unwrap();
        let path = trimmed(&path, 100, 100).unwrap();
        assert!(!is_large(&path));
        let mut mask = Mask::new(100, 100).unwrap();
        mask.fill_path(&path, FillRule::Winding, false, Transform::identity());
        let at = |x: usize, y: usize| mask.data()[y * 100 + x];
        assert_eq!([at(10, 80), at(48, 52), at(52, 48), at(80, 10)], [255, 255, 0, 0]);
    }

    #[test]
    fn only_long_curves_are_split() {
        let quarters = |sizes: &[f32]| {
            let mut path = PathBuilder::new();
            for size in sizes {
                let handle = size * 0.5523;
                path.move_to(*size, 0.0);
                path.cubic_to(*size, handle, handle, *size, 0.0, *size);
                path.close();
            }
            path.finish().unwrap()
        };
        let small = quarters(&[3.0, 4.0]);
        assert!(matches!(fine(Cow::Borrowed(&small)), Cow::Borrowed(_)));
        // One that comes last counts too, and the small one before it stays.
        let mixed = quarters(&[3.0, 150.0]);
        let split = fine(Cow::Borrowed(&mixed));
        let count = |path: &Path| path.segments().count();
        assert!(count(&split) > count(&mixed));
        let first = count(&quarters(&[3.0]));
        assert!(split.segments().take(first).eq(mixed.segments().take(first)));
    }

    #[test]
    fn what_is_far_away_is_nothing() {
        let far = tiny_skia::Rect::from_xywh(1e9, 1e9, 1e9, 1e9).unwrap();
        assert!(trimmed(&PathBuilder::from_rect(far), 100, 100).is_none());
    }
}
