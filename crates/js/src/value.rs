use crate::heap::{Atom, BigIntId, ObjectId, StringId};

/// A JavaScript value. Everything but numbers and constants is a handle into
/// the heap, so values are cheap to copy.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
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
