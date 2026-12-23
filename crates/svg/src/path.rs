//! <https://svgwg.org/svg2-draft/paths.html#PathData>

use spook_text::OutlineCommand;
use std::f32::consts::{FRAC_PI_2, TAU};

type Point = [f32; 2];

struct Scanner<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl Scanner<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.position).copied()
    }

    fn skip_separators(&mut self) {
        while self.peek().is_some_and(|b| b.is_ascii_whitespace() || b == b',') {
            self.position += 1;
        }
    }

    /// Numbers may touch: `1.5.5-2` is three of them.
    fn number(&mut self) -> Option<f32> {
        self.skip_separators();
        let start = self.position;
        let mut end = start;
        let at = |i: usize| self.bytes.get(i).copied();
        if matches!(at(end), Some(b'+' | b'-')) {
            end += 1;
        }
        let (mut digits, mut point) = (false, false);
        loop {
            match at(end) {
                Some(b'0'..=b'9') => digits = true,
                Some(b'.') if !point => point = true,
                _ => break,
            }
            end += 1;
        }
        if !digits {
            return None;
        }
        if matches!(at(end), Some(b'e' | b'E')) {
            let sign = usize::from(matches!(at(end + 1), Some(b'+' | b'-')));
            if at(end + 1 + sign).is_some_and(|b| b.is_ascii_digit()) {
                end += 1 + sign;
                while at(end).is_some_and(|b| b.is_ascii_digit()) {
                    end += 1;
                }
            }
        }
        self.position = end;
        let value: f32 = std::str::from_utf8(&self.bytes[start..end]).ok()?.parse().ok()?;
        Some(value.clamp(-1e6, 1e6))
    }

    /// Arc flags are single digits that need no separator.
    fn flag(&mut self) -> Option<bool> {
        self.skip_separators();
        let flag = match self.peek()? {
            b'0' => false,
            b'1' => true,
            _ => return None,
        };
        self.position += 1;
        Some(flag)
    }

    fn point(&mut self, origin: Point) -> Option<Point> {
        Some([origin[0] + self.number()?, origin[1] + self.number()?])
    }
}

/// Parses path data. An error ends the path there, keeping what came before.
pub fn parse_path(data: &str) -> Vec<OutlineCommand> {
    let mut commands = Vec::new();
    let mut scanner = Scanner { bytes: data.as_bytes(), position: 0 };
    let _ = parse(&mut scanner, &mut commands);
    commands
}

fn parse(scanner: &mut Scanner, out: &mut Vec<OutlineCommand>) -> Option<()> {
    let mut current: Point = [0.0; 2];
    let mut start = current;
    // The previous control point, for the smooth curve commands.
    let mut cubic_control = None;
    let mut quad_control = None;
    let mut command = 0;
    loop {
        scanner.skip_separators();
        let next = scanner.peek()?;
        if next.is_ascii_alphabetic() {
            scanner.position += 1;
            command = next;
        } else if matches!(command, 0 | b'z' | b'Z') {
            return None;
        }
        if out.is_empty() && !matches!(command, b'm' | b'M') {
            return None;
        }
        let origin = if command.is_ascii_lowercase() { current } else { [0.0; 2] };
        let reflect = |control: Option<Point>| {
            control.map_or(current, |c: Point| [2.0 * current[0] - c[0], 2.0 * current[1] - c[1]])
        };
        let (mut new_cubic, mut new_quad) = (None, None);
        match command.to_ascii_uppercase() {
            b'M' => {
                current = scanner.point(origin)?;
                start = current;
                out.push(OutlineCommand::Move(current));
                // Further pairs are lines.
                command = if command == b'm' { b'l' } else { b'L' };
            }
            b'L' => {
                current = scanner.point(origin)?;
                out.push(OutlineCommand::Line(current));
            }
            b'H' => {
                current[0] = origin[0] + scanner.number()?;
                out.push(OutlineCommand::Line(current));
            }
            b'V' => {
                current[1] = origin[1] + scanner.number()?;
                out.push(OutlineCommand::Line(current));
            }
            shape @ (b'C' | b'S') => {
                let first = if shape == b'C' { scanner.point(origin)? } else { reflect(cubic_control) };
                let second = scanner.point(origin)?;
                current = scanner.point(origin)?;
                new_cubic = Some(second);
                out.push(OutlineCommand::Cubic(first, second, current));
            }
            shape @ (b'Q' | b'T') => {
                let control = if shape == b'Q' { scanner.point(origin)? } else { reflect(quad_control) };
                current = scanner.point(origin)?;
                new_quad = Some(control);
                out.push(OutlineCommand::Quad(control, current));
            }
            b'A' => {
                let radii = [scanner.number()?.abs(), scanner.number()?.abs()];
                let rotation = scanner.number()?.to_radians();
                let (large, sweep) = (scanner.flag()?, scanner.flag()?);
                let end = scanner.point(origin)?;
                arc(current, end, radii, rotation, large, sweep, out);
                current = end;
            }
            b'Z' => {
                out.push(OutlineCommand::Close);
                current = start;
            }
            _ => return None,
        }
        (cubic_control, quad_control) = (new_cubic, new_quad);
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
