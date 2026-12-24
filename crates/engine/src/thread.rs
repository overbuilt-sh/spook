//! Threads that pages are at home on.

use std::cell::Cell;
use std::io;
use std::thread::{Builder, JoinHandle};

/// Pages with deep trees need more than threads usually get, or the main one.
const STACK: usize = 256 << 20;
/// How much of that nested calls between scripts and what is built in may use.
/// About as many fit as in other browsers, which need less for each.
const FOR_SCRIPTS: usize = 8 << 20;

thread_local! {
    static IS_ROOMY: Cell<bool> = const { Cell::new(false) };
}

/// Starts a thread with enough space for any page. Pages work on others, too,
/// but with less space for their scripts.
pub fn spawn_for_pages<T: Send + 'static>(
    name: &str,
    work: impl FnOnce() -> T + Send + 'static,
) -> io::Result<JoinHandle<T>> {
    let work = || {
        IS_ROOMY.set(true);
        work()
    };
    Builder::new().name(name.to_owned()).stack_size(STACK).spawn(work)
}

/// How much scripts may use on this thread, if not just the usual.
pub fn space_for_scripts() -> Option<usize> {
    IS_ROOMY.get().then_some(FOR_SCRIPTS)
}
