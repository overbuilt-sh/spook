//! Making, filling and copying arrays.

use super::{Shared, Store, Trap};
use crate::code::{Code, Op};
use crate::store::{Contents, Object, Ref};

/// An element of `size` bytes.
#[inline(always)]
pub fn element(bytes: &[u8], index: u32, size: u16) -> Result<u128, Trap> {
    let index = index as usize;
    let value = match size {
        1 => bytes.get(index).map(|byte| u128::from(*byte)),
        2 => bytes.as_chunks().0.get(index).map(|b| u128::from(u16::from_le_bytes(*b))),
        4 => bytes.as_chunks().0.get(index).map(|b| u128::from(u32::from_le_bytes(*b))),
        8 => bytes.as_chunks().0.get(index).map(|b| u128::from(u64::from_le_bytes(*b))),
        _ => bytes.as_chunks().0.get(index).map(|b| u128::from_le_bytes(*b)),
    };
    value.ok_or(Trap::OutOfBoundsArray)
}

#[inline(always)]
pub fn set_element(bytes: &mut [u8], index: u32, size: u16, value: u128) -> Result<(), Trap> {
    let index = index as usize;
    let element: Option<()> = match size {
        1 => bytes.get_mut(index).map(|byte| *byte = value as u8),
        2 => bytes.as_chunks_mut().0.get_mut(index).map(|b| *b = (value as u16).to_le_bytes()),
        4 => bytes.as_chunks_mut().0.get_mut(index).map(|b| *b = (value as u32).to_le_bytes()),
        8 => bytes.as_chunks_mut().0.get_mut(index).map(|b| *b = (value as u64).to_le_bytes()),
        _ => bytes.as_chunks_mut().0.get_mut(index).map(|b| *b = value.to_le_bytes()),
    };
    element.ok_or(Trap::OutOfBoundsArray)
}

fn fill(bytes: &mut [u8], size: usize, value: u128) {
    let value = value.to_le_bytes();
    if value[..size].iter().all(|byte| *byte == value[0]) {
        bytes.fill(value[0]);
    } else {
        bytes.chunks_exact_mut(size).for_each(|element| element.copy_from_slice(&value[..size]));
    }
}

/// The bytes of `count` elements from an index on.
fn range(
    length: usize,
    index: u32,
    count: u32,
    size: usize,
    trap: Trap,
) -> Result<std::ops::Range<usize>, Trap> {
    let (start, end) = (index as usize * size, (index as usize + count as usize) * size);
    if end <= length { Ok(start..end) } else { Err(trap) }
}

impl Store {
    fn wide_slot(&self, slot: u16, size: usize) -> u128 {
        let low = u128::from(self.slot(slot));
        if size == 16 { low | u128::from(self.slot(slot.wrapping_add(1))) << 64 } else { low }
    }

    fn array_bytes(&mut self, bits: u64) -> Result<&mut [u8], Trap> {
        match Ref::object(bits).and_then(|index| self.objects.get_mut(index)) {
            Some(Object { contents: Contents::Array { bytes, .. }, .. }) => Ok(bytes),
            _ => Err(Trap::NullArrayReference),
        }
    }

    pub(super) fn array(&mut self, instance: &Shared, op: Op) -> Result<(), Trap> {
        match op.code {
            Code::ArrayFill => {
                let extra = self.extra(instance);
                let size = usize::from(extra.a);
                let value = self.wide_slot(op.c, size);
                let (array, index) = (self.slot(op.a), self.slot(op.b) as u32);
                let count = self.slot(extra.b) as u32;
                let bytes = self.array_bytes(array)?;
                let range = range(bytes.len(), index, count, size, Trap::OutOfBoundsArray)?;
                fill(&mut bytes[range], size, value);
                Ok(())
            }
            Code::ArrayCopy => {
                let extra = self.extra(instance);
                let size = usize::from(extra.a);
                let count = self.slot(extra.b) as u32;
                let (to, from) = (self.slot(op.a), self.slot(op.c));
                let (to_index, from_index) = (self.slot(op.b) as u32, self.slot(extra.c) as u32);
                let length = self.array_bytes(to)?.len();
                let to_range = range(length, to_index, count, size, Trap::OutOfBoundsArray);
                let source = self.array_bytes(from)?;
                let to_range = to_range?;
                let from_range = range(source.len(), from_index, count, size, Trap::OutOfBoundsArray)?;
                if to == from {
                    source.copy_within(from_range, to_range.start);
                } else {
                    // One of the two leaves its place for as long as it takes.
                    let source = std::mem::take(self.array_box(from)?);
                    self.array_bytes(to)?[to_range].copy_from_slice(&source[from_range]);
                    *self.array_box(from)? = source;
                }
                Ok(())
            }
            Code::ArrayInitData | Code::ArrayInitElem => {
                let (extra, segment) = (self.extra(instance), self.extra(instance).bits() as u32);
                let size = usize::from(extra.a);
                let count = self.slot(extra.b) as u32;
                let (array, index, offset) =
                    (self.slot(op.a), self.slot(op.b) as u32, self.slot(op.c) as u32);
                let bytes = self.array_bytes(array)?;
                let target = range(bytes.len(), index, count, size, Trap::OutOfBoundsArray)?;
                segment_bytes(
                    instance,
                    op.code == Code::ArrayInitData,
                    segment,
                    offset,
                    count,
                    size,
                    |source| {
                        bytes[target].copy_from_slice(source);
                    },
                )
            }
            _ => self.new_array(instance, op),
        }
    }

    fn array_box(&mut self, bits: u64) -> Result<&mut Box<[u8]>, Trap> {
        match Ref::object(bits).and_then(|index| self.objects.get_mut(index)) {
            Some(Object { contents: Contents::Array { bytes, .. }, .. }) => Ok(bytes),
            _ => Err(Trap::NullArrayReference),
        }
    }

    fn new_array(&mut self, instance: &Shared, op: Op) -> Result<(), Trap> {
        let ty = instance.types[self.extra(instance).bits() as usize];
        let field = self.types.array(ty).ok_or(Trap::CastFailure)?;
        let size = field.storage.size();
        let bytes = match op.code {
            Code::ArrayNew | Code::ArrayNewDefault => {
                let count = self.slot(if op.code == Code::ArrayNew { op.c } else { op.b }) as u32;
                let mut bytes = Contents::new_array(size, count)?;
                if op.code == Code::ArrayNew {
                    let value = self.wide_slot(op.b, size);
                    if value != 0 {
                        fill(&mut bytes, size, value);
                    }
                }
                bytes
            }
            Code::ArrayNewFixed => {
                let mut bytes = Contents::new_array(size, u32::from(op.c))?;
                let mut slot = op.b;
                for element in bytes.chunks_exact_mut(size) {
                    let value = self.wide_slot(slot, size);
                    element.copy_from_slice(&value.to_le_bytes()[..size]);
                    slot = slot.wrapping_add(if size == 16 { 2 } else { 1 });
                }
                bytes
            }
            _ => {
                let segment = self.extra(instance).bits() as u32;
                let (offset, count) = (self.slot(op.b) as u32, self.slot(op.c) as u32);
                let mut bytes = Vec::new();
                let has_data = op.code == Code::ArrayNewData;
                segment_bytes(instance, has_data, segment, offset, count, size, |source| {
                    bytes = source.to_vec();
                })?;
                bytes
            }
        };
        let contents = Contents::Array { bytes: bytes.into(), size: size as u8 };
        let object = self.new_object(ty, contents);
        self.set_slot(op.a, object);
        Ok(())
    }
}

/// Calls `with` with a part of a segment as the bytes of array elements.
fn segment_bytes(
    instance: &Shared,
    has_data: bool,
    segment: u32,
    offset: u32,
    count: u32,
    size: usize,
    with: impl FnOnce(&[u8]),
) -> Result<(), Trap> {
    if has_data {
        let data = instance.data(segment);
        let end = u64::from(offset) + u64::from(count) * size as u64;
        if end > data.len() as u64 {
            return Err(Trap::OutOfBoundsMemory);
        }
        with(&data[offset as usize..end as usize]);
        return Ok(());
    }
    let elements = instance.elements.borrow();
    let items = &elements[segment as usize];
    let range = range(items.len(), offset, count, 1, Trap::OutOfBoundsTable)?;
    let bytes: Vec<u8> = items[range].iter().flat_map(|bits| bits.to_le_bytes()).collect();
    with(&bytes);
    Ok(())
}
