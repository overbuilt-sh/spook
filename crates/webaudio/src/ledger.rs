//! Counts what the nodes of one graph keep in memory, so that a page cannot
//! make them keep everything there is.

use crate::error::{Fault, Result};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// The bytes that delay lines, curves, impulse responses and events of a graph
/// may take together.
const MOST_BYTES: usize = 1 << 30;

#[derive(Clone, Debug, Default)]
pub struct Ledger(Arc<AtomicUsize>);

impl Ledger {
    /// Sets bytes aside until the result is dropped.
    pub fn take(&self, bytes: usize) -> Result<Reserved> {
        let mut reserved = Reserved { ledger: self.clone(), bytes: 0 };
        reserved.set(bytes)?;
        Ok(reserved)
    }

    #[cfg(test)]
    pub fn used(&self) -> usize {
        self.0.load(Ordering::Relaxed)
    }
}

#[derive(Debug)]
pub struct Reserved {
    ledger: Ledger,
    bytes: usize,
}

impl Reserved {
    /// Changes how many bytes this stands for.
    pub fn set(&mut self, bytes: usize) -> Result<()> {
        let used = &self.ledger.0;
        if bytes > self.bytes {
            let more = bytes - self.bytes;
            let before = used.fetch_add(more, Ordering::Relaxed);
            if before.saturating_add(more) > MOST_BYTES {
                used.fetch_sub(more, Ordering::Relaxed);
                return Err(Fault::not_supported("The audio graph needs too much memory"));
            }
        } else {
            used.fetch_sub(self.bytes - bytes, Ordering::Relaxed);
        }
        self.bytes = bytes;
        Ok(())
    }
}

impl Drop for Reserved {
    fn drop(&mut self) {
        self.ledger.0.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_is_given_back_and_has_an_end() {
        let ledger = Ledger::default();
        let mut some = ledger.take(1000).unwrap();
        assert!(ledger.take(MOST_BYTES).is_err());
        some.set(10).unwrap();
        assert_eq!(ledger.used(), 10);
        drop(some);
        assert_eq!(ledger.used(), 0);
        assert!(ledger.take(MOST_BYTES).is_ok());
    }
}
