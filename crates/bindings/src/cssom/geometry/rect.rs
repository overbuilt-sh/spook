//! <https://drafts.csswg.org/geometry-1/#DOMRect>

use super::{least, members, most, numbers};
use crate::embedder::Rect;
use crate::webidl::Member::{Attr, Get, Method, Static};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, Value};
use std::cell::Cell;

pub struct DomRect(pub Cell<Rect>);
impl State for DomRect {}

pub fn new_rect(cx: &mut Cx, rect: Rect) -> JsResult {
    cx.create("DOMRect", DomRect(Cell::new(rect)))
}

fn rect(cx: &mut Cx) -> JsResult<Rect> {
    Ok(cx.state::<DomRect>()?.0.get())
}

fn from_numbers(cx: &mut Cx) -> JsResult {
    let [x, y, width, height] = numbers(cx, [0.0; 4])?;
    cx.construct(DomRect(Cell::new(Rect { x, y, width, height })))
}

/// `DOMRectInit`, whose members are read in the order of the alphabet.
pub fn from_argument(cx: &mut Cx) -> JsResult<Rect> {
    let dict = cx.dict(0)?;
    let [height, width, x, y] = members(cx, dict, ["height", "width", "x", "y"], [0.0; 4])?;
    Ok(Rect { x, y, width, height })
}

fn from_rect(cx: &mut Cx, interface: &str) -> JsResult {
    let rect = from_argument(cx)?;
    cx.create(interface, DomRect(Cell::new(rect)))
}

type Edge = (&'static str, fn(Rect) -> f64);

const EDGES: [Edge; 8] = [
    ("x", |r| r.x),
    ("y", |r| r.y),
    ("width", |r| r.width),
    ("height", |r| r.height),
    ("top", |r| least(r.y, r.y + r.height)),
    ("right", |r| most(r.x, r.x + r.width)),
    ("bottom", |r| most(r.y, r.y + r.height)),
    ("left", |r| least(r.x, r.x + r.width)),
];

macro_rules! edge {
    ($index:literal) => {
        Get(EDGES[$index].0, |cx| Ok((EDGES[$index].1)(rect(cx)?).into()))
    };
}

pub const RECT_READ_ONLY: Interface =
    interface("DOMRectReadOnly").everywhere().constructor(0, from_numbers).members(&[
        Static("fromRect", 0, |cx| from_rect(cx, "DOMRectReadOnly")),
        edge!(0),
        edge!(1),
        edge!(2),
        edge!(3),
        edge!(4),
        edge!(5),
        edge!(6),
        edge!(7),
        Method("toJSON", 0, |cx| {
            let rect = rect(cx)?;
            let object = cx.vm.new_object();
            for (name, value) in EDGES {
                cx.put(object, name, value(rect).into());
            }
            Ok(object.into())
        }),
    ]);

macro_rules! side {
    ($name:literal, $field:ident) => {
        Attr(
            $name,
            |cx| Ok(rect(cx)?.$field.into()),
            |cx| {
                let ($field, state) = (cx.vm.to_number(cx.arg(0))?, cx.state::<DomRect>()?);
                state.0.set(Rect { $field, ..state.0.get() });
                Ok(Value::Undefined)
            },
        )
    };
}

pub const RECT: Interface = interface("DOMRect")
    .everywhere()
    .extends("DOMRectReadOnly")
    .aliases(&["SVGRect"])
    .constructor(0, from_numbers)
    .members(&[
        Static("fromRect", 0, |cx| from_rect(cx, "DOMRect")),
        side!("x", x),
        side!("y", y),
        side!("width", width),
        side!("height", height),
    ]);
