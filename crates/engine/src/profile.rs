//! Cookies and stored data on disk, between launches.
//!
//! Only what a host asks to keep is kept: see [`crate::Page::with_profile`].

use crate::network::{Session, Storage};
use spook_bindings::StorageArea;
use spook_net::{Cookies, record};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Changes are written at most this often.
const INTERVAL: Duration = Duration::from_secs(1);
/// Larger files are not ours.
const MAX_FILE: u64 = 64 << 20;

pub struct Profile {
    directory: PathBuf,
    writer: Option<Writer>,
    /// Which versions were written.
    cookies: Cell<u64>,
    storage: RefCell<HashMap<String, u64>>,
    saved: Cell<Option<Instant>>,
}

/// Writes files on a thread of its own, in order.
struct Writer {
    jobs: Option<Sender<Job>>,
    thread: Option<JoinHandle<()>>,
    /// Held for as long as this writes, so that others do not.
    _lock: File,
}

enum Job {
    /// An empty file is removed.
    Write(PathBuf, String),
    Finish(Sender<()>),
}

impl Profile {
    /// Opens a directory, and makes it if there is none. If another process
    /// has it open, this one only reads.
    pub fn open(directory: &Path) -> io::Result<Self> {
        make_directory(directory)?;
        make_directory(&directory.join("storage"))?;
        let lock = private(OpenOptions::new().write(true).create(true).truncate(false))
            .open(directory.join("lock"))?;
        let writer = match lock.try_lock() {
            Ok(()) => Some(Writer::start(lock)?),
            Err(fs::TryLockError::WouldBlock) => None,
            Err(fs::TryLockError::Error(error)) => return Err(error),
        };
        Ok(Self {
            directory: directory.to_owned(),
            writer,
            cookies: Cell::new(0),
            storage: RefCell::default(),
            saved: Cell::new(None),
        })
    }

    pub fn is_kept(&self) -> bool {
        self.writer.is_some()
    }

    pub fn cookies(&self) -> Cookies {
        let cookies = Cookies::default();
        cookies.restore(&read(&self.directory.join("cookies")));
        cookies
    }

    pub fn storage(&self, origin: &str) -> StorageArea {
        let text = self.storage_file(origin).map(|path| read(&path)).unwrap_or_default();
        let pairs = text.lines().filter_map(|line| <[String; 2]>::try_from(record::read(line)).ok());
        StorageArea::new(pairs.map(|[key, value]| (key, value)).collect())
    }

    /// Where the data of an origin is. File names are limited to 255 bytes.
    fn storage_file(&self, origin: &str) -> Option<PathBuf> {
        let mut name = String::new();
        for byte in origin.bytes() {
            match byte {
                b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-' => name.push(byte.into()),
                byte => name += &format!("%{byte:02x}"),
            }
        }
        (name.len() <= 250).then(|| self.directory.join("storage").join(name))
    }

    /// Writes what changed. Returns when to call this again, if it is too
    /// early now.
    pub fn save(&self, session: &Session, now: bool) -> Option<Instant> {
        let writer = self.writer.as_ref()?;
        let version = session.cookies.version();
        let areas = session.storage.borrow();
        let mut saved = self.storage.borrow_mut();
        let is_new =
            |origin: &String, area: &Storage| area.version.get() != saved.get(origin).copied().unwrap_or(0);
        let changed: Vec<_> = areas.iter().filter(|(origin, area)| is_new(origin, area)).collect();
        if version == self.cookies.get() && changed.is_empty() {
            return None;
        }
        if let Some(last) = self.saved.get().filter(|last| !now && last.elapsed() < INTERVAL) {
            return Some(last + INTERVAL);
        }
        self.saved.set(Some(Instant::now()));
        if version != self.cookies.replace(version) {
            writer.write(self.directory.join("cookies"), session.cookies.to_text());
        }
        for (origin, area) in changed {
            saved.insert(origin.clone(), area.version.get());
            let lines = area.pairs.borrow().iter().map(|(key, value)| record::write(&[key, value])).collect();
            if let Some(path) = self.storage_file(origin) {
                writer.write(path, lines);
            }
        }
        None
    }

    /// Waits until everything is written.
    pub fn finish(&self) {
        let (sender, done) = channel();
        if let Some(jobs) = self.writer.as_ref().and_then(|writer| writer.jobs.as_ref())
            && jobs.send(Job::Finish(sender)).is_ok()
        {
            let _ = done.recv();
        }
    }
}

impl Writer {
    fn start(lock: File) -> io::Result<Self> {
        let (jobs, todo) = channel();
        let work = move || {
            for job in todo {
                match job {
                    Job::Write(path, text) => {
                        if let Err(error) = replace(&path, &text) {
                            eprintln!("could not save {}: {error}", path.display());
                        }
                    }
                    Job::Finish(done) => _ = done.send(()),
                }
            }
        };
        let thread = std::thread::Builder::new().name("profile".into()).spawn(work)?;
        Ok(Self { jobs: Some(jobs), thread: Some(thread), _lock: lock })
    }

    fn write(&self, path: PathBuf, text: String) {
        if let Some(jobs) = &self.jobs {
            // This only fails once the thread is gone.
            let _ = jobs.send(Job::Write(path, text));
        }
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.jobs = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// What a file has, or nothing if there is none or it cannot be read.
fn read(path: &Path) -> String {
    let mut bytes = Vec::new();
    match File::open(path).and_then(|file| file.take(MAX_FILE).read_to_end(&mut bytes)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            eprintln!("could not read {}: {error}", path.display());
        }
        _ => {}
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Replaces a file at once, so that it is never half written.
fn replace(path: &Path, text: &str) -> io::Result<()> {
    if text.is_empty() {
        return match fs::remove_file(path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        };
    }
    let Some(name) = path.file_name() else { return Ok(()) };
    // No name of an origin has a "~".
    let mut temporary = std::ffi::OsString::from("~");
    temporary.push(name);
    let temporary = path.with_file_name(temporary);
    // One may be left from a crash, with who knows what permissions.
    let _ = fs::remove_file(&temporary);
    let mut file = private(OpenOptions::new().write(true).create_new(true)).open(&temporary)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    fs::rename(&temporary, path)
}

/// Makes new files readable only by the user. Elsewhere than on Unix, that is
/// what the directories for application data are like.
fn private(options: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(options, 0o600);
    options
}

fn make_directory(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)?;
    // It may have been there before.
    #[cfg(unix)]
    fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    Ok(())
}

impl Session {
    pub fn with_profile(profile: Profile) -> Self {
        let cookies = Arc::new(profile.cookies());
        Self { cookies, region: RefCell::default(), storage: RefCell::default(), profile: Some(profile) }
    }

    /// The `localStorage` of an origin.
    pub fn storage(&self, origin: &str) -> Storage {
        let mut areas = self.storage.borrow_mut();
        let load = || self.profile.as_ref().map(|profile| profile.storage(origin)).unwrap_or_default();
        areas.entry(origin.to_owned()).or_insert_with(|| Rc::new(load())).clone()
    }

    /// See [`Profile::save`].
    pub fn save(&self, now: bool) -> Option<Instant> {
        self.profile.as_ref()?.save(self, now)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.save(true);
    }
}
