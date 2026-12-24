//! Memory that two processes see, for pixels.

use crate::{Error, Handle};
use std::fs::File;
use std::os::fd::{AsFd, BorrowedFd};
use vm_memory::mmap::MmapRegion;
use vm_memory::{FileOffset, VolatileMemory};

/// Neither side can change how much there is, as using what another process
/// took away would end this one. What is in it can change at any time, so it
/// is only ever copied.
pub struct Memory {
    region: MmapRegion,
    handle: File,
}

impl Memory {
    pub fn new(size: usize) -> Result<Self, Error> {
        Self::map(create(size)?, size)
    }

    /// The handle has to come from the side that is trusted.
    pub fn from_handle(handle: Handle, size: usize) -> Result<Self, Error> {
        let handle = File::from(handle);
        let there = rustix::fs::fstat(&handle).map_err(std::io::Error::from)?.st_size;
        if usize::try_from(there).is_ok_and(|there| there < size) {
            return Err(Error::Broken("there is less memory than announced"));
        }
        Self::map(handle, size)
    }

    fn map(handle: File, size: usize) -> Result<Self, Error> {
        if size == 0 {
            return Err(Error::Broken("memory without a size"));
        }
        let place = FileOffset::new(handle.try_clone()?, 0);
        let region = MmapRegion::from_file(place, size)
            .map_err(|error| Error::System(std::io::Error::other(error)))?;
        Ok(Self { region, handle })
    }

    pub fn handle(&self) -> BorrowedFd<'_> {
        self.handle.as_fd()
    }

    pub fn size(&self) -> usize {
        self.region.size()
    }

    /// Copies all of `bytes` to a place.
    pub fn write(&self, at: usize, bytes: &[u8]) -> Result<(), Error> {
        let slice =
            self.region.get_slice(at, bytes.len()).map_err(|_| Error::Broken("memory is too small"))?;
        slice.copy_from(bytes);
        Ok(())
    }

    /// Fills `bytes` with what is at a place.
    pub fn read(&self, at: usize, bytes: &mut [u8]) -> Result<(), Error> {
        let slice =
            self.region.get_slice(at, bytes.len()).map_err(|_| Error::Broken("memory is too small"))?;
        slice.copy_to(bytes);
        Ok(())
    }
}

#[cfg(target_os = "linux")]
fn create(size: usize) -> std::io::Result<File> {
    use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, ftruncate, memfd_create};
    let handle = memfd_create("spook", MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING)?;
    ftruncate(&handle, size as u64)?;
    fcntl_add_seals(&handle, SealFlags::SHRINK | SealFlags::GROW | SealFlags::SEAL)?;
    Ok(handle.into())
}

/// On macOS, the size can only be set once.
#[cfg(not(target_os = "linux"))]
fn create(size: usize) -> std::io::Result<File> {
    use rustix::fs::{Mode, ftruncate};
    use rustix::shm::{self, OFlags};
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    loop {
        // Names are short there. It is only needed until the next line.
        let name = format!("/spook-{:x}-{:x}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        match shm::open(&name, OFlags::CREATE | OFlags::EXCL | OFlags::RDWR, Mode::RUSR | Mode::WUSR) {
            Err(rustix::io::Errno::EXIST) => {}
            handle => {
                let handle = handle?;
                shm::unlink(&name)?;
                ftruncate(&handle, size as u64)?;
                return Ok(handle.into());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_sides_see_the_same() {
        let own = Memory::new(100_000).unwrap();
        let other = Memory::from_handle(own.handle().try_clone_to_owned().unwrap(), 100_000).unwrap();
        other.write(0, &[7; 100_000]).unwrap();
        let mut seen = vec![0; 100_000];
        own.read(0, &mut seen).unwrap();
        assert!(seen.iter().all(|byte| *byte == 7));
        assert!(own.read(99_999, &mut [0; 1]).is_ok() && own.read(99_999, &mut [0; 2]).is_err());
    }

    #[test]
    fn its_size_is_final() {
        let memory = Memory::new(100_000).unwrap();
        assert!(rustix::fs::ftruncate(memory.handle(), 0).is_err());
        assert!(rustix::fs::ftruncate(memory.handle(), 1 << 30).is_err());
        assert!(memory.write(0, &vec![0; memory.size() + 1]).is_err());
        assert!(memory.read(0, &mut vec![0; memory.size() + 1]).is_err());
        let handle = || memory.handle().try_clone_to_owned().unwrap();
        assert!(Memory::from_handle(handle(), 1 << 30).is_err());
        assert!(Memory::from_handle(handle(), 0).is_err());
    }
}
