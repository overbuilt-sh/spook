//! What shapes are filled with: colors, gradients and patterns.
//! <https://html.spec.whatwg.org/multipage/canvas.html#fill-and-stroke-styles>

use super::Source;
use super::path::Matrix;
use crate::cssom::geometry;
use crate::webidl::Member::Method;
use crate::webidl::{Cx, Interface, State, interface};
use spook_css::Color;
use spook_css::color_space::{AnyColor, Space};
use spook_graphics::surface::{Ink, Picture};
use spook_js::{JsResult, Tracer, Value};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// Color stops kept in one gradient.
const MAX_STOPS: usize = 4096;

pub struct Gradient {
    /// With the colors as sRGB.
    ink: RefCell<Ink>,
    /// The color of each stop as it was written.
    written: RefCell<Vec<AnyColor>>,
}
impl State for Gradient {}

impl Gradient {
    fn with_ink(&self, space: Space, draw: impl FnOnce(&Ink)) {
        if space == Space::Srgb {
            return draw(&self.ink.borrow());
        }
        let mut ink = self.ink.borrow().clone();
        if let Ink::Linear { stops, .. } | Ink::Radial { stops, .. } | Ink::Conic { stops, .. } = &mut ink {
            for ((_, color), written) in stops.iter_mut().zip(&*self.written.borrow()) {
                *color = written.shown_in(space);
            }
        }
        draw(&ink);
    }
}

pub struct Pattern {
    picture: Picture,
    repeats: [bool; 2],
    transform: Cell<Matrix>,
    pub is_clean: bool,
}
impl State for Pattern {}

/// A color that a script chose.
#[derive(Clone, Copy)]
pub struct Tint {
    /// What it looks like in sRGB.
    pub shown: Color,
    written: AnyColor,
}

impl From<Color> for Tint {
    fn from(color: Color) -> Self {
        Self { shown: color, written: color.into() }
    }
}

impl Tint {
    /// Where the text says `currentcolor`, `current` is used.
    pub fn from_css(text: &str, current: Color) -> Option<Self> {
        let written = AnyColor::from_css(text, current)?;
        Some(Self { shown: written.to_srgb(), written })
    }

    /// What it looks like on a canvas with this space.
    pub fn shown_in(self, space: Space) -> Color {
        if space == Space::Srgb { self.shown } else { self.written.shown_in(space) }
    }

    /// <https://html.spec.whatwg.org/multipage/canvas.html#serialisation-of-a-color>
    pub fn text(self) -> String {
        if self.written.legacy { serialize(self.shown) } else { self.written.function_text() }
    }
}

/// The value of `fillStyle` or `strokeStyle`.
#[derive(Clone)]
pub enum Style {
    Color(Tint),
    Gradient(Value, Rc<Gradient>),
    Pattern(Value, Rc<Pattern>),
}

impl Style {
    pub fn trace(&self, tracer: &mut Tracer) {
        if let Self::Gradient(object, _) | Self::Pattern(object, _) = self {
            tracer.value(*object);
        }
    }

    pub fn value(&self, cx: &mut Cx) -> JsResult {
        match self {
            Self::Color(color) => cx.new_string(&color.text()),
            Self::Gradient(object, _) | Self::Pattern(object, _) => Ok(*object),
        }
    }

    /// That of glyphs whose look depends on it. The others are drawn over.
    pub fn color(&self) -> Color {
        if let Self::Color(color) = self { color.shown } else { Color::BLACK }
    }

    /// The stops of a gradient are only borrowed for the drawing, as there can be many.
    pub fn with_ink(&self, space: Space, draw: impl FnOnce(&Ink)) {
        match self {
            Self::Color(color) => draw(&Ink::Color(color.shown_in(space))),
            Self::Gradient(_, gradient) => gradient.with_ink(space, draw),
            Self::Pattern(_, pattern) => draw(&Ink::Pattern {
                picture: pattern.picture.clone(),
                repeats: pattern.repeats,
                transform: pattern.transform.get().map(|n| n as f32),
            }),
        }
    }

    pub fn is_clean(&self) -> bool {
        !matches!(self, Self::Pattern(_, pattern) if !pattern.is_clean)
    }
}

fn serialize(Color { r, g, b, a }: Color) -> String {
    if a == 255 {
        return format!("#{r:02x}{g:02x}{b:02x}");
    }
    // Two digits if they are enough to tell the value.
    let alpha = f64::from(a) / 255.0;
    let short = (alpha * 100.0).round() / 100.0;
    let is_enough = (short * 255.0).round() == f64::from(a);
    let alpha = if is_enough { short } else { (alpha * 1000.0).round() / 1000.0 };
    format!("rgba({r}, {g}, {b}, {alpha})")
}

/// Makes a gradient without any stops yet.
pub fn gradient(cx: &mut Cx, ink: Ink) -> JsResult {
    cx.create("CanvasGradient", Gradient { ink: RefCell::new(ink), written: RefCell::default() })
}

pub fn pattern(cx: &mut Cx) -> JsResult {
    let mut source = super::source(cx, cx.arg(0))?;
    if cx.state_of::<crate::webcodecs::FrameHolder>(cx.arg(0)).is_some() {
        source = source.map(Source::fitted);
    }
    let repeats = match cx.string_not_null(1)?.as_str() {
        "" | "repeat" => [true, true],
        "repeat-x" => [true, false],
        "repeat-y" => [false, true],
        "no-repeat" => [false, false],
        _ => return cx.throw("SyntaxError", "That is not a way to repeat"),
    };
    let Some(Source { picture, is_clean, .. }) = source else { return Ok(Value::Null) };
    let transform = Cell::new(super::path::IDENTITY);
    cx.create("CanvasPattern", Pattern { picture, repeats, transform, is_clean })
}

pub const CANVAS_GRADIENT: Interface =
    interface("CanvasGradient").everywhere().members(&[Method("addColorStop", 2, |cx| {
        let (at, text) = (cx.double(0)?, cx.string(1)?);
        if !(0.0..=1.0).contains(&at) {
            return cx.throw("IndexSizeError", "The offset is not between 0 and 1");
        }
        // There is no element whose color this could be.
        let Some(color) = Tint::from_css(&text, Color::BLACK) else {
            return cx.throw("SyntaxError", "That is not a color");
        };
        let gradient = cx.state::<Gradient>()?;
        let (mut ink, mut written) = (gradient.ink.borrow_mut(), gradient.written.borrow_mut());
        if let Ink::Linear { stops, .. } | Ink::Radial { stops, .. } | Ink::Conic { stops, .. } = &mut *ink
            && stops.len() < MAX_STOPS
        {
            let place = stops.partition_point(|(known, _)| *known <= at as f32);
            stops.insert(place, (at as f32, color.shown));
            written.insert(place, color.written);
        }
        Ok(Value::Undefined)
    })]);

pub const CANVAS_PATTERN: Interface =
    interface("CanvasPattern").everywhere().members(&[Method("setTransform", 0, |cx| {
        let matrix = cx.dict(0)?;
        let transform = geometry::flat(cx, matrix)?;
        if transform.iter().all(|n| n.is_finite()) {
            cx.state::<Pattern>()?.transform.set(transform);
        }
        Ok(Value::Undefined)
    })]);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stops_are_borrowed_and_can_change_between_drawings() {
        let ink = Ink::Linear { from: [0.0; 2], to: [1.0, 0.0], stops: vec![(0.0, Color::BLACK)] };
        let gradient = Rc::new(Gradient { ink: RefCell::new(ink), written: RefCell::default() });
        let saved = Style::Gradient(Value::Undefined, gradient.clone()).clone();
        let count = |style: &Style| {
            let mut count = 0;
            style.with_ink(Space::Srgb, |ink| {
                assert!(std::ptr::eq(ink, &*gradient.ink.borrow()));
                if let Ink::Linear { stops, .. } = ink {
                    count = stops.len();
                }
            });
            count
        };
        assert_eq!(count(&saved), 1);
        if let Ink::Linear { stops, .. } = &mut *gradient.ink.borrow_mut() {
            stops.push((1.0, Color::WHITE));
        }
        assert_eq!(count(&saved), 2);
    }
}
