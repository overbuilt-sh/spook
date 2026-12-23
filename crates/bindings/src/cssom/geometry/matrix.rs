//! <https://drafts.csswg.org/geometry-1/#DOMMatrix>

use super::functions;
use super::{members, new_point, numbers, point_from, shared};
use crate::html::canvas::path;
use crate::svg::Home;
use crate::webidl::Member::{self, Attr, Get, InWindows, Method, Static};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{Error, JsResult, ObjectId, Shape, Tracer, Value};
use std::cell::Cell;
use std::rc::Rc;

/// Column after column, so `m12` is at 1.
pub type Matrix = [f64; 16];

pub const IDENTITY: Matrix = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];

/// Where `a` to `f` are.
pub const FLAT: [usize; 6] = [0, 1, 4, 5, 12, 13];
/// Where the others are, in the order of their names.
const DEEP: [usize; 10] = [2, 3, 6, 7, 8, 9, 10, 11, 14, 15];

const NAMES: [&str; 16] = [
    "m11", "m12", "m13", "m14", "m21", "m22", "m23", "m24", "m31", "m32", "m33", "m34", "m41", "m42", "m43",
    "m44",
];
const SHORT: [&str; 6] = ["a", "b", "c", "d", "e", "f"];

#[derive(Clone, Debug)]
pub struct DomMatrix {
    cells: Cell<Matrix>,
    is_2d: Cell<bool>,
    pub home: Cell<Option<Home>>,
}

impl State for DomMatrix {
    fn trace(&self, tracer: &mut Tracer) {
        Home::trace(&self.home, tracer);
    }
}

/// This matrix, as it is now.
fn current(cx: &mut Cx) -> JsResult<Rc<DomMatrix>> {
    let matrix = cx.state::<DomMatrix>()?;
    if matrix.home.get().is_some() {
        crate::svg::read(cx, cx.this)?;
    }
    Ok(matrix)
}

pub fn from_flat(flat: [f64; 6]) -> Matrix {
    let mut cells = IDENTITY;
    for (place, number) in FLAT.into_iter().zip(flat) {
        cells[place] = number;
    }
    cells
}

/// What `inner` and then `outer` do.
pub fn multiply(outer: &Matrix, inner: &Matrix) -> Matrix {
    std::array::from_fn(|index| {
        let (column, row) = (index / 4 * 4, index % 4);
        (0..4).map(|step| outer[step * 4 + row] * inner[column + step]).sum()
    })
}

/// <https://www.w3.org/TR/css-transforms-2/#Rotate3dDefined>
pub fn rotation([x, y, z]: [f64; 3], degrees: f64) -> Matrix {
    let length = x.hypot(y).hypot(z);
    if length == 0.0 {
        return IDENTITY;
    }
    let [x, y, z] = [x, y, z].map(|n| n / length);
    let half = degrees.to_radians() / 2.0;
    let (sc, sq) = (half.sin() * half.cos(), half.sin() * half.sin());
    let mut cells = IDENTITY;
    cells[0] = 1.0 - 2.0 * (y * y + z * z) * sq;
    cells[1] = 2.0 * (x * y * sq + z * sc);
    cells[2] = 2.0 * (x * z * sq - y * sc);
    cells[4] = 2.0 * (x * y * sq - z * sc);
    cells[5] = 1.0 - 2.0 * (x * x + z * z) * sq;
    cells[6] = 2.0 * (y * z * sq + x * sc);
    cells[8] = 2.0 * (x * z * sq + y * sc);
    cells[9] = 2.0 * (y * z * sq - x * sc);
    cells[10] = 1.0 - 2.0 * (x * x + y * y) * sq;
    cells
}

/// Whether nothing of it leaves the plane.
pub fn is_flat(cells: &Matrix) -> bool {
    DEEP.into_iter().all(|place| cells[place] == IDENTITY[place])
}

/// Gauss-Jordan elimination, always with the largest number of a column.
fn invert(cells: &Matrix) -> Option<Matrix> {
    let (mut left, mut right) = (*cells, IDENTITY);
    for step in 0..4 {
        let size = |row: usize| left[step * 4 + row].abs();
        let pivot = (step..4).max_by(|a, b| size(*a).total_cmp(&size(*b)))?;
        for column in 0..4 {
            left.swap(column * 4 + step, column * 4 + pivot);
            right.swap(column * 4 + step, column * 4 + pivot);
        }
        let by = left[step * 4 + step];
        if by == 0.0 || !by.is_finite() {
            return None;
        }
        for column in 0..4 {
            left[column * 4 + step] /= by;
            right[column * 4 + step] /= by;
        }
        for row in (0..4).filter(|row| *row != step) {
            let times = left[step * 4 + row];
            for column in 0..4 {
                left[column * 4 + row] -= times * left[column * 4 + step];
                right[column * 4 + row] -= times * right[column * 4 + step];
            }
        }
    }
    right.iter().all(|n| n.is_finite()).then_some(right)
}

impl DomMatrix {
    pub fn new(cells: Matrix, is_2d: bool) -> Self {
        Self { cells: Cell::new(cells), is_2d: Cell::new(is_2d), home: Cell::default() }
    }

    pub fn get(&self) -> (Matrix, bool) {
        (self.cells.get(), self.is_2d.get())
    }

    pub fn apply(&self, point: [f64; 4]) -> [f64; 4] {
        let cells = self.cells.get();
        std::array::from_fn(|row| (0..4).map(|step| cells[step * 4 + row] * point[step]).sum())
    }

    /// Does something else before what this does.
    fn then(&self, inner: &Matrix, is_2d: bool) {
        self.replace(multiply(&self.cells.get(), inner), self.is_2d.get() && is_2d);
    }

    pub fn replace(&self, mut cells: Matrix, is_2d: bool) {
        if is_2d {
            // Without what is left of numbers that are not finite.
            DEEP.into_iter().for_each(|place| cells[place] = IDENTITY[place]);
        }
        self.cells.set(cells);
        self.is_2d.set(is_2d);
    }

    fn set(&self, index: usize, value: f64) {
        let mut cells = self.cells.get();
        cells[index] = value;
        self.cells.set(cells);
        if DEEP.contains(&index) && value != IDENTITY[index] {
            self.is_2d.set(false);
        }
    }

    fn invert(&self) {
        let cells = self.cells.get();
        let inverse = if self.is_2d.get() {
            path::invert(FLAT.map(|place| cells[place])).map(from_flat)
        } else {
            invert(&cells)
        };
        match inverse {
            Some(cells) => self.cells.set(cells),
            None => {
                self.cells.set([f64::NAN; 16]);
                self.is_2d.set(false);
            }
        }
    }
}

/// The transform of a canvas as an object.
pub fn new_flat(cx: &mut Cx, transform: [f64; 6]) -> JsResult {
    cx.create("DOMMatrix", DomMatrix::new(from_flat(transform), true))
}

/// `DOMMatrix2DInit`
pub fn flat(cx: &mut Cx, dict: Option<ObjectId>) -> JsResult<[f64; 6]> {
    let mut values = [IDENTITY[0], 0.0, 0.0, IDENTITY[5], 0.0, 0.0];
    let mut short = [None; 6];
    for (name, value) in SHORT.into_iter().zip(&mut short) {
        *value = cx.member(dict, name)?.map(|value| cx.vm.to_number(value)).transpose()?;
    }
    for ((place, short), value) in FLAT.into_iter().zip(short).zip(&mut values) {
        let long = cx.member(dict, NAMES[place])?.map(|value| cx.vm.to_number(value)).transpose()?;
        if let (Some(short), Some(long)) = (short, long)
            && short != long
            && !(short.is_nan() && long.is_nan())
        {
            return cx.type_error("The matrix says two things about one number");
        }
        *value = short.or(long).unwrap_or(*value);
    }
    Ok(values)
}

/// `DOMMatrixInit`
pub fn from_dict(cx: &mut Cx, dict: Option<ObjectId>) -> JsResult<DomMatrix> {
    let mut cells = from_flat(flat(cx, dict)?);
    let is_2d = cx.member(dict, "is2D")?.map(|value| cx.vm.to_boolean(value));
    let deep = members(cx, dict, DEEP.map(|place| NAMES[place]), DEEP.map(|place| IDENTITY[place]))?;
    for (place, value) in DEEP.into_iter().zip(deep) {
        cells[place] = value;
    }
    if is_2d == Some(true) && !is_flat(&cells) {
        return cx.type_error("The matrix is not flat");
    }
    Ok(DomMatrix::new(cells, is_2d.unwrap_or_else(|| is_flat(&cells))))
}

fn argument(cx: &mut Cx) -> JsResult<DomMatrix> {
    let dict = cx.dict(0)?;
    from_dict(cx, dict)
}

/// A matrix from 6 or 16 numbers.
fn from_list(cx: &mut Cx, list: Value) -> JsResult<DomMatrix> {
    let mut numbers = Vec::new();
    for value in cx.vm.values_of(list)? {
        numbers.push(cx.vm.to_number(value)?);
    }
    if let Ok(flat) = <[f64; 6]>::try_from(numbers.as_slice()) {
        return Ok(DomMatrix::new(from_flat(flat), true));
    }
    match Matrix::try_from(numbers.as_slice()) {
        Ok(cells) => Ok(DomMatrix::new(cells, false)),
        Err(_) => cx.type_error("A matrix has 6 or 16 numbers"),
    }
}

fn from_text(cx: &mut Cx, text: &str) -> JsResult<DomMatrix> {
    match functions::parse(text) {
        Some((cells, is_2d)) => Ok(DomMatrix::new(cells, is_2d)),
        None => cx.throw("SyntaxError", "That is not a list of transforms"),
    }
}

fn construct(cx: &mut Cx) -> JsResult {
    let init = cx.arg(0);
    let matrix = if init.is_undefined() {
        DomMatrix::new(IDENTITY, true)
    } else if init.is_object() && !cx.vm.iterator_method(init)?.is_nullish() {
        from_list(cx, init)?
    } else if cx.world.is_worker() {
        return cx.type_error("Workers cannot read CSS");
    } else {
        let text = cx.string(0)?;
        from_text(cx, &text)?
    };
    cx.construct(matrix)
}

fn from_matrix(cx: &mut Cx, interface: &str) -> JsResult {
    let matrix = argument(cx)?;
    cx.create(interface, matrix)
}

fn from_array(cx: &mut Cx, kind: &str, interface: &str) -> JsResult {
    let array = cx.arg(0);
    let fits = array
        .as_object()
        .is_some_and(|object| matches!(cx.vm.shape(object), Shape::View(name, ..) if name == kind));
    if !fits {
        return cx.type_error(&format!("The argument is not a {kind}"));
    }
    let matrix = from_list(cx, array)?;
    cx.create(interface, matrix)
}

fn to_array(cx: &mut Cx, kind: &str) -> JsResult {
    let cells = current(cx)?.cells.get();
    let list = cx.vm.new_array(cells.into_iter().map(Value::from).collect());
    let constructor = cx.vm.builtin(kind)?;
    cx.vm.construct_object(constructor, &[list.into()])
}

// What a matrix can do before what it does already.

type Change = fn(&mut Cx, &DomMatrix) -> JsResult<()>;

fn translate(cx: &mut Cx, matrix: &DomMatrix) -> JsResult<()> {
    let [x, y, z] = numbers(cx, [0.0; 3])?;
    move_by(matrix, [x, y, z]);
    Ok(())
}

fn move_by(matrix: &DomMatrix, by: [f64; 3]) {
    if by != [0.0; 3] {
        let mut inner = IDENTITY;
        inner[12..15].copy_from_slice(&by);
        matrix.then(&inner, by[2] == 0.0);
    }
}

fn scale_around(matrix: &DomMatrix, by: [f64; 3], origin: [f64; 3]) {
    move_by(matrix, origin);
    let mut inner = IDENTITY;
    (inner[0], inner[5], inner[10]) = (by[0], by[1], by[2]);
    matrix.then(&inner, by[2] == 1.0);
    move_by(matrix, origin.map(|n| -n));
}

fn scale(cx: &mut Cx, matrix: &DomMatrix) -> JsResult<()> {
    let [x, mut y, z, a, b, c] = numbers(cx, [1.0, 1.0, 1.0, 0.0, 0.0, 0.0])?;
    if !cx.has(1) {
        y = x;
    }
    scale_around(matrix, [x, y, z], [a, b, c]);
    Ok(())
}

fn scale_3d(cx: &mut Cx, matrix: &DomMatrix) -> JsResult<()> {
    let [by, a, b, c] = numbers(cx, [1.0, 0.0, 0.0, 0.0])?;
    scale_around(matrix, [by; 3], [a, b, c]);
    Ok(())
}

fn rotate(cx: &mut Cx, matrix: &DomMatrix) -> JsResult<()> {
    let [mut x, y, mut z] = numbers(cx, [0.0; 3])?;
    if !cx.has(1) && !cx.has(2) {
        (x, z) = (0.0, x);
    }
    for (axis, degrees) in [([0.0, 0.0, 1.0], z), ([0.0, 1.0, 0.0], y), ([1.0, 0.0, 0.0], x)] {
        if degrees != 0.0 {
            matrix.then(&rotation(axis, degrees), axis[2] == 1.0);
        }
    }
    Ok(())
}

fn rotate_from_vector(cx: &mut Cx, matrix: &DomMatrix) -> JsResult<()> {
    let [x, y] = numbers(cx, [0.0; 2])?;
    if [x, y] != [0.0; 2] {
        matrix.then(&rotation([0.0, 0.0, 1.0], y.atan2(x).to_degrees()), true);
    }
    Ok(())
}

fn rotate_axis_angle(cx: &mut Cx, matrix: &DomMatrix) -> JsResult<()> {
    let [x, y, z, degrees] = numbers(cx, [0.0; 4])?;
    matrix.then(&rotation([x, y, z], degrees), x == 0.0 && y == 0.0);
    Ok(())
}

fn skew(cx: &mut Cx, matrix: &DomMatrix, place: usize) -> JsResult<()> {
    let ([degrees], mut inner) = (numbers(cx, [0.0])?, IDENTITY);
    inner[place] = degrees.to_radians().tan();
    matrix.then(&inner, true);
    Ok(())
}

fn skew_x(cx: &mut Cx, matrix: &DomMatrix) -> JsResult<()> {
    skew(cx, matrix, 4)
}

fn skew_y(cx: &mut Cx, matrix: &DomMatrix) -> JsResult<()> {
    skew(cx, matrix, 1)
}

fn times(cx: &mut Cx, matrix: &DomMatrix) -> JsResult<()> {
    let other = argument(cx)?;
    matrix.then(&other.cells.get(), other.is_2d.get());
    Ok(())
}

/// A copy with a change.
fn changed(cx: &mut Cx, change: Change) -> JsResult {
    let (cells, is_2d) = current(cx)?.get();
    let copy = DomMatrix::new(cells, is_2d);
    change(cx, &copy)?;
    cx.create("DOMMatrix", copy)
}

fn change(cx: &mut Cx, change: Change) -> JsResult {
    let matrix = current(cx)?;
    shared::check(cx, matrix.home.get())?;
    change(cx, &matrix)?;
    shared::save(cx, matrix.home.get())?;
    Ok(cx.this)
}

fn get(cx: &mut Cx, index: usize) -> JsResult {
    Ok(current(cx)?.cells.get()[index].into())
}

fn set(cx: &mut Cx, index: usize) -> JsResult {
    let matrix = current(cx)?;
    let value = shared::new_number(cx, matrix.home.get())?;
    matrix.set(index, value);
    shared::save(cx, matrix.home.get())
}

fn is_identity(cx: &mut Cx) -> JsResult {
    Ok((current(cx)?.cells.get() == IDENTITY).into())
}

fn to_text(cx: &mut Cx) -> JsResult {
    let matrix = current(cx)?;
    let cells = matrix.cells.get();
    if cells.iter().any(|n| !n.is_finite()) {
        return cx.throw("InvalidStateError", "The matrix has numbers that CSS cannot write");
    }
    let (name, numbers) = if matrix.is_2d.get() {
        ("matrix", FLAT.map(|place| cells[place]).to_vec())
    } else {
        ("matrix3d", cells.to_vec())
    };
    let numbers = numbers.into_iter().map(|n| cx.text(n.into())).collect::<Result<Vec<_>, Error>>()?;
    cx.new_string(&format!("{name}({})", numbers.join(", ")))
}

macro_rules! cells {
    ($kind:ident: $($name:literal $index:literal),*) => {
        &[$(cell!($kind $name $index)),*]
    };
}

macro_rules! cell {
    (fixed $name:literal $index:literal) => {
        Get($name, |cx| get(cx, $index))
    };
    (changeable $name:literal $index:literal) => {
        Attr($name, |cx| get(cx, $index), |cx| set(cx, $index))
    };
}

macro_rules! all_cells {
    ($kind:ident) => {
        cells!($kind: "a" 0, "b" 1, "c" 4, "d" 5, "e" 12, "f" 13, "m11" 0, "m12" 1, "m13" 2, "m14" 3, "m21" 4,
            "m22" 5, "m23" 6, "m24" 7, "m31" 8, "m32" 9, "m33" 10, "m34" 11, "m41" 12, "m42" 13, "m43" 14, "m44" 15)
    };
}

const FIXED: &[Member] = all_cells!(fixed);
const CHANGEABLE: &[Member] = all_cells!(changeable);

pub const MATRIX_READ_ONLY: Interface = interface("DOMMatrixReadOnly")
    .everywhere()
    .constructor(0, construct)
    .members(&[
        Static("fromMatrix", 0, |cx| from_matrix(cx, "DOMMatrixReadOnly")),
        Static("fromFloat32Array", 1, |cx| from_array(cx, "Float32Array", "DOMMatrixReadOnly")),
        Static("fromFloat64Array", 1, |cx| from_array(cx, "Float64Array", "DOMMatrixReadOnly")),
        Get("is2D", |cx| Ok(current(cx)?.is_2d.get().into())),
        Get("isIdentity", is_identity),
        Method("translate", 0, |cx| changed(cx, translate)),
        Method("scale", 0, |cx| changed(cx, scale)),
        Method("scaleNonUniform", 0, |cx| {
            changed(cx, |cx, matrix| {
                let [x, y] = numbers(cx, [1.0; 2])?;
                scale_around(matrix, [x, y, 1.0], [0.0; 3]);
                Ok(())
            })
        }),
        Method("scale3d", 0, |cx| changed(cx, scale_3d)),
        Method("rotate", 0, |cx| changed(cx, rotate)),
        Method("rotateFromVector", 0, |cx| changed(cx, rotate_from_vector)),
        Method("rotateAxisAngle", 0, |cx| changed(cx, rotate_axis_angle)),
        Method("skewX", 0, |cx| changed(cx, skew_x)),
        Method("skewY", 0, |cx| changed(cx, skew_y)),
        Method("multiply", 0, |cx| changed(cx, times)),
        Method("flipX", 0, |cx| {
            changed(cx, |_, matrix| {
                scale_around(matrix, [-1.0, 1.0, 1.0], [0.0; 3]);
                Ok(())
            })
        }),
        Method("flipY", 0, |cx| {
            changed(cx, |_, matrix| {
                scale_around(matrix, [1.0, -1.0, 1.0], [0.0; 3]);
                Ok(())
            })
        }),
        Method("inverse", 0, |cx| {
            changed(cx, |_, matrix| {
                matrix.invert();
                Ok(())
            })
        }),
        Method("transformPoint", 0, |cx| {
            let dict = cx.dict(0)?;
            let point = point_from(cx, dict)?;
            let point = current(cx)?.apply(point);
            new_point(cx, point)
        }),
        Method("toFloat32Array", 0, |cx| to_array(cx, "Float32Array")),
        Method("toFloat64Array", 0, |cx| to_array(cx, "Float64Array")),
        InWindows(&Method("toString", 0, to_text)),
        Method("toJSON", 0, |cx| {
            let (matrix, object) = (current(cx)?, cx.vm.new_object());
            let cells = matrix.cells.get();
            for (name, place) in SHORT.into_iter().zip(FLAT).chain(NAMES.into_iter().zip(0..)) {
                cx.put(object, name, cells[place].into());
            }
            cx.put(object, "is2D", matrix.is_2d.get().into());
            let is_identity = is_identity(cx)?;
            cx.put(object, "isIdentity", is_identity);
            Ok(object.into())
        }),
    ])
    .mixins(&[FIXED]);

pub const MATRIX: Interface = interface("DOMMatrix")
    .everywhere()
    .extends("DOMMatrixReadOnly")
    .aliases(&["SVGMatrix", "WebKitCSSMatrix"])
    .constructor(0, construct)
    .members(&[
        Static("fromMatrix", 0, |cx| from_matrix(cx, "DOMMatrix")),
        Static("fromFloat32Array", 1, |cx| from_array(cx, "Float32Array", "DOMMatrix")),
        Static("fromFloat64Array", 1, |cx| from_array(cx, "Float64Array", "DOMMatrix")),
        Method("multiplySelf", 0, |cx| change(cx, times)),
        Method("preMultiplySelf", 0, |cx| {
            change(cx, |cx, matrix| {
                let other = argument(cx)?;
                let cells = multiply(&other.cells.get(), &matrix.cells.get());
                matrix.replace(cells, matrix.is_2d.get() && other.is_2d.get());
                Ok(())
            })
        }),
        Method("translateSelf", 0, |cx| change(cx, translate)),
        Method("scaleSelf", 0, |cx| change(cx, scale)),
        Method("scale3dSelf", 0, |cx| change(cx, scale_3d)),
        Method("rotateSelf", 0, |cx| change(cx, rotate)),
        Method("rotateFromVectorSelf", 0, |cx| change(cx, rotate_from_vector)),
        Method("rotateAxisAngleSelf", 0, |cx| change(cx, rotate_axis_angle)),
        Method("skewXSelf", 0, |cx| change(cx, skew_x)),
        Method("skewYSelf", 0, |cx| change(cx, skew_y)),
        Method("invertSelf", 0, |cx| {
            change(cx, |_, matrix| {
                matrix.invert();
                Ok(())
            })
        }),
        InWindows(&Method("setMatrixValue", 1, |cx| {
            change(cx, |cx, matrix| {
                let text = cx.string(0)?;
                let new = from_text(cx, &text)?;
                matrix.cells.set(new.cells.get());
                matrix.is_2d.set(new.is_2d.get());
                Ok(())
            })
        })),
    ])
    .mixins(&[CHANGEABLE]);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matrices_undo() {
        let turned = multiply(&rotation([1.0, 2.0, 3.0], 40.0), &from_flat([2.0, 1.0, -1.0, 3.0, 5.0, 6.0]));
        let same = multiply(&invert(&turned).unwrap(), &turned);
        assert!(same.iter().zip(IDENTITY).all(|(a, b)| (a - b).abs() < 1e-9));
        assert_eq!(invert(&[0.0; 16]), None);
    }
}
