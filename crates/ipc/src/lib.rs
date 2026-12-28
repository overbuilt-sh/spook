//! What the processes of the browser say to each other, and how.
//!
//! The other side may have been taken over by a web page, so nothing that it
//! sends is trusted: messages have a limit, have to make sense to the last
//! byte, and bring no more open files than they may. After an [`Error`], the
//! only thing to do is to end the other process.

mod wire;

#[cfg(unix)]
mod channel;
#[cfg(unix)]
mod memory;

#[cfg(unix)]
pub use channel::{Channel, Handle, Receiver, Sender};
#[cfg(unix)]
pub use memory::Memory;
pub use wire::{MAX_MESSAGE, decode, encode};

use std::fmt;

/// Changes whenever messages do, as the two processes could be of different
/// versions while the browser is updated.
pub const VERSION: u32 = 1;

#[derive(Debug)]
pub enum Error {
    /// The other side is gone.
    Closed,
    /// The other side broke the rules.
    Broken(&'static str),
    /// The system did not want to.
    System(std::io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Closed => write!(f, "the other process is gone"),
            Self::Broken(why) => write!(f, "the other process broke the rules: {why}"),
            Self::System(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        use std::io::ErrorKind::{BrokenPipe, ConnectionReset, UnexpectedEof};
        match error.kind() {
            BrokenPipe | ConnectionReset | UnexpectedEof => Self::Closed,
            _ => Self::System(error),
        }
    }
}
