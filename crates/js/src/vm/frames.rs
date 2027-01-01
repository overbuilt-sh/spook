//! The frames of the running functions.

use std::ops::{Deref, DerefMut};

use super::*;

/// More room than this for arguments and handlers is not kept for the next call.
const KEPT: usize = 64;

/// A stack of frames. Those of functions that ended stay behind it, so that the
/// next call writes its frame in place: one that is made elsewhere and moved
/// here makes the processor wait for what was just written.
#[derive(Debug, Default)]
pub(crate) struct Frames {
    frames: Vec<Frame>,
    count: usize,
}

impl Frames {
    /// Starts a frame at its first instruction.
    #[inline(always)]
    pub fn enter(
        &mut self,
        code: Rc<Code>,
        base: usize,
        environment: Option<EnvironmentId>,
        new_target: Packed,
        coroutine: Option<ObjectId>,
        caller_realm: u32,
    ) {
        let (registers, caller_realm) = (base - 2, caller_realm as usize);
        if let Some(frame) = self.frames.get_mut(self.count) {
            frame.code = code;
            frame.pc = 0;
            frame.registers = registers;
            frame.environment = environment;
            frame.new_target = new_target;
            frame.coroutine = coroutine;
            frame.caller_realm = caller_realm;
        } else {
            self.add(Frame {
                code,
                pc: 0,
                registers,
                environment,
                new_target,
                arguments: Vec::new(),
                handlers: Vec::new(),
                coroutine,
                caller_realm,
            });
        }
        self.count += 1;
    }

    /// Calls are rarely nested deeper than ever before.
    #[cold]
    fn add(&mut self, frame: Frame) {
        self.frames.push(frame);
    }

    /// Ends the topmost frame.
    #[inline(always)]
    pub fn leave(&mut self) {
        let Some(count) = self.count.checked_sub(1) else { return };
        if let Some(frame) = self.frames.get_mut(count)
            && (frame.arguments.capacity() > 0 || frame.handlers.capacity() > 0)
        {
            frame.clear();
        }
        self.count = count;
    }

    #[inline(always)]
    pub fn len(&self) -> usize {
        self.count
    }

    #[inline(always)]
    pub fn last(&self) -> Option<&Frame> {
        self.frames.get(self.count.wrapping_sub(1))
    }

    #[inline(always)]
    pub fn last_mut(&mut self) -> Option<&mut Frame> {
        self.frames.get_mut(self.count.wrapping_sub(1))
    }

    /// Puts a suspended frame back.
    pub fn push(&mut self, frame: Frame) {
        self.frames.truncate(self.count);
        self.frames.push(frame);
        self.count += 1;
    }

    /// Takes the topmost frame away.
    pub fn pop(&mut self) -> Option<Frame> {
        self.count = self.count.checked_sub(1)?;
        Some(self.frames.swap_remove(self.count))
    }

    /// Lets go of everything that the frames of ended functions hold.
    pub fn trim(&mut self) {
        self.frames.truncate(self.count);
    }
}

impl Frame {
    fn clear(&mut self) {
        self.arguments.clear();
        self.arguments.shrink_to(KEPT);
        self.handlers.clear();
        self.handlers.shrink_to(KEPT);
    }
}

impl Deref for Frames {
    type Target = [Frame];

    #[inline(always)]
    fn deref(&self) -> &[Frame] {
        self.frames.get(..self.count).unwrap_or_default()
    }
}

impl DerefMut for Frames {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut [Frame] {
        self.frames.get_mut(..self.count).unwrap_or_default()
    }
}
