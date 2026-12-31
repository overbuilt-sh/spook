//! CSSNumericValue and its subclasses:
//! <https://drafts.css-houdini.org/css-typed-om-1/#numeric-values>

use super::super::css::escaped;
use crate::webidl::Member::{ArrayLike, Attr, Get, InWindows, IterableList, Method, Static};
use crate::webidl::{Cx, Interface, State, interface, world_of};
use spook_css::typed::MAX_COMPONENTS;
use spook_css::{
    Base, MathExpr, NumericType, canonical, convert, number_text, parse_numeric_text, valid_unit,
};
use spook_js::{Flags, HostClass, JsResult, ObjectId, PropertyKey, Tracer, Value, Vm};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;

pub struct UnitValue {
    pub value: Cell<f64>,
    pub unit: String,
}

impl State for UnitValue {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.add_bytes(self.unit.capacity());
    }
}

#[derive(Clone)]
pub enum MathKind {
    Sum(Vec<Value>),
    Product(Vec<Value>),
    Negate(Value),
    Invert(Value),
    Min(Vec<Value>),
    Max(Vec<Value>),
    Clamp { lower: Value, value: Value, upper: Value },
}

pub struct MathValue {
    pub kind: MathKind,
    numeric_type: NumericType,
    depth: usize,
    // Count every use of a child, even if it is shared. A small graph can
    // otherwise have exponentially many terms when serialized or compared.
    size: usize,
}

impl State for MathValue {
    fn trace(&self, tracer: &mut Tracer) {
        match &self.kind {
            MathKind::Sum(items) | MathKind::Product(items) | MathKind::Min(items) | MathKind::Max(items) => {
                tracer.add_bytes(items.capacity() * size_of::<Value>());
                items.iter().for_each(|value| tracer.value(*value));
            }
            MathKind::Negate(value) | MathKind::Invert(value) => tracer.value(*value),
            MathKind::Clamp { lower, value, upper } => {
                tracer.value(*lower);
                tracer.value(*value);
                tracer.value(*upper);
            }
        }
    }
}

pub struct NumericArray {
    pub items: Vec<Value>,
}

impl State for NumericArray {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.add_bytes(self.items.capacity() * size_of::<Value>());
        self.items.iter().for_each(|value| tracer.value(*value));
    }
}

#[derive(Clone)]
pub(crate) enum Numeric {
    Unit(Rc<UnitValue>),
    Math(Rc<MathValue>),
}

pub(crate) fn numeric_of(cx: &Cx, value: Value) -> Option<Numeric> {
    if let Some(unit) = cx.state_of::<UnitValue>(value) {
        return Some(Numeric::Unit(unit));
    }
    cx.state_of::<MathValue>(value).map(Numeric::Math)
}

/// Work beyond the constant cost of a single component argument.
pub(super) fn math_size(cx: &Cx, value: Value) -> usize {
    cx.state_of::<MathValue>(value).map_or(0, |math| math.size)
}

fn numeric_this(cx: &mut Cx) -> JsResult<Numeric> {
    match numeric_of(cx, cx.this) {
        Some(numeric) => Ok(numeric),
        None => cx.type_error("Illegal invocation"),
    }
}

pub(crate) fn new_unit(cx: &mut Cx, value: f64, unit: &str) -> JsResult {
    cx.vm.add_external_bytes(unit.len());
    cx.create("CSSUnitValue", UnitValue { value: Cell::new(value), unit: unit.to_owned() })
}

const MAX_NUMERIC_DEPTH: usize = 48;

fn value_type(cx: &Cx, value: Value) -> Option<NumericType> {
    match numeric_of(cx, value)? {
        Numeric::Unit(unit) => NumericType::from_unit(&unit.unit),
        Numeric::Math(math) => Some(math.numeric_type),
    }
}

fn math_value(cx: &mut Cx, kind: MathKind) -> JsResult<MathValue> {
    let (mut depth, mut size) = (1, 1usize);
    let mut include = |value| {
        if let Some(math) = cx.state_of::<MathValue>(value) {
            depth = depth.max(1 + math.depth);
            size = size.saturating_add(math.size);
        } else {
            size = size.saturating_add(1);
        }
    };
    let allocated = match &kind {
        MathKind::Sum(items) | MathKind::Product(items) | MathKind::Min(items) | MathKind::Max(items) => {
            items.iter().copied().for_each(include);
            items.capacity() * size_of::<Value>()
        }
        MathKind::Negate(value) | MathKind::Invert(value) => {
            include(*value);
            0
        }
        MathKind::Clamp { lower, value, upper } => {
            [*lower, *value, *upper].into_iter().for_each(include);
            0
        }
    };
    if depth > MAX_NUMERIC_DEPTH || size > MAX_COMPONENTS {
        return cx.vm.throw_range("The numeric expression is too large or too deeply nested");
    }
    let numeric_type = match &kind {
        MathKind::Sum(items) | MathKind::Min(items) | MathKind::Max(items) => numeric_types_add(cx, items),
        MathKind::Product(items) => numeric_types_mul(cx, items),
        MathKind::Clamp { lower, value, upper } => numeric_types_add(cx, &[*lower, *value, *upper]),
        MathKind::Negate(value) => value_type(cx, *value),
        MathKind::Invert(value) => value_type(cx, *value).and_then(NumericType::invert),
    };
    let Some(numeric_type) = numeric_type else {
        return cx.type_error("The arguments have incompatible types");
    };
    cx.vm.add_external_bytes(allocated);
    Ok(MathValue { kind, numeric_type, depth, size })
}

fn new_math(cx: &mut Cx, interface: &str, kind: MathKind) -> JsResult {
    let state = math_value(cx, kind)?;
    cx.create(interface, state)
}

pub(crate) fn from_math_expr(cx: &mut Cx, expr: &MathExpr) -> JsResult {
    match expr {
        MathExpr::Unit { value, unit } => new_unit(cx, *value, unit),
        MathExpr::Sum(items) => {
            let children = items.iter().map(|item| from_math_expr(cx, item)).collect::<JsResult<Vec<_>>>()?;
            new_math(cx, "CSSMathSum", MathKind::Sum(children))
        }
        MathExpr::Product(items) => {
            let children = items.iter().map(|item| from_math_expr(cx, item)).collect::<JsResult<Vec<_>>>()?;
            new_math(cx, "CSSMathProduct", MathKind::Product(children))
        }
        MathExpr::Negate(inner) => {
            let value = from_math_expr(cx, inner)?;
            new_math(cx, "CSSMathNegate", MathKind::Negate(value))
        }
        MathExpr::Invert(inner) => {
            let value = from_math_expr(cx, inner)?;
            new_math(cx, "CSSMathInvert", MathKind::Invert(value))
        }
        MathExpr::Min(items) => {
            let children = items.iter().map(|item| from_math_expr(cx, item)).collect::<JsResult<Vec<_>>>()?;
            new_math(cx, "CSSMathMin", MathKind::Min(children))
        }
        MathExpr::Max(items) => {
            let children = items.iter().map(|item| from_math_expr(cx, item)).collect::<JsResult<Vec<_>>>()?;
            new_math(cx, "CSSMathMax", MathKind::Max(children))
        }
        MathExpr::Clamp(lower, value, upper) => {
            let lower = from_math_expr(cx, lower)?;
            let value = from_math_expr(cx, value)?;
            let upper = from_math_expr(cx, upper)?;
            new_math(cx, "CSSMathClamp", MathKind::Clamp { lower, value, upper })
        }
    }
}

pub(crate) fn numeric_type(_cx: &Cx, numeric: &Numeric) -> Option<NumericType> {
    match numeric {
        Numeric::Unit(unit) => NumericType::from_unit(&unit.unit),
        Numeric::Math(math) => Some(math.numeric_type),
    }
}

/// Rectifies a CSSNumberish argument into a CSSNumericValue object.
pub(crate) fn numberish(cx: &mut Cx, value: Value) -> JsResult {
    if numeric_of(cx, value).is_some() {
        return Ok(value);
    }
    if value.is_object() && cx.is(value, "CSSNumericValue") {
        return cx.type_error("The value is not a numeric value");
    }
    let number = cx.finite(value)?;
    new_unit(cx, number, "number")
}

fn numeric_types_add(cx: &Cx, values: &[Value]) -> Option<NumericType> {
    let mut iter = values.iter();
    let mut result = value_type(cx, *iter.next()?)?;
    for value in iter {
        result = result.add_type(value_type(cx, *value)?)?;
    }
    Some(result)
}

fn numeric_types_mul(cx: &Cx, values: &[Value]) -> Option<NumericType> {
    let mut iter = values.iter();
    let mut result = value_type(cx, *iter.next()?)?;
    for value in iter {
        result = result.multiply(value_type(cx, *value)?)?;
    }
    Some(result)
}

fn negate_value(cx: &mut Cx, value: Value) -> JsResult {
    let Some(numeric) = numeric_of(cx, value) else {
        return cx.type_error("Not a numeric value");
    };
    match numeric {
        Numeric::Unit(unit) => new_unit(cx, -unit.value.get(), &unit.unit),
        Numeric::Math(math) => match &math.kind {
            MathKind::Negate(inner) => Ok(*inner),
            _ => new_math(cx, "CSSMathNegate", MathKind::Negate(value)),
        },
    }
}

fn invert_value(cx: &mut Cx, value: Value) -> JsResult {
    let Some(numeric) = numeric_of(cx, value) else {
        return cx.type_error("Not a numeric value");
    };
    match numeric {
        Numeric::Unit(unit) => {
            if unit.unit == "number" {
                if unit.value.get() == 0.0 {
                    return cx.vm.throw_range("Cannot divide by zero");
                }
                new_unit(cx, 1.0 / unit.value.get(), "number")
            } else {
                new_math(cx, "CSSMathInvert", MathKind::Invert(value))
            }
        }
        Numeric::Math(math) => match &math.kind {
            MathKind::Invert(inner) => Ok(*inner),
            _ => new_math(cx, "CSSMathInvert", MathKind::Invert(value)),
        },
    }
}

fn unit_values(cx: &Cx, values: &[Value]) -> Option<Vec<(f64, String)>> {
    let mut result = Vec::with_capacity(values.len());
    for value in values {
        match numeric_of(cx, *value)? {
            Numeric::Unit(unit) => result.push((unit.value.get(), unit.unit.clone())),
            Numeric::Math(_) => return None,
        }
    }
    Some(result)
}

fn add_like(cx: &mut Cx, kind: MathOperation) -> JsResult {
    let this = numeric_this(cx)?;
    if cx.arg_count() == 0 {
        return Ok(cx.this);
    }
    let mut values: Vec<Value> = Vec::new();
    match (&this, kind) {
        (Numeric::Math(math), MathOperation::Sum | MathOperation::Sub) => {
            if let MathKind::Sum(items) = &math.kind {
                values.extend(items.iter().copied());
            } else {
                values.push(cx.this);
            }
        }
        (Numeric::Math(math), MathOperation::Min) => {
            if let MathKind::Min(items) = &math.kind {
                values.extend(items.iter().copied());
            } else {
                values.push(cx.this);
            }
        }
        (Numeric::Math(math), MathOperation::Max) => {
            if let MathKind::Max(items) = &math.kind {
                values.extend(items.iter().copied());
            } else {
                values.push(cx.this);
            }
        }
        _ => values.push(cx.this),
    }
    if values.len() + cx.arg_count() > MAX_COMPONENTS {
        return cx.vm.throw_range("Too many operands");
    }
    for index in 0..cx.arg_count() {
        let arg = cx.arg(index);
        let mut value = numberish(cx, arg)?;
        if kind == MathOperation::Sub {
            value = negate_value(cx, value)?;
        }
        values.push(value);
    }
    if let Some(units) = unit_values(cx, &values) {
        let first_unit = units[0].1.clone();
        if units.iter().all(|(_, unit)| *unit == first_unit) {
            let mut value = units[0].0;
            match kind {
                MathOperation::Sum | MathOperation::Sub => {
                    for (item, _) in &units[1..] {
                        value += *item;
                    }
                }
                MathOperation::Min => {
                    for (item, _) in &units[1..] {
                        value = value.min(*item);
                    }
                }
                MathOperation::Max => {
                    for (item, _) in &units[1..] {
                        value = value.max(*item);
                    }
                }
            }
            return new_unit(cx, value, &first_unit);
        }
    }
    let (interface, math_kind) = match kind {
        MathOperation::Sum | MathOperation::Sub => ("CSSMathSum", MathKind::Sum(values)),
        MathOperation::Min => ("CSSMathMin", MathKind::Min(values)),
        MathOperation::Max => ("CSSMathMax", MathKind::Max(values)),
    };
    new_math(cx, interface, math_kind)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MathOperation {
    Sum,
    Sub,
    Min,
    Max,
}

fn mul_like(cx: &mut Cx, divide: bool) -> JsResult {
    let this = numeric_this(cx)?;
    if cx.arg_count() == 0 {
        return Ok(cx.this);
    }
    let mut values: Vec<Value> = Vec::new();
    match &this {
        Numeric::Math(math) => {
            if let MathKind::Product(items) = &math.kind {
                values.extend(items.iter().copied());
            } else {
                values.push(cx.this);
            }
        }
        _ => values.push(cx.this),
    }
    if values.len() + cx.arg_count() > MAX_COMPONENTS {
        return cx.vm.throw_range("Too many operands");
    }
    for index in 0..cx.arg_count() {
        let arg = cx.arg(index);
        let mut value = numberish(cx, arg)?;
        if divide {
            value = invert_value(cx, value)?;
        }
        values.push(value);
    }
    if let Some(units) = unit_values(cx, &values) {
        let non_numbers: Vec<&(f64, String)> = units.iter().filter(|(_, unit)| unit != "number").collect();
        if non_numbers.len() <= 1 {
            let mut product = 1.0;
            for (item, _) in &units {
                product *= *item;
            }
            let unit = non_numbers.first().map_or("number", |(_, unit)| unit.as_str());
            return new_unit(cx, product, unit);
        }
    }
    new_math(cx, "CSSMathProduct", MathKind::Product(values))
}

fn equals_numeric(cx: &Cx, left: &Numeric, right: &Numeric) -> bool {
    match (left, right) {
        (Numeric::Unit(a), Numeric::Unit(b)) => a.unit == b.unit && a.value.get() == b.value.get(),
        (Numeric::Math(a), Numeric::Math(b)) => match (&a.kind, &b.kind) {
            (MathKind::Sum(x), MathKind::Sum(y))
            | (MathKind::Product(x), MathKind::Product(y))
            | (MathKind::Min(x), MathKind::Min(y))
            | (MathKind::Max(x), MathKind::Max(y)) => {
                x.len() == y.len()
                    && x.iter().zip(y).all(|(a, b)| {
                        matches!(
                            (numeric_of(cx, *a), numeric_of(cx, *b)),
                            (Some(a), Some(b)) if equals_numeric(cx, &a, &b)
                        )
                    })
            }
            (MathKind::Negate(a), MathKind::Negate(b)) | (MathKind::Invert(a), MathKind::Invert(b)) => {
                matches!(
                    (numeric_of(cx, *a), numeric_of(cx, *b)),
                    (Some(a), Some(b)) if equals_numeric(cx, &a, &b)
                )
            }
            (
                MathKind::Clamp { lower: l1, value: v1, upper: u1 },
                MathKind::Clamp { lower: l2, value: v2, upper: u2 },
            ) => {
                let pairs = [(l1, l2), (v1, v2), (u1, u2)];
                pairs.iter().all(|(a, b)| {
                    matches!(
                        (numeric_of(cx, **a), numeric_of(cx, **b)),
                        (Some(a), Some(b)) if equals_numeric(cx, &a, &b)
                    )
                })
            }
            _ => false,
        },
        _ => false,
    }
}

pub(crate) fn values_equal(cx: &Cx, left: Value, right: Value) -> bool {
    matches!(
        (numeric_of(cx, left), numeric_of(cx, right)),
        (Some(a), Some(b)) if equals_numeric(cx, &a, &b)
    )
}

fn equals(cx: &mut Cx) -> JsResult {
    let this = numeric_this(cx)?;
    // Convert every argument before comparing: later conversions may mutate
    // earlier operands or throw, even if the first argument differs.
    if cx.arg_count() > MAX_COMPONENTS {
        return cx.vm.throw_range("Too many operands");
    }
    let mut arguments = Vec::with_capacity(cx.arg_count());
    for index in 0..cx.arg_count() {
        let arg = cx.arg(index);
        arguments.push(numberish(cx, arg)?);
    }
    for (index, arg) in arguments.into_iter().enumerate() {
        if index % 32 == 0 {
            cx.vm.check_budget()?;
        }
        if arg != cx.this && !numeric_of(cx, arg).is_some_and(|other| equals_numeric(cx, &this, &other)) {
            return Ok(Value::FALSE);
        }
    }
    Ok(Value::TRUE)
}

fn add(cx: &mut Cx) -> JsResult {
    add_like(cx, MathOperation::Sum)
}

fn sub(cx: &mut Cx) -> JsResult {
    add_like(cx, MathOperation::Sub)
}

fn min(cx: &mut Cx) -> JsResult {
    add_like(cx, MathOperation::Min)
}

fn max(cx: &mut Cx) -> JsResult {
    add_like(cx, MathOperation::Max)
}

fn mul(cx: &mut Cx) -> JsResult {
    mul_like(cx, false)
}

fn div(cx: &mut Cx) -> JsResult {
    mul_like(cx, true)
}

fn type_of(cx: &mut Cx) -> JsResult {
    let numeric = numeric_this(cx)?;
    let Some(numeric_type) = numeric_type(cx, &numeric) else {
        return cx.type_error("The value has no type");
    };
    let object = cx.vm.new_object();
    for base in Base::ALL {
        let power = numeric_type.exponent(base);
        if power != 0 {
            cx.put(object, base.name(), f64::from(power).into());
        }
    }
    if let Some(hint) = numeric_type.percent_hint {
        let text = cx.vm.new_string(hint.name());
        cx.put(object, "percentHint", text);
    }
    Ok(object.into())
}

#[derive(Clone, Debug, PartialEq)]
struct SumItem {
    value: f64,
    units: Vec<(String, i32)>,
}

fn add_unit_power(units: &mut Vec<(String, i32)>, unit: &str, power: i32) {
    if let Some((_, known)) = units.iter_mut().find(|(name, _)| name == unit) {
        *known += power;
    } else {
        units.push((unit.to_owned(), power));
    }
    units.retain(|(_, power)| *power != 0);
    units.sort_by(|(a, _), (b, _)| a.cmp(b));
}

fn type_from_units(units: &[(String, i32)]) -> Option<NumericType> {
    NumericType::from_units(units)
}

fn sum_value(cx: &Cx, numeric: &Numeric) -> Option<Vec<SumItem>> {
    let mut remaining = MAX_COMPONENTS;
    expand(cx, numeric, &mut remaining)
}

// Distribution of products over sums can grow much faster than the input
// tree. Charge each intermediate product before reserving space for it.
fn expand(cx: &Cx, numeric: &Numeric, remaining: &mut usize) -> Option<Vec<SumItem>> {
    match numeric {
        Numeric::Unit(unit) => {
            let (canonical_unit, factor) = canonical(&unit.unit);
            let value = unit.value.get() * factor;
            let units = if canonical_unit == "number" { Vec::new() } else { vec![(canonical_unit, 1)] };
            Some(vec![SumItem { value, units }])
        }
        Numeric::Math(math) => match &math.kind {
            MathKind::Sum(items) => {
                let mut sums = BTreeMap::new();
                for item in items {
                    let numeric = numeric_of(cx, *item)?;
                    let sub = expand(cx, &numeric, remaining)?;
                    for part in sub {
                        *sums.entry(part.units).or_insert(0.0) += part.value;
                    }
                }
                let result: Vec<_> =
                    sums.into_iter().map(|(units, value)| SumItem { value, units }).collect();
                let mut types = result.iter().map(|item| type_from_units(&item.units));
                let mut total = types.next()??;
                for next in types {
                    total = total.add_type(next?)?;
                }
                Some(result)
            }
            MathKind::Negate(inner) => {
                let numeric = numeric_of(cx, *inner)?;
                let mut result = expand(cx, &numeric, remaining)?;
                result.iter_mut().for_each(|item| item.value = -item.value);
                Some(result)
            }
            MathKind::Product(items) => {
                let mut result = vec![SumItem { value: 1.0, units: Vec::new() }];
                for item in items {
                    let numeric = numeric_of(cx, *item)?;
                    let sub = expand(cx, &numeric, remaining)?;
                    let count = result.len().checked_mul(sub.len())?;
                    *remaining = remaining.checked_sub(count)?;
                    let mut temp = Vec::with_capacity(count);
                    for left in &result {
                        for right in &sub {
                            let mut units = left.units.clone();
                            for (unit, power) in &right.units {
                                add_unit_power(&mut units, unit, *power);
                            }
                            temp.push(SumItem { value: left.value * right.value, units });
                        }
                    }
                    result = temp;
                }
                Some(result)
            }
            MathKind::Invert(inner) => {
                let numeric = numeric_of(cx, *inner)?;
                let mut result = expand(cx, &numeric, remaining)?;
                if result.len() != 1 {
                    return None;
                }
                let item = result.first_mut()?;
                item.value = 1.0 / item.value;
                let mut units = Vec::new();
                for (unit, power) in &item.units {
                    add_unit_power(&mut units, unit, -power);
                }
                item.units = units;
                Some(result)
            }
            MathKind::Min(items) | MathKind::Max(items) => {
                let is_min = matches!(&math.kind, MathKind::Min(_));
                let mut best: Option<SumItem> = None;
                let mut unit_map: Option<Vec<(String, i32)>> = None;
                for item in items {
                    let numeric = numeric_of(cx, *item)?;
                    let mut sub = expand(cx, &numeric, remaining)?;
                    if sub.len() != 1 {
                        return None;
                    }
                    let current = sub.remove(0);
                    match &unit_map {
                        Some(units) if *units != current.units => return None,
                        None => unit_map = Some(current.units.clone()),
                        _ => {}
                    }
                    let better = match &best {
                        None => true,
                        Some(best) => {
                            if is_min {
                                current.value < best.value
                            } else {
                                current.value > best.value
                            }
                        }
                    };
                    if better {
                        best = Some(current);
                    }
                }
                best.map(|item| vec![item])
            }
            MathKind::Clamp { lower, value, upper } => {
                let lower_n = numeric_of(cx, *lower)?;
                let value_n = numeric_of(cx, *value)?;
                let upper_n = numeric_of(cx, *upper)?;
                let mut lower_v = expand(cx, &lower_n, remaining)?;
                let mut value_v = expand(cx, &value_n, remaining)?;
                let mut upper_v = expand(cx, &upper_n, remaining)?;
                if lower_v.len() != 1 || value_v.len() != 1 || upper_v.len() != 1 {
                    return None;
                }
                let lower_item = lower_v.remove(0);
                let value_item = value_v.remove(0);
                let upper_item = upper_v.remove(0);
                if lower_item.units != value_item.units || lower_item.units != upper_item.units {
                    return None;
                }
                let clamped =
                    if value_item.value > upper_item.value { upper_item.value } else { value_item.value };
                let clamped = if clamped < lower_item.value { lower_item.value } else { clamped };
                Some(vec![SumItem { value: clamped, units: lower_item.units }])
            }
        },
    }
}

fn item_to_unit(cx: &mut Cx, item: &SumItem) -> JsResult {
    let (value, current) = match item.units.as_slice() {
        [] => (item.value, "number"),
        [(unit, 1)] => (item.value, unit.as_str()),
        _ => return cx.type_error("The value is not a single unit"),
    };
    new_unit(cx, value, current)
}

pub(crate) fn converted(cx: &Cx, numeric: &Numeric, unit: &str) -> Option<f64> {
    let sum = sum_value(cx, numeric)?;
    let [item] = sum.as_slice() else { return None };
    let current = match item.units.as_slice() {
        [] => "number",
        [(unit, 1)] => unit.as_str(),
        _ => return None,
    };
    convert(item.value, current, unit)
}

fn to(cx: &mut Cx) -> JsResult {
    let unit = cx.string(0)?.to_ascii_lowercase();
    if !valid_unit(&unit) {
        return cx.throw("SyntaxError", "Unknown unit");
    }
    let numeric = numeric_this(cx)?;
    let Some(converted) = converted(cx, &numeric, &unit) else {
        return cx.type_error("The units cannot be converted");
    };
    new_unit(cx, converted, &unit)
}

fn to_sum(cx: &mut Cx) -> JsResult {
    if cx.arg_count() >= MAX_COMPONENTS {
        return cx.vm.throw_range("Too many units");
    }
    let mut units = Vec::with_capacity(cx.arg_count());
    for index in 0..cx.arg_count() {
        let unit = cx.string(index)?.to_ascii_lowercase();
        if !valid_unit(&unit) {
            return cx.throw("SyntaxError", "Unknown unit");
        }
        units.push(unit);
    }
    if !units.is_empty() {
        let mut types = units.iter().map(|unit| NumericType::from_unit(unit));
        let mut total = match types.next() {
            Some(Some(kind)) => kind,
            _ => return cx.throw("SyntaxError", "Unknown unit"),
        };
        for next in types {
            let Some(kind) = next else {
                return cx.throw("SyntaxError", "Unknown unit");
            };
            let Some(added) = total.add_type(kind) else {
                return cx.type_error("The units cannot be added together");
            };
            total = added;
        }
    }
    let numeric = numeric_this(cx)?;
    let Some(sum) = sum_value(cx, &numeric) else {
        return cx.type_error("The value cannot be turned into a sum");
    };
    if units.is_empty() {
        let mut values = Vec::with_capacity(sum.len());
        for item in &sum {
            values.push(item_to_unit(cx, item)?);
        }
        values.sort_by(|a, b| {
            let unit = |cx: &Cx, value: Value| {
                cx.state_of::<UnitValue>(value).map(|state| state.unit.clone()).unwrap_or_default()
            };
            unit(cx, *a).cmp(&unit(cx, *b))
        });
        return new_math(cx, "CSSMathSum", MathKind::Sum(values));
    }
    // Expansion already uses canonical units. Gather each one once, even
    // when the caller requests the same conversion many times.
    let mut remaining = BTreeMap::new();
    for item in sum {
        let unit = match item.units.as_slice() {
            [] => "number",
            [(unit, 1)] => unit.as_str(),
            _ => return cx.type_error("The value is not a single unit"),
        };
        *remaining.entry(unit.to_owned()).or_insert(0.0) += item.value;
    }
    let mut result = Vec::with_capacity(units.len());
    for unit in &units {
        let (name, factor) = canonical(unit);
        let total = remaining.remove(&name).unwrap_or_default();
        result.push(new_unit(cx, total / factor, unit)?);
    }
    if !remaining.is_empty() {
        return cx.type_error("The value has units that were not asked for");
    }
    new_math(cx, "CSSMathSum", MathKind::Sum(result))
}

fn parse_numeric(cx: &mut Cx) -> JsResult {
    let text = cx.string(0)?;
    let Some(expr) = parse_numeric_text(&text) else {
        return cx.throw("SyntaxError", "Not a numeric value");
    };
    from_math_expr(cx, &expr)
}

pub const CSSNUMERIC_VALUE: Interface =
    interface("CSSNumericValue").everywhere().extends("CSSStyleValue").members(&[
        InWindows(&Static("parse", 1, parse_numeric)),
        Method("add", 0, add),
        Method("sub", 0, sub),
        Method("mul", 0, mul),
        Method("div", 0, div),
        Method("min", 0, min),
        Method("max", 0, max),
        Method("equals", 0, equals),
        Method("to", 1, to),
        Method("toSum", 0, to_sum),
        Method("type", 0, type_of),
    ]);

fn unit_construct(cx: &mut Cx) -> JsResult {
    let value = cx.double(0)?;
    let unit = cx.string(1)?.to_ascii_lowercase();
    if !valid_unit(&unit) {
        return cx.type_error("Unknown unit");
    }
    cx.vm.add_external_bytes(unit.capacity());
    cx.construct(UnitValue { value: Cell::new(value), unit })
}

fn unit_get(cx: &mut Cx) -> JsResult {
    Ok(cx.state::<UnitValue>()?.value.get().into())
}

fn unit_set(cx: &mut Cx) -> JsResult {
    let value = cx.double(0)?;
    cx.state::<UnitValue>()?.value.set(value);
    Ok(Value::Undefined)
}

fn unit_name(cx: &mut Cx) -> JsResult {
    let unit = cx.state::<UnitValue>()?.unit.clone();
    cx.new_string(&unit)
}

pub const CSSUNIT_VALUE: Interface = interface("CSSUnitValue")
    .everywhere()
    .extends("CSSNumericValue")
    .constructor(2, unit_construct)
    .members(&[Attr("value", unit_get, unit_set), Get("unit", unit_name)]);

fn operator(cx: &mut Cx) -> JsResult {
    let state = cx.state::<MathValue>()?;
    let name = match state.kind {
        MathKind::Sum(_) => "sum",
        MathKind::Product(_) => "product",
        MathKind::Negate(_) => "negate",
        MathKind::Invert(_) => "invert",
        MathKind::Min(_) => "min",
        MathKind::Max(_) => "max",
        MathKind::Clamp { .. } => "clamp",
    };
    cx.new_string(name)
}

pub const CSSMATH_VALUE: Interface =
    interface("CSSMathValue").everywhere().extends("CSSNumericValue").members(&[Get("operator", operator)]);

fn variadic_values(cx: &mut Cx, expect: fn(&MathKind) -> Option<Vec<Value>>) -> JsResult {
    cx.cached("values", |cx| {
        let state = cx.state::<MathValue>()?;
        let Some(items) = expect(&state.kind) else {
            return cx.type_error("Illegal invocation");
        };
        cx.vm.add_external_bytes(items.capacity() * size_of::<Value>());
        cx.create("CSSNumericArray", NumericArray { items })
    })
}

fn sum_values(cx: &mut Cx) -> JsResult {
    variadic_values(cx, |kind| match kind {
        MathKind::Sum(items) => Some(items.clone()),
        _ => None,
    })
}

fn product_values(cx: &mut Cx) -> JsResult {
    variadic_values(cx, |kind| match kind {
        MathKind::Product(items) => Some(items.clone()),
        _ => None,
    })
}

fn min_values(cx: &mut Cx) -> JsResult {
    variadic_values(cx, |kind| match kind {
        MathKind::Min(items) => Some(items.clone()),
        _ => None,
    })
}

fn max_values(cx: &mut Cx) -> JsResult {
    variadic_values(cx, |kind| match kind {
        MathKind::Max(items) => Some(items.clone()),
        _ => None,
    })
}

fn single_value(cx: &mut Cx, expect: fn(&MathKind) -> Option<Value>) -> JsResult {
    let state = cx.state::<MathValue>()?;
    match expect(&state.kind) {
        Some(value) => Ok(value),
        None => cx.type_error("Illegal invocation"),
    }
}

fn negate_value_get(cx: &mut Cx) -> JsResult {
    single_value(cx, |kind| match kind {
        MathKind::Negate(value) => Some(*value),
        _ => None,
    })
}

fn invert_value_get(cx: &mut Cx) -> JsResult {
    single_value(cx, |kind| match kind {
        MathKind::Invert(value) => Some(*value),
        _ => None,
    })
}

fn clamp_part(cx: &mut Cx, part: u8) -> JsResult {
    let state = cx.state::<MathValue>()?;
    match &state.kind {
        MathKind::Clamp { lower, value, upper } => match part {
            0 => Ok(*lower),
            1 => Ok(*value),
            _ => Ok(*upper),
        },
        _ => cx.type_error("Illegal invocation"),
    }
}

fn variadic_construct(cx: &mut Cx, kind: fn(Vec<Value>) -> MathKind) -> JsResult {
    if cx.arg_count() == 0 {
        return cx.throw("SyntaxError", "At least one argument is required");
    }
    if cx.arg_count() >= MAX_COMPONENTS {
        return cx.vm.throw_range("Too many operands");
    }
    let mut values = Vec::with_capacity(cx.arg_count());
    for index in 0..cx.arg_count() {
        let arg = cx.arg(index);
        values.push(numberish(cx, arg)?);
    }
    let state = math_value(cx, kind(values))?;
    cx.construct(state)
}

fn sum_construct(cx: &mut Cx) -> JsResult {
    variadic_construct(cx, MathKind::Sum)
}

fn product_construct(cx: &mut Cx) -> JsResult {
    variadic_construct(cx, MathKind::Product)
}

fn min_construct(cx: &mut Cx) -> JsResult {
    variadic_construct(cx, MathKind::Min)
}

fn max_construct(cx: &mut Cx) -> JsResult {
    variadic_construct(cx, MathKind::Max)
}

fn negate_construct(cx: &mut Cx) -> JsResult {
    let arg = cx.arg(0);
    let value = numberish(cx, arg)?;
    let state = math_value(cx, MathKind::Negate(value))?;
    cx.construct(state)
}

fn invert_construct(cx: &mut Cx) -> JsResult {
    let arg = cx.arg(0);
    let value = numberish(cx, arg)?;
    let state = math_value(cx, MathKind::Invert(value))?;
    cx.construct(state)
}

fn clamp_construct(cx: &mut Cx) -> JsResult {
    let lower_arg = cx.arg(0);
    let value_arg = cx.arg(1);
    let upper_arg = cx.arg(2);
    let lower = numberish(cx, lower_arg)?;
    let value = numberish(cx, value_arg)?;
    let upper = numberish(cx, upper_arg)?;
    let state = math_value(cx, MathKind::Clamp { lower, value, upper })?;
    cx.construct(state)
}

pub const CSSMATH_SUM: Interface = interface("CSSMathSum")
    .everywhere()
    .extends("CSSMathValue")
    .constructor(0, sum_construct)
    .members(&[Get("values", sum_values)]);

pub const CSSMATH_PRODUCT: Interface = interface("CSSMathProduct")
    .everywhere()
    .extends("CSSMathValue")
    .constructor(0, product_construct)
    .members(&[Get("values", product_values)]);

pub const CSSMATH_NEGATE: Interface = interface("CSSMathNegate")
    .everywhere()
    .extends("CSSMathValue")
    .constructor(1, negate_construct)
    .members(&[Get("value", negate_value_get)]);

pub const CSSMATH_INVERT: Interface = interface("CSSMathInvert")
    .everywhere()
    .extends("CSSMathValue")
    .constructor(1, invert_construct)
    .members(&[Get("value", invert_value_get)]);

pub const CSSMATH_MIN: Interface = interface("CSSMathMin")
    .everywhere()
    .extends("CSSMathValue")
    .constructor(0, min_construct)
    .members(&[Get("values", min_values)]);

pub const CSSMATH_MAX: Interface = interface("CSSMathMax")
    .everywhere()
    .extends("CSSMathValue")
    .constructor(0, max_construct)
    .members(&[Get("values", max_values)]);

pub const CSSMATH_CLAMP: Interface =
    interface("CSSMathClamp").everywhere().extends("CSSMathValue").constructor(3, clamp_construct).members(
        &[
            Get("lower", |cx| clamp_part(cx, 0)),
            Get("value", |cx| clamp_part(cx, 1)),
            Get("upper", |cx| clamp_part(cx, 2)),
        ],
    );

fn array_length(cx: &mut Cx) -> JsResult {
    let length = cx.state::<NumericArray>()?.items.len();
    Ok((length as f64).into())
}

struct ArrayIndexed;

impl HostClass for ArrayIndexed {
    fn get(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey) -> JsResult<Option<(Value, Flags)>> {
        let PropertyKey::Index(index) = key else { return Ok(None) };
        let Some(world) = world_of(vm) else { return Ok(None) };
        let cx = Cx::new(vm, &world);
        let Some(state) = cx.state_of::<NumericArray>(object.into()) else { return Ok(None) };
        let flags = Flags::ALL.with(Flags::WRITABLE, false);
        Ok(state.items.get(index as usize).map(|value| (*value, flags)))
    }

    fn set(&self, _: &mut Vm, _: ObjectId, key: PropertyKey, _: Value) -> JsResult<Option<bool>> {
        Ok(matches!(key, PropertyKey::Index(_)).then_some(false))
    }

    fn delete(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey) -> JsResult<Option<bool>> {
        Ok(self.get(vm, object, key)?.map(|_| false))
    }

    fn keys(&self, vm: &mut Vm, object: ObjectId) -> JsResult<Vec<PropertyKey>> {
        let Some(world) = world_of(vm) else { return Ok(Vec::new()) };
        let cx = Cx::new(vm, &world);
        let length = cx.state_of::<NumericArray>(object.into()).map_or(0, |state| state.items.len());
        Ok((0..length as u32).map(PropertyKey::Index).collect())
    }
}

pub const CSSNUMERIC_ARRAY: Interface = interface("CSSNumericArray")
    .everywhere()
    .class(|| Rc::new(ArrayIndexed))
    .members(&[Get("length", array_length), ArrayLike, IterableList]);

const FACTORIES: &[(&str, &str)] = &[
    ("number", "number"),
    ("percent", "percent"),
    ("cap", "cap"),
    ("ch", "ch"),
    ("em", "em"),
    ("ex", "ex"),
    ("ic", "ic"),
    ("lh", "lh"),
    ("rcap", "rcap"),
    ("rch", "rch"),
    ("rem", "rem"),
    ("rex", "rex"),
    ("ric", "ric"),
    ("rlh", "rlh"),
    ("vw", "vw"),
    ("vh", "vh"),
    ("vi", "vi"),
    ("vb", "vb"),
    ("vmin", "vmin"),
    ("vmax", "vmax"),
    ("svw", "svw"),
    ("svh", "svh"),
    ("svi", "svi"),
    ("svb", "svb"),
    ("svmin", "svmin"),
    ("svmax", "svmax"),
    ("lvw", "lvw"),
    ("lvh", "lvh"),
    ("lvi", "lvi"),
    ("lvb", "lvb"),
    ("lvmin", "lvmin"),
    ("lvmax", "lvmax"),
    ("dvw", "dvw"),
    ("dvh", "dvh"),
    ("dvi", "dvi"),
    ("dvb", "dvb"),
    ("dvmin", "dvmin"),
    ("dvmax", "dvmax"),
    ("cqw", "cqw"),
    ("cqh", "cqh"),
    ("cqi", "cqi"),
    ("cqb", "cqb"),
    ("cqmin", "cqmin"),
    ("cqmax", "cqmax"),
    ("cm", "cm"),
    ("mm", "mm"),
    ("Q", "q"),
    ("in", "in"),
    ("pt", "pt"),
    ("pc", "pc"),
    ("px", "px"),
    ("deg", "deg"),
    ("grad", "grad"),
    ("rad", "rad"),
    ("turn", "turn"),
    ("s", "s"),
    ("ms", "ms"),
    ("Hz", "hz"),
    ("kHz", "khz"),
    ("dpi", "dpi"),
    ("dpcm", "dpcm"),
    ("dppx", "dppx"),
    ("fr", "fr"),
];

/// Adds the numeric factory functions to the CSS namespace object.
pub fn install_factories(vm: &mut Vm, object: ObjectId) {
    for (name, unit) in FACTORIES {
        let unit = *unit;
        let function = vm.new_function_from(name, 1, move |vm, call| {
            let Some(world) = world_of(vm) else { return vm.throw_type("The document is gone") };
            if call.is_empty() {
                return vm.throw_type("1 arguments required, but only 0 present");
            }
            let mut cx = Cx::new(vm, &world);
            cx.call = Some(*call);
            let value = cx.double(0)?;
            new_unit(&mut cx, value, unit)
        });
        let key = vm.key(name);
        vm.define_value(object, key, function.into(), Flags::ALL);
    }
}

pub(crate) fn numeric_text(cx: &Cx, numeric: &Numeric, canonicalize: bool) -> String {
    match numeric {
        Numeric::Unit(unit) => unit_text(&unit.value.get(), &unit.unit, canonicalize),
        Numeric::Math(math) => math_text(cx, &math.kind, false, false, canonicalize),
    }
}

fn unit_text(value: &f64, unit: &str, canonicalize: bool) -> String {
    let (value, unit) = if canonicalize {
        let (name, factor) = canonical(unit);
        (*value * factor, name)
    } else {
        (*value, unit.to_owned())
    };
    let mut out = number_text(value);
    if unit == "percent" {
        out.push('%');
    } else if unit != "number" {
        out.push_str(&escaped(&unit));
    }
    out
}

fn sort_key(cx: &Cx, value: Value, canonicalize: bool) -> String {
    let Some(numeric) = numeric_of(cx, value) else { return String::new() };
    match numeric {
        Numeric::Unit(unit) => {
            let unit = if canonicalize { canonical(&unit.unit).0 } else { unit.unit.clone() };
            if unit == "percent" {
                "%".to_owned()
            } else if unit == "number" {
                String::new()
            } else {
                unit
            }
        }
        Numeric::Math(math) => match &math.kind {
            MathKind::Negate(inner) | MathKind::Invert(inner) => sort_key(cx, *inner, canonicalize),
            _ => String::new(),
        },
    }
}

fn child_text(cx: &Cx, value: Value, nested: bool, parenless: bool, canonicalize: bool) -> String {
    match numeric_of(cx, value) {
        Some(Numeric::Unit(unit)) => unit_text(&unit.value.get(), &unit.unit, canonicalize),
        Some(Numeric::Math(math)) => math_text(cx, &math.kind, nested, parenless, canonicalize),
        None => String::new(),
    }
}

fn all_units(cx: &Cx, items: &[Value]) -> bool {
    items.iter().all(|value| matches!(numeric_of(cx, *value), Some(Numeric::Unit(_))))
}

fn math_text(cx: &Cx, kind: &MathKind, nested: bool, parenless: bool, canonicalize: bool) -> String {
    match kind {
        MathKind::Min(items) | MathKind::Max(items) => {
            let name = if matches!(kind, MathKind::Min(_)) { "min" } else { "max" };
            let parts: Vec<String> =
                items.iter().map(|item| child_text(cx, *item, true, true, canonicalize)).collect();
            format!("{name}({})", parts.join(", "))
        }
        MathKind::Clamp { lower, value, upper } => {
            format!(
                "clamp({}, {}, {})",
                child_text(cx, *lower, true, true, canonicalize),
                child_text(cx, *value, true, true, canonicalize),
                child_text(cx, *upper, true, true, canonicalize)
            )
        }
        MathKind::Sum(items) => {
            let canonicalize = true;
            let mut s = String::new();
            if !parenless {
                s.push_str(if nested { "(" } else { "calc(" });
            }
            let mut sorted = items.clone();
            if all_units(cx, &sorted) {
                sorted.sort_by_key(|value| sort_key(cx, *value, canonicalize));
            }
            let mut first = true;
            for value in sorted {
                if first {
                    first = false;
                    s.push_str(&child_text(cx, value, true, false, canonicalize));
                    continue;
                }
                let negate = match numeric_of(cx, value) {
                    Some(Numeric::Math(math)) => match &math.kind {
                        MathKind::Negate(inner) => Some(*inner),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(inner) = negate {
                    s.push_str(" - ");
                    s.push_str(&child_text(cx, inner, true, false, canonicalize));
                } else {
                    s.push_str(" + ");
                    s.push_str(&child_text(cx, value, true, false, canonicalize));
                }
            }
            if !parenless {
                s.push(')');
            }
            s
        }
        MathKind::Negate(inner) => {
            let mut s = String::new();
            if !parenless {
                s.push_str(if nested { "(" } else { "calc(" });
            }
            // A leading minus followed by a negative unit or another math
            // function can form an identifier. Multiplication works for both.
            s.push_str("-1 * ");
            s.push_str(&child_text(cx, *inner, true, false, canonicalize));
            if !parenless {
                s.push(')');
            }
            s
        }
        MathKind::Product(items) => {
            let canonicalize = true;
            let mut s = String::new();
            if !parenless {
                s.push_str(if nested { "(" } else { "calc(" });
            }
            let mut sorted = items.clone();
            if all_units(cx, &sorted) {
                sorted.sort_by_key(|value| sort_key(cx, *value, canonicalize));
            }
            let mut first = true;
            for value in sorted {
                if first {
                    first = false;
                    s.push_str(&child_text(cx, value, true, false, canonicalize));
                    continue;
                }
                let invert = match numeric_of(cx, value) {
                    Some(Numeric::Math(math)) => match &math.kind {
                        MathKind::Invert(inner) => Some(*inner),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(inner) = invert {
                    s.push_str(" / ");
                    s.push_str(&child_text(cx, inner, true, false, canonicalize));
                } else {
                    s.push_str(" * ");
                    s.push_str(&child_text(cx, value, true, false, canonicalize));
                }
            }
            if !parenless {
                s.push(')');
            }
            s
        }
        MathKind::Invert(inner) => {
            let mut s = String::new();
            if !parenless {
                s.push_str(if nested { "(" } else { "calc(" });
            }
            s.push_str("1 / ");
            s.push_str(&child_text(cx, *inner, true, false, canonicalize));
            if !parenless {
                s.push(')');
            }
            s
        }
    }
}
