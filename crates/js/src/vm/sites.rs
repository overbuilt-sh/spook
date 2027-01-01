use crate::compiler::Cache;
use crate::heap::{Atom, ShapeId};

/// Where properties were found, for all places in the code together. Each has a
/// cache of its own for the shape it saw last, and looks here when it sees another.
///
/// V8 does the same once a place has seen more than a few shapes:
/// <https://mrale.ph/blog/2015/01/11/whats-up-with-monomorphism.html>
#[derive(Debug)]
pub(crate) struct SharedSites {
    entries: Box<[(Atom, Cache)]>,
}

/// Large applications have thousands of pairs of shapes and names in use.
const ENTRIES: usize = 4096;

impl SharedSites {
    pub fn new() -> Self {
        Self { entries: vec![(Atom::DANGLING, Cache::EMPTY); ENTRIES].into() }
    }

    fn index(shape: ShapeId, key: Atom) -> usize {
        (shape.index() ^ key.index().wrapping_mul(37)) % ENTRIES
    }

    /// A reference, as a copy that is written in parts and read as a whole right
    /// after makes the processor wait.
    #[inline(always)]
    pub fn find(&self, shape: ShapeId, key: Atom) -> Option<&Cache> {
        let (known, cache) = &self.entries[Self::index(shape, key)];
        (cache.shape == shape && *known == key).then_some(cache)
    }

    pub fn insert(&mut self, key: Atom, cache: Cache) {
        self.entries[Self::index(cache.shape, key)] = (key, cache);
    }

    /// Forgets everything, as names may be used for others after a collection.
    pub fn clear(&mut self) {
        self.entries.fill((Atom::DANGLING, Cache::EMPTY));
    }
}
