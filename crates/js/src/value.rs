use crate::heap::{Atom, BigIntId, Handle, ObjectId, StringId};

/// A JavaScript value. Everything but numbers and constants is a handle into
/// the heap, so values are cheap to copy.
///
/// What is in it always is in the same place, the second half. Otherwise numbers
/// and handles begin in different ones, and a copy cuts through what was written
/// just before, which processors have to wait for.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(u64)]
pub enum Value {
    #[default]
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    String(StringId),
    Symbol(Atom),
    BigInt(BigIntId),
    Object(ObjectId),
    /// Not a language value: an array hole, or a variable before its
    /// declaration. Never visible to scripts or hosts.
    #[doc(hidden)]
    Empty,
}

const _: () = assert!(size_of::<Value>() == 16 && size_of::<Option<Value>>() == 16);

impl Value {
    pub const TRUE: Self = Self::Bool(true);
    pub const FALSE: Self = Self::Bool(false);

    pub fn is_undefined(self) -> bool {
        matches!(self, Self::Undefined)
    }

    /// Undefined or null.
    pub fn is_nullish(self) -> bool {
        matches!(self, Self::Undefined | Self::Null)
    }

    pub fn is_empty(self) -> bool {
        matches!(self, Self::Empty)
    }

    pub fn is_object(self) -> bool {
        matches!(self, Self::Object(_))
    }

    pub fn as_object(self) -> Option<ObjectId> {
        match self {
            Self::Object(id) => Some(id),
            _ => None,
        }
    }

    pub fn as_number(self) -> Option<f64> {
        match self {
            Self::Number(n) => Some(n),
            _ => None,
        }
    }

    pub fn as_bool(self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(b),
            _ => None,
        }
    }

    /// Holes read as undefined.
    pub fn or_undefined(self) -> Self {
        if self.is_empty() { Self::Undefined } else { self }
    }
}

impl From<bool> for Value {
    fn from(b: bool) -> Self {
        Self::Bool(b)
    }
}

impl From<f64> for Value {
    fn from(n: f64) -> Self {
        Self::Number(n)
    }
}

impl From<u32> for Value {
    fn from(n: u32) -> Self {
        Self::Number(f64::from(n))
    }
}

impl From<i32> for Value {
    fn from(n: i32) -> Self {
        Self::Number(f64::from(n))
    }
}

impl From<usize> for Value {
    fn from(n: usize) -> Self {
        Self::Number(n as f64)
    }
}

impl From<ObjectId> for Value {
    fn from(id: ObjectId) -> Self {
        Self::Object(id)
    }
}

impl From<StringId> for Value {
    fn from(id: StringId) -> Self {
        Self::String(id)
    }
}

impl From<Option<ObjectId>> for Value {
    /// `None` is null.
    fn from(id: Option<ObjectId>) -> Self {
        id.map_or(Self::Null, Self::Object)
    }
}

/// A [`Value`] in 8 bytes, which is how the stack and the heap hold most of them.
///
/// Numbers are themselves. Everything else takes the place of numbers that no
/// operation gives: negative NaNs with other bits set.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Packed(u64);

const OBJECT: u64 = 0xFFF9;
const STRING: u64 = 0xFFFA;
const SYMBOL: u64 = 0xFFFB;
const BIGINT: u64 = 0xFFFC;
const CONSTANT: u64 = 0xFFFD;
const TAG_SHIFT: u32 = 48;
/// Everything from here on is not a number.
const TAGGED: u64 = OBJECT << TAG_SHIFT;

impl Packed {
    pub const UNDEFINED: Self = Self(CONSTANT << TAG_SHIFT);
    pub const NULL: Self = Self(CONSTANT << TAG_SHIFT | 1);
    pub const EMPTY: Self = Self(CONSTANT << TAG_SHIFT | 2);
    /// The last bit is the value.
    pub const FALSE: Self = Self(CONSTANT << TAG_SHIFT | 4);
    pub const TRUE: Self = Self(CONSTANT << TAG_SHIFT | 5);

    #[inline(always)]
    pub fn number(n: f64) -> Self {
        let bits = n.to_bits();
        // Scripts can make any NaN with typed arrays.
        Self(if bits < TAGGED { bits } else { f64::NAN.to_bits() })
    }

    #[inline(always)]
    pub fn bool(b: bool) -> Self {
        Self(Self::FALSE.0 | u64::from(b))
    }

    #[inline(always)]
    pub fn object(id: ObjectId) -> Self {
        Self(OBJECT << TAG_SHIFT | id.to_bits())
    }

    #[inline(always)]
    pub fn new(value: Value) -> Self {
        match value {
            Value::Number(n) => Self::number(n),
            Value::Object(id) => Self::object(id),
            Value::String(id) => Self(STRING << TAG_SHIFT | id.to_bits()),
            Value::Symbol(id) => Self(SYMBOL << TAG_SHIFT | id.to_bits()),
            Value::BigInt(id) => Self(BIGINT << TAG_SHIFT | id.to_bits()),
            Value::Undefined => Self::UNDEFINED,
            Value::Null => Self::NULL,
            Value::Empty => Self::EMPTY,
            Value::Bool(b) => Self::bool(b),
        }
    }

    #[inline(always)]
    pub fn get(self) -> Value {
        if let Some(n) = self.as_number() {
            return Value::Number(n);
        }
        match self.0 >> TAG_SHIFT {
            OBJECT => Value::Object(Handle::from_bits(self.0)),
            STRING => Value::String(Handle::from_bits(self.0)),
            SYMBOL => Value::Symbol(Handle::from_bits(self.0)),
            BIGINT => Value::BigInt(Handle::from_bits(self.0)),
            _ => match self {
                Self::UNDEFINED => Value::Undefined,
                Self::NULL => Value::Null,
                Self::FALSE => Value::FALSE,
                Self::TRUE => Value::TRUE,
                _ => Value::Empty,
            },
        }
    }

    #[inline(always)]
    pub fn as_number(self) -> Option<f64> {
        if self.0 < TAGGED { Some(f64::from_bits(self.0)) } else { None }
    }

    /// The number, if it can be the index of an element.
    #[inline(always)]
    pub fn as_index(self) -> Option<u32> {
        let n = self.as_number()?;
        let index = n as u32;
        (f64::from(index) == n).then_some(index)
    }

    /// Strings and BigInts can be equal without being the same.
    #[inline(always)]
    pub fn may_equal_another(self) -> bool {
        matches!(self.0 >> TAG_SHIFT, STRING | BIGINT)
    }

    #[inline(always)]
    pub fn as_object(self) -> Option<ObjectId> {
        if self.0 >> TAG_SHIFT == OBJECT { Some(Handle::from_bits(self.0)) } else { None }
    }

    #[inline(always)]
    pub fn is_empty(self) -> bool {
        self == Self::EMPTY
    }

    #[inline(always)]
    pub fn is_undefined(self) -> bool {
        self == Self::UNDEFINED
    }

    /// Objects, strings, symbols and BigInts, which the collector has to see.
    #[inline(always)]
    pub fn is_in_heap(self) -> bool {
        (OBJECT..CONSTANT).contains(&(self.0 >> TAG_SHIFT))
    }

    /// Undefined or null.
    #[inline(always)]
    pub fn is_nullish(self) -> bool {
        self.0 | 1 == Self::NULL.0
    }

    /// Holes read as undefined.
    pub fn or_undefined(self) -> Self {
        if self.is_empty() { Self::UNDEFINED } else { self }
    }
}

impl Default for Packed {
    fn default() -> Self {
        Self::UNDEFINED
    }
}

impl std::fmt::Debug for Packed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.get().fmt(f)
    }
}

impl From<Value> for Packed {
    #[inline(always)]
    fn from(value: Value) -> Self {
        Self::new(value)
    }
}

impl From<Packed> for Value {
    #[inline(always)]
    fn from(value: Packed) -> Self {
        value.get()
    }
}

/// Packs a list, such as the elements of a new array.
pub fn pack(values: &[Value]) -> Vec<Packed> {
    values.iter().map(|v| Packed::new(*v)).collect()
}

pub fn unpack(values: &[Packed]) -> Vec<Value> {
    values.iter().map(|v| v.get()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packing_keeps_values() {
        let constants = [Value::Undefined, Value::Null, Value::TRUE, Value::FALSE, Value::Empty];
        let numbers = [0.0, -0.0, 1.5, -1e300, f64::INFINITY, f64::NEG_INFINITY, f64::MIN_POSITIVE];
        for value in constants.into_iter().chain(numbers.map(Value::Number)) {
            assert_eq!(Packed::new(value).get(), value);
        }
        assert!((1.0 / Packed::number(-0.0).as_number().unwrap()).is_sign_negative());
        for bits in [0x7FF8 << 48, 0xFFF8 << 48, 0xFFFF << 48 | 7, OBJECT << 48 | 1 << 32, u64::MAX] {
            assert!(Packed::number(f64::from_bits(bits)).as_number().is_some_and(f64::is_nan));
        }
        let object = ObjectId::DANGLING;
        assert_eq!(Packed::object(object).as_object(), Some(object));
        assert!(Packed::NULL.is_nullish() && Packed::UNDEFINED.is_nullish());
        assert!(Packed::object(object).is_in_heap() && !Packed::NULL.is_in_heap());
        assert!(!Packed::number(f64::NAN).is_in_heap() && !Packed::number(f64::NEG_INFINITY).is_in_heap());
        assert!(!Packed::EMPTY.is_nullish() && !Packed::FALSE.is_nullish());
    }
}
