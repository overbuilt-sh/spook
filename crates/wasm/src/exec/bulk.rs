//! Operations on many bytes of memory or elements of tables.

use std::rc::Rc;

use super::{Shared, Store, Trap};
use crate::code::{Code, Op};
use crate::store::{Instance, Memory, Table};
use crate::types::ValType;

/// `count` items from `start` on, if there are that many.
fn range(length: usize, start: u64, count: u64, trap: Trap) -> Result<std::ops::Range<usize>, Trap> {
    match start.checked_add(count) {
        Some(end) if end <= length as u64 => Ok(start as usize..end as usize),
        _ => Err(trap),
    }
}

impl Instance {
    /// What is left of a data segment.
    pub fn data(&self, segment: u32) -> &[u8] {
        if self.dropped_data[segment as usize].get() {
            return &[];
        }
        &self.module.bytes[self.module.data[segment as usize].range.clone()]
    }
}

impl Store {
    pub(crate) fn memory_init(
        &mut self,
        instance: &Instance,
        memory: u32,
        segment: u32,
        to: u64,
        from: u64,
        count: u64,
    ) -> Result<(), Trap> {
        let data = instance.data(segment);
        let mut bytes = self.memories[instance.memories[memory as usize]].bytes.borrow_mut();
        let to = range(bytes.len(), to, count, Trap::OutOfBoundsMemory)?;
        let from = range(data.len(), from, count, Trap::OutOfBoundsMemory)?;
        bytes[to].copy_from_slice(&data[from]);
        Ok(())
    }

    pub(crate) fn table_init(
        &mut self,
        instance: &Instance,
        table: u32,
        segment: u32,
        to: u64,
        from: u64,
        count: u64,
    ) -> Result<(), Trap> {
        let elements = instance.elements.borrow();
        let elements = &elements[segment as usize];
        let items = &mut self.tables[instance.tables[table as usize]].items;
        let to = range(items.len(), to, count, Trap::OutOfBoundsTable)?;
        let from = range(elements.len(), from, count, Trap::OutOfBoundsTable)?;
        items[to].copy_from_slice(&elements[from]);
        Ok(())
    }

    pub(super) fn bulk(&mut self, instance: &Shared, op: Op) -> Result<(), Trap> {
        let failed = |is_64: bool| if is_64 { u64::MAX } else { u64::from(u32::MAX) };
        match op.code {
            Code::MemorySize => {
                let memory = Memory(instance.memories[op.number() as usize]);
                let pages = self.memory_type(memory).limits.min;
                self.set_slot(op.a, pages);
            }
            Code::MemoryGrow => {
                let memory = Memory(instance.memories[self.extra(instance).bits() as usize]);
                let old = self.grow_memory(memory, self.slot(op.b));
                let failed = failed(self.memories[memory.0].ty.is_64);
                self.set_slot(op.a, old.unwrap_or(failed));
            }
            Code::MemoryFill => {
                let memory = instance.memories[self.extra(instance).bits() as usize];
                let (to, value, count) = (self.slot(op.a), self.slot(op.b), self.slot(op.c));
                let mut bytes = self.memories[memory].bytes.borrow_mut();
                let range = range(bytes.len(), to, count, Trap::OutOfBoundsMemory)?;
                bytes[range].fill(value as u8);
            }
            Code::MemoryCopy => {
                let to_memory = instance.memories[self.extra(instance).bits() as usize];
                let from_memory = instance.memories[self.extra(instance).bits() as usize];
                let (to, from, count) = (self.slot(op.a), self.slot(op.b), self.slot(op.c));
                let to_memory = &self.memories[to_memory].bytes;
                let from_memory = &self.memories[from_memory].bytes;
                let mut bytes = to_memory.borrow_mut();
                let to = range(bytes.len(), to, count, Trap::OutOfBoundsMemory)?;
                if Rc::ptr_eq(to_memory, from_memory) {
                    let from = range(bytes.len(), from, count, Trap::OutOfBoundsMemory)?;
                    bytes.copy_within(from, to.start);
                } else {
                    let source = from_memory.borrow();
                    let from = range(source.len(), from, count, Trap::OutOfBoundsMemory)?;
                    bytes[to].copy_from_slice(&source[from]);
                }
            }
            Code::MemoryInit => {
                let memory = self.extra(instance).bits() as u32;
                let segment = self.extra(instance).bits() as u32;
                let (to, from, count) = (self.slot(op.a), self.slot(op.b), self.slot(op.c));
                self.memory_init(instance, memory, segment, to, from, count)?;
            }
            Code::DataDrop => instance.dropped_data[op.number() as usize].set(true),
            Code::TableSize => {
                let table = instance.tables[op.number() as usize];
                self.set_slot(op.a, self.tables[table].items.len() as u64);
            }
            Code::TableGrow => {
                let table = Table(instance.tables[self.extra(instance).bits() as usize]);
                // The value was on the stack before the size.
                let old = self.grow_table(table, self.slot(op.b), self.slot(op.c));
                let failed = failed(self.tables[table.0].ty.is_64);
                self.set_slot(op.a, old.unwrap_or(failed));
            }
            Code::TableFill => {
                let table = instance.tables[self.extra(instance).bits() as usize];
                let (to, value, count) = (self.slot(op.a), self.slot(op.b), self.slot(op.c));
                let items = &mut self.tables[table].items;
                let range = range(items.len(), to, count, Trap::OutOfBoundsTable)?;
                items[range].fill(value);
            }
            Code::TableCopy => {
                let to_table = instance.tables[self.extra(instance).bits() as usize];
                let from_table = instance.tables[self.extra(instance).bits() as usize];
                let (to, from, count) = (self.slot(op.a), self.slot(op.b), self.slot(op.c));
                let from = range(self.tables[from_table].items.len(), from, count, Trap::OutOfBoundsTable)?;
                let to = range(self.tables[to_table].items.len(), to, count, Trap::OutOfBoundsTable)?;
                if to_table == from_table {
                    self.tables[to_table].items.copy_within(from, to.start);
                } else {
                    let source = std::mem::take(&mut self.tables[from_table].items);
                    self.tables[to_table].items[to].copy_from_slice(&source[from]);
                    self.tables[from_table].items = source;
                }
            }
            Code::TableInit => {
                let table = self.extra(instance).bits() as u32;
                let segment = self.extra(instance).bits() as u32;
                let (to, from, count) = (self.slot(op.a), self.slot(op.b), self.slot(op.c));
                self.table_init(instance, table, segment, to, from, count)?;
            }
            _ => instance.elements.borrow_mut()[op.number() as usize] = Vec::new(),
        }
        Ok(())
    }

    /// The slots that the results of a function's type take.
    pub fn result_types(&self, func: crate::store::Func) -> &[ValType] {
        &self.func_type(func).results
    }
}
