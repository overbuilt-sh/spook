//! <https://w3c.github.io/IndexedDB/>
//!
//! What scripts see of `spook-databases`. Requests run one by one, each in a
//! task of its own that also tells the script, on the thread of the page.

mod cursor;
mod database;
mod factory;
mod index;
mod keys;
mod live;
mod names;
mod range;
mod request;
mod store;
mod transaction;

pub use cursor::{CURSOR, CURSOR_WITH_VALUE, RECORD};
pub use database::DATABASE;
pub use factory::{FACTORY, VERSION_CHANGE_EVENT, factory};
pub use index::INDEX;
pub use live::Live;
pub use names::{DOM_STRING_LIST, one_or_many};
pub use range::KEY_RANGE;
pub use request::{OPEN_REQUEST, REQUEST};
pub use store::OBJECT_STORE;
pub use transaction::{TRANSACTION, deactivate};

/// How much one origin may store, in bytes.
pub const QUOTA: u64 = 10 << 30;
