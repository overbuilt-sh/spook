//! Operators on values of any type.

use std::cmp::Ordering;

use num_bigint::{BigInt, Sign};
use num_traits::{Signed, ToPrimitive, Zero};

use super::convert::Numeric;
use super::*;
use crate::heap::{BigIntId, MAX_STRING};
use crate::numeric::to_int32;
use crate::syntax::ast::BinaryOp;

/// The largest BigInt scripts can make.
const MAX_BIGINT_BITS: u64 = 1 << 24;

impl Vm {
    pub fn add(&mut self, left: Value, right: Value) -> JsResult {
        if let (Value::Number(a), Value::Number(b)) = (left, right) {
            return Ok(Value::Number(a + b));
        }
        let left = self.to_primitive(left, PreferredType::Default)?;
        let right = self.to_primitive(right, PreferredType::Default)?;
        if matches!(left, Value::String(_)) || matches!(right, Value::String(_)) {
            let left = self.to_string_id(left)?;
            let right = self.to_string_id(right)?;
            return self.concat(left, right);
        }
        self.arithmetic(BinaryOp::Add, left, right)
    }

    pub(crate) fn concat(&mut self, left: crate::heap::StringId, right: crate::heap::StringId) -> JsResult {
        if self.heap.string_len(left) + self.heap.string_len(right) > MAX_STRING {
            return self.throw_range("Invalid string length");
        }
        Ok(Value::String(self.heap.concat(left, right)))
    }

    /// Joins the strings in as many places of the stack.
    pub(super) fn join_strings(&mut self, first: usize, count: usize) -> JsResult<Packed> {
        /// Longer ones may grow further, and are cheaper to keep in parts.
        const MOST: usize = 256;
        let string = |value: Packed| match value.get() {
            Value::String(id) => Some(id),
            _ => None,
        };
        let parts = &self.stack[first..first + count];
        let mut len = 0;
        let mut longest = (0, parts[0]);
        for part in parts {
            let part_len = string(*part).map_or(0, |id| self.heap.string_len(id));
            len += part_len;
            if part_len > longest.0 {
                longest = (part_len, *part);
            }
        }
        if longest.0 == len {
            return Ok(longest.1);
        }
        if len <= MOST {
            let mut joined = [0; MOST];
            let mut at = 0;
            let is_simple = parts.iter().all(|part| {
                let Some(JsString::Latin1(part)) = string(*part).and_then(|id| self.heap.flat(id)) else {
                    return false;
                };
                joined[at..at + part.len()].copy_from_slice(part);
                at += part.len();
                true
            });
            if is_simple {
                return Ok(self.new_js_string(JsString::from_latin1(&joined[..len])).into());
            }
        }
        let mut whole = string(self.stack[first]);
        for place in first + 1..first + count {
            if let (Some(left), Some(right)) = (whole, string(self.stack[place])) {
                whole = string(self.concat(left, right)?.into());
            }
        }
        Ok(whole.map_or(Packed::UNDEFINED, |id| Value::String(id).into()))
    }

    pub(crate) fn arithmetic(&mut self, op: BinaryOp, left: Value, right: Value) -> JsResult {
        let left = self.to_numeric(left)?;
        let right = self.to_numeric(right)?;
        match (left, right) {
            (Numeric::Number(a), Numeric::Number(b)) => Ok(Value::Number(number_op(op, a, b))),
            (Numeric::BigInt(a), Numeric::BigInt(b)) => self.bigint_op(op, a, b),
            _ => self.throw_type("Cannot mix BigInt and other types, use explicit conversions"),
        }
    }

    fn bigint_op(&mut self, op: BinaryOp, a: BigIntId, b: BigIntId) -> JsResult {
        let (x, y) = (self.heap[a].clone(), self.heap[b].clone());
        let result =
            match op {
                BinaryOp::Add => x + y,
                BinaryOp::Sub => x - y,
                BinaryOp::Mul => {
                    if x.bits() + y.bits() > MAX_BIGINT_BITS {
                        return self.throw_range("Maximum BigInt size exceeded");
                    }
                    x * y
                }
                BinaryOp::Div | BinaryOp::Rem => {
                    if y.is_zero() {
                        return self.throw_range("Division by zero");
                    }
                    if op == BinaryOp::Div { x / y } else { x % y }
                }
                BinaryOp::Exp => {
                    if y.is_negative() {
                        return self.throw_range("Exponent must be non-negative");
                    }
                    let small = x.magnitude().bits() <= 1;
                    match y.to_u32() {
                        Some(power) if small || x.bits() * u64::from(power) <= MAX_BIGINT_BITS => {
                            num_traits::Pow::pow(x, power)
                        }
                        None if small => {
                            // 0, 1 or -1 to a huge power.
                            if x.is_negative() && !y.bit(0) { -x } else { x }
                        }
                        _ => return self.throw_range("Maximum BigInt size exceeded"),
                    }
                }
                BinaryOp::BitAnd => x & y,
                BinaryOp::BitOr => x | y,
                BinaryOp::BitXor => x ^ y,
                BinaryOp::Shl | BinaryOp::Shr => {
                    let left = (op == BinaryOp::Shl) != y.is_negative();
                    match y.magnitude().to_u64() {
                        Some(by) if left && (x.is_zero() || x.bits() + by <= MAX_BIGINT_BITS) => {
                            if x.is_zero() { x } else { x << by }
                        }
                        _ if left && !x.is_zero() => return self.throw_range("Maximum BigInt size exceeded"),
                        _ if left => x,
                        Some(by) if by <= x.bits() => x >> by,
                        _ if x.is_negative() => BigInt::from(-1),
                        _ => BigInt::zero(),
                    }
                }
                _ => return self.throw_type("BigInts have no unsigned right shift, use >> instead"),
            };
        if result.bits() > MAX_BIGINT_BITS {
            return self.throw_range("Maximum BigInt size exceeded");
        }
        Ok(self.heap.new_bigint(result))
    }

    pub(crate) fn negate(&mut self, value: Value) -> JsResult {
        Ok(match self.to_numeric(value)? {
            Numeric::Number(n) => Value::Number(-n),
            Numeric::BigInt(b) => {
                let value = -self.heap[b].clone();
                self.heap.new_bigint(value)
            }
        })
    }

    pub(crate) fn bit_not(&mut self, value: Value) -> JsResult {
        Ok(match self.to_numeric(value)? {
            Numeric::Number(n) => Value::from(!to_int32(n)),
            Numeric::BigInt(b) => {
                let value = -self.heap[b].clone() - 1;
                self.heap.new_bigint(value)
            }
        })
    }

    /// `++` and `--`
    pub(crate) fn step(&mut self, value: Value, by: i32) -> JsResult {
        Ok(match self.to_numeric(value)? {
            Numeric::Number(n) => Value::Number(n + f64::from(by)),
            Numeric::BigInt(b) => {
                let value = self.heap[b].clone() + by;
                self.heap.new_bigint(value)
            }
        })
    }

    pub(crate) fn binary(&mut self, op: BinaryOp, left: Value, right: Value) -> JsResult {
        if let (Value::Number(a), Value::Number(b)) = (left, right) {
            match op {
                BinaryOp::Lt => return Ok((a < b).into()),
                BinaryOp::Le => return Ok((a <= b).into()),
                BinaryOp::Gt => return Ok((a > b).into()),
                BinaryOp::Ge => return Ok((a >= b).into()),
                BinaryOp::Eq | BinaryOp::StrictEq => return Ok((a == b).into()),
                BinaryOp::Ne | BinaryOp::StrictNe => return Ok((a != b).into()),
                BinaryOp::In | BinaryOp::InstanceOf => {}
                _ => return Ok(Value::Number(number_op(op, a, b))),
            }
        }
        match op {
            BinaryOp::Add => self.add(left, right),
            BinaryOp::StrictEq => Ok(self.strict_equals(left, right).into()),
            BinaryOp::StrictNe => Ok((!self.strict_equals(left, right)).into()),
            BinaryOp::Eq => Ok(self.loose_equals(left, right)?.into()),
            BinaryOp::Ne => Ok((!self.loose_equals(left, right)?).into()),
            BinaryOp::Lt => Ok((self.compare(left, right, true)? == Some(Ordering::Less)).into()),
            BinaryOp::Gt => Ok((self.compare(left, right, true)? == Some(Ordering::Greater)).into()),
            BinaryOp::Le => {
                Ok(self.compare(left, right, true)?.is_some_and(|o| o != Ordering::Greater).into())
            }
            BinaryOp::Ge => Ok(self.compare(left, right, true)?.is_some_and(|o| o != Ordering::Less).into()),
            BinaryOp::In => {
                let Value::Object(object) = right else {
                    let what = self.describe(right);
                    return self.throw_type(&format!("Cannot use 'in' operator to search in {what}"));
                };
                let key = self.to_property_key(left)?;
                Ok(self.has_property(object, key)?.into())
            }
            BinaryOp::InstanceOf => self.instance_of(left, right),
            _ => self.arithmetic(op, left, right),
        }
    }

    fn instance_of(&mut self, value: Value, target: Value) -> JsResult {
        if !target.is_object() {
            return self.throw_type("Right-hand side of 'instanceof' is not an object");
        }
        let method = self.get_method(target, self.names.sym_has_instance)?;
        if method == Value::Object(self.intrinsics().function_has_instance) {
            return Ok(self.ordinary_has_instance(target, value)?.into());
        }
        if !method.is_undefined() {
            let result = self.call(method, target, &[value])?;
            return Ok(self.to_boolean(result).into());
        }
        if !self.is_callable(target) {
            return self.throw_type("Right-hand side of 'instanceof' is not callable");
        }
        Ok(self.ordinary_has_instance(target, value)?.into())
    }

    pub(crate) fn ordinary_has_instance(&mut self, target: Value, value: Value) -> JsResult<bool> {
        let Value::Object(function) = target else { return Ok(false) };
        if !self.is_callable(target) {
            return Ok(false);
        }
        if let Kind::Bound(bound) = &self.heap[function].kind {
            let target = bound.target.into();
            return Ok(self.instance_of(value, target)? == Value::TRUE);
        }
        let Value::Object(mut object) = value else { return Ok(false) };
        let Value::Object(prototype) = self.get_known(target, self.names.prototype)? else {
            return self.throw_type("Function has non-object prototype in instanceof check");
        };
        while let Some(next) = self.get_prototype_of(object)? {
            self.tick()?;
            if next == prototype {
                return Ok(true);
            }
            object = next;
        }
        Ok(false)
    }

    pub(crate) fn strict_equals(&mut self, left: Value, right: Value) -> bool {
        match (left, right) {
            (Value::String(a), Value::String(b)) => self.heap.equal_strings(a, b),
            (Value::BigInt(a), Value::BigInt(b)) => self.heap[a] == self.heap[b],
            _ => left == right,
        }
    }

    /// Comparisons that need no conversion.
    #[inline(never)]
    pub(crate) fn compare_directly(&mut self, op: BinaryOp, left: Packed, right: Packed) -> Option<bool> {
        let is_equal = match op {
            BinaryOp::StrictEq | BinaryOp::StrictNe => self.strict_equals(left.get(), right.get()),
            BinaryOp::Eq | BinaryOp::Ne => match (left.is_nullish(), right.is_nullish()) {
                (true, true) => true,
                (true, false) => right.as_object().is_some_and(|id| self.heap.is_undetectable(id)),
                (false, true) => left.as_object().is_some_and(|id| self.heap.is_undetectable(id)),
                (false, false) => return None,
            },
            _ => return None,
        };
        Some(is_equal == matches!(op, BinaryOp::Eq | BinaryOp::StrictEq))
    }

    pub(crate) fn same_value_zero(&mut self, left: Value, right: Value) -> bool {
        match (left, right) {
            (Value::Number(a), Value::Number(b)) => a == b || (a.is_nan() && b.is_nan()),
            _ => self.strict_equals(left, right),
        }
    }

    pub(crate) fn same_value(&mut self, left: Value, right: Value) -> bool {
        match (left, right) {
            (Value::Number(a), Value::Number(b)) => {
                (a.is_nan() && b.is_nan()) || (a == b && a.is_sign_negative() == b.is_sign_negative())
            }
            _ => self.strict_equals(left, right),
        }
    }

    pub(crate) fn loose_equals(&mut self, left: Value, right: Value) -> JsResult<bool> {
        let (mut left, mut right) = (left, right);
        loop {
            return Ok(match (left, right) {
                (Value::Undefined | Value::Null, Value::Undefined | Value::Null) => true,
                (Value::Undefined | Value::Null, Value::Object(id))
                | (Value::Object(id), Value::Undefined | Value::Null) => self.heap.is_undetectable(id),
                (Value::Undefined | Value::Null, _) | (_, Value::Undefined | Value::Null) => false,
                (Value::Object(_), Value::Object(_))
                | (Value::Number(_), Value::Number(_))
                | (Value::String(_), Value::String(_))
                | (Value::Bool(_), Value::Bool(_))
                | (Value::Symbol(_), Value::Symbol(_))
                | (Value::BigInt(_), Value::BigInt(_)) => self.strict_equals(left, right),
                (Value::Bool(b), _) => {
                    left = Value::from(i32::from(b));
                    continue;
                }
                (_, Value::Bool(b)) => {
                    right = Value::from(i32::from(b));
                    continue;
                }
                (Value::Object(_), _) => {
                    left = self.to_primitive(left, PreferredType::Default)?;
                    continue;
                }
                (_, Value::Object(_)) => {
                    right = self.to_primitive(right, PreferredType::Default)?;
                    continue;
                }
                (Value::Number(a), Value::String(_)) => a == self.to_number(right)?,
                (Value::String(_), Value::Number(b)) => self.to_number(left)? == b,
                (Value::BigInt(_), Value::Number(_) | Value::String(_))
                | (Value::Number(_) | Value::String(_), Value::BigInt(_)) => {
                    self.compare(left, right, true)? == Some(Ordering::Equal)
                }
                _ => false,
            });
        }
    }

    /// Orders two values, or `None` if one is not a number. `left_first` is
    /// the order in which objects are converted.
    pub(crate) fn compare(
        &mut self,
        left: Value,
        right: Value,
        left_first: bool,
    ) -> JsResult<Option<Ordering>> {
        let (left, right) = if left_first {
            let left = self.to_primitive(left, PreferredType::Number)?;
            (left, self.to_primitive(right, PreferredType::Number)?)
        } else {
            let right = self.to_primitive(right, PreferredType::Number)?;
            (self.to_primitive(left, PreferredType::Number)?, right)
        };
        match (left, right) {
            (Value::String(a), Value::String(b)) => {
                return Ok(Some(self.heap.string(a).cmp(&self.heap.string(b))));
            }
            (Value::BigInt(a), Value::String(b)) => {
                let text = self.heap.string(b).to_string();
                let parsed = crate::numeric::string_to_bigint(&text);
                return Ok(parsed.map(|b| self.heap[a].cmp(&b)));
            }
            (Value::String(a), Value::BigInt(b)) => {
                let text = self.heap.string(a).to_string();
                let parsed = crate::numeric::string_to_bigint(&text);
                return Ok(parsed.map(|a| a.cmp(&self.heap[b])));
            }
            _ => {}
        }
        let left = self.to_numeric(left)?;
        let right = self.to_numeric(right)?;
        Ok(match (left, right) {
            (Numeric::Number(a), Numeric::Number(b)) => a.partial_cmp(&b),
            (Numeric::BigInt(a), Numeric::BigInt(b)) => Some(self.heap[a].cmp(&self.heap[b])),
            (Numeric::BigInt(a), Numeric::Number(b)) => compare_bigint(&self.heap[a], b),
            (Numeric::Number(a), Numeric::BigInt(b)) => {
                compare_bigint(&self.heap[b], a).map(Ordering::reverse)
            }
        })
    }
}

/// Compares exactly, without rounding the BigInt.
fn compare_bigint(big: &BigInt, number: f64) -> Option<Ordering> {
    if number.is_nan() {
        return None;
    }
    if number.is_infinite() {
        return Some(if number > 0.0 { Ordering::Less } else { Ordering::Greater });
    }
    let whole: BigInt = num_traits::FromPrimitive::from_f64(number.trunc())?;
    Some(big.cmp(&whole).then_with(|| {
        let fraction = number.fract();
        0.0.partial_cmp(&fraction).unwrap_or(Ordering::Equal)
    }))
}

pub(crate) fn number_op(op: BinaryOp, a: f64, b: f64) -> f64 {
    match op {
        BinaryOp::Add => a + b,
        BinaryOp::Sub => a - b,
        BinaryOp::Mul => a * b,
        BinaryOp::Div => a / b,
        BinaryOp::Rem => remainder(a, b),
        BinaryOp::Exp => power(a, b),
        BinaryOp::BitAnd => f64::from(to_int32(a) & to_int32(b)),
        BinaryOp::BitOr => f64::from(to_int32(a) | to_int32(b)),
        BinaryOp::BitXor => f64::from(to_int32(a) ^ to_int32(b)),
        BinaryOp::Shl => f64::from(to_int32(a).wrapping_shl(to_int32(b) as u32)),
        BinaryOp::Shr => f64::from(to_int32(a).wrapping_shr(to_int32(b) as u32)),
        BinaryOp::UShr => f64::from((to_int32(a) as u32).wrapping_shr(to_int32(b) as u32)),
        _ => f64::NAN,
    }
}

/// `a % b`. Processors have nothing for this, except for whole numbers.
fn remainder(a: f64, b: f64) -> f64 {
    let (whole_a, whole_b) = (a as u32, b as u32);
    if f64::from(whole_a) == a && f64::from(whole_b) == b && whole_b != 0 && a.is_sign_positive() {
        return f64::from(whole_a % whole_b);
    }
    a % b
}

/// `Number::exponentiate`, which differs from IEEE for 1 to the infinity.
pub(crate) fn power(base: f64, exponent: f64) -> f64 {
    if exponent.is_nan() || (base.abs() == 1.0 && exponent.is_infinite()) {
        return f64::NAN;
    }
    base.powf(exponent)
}

/// Wraps a BigInt to `bits` two's complement bits.
pub(crate) fn wrap_bigint(value: &BigInt, bits: u64, signed: bool) -> BigInt {
    if bits == 0 {
        return BigInt::zero();
    }
    let fits = value.bits() < bits && (signed || value.sign() != Sign::Minus);
    if fits {
        return value.clone();
    }
    let modulus = BigInt::from(1) << bits;
    let mut wrapped = value % &modulus;
    if wrapped.is_negative() {
        wrapped += &modulus;
    }
    if signed && wrapped.bit(bits - 1) {
        wrapped -= modulus;
    }
    wrapped
}
