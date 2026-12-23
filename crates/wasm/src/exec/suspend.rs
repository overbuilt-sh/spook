//! Setting an activation aside, so that the host can do other things before it
//! goes on.

use super::{Frame, MOST_FRAMES, STACK_SLOTS, Store, Trap};

/// An activation that waits for a function of the host, off the stack.
#[derive(Debug)]
pub struct Suspension {
    pub(crate) current: Frame,
    pub(crate) frames: Vec<Frame>,
    pub(crate) slots: Vec<u64>,
    /// Where the slots were on the stack.
    start: usize,
    window: usize,
}

impl Suspension {
    /// How much memory this needs, in bytes.
    pub fn size(&self) -> usize {
        self.slots.len() * size_of::<u64>() + self.frames.len() * size_of::<Frame>()
    }
}

impl Store {
    /// Takes away the innermost activation, which has to wait for a function of
    /// the host.
    pub fn suspend(&mut self) -> Option<Suspension> {
        let activation = self.activations.last()?;
        let (start, window) = (activation.top, activation.window);
        let suspension = Suspension {
            current: self.current,
            frames: self.frames[activation.frames..].to_vec(),
            slots: self.stack[start..self.top].to_vec(),
            start,
            window,
        };
        self.end();
        Some(suspension)
    }

    /// Makes it the innermost activation again. [`Self::finish_call`],
    /// [`Self::throw`] or [`Self::abandon`] has to follow.
    pub fn restore(&mut self, suspension: Suspension) -> Result<(), Trap> {
        let Suspension { current, frames, slots, start, window } = suspension;
        let to = self.top;
        if to + slots.len() > STACK_SLOTS || self.frames.len() + frames.len() > MOST_FRAMES {
            return Err(Trap::StackOverflow);
        }
        self.start();
        let moved = |frame: Frame| Frame { base: (frame.base as usize + to - start) as u32, ..frame };
        self.frames.extend(frames.into_iter().chain([current]).map(moved));
        self.current = self.frames.pop().unwrap_or(Frame::OUTSIDE);
        self.stack[to..to + slots.len()].copy_from_slice(&slots);
        self.top = to + slots.len();
        self.set_window(window + to - start);
        Ok(())
    }
}
