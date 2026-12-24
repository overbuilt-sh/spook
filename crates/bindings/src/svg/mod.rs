//! The objects of SVG: <https://svgwg.org/svg2-draft/types.html>
//!
//! Attributes are what counts. Objects that stand for one, or for a part of
//! one, look at it whenever a script asks them something, and write it when
//! they change. So nothing has to be told about attributes that change.

pub mod animated;
pub mod elements;
pub mod filters;
pub mod list;
pub mod path;
pub mod queries;
pub mod smil;
pub mod values;

pub use animated::Animated;
pub use spook_svg::Side;

use crate::cssom::geometry;
use crate::embedder::Rect;
use crate::webidl::Cx;
use list::List;
use spook_js::{JsResult, Tracer, Value};
use std::cell::Cell;
use std::rc::Rc;
use values::{Item, Transform};

/// What an object is part of: a list, an attribute as a whole or, for a
/// matrix, a transform.
#[derive(Clone, Copy, Debug, Default)]
pub struct Home {
    /// Undefined once it was taken out.
    pub owner: Value,
    /// Whether scripts cannot change it.
    pub fixed: bool,
}

impl Home {
    pub fn trace(home: &Cell<Option<Self>>, tracer: &mut Tracer) {
        if let Some(home) = home.get() {
            tracer.value(home.owner);
        }
    }

    pub fn check(self, cx: &mut Cx) -> JsResult<()> {
        if self.fixed {
            return cx.throw("NoModificationAllowedError", "This value cannot be changed");
        }
        Ok(())
    }
}

/// What an object says.
#[derive(Clone, Debug, PartialEq)]
pub enum Data {
    Number(f32),
    /// A number and which of the units it is in.
    Length(f32, usize),
    /// A length with `var()` or the like, as it is written.
    Unknown(Rc<str>),
    Angle(f32, usize),
    Point([f64; 2]),
    Rect(Rect),
    /// How to align something, and whether all of it has to show.
    Ratio(u16, u16),
    Transform(Transform),
    Matrix([f64; 6]),
    Word(Rc<str>),
}

/// Where an object belongs, if it is one of those that can.
fn home(cx: &Cx, object: Value) -> Option<Home> {
    match cx.state_of::<Item>(object) {
        Some(item) => Some(item.home.get()),
        None => geometry::home(cx, object).map(Option::unwrap_or_default),
    }
}

fn set_home(cx: &Cx, object: Value, home: Home) {
    match cx.state_of::<Item>(object) {
        Some(item) => item.home.set(home),
        None => geometry::set_home(cx, object, home),
    }
}

fn raw(cx: &Cx, object: Value) -> Option<Data> {
    match cx.state_of::<Item>(object) {
        Some(item) => Some(item.data.borrow().clone()),
        None => geometry::raw(cx, object),
    }
}

fn put(cx: &Cx, object: Value, data: Data) {
    match cx.state_of::<Item>(object) {
        Some(item) => _ = item.data.replace(data),
        None => geometry::put(cx, object, &data),
    }
}

/// What an object says now.
pub fn read(cx: &mut Cx, object: Value) -> JsResult<Data> {
    let Home { owner, fixed: is_fixed } = home(cx, object).unwrap_or_default();
    if cx.state_of::<List>(owner).is_some() {
        // This may take it out, or give it another value.
        list::sync(cx, owner)?;
    } else if let Some(animated) = cx.state_of::<Animated>(owner) {
        let data = animated.data(cx, is_fixed);
        put(cx, object, data);
    } else if let Some(node) = cx.node_of(owner) {
        put(cx, object, queries::moved(cx, node));
    } else if !owner.is_undefined()
        && let Data::Transform(transform) = read(cx, owner)?
    {
        put(cx, object, Data::Matrix(transform.matrix));
    }
    match raw(cx, object) {
        Some(data) => Ok(data),
        None => cx.type_error("Illegal invocation"),
    }
}

/// Changes an object, or tells what it belongs to that it changed.
pub fn write(cx: &mut Cx, object: Value, data: Option<Data>) -> JsResult<()> {
    let home = home(cx, object).unwrap_or_default();
    home.check(cx)?;
    if let Some(data) = data {
        put(cx, object, data);
    }
    if home.owner.is_undefined() {
        return Ok(());
    }
    if cx.state_of::<List>(home.owner).is_some() {
        return list::save(cx, home.owner);
    }
    let Some(data) = raw(cx, object) else { return Ok(()) };
    if let Some(animated) = cx.state_of::<Animated>(home.owner) {
        animated.save(cx, &data.text());
    } else if let (Some(node), Data::Point(point)) = (cx.node_of(home.owner), &data) {
        queries::set_moved(cx, node, *point);
    } else if let Data::Matrix(matrix) = data {
        write(cx, home.owner, Some(Data::Transform(Transform::from_matrix(matrix))))?;
    }
    Ok(())
}

/// The object for a value.
fn make(cx: &mut Cx, data: Data, home: Home) -> JsResult {
    let interface = match &data {
        Data::Word(word) => return cx.new_string(word),
        Data::Number(_) => "SVGNumber",
        Data::Length(..) | Data::Unknown(_) => "SVGLength",
        Data::Angle(..) => "SVGAngle",
        Data::Ratio(..) => "SVGPreserveAspectRatio",
        Data::Transform(_) => "SVGTransform",
        Data::Point([x, y]) => {
            let point = geometry::new_point(cx, [*x, *y, 0.0, 1.0])?;
            set_home(cx, point, home);
            return Ok(point);
        }
        Data::Rect(rect) => {
            let rect = geometry::new_rect(cx, *rect)?;
            set_home(cx, rect, home);
            return Ok(rect);
        }
        Data::Matrix(matrix) => {
            let matrix = geometry::new_flat(cx, *matrix)?;
            set_home(cx, matrix, home);
            return Ok(matrix);
        }
    };
    cx.create(interface, Item { data: data.into(), home: home.into() })
}

/// An argument that is a `float`.
fn float(cx: &mut Cx, index: usize) -> JsResult<f32> {
    let number = cx.double(index)? as f32;
    if number.is_finite() { Ok(number) } else { cx.type_error("The number is too large") }
}
