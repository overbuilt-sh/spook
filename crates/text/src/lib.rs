//! Text: finding fonts, shaping strings into glyphs, and glyph outlines.
//!
//! Layout depends on the [`TextShaper`] trait, not on system fonts, so layout
//! tests can use fixed metrics and give the same answer on every machine.
//!
//! Known gaps: bidirectional reordering, color glyphs, synthetic bold and
//! italic, and web fonts.

mod database;
mod fonts;

pub use fonts::Fonts;
use spook_css::{FontFamily, FontStyle};
use std::rc::Rc;

/// What a piece of text asks for, in CSS terms.
#[derive(Clone, Debug, PartialEq)]
pub struct FontRequest {
    pub families: Rc<[FontFamily]>,
    pub weight: u16,
    pub style: FontStyle,
    /// Pixels per em.
    pub size: f32,
}

/// Distances from the baseline in pixels, all positive.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontMetrics {
    pub ascent: f32,
    pub descent: f32,
    pub line_gap: f32,
    /// The height of a lowercase letter.
    pub x_height: f32,
}

/// A font face as known to the [`TextShaper`] that returned it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FaceId(pub u32);

/// A glyph placed relative to the start of its text, on the baseline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glyph {
    pub id: u32,
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GlyphRun {
    pub face: FaceId,
    pub glyphs: Vec<Glyph>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShapedText {
    pub width: f32,
    pub runs: Vec<GlyphRun>,
}

pub trait TextShaper {
    fn metrics(&self, font: &FontRequest) -> FontMetrics;
    fn shape(&self, font: &FontRequest, text: &str) -> Rc<ShapedText>;
}

/// One step of a glyph outline, in ems with y pointing down.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OutlineCommand {
    Move([f32; 2]),
    Line([f32; 2]),
    Quad([f32; 2], [f32; 2]),
    Cubic([f32; 2], [f32; 2], [f32; 2]),
    Close,
}
