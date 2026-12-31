//! Outlines of paths and shapes: <https://svgwg.org/svg2-draft/paths.html#PathData>

use spook_css::LengthPercentage;
use spook_css::path::{Pen, Segment, segments};
use spook_css::shape::{BasicShape, path_data, round_corners};
use spook_css::svg::leading_number;
use spook_text::OutlineCommand;
use std::f32::consts::{FRAC_PI_2, TAU};

type Point = [f32; 2];

/// The outline of a polygon, a path or a `shape()` in a box of this size, and
/// whether it goes by the even-odd rule. `None` for others.
pub fn of_shape(shape: &BasicShape<LengthPercentage>, size: [f32; 2]) -> Option<(Vec<OutlineCommand>, bool)> {
    Some(match shape {
        BasicShape::Polygon { even_odd, round, points } => {
            let place = |at: &[LengthPercentage; 2]| [at[0].resolve(size[0]), at[1].resolve(size[1])];
            let points: Vec<Point> = points.iter().map(place).collect();
            (polygon(&points, round.resolve(size[0])), *even_odd)
        }
        BasicShape::Path { even_odd, data } => (parse_path(data), *even_odd),
        BasicShape::Shape { even_odd, commands } => (parse_path(&path_data(commands, size)), *even_odd),
        BasicShape::Inset { .. } | BasicShape::Ellipse { .. } => return None,
    })
}

/// Lines from one point to the next, with corners of a radius.
fn polygon(points: &[Point], radius: f32) -> Vec<OutlineCommand> {
    let mut path = Vec::new();
    if radius > 0.0 {
        for [from, a, b, to] in round_corners(points, radius) {
            path.push(OutlineCommand::Line(from));
            path.push(OutlineCommand::Cubic(a, b, to));
        }
    } else {
        path.extend(points.iter().copied().map(OutlineCommand::Line));
    }
    if let Some(OutlineCommand::Line(first)) = path.first().copied() {
        path[0] = OutlineCommand::Move(first);
    }
    path.push(OutlineCommand::Close);
    path
}

/// Parses path data. An error ends the path there, keeping what came before.
pub fn parse_path(data: &str) -> Vec<OutlineCommand> {
    let mut commands = Vec::new();
    outline(segments(data), &mut commands, |_| {});
    commands
}

/// Points up to the first mistake, without one that is not complete.
pub fn points(points: &str, close: bool) -> Vec<OutlineCommand> {
    let mut path = Vec::new();
    let mut rest = points.trim_ascii_start();
    let mut first = None;
    while let Some((number, after)) = leading_number(rest) {
        rest = after.trim_ascii_start();
        rest = rest.strip_prefix(',').unwrap_or(rest).trim_ascii_start();
        match first.take() {
            None => first = Some(number),
            Some(x) if path.is_empty() => path.push(OutlineCommand::Move([x, number])),
            Some(x) => path.push(OutlineCommand::Line([x, number])),
        }
    }
    if close && !path.is_empty() {
        path.push(OutlineCommand::Close);
    }
    path
}

/// Adds the outline of path data, and calls `after` with its length after each
/// of the commands.
pub fn outline(
    segments: impl IntoIterator<Item = Segment>,
    out: &mut Vec<OutlineCommand>,
    mut after: impl FnMut(usize),
) {
    let mut pen = Pen::default();
    // The previous control point, for the smooth curve commands.
    let mut cubic_control = None;
    let mut quad_control = None;
    for segment in segments {
        let from = pen.at;
        let segment = pen.absolute(segment);
        let n = segment.values();
        let to = pen.at;
        let reflect = |control: Option<Point>| {
            control.map_or(from, |c: Point| [2.0 * from[0] - c[0], 2.0 * from[1] - c[1]])
        };
        let (mut new_cubic, mut new_quad) = (None, None);
        match segment.command {
            b'M' => out.push(OutlineCommand::Move(to)),
            b'L' | b'H' | b'V' => out.push(OutlineCommand::Line(to)),
            b'C' => {
                new_cubic = Some([n[2], n[3]]);
                out.push(OutlineCommand::Cubic([n[0], n[1]], [n[2], n[3]], to));
            }
            b'S' => {
                new_cubic = Some([n[0], n[1]]);
                out.push(OutlineCommand::Cubic(reflect(cubic_control), [n[0], n[1]], to));
            }
            b'Q' => {
                new_quad = Some([n[0], n[1]]);
                out.push(OutlineCommand::Quad([n[0], n[1]], to));
            }
            b'T' => {
                let control = reflect(quad_control);
                new_quad = Some(control);
                out.push(OutlineCommand::Quad(control, to));
            }
            b'A' => {
                let radii = [n[0].abs(), n[1].abs()];
                arc(from, to, radii, n[2].to_radians(), n[3] != 0.0, n[4] != 0.0, out);
            }
            _ => out.push(OutlineCommand::Close),
        }
        (cubic_control, quad_control) = (new_cubic, new_quad);
        after(out.len());
    }
}

/// <https://svgwg.org/svg2-draft/implnote.html#ArcConversionEndpointToCenter>
fn arc(
    from: Point,
    to: Point,
    [mut rx, mut ry]: Point,
    rotation: f32,
    large: bool,
    sweep: bool,
    out: &mut Vec<OutlineCommand>,
) {
    if from == to {
        return;
    }
    if rx == 0.0 || ry == 0.0 {
        out.push(OutlineCommand::Line(to));
        return;
    }
    let (sin, cos) = rotation.sin_cos();
    let (dx, dy) = ((from[0] - to[0]) / 2.0, (from[1] - to[1]) / 2.0);
    let (x, y) = (cos * dx + sin * dy, -sin * dx + cos * dy);
    // Radii too small to reach grow until they do.
    let reach = (x / rx).powi(2) + (y / ry).powi(2);
    if reach > 1.0 {
        rx *= reach.sqrt();
        ry *= reach.sqrt();
    }
    let denominator = (rx * y).powi(2) + (ry * x).powi(2);
    let factor = (((rx * ry).powi(2) - denominator) / denominator).max(0.0).sqrt();
    let factor = if large == sweep { -factor } else { factor };
    let (cx, cy) = (factor * rx * y / ry, -factor * ry * x / rx);
    let center =
        [cos * cx - sin * cy + (from[0] + to[0]) / 2.0, sin * cx + cos * cy + (from[1] + to[1]) / 2.0];
    let begin = ((y - cy) / ry).atan2((x - cx) / rx);
    let mut extent = ((-y - cy) / ry).atan2((-x - cx) / rx) - begin;
    if sweep && extent < 0.0 {
        extent += TAU;
    } else if !sweep && extent > 0.0 {
        extent -= TAU;
    }
    if !(begin.is_finite() && extent.is_finite()) {
        out.push(OutlineCommand::Line(to));
        return;
    }
    let steps = (extent.abs() / FRAC_PI_2).ceil().max(1.0);
    let step = extent / steps;
    let handle = 4.0 / 3.0 * (step / 4.0).tan();
    let place =
        |x: f32, y: f32| [center[0] + cos * rx * x - sin * ry * y, center[1] + sin * rx * x + cos * ry * y];
    for index in 0..steps as u32 {
        let (s0, c0) = (begin + step * index as f32).sin_cos();
        let (s1, c1) = (begin + step * (index + 1) as f32).sin_cos();
        out.push(OutlineCommand::Cubic(
            place(c0 - handle * s0, s0 + handle * c0),
            place(c1 + handle * s1, s1 - handle * c1),
            place(c1, s1),
        ));
    }
}

pub fn ellipse([cx, cy]: Point, [rx, ry]: Point) -> Vec<OutlineCommand> {
    let mut out = vec![OutlineCommand::Move([cx + rx, cy])];
    // Two halves, as an arc cannot end where it starts.
    arc([cx + rx, cy], [cx - rx, cy], [rx, ry], 0.0, false, true, &mut out);
    arc([cx - rx, cy], [cx + rx, cy], [rx, ry], 0.0, false, true, &mut out);
    out.push(OutlineCommand::Close);
    out
}

/// A rectangle with rounded corners, clockwise from the top left.
pub fn rounded([x, y, width, height]: [f32; 4], radii: [Point; 4]) -> Vec<OutlineCommand> {
    let (right, bottom) = (x + width, y + height);
    // A corner is square unless both of its radii are positive.
    let radii = radii.map(|radii| if radii[0] > 0.0 && radii[1] > 0.0 { radii } else { [0.0; 2] });
    let [top_left, top_right, bottom_right, bottom_left] = radii;
    let mut out = vec![OutlineCommand::Move([x + top_left[0], y])];
    let corners = [
        ([right - top_right[0], y], [right, y + top_right[1]], top_right),
        ([right, bottom - bottom_right[1]], [right - bottom_right[0], bottom], bottom_right),
        ([x + bottom_left[0], bottom], [x, bottom - bottom_left[1]], bottom_left),
        ([x, y + top_left[1]], [x + top_left[0], y], top_left),
    ];
    for (from, to, radii) in corners {
        out.push(OutlineCommand::Line(from));
        if radii[0] > 0.0 {
            arc(from, to, radii, 0.0, false, true, &mut out);
        }
    }
    out.push(OutlineCommand::Close);
    out
}

/// How many lines stand in for a curve.
const STEPS: u8 = 32;

/// Turns an outline into straight lines from one point to another.
pub fn flatten(path: &[OutlineCommand]) -> Vec<[[f32; 2]; 2]> {
    let mut lines = Vec::new();
    let (mut start, mut at) = ([0.0; 2], [0.0; 2]);
    for command in path {
        let from = at;
        let mut curve = |points: [[f32; 2]; 4]| {
            for step in 1..=STEPS {
                let t = f32::from(step) / f32::from(STEPS);
                let u = 1.0 - t;
                let weights = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
                let to = [0, 1].map(|axis| (0..4).map(|i| points[i][axis] * weights[i]).sum());
                lines.push([std::mem::replace(&mut at, to), to]);
            }
        };
        match *command {
            OutlineCommand::Quad(control, to) => {
                let near = |end: [f32; 2]| [0, 1].map(|axis| end[axis] + (control[axis] - end[axis]) / 1.5);
                curve([from, near(from), near(to), to]);
            }
            OutlineCommand::Cubic(a, b, to) => {
                curve([from, a, b, to]);
            }
            OutlineCommand::Line(to) => lines.push([std::mem::replace(&mut at, to), to]),
            OutlineCommand::Close => lines.push([std::mem::replace(&mut at, start), start]),
            OutlineCommand::Move(to) => {
                lines.push([at, start]);
                (start, at) = (to, to);
            }
        }
    }
    lines.push([at, start]);
    lines
}
