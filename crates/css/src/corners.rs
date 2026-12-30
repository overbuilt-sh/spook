//! Border corners: <https://drafts.csswg.org/css-borders-4/#corner-shaping>.
//! What is drawn, what clips and what the mouse can hit all get it from here.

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
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Radii {
    pub lengths: [[f32; 2]; 4],
    pub shapes: [f32; 4],
}

impl Default for Radii {
    fn default() -> Self {
        Self::round(0.0)
    }
}

impl From<[[f32; 2]; 4]> for Radii {
    fn from(lengths: [[f32; 2]; 4]) -> Self {
        Self { lengths, shapes: [1.0; 4] }
    }
}

impl Radii {
    pub fn round(radius: f32) -> Self {
        [[radius; 2]; 4].into()
    }

    pub fn scaled(self, [sx, sy]: [f32; 2]) -> Self {
        Self { lengths: self.lengths.map(|[x, y]| [x * sx, y * sy]), ..self }
    }

    /// Corners of the inner edge, with insets in top, right, bottom, left order.
    pub fn inset(mut self, [top, right, bottom, left]: [f32; 4]) -> Self {
        let sides = [[left, top], [right, top], [right, bottom], [left, bottom]];
        for ((r, k), by) in self.lengths.iter_mut().zip(self.shapes).zip(sides) {
            *r = inset_corner(*r, k, by);
        }
        self
    }

    /// Corners of something further out from a box of this size, by top, right,
    /// bottom and left. Sharp ones stay sharp, and nearly sharp ones change
    /// little: <https://drafts.csswg.org/css-backgrounds/#shadow-shape>
    pub fn grown(mut self, [top, right, bottom, left]: [f32; 4], [width, height]: [f32; 2]) -> Self {
        let sides = [[left, top], [right, top], [right, bottom], [left, bottom]];
        for (corner, by) in self.lengths.iter_mut().zip(sides) {
            let [x, y] = *corner;
            if x <= 0.0 || y <= 0.0 {
                *corner = [0.0; 2];
                continue;
            }
            // How much of the box is part of the corners.
            let coverage = 2.0 * (x / width).min(y / height);
            for (radius, by) in corner.iter_mut().zip(by) {
                let share = match by <= 0.0 || *radius > by || coverage > 1.0 {
                    true => 1.0,
                    false => 1.0 - (1.0 - *radius / by).powi(3) * (1.0 - coverage.powi(3)),
                };
                *radius = (*radius + by * share).max(0.0);
            }
        }
        self
    }

    /// Corners that are nearly sharp stay so at the margin edge:
    /// <https://drafts.csswg.org/css-shapes/#valdef-shape-box-margin-box>
    pub fn margin(mut self, [top, right, bottom, left]: [f32; 4]) -> Self {
        let sides = [[left, top], [right, top], [right, bottom], [left, bottom]];
        for (radius, by) in self.lengths.iter_mut().flatten().zip(sides.into_iter().flatten()) {
            let share = if by > *radius { 1.0 + (*radius / by - 1.0).powi(3) } else { 1.0 };
            *radius = (*radius + by * share).max(0.0);
        }
        self
    }

    pub fn fitted(mut self, size: [f32; 2]) -> Self {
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

    /// Samples a corner clockwise in its unit square, with distances measured
    /// inwards from the two sides. Sample the shallow half of the curve and
    /// reflect it so even nearly square curves have points near their turn.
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
            let steps = rx.max(ry).sqrt().ceil().clamp(8.0, 64.0) as u8;
            let n = f64::from(k.abs()).exp2();
            let half = 0.5_f64.powf(1.0 / n);
            for step in 1..2 * steps {
                let t = f64::from(step.min(2 * steps - step)) / f64::from(steps);
                // On high exponents most of the bend is at the diagonal.
                let u = half * if n > 2.0 { t * (2.0 - t) } else { t };
                let v = (1.0 - u.powf(n)).powf(1.0 / n);
                let (x, y) = if k < 0.0 { (u, v) } else { (1.0 - v, 1.0 - u) };
                let (x, y) = (x as f32, y as f32);
                if step < steps { emit(x, y) } else { emit(y, x) }
            }
        }
        emit(1.0, 0.0);
    }
}

/// The inset bevel connects two offset edges. Its normal depends on the
/// difference in their widths. A notch instead moves both cuts straight in.
/// For curved inner edges, approximate the offset with a superellipse of the
/// same parameter, blending the two limiting constructions at the diagonal.
fn inset_corner([rx, ry]: [f32; 2], k: f32, [x, y]: [f32; 2]) -> [f32; 2] {
    if rx <= 0.0 || ry <= 0.0 {
        return [0.0; 2];
    }
    let round = [(rx - x).max(0.0), (ry - y).max(0.0)];
    if k >= 1.0 || (x == 0.0 && y == 0.0) {
        return round;
    }
    let delta = x - y;
    if delta >= rx || delta <= -ry {
        return [0.0; 2];
    }
    let notch = [rx - delta, ry + delta];
    if k == f32::NEG_INFINITY {
        return notch;
    }
    let sum = rx * rx + ry * ry;
    let span = (sum - delta * delta).max(0.0).sqrt();
    let nx = (rx * delta + ry * span) / sum;
    let ny = (ry * -delta + rx * span) / sum;
    // Intersections with the new horizontal and vertical edges.
    let bevel = [rx - x + y * nx / (1.0 + ny), ry - y + x * ny / (1.0 + nx)];
    let half = half_corner(k) as f32;
    let (other, share) = if k < 0.0 {
        (notch, 1.0 - 2.0 * half)
    } else {
        (round, (half - 0.5) / (std::f32::consts::FRAC_1_SQRT_2 - 0.5))
    };
    [0, 1].map(|i| (bevel[i] + (other[i] - bevel[i]) * share).max(0.0))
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
    places.into_iter().zip(radii.lengths).zip(radii.shapes).all(|(([x, y], [rx, ry]), k)| {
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
    })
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
        let radii = Radii {
            lengths: [[80.0; 2], [10.0; 2], [80.0; 2], [0.0; 2]],
            shapes: [f32::NEG_INFINITY, 1.0, f32::NEG_INFINITY, 1.0],
        };
        let size = [100.0; 2];
        assert_eq!(radii.fitted(size).lengths, [[50.0; 2], [6.25; 2], [50.0; 2], [0.0; 2]]);
        let scoop = Radii { shapes: [-1.0; 4], ..radii }.fitted(size);
        assert!((scoop.lengths[0][0] - 50.0 * std::f32::consts::SQRT_2).abs() < 0.001);
        let round = Radii { shapes: [1.0; 4], ..radii };
        assert_eq!(round.fitted(size), round);
    }

    #[test]
    fn corner_shape_limits_and_mixed_elliptical_corners() {
        let radii = Radii {
            lengths: [[40.0, 20.0], [40.0, 20.0], [40.0, 20.0], [0.0, 20.0]],
            shapes: [0.0, 2.0, -1.0, f32::NEG_INFINITY],
        };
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
