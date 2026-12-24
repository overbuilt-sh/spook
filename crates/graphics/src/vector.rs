//! What drawing on something else than pixels needs, such as a printed page.

use crate::canvas::Canvas;
use crate::shapes::{Border, rounded};
use crate::{Radii, line};
use spook_css::decoration::LineStyle;
use spook_css::{BorderStyle, Color};
use tiny_skia::{FillRule, Path, PathBuilder, Stroke, Transform};

pub use crate::rasterizer::{group, path};

/// Something that shapes can be drawn on. Transforms are from the units of a
/// path to those of the target.
pub trait Target {
    fn fill(&mut self, path: &Path, color: Color, rule: FillRule, transform: Transform);
    fn stroke(&mut self, path: &Path, color: Color, stroke: &Stroke, transform: Transform);
    /// Shows only what is inside of a path until the clip is popped.
    fn push_clip(&mut self, path: Path);
    /// The same with a rectangle that is in the units of everything else.
    fn push_area(&mut self, rect: [f32; 4]);
    fn pop_clip(&mut self);
}

impl Target for Canvas<'_> {
    fn fill(&mut self, path: &Path, color: Color, rule: FillRule, transform: Transform) {
        let paint = self.paint(color, true);
        self.fill_path(path, &paint, rule, transform);
    }

    fn stroke(&mut self, path: &Path, color: Color, stroke: &Stroke, transform: Transform) {
        let paint = self.paint(color, true);
        self.stroke_path(path, &paint, stroke, transform);
    }

    fn push_clip(&mut self, path: Path) {
        self.push_clip_path(path, FillRule::Winding);
    }

    fn push_area(&mut self, rect: [f32; 4]) {
        Canvas::push_clip(self, rect, Radii::default());
    }

    fn pop_clip(&mut self) {
        self.pop();
    }
}

/// The outline of a rectangle with elliptical corners, or `None` if there is
/// nothing in it.
pub fn rectangle([x, y, width, height]: [f32; 4], radii: Radii) -> Option<Path> {
    let mut builder = PathBuilder::new();
    rounded(&mut builder, [x, y, x + width, y + height], radii);
    builder.finish()
}

/// Draws a [`DisplayItem::Border`](crate::DisplayItem::Border).
pub fn border(
    target: &mut impl Target,
    [x, y, width, height]: [f32; 4],
    radii: Radii,
    widths: [f32; 4],
    colors: [Color; 4],
    styles: [BorderStyle; 4],
) {
    // Parts of borders are whole units wide, which are pixels otherwise.
    const FINE: f32 = 64.0;
    let border = Border {
        outer: [x, y, x + width, y + height].map(|n| n * FINE),
        radii: radii.map(|radius| radius.map(|n| n * FINE)),
        widths: widths.map(|width| width * FINE),
        colors,
        styles,
    };
    border.draw(target, Transform::from_scale(1.0 / FINE, 1.0 / FINE));
}

/// Draws a part of a [`DisplayItem::Line`](crate::DisplayItem::Line) that is not solid.
pub fn line(target: &mut impl Target, rect: [f32; 4], style: LineStyle, color: Color) {
    line::draw(target, Transform::identity(), rect, style, color);
}
