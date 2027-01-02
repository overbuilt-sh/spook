//! What is sent or read, of which not all has to be in memory.
//! <https://w3c.github.io/FileAPI/#blob-section>

use crate::lent::{Borrowed, Lender, Ticket};
use hyper::body::Bytes;
use serde::ser::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::VecDeque;
use std::fs::{File, Metadata};
use std::io::{self, Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// More than this is not read into memory at once.
const MOST: usize = 512 << 20;

/// Bytes in memory, or files on the disk and parts of them. Clones share all of
/// it.
///
/// Files are only opened when somebody reads them. If they were changed since
/// they were chosen, that fails, as the standard wants.
///
/// Only bytes go to other processes and come from there. Whoever could send the
/// name of a file could name any. Files have to be lent, see [`crate::Lent`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Contents(Form);

#[derive(Clone, Debug, PartialEq, Eq)]
enum Form {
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
    home: Home,
    size: u64,
    modified: Option<SystemTime>,
    /// Then nobody can read it, but look into it.
    is_directory: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Home {
    Disk(PathBuf),
    /// The disk, for another process.
    Elsewhere(Borrowed),
}

/// What is at a place in a directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Inside {
    Directory,
    File(Contents, Option<SystemTime>),
}

/// A piece of contents, for those who pass them on to where the files are.
pub enum Bit<'a> {
    Memory(&'a [u8]),
    Borrowed {
        number: u64,
        start: u64,
        size: u64,
    },
    /// On the disk of this process.
    Disk,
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
        let Home::Disk(path) = &self.home else { return Err(io::ErrorKind::Unsupported.into()) };
        self.check(&std::fs::metadata(path)?)?;
        let file = File::open(path)?;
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
        Self(Form::Memory(Arc::default()))
    }
}

impl From<Arc<[u8]>> for Contents {
    fn from(bytes: Arc<[u8]>) -> Self {
        Self(Form::Memory(bytes))
    }
}

impl From<Vec<u8>> for Contents {
    fn from(bytes: Vec<u8>) -> Self {
        Self(Form::Memory(bytes.into()))
    }
}

impl From<&[u8]> for Contents {
    fn from(bytes: &[u8]) -> Self {
        Self(Form::Memory(bytes.into()))
    }
}

impl<const N: usize> From<[u8; N]> for Contents {
    fn from(bytes: [u8; N]) -> Self {
        Self(Form::Memory(Arc::new(bytes)))
    }
}

impl Contents {
    /// A whole file, as `about` says that it is now. Directories are never
    /// readable, see [`Self::directory`].
    pub fn file(path: PathBuf, about: &Metadata) -> Self {
        let (size, modified) = (about.len(), about.modified().ok());
        let known = Known { home: Home::Disk(path), size, modified, is_directory: about.is_dir() };
        let part = Part { start: 0, size: known.size, of: Arc::new(known) };
        Self(Form::Mixed([Piece::File(part)].into()))
    }

    /// A whole file or directory that another process has.
    pub fn borrowed(ticket: Ticket, lender: Arc<dyn Lender>) -> Self {
        let Ticket { number, size, is_directory } = ticket;
        let home = Home::Elsewhere(Borrowed { number, lender });
        let of = Arc::new(Known { home, size, modified: None, is_directory });
        Self(Form::Mixed([Piece::File(Part { start: 0, size, of })].into()))
    }

    fn folder(&self) -> Option<&Home> {
        match &self.0 {
            Form::Mixed(pieces) => match &**pieces {
                [Piece::File(part)] if part.of.is_directory => Some(&part.of.home),
                _ => None,
            },
            Form::Memory(_) => None,
        }
    }

    pub fn is_directory(&self) -> bool {
        self.folder().is_some()
    }

    /// What is in this directory under these names, one in the other, if it is
    /// anything. This waits for the disk.
    pub fn look(&self, names: &[String]) -> Option<Inside> {
        let root = match self.folder()? {
            Home::Disk(root) => root,
            Home::Elsewhere(it) => return it.lender.look(it.number, names),
        };
        let (path, about) = find(root, names)?;
        if about.is_dir() {
            return Some(Inside::Directory);
        }
        about.is_file().then(|| Inside::File(Self::file(path, &about), about.modified().ok()))
    }

    /// The names in such a directory, and whether they are directories too.
    pub fn list(&self, names: &[String]) -> io::Result<Vec<(String, bool)>> {
        let root = match self.folder().ok_or(io::ErrorKind::NotFound)? {
            Home::Disk(root) => root,
            Home::Elsewhere(it) => return it.lender.list(it.number, names),
        };
        let (path, _) = find(root, names).ok_or(io::ErrorKind::NotFound)?;
        let mut known = Vec::new();
        for entry in std::fs::read_dir(path)? {
            let entry = entry?;
            let (Ok(name), Ok(kind)) = (entry.file_name().into_string(), entry.file_type()) else { continue };
            if kind.is_dir() || kind.is_file() {
                known.push((name, kind.is_dir()));
            }
        }
        known.sort();
        Ok(known)
    }

    /// All of it in order.
    pub fn bits(&self) -> impl Iterator<Item = Bit<'_>> {
        let (memory, pieces) = match &self.0 {
            Form::Memory(bytes) => (Some(Bit::Memory(bytes)), &[][..]),
            Form::Mixed(pieces) => (None, &**pieces),
        };
        fn bit(piece: &Piece) -> Bit<'_> {
            match piece {
                Piece::Memory(bytes) => Bit::Memory(bytes),
                Piece::File(Part { of, start, size }) => match &of.home {
                    Home::Elsewhere(it) => Bit::Borrowed { number: it.number, start: *start, size: *size },
                    Home::Disk(_) => Bit::Disk,
                },
            }
        }
        memory.into_iter().chain(pieces.iter().map(bit))
    }

    pub fn len(&self) -> usize {
        match &self.0 {
            Form::Memory(bytes) => bytes.len(),
            Form::Mixed(pieces) => pieces.iter().map(Piece::len).sum(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// All of it, if none is on the disk.
    pub fn memory(&self) -> Option<&Arc<[u8]>> {
        match &self.0 {
            Form::Memory(bytes) => Some(bytes),
            Form::Mixed(_) => None,
        }
    }

    /// A part of it, for which nothing is read from the disk.
    pub fn slice(&self, range: Range<usize>) -> Self {
        if range == (0..self.len()) {
            return self.clone();
        }
        let pieces = match &self.0 {
            Form::Memory(bytes) => return bytes[range].into(),
            Form::Mixed(pieces) => pieces,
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
            Form::Memory(bytes) => [Rest::Memory(Bytes::from_owner(bytes.clone()))].into(),
            Form::Mixed(pieces) => pieces.iter().map(rest).collect(),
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

/// Where something in a directory is. Links could lead to what the user did not mean
/// to give away.
fn find(root: &Path, names: &[String]) -> Option<(PathBuf, Metadata)> {
    let mut path = root.to_owned();
    let mut about = std::fs::metadata(&path).ok()?;
    for name in names {
        let mut parts = Path::new(name).components();
        if !matches!((parts.next(), parts.next()), (Some(Component::Normal(_)), None)) {
            return None;
        }
        path.push(name);
        about = std::fs::symlink_metadata(&path).ok()?;
        if about.is_symlink() {
            return None;
        }
    }
    Some((path, about))
}

/// In milliseconds since 1970, as scripts want it.
pub fn in_milliseconds(modified: Option<SystemTime>) -> f64 {
    let since = modified.and_then(|time| time.duration_since(UNIX_EPOCH).ok());
    since.map_or(0.0, |time| time.as_millis() as f64)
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
            Form::Memory(bytes) => self.last.extend_from_slice(bytes),
            Form::Mixed(pieces) => pieces.iter().for_each(|piece| self.piece(piece.clone())),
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
        Contents(Form::Mixed(self.pieces.into()))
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
        let size = self.size.min(most as u64);
        if let Home::Elsewhere(it) = &self.of.home {
            // Nobody asks for nothing, and others check what was changed.
            let bytes = if size == 0 { Vec::new() } else { it.lender.read(it.number, self.start, size)? };
            if bytes.len() as u64 != size {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            (self.start, self.size) = (self.start + size, self.size - size);
            return Ok(bytes.into());
        }
        let file = match file {
            Some(file) => file,
            None => {
                let mut new = self.of.open()?;
                new.seek(SeekFrom::Start(self.start))?;
                file.insert(new)
            }
        };
        let mut bytes = vec![0; size as usize];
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
