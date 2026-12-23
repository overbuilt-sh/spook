//! References as bits. Null is zero. Others have a pattern in their upper half
//! that is rare in numbers, as the collector looks for references in slots
//! without knowing what they are.

use super::arena::Arena;
use super::{Contents, Function, Object};
use crate::types::{Heap, TypeTable};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Ref {
    Func(u32),
    /// A structure or an array.
    Object(u32),
    /// The low 31 bits have the number.
    I31(u32),
    /// A value of the host, under a number that the host knows.
    Extern(u32),
    Exception(u32),
}

const PATTERN: u32 = 0x5b7e_d9a0;

impl Ref {
    #[inline(always)]
    pub fn to_bits(self) -> u64 {
        let (kind, index) = match self {
            Self::Func(index) => (1, index),
            Self::Object(index) => (2, index),
            Self::I31(value) => (3, value & 0x7fff_ffff),
            Self::Extern(index) => (4, index),
            Self::Exception(index) => (5, index),
        };
        u64::from(PATTERN | kind) << 32 | u64::from(index)
    }

    /// `None` for null, and numbers.
    #[inline(always)]
    pub fn from_bits(bits: u64) -> Option<Self> {
        let index = bits as u32;
        Some(match ((bits >> 32) as u32) ^ PATTERN {
            1 => Self::Func(index),
            2 => Self::Object(index),
            3 => Self::I31(index),
            4 => Self::Extern(index),
            5 => Self::Exception(index),
            _ => return None,
        })
    }

    /// The function a reference is to.
    #[inline(always)]
    pub fn func(bits: u64) -> Option<u32> {
        if (bits >> 32) as u32 == PATTERN | 1 { Some(bits as u32) } else { None }
    }

    #[inline(always)]
    pub fn object(bits: u64) -> Option<u32> {
        if (bits >> 32) as u32 == PATTERN | 2 { Some(bits as u32) } else { None }
    }

    #[inline(always)]
    pub fn i31(bits: u64) -> Option<u32> {
        if (bits >> 32) as u32 == PATTERN | 3 { Some(bits as u32) } else { None }
    }

    /// `self` is known to be in the hierarchy of the expected type.
    pub(crate) fn is(
        self,
        expected: Heap,
        types: &TypeTable,
        functions: &Arena<Function>,
        objects: &Arena<Object>,
    ) -> bool {
        match expected {
            Heap::Func | Heap::Extern | Heap::Any | Heap::Exn => true,
            Heap::NoFunc | Heap::NoExtern | Heap::None | Heap::NoExn | Heap::Bottom => false,
            Heap::I31 => matches!(self, Self::I31(_)),
            Heap::Eq => matches!(self, Self::I31(_) | Self::Object(_)),
            Heap::Struct | Heap::Array => match self {
                Self::Object(index) => {
                    matches!(objects[index].contents, Contents::Struct(_)) == (expected == Heap::Struct)
                }
                _ => false,
            },
            Heap::Type(expected) => match self {
                Self::Object(index) => types.is_subtype(objects[index].ty, expected),
                Self::Func(index) => types.is_subtype(functions[index].ty, expected),
                _ => false,
            },
        }
    }
}
