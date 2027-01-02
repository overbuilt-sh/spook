//! Files of the user for pages in another process. The browser keeps them, and the
//! pages get numbers for which they can ask for parts.

use crate::contents::{Contents, Inside};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::io;
use std::sync::{Arc, Mutex, PoisonError};

/// How many files and directories a process can have at once.
const MAX_LENT: usize = 100_000;

/// What a process gets instead of a file or directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ticket {
    pub number: u64,
    pub size: u64,
    pub is_directory: bool,
}

/// What one process may read. Clones are the same.
#[derive(Clone, Debug, Default)]
pub struct Lent(Arc<Mutex<(u64, HashMap<u64, Contents>)>>);

impl Lent {
    /// Nothing if it has too many already.
    pub fn lend(&self, contents: Contents) -> Option<Ticket> {
        let mut own = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if own.1.len() >= MAX_LENT {
            return None;
        }
        own.0 += 1;
        let number = own.0;
        let (size, is_directory) = (contents.len() as u64, contents.is_directory());
        own.1.insert(number, contents);
        Some(Ticket { number, size, is_directory })
    }

    pub fn get(&self, number: u64) -> Option<Contents> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).1.get(&number).cloned()
    }

    /// A part of a file, if there is that much of it.
    pub fn part(&self, number: u64, start: u64, size: u64) -> Option<Contents> {
        let all = self.get(number).filter(|all| !all.is_directory())?;
        let (start, end) = (usize::try_from(start).ok()?, usize::try_from(start.checked_add(size)?).ok()?);
        (end <= all.len()).then(|| all.slice(start..end))
    }

    pub fn end(&self, number: u64) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).1.remove(&number);
    }
}

/// Whoever has the files. All of this waits for an answer.
pub trait Lender: Send + Sync {
    fn read(&self, number: u64, start: u64, size: u64) -> io::Result<Vec<u8>>;

    /// See [`Contents::look`].
    fn look(&self, number: u64, names: &[String]) -> Option<Inside>;

    /// See [`Contents::list`].
    fn list(&self, number: u64, names: &[String]) -> io::Result<Vec<(String, bool)>>;

    /// Nobody here needs it any more.
    fn end(&self, number: u64);
}

/// A file that somebody else has, as long as this is there.
pub struct Borrowed {
    pub number: u64,
    pub lender: Arc<dyn Lender>,
}

impl fmt::Debug for Borrowed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Borrowed({})", self.number)
    }
}

impl PartialEq for Borrowed {
    fn eq(&self, other: &Self) -> bool {
        self.number == other.number && Arc::ptr_eq(&self.lender, &other.lender)
    }
}

impl Eq for Borrowed {}

impl Drop for Borrowed {
    fn drop(&mut self) {
        self.lender.end(self.number);
    }
}
