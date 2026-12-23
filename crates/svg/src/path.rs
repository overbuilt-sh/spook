//! Outlines from path data: <https://svgwg.org/svg2-draft/paths.html#PathData>

use spook_css::path::{Pen, Segment, segments};
use spook_text::OutlineCommand;
use std::f32::consts::{FRAC_PI_2, TAU};

type Point = [f32; 2];

/// Parses path data. An error ends the path there, keeping what came before.
pub fn parse_path(data: &str) -> Vec<OutlineCommand> {
    let mut commands = Vec::new();
    outline(segments(data), &mut commands, |_| {});
    commands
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

/// The same path with nothing but lines, cubic curves and ends.
pub fn normalized(data: &str) -> Vec<Segment> {
    let mut out = Vec::new();
    let mut add = |command, numbers: &[f32]| out.extend(Segment::new(command, numbers));
    let mut from = [0.0; 2];
    for command in parse_path(data) {
        match command {
            OutlineCommand::Move(to) => {
                add(b'M', &to);
                from = to;
            }
            OutlineCommand::Line(to) => {
                add(b'L', &to);
                from = to;
            }
            OutlineCommand::Quad(control, to) => {
                let [_, a, b, _] = crate::measure::raise(from, control, to);
                add(b'C', &[a[0], a[1], b[0], b[1], to[0], to[1]]);
                from = to;
            }
            OutlineCommand::Cubic(a, b, to) => {
                add(b'C', &[a[0], a[1], b[0], b[1], to[0], to[1]]);
                from = to;
            }
            // What follows starts with a point of its own, or where this does.
            OutlineCommand::Close => add(b'Z', &[]),
        }
    }
    out
}

/// The command that a path is at after a distance.
pub fn segment_at(data: &str, distance: f32) -> Option<Segment> {
    let all: Vec<Segment> = segments(data).collect();
    let (mut path, mut ends) = (Vec::new(), Vec::new());
    outline(all.iter().copied(), &mut path, |end| ends.push(end));
    let is_there = |end: &usize| crate::Track::new(&path[..*end]).length() >= distance;
    let index = ends.iter().position(is_there).unwrap_or(all.len().checked_sub(1)?);
    all.get(index).copied()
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
        if radii[0] > 0.0 && radii[1] > 0.0 {
            arc(from, to, radii, 0.0, false, true, &mut out);
        }
    }
    out.push(OutlineCommand::Close);
    out
}
