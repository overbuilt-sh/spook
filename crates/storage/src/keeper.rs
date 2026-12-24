//! What is the same for everything that sites store.
//!
//! Every storage key has a place of its own and a queue. One thread at a time
//! does what is in the queue, in order, so what is stored needs no locks.

use crate::lock;
use redb::Error;
use spook_databases::{file_name, key_of};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::hash::RandomState;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// How long to wait for more to do before everything is closed, and how long what
/// was done may stay unsaved.
const PATIENCE: Duration = Duration::from_secs(1);

/// What one storage key has of a kind.
pub trait Kept: Send + 'static {
    fn new(place: Place) -> Self;

    /// Finds out how much there is, which counts for everything that is stored.
    fn open(&mut self) -> Result<(), Error>;

    /// Makes sure that everything would survive a crash.
    fn save(&mut self);

    /// The same, and closes what can be opened again.
    fn close(&mut self);

    /// Removes everything.
    fn remove(&mut self);
}

/// Where to store things, and how much there is.
#[derive(Clone)]
pub struct Place {
    /// None if there is only memory.
    pub path: Option<PathBuf>,
    /// How many bytes everything counts for.
    pub charged: Arc<AtomicU64>,
    /// Nobody can guess what this makes of anything.
    pub secret: Arc<RandomState>,
}

impl Place {
    /// Whether nothing was ever stored, or it was all removed.
    pub fn is_missing(&self) -> bool {
        self.path.as_ref().is_none_or(|path| !path.exists())
    }
}

type Work<S> = Box<dyn FnOnce(&mut S) + Send>;

/// Something of everyone, by storage key.
pub struct Keeper<S> {
    directory: Option<PathBuf>,
    origins: Mutex<HashMap<String, Arc<Origin<S>>>>,
    secret: Arc<RandomState>,
}

impl<S> Default for Keeper<S> {
    fn default() -> Self {
        Self { directory: None, origins: Mutex::default(), secret: Arc::default() }
    }
}

/// Something of one storage key.
pub struct Origin<S> {
    place: Place,
    queue: Mutex<Queue<S>>,
    changed: Condvar,
    store: Mutex<S>,
    is_clearing: AtomicBool,
}

struct Queue<S> {
    work: VecDeque<Work<S>>,
    is_running: bool,
    /// Whether someone waits until everything is saved.
    is_urgent: bool,
}

/// How many bytes a file has, or all files in a directory.
fn size_of(path: &Path) -> u64 {
    match std::fs::read_dir(path) {
        Ok(files) => files.flatten().map(|file| file.metadata().map_or(0, |data| data.len())).sum(),
        Err(_) => path.metadata().map_or(0, |data| data.len()),
    }
}

impl<S: Kept> Keeper<S> {
    /// Keeps things in a directory, or without one in memory.
    pub fn new(directory: Option<PathBuf>) -> Self {
        Self { directory, ..Self::default() }
    }

    /// Whether anything is there after the browser was closed.
    pub fn is_lasting(&self) -> bool {
        self.directory.is_some()
    }

    pub fn origin(&self, key: &str) -> Arc<Origin<S>> {
        let mut origins = lock(&self.origins);
        if let Some(origin) = origins.get(key) {
            return origin.clone();
        }
        let path = self.directory.as_ref().zip(file_name(key)).map(|(directory, file)| directory.join(file));
        let place = Place { path, charged: Arc::default(), secret: self.secret.clone() };
        let origin = Arc::new(Origin {
            store: Mutex::new(S::new(place.clone())),
            place,
            queue: Mutex::new(Queue { work: VecDeque::new(), is_running: false, is_urgent: false }),
            changed: Condvar::new(),
            is_clearing: AtomicBool::new(false),
        });
        if !origin.place.is_missing() {
            origin.run(|store| {
                if let Err(error) = store.open() {
                    eprintln!("could not open what a site stored: {error}");
                }
            });
        }
        origins.insert(key.to_owned(), origin.clone());
        origin
    }

    /// How many bytes of the disk or memory every storage key takes, about. This
    /// is for people: scripts must not learn it.
    pub fn sizes(&self) -> BTreeMap<String, u64> {
        let files = self.directory.as_ref().and_then(|directory| std::fs::read_dir(directory).ok());
        let known =
            |file: std::fs::DirEntry| Some((key_of(file.file_name().to_str()?)?, size_of(&file.path())));
        let mut sizes: BTreeMap<String, u64> =
            files.into_iter().flatten().flatten().filter_map(known).collect();
        for (key, origin) in lock(&self.origins).iter() {
            if origin.is_clearing.load(Ordering::Acquire) {
                sizes.remove(key);
            } else if origin.place.path.is_none() {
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

impl<S: Kept> Origin<S> {
    /// Does something in another thread, after everything that was asked for
    /// before.
    pub fn run(self: &Arc<Self>, work: impl FnOnce(&mut S) + Send + 'static) {
        let mut queue = lock(&self.queue);
        queue.work.push_back(Box::new(work));
        if queue.is_running {
            self.changed.notify_all();
            return;
        }
        let own = self.clone();
        let thread = std::thread::Builder::new().name("storage".to_owned());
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
        let (mut last, mut saved) = (Instant::now(), Instant::now());
        loop {
            if let Some(work) = queue.work.pop_front() {
                drop(queue);
                // One that fails must not stop the others.
                let work = std::panic::AssertUnwindSafe(|| work(&mut store));
                _ = std::panic::catch_unwind(work);
                if saved.elapsed() >= PATIENCE {
                    store.save();
                    saved = Instant::now();
                }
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

    /// Removes everything. What scripts still have is empty then and takes
    /// nothing any more.
    pub fn clear(self: &Arc<Self>) {
        self.is_clearing.store(true, Ordering::Release);
        self.place.charged.store(0, Ordering::Release);
        let own = self.clone();
        self.run(move |store| {
            store.remove();
            own.is_clearing.store(false, Ordering::Release);
        });
    }

    /// Whether there is nothing to wait for, as nothing was ever stored.
    pub fn is_missing(&self) -> bool {
        self.place.is_missing() && !lock(&self.queue).is_running
    }

    /// How many bytes everything counts for, as far as is known without waiting.
    pub fn charged(&self) -> u64 {
        self.place.charged.load(Ordering::Acquire)
    }
}
