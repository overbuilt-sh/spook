//! <https://drafts.csswg.org/geometry-1/>

mod functions;
mod matrix;
mod rect;
mod shared;

pub use matrix::{MATRIX, MATRIX_READ_ONLY, flat, new_flat};
pub use rect::{RECT, RECT_READ_ONLY, fixed_rect, new_rect};
pub use shared::{home, put, raw, set_home};

use crate::embedder::Rect;
use crate::svg::Home;
use crate::webidl::Member::{Attr, Get, Method, Static};
use crate::webidl::{Cx, Interface, State, interface};
pub(crate) use matrix::{DomMatrix, FLAT, IDENTITY, Matrix, multiply, rotation};
use rect::DomRect;
use spook_js::{JsResult, ObjectId, Tracer, Value};
use std::cell::Cell;

/// An object of these interfaces that no runtime holds.
#[derive(Clone, Debug)]
pub struct Stored {
    interface: &'static str,
    shape: Shape,
}

#[derive(Clone, Debug)]
enum Shape {
    Point([f64; 4]),
    Rect(Rect),
    Quad([[f64; 4]; 4]),
    /// And whether it is flat.
    Matrix(Matrix, bool),
}

/// The interfaces of these, by their number in databases.
const INTERFACES: [&str; 7] = [
    "DOMPointReadOnly",
    "DOMPoint",
    "DOMRectReadOnly",
    "DOMRect",
    "DOMMatrixReadOnly",
    "DOMMatrix",
    "DOMQuad",
];

impl Stored {
    /// The number of the interface, everything inside, and whether it is flat.
    pub fn parts(&self) -> (u8, Vec<f64>, bool) {
        let interface = INTERFACES.iter().position(|name| *name == self.interface).unwrap_or(0) as u8;
        match &self.shape {
            Shape::Point(point) => (interface, point.to_vec(), true),
            Shape::Rect(rect) => (interface, vec![rect.x, rect.y, rect.width, rect.height], true),
            Shape::Matrix(cells, is_flat) => (interface, cells.to_vec(), *is_flat),
            Shape::Quad(points) => (interface, points.concat(), true),
        }
    }

    pub fn from_parts(interface: u8, numbers: &[f64], is_flat: bool) -> Option<Self> {
        let interface = *INTERFACES.get(usize::from(interface))?;
        let shape = match interface {
            "DOMPoint" | "DOMPointReadOnly" => Shape::Point(numbers.try_into().ok()?),
            "DOMRect" | "DOMRectReadOnly" => {
                let [x, y, width, height] = numbers.try_into().ok()?;
                Shape::Rect(Rect { x, y, width, height })
            }
            "DOMQuad" => Shape::Quad(numbers.as_chunks().0.try_into().ok()?),
            _ => Shape::Matrix(numbers.try_into().ok()?, is_flat),
        };
        Some(Self { interface, shape })
    }
}

pub fn store(cx: &Cx, value: Value) -> Option<Stored> {
    let shape = if let Some(point) = cx.state_of::<Point>(value) {
        Shape::Point(point.at.get())
    } else if let Some(rect) = cx.state_of::<DomRect>(value) {
        Shape::Rect(rect.sides.get())
    } else if let Some(matrix) = cx.state_of::<DomMatrix>(value) {
        let (cells, is_2d) = matrix.get();
        Shape::Matrix(cells, is_2d)
    } else {
        Shape::Quad(cx.state_of::<Quad>(value)?.points(cx))
    };
    let interface = cx.world.platform(cx.vm, value)?.interface;
    Some(Stored { interface: cx.world.interface(interface).name, shape })
}

pub fn load(cx: &mut Cx, stored: &Stored) -> JsResult {
    let interface = stored.interface;
    match &stored.shape {
        Shape::Point(point) => cx.create(interface, Point::new(*point)),
        Shape::Rect(rect) => cx.create(interface, DomRect::new(*rect)),
        Shape::Matrix(cells, is_2d) => cx.create(interface, DomMatrix::new(*cells, *is_2d)),
        Shape::Quad(points) => {
            let quad = Quad::new(cx, *points)?;
            cx.create(interface, quad)
        }
    }
}

/// Numbers given as arguments, or what they are without.
fn numbers<const N: usize>(cx: &mut Cx, mut numbers: [f64; N]) -> JsResult<[f64; N]> {
    for (index, number) in numbers.iter_mut().enumerate() {
        if cx.has(index) {
            *number = cx.vm.to_number(cx.arg(index))?;
        }
    }
    Ok(numbers)
}

/// Numbers that are members of a dictionary, or what they are without.
fn members<const N: usize>(
    cx: &mut Cx,
    dict: Option<ObjectId>,
    names: [&str; N],
    mut numbers: [f64; N],
) -> JsResult<[f64; N]> {
    for (name, number) in names.into_iter().zip(&mut numbers) {
        if let Some(value) = cx.member(dict, name)? {
            *number = cx.vm.to_number(value)?;
        }
    }
    Ok(numbers)
}

/// The smallest number, which is not one if any is not.
fn least(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() { f64::NAN } else { a.min(b) }
}

fn most(a: f64, b: f64) -> f64 {
    -least(-a, -b)
}

// Points.

const COORDINATES: [&str; 4] = ["x", "y", "z", "w"];
const ORIGIN: [f64; 4] = [0.0, 0.0, 0.0, 1.0];

struct Point {
    at: Cell<[f64; 4]>,
    home: Cell<Option<Home>>,
}

impl State for Point {
    fn trace(&self, tracer: &mut Tracer) {
        Home::trace(&self.home, tracer);
    }
}

impl Point {
    fn new(at: [f64; 4]) -> Self {
        Self { at: Cell::new(at), home: Cell::default() }
    }
}

/// This point, as it is now.
fn point(cx: &mut Cx) -> JsResult<[f64; 4]> {
    let point = cx.state::<Point>()?;
    if point.home.get().is_some() {
        crate::svg::read(cx, cx.this)?;
    }
    Ok(point.at.get())
}

pub fn new_point(cx: &mut Cx, point: [f64; 4]) -> JsResult {
    cx.create("DOMPoint", Point::new(point))
}

fn construct_point(cx: &mut Cx) -> JsResult {
    let point = numbers(cx, ORIGIN)?;
    cx.construct(Point::new(point))
}

/// `DOMPointInit`, whose members are read in the order of the alphabet.
fn point_from(cx: &mut Cx, dict: Option<ObjectId>) -> JsResult<[f64; 4]> {
    let [w, x, y, z] = members(cx, dict, ["w", "x", "y", "z"], [1.0, 0.0, 0.0, 0.0])?;
    Ok([x, y, z, w])
}

fn from_point(cx: &mut Cx, interface: &str) -> JsResult {
    let dict = cx.dict(0)?;
    let point = point_from(cx, dict)?;
    cx.create(interface, Point::new(point))
}

macro_rules! coordinate {
    ($index:literal) => {
        Get(COORDINATES[$index], |cx| Ok(point(cx)?[$index].into()))
    };
}

macro_rules! changeable {
    ($index:literal) => {
        Attr(
            COORDINATES[$index],
            |cx| Ok(point(cx)?[$index].into()),
            |cx| {
                let state = cx.state::<Point>()?;
                let value = shared::new_number(cx, state.home.get())?;
                let mut point = point(cx)?;
                point[$index] = value;
                state.at.set(point);
                shared::save(cx, state.home.get())
            },
        )
    };
}

pub const POINT_READ_ONLY: Interface =
    interface("DOMPointReadOnly").everywhere().constructor(0, construct_point).members(&[
        Static("fromPoint", 0, |cx| from_point(cx, "DOMPointReadOnly")),
        coordinate!(0),
        coordinate!(1),
        coordinate!(2),
        coordinate!(3),
        Method("matrixTransform", 0, |cx| {
            let dict = cx.dict(0)?;
            let matrix = matrix::from_dict(cx, dict)?;
            let point = matrix.apply(point(cx)?);
            new_point(cx, point)
        }),
        Method("toJSON", 0, |cx| {
            let (point, object) = (point(cx)?, cx.vm.new_object());
            for (name, value) in COORDINATES.into_iter().zip(point) {
                cx.put(object, name, value.into());
            }
            Ok(object.into())
        }),
    ]);

pub const POINT: Interface = interface("DOMPoint")
    .everywhere()
    .extends("DOMPointReadOnly")
    .aliases(&["SVGPoint"])
    .constructor(0, construct_point)
    .members(&[
        Static("fromPoint", 0, |cx| from_point(cx, "DOMPoint")),
        changeable!(0),
        changeable!(1),
        changeable!(2),
        changeable!(3),
    ]);

// Four points.

struct Quad([Value; 4]);

impl State for Quad {
    fn trace(&self, tracer: &mut Tracer) {
        self.0.iter().for_each(|point| tracer.value(*point));
    }
}

impl Quad {
    fn new(cx: &mut Cx, points: [[f64; 4]; 4]) -> JsResult<Self> {
        let mut objects = [Value::Null; 4];
        for (object, point) in objects.iter_mut().zip(points) {
            *object = new_point(cx, point)?;
            cx.hold(&[*object]);
        }
        Ok(Self(objects))
    }

    fn around(cx: &mut Cx, Rect { x, y, width, height }: Rect) -> JsResult<Self> {
        let corners = [[x, y], [x + width, y], [x + width, y + height], [x, y + height]];
        Self::new(cx, corners.map(|[x, y]| [x, y, 0.0, 1.0]))
    }

    fn points(&self, cx: &Cx) -> [[f64; 4]; 4] {
        self.0.map(|point| cx.state_of::<Point>(point).map_or(ORIGIN, |point| point.at.get()))
    }
}

macro_rules! corner {
    ($name:literal, $index:literal) => {
        Get($name, |cx| Ok(cx.state::<Quad>()?.0[$index]))
    };
}

pub const QUAD: Interface = interface("DOMQuad")
    .everywhere()
    .constructor(0, |cx| {
        let mut points = [ORIGIN; 4];
        for (index, point) in points.iter_mut().enumerate() {
            let dict = cx.dict(index)?;
            *point = point_from(cx, dict)?;
        }
        let quad = Quad::new(cx, points)?;
        cx.construct(quad)
    })
    .members(&[
        Static("fromRect", 0, |cx| {
            let rect = rect::from_argument(cx)?;
            let quad = Quad::around(cx, rect)?;
            cx.create("DOMQuad", quad)
        }),
        Static("fromQuad", 0, |cx| {
            let (dict, mut points) = (cx.dict(0)?, [ORIGIN; 4]);
            for (name, point) in ["p1", "p2", "p3", "p4"].into_iter().zip(&mut points) {
                *point = match cx.member(dict, name)? {
                    None | Some(Value::Null) => ORIGIN,
                    Some(Value::Object(dict)) => point_from(cx, Some(dict))?,
                    Some(_) => return cx.type_error("The point is not an object"),
                };
            }
            let quad = Quad::new(cx, points)?;
            cx.create("DOMQuad", quad)
        }),
        corner!("p1", 0),
        corner!("p2", 1),
        corner!("p3", 2),
        corner!("p4", 3),
        Method("getBounds", 0, |cx| {
            let points = cx.state::<Quad>()?.points(cx);
            let side = |axis: usize| {
                let [a, b, c, d] = points.map(|point| point[axis]);
                (least(least(a, b), least(c, d)), most(most(a, b), most(c, d)))
            };
            let ((x, right), (y, bottom)) = (side(0), side(1));
            new_rect(cx, Rect { x, y, width: right - x, height: bottom - y })
        }),
        Method("toJSON", 0, |cx| {
            let (quad, object) = (cx.state::<Quad>()?, cx.vm.new_object());
            for (name, point) in ["p1", "p2", "p3", "p4"].into_iter().zip(quad.0) {
                cx.put(object, name, point);
            }
            Ok(object.into())
        }),
    ]);
