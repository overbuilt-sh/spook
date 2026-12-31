use crate::contents::Contents;
use crate::effects::Effects;
use crate::{Bitmap, Brush, Gradient, Live, LookPart, Surface};
use spook_css::background::Composite;
use spook_css::decoration::LineStyle;
use spook_css::filter::{BlendMode, Filter};
use spook_css::{BorderStyle, Color};
use spook_media::Screen;
use spook_text::{OutlineCommand, ShapedText};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineCap {
    Butt,
    Round,
    Square,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineJoin {
    Miter,
    /// Cuts corners that are too long instead of leaving them out.
    MiterClip,
    Round,
    Bevel,
}

#[derive(Clone)]
pub struct Stroke {
    pub brush: Brush,
    pub shape: StrokeShape,
}

/// Lengths are in the path's own units.
#[derive(Clone, Debug, PartialEq)]
pub struct StrokeShape {
    pub width: f32,
    pub cap: LineCap,
    pub join: LineJoin,
    pub miter_limit: f32,
    /// The lengths of dashes and of the gaps after them, and where along them
    /// the line starts.
    pub dashes: Option<(Vec<f32>, f32)>,
}

impl StrokeShape {
    pub fn plain(width: f32) -> Self {
        Self { width, cap: LineCap::Butt, join: LineJoin::Miter, miter_limit: 4.0, dashes: None }
    }
}

/// Corner radii and shapes, clockwise from the top left.
pub use spook_css::Radii;

/// Some text on one line. `origin` is the start of the baseline.
#[derive(Clone, Debug)]
pub struct TextRun {
    pub shaped: Arc<ShapedText>,
    pub origin: [f32; 2],
    pub size: f32,
}

/// How copies of a picture are laid out.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tiling {
    /// Where one of them goes.
    pub tile: [f32; 4],
    /// The space between two.
    pub gap: [f32; 2],
    /// Whether pixels of a picture keep their edges when it is scaled.
    pub is_sharp: bool,
}

impl Tiling {
    /// A single copy.
    pub fn once(tile: [f32; 4]) -> Self {
        Self { tile, gap: [0.0; 2], is_sharp: false }
    }
}

/// How far something moves, which can change without a new display list.
#[derive(Debug, Default)]
pub struct Shift(AtomicU64);

impl Shift {
    pub fn get(&self) -> [f32; 2] {
        let bits = self.0.load(Ordering::Relaxed);
        [f32::from_bits((bits >> 32) as u32), f32::from_bits(bits as u32)]
    }

    pub fn set(&self, [x, y]: [f32; 2]) {
        self.0.store(u64::from(x.to_bits()) << 32 | u64::from(y.to_bits()), Ordering::Relaxed);
    }
}

/// How much of what it covers a drawing lets through.
pub struct MaskLayer {
    pub items: Vec<DisplayItem>,
    /// Whether brightness counts, and not only how opaque it is.
    pub luminance: bool,
    /// How this goes together with the masks below it.
    pub composite: Composite,
}

/// Rectangles are `[x, y, width, height]` in CSS pixels.
#[derive(Clone)]
pub enum DisplayItem {
    Rect {
        rect: [f32; 4],
        radii: Radii,
        color: Color,
    },
    /// Widths, colors and styles are top, right, bottom, left.
    Border {
        rect: [f32; 4],
        radii: Radii,
        widths: [f32; 4],
        colors: [Color; 4],
        styles: [BorderStyle; 4],
    },
    /// `origin` is the start of the baseline.
    Text {
        shaped: Arc<ShapedText>,
        origin: [f32; 2],
        size: f32,
        color: Color,
        /// How soft the edges are if this is a shadow.
        blur: Option<f32>,
    },
    /// A line on text. It goes around the letters of `skip`.
    Line {
        rect: [f32; 4],
        style: LineStyle,
        color: Color,
        skip: Option<TextRun>,
    },
    /// Whatever is on a surface at the time of drawing.
    Surface {
        surface: Arc<Mutex<Surface>>,
        rect: [f32; 4],
        /// The same as in a [`Tiling`].
        is_sharp: bool,
    },
    /// The picture of a film that is due at the time of drawing.
    Film {
        screen: Screen,
        rect: [f32; 4],
    },
    /// The shadow of `shape`, which shows only outside of `edge`. An inset one
    /// is around `shape` instead and shows only inside of `edge`.
    Shadow {
        shape: ([f32; 4], Radii),
        edge: ([f32; 4], Radii),
        color: Color,
        blur: f32,
        inset: bool,
    },
    /// `transform` is `[a, b, c, d, e, f]`, from the path's units to CSS pixels.
    Path {
        path: Arc<[OutlineCommand]>,
        transform: [f32; 6],
        fill: Option<Brush>,
        even_odd: bool,
        stroke: Option<Stroke>,
    },
    /// Fills `rect` with copies of a picture.
    Image {
        bitmap: Arc<Bitmap>,
        rect: [f32; 4],
        tiling: Tiling,
    },
    /// The same for a gradient, whose points are relative to a copy.
    Gradient {
        gradient: Arc<Gradient>,
        rect: [f32; 4],
        tiling: Tiling,
    },
    /// The same for a small drawing, whose points are too.
    Drawing {
        items: Arc<[DisplayItem]>,
        rect: [f32; 4],
        tiling: Tiling,
    },
    /// Shows only what is inside a rectangle, until the matching [`Self::Pop`].
    PushClip {
        rect: [f32; 4],
        radii: Radii,
    },
    /// The same, but shows only what is inside the letters of a text.
    PushClipText(Arc<[TextRun]>),
    /// Shows what follows only as much as the masks say, topmost first.
    PushMask(Arc<[MaskLayer]>),
    /// Shows what follows only inside of a path in CSS pixels.
    PushClipPath {
        path: Arc<[OutlineCommand]>,
        even_odd: bool,
    },
    /// Draws what follows as one picture that is then made see-through.
    PushOpacity(f32),
    /// Draws what follows as one picture that then goes together with what is
    /// below. Such things only see what was drawn since the last push of a
    /// layer, of which one that is `Normal` is just that.
    PushBlend(BlendMode),
    /// Draws what follows as one picture that is then changed.
    PushFilters(Arc<[Filter<f32>]>),
    /// The same with a filter made of several steps.
    PushEffects(Arc<Effects>),
    /// Changes what is behind a rectangle. The last `own` pushes belong to the
    /// same box, so that is below them.
    Backdrop {
        rect: [f32; 4],
        radii: Radii,
        filters: Arc<[Filter<f32>]>,
        /// The pushes that filter it instead, if a list is not enough.
        groups: Arc<[DisplayItem]>,
        own: usize,
    },
    /// The place of another document, by a number and its rectangle. Nothing is
    /// drawn unless that is put here.
    Embedded(u64, [f32; 4]),
    /// Applies a transform to the coordinates that follow.
    PushTransform([f32; 6]),
    /// Stops scrolling what follows with the page.
    PushFixed,
    /// Moves what follows, by whole pixels of the screen.
    PushShift(Arc<Shift>),
    /// Leaves out what a shift around this does.
    PushUnshift(Arc<Shift>),
    /// Does whatever a part of a look says at the time of drawing.
    PushLive(LookPart, Arc<Live>),
    Pop,
}

/// Without what is in it, which can be a lot.
impl std::fmt::Debug for DisplayItem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DisplayItem")
    }
}

impl DisplayItem {
    /// Whether this goes with a [`Self::Pop`].
    /// Nothing is drawn above and below these, except for rounding. `None` if
    /// that is not known, or if this changes how others are drawn.
    fn reach(&self) -> Option<[f32; 2]> {
        let ([_, y, _, height], around) = match self {
            Self::Rect { rect, .. }
            | Self::Border { rect, .. }
            | Self::Image { rect, .. }
            | Self::Gradient { rect, .. }
            | Self::Drawing { rect, .. }
            | Self::Surface { rect, .. }
            | Self::Film { rect, .. } => (*rect, 0.0),
            // Waves are higher than the line is thick.
            Self::Line { rect, .. } => (*rect, 4.0 * rect[3]),
            Self::Text { shaped, origin, size, blur, .. } => {
                ([0.0, origin[1], 0.0, 0.0], text_reach(shaped, *size, blur.unwrap_or(0.0)))
            }
            _ => return None,
        };
        let reach = [y.min(y + height) - around, y.max(y + height) + around];
        reach.iter().all(|y| y.is_finite()).then_some(reach)
    }

    pub fn is_push(&self) -> bool {
        matches!(
            self,
            Self::PushClip { .. }
                | Self::PushClipText(_)
                | Self::PushClipPath { .. }
                | Self::PushMask(_)
                | Self::PushOpacity(_)
                | Self::PushBlend(_)
                | Self::PushFilters(_)
                | Self::PushEffects(_)
                | Self::PushTransform(_)
                | Self::PushFixed
                | Self::PushShift(_)
                | Self::PushUnshift(_)
                | Self::PushLive(..)
        )
    }
}

/// How far text reaches from its baseline. Glyphs do by a couple of ems at most,
/// except for signs that were stretched.
pub(crate) fn text_reach(shaped: &ShapedText, size: f32, blur: f32) -> f32 {
    shaped.tall.max(2.0 * size) + 1.5 * blur
}

#[derive(Clone, Default)]
pub struct DisplayList {
    pub items: Vec<DisplayItem>,
    reaches: Vec<Option<[f32; 2]>>,
    /// Where the items are that only refer to something, once finished.
    references: Vec<u32>,
    /// Only known once this was compared with another list.
    contents: OnceLock<Contents>,
}

impl DisplayList {
    /// How many items are skipped at once if they are not in view.
    pub(crate) const STEP: usize = 32;

    /// Works out what can be skipped, once all items are there.
    pub fn finish(&mut self) {
        let reach = |items: &[DisplayItem]| {
            items.iter().try_fold([f32::INFINITY, f32::NEG_INFINITY], |[top, bottom], item| {
                let [start, end] = item.reach()?;
                Some([top.min(start), bottom.max(end)])
            })
        };
        // It stays for as long as the page looks like this.
        self.items.shrink_to_fit();
        self.reaches = self.items.chunks(Self::STEP).map(reach).collect();
        let is_reference = |item: &DisplayItem| {
            matches!(
                item,
                DisplayItem::PushShift(_)
                    | DisplayItem::PushUnshift(_)
                    | DisplayItem::PushLive(..)
                    | DisplayItem::Surface { .. }
                    | DisplayItem::Film { .. }
            )
        };
        let places = self.items.iter().enumerate().filter(|(_, item)| is_reference(item));
        self.references = places.map(|(index, _)| index as u32).collect();
        self.contents = OnceLock::new();
    }

    pub(crate) fn contents(&self) -> &Contents {
        self.contents.get_or_init(|| Contents::of(&self.items))
    }

    pub(crate) fn references(&self) -> impl Iterator<Item = &DisplayItem> {
        self.references.iter().filter_map(|index| self.items.get(*index as usize))
    }

    /// The top and bottom of each [`Self::STEP`] items, if all of them only
    /// draw something.
    pub(crate) fn reaches(&self) -> &[Option<[f32; 2]>] {
        if self.reaches.len() == self.items.len().div_ceil(Self::STEP) { &self.reaches } else { &[] }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stretched_signs_reach_far() {
        let mut shaped = ShapedText { width: 10.0, ..ShapedText::default() };
        assert_eq!(text_reach(&shaped, 10.0, 2.0), 23.0);
        shaped.tall = 300.0;
        assert_eq!(text_reach(&shaped, 10.0, 2.0), 303.0);
    }
}
