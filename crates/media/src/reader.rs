//! Reads any kind of file that we know.

use crate::webm::Event;
use crate::{Broken, mp4, webm};

pub enum Reader {
    /// Nothing has come yet. True if it comes from a script.
    New(bool),
    WebM(Box<webm::Reader>),
    Mp4(Box<mp4::Reader>),
}

impl Default for Reader {
    fn default() -> Self {
        Self::New(false)
    }
}

impl Reader {
    /// One for what scripts add, which has more rules.
    pub fn strict() -> Self {
        Self::New(true)
    }

    /// Reads on. What is not all there waits for the next bytes.
    pub fn push(&mut self, bytes: &[u8], tell: &mut dyn FnMut(Event)) -> Result<(), Broken> {
        if let (Self::New(is_strict), Some(first)) = (&*self, bytes.first()) {
            // MP4 starts with the length of something short, and no element of
            // WebM has a name that starts like that.
            *self = match (first, is_strict) {
                (0, false) => Self::Mp4(Box::default()),
                (0, true) => Self::Mp4(mp4::Reader::strict().into()),
                (_, false) => Self::WebM(Box::default()),
                (_, true) => Self::WebM(webm::Reader::strict().into()),
            };
        }
        match self {
            Self::New(_) => Ok(()),
            Self::WebM(reader) => reader.push(bytes, tell),
            Self::Mp4(reader) => reader.push(bytes, tell),
        }
    }

    /// Whether it is in the middle of frames that belong together, or of
    /// something smaller.
    pub fn is_inside(&self) -> bool {
        match self {
            Self::New(_) => false,
            Self::WebM(reader) => reader.is_inside(),
            Self::Mp4(reader) => reader.is_inside(),
        }
    }

    /// Nothing more comes, or it goes on elsewhere. The tracks stay known.
    pub fn finish(&mut self, tell: &mut dyn FnMut(Event)) {
        match self {
            Self::New(_) => {}
            Self::WebM(reader) => reader.finish(tell),
            Self::Mp4(reader) => reader.finish(),
        }
    }
}
