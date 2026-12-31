//! Counts what there is in the whole process, for tools that look for what is
//! never let go. Nothing that a page does may depend on it.

use std::sync::atomic::{AtomicUsize, Ordering};

/// How many trees of nodes there are.
pub static DOCUMENTS: AtomicUsize = AtomicUsize::new(0);

/// A part of something that is counted for as long as it is there.
#[derive(Debug)]
pub struct Alive(&'static AtomicUsize);

impl Alive {
    pub fn new(count: &'static AtomicUsize) -> Self {
        count.fetch_add(1, Ordering::Relaxed);
        Self(count)
    }
}

impl Drop for Alive {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

#[test]
fn copies_are_counted_until_they_are_gone() {
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    let all = [Alive::new(&COUNT), Alive::new(&COUNT)];
    assert_eq!(COUNT.load(Ordering::Relaxed), 2);
    drop(all);
    assert_eq!(COUNT.load(Ordering::Relaxed), 0);
}
