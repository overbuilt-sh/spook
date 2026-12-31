//! Markup that arrives while the page already shows what came before.

use spook_encoding::Encoding;
use spook_net::Loading;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// The text of a document, for its parser.
pub enum Input {
    /// The document is complete already.
    None,
    Whole(String),
    Arriving(Feed),
}

/// Where another thread leaves text. Clones are the same.
#[derive(Clone, Default)]
pub struct Feed {
    text: Arc<Mutex<Text>>,
    // Only the reader owns the request. Dropping the parser must be able to
    // interrupt a loader waiting for the next network event.
    _loading: Option<Arc<Mutex<Loading>>>,
}

impl std::fmt::Debug for Feed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Feed").field("text", &self.text).finish_non_exhaustive()
    }
}

#[derive(Debug, Default)]
struct Text {
    text: String,
    is_complete: bool,
    encoding: Option<Encoding>,
}

impl Feed {
    fn lock(&self) -> MutexGuard<'_, Text> {
        self.text.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn reader(&self, loading: Loading) -> Self {
        Self { text: self.text.clone(), _loading: Some(Arc::new(Mutex::new(loading))) }
    }

    pub fn push(&self, text: &str) {
        self.lock().text += text;
    }

    /// Says that the document has another encoding than it seemed to.
    pub fn set_encoding(&self, encoding: Encoding) {
        self.lock().encoding = Some(encoding);
    }

    /// That encoding, once.
    pub fn take_encoding(&self) -> Option<Encoding> {
        self.lock().encoding.take()
    }

    /// Says that nothing more comes.
    pub fn close(&self) {
        self.lock().is_complete = true;
    }

    /// Whether the page is still there.
    pub fn is_read(&self) -> bool {
        Arc::strong_count(&self.text) > 1
    }

    /// What is new, and whether that was all.
    pub fn take(&self) -> (String, bool) {
        let mut text = self.lock();
        (std::mem::take(&mut text.text), text.is_complete)
    }
}

#[test]
fn dropping_the_last_reader_cancels_the_request() {
    let writer = Feed::default();
    let (send, receive) = std::sync::mpsc::channel();
    let reader = writer.reader(Loading::new(move || send.send(()).unwrap()));
    drop(reader.clone());
    assert!(writer.is_read() && receive.try_recv().is_err());
    drop(reader);
    assert!(!writer.is_read());
    receive.try_recv().unwrap();
}
