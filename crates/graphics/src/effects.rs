//! Filters made of several steps: <https://drafts.fxtf.org/filter-effects/>

pub(crate) mod blend;
mod color;
mod light;
mod noise;
mod picture;
mod spatial;

pub use color::Transfer;
pub use light::{Light, Surface};
pub use noise::Turbulence;
pub use spatial::Convolution;

use crate::DisplayItem;
use picture::Picture;
use spook_css::Color;
use spook_css::filter::{BlendMode, ColorMatrix};
use std::sync::Arc;
use tiny_skia::{Pixmap, Transform};

/// Steps whose last one is the result. Without any, nothing shows.
pub struct Effects {
    /// Where the units of the rest start.
    pub origin: [f32; 2],
    /// Nothing outside of this, `[x, y, width, height]`, shows.
    pub region: [f32; 4],
    pub steps: Vec<Step>,
    /// Whether this may show what scripts must not know, such as the color of a link.
    pub is_private: bool,
}

pub struct Step {
    pub effect: Effect,
    pub inputs: Vec<Input>,
    pub region: [f32; 4],
    /// Whether this computes with light instead of with sRGB values.
    pub linear: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    Source,
    SourceAlpha,
    /// The result of an earlier step.
    Step(usize),
}

/// Lengths are in the units of the filter.
#[derive(Debug)]
pub enum Effect {
    /// The first input is on top.
    Blend(BlendMode),
    Color(ColorMatrix),
    Transfer(Box<[Transfer; 4]>),
    Composite(Operator),
    Convolve(Convolution),
    Light(Surface),
    /// The first input is moved by two channels of the second one.
    Displace {
        scale: [f32; 2],
        channels: [usize; 2],
    },
    Flood(Color),
    Blur([f32; 2], Edges),
    Shadow {
        offset: [f32; 2],
        deviation: [f32; 2],
        color: Color,
    },
    Image(Arc<[DisplayItem]>),
    Merge,
    /// Makes shapes larger, or smaller.
    Morph {
        grows: bool,
        radii: [f32; 2],
    },
    Offset([f32; 2]),
    Tile,
    Turbulence(Turbulence),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Operator {
    Over,
    In,
    Out,
    Atop,
    Xor,
    Lighter,
    Arithmetic([f32; 4]),
}

/// What is outside of a picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edges {
    Nothing,
    /// The nearest pixel.
    Duplicate,
    Wrap,
}

impl Effects {
    /// The region, among what is filtered.
    pub fn bounds(&self) -> [f32; 4] {
        let [x, y, width, height] = self.region;
        [x + self.origin[0], y + self.origin[1], width, height]
    }

    /// How far around a pixel this looks, in its units. `None` if it can be
    /// any distance.
    pub fn reach(&self) -> Option<f32> {
        let of = |step: &Step| {
            Some(match &step.effect {
                Effect::Blur([x, y], _) => 3.0 * x.max(*y),
                Effect::Shadow { offset, deviation, .. } => {
                    3.0 * deviation[0].max(deviation[1]) + offset[0].hypot(offset[1])
                }
                Effect::Offset([x, y]) => x.hypot(*y),
                Effect::Morph { radii, .. } => radii[0].max(radii[1]),
                Effect::Displace { scale: [x, y], .. } => x.abs().max(y.abs()),
                Effect::Convolve(convolution) => convolution.size[0].max(convolution.size[1]) as f32,
                Effect::Light(_) => 1.0,
                Effect::Tile | Effect::Image(_) => return None,
                _ => 0.0,
            })
        };
        self.steps.iter().map(of).sum::<Option<f32>>().map(|reach| reach + 2.0)
    }

    /// `transform`, which does not turn, is from the units to pixels. `image`
    /// draws the pictures that are part of this.
    pub fn apply(
        &self,
        source: &Pixmap,
        transform: Transform,
        mut image: impl FnMut(&[DisplayItem]) -> Option<Pixmap>,
    ) -> Option<Pixmap> {
        let size = [source.width() as usize, source.height() as usize];
        let transform = transform.pre_translate(self.origin[0], self.origin[1]);
        let area = |[x, y, width, height]: [f32; 4]| Area::new(transform, [x, y, width, height], size);
        let source = Picture::new(source);
        let mut results: Vec<Picture> = Vec::new();
        for step in &self.steps {
            let mut inputs = step.inputs.iter().map(|input| {
                let picture = match input {
                    Input::Source => source.clone(),
                    Input::SourceAlpha => source.alpha_only(),
                    Input::Step(index) => results.get(*index)?.clone(),
                };
                Some(picture.into_space(step.linear))
            });
            let mut next = || inputs.next().flatten().unwrap_or_else(|| Picture::empty(size, step.linear));
            let scale = [transform.sx, transform.sy];
            let by = |[x, y]: [f32; 2]| [x * scale[0], y * scale[1]];
            let own = area(step.region);
            let color = |color: Color| picture::color(color, step.linear);
            let mut result = match &step.effect {
                Effect::Blend(mode) => next().under(&next(), |top, below| blend::blend(*mode, top, below)),
                Effect::Color(matrix) => next().map(|pixel| color::convert(pixel, matrix)),
                Effect::Transfer(functions) => next().map(|pixel| color::transfer(pixel, functions)),
                Effect::Composite(operator) => {
                    next().under(&next(), |top, below| blend::composite(*operator, top, below))
                }
                Effect::Convolve(convolution) => convolution.apply(&next(), own),
                Effect::Light(surface) => surface.apply(&next(), own, transform, step.linear),
                Effect::Displace { scale: amount, channels } => {
                    let (picture, map) = (next(), next());
                    spatial::displace(&picture, &map, by(*amount), *channels)
                }
                Effect::Flood(fill) => Picture::filled(size, color(*fill), step.linear),
                Effect::Blur(deviations, edges) => spatial::blur(next(), by(*deviations), *edges, own),
                Effect::Shadow { offset, deviation, color: shade } => {
                    let picture = next();
                    let shade = color(*shade);
                    let below = picture.clone().map(|pixel| shade.map(|channel| channel * pixel[3]));
                    let below = spatial::blur(below, by(*deviation), Edges::Nothing, own);
                    let below = spatial::offset(&below, by(*offset));
                    picture.under(&below, |top, below| blend::composite(Operator::Over, top, below))
                }
                Effect::Image(items) => {
                    let picture = image(items).map(|drawn| Picture::new(&drawn).into_space(step.linear));
                    picture.unwrap_or_else(|| Picture::empty(size, step.linear))
                }
                Effect::Merge => {
                    let mut merged = Picture::empty(size, step.linear);
                    for _ in &step.inputs {
                        merged =
                            next().under(&merged, |top, below| blend::composite(Operator::Over, top, below));
                    }
                    merged
                }
                Effect::Morph { grows, radii } => spatial::morph(&next(), *grows, by(*radii)),
                Effect::Offset(offset) => spatial::offset(&next(), by(*offset)),
                Effect::Tile => {
                    let tile = match step.inputs.first() {
                        Some(Input::Step(index)) => self.steps[*index].region,
                        _ => self.region,
                    };
                    let [x, y, width, height] = tile;
                    let axis = |start: f32, length: f32, scale: f32, shift: f32| {
                        [start, start + length].map(|at| (at * scale + shift).round() as isize)
                    };
                    let across = axis(x, width, transform.sx, transform.tx);
                    let down = axis(y, height, transform.sy, transform.ty);
                    spatial::tile(&next(), [across, down])
                }
                Effect::Turbulence(turbulence) => {
                    turbulence.draw(size, own, transform.invert()?, step.region, step.linear)
                }
            };
            result.crop(own);
            results.push(result);
        }
        let mut result = results.pop()?;
        result.crop(area(self.region));
        result.into_space(false).pixmap()
    }
}

/// Whole pixels, from the left, top, right and bottom.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Area {
    left: usize,
    top: usize,
    right: usize,
    bottom: usize,
}

impl Area {
    fn new(transform: Transform, [x, y, width, height]: [f32; 4], size: [usize; 2]) -> Self {
        let place = |n: f32, scale: f32, shift: f32, limit: usize| {
            ((n * scale + shift).round().max(0.0) as usize).min(limit)
        };
        Self {
            left: place(x, transform.sx, transform.tx, size[0]),
            top: place(y, transform.sy, transform.ty, size[1]),
            right: place(x + width.max(0.0), transform.sx, transform.tx, size[0]),
            bottom: place(y + height.max(0.0), transform.sy, transform.ty, size[1]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(effect: Effect, inputs: &[Input]) -> Step {
        Step { effect, inputs: inputs.to_vec(), region: [0.0, 0.0, 20.0, 20.0], linear: false }
    }

    fn run(steps: Vec<Step>) -> Pixmap {
        let mut source = Pixmap::new(20, 20).unwrap();
        for y in 5..10 {
            for x in 5..10 {
                source.pixels_mut()[y * 20 + x] =
                    tiny_skia::PremultipliedColorU8::from_rgba(255, 0, 0, 255).unwrap();
            }
        }
        let effects = Effects { origin: [0.0; 2], region: [0.0, 0.0, 20.0, 20.0], steps, is_private: false };
        effects.apply(&source, Transform::identity(), |_| None).unwrap()
    }

    fn at(pixmap: &Pixmap, x: u32, y: u32) -> [u8; 4] {
        let pixel = pixmap.pixel(x, y).unwrap();
        [pixel.red(), pixel.green(), pixel.blue(), pixel.alpha()]
    }

    #[test]
    fn steps_use_earlier_ones() {
        let green = Color::rgb(0, 128, 0);
        let out = run(vec![
            step(Effect::Offset([5.0, 0.0]), &[Input::SourceAlpha]),
            step(Effect::Flood(green), &[]),
            step(Effect::Composite(Operator::In), &[Input::Step(1), Input::Step(0)]),
            step(Effect::Merge, &[Input::Step(2), Input::Source]),
        ]);
        assert_eq!(at(&out, 12, 7), [0, 128, 0, 255]);
        assert_eq!(at(&out, 7, 7), [255, 0, 0, 255]);
        assert_eq!(at(&out, 16, 7), [0; 4]);
    }

    #[test]
    fn regions_cut_and_tile() {
        let mut flood = step(Effect::Flood(Color::BLACK), &[]);
        flood.region = [0.0, 0.0, 4.0, 4.0];
        let mut wide = step(Effect::Offset([0.0; 2]), &[Input::Step(0)]);
        wide.region = [0.0, 0.0, 8.0, 8.0];
        let out = run(vec![flood, wide, step(Effect::Tile, &[Input::Step(1)])]);
        assert_eq!(
            [at(&out, 1, 1)[3], at(&out, 5, 1)[3], at(&out, 9, 9)[3], at(&out, 13, 9)[3]],
            [255, 0, 255, 0]
        );
    }

    #[test]
    fn shapes_grow_and_shrink() {
        let out = |grows| run(vec![step(Effect::Morph { grows, radii: [2.0; 2] }, &[Input::Source])]);
        assert_eq!([at(&out(true), 3, 3)[3], at(&out(true), 2, 3)[3]], [255, 0]);
        assert_eq!([at(&out(false), 7, 7)[3], at(&out(false), 6, 7)[3]], [255, 0]);
    }

    #[test]
    fn colors_survive_a_change_of_space() {
        let mut same = step(Effect::Offset([0.0; 2]), &[Input::Source]);
        same.linear = true;
        assert_eq!(at(&run(vec![same]), 7, 7), [255, 0, 0, 255]);
    }

    #[test]
    fn tiles_can_start_outside_of_the_picture() {
        // Five of its ten pixels are there, so that every other five are filled.
        let mut flood = step(Effect::Flood(Color::rgb(0, 0, 255)), &[]);
        flood.region = [-5.0, 0.0, 10.0, 20.0];
        let out = run(vec![flood, step(Effect::Tile, &[Input::Step(0)])]);
        let alpha = [2, 7, 12, 17].map(|x| at(&out, x, 10)[3]);
        assert_eq!(alpha, [255, 0, 255, 0]);
    }
}
