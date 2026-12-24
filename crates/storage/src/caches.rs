//! The caches of <https://w3c.github.io/ServiceWorker/#cache-objects>, without
//! scripts.
//!
//! Every storage key has a file and a queue. One thread at a time does what is
//! in the queue, in order, so nothing here needs to care about others.

use crate::lock;
use crate::record::{self, Answer, Asked, List};
use redb::{
    Database, Durability, Error, ReadTransaction, ReadableDatabase, ReadableTable, TableDefinition,
    WriteTransaction,
};
use spook_databases::{Name, file_name, key_of};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::hash::{BuildHasher, RandomState};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};
use url::Url;

/// The names of caches by their numbers, which grow.
const NAMES: TableDefinition<u64, &[u8]> = TableDefinition::new("names");
/// Caches without a name, which are removed once no script has them.
const DOOMED: TableDefinition<u64, ()> = TableDefinition::new("doomed");
/// Requests and responses without bodies, by the cache and the number of the
/// entry, which grows.
const ENTRIES: TableDefinition<(u64, u64), &[u8]> = TableDefinition::new("entries");
/// The same by the address without query and fragment.
const PLACES: TableDefinition<(u64, &str, u64), ()> = TableDefinition::new("places");
/// Bodies by the number of the entry, in parts.
const BODIES: TableDefinition<(u64, u32), &[u8]> = TableDefinition::new("bodies");
/// The next number for anything, and how much everything counts for.
const NUMBERS: TableDefinition<&str, u64> = TableDefinition::new("numbers");

/// How long a part of a body is. With what the file adds, this fills pages of
/// 64 KiB, while a long value would take up to twice its size.
const PART: usize = 65_000;

/// How long to wait for more to do before everything is saved and closed.
const PATIENCE: Duration = Duration::from_secs(1);

/// Responses of others count for a multiple of this.
const STEP: u64 = 4 << 20;

/// How requests are compared: `CacheQueryOptions`.
#[derive(Clone, Debug, Default)]
pub struct Query {
    pub asked: Asked,
    pub ignores_search: bool,
    pub ignores_method: bool,
    pub ignores_vary: bool,
}

/// Why something was not stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// It would be too much.
    Quota,
    /// Two of what was given are for the same request.
    Twice,
    /// Everything was cleared since the cache was opened.
    Gone,
}

type Work = Box<dyn FnOnce(&mut Store) + Send>;

/// The caches of everyone, by storage key.
#[derive(Default)]
pub struct Caches {
    directory: Option<PathBuf>,
    origins: Mutex<HashMap<String, Arc<Origin>>>,
    /// Nobody can guess what this makes of anything.
    secret: Arc<RandomState>,
}

/// The caches of one storage key.
pub struct Origin {
    /// None if they are only in memory.
    path: Option<PathBuf>,
    queue: Mutex<Queue>,
    changed: Condvar,
    store: Mutex<Store>,
    charged: Arc<AtomicU64>,
    is_clearing: AtomicBool,
}

#[derive(Default)]
struct Queue {
    work: VecDeque<Work>,
    is_running: bool,
    /// Whether someone waits until everything is saved.
    is_urgent: bool,
}

/// A cache that a script has. It stays, even without a name, until this is
/// dropped.
pub struct Cache {
    pub origin: Arc<Origin>,
    pub id: u64,
}

impl Drop for Cache {
    fn drop(&mut self) {
        let id = self.id;
        self.origin.run(move |store| store.release(id));
    }
}

impl Caches {
    pub fn new(directory: Option<PathBuf>) -> Self {
        Self { directory, ..Self::default() }
    }

    pub fn origin(&self, key: &str) -> Arc<Origin> {
        let mut origins = lock(&self.origins);
        if let Some(origin) = origins.get(key) {
            return origin.clone();
        }
        let path = self.directory.as_ref().zip(file_name(key)).map(|(directory, file)| directory.join(file));
        let charged = Arc::<AtomicU64>::default();
        let store = Store {
            path: path.clone(),
            disk: None,
            is_dirty: false,
            next: 1,
            held: HashMap::new(),
            doomed: HashSet::new(),
            charged: charged.clone(),
            secret: self.secret.clone(),
        };
        let origin = Arc::new(Origin {
            path,
            queue: Mutex::default(),
            changed: Condvar::new(),
            store: Mutex::new(store),
            charged,
            is_clearing: AtomicBool::new(false),
        });
        if origin.path.as_ref().is_some_and(|path| path.exists()) {
            // How much there is counts for everything that is stored.
            origin.run(|store| _ = store.open_file());
        }
        origins.insert(key.to_owned(), origin.clone());
        origin
    }

    /// See [`crate::Stores::sizes`].
    pub fn sizes(&self) -> BTreeMap<String, u64> {
        let files = self.directory.as_ref().and_then(|directory| std::fs::read_dir(directory).ok());
        let known = |file: std::fs::DirEntry| {
            Some((key_of(file.file_name().to_str()?)?, file.metadata().ok()?.len()))
        };
        let mut sizes: BTreeMap<String, u64> =
            files.into_iter().flatten().flatten().filter_map(known).collect();
        for (key, origin) in lock(&self.origins).iter() {
            if origin.is_clearing.load(Ordering::Acquire) {
                sizes.remove(key);
            } else if origin.path.is_none() {
                sizes.insert(key.clone(), origin.charged());
            }
        }
        sizes.retain(|_, size| *size > 0);
        sizes
    }

    /// Waits until everything that is done so far would survive a crash.
    pub fn finish(&self) {
        let origins: Vec<_> = lock(&self.origins).values().cloned().collect();
        origins.iter().for_each(|origin| origin.finish());
    }
}

impl Origin {
    /// Does something with the caches in another thread, after everything that
    /// was asked for before.
    pub fn run(self: &Arc<Self>, work: impl FnOnce(&mut Store) + Send + 'static) {
        let mut queue = lock(&self.queue);
        queue.work.push_back(Box::new(work));
        if queue.is_running {
            self.changed.notify_all();
            return;
        }
        let own = self.clone();
        let thread = std::thread::Builder::new().name("caches".to_owned());
        queue.is_running = thread.spawn(move || own.work()).is_ok();
        if !queue.is_running {
            // Slow is better than never.
            let work = std::mem::take(&mut queue.work);
            drop(queue);
            let mut store = lock(&self.store);
            work.into_iter().for_each(|work| work(&mut store));
            store.close();
        }
    }

    fn work(&self) {
        let mut store = lock(&self.store);
        let mut queue = lock(&self.queue);
        let mut last = Instant::now();
        loop {
            if let Some(work) = queue.work.pop_front() {
                drop(queue);
                // One that fails must not stop the others.
                let work = std::panic::AssertUnwindSafe(|| work(&mut store));
                _ = std::panic::catch_unwind(work);
                queue = lock(&self.queue);
                last = Instant::now();
                continue;
            }
            let rest = PATIENCE.saturating_sub(last.elapsed());
            if rest.is_zero() || queue.is_urgent {
                drop(queue);
                store.close();
                queue = lock(&self.queue);
                if queue.work.is_empty() {
                    break;
                }
                continue;
            }
            queue = self.changed.wait_timeout(queue, rest).unwrap_or_else(PoisonError::into_inner).0;
        }
        // Whoever starts the next thread has to wait for the store.
        queue.is_running = false;
        queue.is_urgent = false;
        self.changed.notify_all();
    }

    fn finish(&self) {
        let mut queue = lock(&self.queue);
        while queue.is_running {
            queue.is_urgent = true;
            self.changed.notify_all();
            queue = self.changed.wait(queue).unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Removes everything. Caches that scripts still have are empty then and
    /// take nothing any more.
    pub fn clear(self: &Arc<Self>) {
        self.is_clearing.store(true, Ordering::Release);
        self.charged.store(0, Ordering::Release);
        let own = self.clone();
        self.run(move |store| {
            store.remove();
            own.is_clearing.store(false, Ordering::Release);
        });
    }

    /// What [`Store::size`] was last.
    pub fn charged(&self) -> u64 {
        self.charged.load(Ordering::Acquire)
    }
}

/// The file of a storage key, while it is open, and what scripts have of it.
pub struct Store {
    path: Option<PathBuf>,
    disk: Option<Arc<Database>>,
    is_dirty: bool,
    /// Numbers are never used again, not even after everything was cleared.
    next: u64,
    /// How often scripts have a cache.
    held: HashMap<u64, usize>,
    /// Those of them that have no name any more.
    doomed: HashSet<u64>,
    charged: Arc<AtomicU64>,
    secret: Arc<RandomState>,
}

/// An address without its fragment, and that without its query.
fn places(url: &str) -> (&str, &str) {
    let whole = url.split('#').next().unwrap_or(url);
    (whole, whole.split('?').next().unwrap_or(whole))
}

/// All values of a header, joined.
fn combined(headers: &List, name: &str) -> Option<String> {
    let values = headers.iter().filter(|(known, _)| known.eq_ignore_ascii_case(name));
    let values: Vec<&str> = values.map(|(_, value)| value.as_str()).collect();
    (!values.is_empty()).then(|| values.join(", "))
}

impl Query {
    /// <https://w3c.github.io/ServiceWorker/#request-matches-cached-item>
    fn matches(&self, asked: &Asked, answer: &Answer) -> bool {
        if !self.ignores_method && self.asked.method != "GET" {
            return false;
        }
        let (own, other) = (places(&self.asked.url), places(&asked.url));
        if if self.ignores_search { own.1 != other.1 } else { own.0 != other.0 } {
            return false;
        }
        // Whether others vary their answers is not for scripts to know.
        if self.ignores_vary || answer.is_hidden() {
            return true;
        }
        let vary = combined(&answer.headers, "vary").unwrap_or_default();
        vary.split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .all(|name| name != "*" && combined(&asked.headers, name) == combined(&self.asked.headers, name))
    }
}

/// An entry and its number.
type Found = (u64, Asked, Answer);

fn read_body(bodies: &impl ReadableTable<(u64, u32), &'static [u8]>, entry: u64) -> Result<Vec<u8>, Error> {
    let mut body = Vec::new();
    for part in bodies.range((entry, 0)..=(entry, u32::MAX))? {
        body.extend_from_slice(part?.1.value());
    }
    Ok(body)
}

/// The entries of a cache that match, the oldest first.
fn find(
    entries: &impl ReadableTable<(u64, u64), &'static [u8]>,
    places: &impl ReadableTable<(u64, &'static str, u64), ()>,
    cache: u64,
    query: Option<&Query>,
    most: usize,
) -> Result<Vec<Found>, Error> {
    let mut found = Vec::new();
    let read =
        |entry: u64, bytes: &[u8]| record::read(bytes).map(|(_, asked, answer)| (entry, asked, answer));
    let Some(query) = query else {
        for item in entries.range((cache, 0)..=(cache, u64::MAX))?.take(most) {
            let (key, value) = item?;
            found.extend(read(key.value().1, value.value()));
        }
        return Ok(found);
    };
    let place = self::places(&query.asked.url).1;
    for item in places.range((cache, place, 0)..=(cache, place, u64::MAX))? {
        let entry = item?.0.value().2;
        let Some(value) = entries.get((cache, entry))? else { continue };
        found.extend(read(entry, value.value()).filter(|(_, asked, answer)| query.matches(asked, answer)));
        if found.len() >= most {
            break;
        }
    }
    Ok(found)
}

/// Removes entries, and returns how much less there is.
fn remove(writes: &WriteTransaction, cache: u64, found: &[u64]) -> Result<u64, Error> {
    let (mut entries, mut places) = (writes.open_table(ENTRIES)?, writes.open_table(PLACES)?);
    let mut bodies = writes.open_table(BODIES)?;
    let mut less = 0;
    for entry in found {
        if let Some(old) = entries.remove((cache, *entry))?
            && let Some((charge, asked, _)) = record::read(old.value())
        {
            less += charge;
            places.remove((cache, self::places(&asked.url).1, *entry))?;
        }
        bodies.retain_in((*entry, 0)..=(*entry, u32::MAX), |_, _| false)?;
    }
    Ok(less)
}

impl Store {
    fn open_file(&mut self) -> Result<Arc<Database>, Error> {
        if let Some(disk) = &self.disk {
            return Ok(disk.clone());
        }
        let disk = Arc::new(spook_databases::open_file(self.path.as_deref())?);
        let writes = disk.begin_write()?;
        let doomed: Vec<u64> = {
            // Nobody can read a table before it is there.
            writes.open_table(NAMES)?;
            writes.open_table(ENTRIES)?;
            writes.open_table(PLACES)?;
            writes.open_table(BODIES)?;
            let numbers = writes.open_table(NUMBERS)?;
            self.next = self.next.max(numbers.get("next")?.map_or(0, |next| next.value()));
            let doomed = writes.open_table(DOOMED)?;
            let all = doomed.iter()?.map(|item| Ok(item?.0.value()));
            all.collect::<Result<_, Error>>()?
        };
        writes.commit()?;
        self.disk = Some(disk.clone());
        // Those that scripts had when the browser ended, or crashed.
        for cache in doomed {
            if !self.held.contains_key(&cache) {
                self.erase(cache)?;
            }
        }
        let size = self.size()?;
        self.charged.store(size, Ordering::Release);
        Ok(disk)
    }

    fn reads(&mut self) -> Result<ReadTransaction, Error> {
        Ok(self.open_file()?.begin_read()?)
    }

    /// Changes something, or nothing if it is refused. `change` returns how much
    /// more there is, and how much less.
    fn write<R>(
        &mut self,
        change: impl FnOnce(&WriteTransaction, &mut u64) -> Result<Result<(u64, u64), R>, Error>,
    ) -> Result<Result<(), R>, Error> {
        let disk = self.open_file()?;
        let mut writes = disk.begin_write()?;
        writes.set_durability(Durability::None)?;
        let mut next = self.next;
        let (more, less) = match change(&writes, &mut next)? {
            Ok(change) => change,
            Err(refusal) => {
                writes.abort()?;
                return Ok(Err(refusal));
            }
        };
        let size = {
            let mut numbers = writes.open_table(NUMBERS)?;
            let size = numbers.get("size")?.map_or(0, |size| size.value());
            let size = (size + more).saturating_sub(less);
            numbers.insert("size", size)?;
            numbers.insert("next", next)?;
            size
        };
        writes.commit()?;
        (self.next, self.is_dirty) = (next, true);
        self.charged.store(size, Ordering::Release);
        Ok(Ok(()))
    }

    /// How many bytes everything counts for. Scripts may know this, as it says
    /// nothing about how large the responses of others are.
    pub fn size(&mut self) -> Result<u64, Error> {
        // It is not worth a file.
        if self.disk.is_none() && self.path.as_ref().is_none_or(|path| !path.exists()) {
            return Ok(0);
        }
        Ok(self.reads()?.open_table(NUMBERS)?.get("size")?.map_or(0, |size| size.value()))
    }

    /// The caches in the order in which they were made.
    pub fn names(&mut self) -> Result<Vec<(u64, Name)>, Error> {
        if self.disk.is_none() && self.path.as_ref().is_none_or(|path| !path.exists()) {
            return Ok(Vec::new());
        }
        let names = self.reads()?.open_table(NAMES)?;
        let units = |bytes: &[u8]| bytes.as_chunks::<2>().0.iter().map(|b| u16::from_be_bytes(*b)).collect();
        let all = names.iter()?.map(|item| {
            let (id, name) = item?;
            Ok((id.value(), units(name.value())))
        });
        all.collect()
    }

    fn find_cache(&mut self, name: &Name) -> Result<Option<u64>, Error> {
        Ok(self.names()?.into_iter().find(|(_, known)| known == name).map(|(id, _)| id))
    }

    /// The number of a cache, which is made if there is none. It has to be given
    /// back with a [`Cache`].
    pub fn open(&mut self, name: &Name) -> Result<u64, Error> {
        let id = match self.find_cache(name)? {
            Some(id) => id,
            None => {
                let id = self.next;
                let bytes: Vec<u8> = name.iter().flat_map(|unit| unit.to_be_bytes()).collect();
                let made = self.write::<()>(|writes, next| {
                    *next += 1;
                    writes.open_table(NAMES)?.insert(id, &bytes[..])?;
                    Ok(Ok((bytes.len() as u64, 0)))
                });
                _ = made?;
                id
            }
        };
        *self.held.entry(id).or_default() += 1;
        Ok(id)
    }

    /// Takes the name from a cache. Returns whether there was one.
    pub fn delete(&mut self, name: &Name) -> Result<bool, Error> {
        let Some(id) = self.find_cache(name)? else { return Ok(false) };
        _ = self.write::<()>(|writes, _| {
            writes.open_table(NAMES)?.remove(id)?;
            writes.open_table(DOOMED)?.insert(id, ())?;
            Ok(Ok((0, name.len() as u64 * 2)))
        })?;
        if self.held.contains_key(&id) {
            self.doomed.insert(id);
        } else {
            self.erase(id)?;
        }
        Ok(true)
    }

    /// Removes a cache without a name.
    fn erase(&mut self, id: u64) -> Result<(), Error> {
        _ = self.write::<()>(|writes, _| {
            let all: Vec<u64> = {
                let entries = writes.open_table(ENTRIES)?;
                let all = entries.range((id, 0)..=(id, u64::MAX))?.map(|item| Ok(item?.0.value().1));
                all.collect::<Result<_, Error>>()?
            };
            writes.open_table(DOOMED)?.remove(id)?;
            Ok(Ok((0, remove(writes, id, &all)?)))
        })?;
        Ok(())
    }

    fn release(&mut self, id: u64) {
        let Some(count) = self.held.get_mut(&id) else { return };
        *count -= 1;
        if *count > 0 {
            return;
        }
        self.held.remove(&id);
        if self.doomed.remove(&id)
            && let Err(error) = self.erase(id)
        {
            eprintln!("could not remove a cache: {error}");
        }
    }

    /// Whether a cache that a script has is still there.
    fn is_there(&self, id: u64) -> bool {
        self.held.contains_key(&id)
    }

    /// The requests and responses of a cache that match, or all of them, the
    /// oldest first.
    pub fn find(
        &mut self,
        id: u64,
        query: Option<&Query>,
        most: usize,
        with_bodies: bool,
    ) -> Result<Vec<(Asked, Answer)>, Error> {
        if !self.is_there(id) {
            return Ok(Vec::new());
        }
        let reads = self.reads()?;
        let (entries, places) = (reads.open_table(ENTRIES)?, reads.open_table(PLACES)?);
        let bodies = reads.open_table(BODIES)?;
        let found = find(&entries, &places, id, query, most)?;
        let complete = |(entry, asked, mut answer): Found| {
            if with_bodies && answer.body.is_some() {
                answer.body = Some(read_body(&bodies, entry)?.into());
            }
            Ok((asked, answer))
        };
        found.into_iter().map(complete).collect()
    }

    /// The first response that matches in any cache, or in the one with a name.
    pub fn find_anywhere(&mut self, name: Option<&Name>, query: &Query) -> Result<Option<Answer>, Error> {
        for (id, own) in self.names()? {
            if name.is_some_and(|name| *name != own) {
                continue;
            }
            *self.held.entry(id).or_default() += 1;
            let found = self.find(id, Some(query), 1, true);
            self.release(id);
            if let Some((_, answer)) = found?.pop() {
                return Ok(Some(answer));
            }
        }
        Ok(None)
    }

    /// Stores all of these or none. `most` is how much everything may count for.
    pub fn put(
        &mut self,
        id: u64,
        items: &[(Asked, Answer)],
        most: u64,
    ) -> Result<Result<(), Refusal>, Error> {
        if !self.is_there(id) {
            return Ok(Err(Refusal::Gone));
        }
        let query = |asked: &Asked| Query { asked: asked.clone(), ..Query::default() };
        for (at, (asked, _)) in items.iter().enumerate() {
            let query = query(asked);
            if items[..at].iter().any(|(asked, answer)| query.matches(asked, answer)) {
                return Ok(Err(Refusal::Twice));
            }
        }
        let (secret, size) = (self.secret.clone(), self.size()?);
        self.write(|writes, next| {
            let (mut more, mut less) = (0, 0);
            for (asked, answer) in items {
                let entry = *next;
                *next += 1;
                let old: Vec<u64> = {
                    let (entries, places) = (writes.open_table(ENTRIES)?, writes.open_table(PLACES)?);
                    let found = find(&entries, &places, id, Some(&query(asked)), usize::MAX)?;
                    found.into_iter().map(|(entry, ..)| entry).collect()
                };
                less += remove(writes, id, &old)?;
                let charge = charge(&secret, asked, answer);
                more += charge;
                // This is before anything is written, which is what takes long.
                if (size + more).saturating_sub(less) > most {
                    return Ok(Err(Refusal::Quota));
                }
                let bytes = record::write(charge, asked, answer);
                writes.open_table(ENTRIES)?.insert((id, entry), &bytes[..])?;
                writes.open_table(PLACES)?.insert((id, places(&asked.url).1, entry), ())?;
                let mut bodies = writes.open_table(BODIES)?;
                for (part, bytes) in (0..).zip(answer.body.iter().flat_map(|body| body.chunks(PART))) {
                    bodies.insert((entry, part), bytes)?;
                }
            }
            Ok(Ok((more, less)))
        })
    }

    /// Removes what matches. Returns whether there was anything.
    pub fn remove_matching(&mut self, id: u64, query: &Query) -> Result<bool, Error> {
        if !self.is_there(id) {
            return Ok(false);
        }
        let reads = self.reads()?;
        let (entries, places) = (reads.open_table(ENTRIES)?, reads.open_table(PLACES)?);
        let found = find(&entries, &places, id, Some(query), usize::MAX)?;
        let found: Vec<u64> = found.into_iter().map(|(entry, ..)| entry).collect();
        if !found.is_empty() {
            _ = self.write::<()>(|writes, _| Ok(Ok((0, remove(writes, id, &found)?))))?;
        }
        Ok(!found.is_empty())
    }

    /// Saves everything and closes the file, which goes away if it has nothing.
    fn close(&mut self) {
        if self.path.is_none() {
            return;
        }
        let Some(disk) = self.disk.take() else { return };
        if self.is_dirty
            && let Err(error) = disk.begin_write().map_err(Error::from).and_then(|w| Ok(w.commit()?))
        {
            eprintln!("could not save caches: {error}");
        }
        self.is_dirty = false;
        let is_empty = |disk: &Database| {
            let reads = disk.begin_read()?;
            let (names, doomed) = (reads.open_table(NAMES)?, reads.open_table(DOOMED)?);
            Ok::<_, Error>(names.first()?.is_none() && doomed.first()?.is_none())
        };
        if is_empty(&disk).unwrap_or(false) {
            drop(disk);
            self.remove_file();
        }
    }

    fn remove(&mut self) {
        self.disk = None;
        self.held.clear();
        self.doomed.clear();
        self.is_dirty = false;
        self.charged.store(0, Ordering::Release);
        self.remove_file();
    }

    fn remove_file(&self) {
        if let Some(path) = &self.path
            && let Err(error) = std::fs::remove_file(path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!("could not remove {}: {error}", path.display());
        }
    }
}

/// How much an entry counts for.
///
/// A site may store what others answered, but not know how long that is, as this
/// could say whether someone is logged in there. So it counts for whole steps.
/// Where they begin is secret and the same for everything from there, so that
/// asking often does not tell more than asking once.
fn charge(secret: &RandomState, asked: &Asked, answer: &Answer) -> u64 {
    let list = |list: &List| list.iter().map(|(name, value)| name.len() + value.len()).sum::<usize>();
    let request = asked.method.len() + asked.url.len() + list(&asked.headers) + list(&asked.others);
    let response = answer.url.len()
        + answer.status_text.len()
        + list(&answer.headers)
        + answer.body.as_ref().map_or(0, |body| body.len());
    let (request, response) = (request as u64, response as u64);
    if !answer.is_hidden() {
        return request + response;
    }
    let from = Url::parse(&answer.url).map(|url| url.origin().ascii_serialization()).unwrap_or_default();
    let shift = secret.hash_one(from) % STEP;
    request + (response + shift).div_ceil(STEP).max(1) * STEP
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    fn asked(url: &str) -> Asked {
        Asked { method: "GET".into(), url: url.into(), ..Asked::default() }
    }

    fn answer(kind: &str, length: usize) -> Answer {
        let body = Some(vec![7; length].into());
        Answer {
            kind: kind.into(),
            url: "https://b.example/x".into(),
            status: 200,
            body,
            ..Answer::default()
        }
    }

    fn query(url: &str) -> Query {
        Query { asked: asked(url), ..Query::default() }
    }

    fn name(name: &str) -> Name {
        name.encode_utf16().collect()
    }

    /// Does something with the caches and waits for it.
    fn with<T: Send + 'static>(
        origin: &Arc<Origin>,
        work: impl FnOnce(&mut Store) -> T + Send + 'static,
    ) -> T {
        let (sender, result) = channel();
        origin.run(move |store| _ = sender.send(work(store)));
        result.recv().unwrap()
    }

    fn open(origin: &Arc<Origin>, own: &str) -> Cache {
        let name = name(own);
        Cache { id: with(origin, move |store| store.open(&name).unwrap()), origin: origin.clone() }
    }

    fn put(cache: &Cache, items: Vec<(Asked, Answer)>, most: u64) -> Result<(), Refusal> {
        let id = cache.id;
        with(&cache.origin, move |store| store.put(id, &items, most).unwrap())
    }

    fn all(cache: &Cache) -> Vec<(Asked, Answer)> {
        let id = cache.id;
        with(&cache.origin, move |store| store.find(id, None, usize::MAX, true).unwrap())
    }

    #[test]
    fn what_is_stored_survives() {
        let directory = std::env::temp_dir().join(format!("spook-caches-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let caches = Caches::new(Some(directory.clone()));
        let cache = open(&caches.origin("https://a.example"), "a");
        let long = (asked("https://a.example/long?1#x"), answer("basic", 200_000));
        put(&cache, vec![long.clone(), (asked("https://a.example/"), answer("basic", 0))], u64::MAX).unwrap();
        let size = cache.origin.charged();
        caches.finish();
        drop((cache, caches));

        let caches = Caches::new(Some(directory.clone()));
        let origin = caches.origin("https://a.example");
        let cache = open(&origin, "a");
        assert_eq!((all(&cache)[0].clone(), origin.charged()), (long, size));
        assert_eq!(caches.sizes().len(), 1);

        // A deleted cache works for as long as someone has it.
        assert!(with(&origin, |store| store.delete(&name("a")).unwrap()));
        assert_eq!((all(&cache).len(), open(&origin, "a").id == cache.id), (2, false));
        drop(cache);
        assert_eq!(with(&origin, |store| store.size().unwrap()), 2);
        assert!(with(&origin, |store| store.delete(&name("a")).unwrap()));
        caches.finish();
        assert!(caches.sizes().is_empty() && std::fs::read_dir(&directory).unwrap().next().is_none());

        // Clearing leaves nothing, also for those who have a cache.
        let cache = open(&origin, "a");
        put(&cache, vec![(asked("https://a.example/"), answer("basic", 1))], u64::MAX).unwrap();
        origin.clear();
        assert!(caches.sizes().is_empty());
        let next = open(&origin, "a");
        assert_eq!((all(&cache).len(), all(&next).len(), next.id == cache.id), (0, 0, false));
        assert_eq!(put(&cache, Vec::new(), u64::MAX), Err(Refusal::Gone));
        drop((cache, next));
        caches.finish();
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn requests_match_as_specified() {
        let caches = Caches::default();
        let cache = open(&caches.origin("a"), "a");
        let with_header = |value: &str| Asked {
            headers: vec![("X-Own".into(), value.into())],
            ..asked("https://a.example/v")
        };
        let varies = Answer { headers: vec![("Vary".into(), "x-own".into())], ..answer("basic", 1) };
        for value in ["1", "2", "2"] {
            put(&cache, vec![(with_header(value), varies.clone())], u64::MAX).unwrap();
        }
        assert_eq!(all(&cache).len(), 2);
        let find = |query: Query| {
            let id = cache.id;
            with(&cache.origin, move |store| store.find(id, Some(&query), usize::MAX, false).unwrap().len())
        };
        assert_eq!(find(Query { asked: with_header("2"), ..Query::default() }), 1);
        assert_eq!(find(query("https://a.example/v#y")), 0);
        assert_eq!(find(Query { ignores_vary: true, ..query("https://a.example/v") }), 2);
        let search = |url| Query { ignores_vary: true, ignores_search: true, ..query(url) };
        assert_eq!((find(search("https://a.example/v?y")), find(search("https://a.example/vv"))), (2, 0));
        let post = Asked { method: "POST".into(), ..with_header("1") };
        assert_eq!(find(Query { asked: post.clone(), ..Query::default() }), 0);
        assert_eq!(find(Query { asked: post, ignores_method: true, ..Query::default() }), 1);
        let same = vec![(asked("https://a.example/"), answer("basic", 1)); 2];
        assert_eq!(put(&cache, same, u64::MAX), Err(Refusal::Twice));
        assert_eq!(all(&cache).len(), 2);
    }

    #[test]
    fn sizes_of_others_stay_secret() {
        let caches = Caches::default();
        let origin = caches.origin("a");
        let cache = open(&origin, "a");
        let before = origin.charged();
        let grows = |kind: &str, length| {
            put(&cache, vec![(asked("https://a.example/"), answer(kind, length))], u64::MAX).unwrap();
            origin.charged() - before - "GEThttps://a.example/".len() as u64
        };
        assert_eq!(grows("basic", 1000), 1000 + 19);
        for length in [0, 1, 1000, 100_000, 5 << 20] {
            let charge = grows("opaque", length);
            assert!(charge.is_multiple_of(STEP) && charge >= length as u64, "{charge} for {length}");
            assert!(charge <= length as u64 + 2 * STEP);
        }
        // The same answer always counts the same, wherever it is stored.
        let secret = RandomState::new();
        let (first, second) = (asked("https://a.example/1"), asked("https://a.example/2"));
        let opaque = answer("opaque", 1 << 20);
        assert_eq!(charge(&secret, &first, &opaque), charge(&secret, &second, &opaque));
        // Others also count when there is little room, and nothing changes then.
        let item = (asked("https://a.example/2"), answer("opaque", 1));
        assert_eq!(put(&cache, vec![item], origin.charged() + STEP - 1), Err(Refusal::Quota));
        assert_eq!(all(&cache).len(), 1);
    }
}
