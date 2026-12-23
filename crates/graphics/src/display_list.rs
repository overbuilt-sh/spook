use crate::Bitmap;
use spook_css::{BorderStyle, Color};
use spook_text::{OutlineCommand, ShapedText};
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineCap {
    Butt,
    Round,
    Square,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineJoin {
    Miter,
    Round,
    Bevel,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stroke {
    pub color: Color,
    /// In the path's own units.
    pub width: f32,
    pub cap: LineCap,
    pub join: LineJoin,
}

/// `[horizontal, vertical]` corner radii, clockwise from the top left.
pub type Radii = [[f32; 2]; 4];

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
        shaped: Rc<ShapedText>,
        origin: [f32; 2],
        size: f32,
        color: Color,
    },
    /// `transform` is `[a, b, c, d, e, f]`, from the path's units to CSS pixels.
    Path {
        path: Rc<[OutlineCommand]>,
        transform: [f32; 6],
        fill: Option<Color>,
        even_odd: bool,
        stroke: Option<Stroke>,
    },
    /// Fills `rect` with copies of a picture. `tile` is where one of them goes.
    Image {
        bitmap: Arc<Bitmap>,
        rect: [f32; 4],
        tile: [f32; 4],
    },
    /// Shows only what is inside a rectangle, until the matching [`Self::Pop`].
    PushClip {
        rect: [f32; 4],
        radii: Radii,
    },
    /// Draws what follows as one picture that is then made see-through.
    PushOpacity(f32),
    /// Applies a transform to the coordinates that follow.
    PushTransform([f32; 6]),
    /// Stops scrolling what follows with the page.
    PushFixed,
    Pop,
}

#[derive(Clone, Default)]
pub struct DisplayList {
    pub items: Vec<DisplayItem>,
}
