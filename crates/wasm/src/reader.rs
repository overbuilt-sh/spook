//! Reading the binary format:
//! <https://webassembly.github.io/spec/core/binary/values.html>

use std::fmt;

use crate::types::{Heap, RefType, TypeId, ValType};

/// Why some bytes are not a module: they are malformed, invalid, or need more
/// than the engine allows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompileError {
    pub message: String,
    /// Where in the bytes the problem is.
    pub offset: usize,
}

impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} @+{}", self.message, self.offset)
    }
}

impl std::error::Error for CompileError {}

pub type Result<T, E = CompileError> = std::result::Result<T, E>;

#[derive(Clone, Debug)]
pub struct Reader<'a> {
    bytes: &'a [u8],
    position: usize,
    /// Where `bytes` are in the module.
    base: usize,
    /// Whether there was a type that only came with `exnref`.
    pub has_exn: bool,
}

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8], base: usize) -> Self {
        Self { bytes, position: 0, base, has_exn: false }
    }

    pub fn offset(&self) -> usize {
        self.base + self.position
    }

    pub fn is_at_end(&self) -> bool {
        self.position >= self.bytes.len()
    }

    pub fn remaining(&self) -> usize {
        self.bytes.len() - self.position
    }

    #[cold]
    pub fn fail<T>(&self, message: impl Into<String>) -> Result<T> {
        Err(CompileError { message: message.into(), offset: self.offset() })
    }

    #[inline]
    pub fn byte(&mut self) -> Result<u8> {
        match self.bytes.get(self.position) {
            Some(byte) => {
                self.position += 1;
                Ok(*byte)
            }
            None => self.fail("unexpected end"),
        }
    }

    pub fn peek(&self) -> Option<u8> {
        self.bytes.get(self.position).copied()
    }

    pub fn take(&mut self, count: usize) -> Result<&'a [u8]> {
        match self.bytes.get(self.position..).and_then(|rest| rest.get(..count)) {
            Some(bytes) => {
                self.position += count;
                Ok(bytes)
            }
            None => self.fail("unexpected end"),
        }
    }

    pub fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let bytes = self.take(N)?;
        bytes.try_into().or_else(|_| self.fail("unexpected end"))
    }

    /// The next bytes as something to read on its own.
    pub fn part(&mut self, count: usize) -> Result<Reader<'a>> {
        let base = self.offset();
        Ok(Reader::new(self.take(count)?, base))
    }

    #[inline]
    pub fn u32(&mut self) -> Result<u32> {
        match self.bytes.get(self.position) {
            Some(byte) if *byte < 0x80 => {
                self.position += 1;
                Ok(u32::from(*byte))
            }
            _ => Ok(self.unsigned(32)? as u32),
        }
    }

    pub fn u64(&mut self) -> Result<u64> {
        self.unsigned(64)
    }

    fn unsigned(&mut self, bits: u32) -> Result<u64> {
        let mut value = 0;
        let mut shift = 0;
        loop {
            let byte = self.byte()?;
            let left = bits - shift;
            if left < 7 && byte & 0x7f >> left << left != 0 {
                let too_long = byte & 0x80 != 0;
                return self.fail(if too_long {
                    "integer representation too long"
                } else {
                    "integer too large"
                });
            }
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
            shift += 7;
            if shift >= bits {
                return self.fail("integer representation too long");
            }
        }
    }

    pub fn i32(&mut self) -> Result<i32> {
        Ok(self.signed(32)? as i32)
    }

    pub fn i64(&mut self) -> Result<i64> {
        self.signed(64)
    }

    fn signed(&mut self, bits: u32) -> Result<i64> {
        let mut value = 0;
        let mut shift = 0;
        loop {
            let byte = self.byte()?;
            value |= i64::from(byte & 0x7f) << shift;
            let left = bits - shift;
            if left < 7 {
                if byte & 0x80 != 0 {
                    return self.fail("integer representation too long");
                }
                // The bits beyond the last have to repeat the sign.
                let extra = (byte << 1).cast_signed() >> left;
                if extra != 0 && extra != -1 {
                    return self.fail("integer too large");
                }
            }
            shift += 7;
            if byte & 0x80 == 0 {
                let unused = 64 - shift.min(64);
                return Ok(value << unused >> unused);
            }
        }
    }

    /// The number of items in a list, each of which takes a byte or more.
    pub fn count(&mut self, limit: usize, what: &str) -> Result<usize> {
        let count = self.u32()? as usize;
        if count > limit {
            return self.fail(format!("{count} {what} are more than the limit of {limit}"));
        }
        if count > self.remaining() {
            return self.fail("unexpected end");
        }
        Ok(count)
    }

    pub fn name(&mut self) -> Result<&'a str> {
        let length = self.u32()? as usize;
        let bytes = self.take(length)?;
        std::str::from_utf8(bytes).or_else(|_| self.fail("malformed UTF-8 encoding"))
    }

    // Types. References to definitions go through `types`, from index to number.

    pub fn heap(&mut self, types: &dyn Fn(u32) -> Option<TypeId>) -> Result<Heap> {
        if let Some(heap) = self.peek().and_then(abstract_heap) {
            self.position += 1;
            self.has_exn |= matches!(heap, Heap::Exn | Heap::NoExn);
            return Ok(heap);
        }
        let index = self.signed(33)?;
        let Ok(index) = u32::try_from(index) else { return self.fail("malformed heap type") };
        match types(index) {
            Some(id) => Ok(Heap::Type(id)),
            None => self.fail(format!("unknown type {index}")),
        }
    }

    pub fn reference(&mut self, types: &dyn Fn(u32) -> Option<TypeId>) -> Result<RefType> {
        match self.value(types)? {
            ValType::Ref(ty) => Ok(ty),
            _ => self.fail("malformed reference type"),
        }
    }

    pub fn value(&mut self, types: &dyn Fn(u32) -> Option<TypeId>) -> Result<ValType> {
        let byte = self.byte()?;
        Ok(match byte {
            0x7f => ValType::I32,
            0x7e => ValType::I64,
            0x7d => ValType::F32,
            0x7c => ValType::F64,
            0x7b => ValType::V128,
            0x63 | 0x64 => ValType::Ref(RefType { nullable: byte == 0x63, heap: self.heap(types)? }),
            _ => match abstract_heap(byte) {
                Some(heap) => {
                    self.has_exn |= matches!(heap, Heap::Exn | Heap::NoExn);
                    ValType::Ref(RefType { nullable: true, heap })
                }
                None => return self.fail(format!("malformed value type 0x{byte:x}")),
            },
        })
    }

    /// The index of a block's type, which may be anything that fits 33 bits.
    pub fn block_index(&mut self) -> Result<u32> {
        let index = self.signed(33)?;
        u32::try_from(index).or_else(|_| self.fail("malformed block type"))
    }
}

fn abstract_heap(byte: u8) -> Option<Heap> {
    Some(match byte {
        0x69 => Heap::Exn,
        0x6a => Heap::Array,
        0x6b => Heap::Struct,
        0x6c => Heap::I31,
        0x6d => Heap::Eq,
        0x6e => Heap::Any,
        0x6f => Heap::Extern,
        0x70 => Heap::Func,
        0x71 => Heap::None,
        0x72 => Heap::NoExtern,
        0x73 => Heap::NoFunc,
        0x74 => Heap::NoExn,
        _ => return None,
    })
}
