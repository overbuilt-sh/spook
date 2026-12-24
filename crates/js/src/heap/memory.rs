//! The memory of buffers.

use std::cell::{Ref, RefCell, RefMut};
use std::ops::{Deref, DerefMut};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::Thread;

/// Bytes shared by every view on them, and by the host or WebAssembly.
pub type SharedBytes = Rc<RefCell<Vec<u8>>>;

/// The memory of an `ArrayBuffer`, which stays on its thread, or of a
/// `SharedArrayBuffer`, which other threads can use too.
#[derive(Clone, Debug)]
pub enum Memory {
    Local(SharedBytes),
    Shared(Arc<SharedMemory>),
}

impl Default for Memory {
    fn default() -> Self {
        Self::Local(SharedBytes::default())
    }
}

impl Memory {
    pub fn is_same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Local(a), Self::Local(b)) => Rc::ptr_eq(a, b),
            (Self::Shared(a), Self::Shared(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }

    /// The number of bytes.
    #[inline]
    pub fn size(&self) -> usize {
        match self {
            Self::Local(bytes) => bytes.borrow().len(),
            Self::Shared(memory) => memory.lock().bytes.len(),
        }
    }

    /// Runs something with the bytes, which is faster than `borrow`.
    #[inline]
    pub fn read<R>(&self, read: impl FnOnce(&[u8]) -> R) -> R {
        match self {
            Self::Local(bytes) => read(&bytes.borrow()),
            Self::Shared(memory) => read(&memory.lock().bytes),
        }
    }

    #[inline]
    pub fn write<R>(&self, write: impl FnOnce(&mut [u8]) -> R) -> R {
        match self {
            Self::Local(bytes) => write(&mut bytes.borrow_mut()),
            Self::Shared(memory) => write(&mut memory.lock().bytes),
        }
    }

    /// The bytes, for a moment: borrowing twice panics or blocks for ever.
    #[inline]
    pub fn borrow(&self) -> Bytes<'_> {
        match self {
            Self::Local(bytes) => Bytes::Local(bytes.borrow()),
            Self::Shared(memory) => Bytes::Shared(memory.lock()),
        }
    }

    #[inline]
    pub fn borrow_mut(&self) -> BytesMut<'_> {
        match self {
            Self::Local(bytes) => BytesMut::Local(bytes.borrow_mut()),
            Self::Shared(memory) => BytesMut::Shared(memory.lock()),
        }
    }
}

#[derive(Debug)]
pub enum Bytes<'a> {
    Local(Ref<'a, Vec<u8>>),
    Shared(MutexGuard<'a, State>),
}

impl Deref for Bytes<'_> {
    type Target = Vec<u8>;

    #[inline]
    fn deref(&self) -> &Vec<u8> {
        match self {
            Self::Local(bytes) => bytes,
            Self::Shared(state) => &state.bytes,
        }
    }
}

#[derive(Debug)]
pub enum BytesMut<'a> {
    Local(RefMut<'a, Vec<u8>>),
    Shared(MutexGuard<'a, State>),
}

impl Deref for BytesMut<'_> {
    type Target = Vec<u8>;

    #[inline]
    fn deref(&self) -> &Vec<u8> {
        match self {
            Self::Local(bytes) => bytes,
            Self::Shared(state) => &state.bytes,
        }
    }
}

impl DerefMut for BytesMut<'_> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Vec<u8> {
        match self {
            Self::Local(bytes) => bytes,
            Self::Shared(state) => &mut state.bytes,
        }
    }
}

/// Memory for several threads. Every access takes the lock, which makes them
/// all sequentially consistent.
#[derive(Debug)]
pub struct SharedMemory {
    state: Mutex<State>,
    /// Set for memory that can grow.
    pub(crate) max_length: Option<usize>,
}

#[derive(Debug)]
pub struct State {
    bytes: Vec<u8>,
    /// Who waits for `Atomics.notify`, in the order of their arrival.
    waiters: Vec<Arc<Waiter>>,
}

/// Tells a thread that something woke one of its promises.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// What `Atomics.wait` and `Atomics.waitAsync` leave behind.
struct Waiter {
    /// The byte it waits at.
    at: usize,
    is_woken: AtomicBool,
    thread: Thread,
    /// For threads that do not block.
    waker: Option<Waker>,
}

impl std::fmt::Debug for Waiter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Waiter")
            .field("at", &self.at)
            .field("is_woken", &self.is_woken)
            .finish_non_exhaustive()
    }
}

impl SharedMemory {
    pub(crate) fn new(bytes: Vec<u8>, max_length: Option<usize>) -> Self {
        Self { state: Mutex::new(State { bytes, waiters: Vec::new() }), max_length }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts to wait at a place, if the bytes there are as expected.
    pub(crate) fn wait(
        self: &Arc<Self>,
        at: usize,
        expected: &[u8],
        waker: Option<Waker>,
    ) -> Option<Waiting> {
        let mut state = self.lock();
        if state.bytes.get(at..at + expected.len()) != Some(expected) {
            return None;
        }
        let waiter =
            Arc::new(Waiter { at, is_woken: AtomicBool::new(false), thread: std::thread::current(), waker });
        state.waiters.push(Arc::clone(&waiter));
        Some(Waiting { memory: Arc::clone(self), waiter })
    }

    /// Wakes up to `count` of those that wait at a place, and says how many.
    pub(crate) fn notify(&self, at: usize, count: f64) -> f64 {
        let mut woken = 0.0;
        let mut wakers = Vec::new();
        self.lock().waiters.retain(|waiter| {
            if waiter.at != at || woken >= count {
                return true;
            }
            woken += 1.0;
            waiter.is_woken.store(true, Ordering::Release);
            waiter.thread.unpark();
            // This thread sees to its own right after.
            if waiter.thread.id() != std::thread::current().id() {
                wakers.extend(waiter.waker.clone());
            }
            false
        });
        // Not while the memory is locked.
        wakers.iter().for_each(|wake| wake());
        woken
    }
}

/// A place in the list of waiters, until this is dropped.
#[derive(Debug)]
pub(crate) struct Waiting {
    memory: Arc<SharedMemory>,
    waiter: Arc<Waiter>,
}

impl Waiting {
    pub fn is_woken(&self) -> bool {
        self.waiter.is_woken.load(Ordering::Acquire)
    }

    /// Stops waiting, and says whether something woke it before that.
    pub fn stop(self) -> bool {
        self.leave();
        self.is_woken()
    }

    fn leave(&self) {
        self.memory.lock().waiters.retain(|waiter| !Arc::ptr_eq(waiter, &self.waiter));
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        if !self.is_woken() {
            self.leave();
        }
    }
}
