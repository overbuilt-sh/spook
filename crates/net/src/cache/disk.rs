//! Answers on disk, one file for each.
//!
//! A file has a line with what makes it valid, one with its headers, one with
//! the headers of the request that matter, and then the body. Its name says
//! nothing about where it is from to others who could only list names.

use super::{Entry, Key, Unwanted};
use crate::private;
use crate::record;
use flate2::Crc;
use hyper::body::Bytes;
use spook_policy::Space;
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, SystemTime};

/// Changes with the format, so that files of another one are not read.
const VERSION: &str = "2";
/// How much all files may have together.
const LIMIT: u64 = 512 << 20;
/// The largest file.
const MAX_FILE: u64 = LIMIT / 8;

pub struct Disk {
    directory: PathBuf,
    /// Nothing if another process writes here.
    jobs: Option<Sender<Job>>,
}

enum Job {
    Write(Key, Arc<Entry>),
    Remove(Key),
    /// Removes all of these, and says so.
    Clear(Unwanted, Arc<AtomicBool>),
    /// This was used, so it should stay longer than others.
    Touch(Key),
    Finish(Sender<()>),
}

impl Disk {
    pub fn open(directory: &Path, may_write: bool) -> io::Result<Self> {
        private::make_directory(directory)?;
        let mut disk = Self { directory: directory.to_owned(), jobs: None };
        if may_write {
            let (jobs, todo) = channel();
            let directory = directory.to_owned();
            let work = move || Keeper { directory, files: HashMap::new(), size: 0 }.work(&todo);
            std::thread::Builder::new().name("cache".into()).spawn(work)?;
            disk.jobs = Some(jobs);
        }
        Ok(disk)
    }

    pub fn read(&self, key: &Key) -> Option<Entry> {
        let mut bytes = Vec::new();
        let file = File::open(self.directory.join(key.name())).ok()?;
        file.take(MAX_FILE).read_to_end(&mut bytes).ok()?;
        // Whatever is wrong with a file, the server still has the answer.
        let entry = decode(bytes, key);
        self.tell(if entry.is_some() { Job::Touch(key.clone()) } else { Job::Remove(key.clone()) });
        entry
    }

    pub fn write(&self, key: Key, entry: Arc<Entry>) {
        self.tell(Job::Write(key, entry));
    }

    pub fn remove(&self, key: Key) {
        self.tell(Job::Remove(key));
    }

    pub fn clear(&self, is_unwanted: Unwanted, is_done: Arc<AtomicBool>) {
        self.tell(Job::Clear(is_unwanted, is_done));
    }

    /// Waits until everything is written.
    pub fn finish(&self) {
        let (sender, done) = channel();
        self.tell(Job::Finish(sender));
        let _ = done.recv();
    }

    fn tell(&self, job: Job) {
        if let Some(jobs) = &self.jobs {
            // This only fails if the thread is gone, and then nothing is kept.
            let _ = jobs.send(job);
        }
    }
}

/// Writes files on a thread of its own, and removes the oldest if there are too
/// many.
struct Keeper {
    directory: PathBuf,
    /// The size of each, and when it was last used.
    files: HashMap<String, (u64, SystemTime)>,
    size: u64,
}

impl Keeper {
    fn work(mut self, todo: &Receiver<Job>) {
        self.look();
        for job in todo {
            match job {
                Job::Write(key, entry) => {
                    let name = key.name();
                    match self.replace(&name, &encode(&key, &entry), &entry.body) {
                        Ok(size) => {
                            self.note(name, size);
                            self.make_room(LIMIT);
                        }
                        // An old answer must not come back.
                        Err(_) => self.remove(&name),
                    }
                }
                Job::Remove(key) => self.remove(&key.name()),
                Job::Clear(is_unwanted, is_done) => {
                    self.clear(&is_unwanted);
                    is_done.store(true, Ordering::Release);
                }
                Job::Touch(key) => {
                    let (name, now) = (key.name(), SystemTime::now());
                    if let Some((_, used)) = self.files.get_mut(&name)
                        && now.duration_since(*used).is_ok_and(|age| age > Duration::from_secs(3600))
                    {
                        *used = now;
                        let file = OpenOptions::new().write(true).open(self.directory.join(name));
                        let _ = file.and_then(|file| file.set_modified(now));
                    }
                }
                Job::Finish(done) => _ = done.send(()),
            }
        }
    }

    /// Finds what is there from before.
    fn look(&mut self) {
        for file in fs::read_dir(&self.directory).into_iter().flatten().flatten() {
            let Ok(name) = file.file_name().into_string() else { continue };
            // Left from a crash.
            if name.starts_with('~') {
                let _ = fs::remove_file(file.path());
            } else if let Ok(about) = file.metadata() {
                self.size += about.len();
                self.files.insert(name, (about.len(), about.modified().unwrap_or(SystemTime::UNIX_EPOCH)));
            }
        }
        self.make_room(LIMIT);
    }

    /// Replaces a file at once, so that nobody reads half of one.
    fn replace(&self, name: &str, head: &str, body: &[u8]) -> io::Result<u64> {
        let size = (head.len() + body.len()) as u64;
        if size > MAX_FILE {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let temporary = self.directory.join(format!("~{name}"));
        let _ = fs::remove_file(&temporary);
        let mut file = private::options(OpenOptions::new().write(true).create_new(true)).open(&temporary)?;
        let written = file.write_all(head.as_bytes()).and_then(|()| file.write_all(body));
        let moved = written.and_then(|()| fs::rename(&temporary, self.directory.join(name)));
        if moved.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        moved.map(|()| size)
    }

    fn note(&mut self, name: String, size: u64) {
        self.size += size;
        if let Some((old, _)) = self.files.insert(name, (size, SystemTime::now())) {
            self.size -= old;
        }
    }

    fn remove(&mut self, name: &str) {
        if let Some((size, _)) = self.files.remove(name) {
            self.size -= size;
        }
        let _ = fs::remove_file(self.directory.join(name));
    }

    fn clear(&mut self, is_unwanted: &Unwanted) {
        let names: Vec<String> = self.files.keys().cloned().collect();
        for name in names {
            // What cannot be read is of no use either.
            if self.key(&name).is_none_or(|key| key.is_in(is_unwanted)) {
                self.remove(&name);
            }
        }
    }

    /// Reads whose answer a file has.
    fn key(&self, name: &str) -> Option<Key> {
        let mut line = String::new();
        let file = File::open(self.directory.join(name)).ok()?;
        BufReader::new(file.take(1 << 20)).read_line(&mut line).ok()?;
        Key::from_text(record::read(line.strip_suffix('\n')?).get(1)?)
    }

    fn make_room(&mut self, limit: u64) {
        if self.size <= limit {
            return;
        }
        let mut names: Vec<_> = self.files.iter().map(|(name, (_, used))| (*used, name.clone())).collect();
        names.sort_unstable();
        // Some more than needed, so that this does not happen each time.
        for (_, name) in names {
            if self.size <= limit / 10 * 9 {
                return;
            }
            self.remove(&name);
        }
    }
}

fn encode(key: &Key, entry: &Entry) -> String {
    let time = |time: SystemTime| {
        time.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_millis().to_string()
    };
    let headers: Vec<&str> = entry.headers.iter().flat_map(|(n, v)| [n.as_str(), v.as_str()]).collect();
    let varied = entry.varied.iter().flat_map(|(name, value)| match value {
        Some(value) => [name.as_str(), "1", value.as_str()],
        None => [name.as_str(), "0", ""],
    });
    let [first, second] = [record::write(&headers), record::write(&varied.collect::<Vec<_>>())];
    let mut sum = Crc::new();
    sum.update(first.as_bytes());
    sum.update(second.as_bytes());
    sum.update(&entry.body);
    let about = [
        VERSION,
        &key.text(),
        &entry.url,
        &entry.status.to_string(),
        &entry.status_text,
        &time(entry.asked),
        &time(entry.answered),
        &entry.body.len().to_string(),
        &sum.sum().to_string(),
        &(entry.space as u8).to_string(),
        &entry.arrived.to_string(),
    ];
    record::write(&about) + &first + &second
}

fn decode(bytes: Vec<u8>, key: &Key) -> Option<Entry> {
    let bytes = Bytes::from(bytes);
    let mut at = 0;
    let mut line = || {
        let end = at + bytes[at..].iter().position(|b| *b == b'\n')?;
        let line = str::from_utf8(&bytes[at..end]).ok()?;
        at = end + 1;
        Some((line, at))
    };
    let (about, start) = line()?;
    let (headers, _) = line()?;
    let (varied, end) = line()?;
    let [version, known, url, status, status_text, asked, answered, size, sum, space, arrived] =
        <[String; 11]>::try_from(record::read(about)).ok()?;
    let body = bytes.slice(end..);
    let mut own = Crc::new();
    own.update(&bytes[start..]);
    // Two keys may have the same name, however unlikely that is.
    let is_valid = version == VERSION
        && known == key.text()
        && size.parse() == Ok(body.len())
        && sum.parse() == Ok(own.sum());
    if !is_valid {
        return None;
    }
    let time = |text: &str| SystemTime::UNIX_EPOCH.checked_add(Duration::from_millis(text.parse().ok()?));
    let fields = |line: &str| if line.is_empty() { Vec::new() } else { record::read(line) };
    Some(Entry {
        url,
        status: status.parse().ok()?,
        status_text,
        headers: fields(headers)
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| (pair[0].clone(), pair[1].clone()))
            .collect(),
        varied: fields(varied)
            .as_chunks::<3>()
            .0
            .iter()
            .map(|field| (field[0].clone(), (field[1] == "1").then(|| field[2].clone())))
            .collect(),
        body,
        arrived: arrived.parse().ok()?,
        asked: time(&asked)?,
        answered: time(&answered)?,
        space: Space::ALL.into_iter().find(|known| (*known as u8).to_string() == space)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(name: &str) -> Key {
        Key {
            partition: "https://a.org".into(),
            with_credentials: true,
            url: format!("https://b.org/{name}"),
        }
    }

    fn entry(body: &'static [u8]) -> Entry {
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        Entry {
            url: "https://b.org/".to_owned(),
            status: 200,
            status_text: "O\tK".to_owned(),
            headers: vec![("etag".into(), "\"\u{e9}\n\"".into()), ("empty".into(), String::new())],
            varied: vec![("cookie".into(), None), ("accept".into(), Some("*/*".into()))],
            body: Bytes::from_static(body),
            arrived: 3,
            asked: time,
            answered: time + Duration::from_millis(5),
            space: Space::Local,
        }
    }

    #[test]
    fn files_come_back_unless_something_is_wrong() {
        let known = entry(b"\n\xff\0body");
        let mut bytes = encode(&key("a"), &known).into_bytes();
        bytes.extend_from_slice(&known.body);
        assert_eq!(decode(bytes.clone(), &key("a")), Some(known));
        assert_eq!(decode(bytes.clone(), &key("b")), None);
        for end in 0..bytes.len() {
            assert_eq!(decode(bytes[..end].to_vec(), &key("a")), None);
        }
        *bytes.last_mut().unwrap() ^= 1;
        assert_eq!(decode(bytes, &key("a")), None);
        let bare = Entry { headers: Vec::new(), varied: Vec::new(), body: Bytes::new(), ..entry(b"") };
        assert_eq!(decode(encode(&key("a"), &bare).into_bytes(), &key("a")), Some(bare));
    }

    #[test]
    fn the_oldest_files_make_room() {
        let directory = std::env::temp_dir().join(format!("spook-cache-room-{}", std::process::id()));
        private::make_directory(&directory).unwrap();
        let mut keeper = Keeper { directory: directory.clone(), files: HashMap::new(), size: 0 };
        for (index, name) in ["a", "b", "c", "d"].into_iter().enumerate() {
            let size = keeper.replace(name, "", &[0; 100]).unwrap();
            keeper.note(name.to_owned(), size);
            keeper.files.get_mut(name).unwrap().1 =
                SystemTime::UNIX_EPOCH + Duration::from_secs(index as u64);
        }
        keeper.files.get_mut("a").unwrap().1 = SystemTime::now();
        keeper.make_room(400);
        assert_eq!(keeper.files.len(), 4);
        keeper.make_room(300);
        let mut left: Vec<_> = fs::read_dir(&directory).unwrap().map(|f| f.unwrap().file_name()).collect();
        left.sort();
        assert_eq!((left, keeper.size), (vec!["a".into(), "d".into()], 200));
        fs::remove_dir_all(directory).unwrap();
    }
}
