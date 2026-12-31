//! Answers that can be used again:
//! <https://www.rfc-editor.org/rfc/rfc9111>
//!
//! Pages of different sites do not share them, as each could find out what
//! the user did on the other from how long something takes:
//! <https://fetch.spec.whatwg.org/#http-cache-partitions>

mod control;
mod disk;
mod similar;

pub use control::{Freshness, may_be_kept};

use crate::{Response, ResponseKind, Times, Url};
use disk::Disk;
use hyper::body::Bytes;
use hyper::header::HeaderMap;
use sha2::{Digest, Sha256};
use similar::Rule;
use spook_policy::Space;
use std::collections::{HashMap, HashSet};
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};
use tokio::sync::watch;

/// How much is kept in memory, if it is not on disk as well.
const LIMIT: usize = 64 << 20;
/// How much if it is. This is for what several pages or frames ask for at about
/// the same time, as reading a file takes a millisecond.
const LIMIT_WITH_DISK: usize = 16 << 20;
/// How many answers of one address are compared if a server says that not all of
/// its query matters.
const MAX_SIMILAR: usize = 16;
/// How long a request waits for the answer to another one like it.
const PATIENCE: Duration = Duration::from_secs(20);
/// The largest answer that is kept there.
const MAX_BODY: usize = LIMIT / 4;

/// Requests with the same key can have the same answer.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    pub partition: String,
    /// Those without credentials must not see what others got with them.
    pub with_credentials: bool,
    pub url: String,
}

impl Key {
    pub fn new(partition: String, with_credentials: bool, url: &Url) -> Self {
        let mut url = url.clone();
        url.set_fragment(None);
        Self { partition, with_credentials, url: url.into() }
    }

    fn text(&self) -> String {
        format!("{} {} {}", self.partition, u8::from(self.with_credentials), self.url)
    }

    fn without_query(&self) -> Self {
        let url = self.url.split('?').next().unwrap_or_default().to_owned();
        Self { url, ..self.clone() }
    }

    fn is_in(&self, is_unwanted: &Unwanted) -> bool {
        Url::parse(&self.url).is_ok_and(|url| is_unwanted(&self.partition, &url))
    }

    /// The other way around.
    fn from_text(text: &str) -> Option<Self> {
        let mut parts = text.rsplitn(3, ' ');
        let (url, credentials, partition) = (parts.next()?, parts.next()?, parts.next()?);
        Some(Self {
            partition: partition.to_owned(),
            with_credentials: credentials == "1",
            url: url.to_owned(),
        })
    }

    /// The name of its file.
    fn name(&self) -> String {
        let hash = Sha256::digest(self.text());
        hash.iter().take(16).map(|byte| format!("{byte:02x}")).collect()
    }
}

/// An answer, complete and without its cookies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub url: String,
    pub status: u16,
    pub status_text: String,
    pub headers: Vec<(String, String)>,
    /// The headers of the request that the answer depends on.
    pub varied: Vec<(String, Option<String>)>,
    pub body: Bytes,
    /// How many bytes of the body the server sent.
    pub arrived: usize,
    pub asked: SystemTime,
    pub answered: SystemTime,
    /// Where the server was.
    pub space: Space,
}

impl Entry {
    pub fn new(response: &Response, request: &HeaderMap, asked: SystemTime) -> Self {
        let names = all(&response.headers, "vary").unwrap_or_default().to_ascii_lowercase();
        // These only say how a body comes, which is not kept like that:
        // <https://www.rfc-editor.org/rfc/rfc9842#section-6.2>
        let is_undone =
            |name: &str| matches!(name, "accept-encoding" | "available-dictionary" | "dictionary-id");
        let names = names.split(',').map(str::trim).filter(|name| !name.is_empty() && !is_undone(name));
        let is_cookie = |name: &str| name.eq_ignore_ascii_case("set-cookie");
        Self {
            url: response.url.to_string(),
            status: response.status,
            status_text: response.status_text.clone(),
            headers: response.headers.iter().filter(|(name, _)| !is_cookie(name)).cloned().collect(),
            varied: names.map(|name| (name.to_owned(), sent(request, name))).collect(),
            body: Bytes::new(),
            arrived: 0,
            asked,
            answered: SystemTime::now(),
            space: response.space,
        }
    }

    /// <https://www.rfc-editor.org/rfc/rfc9111#section-4.1>
    fn answers(&self, request: &HeaderMap) -> bool {
        self.varied.iter().all(|(name, value)| sent(request, name) == *value)
    }

    /// Takes over what the server says about an answer that did not change:
    /// <https://www.rfc-editor.org/rfc/rfc9111#section-3.2>
    pub fn renewed(&self, news: &Response, asked: SystemTime) -> Self {
        // These are about the message or its body, which there is none of.
        let is_about_body = |name: &str| {
            let names = [
                "connection",
                "content-encoding",
                "content-length",
                "content-range",
                "content-type",
                "keep-alive",
                "set-cookie",
                "transfer-encoding",
                "upgrade",
            ];
            names.iter().any(|known| known.eq_ignore_ascii_case(name))
        };
        let new: Vec<_> = news.headers.iter().filter(|(name, _)| !is_about_body(name)).collect();
        let is_replaced = |name: &str| new.iter().any(|(known, _)| known.eq_ignore_ascii_case(name));
        // An age that is not told again was that of the old answer.
        let is_old = |name: &str| name.eq_ignore_ascii_case("age") || is_replaced(name);
        let kept = self.headers.iter().filter(|(name, _)| !is_old(name));
        let headers = kept.chain(new.iter().copied()).cloned().collect();
        Self { headers, asked, answered: SystemTime::now(), ..self.clone() }
    }

    fn count(&self) -> Option<Arc<AtomicUsize>> {
        Some(Arc::new(self.arrived.into()))
    }

    /// Those of a request that the server answered with this being right still.
    pub fn times(&self, asked: Times) -> Times {
        Times { is_renewed: true, arrived: self.count(), ..asked }
    }

    pub fn response(&self, url: &Url) -> Response {
        Response {
            url: url.clone(),
            redirected: false,
            status: self.status,
            status_text: self.status_text.clone(),
            headers: self.headers.clone(),
            body: Vec::new(),
            kind: ResponseKind::Basic,
            referrer: None,
            times: Times { is_cached: true, arrived: self.count(), ..Times::default() },
            before: Vec::new(),
            is_anonymous: false,
            space: self.space,
            part: Vec::new(),
            rest: None,
        }
    }

    pub fn size(&self) -> usize {
        let headers = self.headers.iter().map(|(name, value)| name.len() + value.len() + 48);
        self.body.len() + headers.sum::<usize>() + 256
    }
}

/// Whether whoever asks does not want an answer from before without a question to
/// the server: <https://www.rfc-editor.org/rfc/rfc9111#section-5.2.1>
pub fn wants_news(request: &HeaderMap) -> bool {
    let values = request.get_all("cache-control").iter().filter_map(|value| value.to_str().ok());
    let mut parts = values.flat_map(|value| value.split(',')).map(str::trim);
    parts.any(|part| part.eq_ignore_ascii_case("max-age=0") || part.eq_ignore_ascii_case("no-cache"))
}

/// All values of a header, together.
pub fn all(headers: &[(String, String)], name: &str) -> Option<String> {
    let values = headers.iter().filter(|(known, _)| known.eq_ignore_ascii_case(name));
    values.map(|(_, value)| value.clone()).reduce(|all, next| all + ", " + &next)
}

fn sent(headers: &HeaderMap, name: &str) -> Option<String> {
    let text = |value: &hyper::header::HeaderValue| -> String {
        value.as_bytes().iter().map(|b| char::from(*b)).collect()
    };
    headers.get_all(name).iter().map(text).reduce(|all, next| all + ", " + &next)
}

/// Whether something has to go, by its partition and its address.
pub type Unwanted = Arc<dyn Fn(&str, &Url) -> bool + Send + Sync>;

#[derive(Default)]
struct Memory {
    /// Each with when it was last used, counted in uses of anything.
    entries: HashMap<Key, (Arc<Entry>, u64)>,
    size: usize,
    /// The last of those that are for other queries as well, by their address
    /// without one.
    similar: HashMap<Key, Vec<(Key, Rule)>>,
    /// Whether there is a disk that has them, too.
    is_on_disk: bool,
    uses: u64,
    /// Those that may still be on disk, but are not valid any more.
    removed: HashSet<Key>,
    /// Those that someone is asking about again.
    renewing: HashSet<Key>,
    /// What is still being removed from the disk, and whether that is done.
    clearing: Vec<(Unwanted, Arc<AtomicBool>)>,
    /// Counts how often that happened.
    clears: u64,
}

type Coming = Arc<Mutex<HashMap<Key, watch::Receiver<()>>>>;

/// While someone has this, others wait for the answer to the same request.
pub struct Turn {
    key: Key,
    coming: Coming,
    /// Dropping it wakes them.
    _sender: watch::Sender<()>,
}

impl Drop for Turn {
    fn drop(&mut self) {
        self.coming.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.key);
    }
}

/// Answers in memory, and on disk if there is a place for them.
#[derive(Default)]
pub struct Cache {
    memory: Mutex<Memory>,
    /// What others will soon have put in here.
    coming: Coming,
    disk: Option<Arc<Disk>>,
}

impl Cache {
    /// One that also uses a directory, which others only read.
    pub fn open(directory: &Path, may_write: bool) -> io::Result<Self> {
        let memory = Memory { is_on_disk: may_write, ..Memory::default() };
        let disk = Disk::open(directory, may_write)?;
        Ok(Self { memory: memory.into(), disk: Some(Arc::new(disk)), ..Self::default() })
    }

    fn lock(&self) -> MutexGuard<'_, Memory> {
        self.memory.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Announces a request, or waits until another one like it was answered.
    /// Its answer is in here then, if it may be kept.
    pub async fn take_turn(&self, key: &Key) -> Option<Turn> {
        let mut answered = {
            let mut coming = self.coming.lock().unwrap_or_else(PoisonError::into_inner);
            match coming.get(key) {
                Some(answered) => answered.clone(),
                None => {
                    let (sender, answered) = watch::channel(());
                    coming.insert(key.clone(), answered);
                    return Some(Turn { key: key.clone(), coming: self.coming.clone(), _sender: sender });
                }
            }
        };
        // This fails once the other one is done.
        let _ = tokio::time::timeout(PATIENCE, answered.changed()).await;
        None
    }

    /// The last answer to such a request, however old.
    pub async fn find(&self, key: &Key, request: &HeaderMap) -> Option<Arc<Entry>> {
        let known = self.lock().find(key);
        let entry = match known {
            Some(entry) => Some(entry),
            None => self.find_on_disk(key).await,
        };
        match entry {
            Some(entry) => entry.answers(request).then_some(entry),
            None => self.lock().find_similar(key, request),
        }
    }

    async fn find_on_disk(&self, key: &Key) -> Option<Arc<Entry>> {
        let (disk, asked) = (self.disk.clone()?, key.clone());
        let clears = {
            let mut memory = self.lock();
            memory.clearing.retain(|(_, is_done)| !is_done.load(Ordering::Acquire));
            if memory.clearing.iter().any(|(is_unwanted, _)| key.is_in(is_unwanted)) {
                return None;
            }
            memory.clears
        };
        let read = tokio::task::spawn_blocking(move || disk.read(&asked)).await;
        let entry = Arc::new(read.ok()??);
        let mut memory = self.lock();
        // Something may have happened in the meantime.
        if memory.removed.contains(key) || memory.clears != clears {
            return None;
        }
        if let Some(newer) = memory.find(key) {
            return Some(newer);
        }
        memory.add(key, &entry);
        Some(entry)
    }

    pub fn store(&self, key: Key, entry: Entry) {
        let entry = Arc::new(entry);
        let mut memory = self.lock();
        memory.removed.remove(&key);
        memory.add(&key, &entry);
        drop(memory);
        if let Some(disk) = &self.disk {
            if entry.is_useful() { disk.write(key, entry) } else { disk.remove(key) }
        }
    }

    pub fn remove(&self, key: Key) {
        let mut memory = self.lock();
        // Else those would be found instead.
        let similar = memory.similar_to(&key);
        for key in similar.into_iter().chain([key]) {
            memory.remove(&key);
            if let Some(disk) = &self.disk {
                memory.removed.insert(key.clone());
                disk.remove(key);
            }
        }
    }

    pub fn clear(&self, is_unwanted: Unwanted) {
        let mut memory = self.lock();
        let keys: Vec<Key> = memory.entries.keys().filter(|key| key.is_in(&is_unwanted)).cloned().collect();
        keys.iter().for_each(|key| memory.remove(key));
        if let Some(disk) = &self.disk {
            let is_done = Arc::new(AtomicBool::new(false));
            memory.clears += 1;
            memory.clearing.push((is_unwanted.clone(), is_done.clone()));
            disk.clear(is_unwanted, is_done);
        }
    }

    /// Waits until everything is on disk.
    pub fn finish(&self) {
        if let Some(disk) = &self.disk {
            disk.finish();
        }
    }

    /// Whether nobody else asks about this again yet.
    pub fn start_renewing(&self, key: &Key) -> bool {
        self.lock().renewing.insert(key.clone())
    }

    pub fn end_renewing(&self, key: &Key) {
        self.lock().renewing.remove(key);
    }
}

impl Memory {
    fn find(&mut self, key: &Key) -> Option<Arc<Entry>> {
        self.uses += 1;
        let (entry, used) = self.entries.get_mut(key)?;
        *used = self.uses;
        Some(entry.clone())
    }

    /// Those of the same address whose server says that they are for this query
    /// too, the last one first.
    fn similar_to(&self, key: &Key) -> Vec<Key> {
        let Some(known) = self.similar.get(&key.without_query()) else { return Vec::new() };
        let same =
            known.iter().rev().filter(|(other, rule)| other != key && rule.joins(&other.url, &key.url));
        same.map(|(other, _)| other.clone()).collect()
    }

    fn find_similar(&mut self, key: &Key, request: &HeaderMap) -> Option<Arc<Entry>> {
        if self.similar.is_empty() {
            return None;
        }
        let known = self.similar_to(key);
        known.iter().find_map(|key| self.find(key).filter(|entry| entry.answers(request)))
    }

    fn add(&mut self, key: &Key, entry: &Arc<Entry>) {
        self.remove(key);
        if entry.body.len() > MAX_BODY {
            return;
        }
        if let Some(rule) = Rule::of(&entry.headers) {
            let similar = self.similar.entry(key.without_query()).or_default();
            if similar.len() == MAX_SIMILAR {
                similar.remove(0);
            }
            similar.push((key.clone(), rule));
        }
        self.size += entry.size();
        self.uses += 1;
        self.entries.insert(key.clone(), (entry.clone(), self.uses));
        let limit = if self.is_on_disk { LIMIT_WITH_DISK } else { LIMIT };
        if self.size > limit {
            let mut keys: Vec<_> = self.entries.iter().map(|(key, (_, used))| (*used, key.clone())).collect();
            keys.sort_unstable_by_key(|(used, _)| *used);
            // Some more than needed, so that this does not happen each time.
            for (_, key) in keys {
                if self.size <= limit / 10 * 9 {
                    break;
                }
                self.remove(&key);
            }
        }
    }

    fn remove(&mut self, key: &Key) {
        if let Some((entry, _)) = self.entries.remove(key) {
            self.size -= entry.size();
            let address = key.without_query();
            if let Some(similar) = self.similar.get_mut(&address) {
                similar.retain(|(other, _)| other != key);
                if similar.is_empty() {
                    self.similar.remove(&address);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::runtime;

    #[test]
    fn little_stays_in_memory_of_what_is_on_disk() {
        let directory = std::env::temp_dir().join(format!("spook-cache-memory-{}", std::process::id()));
        let cache = Cache::open(&directory, true).unwrap();
        let url = |index: usize| Url::parse(&format!("https://a.test/{index}")).unwrap();
        let key = |index| Key::new("https://a.test".into(), false, &url(index));
        for index in 0..10 {
            let now = SystemTime::now();
            let entry = Entry {
                url: url(index).into(),
                status: 200,
                status_text: String::new(),
                headers: vec![("cache-control".to_owned(), "max-age=1000".to_owned())],
                varied: Vec::new(),
                body: vec![index as u8; 4 << 20].into(),
                arrived: 4 << 20,
                asked: now,
                answered: now,
                space: Space::Public,
            };
            cache.store(key(index), entry);
        }
        cache.finish();
        assert!(cache.lock().size <= LIMIT_WITH_DISK);
        for index in 0..10 {
            let found = runtime().block_on(cache.find(&key(index), &HeaderMap::new())).unwrap();
            assert_eq!((found.body.len(), found.body[0]), (4 << 20, index as u8));
            assert!(cache.lock().size <= LIMIT_WITH_DISK);
        }
        drop(cache);
        std::fs::remove_dir_all(directory).unwrap();
    }
}
