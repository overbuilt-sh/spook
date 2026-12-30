//! What shapes are filled with: colors, gradients and patterns.
//! <https://html.spec.whatwg.org/multipage/canvas.html#fill-and-stroke-styles>

use super::Source;
use super::path::Matrix;
use crate::cssom::geometry;
use crate::webidl::Member::Method;
use crate::webidl::{Cx, Interface, State, interface};
use spook_css::Color;
use spook_graphics::surface::{Ink, Picture};
use spook_js::{JsResult, Tracer, Value};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// Color stops kept in one gradient.
const MAX_STOPS: usize = 4096;

pub struct Gradient(pub RefCell<Ink>);
impl State for Gradient {}

pub struct Pattern {
    picture: Picture,
    repeats: [bool; 2],
    transform: Cell<Matrix>,
    pub is_clean: bool,
}
impl State for Pattern {}

/// The value of `fillStyle` or `strokeStyle`.
#[derive(Clone)]
pub enum Style {
    Color(Color),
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
            Self::Color(color) => cx.new_string(&serialize(*color)),
            Self::Gradient(object, _) | Self::Pattern(object, _) => Ok(*object),
        }
    }

    /// That of glyphs whose look depends on it. The others are drawn over.
    pub fn color(&self) -> Color {
        if let Self::Color(color) = self { *color } else { Color::BLACK }
    }

    pub fn ink(&self) -> Ink {
        match self {
            Self::Color(color) => Ink::Color(*color),
            Self::Gradient(_, gradient) => gradient.0.borrow().clone(),
            Self::Pattern(_, pattern) => Ink::Pattern {
                picture: pattern.picture.clone(),
                repeats: pattern.repeats,
                transform: pattern.transform.get().map(|n| n as f32),
            },
        }
    }

    pub fn is_clean(&self) -> bool {
        !matches!(self, Self::Pattern(_, pattern) if !pattern.is_clean)
    }
}

/// <https://html.spec.whatwg.org/multipage/canvas.html#serialisation-of-a-color>
pub fn serialize(Color { r, g, b, a }: Color) -> String {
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
    cx.create("CanvasGradient", Gradient(RefCell::new(ink)))
}

pub fn pattern(cx: &mut Cx) -> JsResult {
    let source = super::source(cx, cx.arg(0))?;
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
        let is_current = text.trim().eq_ignore_ascii_case("currentcolor");
        let Some(color) = (if is_current { Some(Color::BLACK) } else { Color::from_css(&text) }) else {
            return cx.throw("SyntaxError", "That is not a color");
        };
        let gradient = cx.state::<Gradient>()?;
        let mut ink = gradient.0.borrow_mut();
        if let Ink::Linear { stops, .. } | Ink::Radial { stops, .. } | Ink::Conic { stops, .. } = &mut *ink
            && stops.len() < MAX_STOPS
        {
            let place = stops.partition_point(|(known, _)| *known <= at as f32);
            stops.insert(place, (at as f32, color));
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
