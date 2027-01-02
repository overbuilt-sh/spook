//! The network, cookies and stored data of pages that are in another process.
//!
//! That process has [`Services`](spook_engine::Services) from [`connect`], which
//! ask for everything through a channel. The browser answers with [`serve`] from
//! the real ones. It believes nothing: numbers have to be new, sizes have limits,
//! and what makes no sense ends the connection. What only the user may ask for
//! cannot even be said.
//!
//! See `docs/decisions/0015-process-isolation.md`.

// Channels are only there for these so far.
#![cfg(unix)]

mod client;
pub mod flow;
mod messages;
mod server;

pub use client::connect;
pub use server::{Addresses, Challenges, Rules, serve};
pub use spook_net::{Lent, Ticket};

use std::sync::{Mutex, MutexGuard, PoisonError};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
