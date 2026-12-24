//! The files that the browser keeps in the profile, next to those that the
//! engine has there for cookies and stored data.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
use std::thread::JoinHandle;

/// The directory for the user's profile. `SPOOK_PROFILE` names another one.
pub fn profile() -> Option<PathBuf> {
    let variable = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from);
    if let Some(path) = variable("SPOOK_PROFILE") {
        return Some(path);
    }
    let directory = if cfg!(target_os = "macos") {
        std::env::home_dir()?.join("Library/Application Support/Spook")
    } else if cfg!(windows) {
        variable("LOCALAPPDATA")?.join("Spook")
    } else {
        // <https://specifications.freedesktop.org/basedir-spec/latest/>
        let data = variable("XDG_DATA_HOME").filter(|path| path.is_absolute());
        data.or_else(|| Some(std::env::home_dir()?.join(".local/share")))?.join("spook")
    };
    Some(directory.join("Profile"))
}

/// Where files go that are downloaded, unless the user wants them elsewhere.
pub fn downloads() -> Option<PathBuf> {
    let home = std::env::home_dir()?;
    if cfg!(any(target_os = "macos", windows)) {
        return Some(home.join("Downloads"));
    }
    // <https://www.freedesktop.org/wiki/Software/xdg-user-dirs/>
    let configuration =
        std::env::var_os("XDG_CONFIG_HOME").map_or_else(|| home.join(".config"), PathBuf::from);
    let list = fs::read_to_string(configuration.join("user-dirs.dirs")).unwrap_or_default();
    let named = list.lines().find_map(|line| line.trim().strip_prefix("XDG_DOWNLOAD_DIR="));
    let named = named.map(|value| value.trim_matches('"')).map(|value| match value.strip_prefix("$HOME/") {
        Some(rest) => home.join(rest),
        None => PathBuf::from(value),
    });
    Some(named.filter(|path| path.is_absolute()).unwrap_or_else(|| home.join("Downloads")))
}

enum Job {
    Write(PathBuf, String),
    Run(Box<dyn FnOnce() + Send>),
    /// Says that everything before this is done.
    Tell(Sender<()>),
}

/// Reads and writes files by name. Writing happens on a thread of its own.
#[derive(Default)]
pub struct Store {
    directory: Option<PathBuf>,
    jobs: Option<Sender<Job>>,
    thread: Option<JoinHandle<()>>,
}

impl Store {
    /// Without a directory, nothing is kept. That also goes for a second
    /// browser with the same profile, as the first one has it.
    pub fn new(directory: Option<PathBuf>) -> Self {
        let Some(directory) = directory else { return Self::default() };
        let (jobs, todo) = channel::<Job>();
        let work = move || {
            for job in todo {
                match job {
                    Job::Write(path, text) => {
                        if let Err(error) = replace(&path, &text) {
                            eprintln!("could not save {}: {error}", path.display());
                        }
                    }
                    Job::Run(work) => work(),
                    // Nobody has to wait for this.
                    Job::Tell(who) => _ = who.send(()),
                }
            }
        };
        let thread = std::thread::Builder::new().name("store".into()).spawn(work).ok();
        Self { directory: Some(directory), jobs: Some(jobs), thread }
    }

    /// Where the files are, if they are kept.
    pub fn directory(&self) -> Option<&Path> {
        self.directory.as_deref()
    }

    /// Does something to the files, after everything that was written before.
    pub fn run(&self, work: impl FnOnce() + Send + 'static) {
        if let Some(jobs) = &self.jobs {
            // This only fails once the thread is gone.
            let _ = jobs.send(Job::Run(Box::new(work)));
        }
    }

    /// What a file has, or `None` if there is none.
    pub fn read(&self, name: &str) -> Option<String> {
        let path = self.directory.as_ref()?.join(name);
        match fs::read(&path) {
            Ok(bytes) => Some(String::from_utf8_lossy(&bytes).into_owned()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => {
                eprintln!("could not read {}: {error}", path.display());
                None
            }
        }
    }

    /// Reads what a file describes, or starts over without it.
    pub fn load<T: Default>(&self, name: &str, understand: impl Fn(&str) -> Option<T>) -> T {
        let Some(text) = self.read(name) else { return T::default() };
        understand(&text).unwrap_or_else(|| {
            eprintln!("could not understand {name}, so it is set aside");
            self.set_aside(name);
            T::default()
        })
    }

    pub fn write(&self, name: &str, text: String) {
        if let (Some(directory), Some(jobs)) = (&self.directory, &self.jobs) {
            // This only fails once the thread is gone.
            let _ = jobs.send(Job::Write(directory.join(name), text));
        }
    }

    /// Tells someone once everything until now is written.
    pub fn tell(&self, who: Sender<()>) {
        if let Some(jobs) = &self.jobs {
            // This only fails once the thread is gone, and then `who` is too.
            let _ = jobs.send(Job::Tell(who));
        }
    }

    /// Keeps a file that nothing here understands, under another name.
    fn set_aside(&self, name: &str) {
        if let Some(directory) = &self.directory {
            let _ = fs::rename(directory.join(name), directory.join(format!("{name}.unreadable")));
        }
    }
}

/// Waits until everything is written.
impl Drop for Store {
    fn drop(&mut self) {
        self.jobs = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Replaces a file at once, so that it is never half written. Only the user can
/// read it.
pub fn replace(path: &Path, text: &str) -> io::Result<()> {
    let temporary = path.with_extension("new");
    let _ = fs::remove_file(&temporary);
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.write(true).create_new(true).open(&temporary)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    fs::rename(&temporary, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_there_the_next_time() {
        let directory = std::env::temp_dir().join(format!("spook-store-{}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        let store = Store::new(Some(directory.clone()));
        assert_eq!(store.read("notes"), None);
        store.write("notes", "one".into());
        store.write("notes", "two".into());
        let (who, told) = channel();
        store.tell(who);
        told.recv().unwrap();
        assert_eq!(store.read("notes").as_deref(), Some("two"));
        drop(store);
        assert_eq!(Store::new(Some(directory.clone())).read("notes").as_deref(), Some("two"));
        fs::remove_dir_all(directory).unwrap();
        assert_eq!(Store::default().read("notes"), None);
    }
}
