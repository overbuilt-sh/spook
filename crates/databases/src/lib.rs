//! The databases behind <https://w3c.github.io/IndexedDB/>, without scripts.
//!
//! Every storage key has a file of its own, or only memory. Pages read on
//! their own threads. What a transaction writes stays with it until it is
//! done, and is then written at once by a thread that all files share.
//!
//! See `docs/decisions/0010-indexed-db.md`.

mod coordinator;
mod disk;
mod files;
mod key;
mod range;
mod schema;
mod transaction;

pub use coordinator::{Databases, Failure, Held, Listener, Mode, Notice, Origin, Told};
pub use disk::open_file;
pub use files::{Archive, Drawer, Folder, file_name, key_of};
pub use key::Key;
pub use range::{Direction, Range};
pub use redb::Error;
pub use schema::{Index, KeyPath, Name, Schema, Store};
pub use transaction::{Changes, Entry, Source, Taken, Transaction};

use std::sync::{Mutex, MutexGuard, PoisonError};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
