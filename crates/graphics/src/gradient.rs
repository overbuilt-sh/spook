//! Gradients: <https://drafts.csswg.org/css-images/#gradients>
//!
//! Colors are mixed with their alpha already multiplied in, as CSS wants it.

use spook_css::Color;
use tiny_skia::{ColorU8, Pixmap, PremultipliedColorU8, Transform};

/// What a position in a gradient depends on. Points are in CSS pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GradientLine {
    /// From 0 at the first point to 1 at the second.
    Linear([f32; 2], [f32; 2]),
    /// From 0 at the center to 1 on an ellipse.
    Radial { center: [f32; 2], radii: [f32; 2] },
    /// Once around the center, clockwise from an angle in radians.
    Conic { center: [f32; 2], from: f32 },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Gradient {
    pub line: GradientLine,
    /// In ascending order. Never empty.
    pub stops: Vec<(f32, Color)>,
    pub repeating: bool,
}

struct Mixer {
    stops: Vec<(f32, [f32; 4])>,
    /// The first position and the distance to the last, if colors repeat.
    period: Option<(f32, f32)>,
}

impl Mixer {
    fn new(gradient: &Gradient) -> Option<Self> {
        let premultiplied = |color: Color| {
            let alpha = f32::from(color.a) / 255.0;
            [
                f32::from(color.r) * alpha,
                f32::from(color.g) * alpha,
                f32::from(color.b) * alpha,
                f32::from(color.a),
            ]
        };
        let mut stops: Vec<_> =
            gradient.stops.iter().map(|(at, color)| (*at, premultiplied(*color))).collect();
        let (first, last) = (stops.first()?.0, stops.last()?.0);
        let mut period = None;
        if gradient.repeating {
            if last - first > 1e-5 {
                period = Some((first, last - first));
            } else {
                // Too fine to see anything but the average.
                let count = stops.len() as f32;
                let mut sum = [0.0; 4];
                stops
                    .iter()
                    .for_each(|(_, color)| sum.iter_mut().zip(color).for_each(|(s, c)| *s += c / count));
                stops = vec![(0.0, sum)];
            }
        }
        Some(Self { stops, period })
    }

    fn color(&self, mut at: f32) -> PremultipliedColorU8 {
        if let Some((first, length)) = self.period {
            at = first + (at - first).rem_euclid(length);
        }
        let next = self.stops.partition_point(|(position, _)| *position <= at);
        let color = match (next.checked_sub(1).map(|index| self.stops[index]), self.stops.get(next)) {
            (Some((from, a)), Some((to, b))) => {
                let part = (at - from) / (to - from);
                std::array::from_fn(|channel| a[channel] + (b[channel] - a[channel]) * part)
            }
            (Some((_, color)), None) | (None, Some(&(_, color))) => color,
            (None, None) => [0.0; 4],
        };
        let [r, g, b, a] = color.map(|channel| (channel + 0.5) as u8);
        let transparent = ColorU8::from_rgba(0, 0, 0, 0).premultiply();
        PremultipliedColorU8::from_rgba(r.min(a), g.min(a), b.min(a), a).unwrap_or(transparent)
    }
}

impl GradientLine {
    fn position(&self, [x, y]: [f32; 2]) -> f32 {
        match *self {
            Self::Linear(from, to) => {
                let (dx, dy) = (to[0] - from[0], to[1] - from[1]);
                ((x - from[0]) * dx + (y - from[1]) * dy) / (dx * dx + dy * dy)
            }
            Self::Radial { center, radii } => ((x - center[0]) / radii[0]).hypot((y - center[1]) / radii[1]),
            Self::Conic { center, from } => {
                let angle = (x - center[0]).atan2(center[1] - y);
                ((angle - from) / std::f32::consts::TAU).rem_euclid(1.0)
            }
        }
    }
}

impl Gradient {
    /// Colors each pixel of `target`, whose top left corner is at `origin` in
    /// device pixels. `inverse` maps those to CSS pixels. `tile` is the
    /// rectangle that the gradient fills, and the copies of it are `period`
    /// apart, if there are any.
    pub(crate) fn fill(
        &self,
        target: &mut Pixmap,
        origin: [f32; 2],
        inverse: Transform,
        tile: [f32; 4],
        period: [Option<f32>; 2],
    ) {
        let Some(mixer) = Mixer::new(self) else { return };
        let width = target.width() as usize;
        let fold = |mut at: f32, axis: usize| {
            at -= tile[axis];
            if let Some(period) = period[axis] {
                at = at.rem_euclid(period);
            }
            // Rounding to whole pixels may show slightly more than a single tile.
            (at < tile[axis + 2] || period[axis].is_none()).then_some(at)
        };
        let mut last = (f32::NAN, mixer.color(0.0));
        for (index, pixel) in target.pixels_mut().iter_mut().enumerate() {
            let x = origin[0] + (index % width) as f32 + 0.5;
            let y = origin[1] + (index / width) as f32 + 0.5;
            let t = &inverse;
            let place = [t.sx * x + t.kx * y + t.tx, t.ky * x + t.sy * y + t.ty];
            let (Some(x), Some(y)) = (fold(place[0], 0), fold(place[1], 1)) else { continue };
            let at = self.line.position([x, y]);
            if at.is_nan() {
                continue;
            }
            // Often a whole row has the same color.
            if at != last.0 {
                last = (at, mixer.color(at));
            }
            *pixel = last.1;
        }
    }
}
