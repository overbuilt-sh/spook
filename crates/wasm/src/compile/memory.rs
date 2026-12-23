//! Memories, tables and their segments.

use super::*;
use crate::types::{MemoryType, TableType};

/// The most that fits an extra word. No memory is that large.
const MOST_OFFSET: u64 = (1 << 48) - 1;

/// Where in memory an instruction reads or writes.
#[derive(Clone, Copy, Debug)]
pub struct Place {
    pub memory: u32,
    pub offset: u64,
    pub address: ValType,
}

fn address_type(is_64: bool) -> ValType {
    if is_64 { ValType::I64 } else { ValType::I32 }
}

impl Compiler<'_> {
    pub fn memory(&self, index: u32) -> Result<MemoryType> {
        match self.module.memories.get(index as usize) {
            Some(ty) => Ok(*ty),
            None => self.fail(format!("unknown memory {index}")),
        }
    }

    pub fn table(&self, index: u32) -> Result<TableType> {
        match self.module.tables.get(index as usize) {
            Some(ty) => Ok(*ty),
            None => self.fail(format!("unknown table {index}")),
        }
    }

    /// Reads alignment, memory and offset. Atomic operations need exactly the
    /// alignment of their size.
    pub fn memory_place(&mut self, size: u32, is_atomic: bool) -> Result<Place> {
        let mut align = self.reader.u32()?;
        let mut memory = 0;
        if align & 0x40 != 0 {
            align &= !0x40;
            memory = self.reader.u32()?;
        }
        if align >= 0x40 {
            return self.fail("malformed memop flags");
        }
        let is_64 = self.memory(memory)?.is_64;
        let offset = self.reader.u64()?;
        if !is_64 && offset > u64::from(u32::MAX) {
            return self.fail("offset out of range");
        }
        let natural = size.trailing_zeros();
        if align > natural {
            return self.fail("alignment must not be larger than natural");
        }
        if is_atomic && align != natural {
            return self.fail("atomic alignment must be natural");
        }
        Ok(Place { memory, offset: offset.min(MOST_OFFSET), address: address_type(is_64) })
    }

    /// Goes before an operation on another memory than the first.
    pub fn choose_memory(&mut self, memory: u32) {
        if memory != 0 {
            self.emit(Code::InMemory, memory as u16, 0, 0);
        }
    }

    pub fn memory_access(&mut self, opcode: u8) -> Result<()> {
        let Some((near, far, ty, size)) = numeric::memory(opcode) else {
            return self.fail(format!("illegal opcode 0x{opcode:x}"));
        };
        let place = self.memory_place(size, false)?;
        self.access(near, far, ty, place, opcode >= 0x36)
    }

    pub fn access(&mut self, near: Code, far: Code, ty: ValType, place: Place, is_store: bool) -> Result<()> {
        let value = if is_store { Some(self.pop_expect(ty)?) } else { None };
        let address = self.pop_slot(place.address)?;
        let value = value.map(|value| self.read(value));
        self.choose_memory(place.memory);
        let is_near = place.offset <= u64::from(u16::MAX);
        let (code, offset) = if is_near { (near, place.offset as u16) } else { (far, 0) };
        match value {
            Some(value) => self.emit(code, value, address, offset),
            None => {
                let dst = self.push(ty);
                self.emit_value(Op::new(code, dst, address, offset));
            }
        }
        if !is_near {
            self.extra(Op::extra(place.offset));
        }
        Ok(())
    }

    pub fn memory_size(&mut self, opcode: u8) -> Result<()> {
        let index = self.reader.u32()?;
        let address = address_type(self.memory(index)?.is_64);
        self.size_or_grow(opcode == 0x3f, index, address, Code::MemorySize, Code::MemoryGrow, None)
    }

    fn size_or_grow(
        &mut self,
        is_size: bool,
        index: u32,
        address: ValType,
        size: Code,
        grow: Code,
        element: Option<ValType>,
    ) -> Result<()> {
        if is_size {
            let dst = self.push(address);
            self.emit_value(Op::wide(size, dst, index));
            return Ok(());
        }
        let delta = self.pop_slot(address)?;
        let value = match element {
            Some(ty) => self.pop_slot(ty)?,
            None => 0,
        };
        let dst = self.push(address);
        self.emit_value(Op::new(grow, dst, delta, value));
        self.extra(Op::extra(u64::from(index)));
        Ok(())
    }

    /// Adds an operation with three operands that says what it is for in extra
    /// words.
    fn bulk(&mut self, code: Code, types: [ValType; 3], indices: &[u32]) -> Result<()> {
        let [a, b, c] = types;
        let c = self.pop_slot(c)?;
        let b = self.pop_slot(b)?;
        let a = self.pop_slot(a)?;
        self.emit(code, a, b, c);
        for index in indices {
            self.extra(Op::extra(u64::from(*index)));
        }
        Ok(())
    }

    fn data(&mut self) -> Result<u32> {
        let index = self.reader.u32()?;
        match self.module.data_count {
            None => self.fail("data count section required"),
            Some(count) if index >= count => self.fail(format!("unknown data segment {index}")),
            Some(_) => Ok(index),
        }
    }

    fn elements(&mut self) -> Result<(u32, ValType)> {
        let index = self.reader.u32()?;
        match self.module.elements.get(index as usize) {
            Some(elements) => Ok((index, ValType::Ref(elements.ty))),
            None => self.fail(format!("unknown elem segment {index}")),
        }
    }

    pub fn data_segment(&mut self) -> Result<u32> {
        self.data()
    }

    pub fn element_segment(&mut self) -> Result<(u32, ValType)> {
        self.elements()
    }

    pub fn bulk_memory(&mut self, opcode: u32) -> Result<()> {
        const I32: ValType = ValType::I32;
        match opcode {
            8 => {
                let data = self.data()?;
                let memory = self.reader.u32()?;
                let address = address_type(self.memory(memory)?.is_64);
                self.bulk(Code::MemoryInit, [address, I32, I32], &[memory, data])
            }
            9 => {
                let data = self.data()?;
                self.emit_op(Op::wide(Code::DataDrop, 0, data));
                Ok(())
            }
            10 => {
                let (to, from) = (self.reader.u32()?, self.reader.u32()?);
                let (to_64, from_64) = (self.memory(to)?.is_64, self.memory(from)?.is_64);
                let types = [address_type(to_64), address_type(from_64), address_type(to_64 && from_64)];
                self.bulk(Code::MemoryCopy, types, &[to, from])
            }
            _ => {
                let memory = self.reader.u32()?;
                let address = address_type(self.memory(memory)?.is_64);
                self.bulk(Code::MemoryFill, [address, I32, address], &[memory])
            }
        }
    }

    pub fn table_access(&mut self, opcode: u8) -> Result<()> {
        let index = self.reader.u32()?;
        let ty = self.table(index)?;
        let element = ValType::Ref(ty.element);
        if opcode == 0x25 {
            let at = self.pop_slot(address_type(ty.is_64))?;
            let dst = self.push(element);
            self.emit_value(Op::new(Code::TableGet, dst, at, 0));
        } else {
            let value = self.pop_slot(element)?;
            let at = self.pop_slot(address_type(ty.is_64))?;
            self.emit(Code::TableSet, value, at, 0);
        }
        self.extra(Op::extra(u64::from(index)));
        Ok(())
    }

    pub fn bulk_table(&mut self, opcode: u32) -> Result<()> {
        const I32: ValType = ValType::I32;
        match opcode {
            12 => {
                let (elements, element) = self.elements()?;
                let table = self.reader.u32()?;
                let ty = self.table(table)?;
                self.check(element, ValType::Ref(ty.element))?;
                self.bulk(Code::TableInit, [address_type(ty.is_64), I32, I32], &[table, elements])
            }
            13 => {
                let (elements, _) = self.elements()?;
                self.emit_op(Op::wide(Code::ElemDrop, 0, elements));
                Ok(())
            }
            14 => {
                let (to, from) = (self.reader.u32()?, self.reader.u32()?);
                let (to_ty, from_ty) = (self.table(to)?, self.table(from)?);
                self.check(ValType::Ref(from_ty.element), ValType::Ref(to_ty.element))?;
                let count = address_type(to_ty.is_64 && from_ty.is_64);
                let types = [address_type(to_ty.is_64), address_type(from_ty.is_64), count];
                self.bulk(Code::TableCopy, types, &[to, from])
            }
            15 | 16 => {
                let table = self.reader.u32()?;
                let ty = self.table(table)?;
                let (address, element) = (address_type(ty.is_64), ValType::Ref(ty.element));
                self.size_or_grow(
                    opcode == 16,
                    table,
                    address,
                    Code::TableSize,
                    Code::TableGrow,
                    Some(element),
                )
            }
            _ => {
                let table = self.reader.u32()?;
                let ty = self.table(table)?;
                let address = address_type(ty.is_64);
                self.bulk(Code::TableFill, [address, ValType::Ref(ty.element), address], &[table])
            }
        }
    }

    // <https://webassembly.github.io/threads/core/binary/instructions.html#atomic-memory-instructions>
    pub fn atomic(&mut self) -> Result<()> {
        let opcode = self.reader.u32()?;
        if opcode == 3 {
            if self.reader.byte()? != 0 {
                return self.fail("malformed atomic fence");
            }
            return Ok(());
        }
        const I32: ValType = ValType::I32;
        const I64: ValType = ValType::I64;
        let (ty, size) = match opcode {
            0 | 1 => (I32, 4),
            2 => (I64, 8),
            // Loads, stores, and seven groups that also return the old value.
            0x10..=0x4e => [(I32, 4), (I64, 8), (I32, 1), (I32, 2), (I64, 1), (I64, 2), (I64, 4)]
                [(opcode as usize - 0x10) % 7],
            _ => return self.fail(format!("illegal opcode 0xfe {opcode:x}")),
        };
        let place = self.memory_place(size, true)?;
        // The address, then up to two more, and what results.
        let (operands, result): (&[ValType], _) = match opcode {
            0 => (&[I32], Some(I32)),
            1 | 2 => (&[ty, I64], Some(I32)),
            0x10..=0x16 => (&[], Some(ty)),
            0x17..=0x1d => (&[ty], None),
            0x1e..=0x47 => (&[ty], Some(ty)),
            _ => (&[ty, ty], Some(ty)),
        };
        let mut slots = [0; 2];
        for (slot, ty) in slots[..operands.len()].iter_mut().zip(operands).rev() {
            *slot = self.pop_slot(*ty)?;
        }
        let address = self.pop_slot(place.address)?;
        self.choose_memory(place.memory);
        let dst = match result {
            Some(ty) => self.push(ty),
            None => 0,
        };
        self.emit(Code::Atomic, dst, address, slots[0]);
        self.extra(Op::new(Code::Extra, opcode as u16, slots[1], 0));
        self.extra(Op::extra(place.offset));
        Ok(())
    }
}
