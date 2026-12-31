//! A graph that a page and a thread that renders share.

use crate::graph::Graph;
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// The thread that renders takes the graph for one quantum at a time, and lets
/// the page go first.
pub struct Shared {
    graph: Mutex<Graph>,
    /// How many wait for the graph other than to render.
    wanted: AtomicUsize,
    /// See [`Self::end`].
    is_over: AtomicBool,
}

pub struct Guard<'a>(MutexGuard<'a, Graph>);

impl Deref for Guard<'_> {
    type Target = Graph;

    fn deref(&self) -> &Graph {
        &self.0
    }
}

impl DerefMut for Guard<'_> {
    fn deref_mut(&mut self) -> &mut Graph {
        &mut self.0
    }
}

impl Shared {
    pub fn new(graph: Graph) -> Self {
        Self { graph: Mutex::new(graph), wanted: AtomicUsize::new(0), is_over: AtomicBool::new(false) }
    }

    /// The graph for the page.
    pub fn lock(&self) -> Guard<'_> {
        self.wanted.fetch_add(1, Ordering::Relaxed);
        let graph = self.graph.lock().unwrap_or_else(PoisonError::into_inner);
        self.wanted.fetch_sub(1, Ordering::Relaxed);
        Guard(graph)
    }

    /// Has nobody render this offline any more. Its time stands still from here
    /// on, even if a script that a quantum waits for is done or stopped later.
    pub fn end(&self) {
        let _graph = self.lock();
        self.is_over.store(true, Ordering::Relaxed);
    }

    /// Whether [`Self::end`] was called. For those who have the graph, this only
    /// changes once they give it back.
    pub fn is_over(&self) -> bool {
        self.is_over.load(Ordering::Relaxed)
    }

    /// The graph for a thread that takes it over and over.
    pub fn lock_to_render(&self) -> Guard<'_> {
        // A lock that is given back and taken again at once would starve others.
        while self.wanted.load(Ordering::Relaxed) > 0 {
            std::thread::yield_now();
        }
        Guard(self.graph.lock().unwrap_or_else(PoisonError::into_inner))
    }
}
