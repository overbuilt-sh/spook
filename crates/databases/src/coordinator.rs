//! Who may do what when: connections, versions, and transactions that wait for
//! each other, whatever thread they are on.

use crate::disk::{Disk, Writes, schema_entry};
use crate::files::{Archive, Drawer};
use crate::lock;
use crate::schema::{Name, Schema};
use crate::transaction::{Changes, Transaction};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How long what was written may be lost in a crash, unless a transaction asks
/// for more: <https://w3c.github.io/IndexedDB/#transaction-durability-hint>
const FLUSH_AFTER: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    ReadOnly,
    ReadWrite,
    /// Changes the version, and is alone with the database.
    Upgrade,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The database is newer.
    Version,
    Aborted,
    /// There is a problem with the disk.
    Unknown(String),
}

/// What whoever waits for something is told.
#[derive(Clone, Debug)]
pub enum Notice {
    // For a request to open or delete.
    /// The database is open for a transaction that changes it. The schema has
    /// the new version already.
    Upgrade {
        connection: Arc<Held>,
        transaction: u64,
        old: u64,
        schema: Arc<Schema>,
    },
    Opened {
        /// Nothing if [`Notice::Upgrade`] had it.
        connection: Option<Arc<Held>>,
        schema: Arc<Schema>,
    },
    Deleted {
        old: u64,
    },
    Failed(Failure),
    /// Others do not close the database.
    Blocked {
        old: u64,
        new: Option<u64>,
    },

    // For a connection.
    /// Someone waits for this to be closed, and until `told` is dropped.
    VersionChange {
        old: u64,
        new: Option<u64>,
        told: Arc<Told>,
    },
    /// It was closed from here.
    Closed,

    // For a transaction.
    Started,
    /// What it wrote is there for others.
    Done,
    /// It is not, and the transaction is over.
    Undone(Failure),

    /// The names and versions of all databases.
    List(Vec<(Name, u64)>),
}

/// Stands for a connection, which is closed with it, together with everything
/// that is not committed.
#[derive(Debug)]
pub struct Held {
    pub origin: Arc<Origin>,
    pub name: Name,
    pub id: u64,
}

impl Drop for Held {
    fn drop(&mut self) {
        self.close_soon();
    }
}

impl Held {
    /// Closes the connection after what was committed so far is written.
    pub fn close_soon(&self) {
        // Not at once, as this may happen while the databases are in use.
        self.origin.send(Job::Close(self.origin.clone(), self.name.clone(), self.id));
    }
}

/// Goes when a connection looked at [`Notice::VersionChange`], or will not.
#[derive(Debug)]
pub struct Told {
    origin: Arc<Origin>,
    name: Name,
    /// The request that waits for this.
    request: u64,
    is_known: AtomicBool,
}

impl Told {
    /// Says so at once, before the connection can do anything else, like close.
    /// Not for a [`Listener`], as this uses the databases.
    pub fn tell(&self) {
        if !self.is_known.swap(true, Ordering::Relaxed) {
            self.origin.told(&self.name, self.request);
        }
    }
}

impl Drop for Told {
    fn drop(&mut self) {
        if !*self.is_known.get_mut() {
            self.origin.send(Job::Told(self.origin.clone(), self.name.clone(), self.request));
        }
    }
}

/// Takes a notice, on any thread, and must not use the databases itself.
/// Returns whether anyone will look at it soon.
pub type Listener = Arc<dyn Fn(Notice) -> bool + Send + Sync>;

struct Connection {
    id: u64,
    /// It gets no new transactions.
    is_closing: bool,
    listener: Listener,
}

struct Live {
    id: u64,
    connection: u64,
    mode: Mode,
    /// The stores that it uses.
    stores: Vec<u32>,
    is_started: bool,
    listener: Listener,
}

impl Live {
    fn conflicts(&self, other: &Self) -> bool {
        (self.mode != Mode::ReadOnly || other.mode != Mode::ReadOnly)
            && (self.mode == Mode::Upgrade
                || other.mode == Mode::Upgrade
                || self.stores.iter().any(|store| other.stores.contains(store)))
    }
}

enum Stage {
    New,
    /// The other connections were told of the change. This many have not said
    /// yet that they looked at it.
    Telling(usize),
    /// They know, but some are still open.
    Blocked,
    Upgrading(u64),
    Deleting,
}

struct Request {
    /// The connection that this is about to make.
    connection: u64,
    /// The version that it wants, if it does not delete the database.
    version: Option<Option<u64>>,
    listener: Listener,
    stage: Stage,
}

#[derive(Default)]
struct Known {
    id: u32,
    schema: Arc<Schema>,
    connections: Vec<Connection>,
    /// The oldest first.
    transactions: Vec<Live>,
    requests: VecDeque<Request>,
}

#[derive(Default)]
struct State {
    is_loaded: bool,
    /// The file is about to be removed.
    is_clearing: bool,
    known: HashMap<Name, Known>,
    /// Who wants to know what there is.
    lists: Vec<Listener>,
    next_database: u32,
    next_id: u64,
    size: u64,
}

impl std::fmt::Debug for Origin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Origin")
            .field("key", &self.drawer.as_ref().map(ToString::to_string))
            .finish_non_exhaustive()
    }
}

/// The databases of one storage key.
pub struct Origin {
    /// None if they are only in memory.
    drawer: Option<Drawer>,
    disk: Mutex<Option<Arc<Disk>>>,
    state: Mutex<State>,
    jobs: Sender<Job>,
}

enum Job {
    Load(Arc<Origin>),
    Commit(Arc<Origin>, Commit),
    Delete(Arc<Origin>, Name),
    Told(Arc<Origin>, Name, u64),
    Close(Arc<Origin>, Name, u64),
    /// Removes the file.
    Clear(Arc<Origin>, Sender<()>),
    Finish(Sender<()>),
    Stop,
}

struct Commit {
    name: Name,
    transaction: u64,
    writes: Writes,
    schema: Option<Arc<Schema>>,
    is_strict: bool,
}

/// The databases of everyone, by storage key.
#[derive(Default)]
pub struct Databases {
    archive: Option<Arc<dyn Archive>>,
    origins: Mutex<HashMap<String, Arc<Origin>>>,
    worker: OnceLock<Worker>,
}

struct Worker {
    jobs: Sender<Job>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Databases {
    /// Keeps databases in an archive, or without one in memory.
    pub fn new(archive: Option<Arc<dyn Archive>>) -> Self {
        Self { archive, origins: Mutex::default(), worker: OnceLock::new() }
    }

    /// The databases of a storage key.
    pub fn origin(&self, key: &str) -> Arc<Origin> {
        let mut origins = lock(&self.origins);
        let origin = origins.entry(key.to_owned()).or_insert_with(|| {
            let drawer = Drawer::new(self.archive.as_ref(), key);
            let (disk, state) = (Mutex::default(), Mutex::default());
            Arc::new(Origin { drawer, disk, state, jobs: self.jobs() })
        });
        origin.clone()
    }

    /// How many bytes every storage key has, about.
    pub fn sizes(&self) -> BTreeMap<String, u64> {
        let mut sizes = self.archive.as_ref().map(|archive| archive.sizes()).unwrap_or_default();
        for (key, origin) in lock(&self.origins).iter() {
            sizes.insert(key.clone(), origin.size());
        }
        sizes.retain(|_, size| *size > 0);
        sizes
    }

    fn jobs(&self) -> Sender<Job> {
        let start = || {
            let (jobs, todo) = channel();
            // Without a thread, nothing is ever answered.
            let thread = std::thread::Builder::new().name("databases".into()).spawn(move || work(&todo)).ok();
            Worker { jobs, thread: Mutex::new(thread) }
        };
        self.worker.get_or_init(start).jobs.clone()
    }

    /// Waits until everything that is done so far would survive a crash.
    pub fn finish(&self) {
        if let Some(worker) = self.worker.get() {
            let (sender, done) = channel();
            if worker.jobs.send(Job::Finish(sender)).is_ok() {
                let _ = done.recv();
            }
        }
    }
}

impl Drop for Databases {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.get() {
            let _ = worker.jobs.send(Job::Stop);
            if let Some(thread) = lock(&worker.thread).take() {
                let _ = thread.join();
            }
        }
    }
}

/// Does what takes long, and makes sure that it is saved now and then.
fn work(todo: &Receiver<Job>) {
    let mut dirty: Vec<(Instant, Weak<Origin>)> = Vec::new();
    let flush = |dirty: &mut Vec<(Instant, Weak<Origin>)>, is_all: bool| {
        dirty.retain(|(due, origin)| {
            let is_due = is_all || Instant::now() >= *due;
            if let Some(origin) = origin.upgrade().filter(|_| is_due) {
                origin.flush();
            }
            !is_due
        });
    };
    loop {
        let rest = dirty.iter().map(|(due, _)| due.saturating_duration_since(Instant::now())).min();
        let job = match rest {
            Some(rest) => todo.recv_timeout(rest),
            None => todo.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        let used = match job {
            Ok(Job::Load(origin)) => {
                origin.load();
                Some(origin)
            }
            Ok(Job::Commit(origin, commit)) => {
                origin.write(commit);
                Some(origin)
            }
            Ok(Job::Delete(origin, name)) => {
                origin.delete_now(&name);
                Some(origin)
            }
            Ok(Job::Told(origin, name, request)) => {
                origin.told(&name, request);
                None
            }
            Ok(Job::Close(origin, name, connection)) => {
                origin.close(&name, connection, true);
                Some(origin)
            }
            Ok(Job::Clear(origin, done)) => {
                origin.remove_file();
                let _ = done.send(());
                None
            }
            Ok(Job::Finish(done)) => {
                flush(&mut dirty, true);
                let _ = done.send(());
                None
            }
            Err(RecvTimeoutError::Timeout) => None,
            Ok(Job::Stop) | Err(RecvTimeoutError::Disconnected) => {
                flush(&mut dirty, true);
                return;
            }
        };
        if let Some(origin) = used.filter(|origin| origin.drawer.is_some()) {
            let origin = Arc::downgrade(&origin);
            if !dirty.iter().any(|(_, known)| known.ptr_eq(&origin)) {
                dirty.push((Instant::now() + FLUSH_AFTER, origin));
            }
        }
        flush(&mut dirty, false);
    }
}

impl State {
    fn id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// Goes on with what waits for a database, as far as possible.
    fn advance(&mut self, origin: &Arc<Origin>, name: &Name) -> Vec<Deletable> {
        let mut deletions = Vec::new();
        if !self.is_loaded {
            return deletions;
        }
        let (mut next_id, mut next_database) = (self.next_id, self.next_database);
        let known = self.known.entry(name.clone()).or_default();
        while known.step((origin, name), &mut next_id, &mut next_database, &mut deletions) {}
        if known.is_unused() {
            self.known.remove(name);
        }
        (self.next_id, self.next_database) = (next_id, next_database);
        deletions
    }
}

/// That a database can be deleted now.
struct Deletable;

impl Known {
    /// Whether nobody will miss this.
    fn is_unused(&self) -> bool {
        self.schema.version == 0
            && self.connections.is_empty()
            && self.requests.is_empty()
            && self.transactions.is_empty()
    }

    /// Lets transactions begin that do not have to wait for others.
    fn start(&mut self) {
        for at in 0..self.transactions.len() {
            let (before, rest) = self.transactions.split_at_mut(at);
            let own = &mut rest[0];
            if !own.is_started && !before.iter().any(|other| own.conflicts(other)) {
                own.is_started = true;
                (own.listener)(Notice::Started);
            }
        }
    }

    /// Removes connections that are closed and have nothing left to do.
    fn sweep(&mut self) {
        let transactions = &self.transactions;
        self.connections.retain(|connection| {
            !connection.is_closing || transactions.iter().any(|live| live.connection == connection.id)
        });
    }

    /// Does the next thing for the first request:
    /// <https://w3c.github.io/IndexedDB/#open-a-database-connection> and
    /// <https://w3c.github.io/IndexedDB/#delete-a-database>
    /// Returns whether there may be more to do.
    fn step(
        &mut self,
        (origin, name): (&Arc<Origin>, &Name),
        next_id: &mut u64,
        next_database: &mut u32,
        deletions: &mut Vec<Deletable>,
    ) -> bool {
        self.sweep();
        let old = self.schema.version;
        let Some(request) = self.requests.front_mut() else { return false };
        let own = request.connection;
        let held = || Arc::new(Held { origin: origin.clone(), name: name.clone(), id: own });
        let new = request.version.map(|version| version.unwrap_or(old.max(1)));
        match request.stage {
            Stage::New => {
                if new.is_some_and(|new| new < old) {
                    (request.listener)(Notice::Failed(Failure::Version));
                    self.requests.pop_front();
                    return true;
                }
                if new.is_none() && old == 0 {
                    (request.listener)(Notice::Deleted { old });
                    self.requests.pop_front();
                    return true;
                }
                if new == Some(old) {
                    let listener = request.listener.clone();
                    self.connections.push(Connection { id: own, is_closing: false, listener });
                    (request.listener)(Notice::Opened {
                        connection: Some(held()),
                        schema: self.schema.clone(),
                    });
                    self.requests.pop_front();
                    return true;
                }
                let mut waiting = 0;
                for connection in self.connections.iter_mut().filter(|connection| !connection.is_closing) {
                    waiting += 1;
                    let told = Told {
                        origin: origin.clone(),
                        name: name.clone(),
                        request: own,
                        is_known: AtomicBool::new(false),
                    };
                    let told = Arc::new(told);
                    if !(connection.listener)(Notice::VersionChange { old, new, told }) {
                        // Nobody is there to close it.
                        connection.is_closing = true;
                        (connection.listener)(Notice::Closed);
                        self.transactions.retain(|live| live.connection != connection.id);
                    }
                }
                request.stage = Stage::Telling(waiting);
                self.start();
                true
            }
            Stage::Telling(0) if !self.connections.is_empty() => {
                (request.listener)(Notice::Blocked { old, new });
                request.stage = Stage::Blocked;
                false
            }
            Stage::Telling(0) | Stage::Blocked if self.connections.is_empty() => {
                let Some(version) = new else {
                    request.stage = Stage::Deleting;
                    deletions.push(Deletable);
                    return false;
                };
                if old == 0 {
                    self.id = *next_database;
                    *next_database += 1;
                }
                *next_id += 1;
                let (transaction, listener) = (*next_id, request.listener.clone());
                self.connections.push(Connection { id: own, is_closing: false, listener: listener.clone() });
                self.transactions.push(Live {
                    id: transaction,
                    connection: own,
                    mode: Mode::Upgrade,
                    stores: Vec::new(),
                    is_started: true,
                    listener,
                });
                let schema = Arc::new(Schema { version, ..(*self.schema).clone() });
                (request.listener)(Notice::Upgrade { connection: held(), transaction, old, schema });
                request.stage = Stage::Upgrading(transaction);
                false
            }
            _ => false,
        }
    }

    /// Ends a transaction, and with one that changed the version the request
    /// that it was for.
    fn end(&mut self, transaction: u64, is_done: bool) {
        self.transactions.retain(|live| live.id != transaction);
        let Some(request) = self.requests.front() else { return self.start() };
        if matches!(request.stage, Stage::Upgrading(id) if id == transaction) {
            let id = request.connection;
            let own = self.connections.iter_mut().find(|connection| connection.id == id);
            let is_open = own.is_some_and(|connection| {
                connection.is_closing |= !is_done;
                !connection.is_closing
            });
            (request.listener)(if is_open {
                Notice::Opened { connection: None, schema: self.schema.clone() }
            } else {
                Notice::Failed(Failure::Aborted)
            });
            self.requests.pop_front();
        }
        self.start();
    }
}

impl Origin {
    fn send(&self, job: Job) {
        // This only fails once the browser is about to end.
        let _ = self.jobs.send(job);
    }

    fn disk(&self) -> Result<Arc<Disk>, String> {
        let mut disk = lock(&self.disk);
        if let Some(disk) = &*disk {
            return Ok(disk.clone());
        }
        let new = Arc::new(Disk::open(self.drawer.as_ref()).map_err(|error| error.to_string())?);
        *disk = Some(new.clone());
        Ok(new)
    }

    /// Goes on with a database.
    fn advance(self: &Arc<Self>, state: &mut State, name: &Name) {
        for Deletable in state.advance(self, name) {
            self.send(Job::Delete(self.clone(), name.clone()));
        }
    }

    // On the thread of the disk.

    fn load(self: &Arc<Self>) {
        let (is_loaded, is_clearing) = {
            let state = lock(&self.state);
            (state.is_loaded, state.is_clearing)
        };
        // Whoever asked since then asks again once that is done.
        if is_clearing {
            return;
        }
        if !is_loaded {
            let found = self.disk().and_then(|disk| {
                let found = disk.known().and_then(|known| Ok((known, disk.size()?)));
                found.map_err(|error| error.to_string())
            });
            let mut state = lock(&self.state);
            match found {
                Ok((known, size)) => {
                    for found in known {
                        state.next_database = state.next_database.max(found.id + 1);
                        let entry = state.known.entry(found.name).or_default();
                        (entry.id, entry.schema) = (found.id, Arc::new(found.schema));
                    }
                    (state.is_loaded, state.size) = (true, size);
                }
                Err(problem) => {
                    for request in state.known.drain().flat_map(|(_, known)| known.requests) {
                        (request.listener)(Notice::Failed(Failure::Unknown(problem.clone())));
                    }
                    for list in std::mem::take(&mut state.lists) {
                        list(Notice::Failed(Failure::Unknown(problem.clone())));
                    }
                    return;
                }
            }
        }
        let mut state = lock(&self.state);
        let names: Vec<Name> = state.known.keys().cloned().collect();
        names.iter().for_each(|name| self.advance(&mut state, name));
        let there = state.known.iter().filter(|(_, known)| known.schema.version > 0);
        let mut list: Vec<(Name, u64)> =
            there.map(|(name, known)| (name.clone(), known.schema.version)).collect();
        list.sort();
        for listener in std::mem::take(&mut state.lists) {
            listener(Notice::List(list.clone()));
        }
    }

    fn write(self: &Arc<Self>, commit: Commit) {
        let Commit { name, transaction, mut writes, schema, is_strict } = commit;
        let find = |state: &State| {
            let known = state.known.get(&name)?;
            let live = known.transactions.iter().find(|live| live.id == transaction)?;
            Some((known.id, live.listener.clone()))
        };
        // It may have been closed from here in the meantime.
        let Some((id, listener)) = find(&lock(&self.state)) else { return };
        if let Some(schema) = &schema {
            writes.extend([schema_entry(&name, id, schema)]);
        }
        let mut size = None;
        let result = self.disk().and_then(|disk| {
            if !writes.is_empty() {
                disk.write(&writes, is_strict).map_err(|error| error.to_string())?;
                size = disk.size().ok();
            }
            Ok(())
        });
        let mut state = lock(&self.state);
        state.size = size.unwrap_or(state.size);
        if let Some(known) = state.known.get_mut(&name) {
            let is_done = result.is_ok();
            if let Some(schema) = schema.filter(|_| is_done) {
                known.schema = schema;
            }
            listener(result.map_or_else(|error| Notice::Undone(Failure::Unknown(error)), |()| Notice::Done));
            known.end(transaction, is_done);
        }
        self.advance(&mut state, &name);
    }

    fn delete_now(self: &Arc<Self>, name: &Name) {
        let is_first = |known: &Known| {
            known.requests.front().is_some_and(|request| matches!(request.stage, Stage::Deleting))
        };
        // Everything may have been cleared in the meantime.
        let id = lock(&self.state).known.get(name).filter(|known| is_first(known)).map(|known| known.id);
        let Some(id) = id else { return };
        let result = self.disk().and_then(|disk| {
            disk.delete(name, id).and_then(|()| disk.size()).map_err(|error| error.to_string())
        });
        let mut state = lock(&self.state);
        if let Some(known) = state.known.get_mut(name) {
            let old = known.schema.version;
            let request = if is_first(known) { known.requests.pop_front() } else { None };
            let notice = match &result {
                Ok(_) => {
                    known.schema = Arc::default();
                    Notice::Deleted { old }
                }
                Err(error) => Notice::Failed(Failure::Unknown(error.clone())),
            };
            if let Some(request) = request {
                (request.listener)(notice);
            }
        }
        state.size = result.unwrap_or(state.size);
        self.advance(&mut state, name);
    }

    fn remove_file(&self) {
        *lock(&self.disk) = None;
        if let Some(drawer) = &self.drawer {
            drawer.remove(None);
        }
        lock(&self.state).is_clearing = false;
    }

    /// Saves what was written, and closes the file if nobody uses it.
    fn flush(&self) {
        let disk = lock(&self.disk).clone();
        if let Some(Err(error)) = disk.map(|disk| disk.flush()) {
            eprintln!("could not save databases: {error}");
        }
        let mut state = lock(&self.state);
        let is_used = |known: &Known| !known.connections.is_empty() || !known.requests.is_empty();
        if !state.known.values().any(is_used) && state.lists.is_empty() {
            state.known.clear();
            state.is_loaded = false;
            *lock(&self.disk) = None;
        }
    }

    // On any thread.

    /// Asks for a connection. The listener hears of everything about it, and of
    /// the transaction that changes the version, if there has to be one.
    pub fn open(self: &Arc<Self>, name: Name, version: Option<u64>, listener: Listener) {
        self.request(name, Some(version), listener);
    }

    pub fn delete(self: &Arc<Self>, name: Name, listener: Listener) {
        self.request(name, None, listener);
    }

    fn request(self: &Arc<Self>, name: Name, version: Option<Option<u64>>, listener: Listener) {
        let mut state = lock(&self.state);
        let connection = state.id();
        let request = Request { connection, version, listener, stage: Stage::New };
        state.known.entry(name).or_default().requests.push_back(request);
        drop(state);
        self.send(Job::Load(self.clone()));
    }

    pub fn list(self: &Arc<Self>, listener: Listener) {
        lock(&self.state).lists.push(listener);
        self.send(Job::Load(self.clone()));
    }

    /// A connection was told of [`Notice::VersionChange`].
    fn told(self: &Arc<Self>, name: &Name, id: u64) {
        let mut state = lock(&self.state);
        let request = state.known.get_mut(name).and_then(|known| known.requests.front_mut());
        if let Some(Request { stage: Stage::Telling(count), connection, .. }) = request
            && *connection == id
        {
            *count = count.saturating_sub(1);
        }
        self.advance(&mut state, name);
    }

    /// Whether the next request for a database waits for connections that know of
    /// it and are still open.
    pub fn is_blocked(&self, name: &Name) -> bool {
        let state = lock(&self.state);
        let next = state.known.get(name).and_then(|known| known.requests.front());
        next.is_some_and(|request| matches!(request.stage, Stage::Blocked))
    }

    /// Closes a connection once its transactions are done, or `now`, which
    /// ends them.
    pub fn close(self: &Arc<Self>, name: &Name, connection: u64, now: bool) {
        let mut state = lock(&self.state);
        let Some(known) = state.known.get_mut(name) else { return };
        let Some(own) = known.connections.iter_mut().find(|own| own.id == connection) else { return };
        own.is_closing = true;
        if now {
            let live = known.transactions.iter().filter(|live| live.connection == connection);
            let live: Vec<u64> = live.map(|live| live.id).collect();
            live.into_iter().for_each(|id| known.end(id, false));
        }
        self.advance(&mut state, name);
    }

    /// Asks for a transaction. The listener hears when it can start.
    pub fn begin(
        self: &Arc<Self>,
        name: &Name,
        connection: u64,
        mode: Mode,
        stores: Vec<u32>,
        listener: Listener,
    ) -> u64 {
        let mut state = lock(&self.state);
        let id = state.id();
        if let Some(known) = state.known.get_mut(name) {
            known.transactions.push(Live { id, connection, mode, stores, is_started: false, listener });
            known.start();
        }
        id
    }

    /// What a transaction that has started works with.
    pub fn transaction(&self, name: &Name, schema: Arc<Schema>) -> Result<Transaction, String> {
        let id = lock(&self.state).known.get(name).map_or(0, |known| known.id);
        let disk = self.disk()?;
        Transaction::new(&disk, id, schema).map_err(|error| error.to_string())
    }

    /// Writes what a transaction did. The listener hears when that is done.
    pub fn commit(
        self: &Arc<Self>,
        name: Name,
        transaction: u64,
        changes: Changes,
        schema: Option<Arc<Schema>>,
        is_strict: bool,
    ) {
        let commit = Commit { name, transaction, writes: changes.writes, schema, is_strict };
        self.send(Job::Commit(self.clone(), commit));
    }

    /// Ends a transaction that wrote nothing.
    pub fn finish(self: &Arc<Self>, name: &Name, transaction: u64) {
        let mut state = lock(&self.state);
        if let Some(known) = state.known.get_mut(name) {
            known.end(transaction, true);
        }
        self.advance(&mut state, name);
    }

    /// Forgets a transaction.
    pub fn abort(self: &Arc<Self>, name: &Name, transaction: u64) {
        let mut state = lock(&self.state);
        if let Some(known) = state.known.get_mut(name) {
            known.end(transaction, false);
        }
        self.advance(&mut state, name);
    }

    /// Closes everything and removes all data. Returns what hears when that is
    /// done.
    pub fn clear(self: &Arc<Self>) -> Receiver<()> {
        let mut state = lock(&self.state);
        for known in state.known.drain().map(|(_, known)| known) {
            for live in &known.transactions {
                (live.listener)(Notice::Undone(Failure::Aborted));
            }
            for connection in known.connections.iter().filter(|connection| !connection.is_closing) {
                (connection.listener)(Notice::Closed);
            }
            for request in &known.requests {
                (request.listener)(Notice::Failed(Failure::Aborted));
            }
        }
        (state.is_loaded, state.is_clearing, state.size) = (false, true, 0);
        drop(state);
        let (sender, done) = channel();
        self.send(Job::Clear(self.clone(), sender));
        done
    }

    /// About how many bytes there are.
    pub fn size(&self) -> u64 {
        let state = lock(&self.state);
        if state.is_loaded || state.is_clearing {
            return state.size;
        }
        self.drawer.as_ref().and_then(Drawer::size).unwrap_or(state.size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Direction, Index, Key, KeyPath, Range, Source, Taken};
    use std::sync::mpsc::Receiver;

    fn listener() -> (Listener, Receiver<Notice>) {
        let (sender, notices) = channel();
        let sender = Mutex::new(sender);
        (Arc::new(move |notice| lock(&sender).send(notice).is_ok()), notices)
    }

    fn next(notices: &Receiver<Notice>) -> Notice {
        notices.recv_timeout(Duration::from_secs(10)).unwrap()
    }

    fn name(text: &str) -> Name {
        text.encode_utf16().collect()
    }

    /// Makes a database with one store that has a unique index.
    fn make(origin: &Arc<Origin>, database: &str) -> (Arc<Held>, Arc<Schema>, Receiver<Notice>) {
        let (listener, notices) = listener();
        origin.open(name(database), Some(1), listener);
        let Notice::Upgrade { connection, transaction, old: 0, schema } = next(&notices) else { panic!() };
        let mut own = origin.transaction(&name(database), schema).unwrap();
        let schema = Arc::make_mut(&mut own.schema);
        let id = schema.add_store(name("store"), KeyPath::None, true).id;
        schema.store_mut(id).unwrap().indexes.push(Index {
            id: 1,
            name: name("index"),
            path: KeyPath::None,
            is_unique: true,
            is_multi_entry: false,
        });
        let (changes, schema) = own.into_changes();
        origin.commit(name(database), transaction, changes, Some(schema), false);
        assert!(matches!(next(&notices), Notice::Done));
        let Notice::Opened { connection: None, schema } = next(&notices) else { panic!() };
        (connection, schema, notices)
    }

    const RECORDS: Source = Source { store: 0, index: None };
    const INDEX: Source = Source { store: 0, index: Some(1) };

    #[test]
    fn records_are_found_in_every_order() {
        let databases = Databases::default();
        let origin = databases.origin("a");
        let (_connection, schema, _notices) = make(&origin, "db");
        let mut own = origin.transaction(&name("db"), schema).unwrap();
        let number = |number: u32| Key::Number(number.into());
        for (key, other) in [(1, 9), (2, 8), (3, 7)] {
            let put = own.put(0, &number(key), &[key as u8], &[(1, number(other))], false);
            assert_eq!(put.unwrap(), Ok(()));
        }
        assert_eq!(own.put(0, &number(3), &[], &[], false).unwrap(), Err(Taken));
        assert_eq!(own.put(0, &number(4), &[], &[(1, number(9))], true).unwrap(), Err(Taken));
        assert_eq!(own.put(0, &number(1), &[5], &[(1, number(9))], true).unwrap(), Ok(()));
        let all = Range::default();
        let list = |own: &Transaction, source, direction| {
            let found = own.list(source, &all, direction, 9, true).unwrap();
            found.into_iter().map(|entry| (entry.key, entry.value[0])).collect::<Vec<_>>()
        };
        assert_eq!(list(&own, RECORDS, Direction::Prev), [(number(3), 3), (number(2), 2), (number(1), 5)]);
        assert_eq!(list(&own, INDEX, Direction::Next), [(number(7), 3), (number(8), 2), (number(9), 5)]);
        let after = own.next(INDEX, &all, Direction::Next, Some((&number(7), &number(3))), None, false);
        assert_eq!(after.unwrap().unwrap().primary, number(2));
        own.delete(0, &Range::only(number(2))).unwrap();
        assert_eq!((own.count(RECORDS, &all).unwrap(), own.count(INDEX, &all).unwrap()), (2, 2));
        assert_eq!(own.generate(0).unwrap(), Some(number(1)));
        own.skip_generated(0, &Key::Number(7.5)).unwrap();
        own.clear(0).unwrap();
        assert_eq!((own.count(RECORDS, &all).unwrap(), own.count(INDEX, &all).unwrap()), (0, 0));
        assert_eq!(own.generate(0).unwrap(), Some(number(8)));
    }

    #[test]
    fn versions_wait_for_other_connections() {
        let databases = Databases::default();
        let origin = databases.origin("a");
        let (connection, _, first) = make(&origin, "db");
        let (listener, second) = listener();
        origin.open(name("db"), Some(2), listener.clone());
        assert!(matches!(next(&first), Notice::VersionChange { old: 1, new: Some(2), .. }));
        assert!(matches!(next(&second), Notice::Blocked { old: 1, new: Some(2) }));
        origin.close(&name("db"), connection.id, false);
        // Whoever does not want it has to do nothing.
        assert!(matches!(next(&second), Notice::Upgrade { old: 1, .. }));
        assert!(matches!(next(&second), Notice::Failed(Failure::Aborted)));
        origin.open(name("db"), None, listener.clone());
        let Notice::Opened { connection: Some(connection), schema } = next(&second) else { panic!() };
        assert_eq!((schema.version, connection.id > 0), (1, true));
        origin.delete(name("missing"), listener.clone());
        assert!(matches!(next(&second), Notice::Deleted { old: 0 }));
        // Clearing is over before anything that comes later.
        let done = origin.clear();
        origin.open(name("db"), None, listener);
        assert!(matches!(next(&second), Notice::Closed));
        assert!(matches!(next(&second), Notice::Upgrade { old: 0, .. }));
        done.recv().unwrap();
    }

    #[test]
    fn requests_hear_of_connections_that_close_a_little_later() {
        let databases = Databases::default();
        let origin = databases.origin("a");
        let (connection, _, first) = make(&origin, "db");
        let (listener, second) = listener();
        origin.delete(name("db"), listener);
        let Notice::VersionChange { old: 1, new: None, told } = next(&first) else { panic!() };
        // However busy the thread of the databases is.
        told.tell();
        assert!(origin.is_blocked(&name("db")));
        origin.close(&name("db"), connection.id, false);
        // Whoever only now hears of it must not think that this lasts.
        assert!(!origin.is_blocked(&name("db")));
        drop(told);
        assert!(matches!(next(&second), Notice::Blocked { old: 1, new: None }));
        assert!(matches!(next(&second), Notice::Deleted { old: 1 }));
    }

    #[test]
    fn transactions_wait_for_each_other() {
        let databases = Databases::default();
        let origin = databases.origin("a");
        let (connection, _, _notices) = make(&origin, "db");
        let begin = |mode, stores: &[u32]| {
            let (listener, notices) = listener();
            (origin.begin(&name("db"), connection.id, mode, stores.to_vec(), listener), notices)
        };
        let (writer, writes) = begin(Mode::ReadWrite, &[0]);
        let (_, others) = begin(Mode::ReadWrite, &[1]);
        let (_, reads) = begin(Mode::ReadOnly, &[0, 1]);
        assert!(matches!(next(&writes), Notice::Started) && matches!(next(&others), Notice::Started));
        assert!(reads.try_recv().is_err());
        origin.abort(&name("db"), writer);
        assert!(reads.try_recv().is_err());
        origin.close(&name("db"), connection.id, true);
    }

    #[test]
    fn files_outlive_everything() {
        let directory = std::env::temp_dir().join(format!("spook-databases-test-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let open = || Databases::new(Some(Arc::new(crate::Folder::new(&directory))));
        let databases = open();
        let origin = databases.origin("a");
        let (connection, schema, _notices) = make(&origin, "db");
        let (listener, notices) = listener();
        let writer = origin.begin(&name("db"), connection.id, Mode::ReadWrite, vec![0], listener.clone());
        assert!(matches!(next(&notices), Notice::Started));
        let mut own = origin.transaction(&name("db"), schema).unwrap();
        own.put(0, &Key::Date(1.0), b"value", &[], false).unwrap().unwrap();
        origin.commit(name("db"), writer, own.into_changes().0, None, false);
        assert!(matches!(next(&notices), Notice::Done));
        drop((connection, origin, databases));

        let databases = open();
        let origin = databases.origin("a");
        origin.list(listener.clone());
        assert!(matches!(next(&notices), Notice::List(list) if list == [(name("db"), 1)]));
        origin.open(name("db"), None, listener);
        let Notice::Opened { connection, schema } = next(&notices) else { panic!() };
        let own = origin.transaction(&name("db"), schema).unwrap();
        let found = own.list(RECORDS, &Range::default(), Direction::Next, 9, true).unwrap();
        assert_eq!((&found[0].key, &found[0].value[..]), (&Key::Date(1.0), &b"value"[..]));
        assert_eq!(databases.sizes(), [("a".to_owned(), origin.size())].into());
        origin.clear().recv().unwrap();
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 0);
        drop((own, connection, origin, databases));
        std::fs::remove_dir_all(&directory).unwrap();
    }
}
