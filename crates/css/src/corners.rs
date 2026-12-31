//! Border corners: <https://drafts.csswg.org/css-borders-4/#corner-shaping>.
//! What is drawn, what clips and what the mouse can hit all get it from here.

use std::f32::consts::{FRAC_1_SQRT_2, SQRT_2};

pub(crate) const PHYSICAL: [&str; 4] = [
    "corner-top-left-shape",
    "corner-top-right-shape",
    "corner-bottom-right-shape",
    "corner-bottom-left-shape",
];
pub(crate) const LOGICAL: [&str; 4] =
    ["corner-start-start-shape", "corner-start-end-shape", "corner-end-end-shape", "corner-end-start-shape"];

/// Shorthands for one side run left to right or top to bottom. Logical ones
/// run from start to end along the other axis.
pub(crate) fn shape_indices(name: &str) -> Option<&'static [u8]> {
    Some(match name {
        "corner-shape" => &[0, 1, 2, 3],
        "corner-top-shape" | "corner-block-start-shape" => &[0, 1],
        "corner-right-shape" | "corner-inline-end-shape" => &[1, 2],
        "corner-bottom-shape" | "corner-block-end-shape" => &[3, 2],
        "corner-left-shape" | "corner-inline-start-shape" => &[0, 3],
        _ => return None,
    })
}

/// The corners of a shorthand like `border-top-radius`, in the same order:
/// <https://drafts.csswg.org/css-borders-4/#corner-sizing-side-shorthands>
pub(crate) fn side_radii(name: &str) -> Option<&'static [u8]> {
    Some(match name.strip_prefix("border-")?.strip_suffix("-radius")? {
        "top" | "block-start" => &[0, 1],
        "right" | "inline-end" => &[1, 2],
        "bottom" | "block-end" => &[3, 2],
        "left" | "inline-start" => &[0, 3],
        _ => return None,
    })
}

/// Position of the curve on its diagonal, measured from the center of the
/// ellipse. Negative parameters reflect the curve across the bevel.
fn half_corner(k: f32) -> f64 {
    let half = 0.5_f64.powf((-f64::from(k).abs()).exp2());
    if k < 0.0 { 1.0 - half } else { half }
}

/// <https://drafts.csswg.org/css-borders-4/#corner-shape-interpolation>
pub(crate) fn interpolate(a: f32, b: f32, at: f32) -> f32 {
    if at == 0.0 || at == 1.0 {
        return if at == 0.0 { a } else { b };
    }
    let (a, b) = (half_corner(a), half_corner(b));
    let half = (a + (b - a) * f64::from(at)).clamp(0.0, 1.0);
    if half == 0.5 {
        return 0.0;
    }
    // Invert half = 2^(-1 / n), with n = 2^|k|.
    let n = -1.0 / half.max(1.0 - half).log2();
    let k = n.abs().log2() as f32;
    if half < 0.5 { -k } else { k }
}

/// Used lengths and superellipse parameters, clockwise from the top left.
/// The parameters stay the same when the drawing is scaled.
#[derive(Clone, Copy, Debug)]
pub struct Radii {
    pub lengths: [[f32; 2]; 4],
    pub shapes: [f32; 4],
    /// How much further in than the box with these radii this edge is, across
    /// and down. Only for shapes that change with the distance, as others just
    /// get other radii.
    pub insets: [[f32; 2]; 4],
    /// Whether the radii were made to fit in the box that has them. What is
    /// further in or out keeps to their curves then.
    is_fitted: bool,
}

impl PartialEq for Radii {
    fn eq(&self, other: &Self) -> bool {
        (self.lengths, self.shapes, self.insets) == (other.lengths, other.shapes, other.insets)
    }
}

impl Default for Radii {
    fn default() -> Self {
        Self::round(0.0)
    }
}

impl From<[[f32; 2]; 4]> for Radii {
    fn from(lengths: [[f32; 2]; 4]) -> Self {
        Self::new(lengths, [1.0; 4])
    }
}

impl Radii {
    pub fn new(lengths: [[f32; 2]; 4], shapes: [f32; 4]) -> Self {
        Self { lengths, shapes, insets: [[0.0; 2]; 4], is_fitted: false }
    }

    pub fn round(radius: f32) -> Self {
        [[radius; 2]; 4].into()
    }

    pub fn scaled(self, [sx, sy]: [f32; 2]) -> Self {
        let scale = |list: [[f32; 2]; 4]| list.map(|[x, y]| [x * sx, y * sy]);
        Self { lengths: scale(self.lengths), insets: scale(self.insets), ..self }
    }

    /// Corners of the inner edge, with insets in top, right, bottom, left order.
    pub fn inset(mut self, [top, right, bottom, left]: [f32; 4]) -> Self {
        let sides = [[left, top], [right, top], [right, bottom], [left, bottom]];
        (0..4).for_each(|at| self.move_in(at, sides[at]));
        self
    }

    /// <https://drafts.csswg.org/css-borders-4/#corner-shape-rendering>
    fn move_in(&mut self, at: usize, by: [f32; 2]) {
        let radius = &mut self.lengths[at];
        if radius[0] <= 0.0 || radius[1] <= 0.0 {
            *radius = [0.0; 2];
        } else if self.shapes[at] >= 1.0 {
            *radius = [0, 1].map(|i| (radius[i] - by[i]).max(0.0));
        } else {
            self.insets[at] = [0, 1].map(|i| self.insets[at][i] + by[i]);
        }
    }

    /// Corners of something further out from a box of this size, by top, right,
    /// bottom and left. Sharp ones stay sharp, and nearly sharp ones change
    /// little: <https://drafts.csswg.org/css-backgrounds/#shadow-shape>
    pub fn grown(mut self, [top, right, bottom, left]: [f32; 4], [width, height]: [f32; 2]) -> Self {
        let sides = [[left, top], [right, top], [right, bottom], [left, bottom]];
        for (at, by) in sides.into_iter().enumerate() {
            let radius = self.lengths[at];
            // How much of the box is part of the corners.
            let coverage = 2.0 * (radius[0] / width).min(radius[1] / height);
            let inset = [0, 1].map(|i| {
                let (radius, by) = (radius[i], by[i]);
                let share = match by <= 0.0 || radius > by || coverage > 1.0 {
                    true => 1.0,
                    false => 1.0 - (1.0 - radius / by).powi(3) * (1.0 - coverage.powi(3)),
                };
                -by * share
            });
            self.move_in(at, inset);
        }
        self
    }

    /// Corners that are nearly sharp stay so at the margin edge:
    /// <https://drafts.csswg.org/css-shapes/#valdef-shape-box-margin-box>
    pub fn margin(mut self, [top, right, bottom, left]: [f32; 4]) -> Self {
        let sides = [[left, top], [right, top], [right, bottom], [left, bottom]];
        for (at, by) in sides.into_iter().enumerate() {
            let radius = self.lengths[at];
            let inset = [0, 1].map(|i| {
                let (radius, by) = (radius[i], by[i]);
                let share = if by > radius { 1.0 + (radius / by - 1.0).powi(3) } else { 1.0 };
                -by * share
            });
            self.move_in(at, inset);
        }
        self
    }

    pub fn fitted(mut self, size: [f32; 2]) -> Self {
        if self.is_fitted {
            return self.settled(size);
        }
        self.is_fitted = true;
        self.lengths = fit_corners(size, self.lengths);
        if self.shapes == [1.0; 4] {
            return self;
        }
        // A zero radius makes the shape irrelevant, including for caches
        // and the fast paths for plain rectangles.
        for (r, k) in self.lengths.iter().zip(&mut self.shapes) {
            if r[0] == 0.0 {
                *k = 1.0;
            }
        }
        if self.shapes.iter().any(|k| *k < 0.0) {
            let scale = self.opposite_scale(size, 0).min(self.opposite_scale(size, 1));
            if scale < 1.0 {
                self.lengths.iter_mut().flatten().for_each(|r| *r *= scale);
            }
        }
        self
    }

    /// Edges further in or out keep to the curves that they get, but give way
    /// to each other if whole pixels leave less room.
    fn settled(mut self, [width, height]: [f32; 2]) -> Self {
        for radius in &mut self.lengths {
            if radius[0] <= 0.0 || radius[1] <= 0.0 {
                *radius = [0.0; 2];
            }
        }
        if (0..4).any(|at| self.is_offset(at)) {
            return self;
        }
        let [a, b, c, d] = self.lengths;
        let sides = [(width, a[0], b[0]), (height, b[1], c[1]), (width, c[0], d[0]), (height, d[1], a[1])];
        let tight = sides.iter().filter(|(side, a, b)| *a > 0.0 && *b > 0.0 && a + b > *side);
        let share = tight.fold(1.0, |share: f32, (side, a, b)| share.min(side.max(0.0) / (a + b)));
        if share < 1.0 {
            self.lengths = self.lengths.map(|radius| radius.map(|length| length * share));
        }
        self
    }

    /// A concave corner can reach the opposite corner even when all four
    /// sides fit. Project the two corner hulls onto the normals of their
    /// edges. One separating axis suffices, so take the largest allowed scale.
    /// <https://drafts.csswg.org/css-borders-4/#corner-shape-constrain-radii>
    fn opposite_scale(&self, [width, height]: [f32; 2], i: usize) -> f32 {
        let [a, b] = [i, i + 2];
        let ([ax, ay], [bx, by]) = (self.lengths[a], self.lengths[b]);
        if ax + bx <= width || ay + by <= height || self.shapes[a].min(self.shapes[b]) >= 0.0 {
            return 1.0;
        }
        // The diagonal of the hull is tangent to the curve at its midpoint.
        let cut = [a, b].map(|at| (1.0 - 2.0 * half_corner(self.shapes[at])).max(0.0) as f32);
        let along = |x: f32, y: f32| {
            let reach = |rx, ry, cut| {
                let (u, v) = (rx * x, ry * y);
                f32::max(u, v) + cut * f32::min(u, v)
            };
            (width * x + height * y) / (reach(ax, ay, cut[0]) + reach(bx, by, cut[1]))
        };
        along(1.0, 0.0).max(along(0.0, 1.0)).max(along(ay, ax)).max(along(by, bx)).min(1.0)
    }

    /// Whether the curve of a corner is not the one that `trace` gives.
    fn is_offset(&self, at: usize) -> bool {
        let (k, [rx, ry]) = (self.shapes[at], self.lengths[at]);
        k < 1.0 && rx > 0.0 && ry > 0.0 && (self.insets[at] != [0.0; 2] || k > -1.0 && k < 0.0)
    }

    /// Whether `trace` gives all corners of a box of this size, and none goes
    /// past a side.
    pub fn is_plain(&self, [width, height]: [f32; 2]) -> bool {
        let fits = |[rx, ry]: [f32; 2]| rx <= width + 0.01 && ry <= height + 0.01;
        (0..4).all(|at| fits(self.lengths[at]) && !self.is_offset(at))
    }

    /// How far down or up from its side a corner reaches.
    pub fn depth(&self, at: usize) -> f32 {
        if !self.is_offset(at) {
            return self.lengths[at][1];
        }
        self.curve(at).iter().flatten().fold(0.0, |most, [_, y]| most.max(*y))
    }

    /// The curve of a corner from the vertical to the horizontal side, by the
    /// distances from these. Some of it can be outside of the box. `None` if the
    /// corner is sharp:
    /// <https://drafts.csswg.org/css-borders-4/#border-aligned-corner-clip-out-path>
    fn curve(&self, at: usize) -> Option<Vec<Point>> {
        let ([rx, ry], [ix, iy], k) = (self.lengths[at], self.insets[at], self.shapes[at]);
        if rx <= 0.0 || ry <= 0.0 || k >= 24.0 {
            return None;
        }
        if !self.is_offset(at) {
            let mut points = Vec::new();
            self.trace(at, |[u, v]| points.push([u * rx, v * ry]));
            if !at.is_multiple_of(2) {
                points.reverse();
            }
            return Some(points);
        }
        let difference = (iy - ix).clamp(-rx, ry);
        if k <= 0.0 && (difference == -rx || difference == ry) {
            return None;
        }
        // Where the tangents at both ends meet the sides, in parts of these.
        let middle = half_corner(k) as f32;
        let control = (middle * (SQRT_2 + 1.0) - FRAC_1_SQRT_2).clamp(0.0, 1.0);
        let mut first = control;
        if difference != 0.0 {
            let root = (rx * rx + ry * ry - difference * difference).max(0.0).sqrt();
            let across = rx * (ry * root - rx * difference);
            let down = ry * (rx * root + ry * difference);
            let bevel = across / (across + down);
            first = match k < 0.0 {
                true => 2.0 * bevel * control,
                false => 1.0 - 2.0 * (1.0 - bevel) * (1.0 - control),
            };
        }
        let last = 2.0 * control - first;
        // Both ends move at a right angle to the curve.
        let unit = |x: f32, y: f32| [x / x.hypot(y), y / x.hypot(y)];
        let normals = [unit(first * ry, (1.0 - first) * rx), unit((1.0 - last) * ry, last * rx)];
        let mut start = [(normals[0][0] - 1.0) * ix, ry - iy + normals[0][1] * ix];
        let mut end = [rx - ix + normals[1][0] * iy, (normals[1][1] - 1.0) * iy];
        // Further out, straight lines go on to the sides.
        let (mut from, mut to) = (start, end);
        if ix < 0.0 && normals[0][1].abs() > 1e-6 {
            from = [0.0, start[1] + normals[0][0] * start[0] / normals[0][1]];
        }
        if iy < 0.0 && normals[1][0].abs() > 1e-6 {
            to = [end[0] + normals[1][1] * end[1] / normals[1][0], 0.0];
        }
        if k >= 0.0 {
            (start, end) = (from, to);
        } else if ix < 0.0 && iy < 0.0 {
            // Those can meet before they get to the curve.
            let is_on = |[at, _]: &Point| (0.0..=1.0).contains(at);
            let meet = |a: [Point; 2], b: [Point; 2]| {
                crossing(a, b).filter(is_on).map(|[at, _]| between(a[0], a[1], at))
            };
            let point = (-iy >= rx).then(|| meet([from, start], [to, end])).flatten();
            let point = point.or_else(|| (-ix >= ry).then(|| meet([to, end], [from, start])).flatten());
            if let Some(point) = point {
                return Some(vec![from, point, to]);
            }
        }
        let mut points = vec![from];
        let (width, height) = (end[0] - start[0], start[1] - end[1]);
        let size = width.abs().max(height.abs());
        if k <= -24.0 {
            points.push([end[0], start[1]]);
        } else if k > 0.0 || k <= -1.0 {
            points.push(start);
            along(f64::from(k.abs()).exp2(), size, |x, y| {
                let (x, y) = (x as f32, y as f32);
                points.push(match k < 0.0 {
                    true => [start[0] + width * x, end[1] + height * y],
                    false => [end[0] - width * y, start[1] - height * x],
                });
            });
            points.push(end);
        } else if k < 0.0 {
            // A quarter of an ellipse between the tangents.
            let tangent = |[x, y]: Point, [nx, ny]: Point| [[x, y], [x - ny, y + nx]];
            let lines = [tangent(start, normals[0]), tangent(end, normals[1])];
            let turn = crossing(lines[0], lines[1]).map(|[at, _]| between(lines[0][0], lines[0][1], at));
            let [x, y] = turn.unwrap_or(start);
            points.push(start);
            along(2.0, size, |u, v| {
                let (u, v) = (1.0 - v as f32, 1.0 - u as f32);
                points.push([
                    x + (end[0] - x) * u + (start[0] - x) * v,
                    y + (end[1] - y) * u + (start[1] - y) * v,
                ]);
            });
            points.push(end);
        }
        points.push(to);
        Some(points)
    }

    /// The outline of a box of this size, clockwise from the top right corner to
    /// the end of the top left one. Corners take their part away from the box one
    /// after the other, so nothing may be left:
    /// <https://drafts.csswg.org/css-borders-4/#border-contour-path>
    pub fn outline(&self, size: [f32; 2]) -> Vec<[f32; 2]> {
        const ORDER: [usize; 4] = [1, 2, 3, 0];
        let [width, height] = size;
        let place = |at: usize, [x, y]: Point| {
            [if at == 1 || at == 2 { width - x } else { x }, if at >= 2 { height - y } else { y }]
        };
        let all = [0, 1, 2, 3].map(|at| self.curve(at));
        let is_gone =
            |at: usize, point: Point| all[at].as_ref().is_some_and(|curve| is_cut(curve, place(at, point)));
        let middle = [width / 2.0, height / 2.0];
        let mut lines: [Vec<Point>; 4] = Default::default();
        for at in ORDER {
            let Some(curve) = &all[at] else { continue };
            let inside = clipped(curve, size);
            if inside.len() < 2 {
                if is_gone(at, middle) {
                    return Vec::new();
                }
                continue;
            }
            lines[at] = inside.into_iter().map(|point| place(at, point)).collect();
            if !at.is_multiple_of(2) {
                lines[at].reverse();
            }
        }
        // Where corners that overlap leave off, as the number of a point and the
        // part of the way to the next one.
        let mut starts = [0.0_f32; 4];
        let mut ends = [0, 1, 2, 3].map(|at| lines[at].len().saturating_sub(1) as f32);
        for at in ORDER {
            let next = (at + 1) % 4;
            let (Some(end), Some(start)) = (lines[at].last(), lines[next].first()) else { continue };
            let overlaps = match at {
                0 => end[0] > start[0],
                1 => end[1] > start[1],
                2 => end[0] < start[0],
                _ => end[1] < start[1],
            };
            if !overlaps {
                continue;
            }
            let met = lines[at].windows(2).enumerate().find_map(|(i, a)| {
                lines[next].windows(2).enumerate().find_map(|(j, b)| {
                    let parts = crossing([a[0], a[1]], [b[0], b[1]])?;
                    let is_on = parts.iter().all(|part| (0.0..=1.0).contains(part));
                    is_on.then(|| [i as f32 + parts[0], j as f32 + parts[1]])
                })
            });
            if let Some([end, start]) = met {
                (ends[at], starts[next]) = (end, start);
            }
        }
        let mut points = Vec::new();
        for at in ORDER {
            let line = &lines[at];
            if line.is_empty() {
                let corner = place(at, [0.0; 2]);
                let inside = between(corner, middle, 0.001);
                if !(0..4).any(|other| other != at && is_gone(other, inside)) {
                    points.push(corner);
                }
                continue;
            }
            if starts[at] > ends[at] {
                return Vec::new();
            }
            let on = |along: f32| {
                let index = (along as usize).min(line.len() - 2);
                between(line[index], line[index + 1], along - index as f32)
            };
            points.push(on(starts[at]));
            let kept = |index: usize| index as f32 > starts[at] && (index as f32) < ends[at];
            points.extend(line.iter().enumerate().filter(|(index, _)| kept(*index)).map(|(_, point)| *point));
            points.push(on(ends[at]));
        }
        points
    }

    /// Samples a corner clockwise in its unit square, with distances measured
    /// inwards from the two sides.
    pub fn trace(&self, at: usize, mut point: impl FnMut([f32; 2])) {
        let k = self.shapes[at];
        let mut emit = |x, y| point(if at.is_multiple_of(2) { [x, y] } else { [y, x] });
        emit(0.0, 1.0);
        if k.abs() >= 24.0 {
            // The midpoint is within a float's precision of the limiting shape.
            let turn = if k < 0.0 { 1.0 } else { 0.0 };
            emit(turn, turn);
        } else if k != 0.0 {
            let [rx, ry] = self.lengths[at];
            along(f64::from(k.abs()).exp2(), rx.max(ry), |u, v| {
                let (x, y) = if k < 0.0 { (u, v) } else { (1.0 - v, 1.0 - u) };
                emit(x as f32, y as f32);
            });
        }
        emit(1.0, 0.0);
    }
}

/// The points of a superellipse from (0, 1) to (1, 0), without these. Sample the
/// shallow half of the curve and reflect it so even nearly square curves have
/// points near their turn.
fn along(n: f64, size: f32, mut emit: impl FnMut(f64, f64)) {
    let steps = size.sqrt().ceil().clamp(8.0, 64.0) as u8;
    let half = 0.5_f64.powf(1.0 / n);
    for step in 1..2 * steps {
        let t = f64::from(step.min(2 * steps - step)) / f64::from(steps);
        // On high exponents most of the bend is at the diagonal.
        let u = half * if n > 2.0 { t * (2.0 - t) } else { t };
        let v = (1.0 - u.powf(n)).powf(1.0 / n);
        if step < steps { emit(u, v) } else { emit(v, u) }
    }
}

type Point = [f32; 2];

/// How far along the first and the second line, in parts of these, they cross.
fn crossing([a, b]: [Point; 2], [c, d]: [Point; 2]) -> Option<Point> {
    let (first, second) = ([b[0] - a[0], b[1] - a[1]], [d[0] - c[0], d[1] - c[1]]);
    let across = |a: Point, b: Point| a[0] * b[1] - a[1] * b[0];
    let turn = across(first, second);
    let between = [c[0] - a[0], c[1] - a[1]];
    (turn.abs() > 1e-6).then(|| [across(between, second) / turn, across(between, first) / turn])
}

fn between(a: Point, b: Point, at: f32) -> Point {
    [a[0] + (b[0] - a[0]) * at, a[1] + (b[1] - a[1]) * at]
}

/// The part of a line through some points that is in a box.
fn clipped(points: &[Point], size: Point) -> Vec<Point> {
    let mut inside: Vec<Point> = Vec::new();
    for pair in points.windows(2) {
        let [a, b] = [pair[0], pair[1]];
        let (mut from, mut to) = (0.0_f32, 1.0_f32);
        for ((a, b), size) in a.into_iter().zip(b).zip(size) {
            let step = b - a;
            if step == 0.0 {
                if !(0.0..=size).contains(&a) {
                    to = -1.0;
                }
                continue;
            }
            let (near, far) = (-a / step, (size - a) / step);
            (from, to) = (from.max(near.min(far)), to.min(near.max(far)));
        }
        if from > to {
            continue;
        }
        for at in [from, to] {
            let [x, y] = between(a, b, at);
            let point = [x.clamp(0.0, size[0]), y.clamp(0.0, size[1])];
            if inside.last() != Some(&point) {
                inside.push(point);
            }
        }
    }
    inside
}

/// Whether a corner with this curve takes a point away.
fn is_cut(curve: &[Point], [x, y]: Point) -> bool {
    let mut cut = false;
    let mut last = [0.0; 2];
    for &point in curve.iter().chain(&[[0.0; 2]]) {
        let ([ax, ay], [bx, by]) = (last, point);
        if (ay > y) != (by > y) && x < ax + (bx - ax) * (y - ay) / (by - ay) {
            cut = !cut;
        }
        last = point;
    }
    cut
}

/// The radii that the corners of a box of this size really have. If there is no
/// room for them, all get smaller together:
/// <https://drafts.csswg.org/css-backgrounds/#corner-overlap>
pub fn fit_corners([width, height]: [f32; 2], radii: [[f32; 2]; 4]) -> [[f32; 2]; 4] {
    // Corners are square unless both radii are positive. Sums stay finite.
    let radii = radii.map(|radius| {
        let is_round = radius.iter().all(|length| *length > 0.0);
        if is_round { radius.map(|length| length.min(1e9)) } else { [0.0; 2] }
    });
    let [a, b, c, d] = radii;
    let sides = [(width, a[0] + b[0]), (height, b[1] + c[1]), (width, c[0] + d[0]), (height, d[1] + a[1])];
    let tight = sides.iter().filter(|(side, sum)| sum > side);
    let share = tight.fold(1.0, |share: f32, (side, sum)| share.min(side.max(0.0) / sum));
    radii.map(|radius| radius.map(|length| length * share))
}

/// Whether a point, counted from the top left, is in a box with shaped corners.
pub fn is_in_corners([width, height]: [f32; 2], radii: Radii, [x, y]: [f32; 2]) -> bool {
    // Nothing contains a point that is not a number.
    if !(x >= 0.0 && y >= 0.0 && x < width && y < height) {
        return false;
    }
    let places = [[x, y], [width - x, y], [width - x, height - y], [x, height - y]];
    let radii = radii.fitted([width, height]);
    places.into_iter().zip(radii.lengths).zip(radii.shapes).enumerate().all(
        |(at, (([x, y], [rx, ry]), k))| {
            if radii.is_offset(at) {
                return !radii.curve(at).is_some_and(|curve| is_cut(&curve, [x, y]));
            }
            if x >= rx || y >= ry || k >= 24.0 {
                return true;
            }
            let (u, v) = (x / rx, y / ry);
            let n = k.abs().exp2();
            match k {
                1.0 => ((rx - x) / rx).hypot((ry - y) / ry) <= 1.0,
                0.0 => u + v >= 1.0,
                _ if k <= -24.0 => false,
                _ if k < 0.0 => u.powf(n) + v.powf(n) >= 1.0,
                _ => (1.0 - u).powf(n) + (1.0 - v).powf(n) <= 1.0,
            }
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corners_shrink_together() {
        let all = |x, y| [[x, y]; 4];
        assert_eq!(fit_corners([100.0, 40.0], all(5.0, 8.0)), all(5.0, 8.0));
        assert_eq!(fit_corners([100.0, 40.0], all(9999.0, 9999.0)), all(20.0, 20.0));
        assert_eq!(fit_corners([100.0, 40.0], all(f32::INFINITY, f32::INFINITY)), all(20.0, 20.0));
        // Only one side is too short, but all corners follow.
        let uneven = [[10.0, 60.0], [10.0, 10.0], [10.0, 10.0], [10.0, 20.0]];
        let half = [[5.0, 30.0], [5.0, 5.0], [5.0, 5.0], [5.0, 10.0]];
        assert_eq!(fit_corners([100.0, 40.0], uneven), half);
        assert_eq!(fit_corners([100.0, 40.0], all(9.0, 0.0)), all(0.0, 0.0));
        assert_eq!(fit_corners([0.0, 0.0], all(9.0, 9.0)), all(0.0, 0.0));
    }

    #[test]
    fn corner_shape_opposite_corners_share_the_available_space() {
        let lengths = [[80.0; 2], [10.0; 2], [80.0; 2], [0.0; 2]];
        let radii = Radii::new(lengths, [f32::NEG_INFINITY, 1.0, f32::NEG_INFINITY, 1.0]);
        let size = [100.0; 2];
        assert_eq!(radii.fitted(size).lengths, [[50.0; 2], [6.25; 2], [50.0; 2], [0.0; 2]]);
        let scoop = Radii { shapes: [-1.0; 4], ..radii }.fitted(size);
        assert!((scoop.lengths[0][0] - 50.0 * std::f32::consts::SQRT_2).abs() < 0.001);
        let round = Radii { shapes: [1.0; 4], ..radii };
        assert_eq!(round.fitted(size), round);
    }

    #[test]
    fn corner_shape_limits_and_mixed_elliptical_corners() {
        let lengths = [[40.0, 20.0], [40.0, 20.0], [40.0, 20.0], [0.0, 20.0]];
        let radii = Radii::new(lengths, [0.0, 2.0, -1.0, f32::NEG_INFINITY]);
        let inside = |x, y| is_in_corners([100.0, 60.0], radii, [x, y]);
        assert!(!inside(12.0, 8.0) && inside(28.0, 8.0));
        assert!(inside(92.0, 4.0) && !inside(98.0, 1.0));
        assert!(!inside(76.0, 48.0) && inside(68.0, 44.0));
        assert!(inside(1.0, 59.0));
        let limits = Radii { shapes: [1000.0, -1000.0, f32::INFINITY, f32::NEG_INFINITY], ..radii };
        assert!(is_in_corners([100.0, 60.0], limits, [1.0, 1.0]));
        assert!(!is_in_corners([100.0, 60.0], limits, [70.0, 18.0]));
        for at in 0..4 {
            limits.trace(at, |p| assert!(p.iter().all(|v| v.is_finite())));
        }
        let sharp = Radii { shapes: limits.shapes, ..Radii::default() }.fitted([100.0; 2]);
        assert_eq!(sharp.inset([-5.0; 4]), Radii::default());
    }

    #[test]
    fn edges_at_a_distance_keep_to_the_curves_of_the_box() {
        let shaped = |radius: f32, k: f32| Radii::new([[radius; 2]; 4], [k; 4]).fitted([100.0; 2]);
        let near = |a: f32, b: f32| assert!((a - b).abs() < 0.01, "{a} {b}");
        // The straight side of a bevel moves by the distance, also outwards.
        for by in [10.0, -10.0] {
            let bevel = shaped(30.0, 0.0).inset([by; 4]);
            let size = [100.0 - 2.0 * by; 2];
            let reach = 30.0 - 2.0 * by + by * SQRT_2;
            let points = bevel.outline(size);
            assert_eq!(points.len(), 8);
            let [x, y] = points[7];
            near(x, reach);
            near(y, 0.0);
            assert!(is_in_corners(size, bevel, [reach / 2.0 + 0.1; 2]));
            assert!(!is_in_corners(size, bevel, [reach / 2.0 - 0.1; 2]));
        }
        // Both sides of a notch do, too.
        let notch = shaped(30.0, f32::NEG_INFINITY).grown([10.0; 4], [100.0; 2]);
        assert!(!is_in_corners([120.0; 2], notch, [29.0; 2]) && is_in_corners([120.0; 2], notch, [31.0; 2]));
        // A scoop gets larger further in, around the same middle.
        let scoop = shaped(30.0, -1.0).inset([10.0; 4]);
        let away = |by: f32| [by * FRAC_1_SQRT_2 - 10.0; 2];
        assert!(!is_in_corners([80.0; 2], scoop, away(39.5)) && is_in_corners([80.0; 2], scoop, away(40.5)));
        near(scoop.depth(0), 30.0);
    }

    #[test]
    fn corners_take_away_what_is_in_them() {
        // The curve inside of a border goes past the other end of the box, which
        // has no other corner there.
        let radii = Radii::from([[200.0, 100.0], [0.0; 2], [0.0; 2], [0.0; 2]]).fitted([200.0, 100.0]);
        let inner = radii.inset([20.0; 4]);
        assert_eq!(inner.fitted([160.0, 60.0]).lengths[0], [180.0, 80.0]);
        assert!(!inner.is_plain([160.0, 60.0]));
        let points = inner.outline([160.0, 60.0]);
        assert!(!points.contains(&[160.0, 0.0]) && points.contains(&[160.0, 60.0]));
        assert!(points.iter().all(|[x, y]| ((180.0 - x) / 180.0).hypot((80.0 - y) / 80.0) < 1.001));
        // Those that overlap end where they meet, if anything is left there.
        let scoops = Radii::new([[75.0; 2]; 4], [-1.0; 4]).fitted([150.0; 2]);
        let points = scoops.inset([15.0; 4]).outline([120.0; 2]);
        assert!(points.iter().all(|[x, y]| *x > 0.0 && *x < 120.0 && *y > 0.0 && *y < 120.0));
        assert!(points.len() > 8);
        assert!(scoops.inset([35.0; 4]).outline([80.0; 2]).is_empty());
        assert!(scoops.inset([60.0; 4]).outline([30.0; 2]).is_empty());
    }

    #[test]
    fn corner_shape_interpolation_moves_the_diagonal_linearly() {
        let k = interpolate(f32::NEG_INFINITY, f32::INFINITY, 0.8);
        assert!((k - 1.64).abs() < 0.005);
        let k = interpolate(3.0, -2.0, 0.5);
        assert!((k - 0.16).abs() < 0.005);
    }

    #[test]
    fn points_in_ellipses() {
        let is_in = |x, y| is_in_corners([100.0, 40.0], [[50.0, 20.0]; 4].into(), [x, y]);
        assert!(is_in(50.0, 0.5) && is_in(0.5, 20.0) && is_in(20.0, 10.0) && is_in(99.5, 20.0));
        assert!(!is_in(10.0, 5.0) && !is_in(90.0, 35.0) && !is_in(100.0, 20.0) && !is_in(f32::NAN, 20.0));
    }
}
