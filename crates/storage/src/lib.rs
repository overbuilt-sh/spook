//! What sites store in files, by storage key: an origin within a top-level site.
//!
//! See `docs/decisions/0010-indexed-db.md` and `docs/decisions/0012-caches.md`.

mod caches;
mod content;
mod files;
mod keeper;
mod locks;
mod record;
mod workers;

pub use caches::{Cache, Caches, Query, Refusal, Store};
pub use content::{Content, Unwritten};
pub use files::{Fault, Files, Lock, Open, Path as FilePath, Tree};
pub use keeper::{Keeper, Kept, Origin};
pub use locks::{LockInfo, Locks, News, Otherwise};
pub use record::{Answer, Asked, List};
pub use workers::{Installed, Registered, Workers};

pub use spook_databases::{Archive, Folder};

use spook_databases::Databases;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// How many bytes a storage key may have in everything together.
pub const QUOTA: u64 = 10 << 30;

/// The directories in a profile that this keeps files in.
pub const DIRECTORIES: [&str; 4] = ["databases", "caches", "files", "workers"];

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
    /// What `navigator.storage.getDirectory()` has.
    pub files: Files,
    /// What `navigator.serviceWorker` has. Whoever runs them clears it.
    pub workers: Workers,
    /// What `navigator.locks` has. These are never written.
    pub locks: Locks,
}

impl Stores {
    /// Keeps everything in archives, one for each of [`DIRECTORIES`], or without
    /// them in memory.
    pub fn new(archives: Option<[Arc<dyn Archive>; 4]>) -> Self {
        let [databases, caches, files, workers] =
            archives.map_or([None, None, None, None], |all| all.map(Some));
        Self {
            databases: Databases::new(databases),
            caches: Caches::new(caches),
            files: Files::new(files),
            workers: Workers::new(workers),
            locks: Locks::default(),
        }
    }

    /// How much a storage key has besides its databases.
    pub fn beside_databases(&self, key: &str) -> u64 {
        self.caches.origin(key).charged() + self.files.origin(key).charged()
    }

    /// Tells how many bytes everything of a storage key counts for, by the names
    /// that `estimate()` has for it, after everything that was asked for before.
    /// Scripts may know this, as it hides how large the responses of others are.
    pub fn usages(self: &Arc<Self>, key: &str, tell: impl FnOnce(Vec<(&'static str, u64)>) + Send + 'static) {
        let (own, key) = (self.clone(), key.to_owned());
        self.files.origin(&key).run(move |_| {
            let caches = own.caches.origin(&key);
            caches.run(move |_| {
                tell(vec![
                    ("indexedDB", own.databases.origin(&key).size()),
                    ("caches", own.caches.origin(&key).charged()),
                    ("fileSystem", own.files.origin(&key).charged()),
                ]);
            });
        });
    }

    /// How many bytes the caches of a storage key may have, with its databases as
    /// they are now.
    pub fn most_for_caches(&self, key: &str) -> u64 {
        QUOTA.saturating_sub(self.databases.origin(key).size() + self.files.origin(key).charged())
    }

    /// The same for the files.
    pub fn most_for_files(&self, key: &str) -> u64 {
        QUOTA.saturating_sub(self.databases.origin(key).size() + self.caches.origin(key).charged())
    }

    /// How many bytes of the disk or memory every storage key takes, about. This
    /// is for people: scripts must not learn it, see [`Store::size`].
    pub fn sizes(&self) -> BTreeMap<String, u64> {
        let mut sizes = self.databases.sizes();
        for (key, size) in self.caches.sizes().into_iter().chain(self.files.sizes()) {
            *sizes.entry(key).or_default() += size;
        }
        sizes
    }

    /// Removes everything of a storage key. Whatever comes later waits for this.
    pub fn clear(&self, key: &str) {
        drop(self.databases.origin(key).clear());
        self.caches.origin(key).clear();
        self.files.origin(key).clear();
    }

    /// Waits until everything that is done so far would survive a crash.
    pub fn finish(&self) {
        self.databases.finish();
        self.caches.finish();
        self.files.finish();
        self.workers.finish();
    }
}
