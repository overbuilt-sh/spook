//! What is sent or read, of which not all has to be in memory.
//! <https://w3c.github.io/FileAPI/#blob-section>

use hyper::body::Bytes;
use serde::ser::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::VecDeque;
use std::fs::{File, Metadata};
use std::io::{self, Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

/// More than this is not read into memory at once.
const MOST: usize = 512 << 20;

/// Bytes in memory, or files on the disk and parts of them. Clones share all of
/// it.
///
/// Files are only opened when somebody reads them. If they were changed since
/// they were chosen, that fails, as the standard wants.
///
/// Only bytes go to other processes and come from there. Whoever could send the
/// name of a file could name any.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Contents(Inside);

#[derive(Clone, Debug, PartialEq, Eq)]
enum Inside {
    Memory(Arc<[u8]>),
    /// Some of it is on the disk.
    Mixed(Arc<[Piece]>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Piece {
    Memory(Arc<[u8]>),
    File(Part),
}

/// A part of a file.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Part {
    of: Arc<Known>,
    start: u64,
    size: u64,
}

/// A file as it was when the user chose it.
#[derive(Debug, PartialEq, Eq)]
struct Known {
    path: PathBuf,
    size: u64,
    modified: Option<SystemTime>,
    /// Then nobody can read it, but look into it.
    is_directory: bool,
}

impl Known {
    fn check(&self, now: &Metadata) -> io::Result<()> {
        if now.is_file() && now.len() == self.size && now.modified().ok() == self.modified {
            return Ok(());
        }
        Err(io::Error::other("the file was changed"))
    }

    fn open(&self) -> io::Result<File> {
        // Something else could be there by now, and opening a pipe takes forever.
        self.check(&std::fs::metadata(&self.path)?)?;
        let file = File::open(&self.path)?;
        self.check(&file.metadata()?)?;
        Ok(file)
    }
}

impl Serialize for Contents {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.memory() {
            Some(bytes) => bytes.serialize(serializer),
            None => Err(S::Error::custom("files do not go to other processes by name")),
        }
    }
}

impl<'de> Deserialize<'de> for Contents {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Arc::<[u8]>::deserialize(deserializer).map(Self::from)
    }
}

impl Default for Contents {
    fn default() -> Self {
        Self(Inside::Memory(Arc::default()))
    }
}

impl From<Arc<[u8]>> for Contents {
    fn from(bytes: Arc<[u8]>) -> Self {
        Self(Inside::Memory(bytes))
    }
}

impl From<Vec<u8>> for Contents {
    fn from(bytes: Vec<u8>) -> Self {
        Self(Inside::Memory(bytes.into()))
    }
}

impl From<&[u8]> for Contents {
    fn from(bytes: &[u8]) -> Self {
        Self(Inside::Memory(bytes.into()))
    }
}

impl<const N: usize> From<[u8; N]> for Contents {
    fn from(bytes: [u8; N]) -> Self {
        Self(Inside::Memory(Arc::new(bytes)))
    }
}

impl Contents {
    /// A whole file, as `about` says that it is now. Directories are never
    /// readable, see [`Self::directory`].
    pub fn file(path: PathBuf, about: &Metadata) -> Self {
        let (size, modified) = (about.len(), about.modified().ok());
        let known = Known { path, size, modified, is_directory: about.is_dir() };
        let part = Part { start: 0, size: known.size, of: Arc::new(known) };
        Self(Inside::Mixed([Piece::File(part)].into()))
    }

    /// Where the directory is that this stands for, if it is one.
    pub fn directory(&self) -> Option<&Path> {
        match &self.0 {
            Inside::Mixed(pieces) => match &**pieces {
                [Piece::File(part)] if part.of.is_directory => Some(&part.of.path),
                _ => None,
            },
            Inside::Memory(_) => None,
        }
    }

    pub fn len(&self) -> usize {
        match &self.0 {
            Inside::Memory(bytes) => bytes.len(),
            Inside::Mixed(pieces) => pieces.iter().map(Piece::len).sum(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// All of it, if none is on the disk.
    pub fn memory(&self) -> Option<&Arc<[u8]>> {
        match &self.0 {
            Inside::Memory(bytes) => Some(bytes),
            Inside::Mixed(_) => None,
        }
    }

    /// A part of it, for which nothing is read from the disk.
    pub fn slice(&self, range: Range<usize>) -> Self {
        if range == (0..self.len()) {
            return self.clone();
        }
        let pieces = match &self.0 {
            Inside::Memory(bytes) => return bytes[range].into(),
            Inside::Mixed(pieces) => pieces,
        };
        let mut builder = Builder::default();
        let mut start = 0;
        for piece in &**pieces {
            let end = start + piece.len();
            let own = range.start.clamp(start, end) - start..range.end.clamp(start, end) - start;
            start = end;
            if own.is_empty() {
                continue;
            }
            match piece {
                Piece::Memory(bytes) => builder.bytes().extend_from_slice(&bytes[own]),
                Piece::File(Part { of, start, .. }) => builder.piece(Piece::File(Part {
                    of: of.clone(),
                    start: start + own.start as u64,
                    size: own.len() as u64,
                })),
            }
        }
        builder.finish()
    }

    /// All of it, which can take a while.
    pub fn read(&self) -> io::Result<Vec<u8>> {
        if let Some(bytes) = self.memory() {
            return Ok(bytes.to_vec());
        }
        let size = self.len();
        if size > MOST {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let mut all = Vec::with_capacity(size);
        let mut reader = self.reader();
        while let Some(piece) = reader.next_piece(1 << 20)? {
            all.extend_from_slice(&piece);
        }
        Ok(all)
    }

    pub fn reader(&self) -> ContentsReader {
        let rest = |piece: &Piece| match piece {
            Piece::Memory(bytes) => Rest::Memory(Bytes::from_owner(bytes.clone())),
            Piece::File(part) => Rest::File(part.clone(), None),
        };
        ContentsReader(match &self.0 {
            Inside::Memory(bytes) => [Rest::Memory(Bytes::from_owner(bytes.clone()))].into(),
            Inside::Mixed(pieces) => pieces.iter().map(rest).collect(),
        })
    }
}

impl Piece {
    fn len(&self) -> usize {
        match self {
            Self::Memory(bytes) => bytes.len(),
            Self::File(part) => usize::try_from(part.size).unwrap_or(usize::MAX),
        }
    }
}

/// Puts contents together, without reading any of them.
#[derive(Debug, Default)]
pub struct Builder {
    pieces: Vec<Piece>,
    /// What comes after them.
    last: Vec<u8>,
}

impl Builder {
    /// Where to add bytes.
    pub fn bytes(&mut self) -> &mut Vec<u8> {
        &mut self.last
    }

    pub fn add(&mut self, contents: &Contents) {
        match &contents.0 {
            Inside::Memory(bytes) => self.last.extend_from_slice(bytes),
            Inside::Mixed(pieces) => pieces.iter().for_each(|piece| self.piece(piece.clone())),
        }
    }

    fn piece(&mut self, piece: Piece) {
        match piece {
            Piece::Memory(bytes) => self.last.extend_from_slice(&bytes),
            Piece::File(_) => {
                self.end_bytes();
                self.pieces.push(piece);
            }
        }
    }

    fn end_bytes(&mut self) {
        if !self.last.is_empty() {
            self.pieces.push(Piece::Memory(std::mem::take(&mut self.last).into()));
        }
    }

    pub fn finish(mut self) -> Contents {
        if self.pieces.is_empty() {
            return self.last.into();
        }
        self.end_bytes();
        Contents(Inside::Mixed(self.pieces.into()))
    }
}

/// Reads contents from the start to the end.
#[derive(Debug)]
pub struct ContentsReader(VecDeque<Rest>);

#[derive(Debug)]
enum Rest {
    Memory(Bytes),
    File(Part, Option<File>),
}

impl ContentsReader {
    /// The next bytes, at most so many, or `None` at the end. This waits for the
    /// disk if they are there.
    pub fn next_piece(&mut self, most: usize) -> io::Result<Option<Bytes>> {
        while let Some(rest) = self.0.front_mut() {
            let piece = match rest {
                Rest::Memory(bytes) => bytes.split_to(bytes.len().min(most)),
                Rest::File(part, file) => part.next_piece(file, most)?,
            };
            if !piece.is_empty() {
                return Ok(Some(piece));
            }
            self.0.pop_front();
        }
        Ok(None)
    }
}

impl Part {
    /// Goes on with this part, of which `file` is open once something was read.
    fn next_piece(&mut self, file: &mut Option<File>, most: usize) -> io::Result<Bytes> {
        let file = match file {
            Some(file) => file,
            None => {
                let mut new = self.of.open()?;
                new.seek(SeekFrom::Start(self.start))?;
                file.insert(new)
            }
        };
        let mut bytes = vec![0; self.size.min(most as u64) as usize];
        file.read_exact(&mut bytes)?;
        self.start += bytes.len() as u64;
        self.size -= bytes.len() as u64;
        if self.size == 0 {
            // What was read can be a mix of old and new.
            self.of.check(&file.metadata()?)?;
        }
        Ok(bytes.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_read_when_somebody_wants_them() {
        let path = std::env::temp_dir().join(format!("spook-contents-{}", std::process::id()));
        std::fs::write(&path, "0123456789").unwrap();
        let file = Contents::file(path.clone(), &std::fs::metadata(&path).unwrap());
        assert_eq!((file.len(), file.memory()), (10, None));
        assert_eq!(file.read().unwrap(), b"0123456789");
        let mut builder = Builder::default();
        builder.bytes().extend(b"<");
        builder.add(&file.slice(2..5));
        builder.add(&b"-+"[..].into());
        builder.add(&file.slice(9..10));
        builder.bytes().extend(b">");
        let all = builder.finish();
        assert_eq!((all.len(), all.read().unwrap()), (8, b"<234-+9>".to_vec()));
        for (range, expected) in [(0..8, "<234-+9>"), (2..5, "34-"), (4..5, "-"), (5..7, "+9"), (3..3, "")] {
            assert_eq!(all.slice(range).read().unwrap(), expected.as_bytes());
        }
        let mut reader = all.reader();
        let mut pieces = Vec::new();
        while let Some(piece) = reader.next_piece(2).unwrap() {
            pieces.push(String::from_utf8(piece.to_vec()).unwrap());
        }
        assert_eq!(pieces, ["<", "23", "4", "-+", "9", ">"]);
        // Without files, all of it is in memory.
        let bytes = all.slice(4..6);
        assert_eq!(bytes.memory().unwrap()[..], b"-+"[..]);
        // Others get bytes, but never hear or say where files are.
        let sent = postcard::to_stdvec(&bytes).unwrap();
        assert_eq!(sent, postcard::to_stdvec(&b"-+"[..]).unwrap());
        assert_eq!(postcard::from_bytes::<Contents>(&sent).unwrap(), bytes);
        assert!(postcard::to_stdvec(&file).is_err() && postcard::to_stdvec(&all).is_err());
        // Another one is not what the user chose.
        std::fs::write(&path, "0123456789!").unwrap();
        assert!(file.read().is_err() && all.read().is_err() && file.slice(0..1).read().is_err());
        std::fs::remove_file(&path).unwrap();
        assert!(file.read().is_err());
        assert_eq!(all.slice(4..6).read().unwrap(), b"-+");
    }
}
