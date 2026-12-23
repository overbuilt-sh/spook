//! Finding what catches an exception.

use std::rc::Rc;

use super::{Frame, Store};
use crate::store::Ref;

impl Store {
    /// Goes to what catches an exception in the innermost activation. If
    /// nothing does, ends the activation and returns false.
    pub(super) fn unwind(&mut self, bits: u64) -> bool {
        let Some(Ref::Exception(exception)) = Ref::from_bits(bits) else { return false };
        loop {
            if self.current.pc == Frame::OUTSIDE.pc {
                self.end();
                return false;
            }
            if self.catch(bits, exception) {
                return true;
            }
            match self.frames.pop() {
                Some(frame) => self.current = frame,
                None => self.current = Frame::OUTSIDE,
            }
        }
    }

    /// Whether the current function catches it.
    fn catch(&mut self, bits: u64, exception: u32) -> bool {
        let instance = Rc::clone(&self.instances[self.current.instance]);
        let regions = &instance.module.regions;
        // The operation that threw is before where it would go on.
        let pc = self.current.pc - 1;
        let mut region =
            regions.partition_point(|region| region.start <= pc).checked_sub(1).map(|i| i as u32);
        while let Some(index) = region {
            let candidate = &regions[index as usize];
            if pc < candidate.end {
                break;
            }
            region = candidate.outer;
        }
        let thrown = &self.exceptions[exception];
        while let Some(index) = region {
            let candidate = &regions[index as usize];
            let catch = candidate
                .catches
                .iter()
                .find(|catch| catch.tag.is_none_or(|tag| instance.tags[tag as usize] == thrown.tag));
            let Some(catch) = catch else {
                region = candidate.next;
                continue;
            };
            let base = self.current.base as usize;
            if catch.tag.is_some() {
                let payload = base + usize::from(catch.payload);
                self.stack[payload..payload + thrown.values.len()].copy_from_slice(&thrown.values);
            }
            if let Some(reference) = catch.reference {
                self.stack[base + usize::from(reference)] = bits;
            }
            self.current.pc = catch.target;
            return true;
        }
        false
    }
}
