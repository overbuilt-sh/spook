//! Files that are being saved, each on a thread of its own.

use crate::history::now;
use crate::pages::{Waker, Whose, next_id};
use crate::platform;
use serde_json::{Value, json};
use spook_engine::{Download, StartsAgain, Url};
use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

pub type DownloadId = u64;

pub const FILE: &str = "downloads.json";
/// How many of each space are kept once they ended.
const MOST: usize = 200;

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
    /// Those of private windows are forgotten along with them.
    pub whose: Whose,
    /// When it was started, in seconds since 1970.
    time: u64,
    /// Whether it is from before the browser was started.
    pub is_old: bool,
    /// Whether the file with the list has it as it ended.
    is_kept: bool,
    shared: Arc<Progress>,
    /// Whether the user was told that it ended.
    is_told: bool,
}

#[derive(Default)]
struct Progress {
    received: AtomicU64,
    /// Of all of it, if that is known. It can be another one after it started again.
    size: Mutex<Option<u64>>,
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

    pub fn size(&self) -> Option<u64> {
        *lock(&self.shared.size)
    }

    /// From 0 to 1, if that is known.
    pub fn progress(&self) -> Option<f32> {
        let size = self.size().filter(|size| *size > 0)?;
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

    /// How the list is written. Paths that are no text are left out.
    fn to_value(&self) -> Option<Value> {
        let (kind, detail) = match self.status() {
            Status::Running => return None,
            Status::Done(path) => ("done", path.to_str()?.to_owned()),
            Status::Failed(error) => ("failed", error),
            Status::Stopped => ("stopped", String::new()),
        };
        let mut url = self.url.clone();
        if matches!(url.scheme(), "http" | "https" | "file") {
            // Nothing keeps passwords. This fails if there cannot be any.
            let _ = (url.set_username(""), url.set_password(None));
        } else if let Ok(short) = Url::parse(&format!("{}:", url.scheme())) {
            // The others can have the whole file in them.
            url = short;
        }
        Some(json!({
            "name": self.name, "url": url.as_str(), "size": self.size(), "received": self.received(),
            "time": self.time, "end": kind, "detail": detail,
        }))
    }

    fn from_value(value: &Value, whose: Whose) -> Option<Self> {
        let text = |name: &str| value[name].as_str().map(str::to_owned);
        let detail = text("detail").unwrap_or_default();
        let end = match value["end"].as_str()? {
            "done" => Ok(PathBuf::from(detail)),
            _ => Err(detail),
        };
        let shared = Progress {
            received: value["received"].as_u64().unwrap_or(0).into(),
            size: value["size"].as_u64().into(),
            is_stopped: (value["end"] == "stopped").into(),
            end: Mutex::new(Some(end)),
            ..Progress::default()
        };
        Some(Self {
            id: next_id(),
            name: text("name")?,
            url: Url::parse(value["url"].as_str()?).ok()?,
            whose,
            time: value["time"].as_u64().unwrap_or(0),
            is_old: true,
            is_kept: true,
            shared: Arc::new(shared),
            is_told: true,
        })
    }
}

/// The newest is last.
#[derive(Default)]
pub struct Downloads {
    pub list: Vec<Item>,
    /// Whose list lost something since it was written.
    shorter: Vec<Whose>,
}

impl Downloads {
    /// Saves a file in a directory, under a name that is still free there.
    /// `wake` is called once that is over.
    pub fn start(&mut self, download: Download, directory: PathBuf, whose: Whose, wake: Waker) {
        let Download { url, name, size, body } = download;
        let shared = Arc::new(Progress { size: size.into(), ..Progress::default() });
        let progress = shared.clone();
        let item = Item {
            id: next_id(),
            name: name.clone(),
            url,
            whose,
            time: now(),
            is_old: false,
            is_kept: false,
            shared,
            is_told: false,
        };
        let run = move || {
            let result = save(body, &directory, &name, &progress).map_err(|error| error.to_string());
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

    /// Also removes what is there of it, as its thread may still wait for the
    /// server when the browser ends.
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

    /// Forgets those that ended and were started since a time. The files stay.
    pub fn clear_since(&mut self, whose: Whose, time: u64) {
        let before = self.list.len();
        self.list.retain(|item| item.is_running() || item.whose != whose || item.time < time);
        if self.list.len() < before {
            self.shorter.push(whose);
        }
    }

    /// Adds those that an earlier browser wrote, before all others.
    pub fn restore(&mut self, whose: Whose, text: &str) -> Option<()> {
        let value: Value = serde_json::from_str(text).ok()?;
        let all = value.get("downloads")?.as_array()?;
        let known = all.iter().filter_map(|value| Item::from_value(value, whose));
        self.list.splice(..0, known);
        Some(())
    }

    /// What to write about those that ended, if that is not what is written.
    /// The oldest are forgotten if there are too many.
    pub fn changed(&mut self, whose: Whose) -> Option<String> {
        let is_shorter = self.shorter.contains(&whose);
        self.shorter.retain(|other| *other != whose);
        let is_new = |item: &Item| item.whose == whose && !item.is_kept && !item.is_running();
        if !is_shorter && !self.list.iter().any(is_new) {
            return None;
        }
        let ended = self.seen(whose).filter(|item| !item.is_running()).count();
        let mut extra = ended.saturating_sub(MOST);
        self.list.retain(|item| {
            let goes = extra > 0 && item.whose == whose && !item.is_running();
            extra -= usize::from(goes);
            !goes
        });
        let mut all = Vec::new();
        for item in self.list.iter_mut().filter(|item| item.whose == whose) {
            // It may end just now, and is written the next time then.
            if !item.is_running() {
                item.is_kept = true;
                all.extend(item.to_value());
            }
        }
        Some(json!({ "version": 1, "downloads": all }).to_string())
    }

    /// Stops and forgets those of private windows once there are none, or those
    /// of a space that is gone.
    pub fn forget(&mut self, whose: Whose) {
        self.seen(whose).for_each(|item| self.stop(item.id));
        self.list.retain(|item| item.whose != whose);
        self.shorter.retain(|other| *other != whose);
    }
}

fn save(mut body: impl Read, directory: &Path, name: &str, progress: &Progress) -> std::io::Result<PathBuf> {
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
        let read = body.read(&mut buffer);
        // Its connection is free for others as soon as this lets go of it.
        if progress.is_stopped.load(Ordering::Relaxed) {
            return Err(stopped());
        }
        let count = match read {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => {
                let again = error.get_ref().and_then(|error| error.downcast_ref::<StartsAgain>());
                let Some(StartsAgain { size }) = again else { return Err(error) };
                // Nothing of the old one may stay.
                file.set_len(0)?;
                file.rewind()?;
                received = 0;
                progress.received.store(0, Ordering::Relaxed);
                *lock(&progress.size) = *size;
                continue;
            }
        };
        file.write_all(&buffer[..count])?;
        received += count as u64;
        progress.received.store(received, Ordering::Relaxed);
    }
    if lock(&progress.size).is_some_and(|size| received < size) {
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
    fn nothing_stays_of_what_starts_again() {
        struct Parts(Vec<Result<&'static str, Option<u64>>>);
        impl Read for Parts {
            fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
                match self.0.pop() {
                    Some(Ok(text)) => (&mut *buffer).write(text.as_bytes()),
                    Some(Err(size)) => Err(std::io::Error::other(StartsAgain { size })),
                    None => Ok(0),
                }
            }
        }
        let directory = directory("again");
        let mut downloads = Downloads::default();
        // The last part comes first.
        let parts = Parts(vec![Ok("rt"), Ok("sho"), Err(Some(5)), Ok("er one"), Ok("a much long")]);
        let body = download("file", Some(20), parts);
        downloads.start(body, directory.clone(), Whose::Space(0), Arc::new(|| {}));
        wait(&downloads);
        let path = directory.join("file");
        assert_eq!(downloads.list[0].status(), Status::Done(path.clone()));
        assert_eq!(std::fs::read_to_string(path).unwrap(), "short");
        assert_eq!((downloads.list[0].received(), downloads.list[0].size()), (5, Some(5)));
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
    fn what_is_stopped_lets_go_of_a_server_that_sends_nothing() {
        /// Like answers from the network of which nothing arrives.
        struct Quiet(std::sync::mpsc::Sender<()>);
        impl Read for Quiet {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                std::thread::sleep(Duration::from_millis(1));
                Err(ErrorKind::Interrupted.into())
            }
        }
        impl Drop for Quiet {
            fn drop(&mut self) {
                let _ = self.0.send(());
            }
        }
        let directory = directory("quiet");
        let mut downloads = Downloads::default();
        let (goes, gone) = std::sync::mpsc::channel();
        let body = download("quiet", None, Quiet(goes));
        downloads.start(body, directory.clone(), Whose::Space(0), Arc::new(|| {}));
        assert!(gone.recv_timeout(Duration::from_millis(50)).is_err());
        assert!(downloads.list[0].is_running());
        downloads.stop(downloads.list[0].id);
        gone.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(downloads.list[0].status(), Status::Stopped);
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn lists_survive() {
        let directory = directory("kept");
        let mut downloads = Downloads::default();
        let (space, other) = (Whose::Space(1), Whose::Space(2));
        let mut start = |name: &str, url: &str, size, whose| {
            let file = Download { url: Url::parse(url).unwrap(), ..download(name, size, &b"text"[..]) };
            downloads.start(file, directory.clone(), whose, Arc::new(|| {}));
            wait(&downloads);
        };
        start("a", "https://me:secret@a.example/a?b", Some(4), space);
        start("cut", "https://a.example/cut", Some(9), space);
        start("b", "data:text/plain,text", None, space);
        start("private", "https://a.example/private", None, Whose::Private);
        let text = downloads.changed(space).unwrap();
        assert!(!["secret", "me:", "plain", "private"].iter().any(|word| text.contains(word)), "{text}");
        assert_eq!((downloads.changed(space), downloads.changed(other)), (None, None));

        let mut back = Downloads::default();
        back.restore(space, &text).unwrap();
        let all: Vec<_> =
            back.seen(space).map(|item| (&*item.name, item.received(), item.status())).collect();
        let lost = Status::Failed("the connection was lost".into());
        let done = |name: &str| Status::Done(directory.join(name));
        assert_eq!(all, [("a", 4, done("a")), ("cut", 4, lost), ("b", 4, done("b"))]);
        assert_eq!((back.seen(other).count(), back.changed(space), back.ended().len()), (0, None, 0));
        // What cannot be understood does not take the rest along.
        let odd =
            r#"{"downloads":[1,{"end":"done"},{"name":"c","url":"https://a.example/","end":"stopped"}]}"#;
        back.restore(other, odd).unwrap();
        assert_eq!(back.seen(other).map(Item::status).collect::<Vec<_>>(), [Status::Stopped]);
        assert!(back.restore(other, "nothing").is_none());

        back.clear_since(space, now() + 1000);
        assert_eq!(back.changed(space), None);
        back.clear_since(space, 0);
        assert_eq!((back.seen(space).count(), back.seen(other).count()), (0, 1));
        assert_eq!(back.changed(space).as_deref(), Some(r#"{"downloads":[],"version":1}"#));
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn the_oldest_are_forgotten() {
        let one = |n: usize| json!({ "name": n.to_string(), "url": "https://a.example/", "end": "stopped" });
        let all: Vec<_> = (0..MOST + 5).map(one).collect();
        let mut downloads = Downloads::default();
        downloads.restore(Whose::Space(0), &json!({ "downloads": all }).to_string()).unwrap();
        downloads.list.last_mut().unwrap().is_kept = false;
        downloads.changed(Whose::Space(0)).unwrap();
        assert_eq!((downloads.list.len(), &*downloads.list[0].name), (MOST, "5"));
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
