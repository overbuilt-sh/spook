//! Atomic operations. A store and its memories are on one thread, so all
//! operations are:
//! <https://webassembly.github.io/threads/core/exec/instructions.html#atomic-memory-instructions>

use super::{AtomicKind, AtomicWait, Outcome, Shared, Store, Trap};
use crate::code::Op;
use crate::store::Memory;

impl Store {
    pub(super) fn atomic(
        &mut self,
        instance: &Shared,
        memory: usize,
        op: Op,
    ) -> Result<Option<Outcome>, Trap> {
        let extra = self.extra(instance);
        let offset = self.extra(instance).bits();
        let opcode = extra.a;
        let address = self.slot(op.b).saturating_add(offset);
        let size = match opcode {
            0 | 1 => 4,
            2 => 8,
            _ => [4, 8, 1, 2, 1, 2, 4][usize::from(opcode - 0x10) % 7],
        };
        if !address.is_multiple_of(size as u64) {
            return Err(Trap::UnalignedAtomic);
        }
        let memory = Memory(instance.memories[memory]);
        let (first, second) = (self.slot(op.c), self.slot(extra.b));
        let is_shared = self.memories[memory.0].ty.is_shared;
        let mut bytes = self.memories[memory.0].bytes.borrow_mut();
        let start = address as usize;
        let place = match bytes.get_mut(start..).and_then(|rest| rest.get_mut(..size)) {
            Some(place) => place,
            None => return Err(Trap::OutOfBoundsMemory),
        };
        let mut old = [0; 8];
        old[..size].copy_from_slice(place);
        let old = u64::from_le_bytes(old);
        if opcode < 3 {
            drop(bytes);
            let kind = match opcode {
                0 if !is_shared => {
                    // Nothing can wait there.
                    self.set_slot(op.a, 0);
                    return Ok(None);
                }
                0 => AtomicKind::Notify(first as u32),
                _ if !is_shared => return Err(Trap::ExpectedSharedMemory),
                _ if old != first => {
                    self.set_slot(op.a, 1);
                    return Ok(None);
                }
                _ => AtomicKind::Wait(second as i64),
            };
            self.set_window(self.current.base as usize + usize::from(op.a));
            self.top = self.frame_end();
            return Ok(Some(Outcome::Atomic(AtomicWait { memory, address, kind })));
        }
        let new = match (opcode - 0x10) / 7 {
            0 => old,
            1 | 7 => first,
            2 => old.wrapping_add(first),
            3 => old.wrapping_sub(first),
            4 => old & first,
            5 => old | first,
            6 => old ^ first,
            _ if old == first & (u64::MAX >> (64 - size * 8)) => second,
            _ => old,
        };
        place.copy_from_slice(&new.to_le_bytes()[..size]);
        drop(bytes);
        if !(0x17..=0x1d).contains(&opcode) {
            self.set_slot(op.a, old);
        }
        Ok(None)
    }
}
