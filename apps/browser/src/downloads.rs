//! Files that are being saved, each on a thread of its own.

use crate::pages::{Waker, Whose, next_id};
use crate::platform;
use spook_engine::{Download, Url};
use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

pub type DownloadId = u64;

/// Files that are not complete have this at the end of their name.
const PART: &str = "part";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Running,
    Done(PathBuf),
    Failed(String),
    Stopped,
}

pub struct Item {
    pub id: DownloadId,
    pub name: String,
    pub url: Url,
    pub size: Option<u64>,
    /// Those of private windows are forgotten along with them.
    pub whose: Whose,
    shared: Arc<Progress>,
    /// Whether the user was told that it ended.
    is_told: bool,
}

#[derive(Default)]
struct Progress {
    received: AtomicU64,
    is_stopped: AtomicBool,
    /// Where it is written to.
    part: Mutex<Option<PathBuf>>,
    end: Mutex<Option<Result<PathBuf, String>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Item {
    pub fn received(&self) -> u64 {
        self.shared.received.load(Ordering::Relaxed)
    }

    /// From 0 to 1, if that is known.
    pub fn progress(&self) -> Option<f32> {
        let size = self.size.filter(|size| *size > 0)?;
        Some((self.received() as f64 / size as f64).min(1.0) as f32)
    }

    pub fn status(&self) -> Status {
        match &*lock(&self.shared.end) {
            Some(Ok(path)) => Status::Done(path.clone()),
            _ if self.shared.is_stopped.load(Ordering::Relaxed) => Status::Stopped,
            Some(Err(error)) => Status::Failed(error.clone()),
            None => Status::Running,
        }
    }

    pub fn is_running(&self) -> bool {
        self.status() == Status::Running
    }
}

/// The newest is last.
#[derive(Default)]
pub struct Downloads {
    pub list: Vec<Item>,
}

impl Downloads {
    /// Saves a file in a directory, under a name that is still free there.
    /// `wake` is called once that is over.
    pub fn start(&mut self, download: Download, directory: PathBuf, whose: Whose, wake: Waker) {
        let shared = Arc::<Progress>::default();
        let progress = shared.clone();
        let Download { url, name, size, body } = download;
        let item = Item { id: next_id(), name: name.clone(), url, size, whose, shared, is_told: false };
        let run = move || {
            let result = save(body, &directory, &name, size, &progress).map_err(|error| error.to_string());
            if let Some(part) = lock(&progress.part).take() {
                // It is not there anymore if all went well.
                let _ = std::fs::remove_file(part);
            }
            *lock(&progress.end) = Some(result);
            wake();
        };
        if let Err(error) = std::thread::Builder::new().name("download".into()).spawn(run) {
            *lock(&item.shared.end) = Some(Err(error.to_string()));
        }
        self.list.push(item);
    }

    pub fn get(&self, id: DownloadId) -> Option<&Item> {
        self.list.iter().find(|item| item.id == id)
    }

    /// Those that a window shows.
    pub fn seen(&self, whose: Whose) -> impl DoubleEndedIterator<Item = &Item> {
        self.list.iter().filter(move |item| item.whose == whose)
    }

    pub fn running(&self) -> usize {
        self.list.iter().filter(|item| item.is_running()).count()
    }

    /// Those that ended since the last call.
    pub fn ended(&mut self) -> Vec<&Item> {
        let ended = |item: &&mut Item| !item.is_told && !item.is_running();
        let told = |item: &mut Item| item.is_told = true;
        let ids: Vec<_> = self.list.iter_mut().filter(ended).map(|item| (item.id, told(item)).0).collect();
        self.list.iter().filter(|item| ids.contains(&item.id)).collect()
    }

    /// Also removes what is there of it, as its thread may wait for the server
    /// until the browser ends.
    pub fn stop(&self, id: DownloadId) {
        if let Some(item) = self.get(id).filter(|item| item.is_running()) {
            let mut part = lock(&item.shared.part);
            item.shared.is_stopped.store(true, Ordering::Relaxed);
            if let Some(part) = part.take() {
                // It may have ended just now.
                let _ = std::fs::remove_file(part);
            }
        }
    }

    pub fn stop_all(&self) {
        self.list.iter().for_each(|item| self.stop(item.id));
    }

    /// Forgets those that ended. The files stay.
    pub fn clear(&mut self, whose: Whose) {
        self.list.retain(|item| item.is_running() || item.whose != whose);
    }

    /// Stops and forgets those of private windows once there are none, or those
    /// of a space that is gone.
    pub fn forget(&mut self, whose: Whose) {
        self.seen(whose).for_each(|item| self.stop(item.id));
        self.list.retain(|item| item.whose != whose);
    }
}

fn save(
    mut body: impl Read,
    directory: &Path,
    name: &str,
    size: Option<u64>,
    progress: &Progress,
) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(directory)?;
    let stopped = || std::io::Error::other("it was stopped");
    // Whoever stops it finds the file, or there is none.
    let mut shared = lock(&progress.part);
    if progress.is_stopped.load(Ordering::Relaxed) {
        return Err(stopped());
    }
    let (mut file, part) = create(directory, &format!("{name}.{PART}"))?;
    *shared = Some(part.clone());
    drop(shared);
    // Systems warn before they run what came from the internet.
    if let Err(error) = platform::mark_as_foreign(&part) {
        eprintln!("could not mark a file as downloaded: {error}");
    }
    let mut buffer = vec![0; 128 * 1024];
    let mut received = 0;
    loop {
        let count = match body.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        if progress.is_stopped.load(Ordering::Relaxed) {
            return Err(stopped());
        }
        file.write_all(&buffer[..count])?;
        received += count as u64;
        progress.received.store(received, Ordering::Relaxed);
    }
    if size.is_some_and(|size| received < size) {
        return Err(std::io::Error::other("the connection was lost"));
    }
    file.sync_all()?;
    drop(file);
    // Nothing may take the name in the meantime, so it is taken with an empty
    // file first.
    let (_, path) = create(directory, name)?;
    if let Err(error) = std::fs::rename(&part, &path) {
        let _ = std::fs::remove_file(&path);
        return Err(error);
    }
    Ok(path)
}

/// Makes a file that was not there before, with a number if the name is taken.
fn create(directory: &Path, name: &str) -> std::io::Result<(File, PathBuf)> {
    let (stem, end) = match name.find('.').filter(|at| *at > 0 && name.matches('.').count() <= 2) {
        Some(at) => name.split_at(at),
        None => name.rsplit_once('.').map_or((name, ""), |(stem, _)| name.split_at(stem.len())),
    };
    for number in 1..1000 {
        let name = if number == 1 { name.to_owned() } else { format!("{stem} ({number}){end}") };
        let path = directory.join(name);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            result => return result.map(|file| (file, path)),
        }
    }
    Err(ErrorKind::AlreadyExists.into())
}

/// A size for people.
pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1000 {
        return format!("{bytes} bytes");
    }
    let mut value = bytes as f64 / 1000.0;
    let mut unit = 0;
    while value >= 999.5 && unit + 1 < UNITS.len() {
        value /= 1000.0;
        unit += 1;
    }
    let digits = usize::from(value < 9.95 && unit > 0);
    format!("{value:.digits$} {}", UNITS[unit])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn directory(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("spook-downloads-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        path
    }

    fn download(name: &str, size: Option<u64>, body: impl Read + Send + 'static) -> Download {
        let url = Url::parse("https://a.example/file").unwrap();
        Download { url, name: name.into(), size, body: Box::new(body) }
    }

    fn wait(downloads: &Downloads) {
        let end = Instant::now() + Duration::from_secs(10);
        while downloads.running() > 0 {
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn names(directory: &Path) -> Vec<String> {
        let entries = std::fs::read_dir(directory).unwrap().flatten();
        let mut names: Vec<_> = entries.map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    #[test]
    fn files_never_replace_others() {
        let directory = directory("names");
        let mut downloads = Downloads::default();
        for text in ["one", "two", "three"] {
            let body = download("a.tar.gz", Some(text.len() as u64), text.as_bytes());
            downloads.start(body, directory.clone(), Whose::Space(0), Arc::new(|| {}));
            wait(&downloads);
        }
        assert_eq!(names(&directory), ["a (2).tar.gz", "a (3).tar.gz", "a.tar.gz"]);
        assert_eq!(std::fs::read_to_string(directory.join("a (2).tar.gz")).unwrap(), "two");
        assert_eq!(downloads.ended().len(), 3);
        assert_eq!(downloads.ended().len(), 0);
        assert_eq!(downloads.list[0].status(), Status::Done(directory.join("a.tar.gz")));
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn nothing_is_left_of_what_did_not_work() {
        struct Endless;
        impl Read for Endless {
            fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
                std::thread::sleep(Duration::from_millis(1));
                Ok(buffer.len().min(10))
            }
        }
        let directory = directory("failed");
        let mut downloads = Downloads::default();
        downloads.start(
            download("cut", Some(9), &b"short"[..]),
            directory.clone(),
            Whose::Space(0),
            Arc::new(|| {}),
        );
        wait(&downloads);
        assert_eq!(downloads.list[0].status(), Status::Failed("the connection was lost".into()));
        downloads.start(download("long", None, Endless), directory.clone(), Whose::Private, Arc::new(|| {}));
        while downloads.list[1].received() == 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(names(&directory), ["long.part"]);
        downloads.stop_all();
        assert_eq!(downloads.list[1].status(), Status::Stopped);
        assert!(names(&directory).is_empty());
        downloads.forget(Whose::Private);
        assert_eq!(downloads.list.len(), 1);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn what_is_stopped_is_gone_even_if_the_server_is_silent() {
        struct Silent(std::sync::mpsc::Receiver<()>);
        impl Read for Silent {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                let _ = self.0.recv();
                Ok(0)
            }
        }
        let directory = directory("silent");
        for is_forgotten in [false, true] {
            let mut downloads = Downloads::default();
            let (speaks, hears) = std::sync::mpsc::channel();
            let (ends, ended) = std::sync::mpsc::channel();
            let wake = Arc::new(move || _ = ends.send(()));
            let body = download("secret", None, Silent(hears));
            downloads.start(body, directory.clone(), Whose::Private, wake);
            let end = Instant::now() + Duration::from_secs(10);
            while !directory.is_dir() || names(&directory).is_empty() {
                assert!(Instant::now() < end);
                std::thread::sleep(Duration::from_millis(2));
            }
            if is_forgotten {
                downloads.forget(Whose::Private);
            } else {
                downloads.stop(downloads.list[0].id);
            }
            // The browser may end now.
            assert!(names(&directory).is_empty(), "{is_forgotten}");
            drop(speaks);
            ended.recv_timeout(Duration::from_secs(10)).unwrap();
            assert!(names(&directory).is_empty(), "{is_forgotten}");
        }
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn sizes_are_short() {
        let sizes = [
            (0, "0 bytes"),
            (1500, "2 KB"),
            (999_900, "1.0 MB"),
            (12_340_000, "12 MB"),
            (4_200_000_000, "4.2 GB"),
        ];
        for (bytes, text) in sizes {
            assert_eq!(size(bytes), text);
        }
    }
}
