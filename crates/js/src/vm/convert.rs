//! Type conversions.

use num_bigint::BigInt;

use super::*;
use crate::heap::{PropertyKey, StringId};
use crate::numeric;

pub(crate) enum Numeric {
    Number(f64),
    BigInt(crate::heap::BigIntId),
}

impl Vm {
    #[inline]
    pub fn to_boolean(&self, value: Value) -> bool {
        match value {
            Value::Bool(b) => b,
            Value::Undefined | Value::Null | Value::Empty => false,
            Value::Number(n) => n != 0.0 && !n.is_nan(),
            Value::String(s) => self.heap.string_len(s) > 0,
            Value::BigInt(b) => self.heap[b] != BigInt::ZERO,
            Value::Symbol(_) => true,
            Value::Object(id) => !self.heap.is_undetectable(id),
        }
    }

    pub(crate) fn to_primitive(&mut self, value: Value, preferred: PreferredType) -> JsResult {
        let Value::Object(object) = value else { return Ok(value) };
        let method = self.get_method(value, self.names.sym_to_primitive)?;
        if !method.is_undefined() {
            let hint = self.new_string(match preferred {
                PreferredType::Default => "default",
                PreferredType::Number => "number",
                PreferredType::String => "string",
            });
            let result = self.call(method, value, &[hint])?;
            if result.is_object() {
                return self.throw_type("Cannot convert object to primitive value");
            }
            return Ok(result);
        }
        self.ordinary_to_primitive(object, preferred)
    }

    pub(crate) fn ordinary_to_primitive(&mut self, object: ObjectId, preferred: PreferredType) -> JsResult {
        let (first, second) = (self.names.value_of, self.names.to_string);
        let order = if preferred == PreferredType::String { [second, first] } else { [first, second] };
        for name in order {
            let method = self.get(object, name)?;
            if self.is_callable(method) {
                let result = self.call(method, object.into(), &[])?;
                if !result.is_object() {
                    return Ok(result);
                }
            }
        }
        self.throw_type("Cannot convert object to primitive value")
    }

    pub(crate) fn to_numeric(&mut self, value: Value) -> JsResult<Numeric> {
        match self.to_primitive(value, PreferredType::Number)? {
            Value::BigInt(b) => Ok(Numeric::BigInt(b)),
            primitive => Ok(Numeric::Number(self.to_number(primitive)?)),
        }
    }

    pub fn to_number(&mut self, value: Value) -> JsResult<f64> {
        Ok(match value {
            Value::Number(n) => n,
            Value::Undefined | Value::Empty => f64::NAN,
            Value::Null => 0.0,
            Value::Bool(b) => f64::from(u8::from(b)),
            Value::String(s) => {
                let s = self.heap.string(s);
                numeric::string_to_number(&s.to_string())
            }
            Value::Symbol(_) => return self.throw_type("Cannot convert a Symbol value to a number"),
            Value::BigInt(_) => return self.throw_type("Cannot convert a BigInt value to a number"),
            Value::Object(_) => {
                let primitive = self.to_primitive(value, PreferredType::Number)?;
                return self.to_number(primitive);
            }
        })
    }

    /// `ToIntegerOrInfinity`
    pub fn to_integer(&mut self, value: Value) -> JsResult<f64> {
        let n = self.to_number(value)?;
        let whole = n as i32;
        if f64::from(whole) == n {
            return Ok(f64::from(whole));
        }
        // Adding zero turns -0 into 0.
        Ok(if n.is_nan() { 0.0 } else { n.trunc() + 0.0 })
    }

    pub fn to_int32(&mut self, value: Value) -> JsResult<i32> {
        Ok(numeric::to_int32(self.to_number(value)?))
    }

    pub fn to_uint32(&mut self, value: Value) -> JsResult<u32> {
        Ok(self.to_int32(value)? as u32)
    }

    /// `ToLength`
    pub(crate) fn to_length(&mut self, value: Value) -> JsResult<f64> {
        Ok(self.to_integer(value)?.clamp(0.0, 9_007_199_254_740_991.0))
    }

    /// `ToIndex`
    pub fn to_index(&mut self, value: Value) -> JsResult<usize> {
        let n = self.to_integer(value)?;
        if !(0.0..=9_007_199_254_740_991.0).contains(&n) {
            return self.throw_range("Invalid index or length");
        }
        Ok(n as usize)
    }

    /// Resolves a relative position argument against a length: negative counts from the end.
    pub(crate) fn relative_index(&mut self, value: Value, length: f64, default: f64) -> JsResult<f64> {
        if value.is_undefined() {
            return Ok(default);
        }
        let n = self.to_integer(value)?;
        Ok(if n < 0.0 { (length + n).max(0.0) } else { n.min(length) })
    }

    pub(crate) fn to_string_id(&mut self, value: Value) -> JsResult<StringId> {
        let text = match value {
            Value::String(s) => return Ok(s),
            Value::Number(n) => {
                let digit = n as u8;
                if digit < 10 && f64::from(digit) == n {
                    return Ok(self.heap.unit_string(u16::from(b'0' + digit)));
                }
                numeric::number_to_string(n)
            }
            Value::Undefined | Value::Empty => "undefined".to_owned(),
            Value::Null => "null".to_owned(),
            Value::Bool(b) => b.to_string(),
            Value::BigInt(b) => self.heap[b].to_string(),
            Value::Symbol(_) => return self.throw_type("Cannot convert a Symbol value to a string"),
            Value::Object(_) => {
                let primitive = self.to_primitive(value, PreferredType::String)?;
                return self.to_string_id(primitive);
            }
        };
        Ok(self.heap.new_string(JsString::from(text.as_str())))
    }

    /// `ToString`
    pub fn to_js_string(&mut self, value: Value) -> JsResult<JsString> {
        let id = self.to_string_id(value)?;
        Ok(self.heap.string(id))
    }

    #[inline]
    pub fn to_property_key(&mut self, value: Value) -> JsResult<PropertyKey> {
        match value {
            Value::Number(n) => {
                let index = n as u32;
                if f64::from(index) == n && index != u32::MAX {
                    return Ok(PropertyKey::Index(index));
                }
            }
            Value::String(s) => return Ok(self.heap.string_key(s)),
            Value::Symbol(atom) => return Ok(PropertyKey::Atom(atom)),
            _ => {}
        }
        let primitive = self.to_primitive(value, PreferredType::String)?;
        if let Value::Symbol(atom) = primitive {
            return Ok(PropertyKey::Atom(atom));
        }
        let string = self.to_string_id(primitive)?;
        Ok(self.heap.string_key(string))
    }

    pub fn to_object(&mut self, value: Value) -> JsResult<ObjectId> {
        let (prototype, kind) = match value {
            Value::Object(id) => return Ok(id),
            Value::Undefined | Value::Null | Value::Empty => {
                return self.throw_type("Cannot convert undefined or null to object");
            }
            Value::Bool(b) => (self.intrinsics().boolean_prototype, Kind::Boolean(b)),
            Value::Number(n) => (self.intrinsics().number_prototype, Kind::Number(n)),
            Value::String(s) => (self.intrinsics().string_prototype, Kind::String(s)),
            Value::Symbol(s) => (self.intrinsics().symbol_prototype, Kind::Symbol(s)),
            Value::BigInt(b) => (self.intrinsics().bigint_prototype, Kind::BigInt(b)),
        };
        Ok(self.heap.new_object(Some(prototype), kind))
    }

    pub(crate) fn to_bigint(&mut self, value: Value) -> JsResult<BigInt> {
        match self.to_primitive(value, PreferredType::Number)? {
            Value::BigInt(b) => Ok(self.heap[b].clone()),
            Value::Bool(b) => Ok(BigInt::from(u8::from(b))),
            Value::String(s) => {
                let text = self.heap.string(s).to_string();
                match numeric::string_to_bigint(&text) {
                    Some(value) => Ok(value),
                    None => self.throw(ErrorKind::Syntax, "Cannot convert string to a BigInt"),
                }
            }
            _ => self.throw_type("Cannot convert value to a BigInt"),
        }
    }

    pub(crate) fn typeof_value(&self, value: Value) -> crate::heap::Atom {
        let names = &self.names;
        match value {
            Value::Undefined | Value::Empty => names.undefined,
            Value::Null => names.object,
            Value::Bool(_) => names.boolean,
            Value::Number(_) => names.number,
            Value::String(_) => names.string,
            Value::Symbol(_) => names.symbol,
            Value::BigInt(_) => names.bigint,
            Value::Object(id) if self.heap.is_undetectable(id) => names.undefined,
            Value::Object(id) if self.heap[id].is_callable() => names.function,
            Value::Object(_) => names.object,
        }
    }
}
