//! Rounded rectangles and borders.

use crate::Radii;
use crate::canvas::Bounds;
use crate::vector::Target;
use spook_css::{BorderStyle, Color};
use tiny_skia::{FillRule, LineCap, Path, PathBuilder, Stroke, StrokeDash, Transform};

/// Adds the shared outline for a box, a clip or one edge of a border.
pub fn rounded(builder: &mut PathBuilder, [left, top, right, bottom]: Bounds, radii: Radii) {
    let (width, height) = (right - left, bottom - top);
    if !(width > 0.0 && height > 0.0) {
        return;
    }
    let radii = radii.fitted([width, height]);
    if !radii.is_plain([width, height]) {
        let points: Vec<_> =
            radii.outline([width, height]).into_iter().map(|[x, y]| [left + x, top + y]).collect();
        if !points.is_empty() {
            polygon(builder, &points);
        }
        return;
    }
    let corners = [[left, top], [right, top], [right, bottom], [left, bottom]];
    builder.move_to(left + radii.lengths[0][0], top);
    for at in [1, 2, 3, 0] {
        let [x, y] = corners[at];
        let [rx, ry] = radii.lengths[at];
        if rx == 0.0 {
            builder.line_to(x, y);
            continue;
        }
        let dx = if at == 1 || at == 2 { -rx } else { rx };
        let dy = if at >= 2 { -ry } else { ry };
        let shape = radii.shapes[at];
        if shape.abs() != 1.0 {
            radii.trace(at, |[u, v]| builder.line_to(x + u * dx, y + v * dy));
            continue;
        }
        // A quarter ellipse fits a single cubic. For a scoop the control
        // points are reflected across the diagonal of the unit square.
        let k = 0.447_715_2;
        let [mut a, mut b] = if shape > 0.0 {
            [[x + dx * k, y], [x, y + dy * k]]
        } else {
            [[x + dx, y + dy * (1.0 - k)], [x + dx * (1.0 - k), y + dy]]
        };
        let (mut from, mut to) = ([x + dx, y], [x, y + dy]);
        if at == 0 || at == 2 {
            (from, to, a, b) = (to, from, b, a);
        }
        builder.line_to(from[0], from[1]);
        builder.cubic_to(a[0], a[1], b[0], b[1], to[0], to[1]);
    }
    builder.close();
}

fn inset([left, top, right, bottom]: Bounds, by: [f32; 4]) -> Bounds {
    let (left, top) = ((left + by[3]).min(right), (top + by[0]).min(bottom));
    [left, top, (right - by[1]).max(left), (bottom - by[2]).max(top)]
}

/// A border whose geometry is in one coordinate space, device pixels if
/// possible.
pub struct Border {
    pub outer: Bounds,
    pub radii: Radii,
    pub widths: [f32; 4],
    pub colors: [Color; 4],
    pub styles: [BorderStyle; 4],
}

impl Border {
    pub fn draw(&self, canvas: &mut impl Target, transform: Transform) {
        let shown = |side: usize| self.widths[side] > 0.0 && self.colors[side].a > 0;
        let mut done = [false; 4];
        for side in 0..4 {
            if done[side] || !shown(side) {
                continue;
            }
            // Sides that look the same are drawn together, so that no seam
            // shows between them.
            let (color, style) = (self.colors[side], self.styles[side]);
            let same: Vec<usize> = (side..4)
                .filter(|s| shown(*s) && self.colors[*s] == color && self.styles[*s] == style)
                .collect();
            same.iter().for_each(|s| done[*s] = true);
            match style {
                BorderStyle::None | BorderStyle::Hidden => {}
                BorderStyle::Solid => self.fill(canvas, transform, &same, [0.0, 1.0], color),
                BorderStyle::Double if same.iter().any(|s| self.widths[*s] < 3.0) => {
                    self.fill(canvas, transform, &same, [0.0, 1.0], color);
                }
                BorderStyle::Double => {
                    self.fill(canvas, transform, &same, [0.0, 1.0 / 3.0], color);
                    self.fill(canvas, transform, &same, [2.0 / 3.0, 1.0], color);
                }
                BorderStyle::Dashed | BorderStyle::Dotted => {
                    let uniform = same.iter().all(|&s| self.widths[s] == self.widths[side]);
                    if self.radii.shapes != [1.0; 4] && uniform {
                        self.dash(canvas, transform, &same);
                    } else {
                        for side in same {
                            self.dash(canvas, transform, &[side]);
                        }
                    }
                }
                BorderStyle::Inset | BorderStyle::Outset | BorderStyle::Groove | BorderStyle::Ridge => {
                    for side in same {
                        let above = matches!(side, 0 | 3);
                        let sunken = matches!(style, BorderStyle::Inset | BorderStyle::Groove);
                        let first = if above == sunken { darker(color) } else { color };
                        let second = if above == sunken { color } else { darker(color) };
                        if matches!(style, BorderStyle::Inset | BorderStyle::Outset) {
                            self.fill(canvas, transform, &[side], [0.0, 1.0], first);
                        } else {
                            self.fill(canvas, transform, &[side], [0.0, 0.5], first);
                            self.fill(canvas, transform, &[side], [0.5, 1.0], second);
                        }
                    }
                }
            }
        }
    }

    /// The corners of each side: outer start, outer end, inner end, inner start.
    fn corners(&self, side: usize, from: Bounds, to: Bounds) -> [[f32; 2]; 4] {
        let corners =
            |[left, top, right, bottom]: Bounds| [[left, top], [right, top], [right, bottom], [left, bottom]];
        let (outer, inner, next) = (corners(from), corners(to), (side + 1) % 4);
        [outer[side], outer[next], inner[next], inner[side]]
    }

    /// Fills part of some sides, between two fractions of their width.
    fn fill(
        &self,
        canvas: &mut impl Target,
        transform: Transform,
        sides: &[usize],
        [from, to]: [f32; 2],
        color: Color,
    ) {
        let at = |fraction: f32| {
            let by = self.widths.map(|w| (w * fraction).round());
            (inset(self.outer, by), self.radii.inset(by))
        };
        let ((outer, outer_radii), (inner, inner_radii)) = (at(from), at(to));
        let round = self.radii.lengths.iter().any(|r| r[0] > 0.0 && r[1] > 0.0);
        let mut trapezoids = PathBuilder::new();
        for side in sides {
            polygon(&mut trapezoids, &self.corners(*side, outer, inner));
        }
        if sides.len() < 4 && !round {
            if let Some(path) = trapezoids.finish() {
                canvas.fill(&path, color, FillRule::Winding, transform);
            }
            return;
        }
        let mut ring = PathBuilder::new();
        rounded(&mut ring, outer, outer_radii);
        rounded(&mut ring, inner, inner_radii);
        let Some(ring) = ring.finish() else { return };
        let clip =
            if sides.len() < 4 { self.wedges(sides).and_then(|p| p.transform(transform)) } else { None };
        let clipped = clip.is_some();
        if let Some(clip) = clip {
            canvas.push_clip(clip);
        }
        canvas.fill(&ring, color, FillRule::EvenOdd, transform);
        if clipped {
            canvas.pop_clip();
        }
    }

    /// The part of the box that belongs to some sides, with room for the
    /// inside of round corners.
    fn wedges(&self, sides: &[usize]) -> Option<Path> {
        let [left, top, right, bottom] = self.outer;
        let reach = ((right - left).min(bottom - top) / 2.0).max(0.0);
        let most = self.widths.iter().copied().fold(1.0, f32::max);
        let inner = inset(self.outer, self.widths.map(|w| (w / most * reach).max(0.0)));
        let mut builder = PathBuilder::new();
        for side in sides {
            polygon(&mut builder, &self.corners(*side, self.outer, inner));
        }
        builder.finish()
    }

    /// Dashes on a shaped border follow the contour halfway between the edges.
    fn dash(&self, canvas: &mut impl Target, transform: Transform, sides: &[usize]) {
        let side = sides[0];
        let width = self.widths[side];
        let dotted = self.styles[side] == BorderStyle::Dotted;
        let half = self.widths.map(|w| w / 2.0);
        let middle = inset(self.outer, half);
        let mut builder = PathBuilder::new();
        let mut clip = None;
        let length = if self.radii.shapes == [1.0; 4] {
            // Preserve the spacing of the marks on straight sides.
            let [start, end, ..] = self.corners(side, middle, middle);
            builder.move_to(start[0], start[1]);
            builder.line_to(end[0], end[1]);
            (end[0] - start[0]).abs() + (end[1] - start[1]).abs()
        } else {
            rounded(&mut builder, middle, self.radii.inset(half));
            if sides.len() < 4 {
                clip = self.wedges(sides).and_then(|p| p.transform(transform));
            }
            // The perimeter before cutting the corners bounds the number of marks.
            2.0 * (middle[2] - middle[0] + (middle[3] - middle[1]))
        };
        let mark = if dotted { 0.01 } else { width * if width < 3.0 { 3.0 } else { 2.0 } };
        let period = if dotted { width * 2.0 } else { mark * 2.0 };
        let mut stroke = Stroke { width, ..Stroke::default() };
        let count = (length / period).round().max(1.0);
        if dotted && width >= 2.0 {
            stroke.line_cap = LineCap::Round;
        } else if dotted {
            stroke.dash = StrokeDash::new(vec![width, width], 0.0);
        }
        // Marks at both ends, with even gaps in between.
        let gap = if dotted { length / count - mark } else { (length - mark) / count - mark };
        if stroke.dash.is_none() && gap > 0.0 && count < 10_000.0 {
            stroke.dash = StrokeDash::new(vec![mark, gap], 0.0);
        }
        let Some(path) = builder.finish() else { return };
        let clipped = clip.is_some();
        if let Some(clip) = clip {
            canvas.push_clip(clip);
        }
        canvas.stroke(&path, self.colors[side], &stroke, transform);
        if clipped {
            canvas.pop_clip();
        }
    }
}

fn polygon(builder: &mut PathBuilder, points: &[[f32; 2]]) {
    for (index, [x, y]) in points.iter().enumerate() {
        if index == 0 { builder.move_to(*x, *y) } else { builder.line_to(*x, *y) }
    }
    builder.close();
}

fn darker(color: Color) -> Color {
    let part = |c: u8| (f32::from(c) * 0.67) as u8;
    Color { r: part(color.r), g: part(color.g), b: part(color.b), a: color.a }
}
