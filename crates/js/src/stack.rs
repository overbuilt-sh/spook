use std::hint::black_box;

/// Watches how much native stack a recursive operation has used, so that
/// deeply nested input fails with an error instead of a crash.
#[derive(Clone, Copy, Debug)]
pub struct StackLimit {
    base: usize,
    bytes: usize,
}

fn stack_address() -> usize {
    let marker = 0u8;
    std::ptr::from_ref(black_box(&marker)).addr()
}

impl StackLimit {
    /// Allows `bytes` more than what is in use now.
    pub fn new(bytes: usize) -> Self {
        Self { base: stack_address(), bytes }
    }

    pub fn is_exceeded(&self) -> bool {
        self.base.abs_diff(stack_address()) > self.bytes
    }
}
