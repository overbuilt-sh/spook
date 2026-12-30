//! What all kinds of files have in common.

use crate::webm::Event;
use crate::{Broken, Nanos, mp3, mp4, ogg, wav, webm};

/// More than this is not loaded just to pass over it.
pub const FAR: u64 = if cfg!(test) { 300 } else { 1 << 20 };

/// Where to read on from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Go {
    Place(u64),
    /// There it says where everything is.
    Index(u64),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    /// It comes from its start to its end.
    #[default]
    File,
    /// Any part of the file can be had.
    Parts,
    /// It comes from a script.
    Script,
}

/// Reads one kind of file.
pub trait Format: Send {
    /// Reads on. What is not all there waits for the next bytes.
    fn push(&mut self, bytes: &[u8], tell: &mut dyn FnMut(Event)) -> Result<(), Broken>;

    /// Nothing more comes, or it goes on elsewhere. The tracks stay known.
    fn finish(&mut self, tell: &mut dyn FnMut(Event));

    /// Whether it is in the middle of frames that belong together, or of
    /// something smaller.
    fn is_inside(&self) -> bool;

    /// Where the next byte that it needs is.
    fn next_place(&self) -> u64;

    /// Does without the bytes before [`Self::next_place`] that did not come.
    fn pass(&mut self);

    /// Goes to where to read on from for some time. `None` if nothing says that.
    fn find(&mut self, time: Nanos) -> Option<Go>;

    /// Goes back to the start, if nothing says where to go.
    fn restart(&mut self) -> u64;

    /// When a track begins, if that is known before its frames are there.
    fn begins(&self, _track: u64) -> Option<Nanos> {
        None
    }

    /// Whether it is known that the last frame of a track was read.
    fn is_over(&self, _track: u64) -> bool {
        false
    }

    /// Whether it left out the frames, as nothing said what they were, and did
    /// not go anywhere since.
    fn has_passed(&self) -> bool {
        false
    }

    /// Whether it read where everything is.
    fn has_index(&self) -> bool {
        false
    }

    /// What it said about where to go was wrong. From now on it goes back to the
    /// start instead.
    fn forget_index(&mut self) {}
}

/// Reads any kind of file that we know.
#[derive(Default)]
pub struct Reader {
    kind: Kind,
    /// How long the file is.
    length: Option<u64>,
    /// What has come until it is known what it is.
    waiting: Vec<u8>,
    known: Option<Box<dyn Format>>,
}

impl Reader {
    pub(crate) fn new(kind: Kind, length: Option<u64>) -> Self {
        Self { kind, length, ..Self::default() }
    }

    /// One for a file that comes from its start to its end.
    pub fn for_file(length: Option<u64>) -> Self {
        Self::new(Kind::File, length)
    }

    /// One for what scripts add, which has more rules.
    pub fn strict() -> Self {
        Self::new(Kind::Script, None)
    }

    /// Finds out what a file is by how it starts. `None` if that needs more of it.
    fn recognize(&self) -> Option<Box<dyn Format>> {
        let is_strict = self.kind == Kind::Script;
        Some(match *self.waiting.first()? {
            0xFF | b'I' | b'T' => Box::new(mp3::Reader::new(self.length, is_strict)),
            // MP4 starts with the length of something short, and its name. Some
            // files with sound start with nothing.
            0 if self.waiting.get(4..8)?.iter().all(|byte| *byte == 0) => {
                Box::new(mp3::Reader::new(self.length, is_strict))
            }
            0 if is_strict => Box::new(mp4::Reader::strict()),
            0 => Box::new(mp4::Reader::new(self.kind == Kind::Parts)),
            b'R' | b'B' if !is_strict => Box::new(wav::Reader::new(self.length)),
            b'O' if !is_strict => Box::new(ogg::Reader::new(self.length, self.kind == Kind::Parts)),
            _ if is_strict => Box::new(webm::Reader::strict()),
            _ => Box::new(webm::Reader::default()),
        })
    }

    /// Whether what comes next is far from what it needs, which is at
    /// [`Self::next_place`] then.
    pub fn is_far(&self, come: u64) -> bool {
        self.next_place().saturating_sub(come) > FAR
    }

    pub fn push(&mut self, bytes: &[u8], tell: &mut dyn FnMut(Event)) -> Result<(), Broken> {
        if let Some(known) = &mut self.known {
            return known.push(bytes, tell);
        }
        self.waiting.extend_from_slice(bytes);
        let Some(mut known) = self.recognize() else { return Ok(()) };
        let result = known.push(&std::mem::take(&mut self.waiting), tell);
        self.known = Some(known);
        result
    }

    pub fn finish(&mut self, tell: &mut dyn FnMut(Event)) {
        self.waiting.clear();
        if let Some(known) = &mut self.known {
            known.finish(tell);
        }
    }

    pub fn is_inside(&self) -> bool {
        self.known.as_ref().map_or(!self.waiting.is_empty(), |known| known.is_inside())
    }

    pub fn next_place(&self) -> u64 {
        self.known.as_ref().map_or(self.waiting.len() as u64, |known| known.next_place())
    }

    pub fn pass(&mut self) {
        self.known.iter_mut().for_each(|known| known.pass());
    }

    pub fn find(&mut self, time: Nanos) -> Option<Go> {
        self.known.as_mut()?.find(time)
    }

    pub fn restart(&mut self) -> u64 {
        self.waiting.clear();
        self.known.as_mut().map_or(0, |known| known.restart())
    }

    pub fn begins(&self, track: u64) -> Option<Nanos> {
        self.known.as_ref()?.begins(track)
    }

    pub fn is_over(&self, track: u64) -> bool {
        self.known.as_ref().is_some_and(|known| known.is_over(track))
    }

    pub fn has_passed(&self) -> bool {
        self.known.as_ref().is_some_and(|known| known.has_passed())
    }

    pub fn has_index(&self) -> bool {
        self.known.as_ref().is_some_and(|known| known.has_index())
    }

    pub fn forget_index(&mut self) {
        self.known.iter_mut().for_each(|known| known.forget_index());
    }
}
