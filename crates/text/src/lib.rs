//! Text: finding fonts, shaping strings into glyphs, and glyph outlines.
//!
//! Layout depends on the [`TextShaper`] trait, not on system fonts, so layout
//! tests can use fixed metrics and give the same answer on every machine.

mod baselines;
pub mod bidi;
mod color;
mod database;
mod emoji;
mod export;
mod fallback;
mod files;
mod fonts;
mod glyphs;
mod installed;
mod math;
mod runs;
mod web;
mod woff;
pub mod words;

pub use baselines::Baselines;
pub use color::{Coat, ColorGlyph, CompositeMode, Extend, Layer, Shape, Step, Tint};
pub use database::FontData;
pub use export::FontFile;
pub use fonts::Fonts;
pub use glyphs::{Glyphs, Held};
pub use installed::font_paths;
pub use math::{Growth, Ink, MathConstant, Stretched};
pub use runs::takes_emphasis;
pub use spook_css::{FontRequest, FontUnit};

use spook_css::font::FeatureGroup;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};
pub use web::{WebFace, chooses};

/// Distances from the baseline in pixels, all positive.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontMetrics {
    pub ascent: f32,
    pub descent: f32,
    pub line_gap: f32,
    /// The height of a lowercase letter.
    pub x_height: f32,
    pub cap_height: f32,
    /// How far the top of an underline is below the baseline, and how thick it
    /// is.
    pub underline: [f32; 2],
    /// How far the baseline of letters is below the one that lines are aligned
    /// at, which is in the middle of vertical ones.
    pub sunk: f32,
}

/// A font face as known to the [`TextShaper`] that returned it. The lower half
/// is its slot, which others get once it is gone. The upper half is how many came
/// before it, so that a number that is out of date finds nothing, and never
/// another font.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FaceId(pub u64);

impl FaceId {
    fn new(before: u32, slot: usize) -> Self {
        Self(u64::from(before) << 32 | slot as u64)
    }

    fn slot(self) -> usize {
        self.0 as u32 as usize
    }
}

/// A glyph placed relative to the start of its text, on the baseline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glyph {
    pub id: u32,
    /// Where the first letter that it is for is in the text, in bytes.
    pub start: u32,
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GlyphRun {
    pub face: FaceId,
    /// Keeps that font for as long as anyone may draw this.
    pub held: Held,
    /// How large it is, relative to the size of the font.
    pub scale: f32,
    /// Whether the glyphs stand upright in a vertical line. Seen from the line,
    /// they lie on their left side.
    pub upright: bool,
    /// Whether the first letters are on the right.
    pub reversed: bool,
    /// Whether it only stands in for a font that is still on its way. It keeps
    /// the room for that, but pages do not show it.
    pub hidden: bool,
    pub glyphs: Vec<Glyph>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShapedText {
    pub text: Arc<str>,
    /// Whether letters are only as thick as the font has them, also where
    /// others are drawn thicker.
    pub is_thin: bool,
    pub width: f32,
    /// How far fonts other than the first one ask lines to extend above and
    /// below the baseline.
    pub fallback: [f32; 2],
    /// How far a sign that was stretched reaches from the baseline.
    pub tall: f32,
    pub runs: Vec<GlyphRun>,
    /// The width without the spaces at the end, for layout to remember.
    pub kept: OnceLock<f32>,
    /// The clusters of what was shaped together with the text around it, as
    /// its letters alone do not tell.
    pub clusters: Option<Arc<[Cluster]>>,
    pub mark: Mark,
}

impl ShapedText {
    /// About how much memory it takes.
    pub(crate) fn bytes(&self) -> usize {
        let runs = self.runs.iter().map(|run| size_of_val(run) + size_of_val(&*run.glyphs)).sum::<usize>();
        let clusters = self.clusters.as_ref().map_or(0, |clusters| size_of_val(&**clusters));
        size_of::<Self>() + self.text.len() + runs + clusters
    }

    /// The same without what is hidden.
    pub fn shown(self: &Arc<Self>) -> Arc<Self> {
        if !self.runs.iter().any(|run| run.hidden) {
            return self.clone();
        }
        let mut shown = Self::clone(self);
        shown.runs.retain(|run| !run.hidden);
        shown.into()
    }
}

/// A number that stands for how a text looks, for whoever compares many. It is
/// not part of the text, and a copy that may be changed starts without it.
#[derive(Default)]
pub struct Mark(OnceLock<u64>);

impl Mark {
    pub fn get(&self, find: impl FnOnce() -> u64) -> u64 {
        *self.0.get_or_init(find)
    }
}

impl Clone for Mark {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl PartialEq for Mark {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl std::fmt::Debug for Mark {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Mark")
    }
}

/// Glyphs that belong together, and the letters they stand for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cluster {
    /// Where its first letter is in the text, in bytes.
    pub start: usize,
    pub left: f32,
    pub right: f32,
    pub upright: bool,
}

/// Shaped text, and the clusters in it from left to right. There is one for
/// each glyph; those of the same cluster are the same.
pub type Clustered = (Arc<ShapedText>, Vec<Cluster>);

/// What the letters on both sides of a place do to each other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Contact {
    None,
    /// They move closer, or get other forms.
    Near,
    /// They become one glyph.
    Merged,
}

pub trait TextShaper {
    /// Those that lines are made with, in whole pixels where fonts are real.
    fn metrics(&self, font: &FontRequest) -> FontMetrics;
    /// Those of text that is drawn larger or smaller afterwards.
    fn exact_metrics(&self, font: &FontRequest) -> FontMetrics {
        self.metrics(font)
    }
    fn baselines(&self, font: &FontRequest) -> Baselines {
        Baselines::new(&self.metrics(font))
    }
    /// `rtl` is whether the text runs from right to left. Without it, the
    /// letters decide.
    fn shape_in(&self, font: &FontRequest, text: &str, rtl: Option<bool>) -> Arc<ShapedText>;

    fn shape(&self, font: &FontRequest, text: &str) -> Arc<ShapedText> {
        self.shape_in(font, text, None)
    }

    fn contact(&self, _font: &FontRequest, _around: [&str; 2], _rtl: bool) -> Contact {
        Contact::None
    }

    /// Shapes text as a whole, and cuts it into parts that end at `ends`. If
    /// letters of several parts share a glyph, the first part has it, and the
    /// others have the room for their letters.
    fn shape_parts(
        &self,
        font: &FontRequest,
        text: &str,
        rtl: bool,
        ends: &[usize],
    ) -> Rc<[Arc<ShapedText>]> {
        let starts = std::iter::once(0).chain(ends.iter().copied());
        starts.zip(ends).map(|(start, end)| self.shape_in(font, &text[start..*end], Some(rtl))).collect()
    }

    /// What a font says about the layout of formulas, in pixels or as a part of
    /// something.
    fn math_constant(&self, _font: &FontRequest, constant: MathConstant) -> f32 {
        match constant {
            MathConstant::ScriptPercentScaleDown => 0.71,
            MathConstant::ScriptScriptPercentScaleDown => 0.5041,
            _ => 0.0,
        }
    }

    fn ink(&self, font: &FontRequest, _shaped: &ShapedText) -> Ink {
        let metrics = self.metrics(font);
        Ink { above: metrics.ascent, below: metrics.descent, ..Ink::default() }
    }

    /// Makes a sign that is at least this large, if the font can. With it goes
    /// whether text runs from right to left.
    fn stretch(
        &self,
        _font: &FontRequest,
        _sign: (char, bool),
        _growth: Growth,
        _size: f32,
    ) -> Option<Stretched> {
        None
    }

    /// How wide a sign that grows down gets at most.
    fn widest_stretch(&self, _font: &FontRequest, _sign: (char, bool)) -> Option<f32> {
        None
    }

    /// The size of a unit like `1ex`.
    fn unit(&self, font: &FontRequest, unit: FontUnit) -> f32 {
        let metrics = self.metrics(font);
        match unit {
            FontUnit::X => metrics.x_height,
            FontUnit::Zero => {
                // As wide as the font says, whatever its features add to that.
                let mut plain = font.options.as_deref().cloned().unwrap_or_default();
                plain.features = Default::default();
                plain.alternates.clear();
                plain.features[FeatureGroup::Settings as usize] = vec![(*b"kern", 0), (*b"vkrn", 0)];
                self.shape(&FontRequest { options: Some(Rc::new(plain)), ..font.clone() }, "0").width
            }
            FontUnit::Capital => metrics.cap_height,
            FontUnit::Ideograph => {
                let shaped = self.shape(font, "水");
                let is_known = shaped.runs.iter().flat_map(|run| &run.glyphs).all(|glyph| glyph.id != 0);
                if is_known { shaped.width } else { font.size }
            }
            FontUnit::Script => self.math_constant(font, MathConstant::ScriptPercentScaleDown),
            FontUnit::InnerScript => self.math_constant(font, MathConstant::ScriptScriptPercentScaleDown),
            FontUnit::Line => metrics.ascent + metrics.descent + metrics.line_gap,
        }
    }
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

impl OutlineCommand {
    /// Where it goes, and what bends it on the way.
    pub fn points(self) -> impl Iterator<Item = [f32; 2]> {
        let points = match self {
            Self::Move(to) | Self::Line(to) => [Some(to), None, None],
            Self::Quad(a, to) => [Some(a), Some(to), None],
            Self::Cubic(a, b, to) => [Some(a), Some(b), Some(to)],
            Self::Close => [None; 3],
        };
        points.into_iter().flatten()
    }

    /// The same further to the right.
    fn moved(self, by: f32) -> Self {
        let at = |[x, y]: [f32; 2]| [x + by, y];
        match self {
            Self::Move(to) => Self::Move(at(to)),
            Self::Line(to) => Self::Line(at(to)),
            Self::Quad(a, to) => Self::Quad(at(a), at(to)),
            Self::Cubic(a, b, to) => Self::Cubic(at(a), at(b), at(to)),
            Self::Close => Self::Close,
        }
    }
}
