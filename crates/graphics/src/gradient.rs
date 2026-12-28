//! Gradients: <https://drafts.csswg.org/css-images/#gradients>
//!
//! Colors are mixed with their alpha already multiplied in, as CSS wants it.

use spook_css::Color;
use tiny_skia::{Pixmap, Transform};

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

    /// Colors a row of pixels by where they are in the gradient. Those that are
    /// nowhere stay as they are. With `is_even`, positions only go one way.
    fn row(&self, places: &mut [f32], pixels: &mut [[u8; 4]], is_even: bool) {
        if let Some((first, length)) = self.period {
            for at in places.iter_mut().filter(|at| !at.is_nan()) {
                let within = first + (*at - first).rem_euclid(length);
                // Infinity is in no period, and gets the first color.
                *at = if within.is_nan() { f32::NEG_INFINITY } else { within };
            }
        }
        let mut start = 0;
        while let Some(at) = places.get(start).copied() {
            if at.is_nan() {
                start += 1;
                continue;
            }
            // All that are between the same two stops go together.
            let next = self.stops.partition_point(|(position, _)| *position <= at);
            let before = next.checked_sub(1).map(|index| self.stops[index]);
            let after = self.stops.get(next).copied();
            let from = before.map_or(f32::NEG_INFINITY, |(position, _)| position);
            let to = after.map_or(f32::INFINITY, |(position, _)| position);
            let count = places[start..].iter().take_while(|at| from <= **at && **at < to).count().max(1);
            let end = start + count;
            let (places, pixels) = (&places[start..end], &mut pixels[start..end]);
            match (before, after) {
                (Some((from, a)), Some((to, b))) => {
                    let whole = to - from;
                    let steps: [f32; 4] = std::array::from_fn(|channel| b[channel] - a[channel]);
                    let color = |at: f32| {
                        let part = (at - from) / whole;
                        bytes(std::array::from_fn(|channel| a[channel] + steps[channel] * part))
                    };
                    if a == b || (is_even && places[0] == places[count - 1]) {
                        pixels.fill(color(places[0]));
                    } else {
                        pixels.iter_mut().zip(places).for_each(|(pixel, at)| *pixel = color(*at));
                    }
                }
                (Some((_, color)), None) | (None, Some((_, color))) => pixels.fill(bytes(color)),
                (None, None) => pixels.fill([0; 4]),
            }
            start = end;
        }
    }
}

fn bytes(color: [f32; 4]) -> [u8; 4] {
    let [r, g, b, a] = color.map(|channel| (channel + 0.5) as u8);
    [r.min(a), g.min(a), b.min(a), a]
}

impl GradientLine {
    /// Replaces points by what [`Self::position`] says about them.
    fn positions(&self, across: &mut [f32], down: &[f32]) {
        let points = || across.iter().zip(down);
        if let Self::Radial { center, radii } = *self {
            let square = |x: f32, y: f32| {
                let (across, down) = ((x - center[0]) / radii[0], (y - center[1]) / radii[1]);
                across * across + down * down
            };
            // Without the exceptions, processors do several at once.
            if points().fold(true, |all, (x, y)| all & (1e-30..1e30).contains(&square(*x, *y))) {
                across.iter_mut().zip(down).for_each(|(x, y)| *x = square(*x, *y).sqrt());
                return;
            }
        }
        across.iter_mut().zip(down).for_each(|(x, y)| *x = self.position([*x, *y]));
    }

    fn position(&self, [x, y]: [f32; 2]) -> f32 {
        match *self {
            Self::Linear(from, to) => {
                let (dx, dy) = (to[0] - from[0], to[1] - from[1]);
                ((x - from[0]) * dx + (y - from[1]) * dy) / (dx * dx + dy * dy)
            }
            Self::Radial { center, radii } => {
                let (across, down) = ((x - center[0]) / radii[0], (y - center[1]) / radii[1]);
                let square = across * across + down * down;
                // Very large and small numbers have no square.
                if square > 1e-30 && square < 1e30 { square.sqrt() } else { across.hypot(down) }
            }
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
        let fold = |places: &mut [f32], axis: usize| {
            places.iter_mut().for_each(|at| *at -= tile[axis]);
            if let Some(period) = period[axis] {
                // Rounding to whole pixels may show slightly more than a single tile.
                let within = |at: f32| if at < tile[axis + 2] { at } else { f32::NAN };
                places.iter_mut().for_each(|at| *at = within(at.rem_euclid(period)));
            }
        };
        let t = &inverse;
        let is_even = matches!(self.line, GradientLine::Linear(..)) && period == [None; 2] && !self.repeating;
        let (mut across, mut down) = (vec![0.0; width], vec![0.0; width]);
        for (index, pixels) in target.data_mut().as_chunks_mut::<4>().0.chunks_exact_mut(width).enumerate() {
            let y = origin[1] + index as f32 + 0.5;
            for (index, (across, down)) in across.iter_mut().zip(&mut down).enumerate() {
                let x = origin[0] + index as f32 + 0.5;
                *across = t.sx * x + t.kx * y + t.tx;
                *down = t.ky * x + t.sy * y + t.ty;
            }
            fold(&mut across, 0);
            fold(&mut down, 1);
            let is_gap: Vec<bool> = match period {
                [None, None] => Vec::new(),
                _ => across.iter().zip(&down).map(|(x, y)| x.is_nan() || y.is_nan()).collect(),
            };
            self.line.positions(&mut across, &down);
            let gaps = across.iter_mut().zip(is_gap).filter(|(_, is_gap)| *is_gap);
            gaps.for_each(|(at, _)| *at = f32::NAN);
            mixer.row(&mut across, pixels, is_even);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the standard says about one pixel.
    fn color(gradient: &Gradient, place: [f32; 2]) -> Option<[u8; 4]> {
        let mixer = Mixer::new(gradient)?;
        let mut at = gradient.line.position(place);
        if at.is_nan() {
            return None;
        }
        if let Some((first, length)) = mixer.period {
            at = first + (at - first).rem_euclid(length);
        }
        let next = mixer.stops.partition_point(|(position, _)| *position <= at);
        let before = next.checked_sub(1).map(|index| mixer.stops[index]);
        Some(bytes(match (before, mixer.stops.get(next).copied()) {
            (Some((from, a)), Some((to, b))) => {
                let part = (at - from) / (to - from);
                std::array::from_fn(|channel| a[channel] + (b[channel] - a[channel]) * part)
            }
            (Some((_, color)), None) | (None, Some((_, color))) => color,
            (None, None) => [0.0; 4],
        }))
    }

    #[test]
    fn rows_have_the_colors_of_their_pixels() {
        let color_of = |r, g, b, a| Color { r, g, b, a };
        let stops = vec![
            (0.1, color_of(255, 0, 0, 255)),
            (0.4, color_of(0, 255, 90, 120)),
            (0.4, color_of(0, 0, 255, 255)),
            (0.7, color_of(9, 9, 200, 255)),
            (0.8, color_of(9, 9, 200, 255)),
            (0.95, color_of(0, 0, 0, 0)),
        ];
        let lines = [
            GradientLine::Linear([0.0, 0.0], [0.0, 40.0]),
            GradientLine::Linear([50.0, 3.0], [4.0, 30.0]),
            GradientLine::Linear([5.0, 5.0], [5.0, 5.0]),
            GradientLine::Radial { center: [20.25, 15.25], radii: [30.0, 12.0] },
            GradientLine::Radial { center: [20.0, 15.0], radii: [0.0, 12.0] },
            GradientLine::Radial { center: [20.0, 15.0], radii: [1e-20, 1e-20] },
            GradientLine::Conic { center: [20.0, 15.0], from: 1.0 },
        ];
        let turned = Transform::from_row(0.4, 0.2, -0.3, 0.5, 3.0, -2.0);
        for line in lines {
            for repeating in [false, true] {
                let gradient = Gradient { line, stops: stops.clone(), repeating };
                for (inverse, period) in [
                    (Transform::from_scale(0.5, 0.5), [None; 2]),
                    (turned, [None; 2]),
                    (Transform::from_scale(0.5, 0.5), [Some(24.0), Some(19.0)]),
                ] {
                    let tile = [2.0, 1.0, 21.0, 17.0];
                    let (width, height) = (90, 70);
                    let mut found = Pixmap::new(width, height).unwrap();
                    gradient.fill(&mut found, [3.0, 4.0], inverse, tile, period);
                    for (index, pixel) in found.data().as_chunks::<4>().0.iter().enumerate() {
                        let (x, y) = (index % width as usize, index / width as usize);
                        let [x, y] = [3.0 + x as f32 + 0.5, 4.0 + y as f32 + 0.5];
                        let t = inverse;
                        let place = [t.sx * x + t.kx * y + t.tx, t.ky * x + t.sy * y + t.ty];
                        let place: [f32; 2] = std::array::from_fn(|axis| {
                            let at = place[axis] - tile[axis];
                            period[axis].map_or(at, |period| at.rem_euclid(period))
                        });
                        let is_gap =
                            (0..2).any(|axis| period[axis].is_some() && place[axis] >= tile[axis + 2]);
                        let expected = color(&gradient, place).filter(|_| !is_gap).unwrap_or([0; 4]);
                        assert_eq!(*pixel, expected, "{line:?} {repeating} at {x} {y}");
                    }
                }
            }
        }
    }

    #[test]
    #[ignore = "prints how long it takes"]
    fn time_of_large_gradients() {
        let stops =
            vec![(0.0, Color { r: 255, g: 107, b: 157, a: 56 }), (0.6, Color { r: 0, g: 0, b: 0, a: 0 })];
        for line in [
            GradientLine::Linear([0.0, 0.0], [0.0, 600.0]),
            GradientLine::Linear([0.0, 0.0], [900.0, 600.0]),
            GradientLine::Radial { center: [300.0, 200.0], radii: [800.0, 700.0] },
        ] {
            let gradient = Gradient { line, stops: stops.clone(), repeating: false };
            let mut target = Pixmap::new(1796, 1265).unwrap();
            let start = std::time::Instant::now();
            for _ in 0..10 {
                let half = Transform::from_scale(0.5, 0.5);
                gradient.fill(&mut target, [0.0; 2], half, [0.0, 0.0, 898.0, 633.0], [None; 2]);
            }
            println!("{line:?}: {:?}", start.elapsed() / 10);
        }
    }
}
