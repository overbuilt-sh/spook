//! What shapes are painted with: <https://svgwg.org/svg2-draft/pservers.html>

use crate::DisplayItem;
use spook_css::Color;
use std::sync::Arc;
use tiny_skia::{GradientStop, LinearGradient, Point, RadialGradient, Shader, SpreadMode, Transform};

#[derive(Clone)]
pub enum Brush {
    Color(Color),
    Gradient(Arc<ShapeGradient>),
    Pattern(Arc<ShapePattern>),
}

impl From<Color> for Brush {
    fn from(color: Color) -> Self {
        Self::Color(color)
    }
}

/// Where a gradient goes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GradientShape {
    Linear([f32; 2], [f32; 2]),
    /// Two circles, each a center and a radius.
    Radial([f32; 2], f32, [f32; 2], f32),
}

/// What is outside of a gradient.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spread {
    Pad,
    Reflect,
    Repeat,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ShapeGradient {
    pub shape: GradientShape,
    /// In ascending order. Never empty.
    pub stops: Vec<(f32, Color)>,
    pub spread: Spread,
    /// From the units of the gradient to those of the path.
    pub transform: [f32; 6],
    pub opacity: f32,
}

/// A drawing that repeats in all directions.
#[derive(Clone)]
pub struct ShapePattern {
    pub items: Arc<[DisplayItem]>,
    pub tile: [f32; 4],
    /// From the units of the drawing to those of the path.
    pub transform: [f32; 6],
    pub opacity: f32,
}

pub(crate) fn matrix([a, b, c, d, e, f]: [f32; 6]) -> Transform {
    Transform::from_row(a, b, c, d, e, f)
}

impl ShapeGradient {
    /// `alpha` is that of everything drawn now.
    pub(crate) fn shader(&self, alpha: f32) -> Option<Shader<'static>> {
        let alpha = alpha * self.opacity;
        let color = |color: Color| {
            let part = |channel: u8| f32::from(channel) / 255.0;
            tiny_skia::Color::from_rgba(part(color.r), part(color.g), part(color.b), part(color.a) * alpha)
        };
        let last = color(self.stops.last()?.1)?;
        let stops: Option<Vec<_>> =
            self.stops.iter().map(|(at, c)| Some(GradientStop::new(*at, color(*c)?))).collect();
        let stops = stops?;
        if stops.len() < 2 {
            return Some(Shader::SolidColor(last));
        }
        let mode = match self.spread {
            Spread::Pad => SpreadMode::Pad,
            Spread::Reflect => SpreadMode::Reflect,
            Spread::Repeat => SpreadMode::Repeat,
        };
        let point = |[x, y]: [f32; 2]| Point::from_xy(x, y);
        let transform = matrix(self.transform);
        let shader = match self.shape {
            // Without a direction, or room for one, only the end shows.
            GradientShape::Linear(from, to) if from == to => None,
            GradientShape::Radial(_, _, _, 0.0) => None,
            GradientShape::Linear(from, to) => {
                LinearGradient::new(point(from), point(to), stops, mode, transform)
            }
            GradientShape::Radial(from, start, to, end) => {
                RadialGradient::new(point(from), start, point(to), end, stops, mode, transform)
            }
        };
        Some(shader.unwrap_or(Shader::SolidColor(last)))
    }
}
