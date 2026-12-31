//! How much of the body of a request is on its way.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::Notify;

/// Clones share the count.
#[derive(Clone, Debug, Default)]
pub struct Upload(Arc<(AtomicUsize, Notify)>);

impl Upload {
    /// Counts what was passed on. A body that is sent again only counts from
    /// where it was before.
    pub(crate) fn reached(&self, count: usize) {
        let Self(shared) = self;
        if shared.0.fetch_max(count, Ordering::Relaxed) < count {
            shared.1.notify_one();
        }
    }

    /// Waits until there is more, and returns how much that is altogether.
    pub(crate) async fn more(&self) -> usize {
        self.0.1.notified().await;
        self.0.0.load(Ordering::Relaxed)
    }
}
