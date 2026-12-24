//! <https://drafts.fxtf.org/filter-effects/#feDiffuseLightingElement>

use super::Area;
use super::picture::{Picture, color};
use spook_css::Color;
use tiny_skia::Transform;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Light {
    /// The direction to it.
    Distant([f32; 3]),
    Point([f32; 3]),
    Spot {
        at: [f32; 3],
        to: [f32; 3],
        exponent: f32,
        /// The cosine of the angle that it ends at.
        cone: Option<f32>,
    },
}

/// Alpha as the height of a surface that light shines on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Surface {
    pub light: Option<Light>,
    pub color: Color,
    pub scale: f32,
    pub constant: f32,
    /// How narrow highlights are. `None` is a dull surface.
    pub shine: Option<f32>,
}

type Vector = [f32; 3];

fn dot(a: Vector, b: Vector) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn unit(vector: Vector) -> Vector {
    let length = dot(vector, vector).sqrt();
    if length > 0.0 { vector.map(|n| n / length) } else { vector }
}

fn between(from: Vector, to: Vector) -> Vector {
    unit([to[0] - from[0], to[1] - from[1], to[2] - from[2]])
}

/// How many pixels a unit towards the eye is.
fn depth(t: Transform) -> f32 {
    ((t.sx * t.sx + t.sy * t.sy) / 2.0).sqrt()
}

impl Surface {
    pub(super) fn apply(&self, input: &Picture, area: Area, transform: Transform, linear: bool) -> Picture {
        let mut out = Picture::empty([input.width, input.height], linear);
        let Some(light) = self.light else { return out };
        let light = light.transform(transform);
        // The surface is as steep in any resolution.
        let surface = Self { scale: self.scale * depth(transform), ..*self };
        let [red, green, blue, _] = color(Color { a: 255, ..self.color }, linear);
        for y in area.top..area.bottom {
            for x in area.left..area.right {
                let normal = surface.normal(input, area, x, y);
                let height = surface.scale * input.pixels[y * input.width + x][3];
                let (direction, share) = light.at([x as f32 + 0.5, y as f32 + 0.5, height]);
                let strength = match self.shine {
                    None => self.constant * dot(normal, direction).max(0.0),
                    Some(exponent) => {
                        // The eye is right above.
                        let half = unit([direction[0], direction[1], direction[2] + 1.0]);
                        self.constant * dot(normal, half).max(0.0).powf(exponent)
                    }
                };
                let [r, g, b] = [red, green, blue].map(|n| (n * share * strength).clamp(0.0, 1.0));
                let alpha = if self.shine.is_some() { r.max(g).max(b) } else { 1.0 };
                out.pixels[y * input.width + x] = [r, g, b, alpha];
            }
        }
        out
    }

    /// <https://drafts.fxtf.org/filter-effects/#surface-normal-calculations>
    fn normal(&self, input: &Picture, area: Area, x: usize, y: usize) -> Vector {
        let (first, last) = (x == area.left, x + 1 == area.right);
        let (top, bottom) = (y == area.top, y + 1 == area.bottom);
        let alpha = |dx: isize, dy: isize| {
            let (x, y) = (x as isize + dx, y as isize + dy);
            input.at(
                x.clamp(area.left as isize, area.right as isize - 1),
                y.clamp(area.top as isize, area.bottom as isize - 1),
            )[3]
        };
        // How much a step to the side counts for each of the three lines.
        let weights = |start: bool, end: bool| match (start, end) {
            (true, true) => [0.0, 1.0, 0.0],
            (true, false) => [0.0, 2.0, 1.0],
            (false, true) => [1.0, 2.0, 0.0],
            (false, false) => [1.0, 2.0, 1.0],
        };
        let steps = |start: bool, end: bool| [if start { 0 } else { -1 }, if end { 0 } else { 1 }];
        let slope = |weights: [f32; 3], [from, to]: [isize; 2], value: &dyn Fn(isize, isize) -> f32| {
            // The formulas have half of the distance between the two.
            let total: f32 = weights.iter().sum::<f32>() * (to - from) as f32 / 2.0;
            let lines = weights.iter().zip(-1..);
            let sum: f32 = lines.map(|(weight, line)| weight * (value(to, line) - value(from, line))).sum();
            if total > 0.0 { sum / total } else { 0.0 }
        };
        let across = slope(weights(top, bottom), steps(first, last), &|step, line| alpha(step, line));
        let down = slope(weights(first, last), steps(top, bottom), &|step, line| alpha(line, step));
        unit([-self.scale * across, -self.scale * down, 1.0])
    }
}

impl Light {
    /// The same light among pixels.
    fn transform(self, t: Transform) -> Self {
        let depth = depth(t);
        let place = |[x, y, z]: Vector| [x * t.sx + t.tx, y * t.sy + t.ty, z * depth];
        match self {
            Self::Distant(direction) => Self::Distant(direction),
            Self::Point(at) => Self::Point(place(at)),
            Self::Spot { at, to, exponent, cone } => {
                Self::Spot { at: place(at), to: place(to), exponent, cone }
            }
        }
    }

    /// The direction to the light from a point, and how much of it gets there.
    fn at(self, point: Vector) -> (Vector, f32) {
        match self {
            Self::Distant(direction) => (direction, 1.0),
            Self::Point(at) => (between(point, at), 1.0),
            Self::Spot { at, to, exponent, cone } => {
                let direction = between(point, at);
                let facing = -dot(direction, between(at, to));
                let limit = cone.unwrap_or(0.0);
                if facing <= 0.0 || facing < limit {
                    return (direction, 0.0);
                }
                // The edge of the cone is a little soft.
                let edge = if cone.is_some() { ((facing - limit) / 0.016).min(1.0) } else { 1.0 };
                (direction, facing.powf(exponent) * edge)
            }
        }
    }
}
