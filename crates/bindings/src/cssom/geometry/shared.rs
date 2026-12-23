//! Points, rectangles and matrices that belong to something from SVG.

use super::matrix::{DomMatrix, from_flat};
use super::rect::DomRect;
use super::{Point, matrix};
use crate::embedder::Rect;
use crate::svg::{self, Data, Home};
use crate::webidl::Cx;
use spook_js::{JsResult, Value};

/// Where an object belongs. `None` if it is none of these.
pub fn home(cx: &Cx, object: Value) -> Option<Option<Home>> {
    if let Some(point) = cx.state_of::<Point>(object) {
        return Some(point.home.get());
    }
    if let Some(rect) = cx.state_of::<DomRect>(object) {
        return Some(rect.home.get());
    }
    Some(cx.state_of::<DomMatrix>(object)?.home.get())
}

pub fn set_home(cx: &Cx, object: Value, home: Home) {
    if let Some(point) = cx.state_of::<Point>(object) {
        point.home.set(Some(home));
    } else if let Some(rect) = cx.state_of::<DomRect>(object) {
        rect.home.set(Some(home));
    } else if let Some(matrix) = cx.state_of::<DomMatrix>(object) {
        matrix.home.set(Some(home));
    }
}

/// What an object says without looking at where it belongs.
pub fn raw(cx: &Cx, object: Value) -> Option<Data> {
    if let Some(point) = cx.state_of::<Point>(object) {
        let [x, y, ..] = point.at.get();
        return Some(Data::Point([x, y]));
    }
    if let Some(rect) = cx.state_of::<DomRect>(object) {
        return Some(Data::Rect(rect.sides.get()));
    }
    let (cells, _) = cx.state_of::<DomMatrix>(object)?.get();
    Some(Data::Matrix(matrix::FLAT.map(|place| cells[place])))
}

pub fn put(cx: &Cx, object: Value, data: &Data) {
    match data {
        Data::Point([x, y]) => {
            if let Some(point) = cx.state_of::<Point>(object) {
                point.at.set([*x, *y, 0.0, 1.0]);
            }
        }
        Data::Rect(sides) => {
            if let Some(rect) = cx.state_of::<DomRect>(object) {
                rect.sides.set(Rect { ..*sides });
            }
        }
        Data::Matrix(cells) => {
            if let Some(matrix) = cx.state_of::<DomMatrix>(object) {
                matrix.replace(from_flat(*cells), true);
            }
        }
        _ => {}
    }
}

/// The number that a member is set to. Objects of SVG only take finite ones.
pub fn new_number(cx: &mut Cx, home: Option<Home>) -> JsResult<f64> {
    if home.is_none() {
        return cx.vm.to_number(cx.arg(0));
    }
    let number = cx.double(0)?;
    check(cx, home)?;
    Ok(number)
}

/// Whether an object may change.
pub fn check(cx: &mut Cx, home: Option<Home>) -> JsResult<()> {
    match home {
        Some(home) => home.check(cx),
        None => Ok(()),
    }
}

/// Tells what this object belongs to that it changed.
pub fn save(cx: &mut Cx, home: Option<Home>) -> JsResult {
    if home.is_some() {
        svg::write(cx, cx.this, None)?;
    }
    Ok(Value::Undefined)
}
