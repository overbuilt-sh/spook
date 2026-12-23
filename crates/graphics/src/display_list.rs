use spook_css::Color;
use spook_text::{OutlineCommand, ShapedText};
use std::rc::Rc;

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

/// Rectangles are `[x, y, width, height]` in CSS pixels.
#[derive(Clone, Debug)]
pub enum DisplayItem {
    Rect {
        rect: [f32; 4],
        radius: f32,
        color: Color,
    },
    /// Widths and colors are top, right, bottom, left.
    Border {
        rect: [f32; 4],
        radius: f32,
        widths: [f32; 4],
        colors: [Color; 4],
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
}

#[derive(Clone, Debug, Default)]
pub struct DisplayList {
    pub items: Vec<DisplayItem>,
}
