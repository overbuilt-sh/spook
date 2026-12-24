//! The bytes of one file.

use crate::lock;
use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, MutexGuard};
use std::time::SystemTime;

/// Why something could not be written.
#[derive(Debug)]
pub enum Unwritten {
    /// It would be too much.
    Quota,
    Failed(io::Error),
}

impl From<io::Error> for Unwritten {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded | io::ErrorKind::FileTooLarge => {
                Self::Quota
            }
            _ => Self::Failed(error),
        }
    }
}

enum Bytes {
    File(File),
    Memory(Vec<u8>, SystemTime),
}

struct Inside {
    bytes: Bytes,
    size: u64,
    /// Whether nobody can find this any more, so that it counts for nothing.
    is_gone: bool,
}

/// Can be read and written from any thread.
pub struct Content {
    inside: Mutex<Inside>,
    charged: Arc<AtomicU64>,
}

#[cfg(unix)]
fn read_at(file: &File, buffer: &mut [u8], at: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(file, buffer, at)
}

#[cfg(windows)]
fn read_at(file: &File, buffer: &mut [u8], at: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(file, buffer, at)
}

#[cfg(unix)]
fn write_at(file: &File, bytes: &[u8], at: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::write_at(file, bytes, at)
}

#[cfg(windows)]
fn write_at(file: &File, bytes: &[u8], at: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_write(file, bytes, at)
}

impl Content {
    /// What a file has, which is made if there is none, or something in memory.
    pub fn open(path: Option<&Path>, charged: Arc<AtomicU64>) -> io::Result<Self> {
        let (bytes, size) = match path {
            None => (Bytes::Memory(Vec::new(), SystemTime::now()), 0),
            Some(path) => {
                let file = File::options().read(true).write(true).create(true).truncate(false).open(path)?;
                let size = file.metadata()?.len();
                (Bytes::File(file), size)
            }
        };
        Ok(Self { inside: Mutex::new(Inside { bytes, size, is_gone: false }), charged })
    }

    fn inside(&self) -> MutexGuard<'_, Inside> {
        lock(&self.inside)
    }

    pub fn size(&self) -> u64 {
        self.inside().size
    }

    pub fn modified(&self) -> SystemTime {
        match &self.inside().bytes {
            Bytes::File(file) => {
                file.metadata().and_then(|data| data.modified()).unwrap_or(SystemTime::now())
            }
            Bytes::Memory(_, modified) => *modified,
        }
    }

    /// Reads as much as there is and fits. Returns how much that is.
    pub fn read(&self, buffer: &mut [u8], at: u64) -> io::Result<usize> {
        let inside = self.inside();
        match &inside.bytes {
            Bytes::Memory(bytes, _) => {
                let from = usize::try_from(at).ok().and_then(|at| bytes.get(at..)).unwrap_or_default();
                let count = from.len().min(buffer.len());
                buffer[..count].copy_from_slice(&from[..count]);
                Ok(count)
            }
            Bytes::File(file) => {
                let mut done = 0;
                while done < buffer.len() {
                    match read_at(file, &mut buffer[done..], at.saturating_add(done as u64)) {
                        Ok(0) => break,
                        Ok(count) => done += count,
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                        Err(error) => return Err(error),
                    }
                }
                Ok(done)
            }
        }
    }

    pub fn read_all(&self) -> io::Result<Vec<u8>> {
        // Others may make it shorter in the meantime.
        let size = usize::try_from(self.size()).map_err(|_| io::ErrorKind::OutOfMemory)?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(size).map_err(|_| io::ErrorKind::OutOfMemory)?;
        bytes.resize(size, 0);
        let count = self.read(&mut bytes, 0)?;
        bytes.truncate(count);
        Ok(bytes)
    }

    /// Makes room for this size, or fails if everything together would count
    /// for more than `most`.
    fn grow(&self, inside: &Inside, size: u64, most: u64) -> Result<(), Unwritten> {
        let more = size.saturating_sub(inside.size);
        if more > 0 && !inside.is_gone && self.charged.load(Ordering::Acquire).saturating_add(more) > most {
            return Err(Unwritten::Quota);
        }
        Ok(())
    }

    /// Remembers a new size.
    fn set_size(&self, inside: &mut Inside, size: u64) {
        if !inside.is_gone {
            if size > inside.size {
                self.charged.fetch_add(size - inside.size, Ordering::AcqRel);
            } else {
                forget(&self.charged, inside.size - size);
            }
        }
        inside.size = size;
        if let Bytes::Memory(_, modified) = &mut inside.bytes {
            *modified = SystemTime::now();
        }
    }

    /// Writes all of the bytes. What is between them and the end is zeros.
    pub fn write(&self, bytes: &[u8], at: u64, most: u64) -> Result<(), Unwritten> {
        if bytes.is_empty() {
            return Ok(());
        }
        let inside = &mut *self.inside();
        let end = at.checked_add(bytes.len() as u64).ok_or(Unwritten::Quota)?;
        self.grow(inside, end, most)?;
        let result = match &mut inside.bytes {
            Bytes::Memory(all, _) => {
                let end = usize::try_from(end).map_err(|_| Unwritten::Quota)?;
                if end > all.len() {
                    all.try_reserve(end - all.len()).map_err(|_| Unwritten::Quota)?;
                    all.resize(end, 0);
                }
                all[end - bytes.len()..end].copy_from_slice(bytes);
                Ok(())
            }
            Bytes::File(file) => {
                let mut done = 0;
                loop {
                    if done == bytes.len() {
                        break Ok(());
                    }
                    match write_at(file, &bytes[done..], at + done as u64) {
                        Ok(0) => break Err(io::ErrorKind::WriteZero.into()),
                        Ok(count) => done += count,
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                        Err(error) => break Err(error),
                    }
                }
            }
        };
        let size = match (&result, &inside.bytes) {
            // Some of it may have been written.
            (Err(_), Bytes::File(file)) => file.metadata().map_or(inside.size, |data| data.len()),
            _ => inside.size.max(end),
        };
        self.set_size(inside, size);
        Ok(result?)
    }

    pub fn truncate(&self, size: u64, most: u64) -> Result<(), Unwritten> {
        let inside = &mut *self.inside();
        self.grow(inside, size, most)?;
        match &mut inside.bytes {
            Bytes::Memory(all, _) => {
                let size = usize::try_from(size).map_err(|_| Unwritten::Quota)?;
                all.try_reserve(size.saturating_sub(all.len())).map_err(|_| Unwritten::Quota)?;
                all.resize(size, 0);
            }
            Bytes::File(file) => file.set_len(size)?,
        }
        self.set_size(inside, size);
        Ok(())
    }

    /// Makes sure that everything survives a crash.
    pub fn save(&self) -> io::Result<()> {
        // Others can go on meanwhile.
        let file = match &self.inside().bytes {
            Bytes::File(file) => file.try_clone()?,
            Bytes::Memory(..) => return Ok(()),
        };
        file.sync_data()
    }

    /// Counts for nothing from now on, as nobody can find it any more. Whoever
    /// has this can still use it.
    pub fn discard(&self) {
        let inside = &mut *self.inside();
        if !std::mem::replace(&mut inside.is_gone, true) {
            forget(&self.charged, inside.size);
        }
    }
}

/// Counts less, but never less than nothing.
pub fn forget(charged: &AtomicU64, less: u64) {
    let mut size = charged.load(Ordering::Acquire);
    while let Err(other) =
        charged.compare_exchange_weak(size, size.saturating_sub(less), Ordering::AcqRel, Ordering::Acquire)
    {
        size = other;
    }
}

pub fn remove_file(path: &Path) {
    if let Err(error) = std::fs::remove_file(path)
        && error.kind() != io::ErrorKind::NotFound
    {
        eprintln!("could not remove {}: {error}", path.display());
    }
}
