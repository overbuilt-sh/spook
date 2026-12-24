//! Glyphs with colors of their own, like emoji:
//! <https://learn.microsoft.com/en-us/typography/opentype/spec/colr>
//!
//! Known gap: the `SVG` table.

use crate::OutlineCommand;
use crate::fonts::outline;
use skrifa::font::glyph::bitmap::Pixels;
use skrifa::font::glyph::color::{Brush, ColorStop, PaintSink};
pub use skrifa::raw::tables::colr::{CompositeMode, Extend};
use skrifa::raw::types::{BoundingBox, Matrix};
use skrifa::{Font, GlyphId, ScalerFont};
use spook_css::Color;
use spook_css::font::{BasePalette, FontPalette};

/// The most steps in one glyph.
const MAX_STEPS: usize = 4096;

/// A glyph that is not just filled with the color of the text.
pub enum ColorGlyph {
    /// Shapes on top of each other.
    Layers(Vec<Layer>),
    /// Anything else, in the order to do it. All of it is within this place in
    /// ems, as left, top, width and height.
    Painted(Vec<Step>, [f32; 4]),
    /// A PNG file, and where it goes in ems, as left, top, width and height.
    Picture(Vec<u8>, [f32; 4]),
}

pub struct Layer {
    pub outline: Vec<OutlineCommand>,
    pub tint: Tint,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tint {
    /// `None` is the color of the text.
    pub color: Option<Color>,
    pub alpha: f32,
}

pub enum Step {
    /// What follows only shows inside of this, until its [`Step::Unclip`].
    Clip(Vec<OutlineCommand>),
    Unclip,
    /// Fills all that shows.
    Fill(Coat),
    /// What follows goes on what is there as a whole, blended in this way.
    Group(CompositeMode),
    Ungroup,
}

pub enum Coat {
    Plain(Tint),
    Gradient {
        shape: Shape,
        stops: Vec<(f32, Tint)>,
        extend: Extend,
        /// From where the shape is to ems.
        place: [f32; 6],
    },
}

pub enum Shape {
    Linear([f32; 2], [f32; 2]),
    /// From one circle to the other, each with its radius.
    Radial([f32; 3], [f32; 3]),
    /// Around a point, from one angle to the other in degrees.
    Sweep([f32; 2], [f32; 2]),
}

pub fn has_colors(font: &Font) -> bool {
    !font.color_glyphs().is_empty() || !font.bitmap_strikes().is_empty()
}

/// The colors of a palette of the font, with those that the page changes.
pub fn colors(font: &Font, base: BasePalette, page: Option<&FontPalette>) -> Vec<Color> {
    let palettes = font.palettes();
    let usable =
        |bit: u32| palettes.iter().find(|p| p.palette_type().is_some_and(|kind| kind.bits() & bit != 0));
    let palette = match base {
        BasePalette::Light => usable(1),
        BasePalette::Dark => usable(2),
        BasePalette::Index(index) => palettes.get(index),
    };
    let Some(palette) = palette.or_else(|| palettes.get(0)) else { return Vec::new() };
    let color = |c: &skrifa::font::glyph::color::Color| Color { r: c.red, g: c.green, b: c.blue, a: c.alpha };
    let mut colors: Vec<_> = palette.colors().iter().map(color).collect();
    for (index, color) in page.iter().flat_map(|page| &page.colors) {
        if let Some(slot) = colors.get_mut(*index as usize) {
            *slot = *color;
        }
    }
    colors
}

pub fn glyph(font: &Font, scaler: &ScalerFont, colors: &[Color], glyph: u32) -> Option<ColorGlyph> {
    let id = GlyphId::new(glyph);
    if let Some(glyph) = font.color_glyphs().get(id) {
        let mut sink = Sink {
            scaler,
            colors,
            transforms: Vec::new(),
            steps: Vec::new(),
            scale: 1.0 / f32::from(font.units_per_em()),
        };
        glyph.paint(&mut sink).ok()?;
        let (steps, scale) = (sink.steps, sink.scale);
        return Some(match layers(steps) {
            Ok(layers) => ColorGlyph::Layers(layers),
            Err(steps) => {
                let ink = glyph.extents().ok()?;
                let place = [ink.x_bearing, -ink.y_bearing, ink.width, ink.height];
                ColorGlyph::Painted(steps, place.map(|n| n * scale))
            }
        });
    }
    picture(font, id)
}

/// The picture that a font has instead of a glyph.
pub fn picture(font: &Font, id: GlyphId) -> Option<ColorGlyph> {
    // The largest picture looks best when it is made smaller.
    let strikes = font.bitmap_strikes();
    let bitmap = strikes.select_bitmap(id, None)?;
    let Pixels::Png(data) = bitmap.pixels() else { return None };
    let em = 1.0 / f32::from(font.units_per_em());
    let extents = bitmap.extents();
    let left = (extents.x_bearing + bitmap.x_bearing() as f32) * em;
    let top = -(extents.y_bearing + bitmap.y_bearing() as f32) * em;
    Some(ColorGlyph::Picture(data.to_vec(), [left, top, extents.width * em, extents.height * em]))
}

/// The same as shapes, if each step just fills one with a color.
fn layers(steps: Vec<Step>) -> Result<Vec<Layer>, Vec<Step>> {
    let is_layer =
        |steps: &[Step]| matches!(steps, [Step::Clip(_), Step::Fill(Coat::Plain(_)), Step::Unclip]);
    if !steps.len().is_multiple_of(3) || !steps.chunks(3).all(is_layer) {
        return Err(steps);
    }
    let mut layers = Vec::with_capacity(steps.len() / 3);
    let mut steps = steps.into_iter();
    while let (Some(Step::Clip(outline)), Some(Step::Fill(Coat::Plain(tint))), Some(_)) =
        (steps.next(), steps.next(), steps.next())
    {
        layers.push(Layer { outline, tint });
    }
    Ok(layers)
}

struct Sink<'a> {
    scaler: &'a ScalerFont,
    colors: &'a [Color],
    /// From the glyph to its parts, each including those before it.
    transforms: Vec<Matrix<f32>>,
    steps: Vec<Step>,
    scale: f32,
}

impl Sink<'_> {
    fn transform(&self) -> Matrix<f32> {
        self.transforms.last().copied().unwrap_or_default()
    }

    fn add(&mut self, step: Step) {
        // What was begun still ends.
        if self.steps.len() < MAX_STEPS || matches!(step, Step::Unclip | Step::Ungroup) {
            self.steps.push(step);
        }
    }

    fn tint(&self, index: u16, alpha: f32) -> Tint {
        let color = match index {
            0xffff => None,
            _ => Some(self.colors.get(usize::from(index)).copied().unwrap_or(Color::BLACK)),
        };
        Tint { color, alpha: alpha.clamp(0.0, 1.0) }
    }
}

impl PaintSink for Sink<'_> {
    fn push_transform(&mut self, inner: Matrix<f32>) {
        let outer = self.transform();
        let (xx, yx) = outer.transform(inner.xx, inner.yx);
        let (xy, yy) = outer.transform(inner.xy, inner.yy);
        let (dx, dy) = outer.transform(inner.dx, inner.dy);
        let (x, y) = (outer.dx, outer.dy);
        self.transforms.push(Matrix { xx: xx - x, yx: yx - y, xy: xy - x, yy: yy - y, dx, dy });
    }

    fn pop_transform(&mut self) {
        self.transforms.pop();
    }

    fn push_clip_glyph(&mut self, glyph: GlyphId) {
        // Nothing shows in a glyph without any shape.
        let outline = outline(self.scaler, glyph, self.scale, self.transform()).unwrap_or_default();
        self.add(Step::Clip(outline));
    }

    fn push_clip_box(&mut self, area: BoundingBox<f32>) {
        let transform = self.transform();
        let corner = |x, y| {
            let (x, y) = transform.transform(x, y);
            [x * self.scale, -y * self.scale]
        };
        self.add(Step::Clip(vec![
            OutlineCommand::Move(corner(area.x_min, area.y_min)),
            OutlineCommand::Line(corner(area.x_max, area.y_min)),
            OutlineCommand::Line(corner(area.x_max, area.y_max)),
            OutlineCommand::Line(corner(area.x_min, area.y_max)),
            OutlineCommand::Close,
        ]));
    }

    fn pop_clip(&mut self) {
        self.add(Step::Unclip);
    }

    fn fill(&mut self, brush: Brush<'_>) {
        let (shape, stops, extend) = match brush {
            Brush::Solid { palette_index, alpha } => {
                let tint = self.tint(palette_index, alpha);
                return self.add(Step::Fill(Coat::Plain(tint)));
            }
            Brush::LinearGradient { p0, p1, color_stops, extend } => {
                (Shape::Linear([p0.x, p0.y], [p1.x, p1.y]), color_stops, extend)
            }
            Brush::RadialGradient { c0, r0, c1, r1, color_stops, extend } => {
                (Shape::Radial([c0.x, c0.y, r0], [c1.x, c1.y, r1]), color_stops, extend)
            }
            Brush::SweepGradient { c0, start_angle, end_angle, color_stops, extend } => {
                (Shape::Sweep([c0.x, c0.y], [start_angle, end_angle]), color_stops, extend)
            }
        };
        let stop = |stop: &ColorStop| (stop.offset, self.tint(stop.palette_index, stop.alpha));
        let stops: Vec<_> = stops.iter().map(stop).collect();
        let (t, scale) = (self.transform(), self.scale);
        let place = [t.xx, -t.yx, t.xy, -t.yy, t.dx, -t.dy].map(|n| n * scale);
        self.add(Step::Fill(Coat::Gradient { shape, stops, extend, place }));
    }

    fn push_layer(&mut self, mode: CompositeMode) {
        self.add(Step::Group(mode));
    }

    fn pop_layer(&mut self) {
        self.add(Step::Ungroup);
    }
}
