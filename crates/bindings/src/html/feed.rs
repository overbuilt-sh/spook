//! Markup that arrives while the page already shows what came before.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// The text of a document, for its parser.
pub enum Input {
    /// The document is complete already.
    None,
    Whole(String),
    Arriving(Feed),
}

/// Where another thread leaves text. Clones are the same.
#[derive(Clone, Debug, Default)]
pub struct Feed(Arc<Mutex<Text>>);

#[derive(Debug, Default)]
struct Text {
    text: String,
    is_complete: bool,
}

impl Feed {
    fn lock(&self) -> MutexGuard<'_, Text> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn push(&self, text: &str) {
        self.lock().text += text;
    }

    /// Says that nothing more comes.
    pub fn close(&self) {
        self.lock().is_complete = true;
    }

    /// Whether the page is still there.
    pub fn is_read(&self) -> bool {
        Arc::strong_count(&self.0) > 1
    }

    /// What is new, and whether that was all.
    pub fn take(&self) -> (String, bool) {
        let mut text = self.lock();
        (std::mem::take(&mut text.text), text.is_complete)
    }
}
