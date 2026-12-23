use super::*;
use crate::numeric::{f16_to_f64, f64_to_f16, to_int32};

macro_rules! unary {
    ($($name:literal => $function:expr),* $(,)?) => {
        &[$(($name, 1, |vm, call| {
            let x = vm.to_number(call.arg(vm, 0))?;
            let function: fn(f64) -> f64 = $function;
            Ok(Value::Number(function(x)))
        })),*]
    };
}

pub(super) fn set_up(vm: &mut Vm) {
    use std::f64::consts;
    let math = vm.new_object();
    for (name, value) in [
        ("E", consts::E),
        ("LN10", consts::LN_10),
        ("LN2", consts::LN_2),
        ("LOG10E", consts::LOG10_E),
        ("LOG2E", consts::LOG2_E),
        ("PI", consts::PI),
        ("SQRT1_2", consts::FRAC_1_SQRT_2),
        ("SQRT2", consts::SQRT_2),
    ] {
        vm.constant(math, name, Value::Number(value));
    }
    vm.methods(
        math,
        unary! {
            "abs" => f64::abs, "acos" => f64::acos, "acosh" => acosh, "asin" => f64::asin,
            "asinh" => asinh, "atan" => f64::atan, "atanh" => atanh,
            "cbrt" => f64::cbrt, "ceil" => f64::ceil, "cos" => f64::cos, "cosh" => f64::cosh,
            "exp" => f64::exp, "expm1" => f64::exp_m1, "floor" => f64::floor,
            "fround" => |x| f64::from(x as f32), "f16round" => |x| f16_to_f64(f64_to_f16(x)),
            "log" => f64::ln, "log1p" => f64::ln_1p, "log10" => f64::log10, "log2" => f64::log2,
            "round" => round, "sin" => f64::sin, "sinh" => f64::sinh, "sqrt" => f64::sqrt,
            "tan" => f64::tan, "tanh" => f64::tanh, "trunc" => f64::trunc,
            "sign" => |x| if x == 0.0 || x.is_nan() { x } else { x.signum() },
            "clz32" => |x| f64::from((to_int32(x) as u32).leading_zeros()),
        },
    );
    vm.methods(
        math,
        &[
            ("atan2", 2, |vm, call| {
                let y = vm.to_number(call.arg(vm, 0))?;
                let x = vm.to_number(call.arg(vm, 1))?;
                Ok(Value::Number(y.atan2(x)))
            }),
            ("hypot", 2, hypot),
            ("imul", 2, |vm, call| {
                let a = vm.to_int32(call.arg(vm, 0))?;
                let b = vm.to_int32(call.arg(vm, 1))?;
                Ok(Value::from(a.wrapping_mul(b)))
            }),
            ("max", 2, |vm, call| {
                extreme(vm, call, f64::NEG_INFINITY, |a, b| b > a || (a == b && a.is_sign_negative()))
            }),
            ("min", 2, |vm, call| {
                extreme(vm, call, f64::INFINITY, |a, b| b < a || (a == b && b.is_sign_negative()))
            }),
            ("pow", 2, |vm, call| {
                let base = vm.to_number(call.arg(vm, 0))?;
                let exponent = vm.to_number(call.arg(vm, 1))?;
                Ok(Value::Number(crate::vm::power(base, exponent)))
            }),
            ("random", 0, |vm, _| Ok(Value::Number(vm.hooks.random()))),
            ("sumPrecise", 1, sum_precise),
        ],
    );
    vm.tag(math, "Math");
    vm.define_global("Math", math.into());
    vm.intrinsics_mut().math = math;
}

/// Halves go up, and what rounds to zero keeps its sign.
fn round(x: f64) -> f64 {
    if !x.is_finite() || x.fract() == 0.0 {
        return x;
    }
    let floor = x.floor();
    let rounded = if x - floor >= 0.5 { floor + 1.0 } else { floor };
    if rounded == 0.0 && x < 0.0 { -0.0 } else { rounded }
}

/// The library loses precision for negative numbers.
fn atanh(x: f64) -> f64 {
    x.abs().atanh().copysign(x)
}

fn asinh(x: f64) -> f64 {
    if x == 0.0 || !x.is_finite() { x } else { x.asinh() }
}

fn acosh(x: f64) -> f64 {
    if x < 1.0 { f64::NAN } else { x.acosh() }
}

fn numbers(vm: &mut Vm, call: &Call) -> JsResult<Vec<f64>> {
    (0..call.len()).map(|i| vm.to_number(call.arg(vm, i))).collect()
}

fn extreme(vm: &mut Vm, call: &Call, start: f64, better: fn(f64, f64) -> bool) -> JsResult {
    let mut result = start;
    for index in 0..call.len() {
        let n = vm.to_number(call.arg(vm, index))?;
        if n.is_nan() || (!result.is_nan() && better(result, n)) {
            result = n;
        }
    }
    Ok(Value::Number(result))
}

fn hypot(vm: &mut Vm, call: &Call) -> JsResult {
    let numbers = numbers(vm, call)?;
    if numbers.iter().any(|n| n.is_infinite()) {
        return Ok(Value::Number(f64::INFINITY));
    }
    if numbers.iter().any(|n| n.is_nan()) {
        return Ok(Value::Number(f64::NAN));
    }
    let largest = numbers.iter().fold(0.0, |max: f64, n| max.max(n.abs()));
    if largest == 0.0 {
        return Ok(Value::Number(0.0));
    }
    // Scaled, so that squares neither overflow nor vanish; summed with compensation.
    let (mut sum, mut lost) = (0.0, 0.0);
    for n in numbers {
        let scaled = n / largest;
        let term = scaled * scaled - lost;
        let next = sum + term;
        lost = (next - sum) - term;
        sum = next;
    }
    Ok(Value::Number(sum.sqrt() * largest))
}

/// Adds numbers as if with unlimited precision.
fn sum_precise(vm: &mut Vm, call: &Call) -> JsResult {
    let items = call.arg(vm, 0);
    if items.is_nullish() {
        return vm.throw_type("Math.sumPrecise needs an iterable");
    }
    let record = vm.get_iterator(items)?;
    // A fixed-point number wide enough for every double, in units of 2^-1074.
    let mut sum = num_bigint::BigInt::ZERO;
    let mut special: Option<f64> = None;
    let mut only_negative_zero = true;
    vm.iterate(record, |vm, value| {
        let Value::Number(n) = value else { return vm.throw_type("Math.sumPrecise needs numbers") };
        if !n.is_finite() {
            special = Some(special.map_or(n, |s| s + n));
            return Ok(());
        }
        only_negative_zero &= n == 0.0 && n.is_sign_negative();
        if n != 0.0 {
            let bits = n.to_bits();
            let exponent = (bits >> 52) & 0x7FF;
            let fraction = bits & ((1 << 52) - 1);
            let (mantissa, shift) =
                if exponent == 0 { (fraction, 0) } else { (fraction | 1 << 52, exponent - 1) };
            let term = num_bigint::BigInt::from(mantissa) << shift;
            if n < 0.0 { sum -= term } else { sum += term }
        }
        Ok(())
    })?;
    if let Some(special) = special {
        return Ok(Value::Number(special));
    }
    if only_negative_zero {
        return Ok(Value::Number(-0.0));
    }
    Ok(Value::Number(fixed_to_number(&sum)))
}

/// Rounds a number in units of 2^-1074 to the nearest double, ties to even.
fn fixed_to_number(value: &num_bigint::BigInt) -> f64 {
    let magnitude = value.magnitude();
    let bits = magnitude.bits();
    let mut shift = bits.saturating_sub(53);
    let mut mantissa = u64::try_from(magnitude >> shift).unwrap_or(0);
    if shift > 0 {
        let half = num_bigint::BigUint::from(1u8) << (shift - 1);
        let rest = magnitude - (num_bigint::BigUint::from(mantissa) << shift);
        if rest > half || (rest == half && mantissa % 2 == 1) {
            mantissa += 1;
        }
        if mantissa == 1 << 53 {
            mantissa >>= 1;
            shift += 1;
        }
    }
    let sign = if value.sign() == num_bigint::Sign::Minus { 1u64 << 63 } else { 0 };
    let bits = if mantissa < 1 << 52 {
        mantissa
    } else if shift + 1 >= 0x7FF {
        0x7FF << 52
    } else {
        (shift + 1) << 52 | (mantissa & ((1 << 52) - 1))
    };
    f64::from_bits(sign | bits)
}
