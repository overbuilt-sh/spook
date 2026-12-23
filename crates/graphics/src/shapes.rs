//! Rounded rectangles and borders.

use crate::Radii;
use crate::canvas::{Bounds, Canvas};
use spook_css::{BorderStyle, Color};
use tiny_skia::{FillRule, LineCap, Path, PathBuilder, Stroke, StrokeDash, Transform};

/// Adds a rectangle with elliptical corners.
pub fn rounded(builder: &mut PathBuilder, [left, top, right, bottom]: Bounds, radii: Radii) {
    let (width, height) = (right - left, bottom - top);
    if !(width > 0.0 && height > 0.0) {
        return;
    }
    // Radii that do not fit shrink together.
    let sums = [
        (width, radii[0][0] + radii[1][0]),
        (height, radii[1][1] + radii[2][1]),
        (width, radii[2][0] + radii[3][0]),
        (height, radii[3][1] + radii[0][1]),
    ];
    let fit = sums.iter().filter(|(_, sum)| *sum > 0.0).map(|(side, sum)| side / sum).fold(1.0, f32::min);
    // A corner is square unless both of its radii are positive.
    let [a, b, c, d] = radii.map(|r| if r[0] > 0.0 && r[1] > 0.0 { r.map(|n| n * fit) } else { [0.0; 2] });
    // Distance of cubic control points that approximates a quarter circle.
    let k = 0.447_715_2;
    let start = [left + a[0], top];
    builder.move_to(start[0], start[1]);
    builder.line_to(right - b[0], top);
    curve(builder, b, [right - b[0] * k, top], [right, top + b[1] * k], [right, top + b[1]]);
    builder.line_to(right, bottom - c[1]);
    curve(builder, c, [right, bottom - c[1] * k], [right - c[0] * k, bottom], [right - c[0], bottom]);
    builder.line_to(left + d[0], bottom);
    curve(builder, d, [left + d[0] * k, bottom], [left, bottom - d[1] * k], [left, bottom - d[1]]);
    builder.line_to(left, top + a[1]);
    curve(builder, a, [left, top + a[1] * k], [left + a[0] * k, top], start);
    builder.close();
}

fn curve(builder: &mut PathBuilder, radii: [f32; 2], c1: [f32; 2], c2: [f32; 2], end: [f32; 2]) {
    if radii[0] > 0.0 {
        builder.cubic_to(c1[0], c1[1], c2[0], c2[1], end[0], end[1]);
    }
}

/// Radii of an edge `by` (top, right, bottom, left) further inside.
pub fn shrink(radii: Radii, by: [f32; 4]) -> Radii {
    let [top, right, bottom, left] = by;
    let insets = [[left, top], [right, top], [right, bottom], [left, bottom]];
    let mut out = radii;
    for (radius, inset) in out.iter_mut().zip(insets) {
        *radius = [(radius[0] - inset[0]).max(0.0), (radius[1] - inset[1]).max(0.0)];
    }
    out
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
    pub fn draw(&self, canvas: &mut Canvas, transform: Transform) {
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
                    for side in same {
                        self.dash(canvas, transform, side);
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
        canvas: &mut Canvas,
        transform: Transform,
        sides: &[usize],
        [from, to]: [f32; 2],
        color: Color,
    ) {
        let at = |fraction: f32| {
            let by = self.widths.map(|w| (w * fraction).round());
            (inset(self.outer, by), shrink(self.radii, by))
        };
        let ((outer, outer_radii), (inner, inner_radii)) = (at(from), at(to));
        let paint = canvas.paint(color, true);
        let round = self.radii.iter().any(|r| r[0] > 0.0 && r[1] > 0.0);
        let mut trapezoids = PathBuilder::new();
        for side in sides {
            polygon(&mut trapezoids, &self.corners(*side, outer, inner));
        }
        if sides.len() < 4 && !round {
            if let Some(path) = trapezoids.finish() {
                canvas.fill_path(&path, &paint, FillRule::Winding, transform);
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
            canvas.push_clip_path(clip, FillRule::Winding);
        }
        canvas.fill_path(&ring, &paint, FillRule::EvenOdd, transform);
        if clipped {
            canvas.pop();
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

    /// Draws one side as a dashed line down its middle.
    fn dash(&self, canvas: &mut Canvas, transform: Transform, side: usize) {
        let width = self.widths[side];
        let dotted = self.styles[side] == BorderStyle::Dotted;
        let middle = inset(self.outer, self.widths.map(|w| w / 2.0));
        let [start, end, ..] = self.corners(side, middle, middle);
        // The ends reach into the corners, which both sides may draw.
        let length = (end[0] - start[0]).abs() + (end[1] - start[1]).abs();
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
        let mut builder = PathBuilder::new();
        builder.move_to(start[0], start[1]);
        builder.line_to(end[0], end[1]);
        if let Some(path) = builder.finish() {
            let paint = canvas.paint(self.colors[side], true);
            canvas.stroke_path(&path, &paint, &stroke, transform);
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
