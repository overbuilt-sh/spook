use num_bigint::BigInt;
use num_traits::FromPrimitive;

use super::*;
use crate::heap::BigIntId;
use crate::numeric;

pub(super) fn set_up(vm: &mut Vm) {
    set_up_boolean(vm);
    set_up_bigint(vm);
    let parent = vm.intrinsics().object_prototype;
    let prototype = vm.heap.new_object(Some(parent), Kind::Number(0.0));
    let number = vm.constructor("Number", 1, construct, prototype);
    for (name, value) in [
        ("EPSILON", f64::EPSILON),
        ("MAX_SAFE_INTEGER", 9_007_199_254_740_991.0),
        ("MAX_VALUE", f64::MAX),
        ("MIN_SAFE_INTEGER", -9_007_199_254_740_991.0),
        ("MIN_VALUE", 5e-324),
        ("NaN", f64::NAN),
        ("NEGATIVE_INFINITY", f64::NEG_INFINITY),
        ("POSITIVE_INFINITY", f64::INFINITY),
    ] {
        vm.constant(number, name, Value::Number(value));
    }
    vm.methods(
        number,
        &[
            ("isFinite", 1, |vm, call| Ok(call.arg(vm, 0).as_number().is_some_and(f64::is_finite).into())),
            ("isInteger", 1, |vm, call| Ok(call.arg(vm, 0).as_number().is_some_and(is_integer).into())),
            ("isNaN", 1, |vm, call| Ok(call.arg(vm, 0).as_number().is_some_and(f64::is_nan).into())),
            ("isSafeInteger", 1, |vm, call| {
                let safe = |n: f64| is_integer(n) && n.abs() <= 9_007_199_254_740_991.0;
                Ok(call.arg(vm, 0).as_number().is_some_and(safe).into())
            }),
        ],
    );
    vm.methods(
        prototype,
        &[
            ("toExponential", 1, to_exponential),
            ("toFixed", 1, to_fixed),
            ("toLocaleString", 0, |vm, call| {
                let n = this_number(vm, call.this)?;
                let text = with_thousands(n);
                Ok(vm.new_string(&text))
            }),
            ("toPrecision", 1, to_precision),
            ("toString", 1, to_string),
            ("valueOf", 0, |vm, call| this_number(vm, call.this).map(Value::Number)),
        ],
    );
    let intrinsics = vm.intrinsics_mut();
    intrinsics.number = number;
    intrinsics.number_prototype = prototype;
}

fn is_integer(n: f64) -> bool {
    n.is_finite() && n.fract() == 0.0
}

/// How English writes a number: grouped, with at most three decimals.
fn with_thousands(n: f64) -> String {
    if n.is_nan() {
        return "NaN".to_owned();
    }
    if n.is_infinite() {
        return if n > 0.0 { "∞" } else { "-∞" }.to_owned();
    }
    let fixed = if n.abs() < 1e21 { numeric::to_fixed(n, 3) } else { format!("{n:.0}") };
    let text = if fixed.contains('.') { fixed.trim_end_matches('0').trim_end_matches('.') } else { &fixed };
    let (sign, text) = text.strip_prefix('-').map_or(("", text), |t| ("-", t));
    let (whole, fraction) = text.split_once('.').map_or((text, None), |(w, f)| (w, Some(f)));
    let mut out = sign.to_owned();
    for (index, digit) in whole.chars().enumerate() {
        if index > 0 && (whole.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    if let Some(fraction) = fraction {
        out.push('.');
        out.push_str(fraction);
    }
    out
}

fn construct(vm: &mut Vm, call: &Call) -> JsResult {
    let mut number = 0.0;
    if !call.is_empty() {
        let primitive = vm.to_number_primitive(call.arg(vm, 0))?;
        number = match primitive {
            Value::BigInt(id) => bigint_to_number(&vm.heap[id]),
            primitive => vm.to_number(primitive)?,
        };
    }
    if !call.is_construct() {
        return Ok(Value::Number(number));
    }
    Ok(vm.create_from(call.new_target, |i| i.number_prototype, Kind::Number(number))?.into())
}

/// Rounds to the nearest number, ties to even.
pub(super) fn bigint_to_number(value: &BigInt) -> f64 {
    // The decimal text is parsed exactly, which the library's own conversion is not known to be.
    if value.bits() <= 53 {
        return num_traits::ToPrimitive::to_f64(value).unwrap_or(0.0);
    }
    if value.bits() > 1024 {
        return if value.sign() == num_bigint::Sign::Minus { f64::NEG_INFINITY } else { f64::INFINITY };
    }
    value.to_string().parse().unwrap_or(f64::NAN)
}

fn this_number(vm: &mut Vm, this: Value) -> JsResult<f64> {
    match this {
        Value::Number(n) => return Ok(n),
        Value::Object(id) => {
            if let Kind::Number(n) = vm.heap[id].kind {
                return Ok(n);
            }
        }
        _ => {}
    }
    vm.wrong_receiver("Number.prototype.valueOf", this)
}

fn to_string(vm: &mut Vm, call: &Call) -> JsResult {
    let n = this_number(vm, call.this)?;
    let radix = radix(vm, call.arg(vm, 0))?;
    if radix == 10 {
        return Ok(vm.to_string_id(Value::Number(n))?.into());
    }
    Ok(vm.new_string(&numeric::to_radix(n, radix)))
}

fn radix(vm: &mut Vm, value: Value) -> JsResult<u32> {
    let radix = if value.is_undefined() { 10.0 } else { vm.to_integer(value)? };
    if !(2.0..=36.0).contains(&radix) {
        return vm.throw_range("toString() radix must be between 2 and 36");
    }
    Ok(radix as u32)
}

fn digits(vm: &mut Vm, digits: f64, min: f64, method: &str) -> JsResult<usize> {
    if !(min..=100.0).contains(&digits) {
        return vm.throw_range(&format!("{method}() argument must be between {min} and 100"));
    }
    Ok(digits as usize)
}

fn to_fixed(vm: &mut Vm, call: &Call) -> JsResult {
    let n = this_number(vm, call.this)?;
    let places = vm.to_integer(call.arg(vm, 0))?;
    let places = digits(vm, places, 0.0, "toFixed")?;
    if !n.is_finite() || n.abs() >= 1e21 {
        return Ok(vm.to_string_id(Value::Number(n))?.into());
    }
    Ok(vm.new_string(&numeric::to_fixed(n, places)))
}

fn to_exponential(vm: &mut Vm, call: &Call) -> JsResult {
    let n = this_number(vm, call.this)?;
    let argument = call.arg(vm, 0);
    let places = vm.to_integer(argument)?;
    if !n.is_finite() {
        return Ok(vm.to_string_id(Value::Number(n))?.into());
    }
    let places = digits(vm, places, 0.0, "toExponential")?;
    let places = if argument.is_undefined() { None } else { Some(places) };
    Ok(vm.new_string(&numeric::to_exponential(n, places)))
}

fn to_precision(vm: &mut Vm, call: &Call) -> JsResult {
    let n = this_number(vm, call.this)?;
    let argument = call.arg(vm, 0);
    if argument.is_undefined() {
        return Ok(vm.to_string_id(Value::Number(n))?.into());
    }
    let precision = vm.to_integer(argument)?;
    if !n.is_finite() {
        return Ok(vm.to_string_id(Value::Number(n))?.into());
    }
    let precision = digits(vm, precision, 1.0, "toPrecision")?;
    Ok(vm.new_string(&numeric::to_precision(n, precision)))
}

fn set_up_boolean(vm: &mut Vm) {
    fn this_boolean(vm: &mut Vm, this: Value) -> JsResult<bool> {
        match this {
            Value::Bool(b) => return Ok(b),
            Value::Object(id) => {
                if let Kind::Boolean(b) = vm.heap[id].kind {
                    return Ok(b);
                }
            }
            _ => {}
        }
        vm.wrong_receiver("Boolean.prototype.valueOf", this)
    }
    let parent = vm.intrinsics().object_prototype;
    let prototype = vm.heap.new_object(Some(parent), Kind::Boolean(false));
    let boolean = vm.constructor(
        "Boolean",
        1,
        |vm, call| {
            let value = vm.to_boolean(call.arg(vm, 0));
            if !call.is_construct() {
                return Ok(value.into());
            }
            Ok(vm.create_from(call.new_target, |i| i.boolean_prototype, Kind::Boolean(value))?.into())
        },
        prototype,
    );
    vm.methods(
        prototype,
        &[
            ("toString", 0, |vm, call| {
                let value = this_boolean(vm, call.this)?;
                Ok(vm.new_string(if value { "true" } else { "false" }))
            }),
            ("valueOf", 0, |vm, call| this_boolean(vm, call.this).map(Value::Bool)),
        ],
    );
    let intrinsics = vm.intrinsics_mut();
    intrinsics.boolean = boolean;
    intrinsics.boolean_prototype = prototype;
}

// BigInt.

fn set_up_bigint(vm: &mut Vm) {
    let prototype = vm.new_prototype();
    let bigint = vm.constructor("BigInt", 1, construct_bigint, prototype);
    vm.methods(
        bigint,
        &[("asIntN", 2, |vm, call| wrap(vm, call, true)), ("asUintN", 2, |vm, call| wrap(vm, call, false))],
    );
    vm.methods(
        prototype,
        &[
            ("toLocaleString", 0, |vm, call| {
                let value = this_bigint(vm, call.this)?;
                let text = vm.heap[value].to_string();
                Ok(vm.new_string(&text))
            }),
            ("toString", 0, |vm, call| {
                let value = this_bigint(vm, call.this)?;
                let radix = radix(vm, call.arg(vm, 0))?;
                let text = vm.heap[value].to_str_radix(radix);
                Ok(vm.new_string(&text))
            }),
            ("valueOf", 0, |vm, call| this_bigint(vm, call.this).map(Value::BigInt)),
        ],
    );
    vm.tag(prototype, "BigInt");
    let intrinsics = vm.intrinsics_mut();
    intrinsics.bigint = bigint;
    intrinsics.bigint_prototype = prototype;
}

fn construct_bigint(vm: &mut Vm, call: &Call) -> JsResult {
    if call.is_construct() {
        return vm.throw_type("BigInt is not a constructor");
    }
    let value = vm.to_number_primitive(call.arg(vm, 0))?;
    if let Value::Number(n) = value {
        if !is_integer(n) {
            return vm.throw_range("The number cannot be converted to a BigInt because it is not an integer");
        }
        let value = BigInt::from_f64(n).unwrap_or_default();
        return Ok(vm.heap.new_bigint(value));
    }
    let value = vm.to_bigint(value)?;
    Ok(vm.heap.new_bigint(value))
}

fn this_bigint(vm: &mut Vm, this: Value) -> JsResult<BigIntId> {
    match this {
        Value::BigInt(b) => return Ok(b),
        Value::Object(id) => {
            if let Kind::BigInt(b) = vm.heap[id].kind {
                return Ok(b);
            }
        }
        _ => {}
    }
    vm.wrong_receiver("BigInt.prototype.valueOf", this)
}

fn wrap(vm: &mut Vm, call: &Call, signed: bool) -> JsResult {
    let bits = vm.to_index(call.arg(vm, 0))? as u64;
    let value = vm.to_bigint(call.arg(vm, 1))?;
    if !signed && value.sign() == num_bigint::Sign::Minus && bits > 1 << 24 {
        return vm.throw_range("Maximum BigInt size exceeded");
    }
    let value = crate::vm::wrap_bigint(&value, bits, signed);
    Ok(vm.heap.new_bigint(value))
}
