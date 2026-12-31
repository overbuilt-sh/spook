//! What there is in the whole process, for tools that look for what is never
//! let go.

use spook_dom::DOCUMENTS;
use spook_graphics::PICTURES;
use std::sync::atomic::{AtomicUsize, Ordering};

pub static PAGES: AtomicUsize = AtomicUsize::new(0);
pub static VIEWS: AtomicUsize = AtomicUsize::new(0);

/// How much there is of what takes the most memory, in all threads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Counts {
    pub pages: usize,
    /// Those of frames too, and of pages that are kept for going back.
    pub views: usize,
    /// Trees of nodes. Frames share that of their page, and pictures made of SVG
    /// have their own.
    pub documents: usize,
    /// Decoded ones.
    pub pictures: usize,
}

impl Counts {
    pub fn now() -> Self {
        let [pages, views, documents, pictures] =
            [&PAGES, &VIEWS, &DOCUMENTS, &PICTURES].map(|count| count.load(Ordering::Relaxed));
        Self { pages, views, documents, pictures }
    }
}
