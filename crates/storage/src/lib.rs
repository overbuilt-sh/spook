//! What sites store in files, by storage key: an origin within a top-level site.
//!
//! See `docs/decisions/0010-indexed-db.md` and `docs/decisions/0012-caches.md`.

mod caches;
mod record;

pub use caches::{Cache, Caches, Origin, Query, Refusal, Store};
pub use record::{Answer, Asked, List};

use spook_databases::Databases;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// How many bytes a storage key may have in everything together.
pub const QUOTA: u64 = 10 << 30;

/// The directories in a profile that this keeps files in.
pub const DIRECTORIES: [&str; 2] = ["databases", "caches"];

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// All of it.
#[derive(Default)]
pub struct Stores {
    /// What `indexedDB` has.
    pub databases: Databases,
    /// What `caches` has.
    pub caches: Caches,
}

impl Stores {
    /// Keeps everything in a directory that has [`DIRECTORIES`], or without one
    /// in memory.
    pub fn new(directory: Option<&Path>) -> Self {
        let [databases, caches] = DIRECTORIES.map(|name| directory.map(|directory| directory.join(name)));
        Self { databases: Databases::new(databases.as_deref()), caches: Caches::new(caches) }
    }

    /// How many bytes the caches of a storage key may have, with its databases as
    /// they are now.
    pub fn most_for_caches(&self, key: &str) -> u64 {
        QUOTA.saturating_sub(self.databases.origin(key).size())
    }

    /// How many bytes of the disk or memory every storage key takes, about. This
    /// is for people: scripts must not learn it, see [`Store::size`].
    pub fn sizes(&self) -> BTreeMap<String, u64> {
        let mut sizes = self.databases.sizes();
        for (key, size) in self.caches.sizes() {
            *sizes.entry(key).or_default() += size;
        }
        sizes
    }

    /// Removes everything of a storage key. Whatever comes later waits for this.
    pub fn clear(&self, key: &str) {
        drop(self.databases.origin(key).clear());
        self.caches.origin(key).clear();
    }

    /// Waits until everything that is done so far would survive a crash.
    pub fn finish(&self) {
        self.databases.finish();
        self.caches.finish();
    }
}
