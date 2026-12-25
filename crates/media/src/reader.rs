//! Reads any kind of file that we know.

use crate::webm::Event;
use crate::{Broken, Nanos, mp4, webm};

/// More than this is not loaded just to pass over it.
pub const FAR: u64 = if cfg!(test) { 300 } else { 1 << 20 };

/// Where to read on from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Go {
    Place(u64),
    /// There it says where everything is.
    Index(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// It comes from its start to its end.
    File,
    /// Any part of the file can be had.
    Parts,
    /// It comes from a script.
    Script,
}

pub enum Reader {
    /// Nothing has come yet.
    New(Kind),
    WebM(Box<webm::Reader>),
    Mp4(Box<mp4::Reader>),
}

impl Default for Reader {
    fn default() -> Self {
        Self::New(Kind::File)
    }
}

impl Reader {
    /// One for what scripts add, which has more rules.
    pub fn strict() -> Self {
        Self::New(Kind::Script)
    }

    /// One for a file of which any part can be had.
    pub fn with_parts() -> Self {
        Self::New(Kind::Parts)
    }

    /// Where the next byte that it needs is.
    pub fn next_place(&self) -> u64 {
        match self {
            Self::New(_) => 0,
            Self::WebM(reader) => reader.next_place(),
            Self::Mp4(reader) => reader.next_place(),
        }
    }

    /// Whether what comes next is far from what it needs, which is at
    /// [`Self::next_place`] then.
    pub fn is_far(&self, come: u64) -> bool {
        self.next_place().saturating_sub(come) > FAR
    }

    /// Goes to where to read on from for some time. `None` if nothing says that.
    pub fn find(&mut self, time: Nanos) -> Option<Go> {
        match self {
            Self::New(_) => None,
            Self::WebM(reader) => reader.find(time),
            Self::Mp4(reader) => reader.find(time).map(Go::Place),
        }
    }

    /// Goes back to the start, if nothing says where to go.
    pub fn restart(&mut self) -> u64 {
        match self {
            Self::New(_) => 0,
            Self::WebM(reader) => reader.restart().unwrap_or(0),
            Self::Mp4(reader) => {
                reader.jump(0);
                0
            }
        }
    }

    /// When a track begins, if that is known before its frames are there.
    pub fn begins(&self, track: u64) -> Option<Nanos> {
        match self {
            Self::Mp4(reader) => Some(reader.begins(track).unwrap_or(0)),
            _ => None,
        }
    }

    /// Whether it is known that the last frame of a track was read.
    pub fn is_over(&self, track: u64) -> bool {
        matches!(self, Self::Mp4(reader) if reader.is_over(track))
    }

    /// Whether it left out the frames, as nothing said what they were, and did
    /// not go anywhere since.
    pub fn has_passed(&self) -> bool {
        matches!(self, Self::Mp4(reader) if reader.has_passed())
    }

    /// Whether it read where everything is.
    pub fn has_index(&self) -> bool {
        matches!(self, Self::WebM(reader) if reader.has_index())
    }

    /// What it said about where to go was wrong. From now on it goes back to the
    /// start instead.
    pub fn forget_index(&mut self) {
        if let Self::WebM(reader) = self {
            reader.forget_index();
        }
    }

    /// Does without the bytes before [`Self::next_place`] that did not come.
    pub fn pass(&mut self) {
        match self {
            Self::New(_) => {}
            Self::WebM(reader) => reader.pass(),
            Self::Mp4(reader) => reader.pass(),
        }
    }

    /// Reads on. What is not all there waits for the next bytes.
    pub fn push(&mut self, bytes: &[u8], tell: &mut dyn FnMut(Event)) -> Result<(), Broken> {
        if let (Self::New(kind), Some(first)) = (&*self, bytes.first()) {
            // MP4 starts with the length of something short, and no element of
            // WebM has a name that starts like that.
            *self = match (first, kind) {
                (0, Kind::Script) => Self::Mp4(mp4::Reader::strict().into()),
                (0, _) => Self::Mp4(mp4::Reader::new(*kind == Kind::Parts).into()),
                (_, Kind::Script) => Self::WebM(webm::Reader::strict().into()),
                _ => Self::WebM(Box::default()),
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
