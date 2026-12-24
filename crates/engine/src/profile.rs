//! Cookies and stored data on disk, between launches.
//!
//! Only what a host asks to keep is kept: see [`crate::Page::with_profile`].

use crate::network::Session;
use spook_bindings::{ServiceWorkers, StorageArea};
use spook_databases::{file_name, key_of};
use spook_net::private::{self, make_directory};
use spook_net::{Client, Cookies};
use spook_storage::{Archive, DIRECTORIES, Folder, Stores};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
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
    strict: Cell<u64>,
    storage: RefCell<HashMap<String, u64>>,
    saved: Cell<Option<Instant>>,
    /// Files that are there but could not be read. They are left alone, as
    /// writing them would lose what they have.
    unreadable: RefCell<HashSet<PathBuf>>,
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
        for name in DIRECTORIES {
            make_directory(&directory.join(name))?;
        }
        let lock = private::options(OpenOptions::new().write(true).create(true).truncate(false))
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
            strict: Cell::new(0),
            storage: RefCell::default(),
            saved: Cell::new(None),
            unreadable: RefCell::default(),
        })
    }

    pub fn is_kept(&self) -> bool {
        self.writer.is_some()
    }

    /// Answers of servers that can be used again. Without them, everything
    /// still works.
    fn client(&self) -> Client {
        let cookies = Arc::new(self.cookies());
        Client::with_cache(cookies.clone(), &self.directory.join("cache"), self.is_kept()).unwrap_or_else(
            |error| {
                eprintln!("could not open the cache: {error}");
                Client::new(cookies)
            },
        )
    }

    pub fn cookies(&self) -> Cookies {
        let cookies = Cookies::default();
        cookies.restore(&self.read(&self.directory.join("cookies")));
        cookies.strict.restore(&self.read(&self.directory.join("strict-hosts")));
        cookies
    }

    pub fn storage(&self, origin: &str) -> StorageArea {
        let text = self.storage_file(origin).map(|path| self.read(&path)).unwrap_or_default();
        StorageArea::from_text(&text)
    }

    /// What a file has, or nothing if there is none or it cannot be read.
    fn read(&self, path: &Path) -> String {
        match read(path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
            Err(error) => {
                eprintln!("could not read {}: {error}", path.display());
                self.unreadable.borrow_mut().insert(path.to_owned());
                String::new()
            }
        }
    }

    fn write(&self, writer: &Writer, path: PathBuf, text: String) {
        if !self.unreadable.borrow().contains(&path) {
            writer.write(path, text);
        }
    }

    /// Where the data of an origin is.
    fn storage_file(&self, origin: &str) -> Option<PathBuf> {
        file_name(origin).map(|name| self.directory.join("storage").join(name))
    }

    /// Where databases and caches are kept, if this process may write there.
    pub fn stores(&self) -> Stores {
        let folder = |name| Arc::new(Folder::new(self.directory.join(name))) as Arc<dyn Archive>;
        Stores::new(self.is_kept().then(|| DIRECTORIES.map(folder)))
    }

    /// How large the files of all storage keys are.
    pub fn storage_sizes(&self) -> HashMap<String, u64> {
        let files = fs::read_dir(self.directory.join("storage")).into_iter().flatten().flatten();
        let known =
            |file: fs::DirEntry| Some((key_of(file.file_name().to_str()?)?, file.metadata().ok()?.len()));
        files.filter_map(known).collect()
    }

    /// Removes the file of a storage key, even if it cannot be read.
    pub fn forget(&self, key: &str) {
        if let (Some(writer), Some(path)) = (&self.writer, self.storage_file(key)) {
            self.unreadable.borrow_mut().remove(&path);
            writer.write(path, String::new());
        }
    }

    /// Writes what changed. Returns when to call this again, if it is too
    /// early now.
    pub fn save(&self, session: &Session, now: bool) -> Option<Instant> {
        let writer = self.writer.as_ref()?;
        let version = session.client.cookies.version();
        let strict = session.client.cookies.strict.version();
        let areas = session.storage.borrow();
        let mut saved = self.storage.borrow_mut();
        let is_new = |origin: &String, area: &Rc<StorageArea>| {
            area.version() != saved.get(origin).copied().unwrap_or(0)
        };
        let changed: Vec<_> = areas.iter().filter(|(origin, area)| is_new(origin, area)).collect();
        if version == self.cookies.get() && strict == self.strict.get() && changed.is_empty() {
            return None;
        }
        if let Some(last) = self.saved.get().filter(|last| !now && last.elapsed() < INTERVAL) {
            return Some(last + INTERVAL);
        }
        self.saved.set(Some(Instant::now()));
        if version != self.cookies.replace(version) {
            self.write(writer, self.directory.join("cookies"), session.client.cookies.to_text());
        }
        if strict != self.strict.replace(strict) {
            self.write(writer, self.directory.join("strict-hosts"), session.client.cookies.strict.to_text());
        }
        for (origin, area) in changed {
            saved.insert(origin.clone(), area.version());
            if let Some(path) = self.storage_file(origin) {
                self.write(writer, path, area.to_text());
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

fn read(path: &Path) -> io::Result<String> {
    let mut bytes = Vec::new();
    File::open(path)?.take(MAX_FILE + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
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
    let mut file = private::options(OpenOptions::new().write(true).create_new(true)).open(&temporary)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    fs::rename(&temporary, path)
}

impl Session {
    pub fn with_profile(profile: Profile) -> Self {
        let mut session = Self::default();
        session.client = profile.client();
        session.stores = Arc::new(profile.stores());
        session.services = Arc::new(ServiceWorkers::new(session.stores.clone()));
        session.profile = Some(profile);
        session
    }

    /// The `localStorage` of an origin.
    pub fn storage(&self, origin: &str) -> Rc<StorageArea> {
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
        self.services.stop();
        self.stores.finish();
    }
}
