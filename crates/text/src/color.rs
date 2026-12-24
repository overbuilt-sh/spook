//! Glyphs with colors of their own, like emoji.
//!
//! Known gaps: gradients, which become one color, and blending and nested
//! clips within a glyph.

use crate::OutlineCommand;
use crate::fonts::outline;
use skrifa::font::glyph::bitmap::Pixels;
use skrifa::font::glyph::color::{Brush, PaintSink};
use skrifa::raw::tables::colr::CompositeMode;
use skrifa::raw::types::{BoundingBox, Matrix};
use skrifa::{Font, GlyphId, ScalerFont};
use spook_css::Color;
use spook_css::font::{BasePalette, FontPalette};

/// The most shapes in one glyph.
const MAX_LAYERS: usize = 1024;

/// A glyph that is not just filled with the color of the text.
pub enum ColorGlyph {
    /// Shapes on top of each other.
    Layers(Vec<Layer>),
    /// A PNG file, and where it goes in ems, as left, top, width and height.
    Picture(Vec<u8>, [f32; 4]),
}

pub struct Layer {
    pub outline: Vec<OutlineCommand>,
    /// `None` is the color of the text.
    pub color: Option<Color>,
    pub alpha: f32,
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
            shapes: Vec::new(),
            layers: Vec::new(),
            scale: 1.0 / f32::from(font.units_per_em()),
        };
        glyph.paint(&mut sink).ok()?;
        return Some(ColorGlyph::Layers(sink.layers));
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

struct Sink<'a> {
    scaler: &'a ScalerFont,
    colors: &'a [Color],
    /// From the glyph to its shapes, each including those before it.
    transforms: Vec<Matrix<f32>>,
    /// The shapes that are cut out, with the transforms they had.
    shapes: Vec<Option<(GlyphId, Matrix<f32>)>>,
    layers: Vec<Layer>,
    scale: f32,
}

impl Sink<'_> {
    fn transform(&self) -> Matrix<f32> {
        self.transforms.last().copied().unwrap_or_default()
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
        self.shapes.push(Some((glyph, self.transform())));
    }

    fn push_clip_box(&mut self, _: BoundingBox<f32>) {
        self.shapes.push(None);
    }

    fn pop_clip(&mut self) {
        self.shapes.pop();
    }

    fn fill(&mut self, brush: Brush<'_>) {
        let Some((glyph, transform)) = self.shapes.iter().rev().flatten().next() else { return };
        let (index, alpha) = match brush {
            Brush::Solid { palette_index, alpha } => (palette_index, alpha),
            Brush::LinearGradient { color_stops, .. }
            | Brush::RadialGradient { color_stops, .. }
            | Brush::SweepGradient { color_stops, .. } => {
                let Some(stop) = color_stops.get(color_stops.len() / 2) else { return };
                (stop.palette_index, stop.alpha)
            }
        };
        let color = match index {
            0xffff => None,
            _ => Some(self.colors.get(usize::from(index)).copied().unwrap_or(Color::BLACK)),
        };
        if self.layers.len() < MAX_LAYERS
            && let Some(outline) = outline(self.scaler, *glyph, self.scale, *transform)
        {
            self.layers.push(Layer { outline, color, alpha });
        }
    }

    fn push_layer(&mut self, _: CompositeMode) {}
}
