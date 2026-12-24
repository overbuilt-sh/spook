//! Cookies and stored data on disk, between launches.
//!
//! Only what a host asks to keep is kept: see [`crate::Page::with_profile`]. The
//! process that has this gives pages what is theirs, see [`crate::Services`].

use crate::network::lock;
use spook_databases::{file_name, key_of};
use spook_net::private::{self, make_directory};
use spook_net::{Client, Cookies};
use spook_storage::{Archive, DIRECTORIES, Folder};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// What there is in the directory. The rest of it belongs to the host.
pub const FILES: [&str; 8] = [
    "cookies",
    "strict-hosts",
    "storage",
    "cache",
    DIRECTORIES[0],
    DIRECTORIES[1],
    DIRECTORIES[2],
    DIRECTORIES[3],
];

/// Changes are written at most this often.
pub const INTERVAL: Duration = Duration::from_secs(1);
/// Larger files are not ours.
const MAX_FILE: u64 = 64 << 20;

pub struct Profile {
    directory: PathBuf,
    writer: Option<Writer>,
    /// Which versions of cookies and strict hosts were written, and when.
    saved: Mutex<([u64; 2], Option<Instant>)>,
    /// Files that are there but could not be read. They are left alone, as
    /// writing them would lose what they have.
    unreadable: Mutex<HashSet<PathBuf>>,
}

/// Writes files on a thread of its own, in order.
struct Writer {
    jobs: Option<Sender<Job>>,
    thread: Option<JoinHandle<()>>,
    /// Held for as long as this writes, so that others do not.
    lock: File,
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
            saved: Mutex::default(),
            unreadable: Mutex::default(),
        })
    }

    pub fn is_kept(&self) -> bool {
        self.writer.is_some()
    }

    /// See [`crate::Browser::lock`].
    pub fn lock(&self) -> Option<File> {
        self.writer.as_ref()?.lock.try_clone().ok()
    }

    /// Answers of servers that can be used again. Without them, everything
    /// still works.
    pub fn client(&self) -> Client {
        let cookies = Arc::new(self.cookies());
        Client::with_cache(cookies.clone(), &self.directory.join("cache"), self.is_kept()).unwrap_or_else(
            |error| {
                eprintln!("could not open the cache: {error}");
                Client::new(cookies)
            },
        )
    }

    fn cookies(&self) -> Cookies {
        let cookies = Cookies::default();
        cookies.restore(&self.read(&self.directory.join("cookies")));
        cookies.strict.restore(&self.read(&self.directory.join("strict-hosts")));
        cookies
    }

    /// The `localStorage` of a storage key.
    pub fn area(&self, key: &str) -> String {
        self.area_file(key).map(|path| self.read(&path)).unwrap_or_default()
    }

    pub fn write_area(&self, key: &str, text: String) {
        if let Some(path) = self.area_file(key) {
            self.write(path, text);
        }
    }

    /// What a file has, or nothing if there is none or it cannot be read.
    fn read(&self, path: &Path) -> String {
        match read(path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
            Err(error) => {
                eprintln!("could not read {}: {error}", path.display());
                lock(&self.unreadable).insert(path.to_owned());
                String::new()
            }
        }
    }

    fn write(&self, path: PathBuf, text: String) {
        if let Some(writer) = &self.writer
            && !lock(&self.unreadable).contains(&path)
        {
            writer.write(path, text);
        }
    }

    fn area_file(&self, key: &str) -> Option<PathBuf> {
        file_name(key).map(|name| self.directory.join("storage").join(name))
    }

    /// Where databases, caches and files are, if this process may write there.
    pub fn archives(&self) -> Option<[Arc<dyn Archive>; 4]> {
        let folder = |name| Arc::new(Folder::new(self.directory.join(name))) as Arc<dyn Archive>;
        self.is_kept().then(|| DIRECTORIES.map(folder))
    }

    /// How large the files of all storage keys are.
    pub fn area_sizes(&self) -> HashMap<String, u64> {
        let files = fs::read_dir(self.directory.join("storage")).into_iter().flatten().flatten();
        let known =
            |file: fs::DirEntry| Some((key_of(file.file_name().to_str()?)?, file.metadata().ok()?.len()));
        files.filter_map(known).collect()
    }

    /// Removes the file of a storage key, even if it cannot be read.
    pub fn forget_area(&self, key: &str) {
        if let (Some(writer), Some(path)) = (&self.writer, self.area_file(key)) {
            lock(&self.unreadable).remove(&path);
            writer.write(path, String::new());
        }
    }

    /// Writes what changed. Returns when to call this again, if it is too
    /// early now.
    pub fn save(&self, cookies: &Cookies, now: bool) -> Option<Instant> {
        self.writer.as_ref()?;
        let mut saved = lock(&self.saved);
        let (versions, old) = ([cookies.version(), cookies.strict.version()], saved.0);
        if versions == old {
            return None;
        }
        if let Some(last) = saved.1.filter(|last| !now && last.elapsed() < INTERVAL) {
            return Some(last + INTERVAL);
        }
        *saved = (versions, Some(Instant::now()));
        if versions[0] != old[0] {
            self.write(self.directory.join("cookies"), cookies.to_text());
        }
        if versions[1] != old[1] {
            self.write(self.directory.join("strict-hosts"), cookies.strict.to_text());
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
        Ok(Self { jobs: Some(jobs), thread: Some(thread), lock })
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
