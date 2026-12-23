use spook_css::{ComputedStyle, Edges};
use spook_dom::NodeId;
use spook_text::{FontMetrics, ShapedText};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.width && y < self.y + self.height
    }

    pub fn translate(self, x: f32, y: f32) -> Self {
        Self { x: self.x + x, y: self.y + y, ..self }
    }
}

#[derive(Clone, Debug)]
pub enum FragmentContent {
    Box,
    Text { shaped: Rc<ShapedText>, metrics: FontMetrics },
}

/// A positioned piece of a box. An inline box has one fragment per line.
#[derive(Clone, Debug)]
pub struct Fragment {
    /// The element that generated this, for hit testing. Anonymous boxes have
    /// none; text has its parent element.
    pub node: Option<NodeId>,
    pub style: Rc<ComputedStyle>,
    /// The border box, relative to the parent fragment's border box.
    pub rect: Rect,
    /// Borders actually present: a box split across lines loses its inner ones.
    pub border: Edges<f32>,
    pub content: FragmentContent,
    pub children: Vec<Fragment>,
}
