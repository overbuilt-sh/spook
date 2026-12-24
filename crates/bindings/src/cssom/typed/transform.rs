//! CSSTransformValue and CSSTransformComponent:
//! <https://drafts.css-houdini.org/css-typed-om-1/#transformvalue-objects>

use super::numeric::{self, Numeric};
use super::style_value_text;
use super::value::{KeywordValue, new_keyword};
use crate::cssom::geometry::{DomMatrix, FLAT, IDENTITY, Matrix, multiply, rotation};
use crate::webidl::Member::{ArrayLike, Attr, Get, IterableList, Method};
use crate::webidl::{Cx, Interface, State, interface, world_of};
use spook_css::{TransformExpr, convert, number_text, parse_transform_list as parse_css_transform_list};
use spook_js::{Flags, HostClass, JsResult, ObjectId, PropertyKey, Tracer, Value, Vm};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub struct TransformValue {
    pub items: RefCell<Vec<Value>>,
}

impl State for TransformValue {
    fn trace(&self, tracer: &mut Tracer) {
        self.items.borrow().iter().for_each(|value| tracer.value(*value));
    }
}

pub enum ComponentKind {
    Translate { x: Cell<Value>, y: Cell<Value>, z: Cell<Value> },
    Rotate { x: Cell<Value>, y: Cell<Value>, z: Cell<Value>, angle: Cell<Value> },
    Scale { x: Cell<Value>, y: Cell<Value>, z: Cell<Value> },
    Skew { ax: Cell<Value>, ay: Cell<Value> },
    SkewX { ax: Cell<Value> },
    SkewY { ay: Cell<Value> },
    Perspective { length: Cell<Value> },
    Matrix { matrix: Cell<Value> },
}

pub struct Component {
    pub kind: ComponentKind,
    pub is_2d: Cell<bool>,
}

impl State for Component {
    fn trace(&self, tracer: &mut Tracer) {
        match &self.kind {
            ComponentKind::Translate { x, y, z } => {
                tracer.value(x.get());
                tracer.value(y.get());
                tracer.value(z.get());
            }
            ComponentKind::Rotate { x, y, z, angle } => {
                tracer.value(x.get());
                tracer.value(y.get());
                tracer.value(z.get());
                tracer.value(angle.get());
            }
            ComponentKind::Scale { x, y, z } => {
                tracer.value(x.get());
                tracer.value(y.get());
                tracer.value(z.get());
            }
            ComponentKind::Skew { ax, ay } => {
                tracer.value(ax.get());
                tracer.value(ay.get());
            }
            ComponentKind::SkewX { ax } => tracer.value(ax.get()),
            ComponentKind::SkewY { ay } => tracer.value(ay.get()),
            ComponentKind::Perspective { length } => tracer.value(length.get()),
            ComponentKind::Matrix { matrix } => tracer.value(matrix.get()),
        }
    }
}

fn component(cx: &mut Cx) -> JsResult<Rc<Component>> {
    cx.state::<Component>()
}

fn is_component(cx: &Cx, value: Value) -> bool {
    cx.is(value, "CSSTransformComponent")
}

fn number_unit(cx: &mut Cx, value: f64) -> JsResult {
    numeric::new_unit(cx, value, "number")
}

fn px_unit(cx: &mut Cx, value: f64) -> JsResult {
    numeric::new_unit(cx, value, "px")
}

/// An argument that has to be a CSSNumericValue object.
fn numeric_arg(cx: &mut Cx, value: Value) -> JsResult {
    if value.is_object() && cx.is(value, "CSSNumericValue") {
        return Ok(value);
    }
    cx.type_error("The argument is not a CSSNumericValue")
}

fn numeric_matches(cx: &Cx, value: Value, test: fn(&spook_css::NumericType) -> bool) -> bool {
    let Some(numeric) = numeric::numeric_of(cx, value) else { return false };
    numeric::numeric_type(cx, &numeric).is_some_and(|kind| test(&kind))
}

fn length_percentage(cx: &Cx, value: Value) -> bool {
    numeric_matches(cx, value, spook_css::NumericType::matches_length_percentage)
}

fn length(cx: &Cx, value: Value) -> bool {
    numeric_matches(cx, value, spook_css::NumericType::matches_length)
}

fn angle(cx: &Cx, value: Value) -> bool {
    numeric_matches(cx, value, spook_css::NumericType::matches_angle)
}

fn number(cx: &Cx, value: Value) -> bool {
    numeric_matches(cx, value, spook_css::NumericType::matches_number)
}

fn checked_length_percentage(cx: &mut Cx, value: Value) -> JsResult {
    if !length_percentage(cx, value) {
        return cx.type_error("The value is not a length-percentage");
    }
    Ok(value)
}

fn checked_length(cx: &mut Cx, value: Value) -> JsResult {
    if !length(cx, value) {
        return cx.type_error("The value is not a length");
    }
    Ok(value)
}

fn checked_angle(cx: &mut Cx, value: Value) -> JsResult {
    if !angle(cx, value) {
        return cx.type_error("The value is not an angle");
    }
    Ok(value)
}

fn checked_numberish(cx: &mut Cx, value: Value) -> JsResult {
    let rectified = numeric::numberish(cx, value)?;
    if !number(cx, rectified) {
        return cx.type_error("The value is not a number");
    }
    Ok(rectified)
}

fn keyword_value_text(cx: &Cx, value: Value) -> Option<String> {
    cx.state_of::<KeywordValue>(value).map(|state| state.value.borrow().clone())
}

fn perspective_value(cx: &mut Cx, value: Value) -> JsResult {
    if value.is_object() && cx.is(value, "CSSNumericValue") {
        return checked_length(cx, value);
    }
    let keyword = if value.is_object() && cx.is(value, "CSSKeywordValue") {
        value
    } else {
        let text = cx.text(value)?;
        new_keyword(cx, &text)?
    };
    let Some(text) = keyword_value_text(cx, keyword) else {
        return cx.type_error("The value is not none");
    };
    if !text.eq_ignore_ascii_case("none") {
        return cx.type_error("The value is not none");
    }
    Ok(keyword)
}

fn transform_construct(cx: &mut Cx) -> JsResult {
    let values = cx.vm.values_of(cx.arg(0))?;
    if values.is_empty() {
        return cx.type_error("A transform needs at least one component");
    }
    for value in &values {
        if !value.is_object() || !is_component(cx, *value) {
            return cx.type_error("Not a transform component");
        }
    }
    cx.construct(TransformValue { items: RefCell::new(values) })
}

fn transform_length(cx: &mut Cx) -> JsResult {
    let length = cx.state::<TransformValue>()?.items.borrow().len();
    Ok((length as f64).into())
}

fn transform_is_2d(cx: &mut Cx) -> JsResult {
    let items = cx.state::<TransformValue>()?.items.borrow().clone();
    let is_2d = items
        .iter()
        .all(|value| cx.state_of::<Component>(*value).is_some_and(|component| component_is_2d(&component)));
    Ok(is_2d.into())
}

fn transform_matrix(cx: &mut Cx) -> JsResult {
    let items = cx.state::<TransformValue>()?.items.borrow().clone();
    let mut cells = IDENTITY;
    let mut is_2d = true;
    for item in items {
        let Some(component) = cx.state_of::<Component>(item) else { continue };
        let (next, next_2d) = component_matrix(cx, &component)?;
        cells = multiply(&cells, &next);
        is_2d = is_2d && next_2d;
    }
    if is_2d {
        cells = flatten(&cells);
    }
    cx.create("DOMMatrix", DomMatrix::new(cells, is_2d))
}

fn transform_value_string(cx: &mut Cx) -> JsResult {
    let items = cx.state::<TransformValue>()?.items.borrow().clone();
    let mut pieces = Vec::with_capacity(items.len());
    for item in items {
        if let Some(component) = cx.state_of::<Component>(item) {
            pieces.push(component_text(cx, &component));
        }
    }
    cx.new_string(&pieces.join(" "))
}

pub const CSSTRANSFORM_VALUE: Interface = interface("CSSTransformValue")
    .extends("CSSStyleValue")
    .everywhere()
    .class(|| Rc::new(TransformIndexed))
    .constructor(1, transform_construct)
    .members(&[
        Get("length", transform_length),
        Get("is2D", transform_is_2d),
        Method("toMatrix", 0, transform_matrix),
        Method("toString", 0, transform_value_string),
        ArrayLike,
        IterableList,
    ]);

struct TransformIndexed;

impl HostClass for TransformIndexed {
    fn get(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey) -> JsResult<Option<(Value, Flags)>> {
        let PropertyKey::Index(index) = key else { return Ok(None) };
        let Some(world) = world_of(vm) else { return Ok(None) };
        let cx = Cx::new(vm, &world);
        let Some(state) = cx.state_of::<TransformValue>(object.into()) else { return Ok(None) };
        Ok(state.items.borrow().get(index as usize).map(|value| (*value, Flags::ALL)))
    }

    fn set(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey, value: Value) -> JsResult<Option<bool>> {
        let PropertyKey::Index(index) = key else { return Ok(None) };
        let Some(world) = world_of(vm) else { return Ok(None) };
        let mut cx = Cx::new(vm, &world);
        cx.this = object.into();
        if !value.is_object() || !is_component(&cx, value) {
            return cx.type_error("Not a transform component");
        }
        let Some(state) = cx.state_of::<TransformValue>(cx.this) else { return Ok(None) };
        let mut items = state.items.borrow_mut();
        let index = index as usize;
        if index < items.len() {
            items[index] = value;
        } else if index == items.len() {
            items.push(value);
        } else {
            return cx.vm.throw_range("The index is past the end");
        }
        Ok(Some(true))
    }

    fn keys(&self, vm: &mut Vm, object: ObjectId) -> JsResult<Vec<PropertyKey>> {
        let Some(world) = world_of(vm) else { return Ok(Vec::new()) };
        let cx = Cx::new(vm, &world);
        let length =
            cx.state_of::<TransformValue>(object.into()).map_or(0, |state| state.items.borrow().len());
        Ok((0..length as u32).map(PropertyKey::Index).collect())
    }
}

fn component_is_2d(component: &Component) -> bool {
    match component.kind {
        ComponentKind::Skew { .. } | ComponentKind::SkewX { .. } | ComponentKind::SkewY { .. } => true,
        ComponentKind::Perspective { .. } => false,
        _ => component.is_2d.get(),
    }
}

fn component_to_matrix(cx: &mut Cx) -> JsResult {
    let component = component(cx)?;
    let (cells, is_2d) = component_matrix(cx, &component)?;
    cx.create("DOMMatrix", DomMatrix::new(cells, is_2d))
}

fn component_string(cx: &mut Cx) -> JsResult {
    let component = component(cx)?;
    let text = component_text(cx, &component);
    cx.new_string(&text)
}

fn is_2d_get(cx: &mut Cx) -> JsResult {
    let component = component(cx)?;
    Ok(component_is_2d(&component).into())
}

fn is_2d_set(cx: &mut Cx) -> JsResult {
    let component = component(cx)?;
    let value = cx.bool(0);
    match component.kind {
        ComponentKind::Skew { .. }
        | ComponentKind::SkewX { .. }
        | ComponentKind::SkewY { .. }
        | ComponentKind::Perspective { .. } => {}
        _ => component.is_2d.set(value),
    }
    Ok(Value::Undefined)
}

pub const CSSTRANSFORM_COMPONENT: Interface = interface("CSSTransformComponent").everywhere().members(&[
    Attr("is2D", is_2d_get, is_2d_set),
    Method("toMatrix", 0, component_to_matrix),
    Method("toString", 0, component_string),
]);

fn translate_construct(cx: &mut Cx) -> JsResult {
    let x = numeric_arg(cx, cx.arg(0))?;
    let y = numeric_arg(cx, cx.arg(1))?;
    let x = checked_length_percentage(cx, x)?;
    let y = checked_length_percentage(cx, y)?;
    let (z, is_2d) = if cx.has(2) {
        let z = numeric_arg(cx, cx.arg(2))?;
        let z = checked_length(cx, z)?;
        (z, false)
    } else {
        (px_unit(cx, 0.0)?, true)
    };
    let kind = ComponentKind::Translate { x: Cell::new(x), y: Cell::new(y), z: Cell::new(z) };
    cx.construct(Component { kind, is_2d: Cell::new(is_2d) })
}

pub const CSSTRANSLATE: Interface = interface("CSSTranslate")
    .extends("CSSTransformComponent")
    .everywhere()
    .constructor(2, translate_construct)
    .members(&[Attr("x", get_x, set_x), Attr("y", get_y, set_y), Attr("z", get_z, set_z)]);

fn rotate_construct(cx: &mut Cx) -> JsResult {
    let count = cx.arg_count();
    match count {
        1 => {
            let mut angle_arg = cx.arg(0);
            if !angle_arg.is_object() || !cx.is(angle_arg, "CSSNumericValue") {
                // The overload needs enough arguments for the 3D form.
                return cx.type_error("The argument is not an angle");
            }
            angle_arg = checked_angle(cx, angle_arg)?;
            let x = number_unit(cx, 0.0)?;
            let y = number_unit(cx, 0.0)?;
            let z = number_unit(cx, 1.0)?;
            let kind = ComponentKind::Rotate {
                x: Cell::new(x),
                y: Cell::new(y),
                z: Cell::new(z),
                angle: Cell::new(angle_arg),
            };
            cx.construct(Component { kind, is_2d: Cell::new(true) })
        }
        4 => {
            let x = checked_numberish(cx, cx.arg(0))?;
            let y = checked_numberish(cx, cx.arg(1))?;
            let z = checked_numberish(cx, cx.arg(2))?;
            let angle = numeric_arg(cx, cx.arg(3))?;
            let angle = checked_angle(cx, angle)?;
            let kind = ComponentKind::Rotate {
                x: Cell::new(x),
                y: Cell::new(y),
                z: Cell::new(z),
                angle: Cell::new(angle),
            };
            cx.construct(Component { kind, is_2d: Cell::new(false) })
        }
        _ => cx.type_error("CSSRotate takes an angle or three coordinates and an angle"),
    }
}

pub const CSSROTATE: Interface = interface("CSSRotate")
    .extends("CSSTransformComponent")
    .everywhere()
    .constructor(1, rotate_construct)
    .members(&[
        Attr("x", get_x, set_x),
        Attr("y", get_y, set_y),
        Attr("z", get_z, set_z),
        Attr("angle", get_angle, set_angle),
    ]);

fn scale_construct(cx: &mut Cx) -> JsResult {
    let x = checked_numberish(cx, cx.arg(0))?;
    let y = checked_numberish(cx, cx.arg(1))?;
    let (z, is_2d) =
        if cx.has(2) { (checked_numberish(cx, cx.arg(2))?, false) } else { (number_unit(cx, 1.0)?, true) };
    let kind = ComponentKind::Scale { x: Cell::new(x), y: Cell::new(y), z: Cell::new(z) };
    cx.construct(Component { kind, is_2d: Cell::new(is_2d) })
}

pub const CSSSCALE: Interface = interface("CSSScale")
    .extends("CSSTransformComponent")
    .everywhere()
    .constructor(2, scale_construct)
    .members(&[Attr("x", get_x, set_x), Attr("y", get_y, set_y), Attr("z", get_z, set_z)]);

fn skew_construct(cx: &mut Cx) -> JsResult {
    let ax = numeric_arg(cx, cx.arg(0))?;
    let ay = numeric_arg(cx, cx.arg(1))?;
    let ax = checked_angle(cx, ax)?;
    let ay = checked_angle(cx, ay)?;
    let kind = ComponentKind::Skew { ax: Cell::new(ax), ay: Cell::new(ay) };
    cx.construct(Component { kind, is_2d: Cell::new(true) })
}

pub const CSSSKEW: Interface = interface("CSSSkew")
    .extends("CSSTransformComponent")
    .everywhere()
    .constructor(2, skew_construct)
    .members(&[Attr("ax", get_ax, set_ax), Attr("ay", get_ay, set_ay)]);

fn skew_x_construct(cx: &mut Cx) -> JsResult {
    let ax = numeric_arg(cx, cx.arg(0))?;
    let ax = checked_angle(cx, ax)?;
    let kind = ComponentKind::SkewX { ax: Cell::new(ax) };
    cx.construct(Component { kind, is_2d: Cell::new(true) })
}

pub const CSSSKEW_X: Interface = interface("CSSSkewX")
    .extends("CSSTransformComponent")
    .everywhere()
    .constructor(1, skew_x_construct)
    .members(&[Attr("ax", get_ax, set_ax)]);

fn skew_y_construct(cx: &mut Cx) -> JsResult {
    let ay = numeric_arg(cx, cx.arg(0))?;
    let ay = checked_angle(cx, ay)?;
    let kind = ComponentKind::SkewY { ay: Cell::new(ay) };
    cx.construct(Component { kind, is_2d: Cell::new(true) })
}

pub const CSSSKEW_Y: Interface = interface("CSSSkewY")
    .extends("CSSTransformComponent")
    .everywhere()
    .constructor(1, skew_y_construct)
    .members(&[Attr("ay", get_ay, set_ay)]);

fn perspective_construct(cx: &mut Cx) -> JsResult {
    let length_arg = cx.arg(0);
    let length = perspective_value(cx, length_arg)?;
    let kind = ComponentKind::Perspective { length: Cell::new(length) };
    cx.construct(Component { kind, is_2d: Cell::new(false) })
}

pub const CSSPERSPECTIVE: Interface = interface("CSSPerspective")
    .extends("CSSTransformComponent")
    .everywhere()
    .constructor(1, perspective_construct)
    .members(&[Attr("length", get_length, set_length)]);

fn matrix_is_2d(cx: &Cx, value: Value) -> bool {
    cx.state_of::<DomMatrix>(value).is_some_and(|matrix| matrix.get().1)
}

fn matrix_construct(cx: &mut Cx) -> JsResult {
    let matrix = cx.arg(0);
    if !matrix.is_object() || !cx.is(matrix, "DOMMatrixReadOnly") {
        return cx.type_error("The argument is not a DOMMatrixReadOnly");
    }
    let options = cx.dict(1)?;
    let is_2d = match cx.member(options, "is2D")? {
        Some(value) => cx.vm.to_boolean(value),
        None => matrix_is_2d(cx, matrix),
    };
    let kind = ComponentKind::Matrix { matrix: Cell::new(matrix) };
    cx.construct(Component { kind, is_2d: Cell::new(is_2d) })
}

pub const CSSMATRIX_COMPONENT: Interface = interface("CSSMatrixComponent")
    .extends("CSSTransformComponent")
    .everywhere()
    .constructor(1, matrix_construct)
    .members(&[Attr("matrix", get_matrix, set_matrix)]);

#[derive(Clone, Copy)]
enum Field {
    X,
    Y,
    Z,
    Angle,
    Ax,
    Ay,
    Length,
    Matrix,
}

fn get_field(cx: &mut Cx, field: Field) -> JsResult {
    let component = component(cx)?;
    let value = match (&component.kind, field) {
        (ComponentKind::Translate { x, .. }, Field::X)
        | (ComponentKind::Rotate { x, .. }, Field::X)
        | (ComponentKind::Scale { x, .. }, Field::X) => Some(x.get()),
        (ComponentKind::Translate { y, .. }, Field::Y)
        | (ComponentKind::Rotate { y, .. }, Field::Y)
        | (ComponentKind::Scale { y, .. }, Field::Y) => Some(y.get()),
        (ComponentKind::Translate { z, .. }, Field::Z)
        | (ComponentKind::Rotate { z, .. }, Field::Z)
        | (ComponentKind::Scale { z, .. }, Field::Z) => Some(z.get()),
        (ComponentKind::Rotate { angle, .. }, Field::Angle) => Some(angle.get()),
        (ComponentKind::Skew { ax, .. }, Field::Ax) | (ComponentKind::SkewX { ax }, Field::Ax) => {
            Some(ax.get())
        }
        (ComponentKind::Skew { ay, .. }, Field::Ay) | (ComponentKind::SkewY { ay }, Field::Ay) => {
            Some(ay.get())
        }
        (ComponentKind::Perspective { length }, Field::Length) => Some(length.get()),
        (ComponentKind::Matrix { matrix }, Field::Matrix) => Some(matrix.get()),
        _ => None,
    };
    match value {
        Some(value) => Ok(value),
        None => cx.type_error("Illegal invocation"),
    }
}

fn set_field(cx: &mut Cx, field: Field) -> JsResult {
    let component = component(cx)?;
    let arg = cx.arg(0);
    let value = match (&component.kind, field) {
        (ComponentKind::Translate { .. }, Field::X | Field::Y) => {
            let arg = numeric_arg(cx, arg)?;
            checked_length_percentage(cx, arg)?
        }
        (ComponentKind::Translate { .. }, Field::Z) => {
            let arg = numeric_arg(cx, arg)?;
            checked_length(cx, arg)?
        }
        (ComponentKind::Rotate { .. }, Field::X | Field::Y | Field::Z) => checked_numberish(cx, arg)?,
        (ComponentKind::Scale { .. }, Field::X | Field::Y | Field::Z) => checked_numberish(cx, arg)?,
        (ComponentKind::Rotate { .. }, Field::Angle)
        | (ComponentKind::Skew { .. }, Field::Ax | Field::Ay)
        | (ComponentKind::SkewX { .. }, Field::Ax)
        | (ComponentKind::SkewY { .. }, Field::Ay) => {
            let arg = numeric_arg(cx, arg)?;
            checked_angle(cx, arg)?
        }
        (ComponentKind::Perspective { .. }, Field::Length) => perspective_value(cx, arg)?,
        (ComponentKind::Matrix { .. }, Field::Matrix) => {
            if !arg.is_object() || !cx.is(arg, "DOMMatrix") {
                return cx.type_error("The value is not a DOMMatrix");
            }
            arg
        }
        _ => return cx.type_error("Illegal invocation"),
    };
    match (&component.kind, field) {
        (ComponentKind::Translate { x, .. }, Field::X)
        | (ComponentKind::Rotate { x, .. }, Field::X)
        | (ComponentKind::Scale { x, .. }, Field::X) => x.set(value),
        (ComponentKind::Translate { y, .. }, Field::Y)
        | (ComponentKind::Rotate { y, .. }, Field::Y)
        | (ComponentKind::Scale { y, .. }, Field::Y) => y.set(value),
        (ComponentKind::Translate { z, .. }, Field::Z)
        | (ComponentKind::Rotate { z, .. }, Field::Z)
        | (ComponentKind::Scale { z, .. }, Field::Z) => z.set(value),
        (ComponentKind::Rotate { angle, .. }, Field::Angle) => angle.set(value),
        (ComponentKind::Skew { ax, .. }, Field::Ax) | (ComponentKind::SkewX { ax }, Field::Ax) => {
            ax.set(value)
        }
        (ComponentKind::Skew { ay, .. }, Field::Ay) | (ComponentKind::SkewY { ay }, Field::Ay) => {
            ay.set(value)
        }
        (ComponentKind::Perspective { length }, Field::Length) => length.set(value),
        (ComponentKind::Matrix { matrix }, Field::Matrix) => matrix.set(value),
        _ => {}
    }
    Ok(Value::Undefined)
}

macro_rules! field_get {
    ($name:ident, $field:expr) => {
        fn $name(cx: &mut Cx) -> JsResult {
            get_field(cx, $field)
        }
    };
}

macro_rules! field_set {
    ($name:ident, $field:expr) => {
        fn $name(cx: &mut Cx) -> JsResult {
            set_field(cx, $field)
        }
    };
}

field_get!(get_x, Field::X);
field_get!(get_y, Field::Y);
field_get!(get_z, Field::Z);
field_get!(get_angle, Field::Angle);
field_get!(get_ax, Field::Ax);
field_get!(get_ay, Field::Ay);
field_get!(get_length, Field::Length);
field_get!(get_matrix, Field::Matrix);
field_set!(set_x, Field::X);
field_set!(set_y, Field::Y);
field_set!(set_z, Field::Z);
field_set!(set_angle, Field::Angle);
field_set!(set_ax, Field::Ax);
field_set!(set_ay, Field::Ay);
field_set!(set_length, Field::Length);
field_set!(set_matrix, Field::Matrix);

fn flatten(cells: &Matrix) -> Matrix {
    let mut result = IDENTITY;
    for place in FLAT {
        result[place] = cells[place];
    }
    result
}

/// The numeric value as pixels, an angle as degrees, or as a number.
enum Target {
    Px,
    Deg,
    Number,
}

fn eval_unit(value: f64, unit: &str, target: &Target) -> Option<f64> {
    match target {
        Target::Px => convert(value, unit, "px"),
        Target::Deg => convert(value, unit, "deg"),
        Target::Number => {
            if unit == "number" {
                Some(value)
            } else {
                convert(value, unit, "px")
            }
        }
    }
}

fn eval_numeric(cx: &Cx, numeric: &Numeric, target: &Target) -> Option<f64> {
    match numeric {
        Numeric::Unit(unit) => eval_unit(unit.value.get(), &unit.unit, target),
        Numeric::Math(math) => match &math.kind {
            numeric::MathKind::Sum(items) => {
                let mut total = 0.0;
                for item in items {
                    let numeric = numeric::numeric_of(cx, *item)?;
                    total += eval_numeric(cx, &numeric, target)?;
                }
                Some(total)
            }
            numeric::MathKind::Product(items) => {
                let mut total = 1.0;
                for item in items {
                    let numeric = numeric::numeric_of(cx, *item)?;
                    total *= eval_numeric(cx, &numeric, target)?;
                }
                Some(total)
            }
            numeric::MathKind::Min(items) => {
                let mut best = f64::INFINITY;
                for item in items {
                    let numeric = numeric::numeric_of(cx, *item)?;
                    let value = eval_numeric(cx, &numeric, target)?;
                    if value < best {
                        best = value;
                    }
                }
                Some(best)
            }
            numeric::MathKind::Max(items) => {
                let mut best = f64::NEG_INFINITY;
                for item in items {
                    let numeric = numeric::numeric_of(cx, *item)?;
                    let value = eval_numeric(cx, &numeric, target)?;
                    if value > best {
                        best = value;
                    }
                }
                Some(best)
            }
            numeric::MathKind::Negate(inner) => {
                let numeric = numeric::numeric_of(cx, *inner)?;
                Some(-eval_numeric(cx, &numeric, target)?)
            }
            numeric::MathKind::Invert(inner) => {
                let numeric = numeric::numeric_of(cx, *inner)?;
                let value = eval_numeric(cx, &numeric, target)?;
                Some(1.0 / value)
            }
            numeric::MathKind::Clamp { lower, value, upper } => {
                let lower_n = numeric::numeric_of(cx, *lower)?;
                let value_n = numeric::numeric_of(cx, *value)?;
                let upper_n = numeric::numeric_of(cx, *upper)?;
                let lower = eval_numeric(cx, &lower_n, target)?;
                let value = eval_numeric(cx, &value_n, target)?;
                let upper = eval_numeric(cx, &upper_n, target)?;
                Some(if value > upper {
                    upper
                } else if value < lower {
                    lower
                } else {
                    value
                })
            }
        },
    }
}

fn eval(cx: &Cx, value: Value, target: Target) -> Option<f64> {
    let numeric = numeric::numeric_of(cx, value)?;
    eval_numeric(cx, &numeric, &target)
}

fn component_matrix(cx: &mut Cx, component: &Component) -> JsResult<(Matrix, bool)> {
    let is_2d = component_is_2d(component);
    match &component.kind {
        ComponentKind::Translate { x, y, z } => {
            let Some(x) = eval(cx, x.get(), Target::Px) else {
                return cx.type_error("The translation cannot be resolved to pixels");
            };
            let Some(y) = eval(cx, y.get(), Target::Px) else {
                return cx.type_error("The translation cannot be resolved to pixels");
            };
            let z = if is_2d {
                0.0
            } else {
                let Some(z) = eval(cx, z.get(), Target::Px) else {
                    return cx.type_error("The translation cannot be resolved to pixels");
                };
                z
            };
            let mut cells = IDENTITY;
            cells[12] = x;
            cells[13] = y;
            cells[14] = z;
            Ok((cells, is_2d))
        }
        ComponentKind::Scale { x, y, z } => {
            let Some(x) = eval(cx, x.get(), Target::Number) else {
                return cx.type_error("The scale cannot be resolved");
            };
            let Some(y) = eval(cx, y.get(), Target::Number) else {
                return cx.type_error("The scale cannot be resolved");
            };
            let z = if is_2d {
                1.0
            } else {
                let Some(z) = eval(cx, z.get(), Target::Number) else {
                    return cx.type_error("The scale cannot be resolved");
                };
                z
            };
            let mut cells = IDENTITY;
            cells[0] = x;
            cells[5] = y;
            cells[10] = z;
            Ok((cells, is_2d))
        }
        ComponentKind::Rotate { x, y, z, angle } => {
            let Some(angle) = eval(cx, angle.get(), Target::Deg) else {
                return cx.type_error("The angle cannot be resolved to degrees");
            };
            let axis = if is_2d {
                [0.0, 0.0, 1.0]
            } else {
                let Some(x) = eval(cx, x.get(), Target::Number) else {
                    return cx.type_error("The axis cannot be resolved");
                };
                let Some(y) = eval(cx, y.get(), Target::Number) else {
                    return cx.type_error("The axis cannot be resolved");
                };
                let Some(z) = eval(cx, z.get(), Target::Number) else {
                    return cx.type_error("The axis cannot be resolved");
                };
                [x, y, z]
            };
            let cells = rotation(axis, angle);
            Ok((if is_2d { flatten(&cells) } else { cells }, is_2d))
        }
        ComponentKind::Skew { ax, ay } => {
            let Some(ax) = eval(cx, ax.get(), Target::Deg) else {
                return cx.type_error("The skew cannot be resolved");
            };
            let Some(ay) = eval(cx, ay.get(), Target::Deg) else {
                return cx.type_error("The skew cannot be resolved");
            };
            let mut cells = IDENTITY;
            cells[4] = ax.to_radians().tan();
            cells[1] = ay.to_radians().tan();
            Ok((cells, true))
        }
        ComponentKind::SkewX { ax } => {
            let Some(ax) = eval(cx, ax.get(), Target::Deg) else {
                return cx.type_error("The skew cannot be resolved");
            };
            let mut cells = IDENTITY;
            cells[4] = ax.to_radians().tan();
            Ok((cells, true))
        }
        ComponentKind::SkewY { ay } => {
            let Some(ay) = eval(cx, ay.get(), Target::Deg) else {
                return cx.type_error("The skew cannot be resolved");
            };
            let mut cells = IDENTITY;
            cells[1] = ay.to_radians().tan();
            Ok((cells, true))
        }
        ComponentKind::Perspective { length } => {
            let value = length.get();
            if let Some(text) = keyword_value_text(cx, value)
                && text.eq_ignore_ascii_case("none")
            {
                return Ok((IDENTITY, false));
            }
            let Some(distance) = eval(cx, value, Target::Px) else {
                return cx.type_error("The perspective cannot be resolved to pixels");
            };
            let mut cells = IDENTITY;
            cells[11] = -1.0 / distance.max(1.0);
            Ok((cells, false))
        }
        ComponentKind::Matrix { matrix } => {
            let value = matrix.get();
            let Some(matrix_state) = cx.state_of::<DomMatrix>(value) else {
                return cx.type_error("The matrix is gone");
            };
            let (cells, _) = matrix_state.get();
            let cells = if is_2d { flatten(&cells) } else { cells };
            Ok((cells, is_2d))
        }
    }
}

fn numeric_text(cx: &Cx, value: Value) -> String {
    match numeric::numeric_of(cx, value) {
        Some(numeric) => numeric::numeric_text(cx, &numeric, false),
        None => String::new(),
    }
}

fn component_text(cx: &Cx, component: &Component) -> String {
    let is_2d = component_is_2d(component);
    match &component.kind {
        ComponentKind::Translate { x, y, z } => {
            if is_2d {
                format!("translate({}, {})", numeric_text(cx, x.get()), numeric_text(cx, y.get()))
            } else {
                format!(
                    "translate3d({}, {}, {})",
                    numeric_text(cx, x.get()),
                    numeric_text(cx, y.get()),
                    numeric_text(cx, z.get())
                )
            }
        }
        ComponentKind::Rotate { x, y, z, angle } => {
            if is_2d {
                format!("rotate({})", numeric_text(cx, angle.get()))
            } else {
                format!(
                    "rotate3d({}, {}, {}, {})",
                    numeric_text(cx, x.get()),
                    numeric_text(cx, y.get()),
                    numeric_text(cx, z.get()),
                    numeric_text(cx, angle.get())
                )
            }
        }
        ComponentKind::Scale { x, y, z } => {
            if is_2d {
                if numeric::values_equal(cx, x.get(), y.get()) {
                    format!("scale({})", numeric_text(cx, x.get()))
                } else {
                    format!("scale({}, {})", numeric_text(cx, x.get()), numeric_text(cx, y.get()))
                }
            } else {
                format!(
                    "scale3d({}, {}, {})",
                    numeric_text(cx, x.get()),
                    numeric_text(cx, y.get()),
                    numeric_text(cx, z.get())
                )
            }
        }
        ComponentKind::Skew { ax, ay } => {
            let zero = match numeric::numeric_of(cx, ay.get()) {
                Some(Numeric::Unit(unit)) => unit.value.get() == 0.0,
                _ => false,
            };
            if zero {
                format!("skew({})", numeric_text(cx, ax.get()))
            } else {
                format!("skew({}, {})", numeric_text(cx, ax.get()), numeric_text(cx, ay.get()))
            }
        }
        ComponentKind::SkewX { ax } => format!("skewX({})", numeric_text(cx, ax.get())),
        ComponentKind::SkewY { ay } => format!("skewY({})", numeric_text(cx, ay.get())),
        ComponentKind::Perspective { length } => {
            let value = length.get();
            let mut text = style_value_text(cx, value).unwrap_or_default();
            if let Some(Numeric::Unit(unit)) = numeric::numeric_of(cx, value)
                && unit.value.get() < 0.0
            {
                text = format!("calc({text})");
            }
            format!("perspective({text})")
        }
        ComponentKind::Matrix { matrix } => {
            let Some(state) = cx.state_of::<DomMatrix>(matrix.get()) else { return String::new() };
            let (cells, matrix_2d) = state.get();
            if matrix_2d {
                let values =
                    FLAT.iter().map(|place| number_text(cells[*place])).collect::<Vec<_>>().join(", ");
                format!("matrix({values})")
            } else {
                let values = cells.iter().map(|value| number_text(*value)).collect::<Vec<_>>().join(", ");
                format!("matrix3d({values})")
            }
        }
    }
}

pub(crate) fn transform_value_text(cx: &Cx, value: &TransformValue) -> String {
    let items = value.items.borrow();
    items
        .iter()
        .filter_map(|item| cx.state_of::<Component>(*item))
        .map(|component| component_text(cx, &component))
        .collect::<Vec<_>>()
        .join(" ")
}

fn expr_value(cx: &mut Cx, expr: &spook_css::MathExpr) -> JsResult {
    numeric::from_math_expr(cx, expr)
}

/// Reifies a transform list, or None when the text is not one.
pub(crate) fn parse_transform_list(cx: &mut Cx, text: &str) -> JsResult<Option<Value>> {
    let Some(expressions) = parse_css_transform_list(text) else { return Ok(None) };
    let mut items = Vec::with_capacity(expressions.len());
    for expression in &expressions {
        let component = match expression {
            TransformExpr::Matrix { cells, is_2d } => {
                let matrix = cx.create("DOMMatrix", DomMatrix::new(*cells, *is_2d))?;
                let kind = ComponentKind::Matrix { matrix: Cell::new(matrix) };
                cx.create("CSSMatrixComponent", Component { kind, is_2d: Cell::new(*is_2d) })?
            }
            TransformExpr::Translate { x, y, z } => {
                let x = expr_value(cx, x)?;
                let y = expr_value(cx, y)?;
                let (z, is_2d) = match z {
                    Some(z) => (expr_value(cx, z)?, false),
                    None => (px_unit(cx, 0.0)?, true),
                };
                let kind = ComponentKind::Translate { x: Cell::new(x), y: Cell::new(y), z: Cell::new(z) };
                cx.create("CSSTranslate", Component { kind, is_2d: Cell::new(is_2d) })?
            }
            TransformExpr::Rotate { x, y, z, angle, is_2d } => {
                let x = expr_value(cx, x)?;
                let y = expr_value(cx, y)?;
                let z = expr_value(cx, z)?;
                let angle = expr_value(cx, angle)?;
                let kind = ComponentKind::Rotate {
                    x: Cell::new(x),
                    y: Cell::new(y),
                    z: Cell::new(z),
                    angle: Cell::new(angle),
                };
                cx.create("CSSRotate", Component { kind, is_2d: Cell::new(*is_2d) })?
            }
            TransformExpr::Scale { x, y, z } => {
                let x = expr_value(cx, x)?;
                let y = expr_value(cx, y)?;
                let (z, is_2d) = match z {
                    Some(z) => (expr_value(cx, z)?, false),
                    None => (number_unit(cx, 1.0)?, true),
                };
                let kind = ComponentKind::Scale { x: Cell::new(x), y: Cell::new(y), z: Cell::new(z) };
                cx.create("CSSScale", Component { kind, is_2d: Cell::new(is_2d) })?
            }
            TransformExpr::Skew { ax, ay } => {
                let ax = expr_value(cx, ax)?;
                let ay = expr_value(cx, ay)?;
                let kind = ComponentKind::Skew { ax: Cell::new(ax), ay: Cell::new(ay) };
                cx.create("CSSSkew", Component { kind, is_2d: Cell::new(true) })?
            }
            TransformExpr::SkewX { ax } => {
                let ax = expr_value(cx, ax)?;
                let kind = ComponentKind::SkewX { ax: Cell::new(ax) };
                cx.create("CSSSkewX", Component { kind, is_2d: Cell::new(true) })?
            }
            TransformExpr::SkewY { ay } => {
                let ay = expr_value(cx, ay)?;
                let kind = ComponentKind::SkewY { ay: Cell::new(ay) };
                cx.create("CSSSkewY", Component { kind, is_2d: Cell::new(true) })?
            }
            TransformExpr::Perspective { length } => {
                let length = match length {
                    Some(expr) => expr_value(cx, expr)?,
                    None => new_keyword(cx, "none")?,
                };
                let kind = ComponentKind::Perspective { length: Cell::new(length) };
                cx.create("CSSPerspective", Component { kind, is_2d: Cell::new(false) })?
            }
        };
        items.push(component);
    }
    Ok(Some(cx.create("CSSTransformValue", TransformValue { items: RefCell::new(items) })?))
}
