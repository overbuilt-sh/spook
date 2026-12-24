//! What background threads share with the page: loading, and waking it up.

use crate::page::Waker;
use crate::profile::Profile;
use spook_bindings::{BlobLoader, Post, Region, ServiceWorkers, SessionAreas, StorageArea};
use spook_graphics::Bitmap;
use spook_net::policies::{Destination, Policies, ReferrerPolicy};
use spook_net::{Cookies, Credentials, Error, Load, Mode, Place, Request, Response, Url, fetch};
use spook_storage::Stores;
use std::cell::RefCell;
use std::collections::{BinaryHeap, HashMap, VecDeque};
use std::rc::{self, Rc};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub type GivenPictures = Rc<RefCell<HashMap<String, Arc<Bitmap>>>>;

/// What all pages of a browser share.
#[derive(Default)]
pub struct Session {
    pub cookies: Arc<Cookies>,
    pub region: RefCell<Region>,
    /// `localStorage` by storage key.
    pub storage: RefCell<HashMap<String, Rc<StorageArea>>>,
    /// What `indexedDB` and `caches` have.
    pub stores: Arc<Stores>,
    pub services: Arc<ServiceWorkers>,
    /// What the host lets its own pages show, by name.
    pub pictures: GivenPictures,
    /// The `sessionStorage` of every page.
    pub tabs: RefCell<Vec<rc::Weak<SessionAreas>>>,
    /// Where to reach the pages.
    pub posts: RefCell<Vec<Weak<Post>>>,
    /// Where to keep all this after the browser is closed.
    pub profile: Option<Profile>,
}

/// More than this are not told to the page.
const MAX_LOADS: usize = 1000;

/// Requests that differ in any of these get answers of their own.
type Key = (Url, Option<Credentials>, Destination, ReferrerPolicy, [String; 2]);

/// Loads things for one document, on any thread.
#[derive(Clone, Default)]
pub struct Network {
    pub cookies: Arc<Cookies>,
    /// What the document allows itself, which every request is held to.
    pub policies: Arc<Policies>,
    pub place: Place,
    accept_language: Arc<str>,
    /// The address of the document, which scripts may change.
    client: Arc<Mutex<Option<Url>>>,
    /// Answers for what scripts made.
    blobs: Arc<Mutex<Option<BlobLoader>>>,
    /// Which external style sheet gave an address, and what it says about
    /// referrers.
    sheets: Arc<Mutex<HashMap<String, (Url, ReferrerPolicy)>>>,
    /// Requests that were sent before anything asked for them.
    early: Arc<Mutex<HashMap<Key, Arc<Early>>>>,
    /// What was loaded for the page, until that asks.
    loads: Arc<Mutex<Vec<Load>>>,
}

#[derive(Default)]
struct Early {
    result: Mutex<Option<Result<Response, Error>>>,
    done: Condvar,
    /// Those of the request alone, as nobody asked for it yet.
    policies: Arc<Policies>,
}

impl Network {
    pub fn new(session: &Session) -> Self {
        let accept_language = session.region.borrow().accept_language().into();
        let (cookies, policies) = (session.cookies.clone(), Arc::default());
        Self { cookies, policies, accept_language, ..Self::default() }
    }

    /// The same for another document.
    pub fn with(&self, policies: Arc<Policies>) -> Self {
        let (cookies, accept_language) = (self.cookies.clone(), self.accept_language.clone());
        Self { cookies, policies, place: self.place.clone(), accept_language, ..Self::default() }
    }

    /// Whether an address has the origin of the page.
    pub fn is_own(&self, url: &Url) -> bool {
        lock(&self.client).as_ref().is_some_and(|client| client.origin() == url.origin())
    }

    pub fn use_blobs(&self, blobs: BlobLoader) {
        *lock(&self.blobs) = Some(blobs);
    }

    pub fn set_client(&self, client: Option<Url>) {
        *lock(&self.client) = client;
    }

    pub fn client(&self) -> Option<Url> {
        lock(&self.client).clone()
    }

    /// Remembers that an external style sheet mentions `address`.
    pub fn mentioned(&self, address: &str, sheet: &Url, policy: ReferrerPolicy) {
        lock(&self.sheets).entry(address.to_owned()).or_insert_with(|| (sheet.clone(), policy));
    }

    /// A request of the document.
    pub fn request(&self, url: Url) -> Request {
        Request::get(url, lock(&self.client).clone())
    }

    /// A request for something that the style of the document mentions. It
    /// comes from the style sheet, if that is not part of the document:
    /// <https://drafts.csswg.org/css-values/#fetch-a-style-resource>
    pub fn request_of_style(&self, url: Url) -> Request {
        let sheet = lock(&self.sheets).get(url.as_str()).cloned();
        let mut request = self.request(url);
        request.initiator = "css";
        if let Some((sheet, policy)) = sheet {
            (request.referrer, request.referrer_policy) = (Some(sheet), policy);
        }
        request
    }

    /// The same for a document that is elsewhere.
    pub fn at(self, place: Place) -> Self {
        Self { place, ..self }
    }

    fn send(&self, mut request: Request) -> Result<Response, Error> {
        let is_chosen = |(name, _): &(String, String)| name.eq_ignore_ascii_case("accept-language");
        if !request.headers.iter().any(is_chosen) {
            request.headers.push(("Accept-Language".to_owned(), self.accept_language.to_string()));
        }
        // Navigations know best where they lead.
        if request.mode != Mode::Navigate {
            request.policies.get_or_insert_with(|| self.policies.clone());
            request.place.get_or_insert_with(|| self.place.clone());
        }
        if request.url.scheme() == "blob" {
            let blobs = lock(&self.blobs).clone();
            let answer = blobs.ok_or_else(|| "there is no such blob".to_owned()).and_then(|b| b(&request));
            return answer.map_err(Error::Network);
        }
        fetch(&request, &self.cookies)
    }

    /// Loads something that no script asks for, and tells the page so.
    pub fn load(&self, request: &Request) -> Result<Response, Error> {
        let load = Load::start(request);
        let result = self.fetch(request);
        // What style sheets of others load is not for the page to know.
        let is_own =
            load.initiator != "css" || request.referrer.as_ref().is_none_or(|from| self.is_own(from));
        let mut loads = lock(&self.loads);
        if is_own && load.is_told() && loads.len() < MAX_LOADS {
            loads.push(load.end(&result));
        }
        result
    }

    pub fn has_loads(&self) -> bool {
        !lock(&self.loads).is_empty()
    }

    pub fn take_loads(&self) -> Vec<Load> {
        std::mem::take(&mut lock(&self.loads))
    }

    fn key(&self, request: &Request) -> Key {
        let policies = request.policies.as_ref().unwrap_or(&self.policies);
        let cors = (request.mode == Mode::Cors).then_some(request.credentials);
        let referrer_policy = request.referrer_policy.or(policies.referrer());
        let proof = [request.nonce.clone(), request.integrity.clone()];
        (request.url.clone(), cors, request.destination, referrer_policy, proof)
    }

    pub fn fetch(&self, request: &Request) -> Result<Response, Error> {
        if request.method == "GET" && request.headers.is_empty() {
            let early = lock(&self.early).remove(&self.key(request));
            if let Some(early) = early {
                let mut result = lock(&early.result);
                loop {
                    if let Some(result) = result.take() {
                        let policies = request.policies.as_ref().unwrap_or(&self.policies);
                        policies.hear(&early.policies, &request.cause);
                        return result;
                    }
                    result = early.done.wait(result).unwrap_or_else(PoisonError::into_inner);
                }
            }
        }
        self.send(request.clone())
    }

    /// Starts to load something that the page will ask for soon.
    pub fn start_early(&self, mut request: Request) {
        let policies = Arc::new(request.policies.as_ref().unwrap_or(&self.policies).inherit());
        request.policies = Some(policies.clone());
        let early = Arc::new(Early { policies, ..Early::default() });
        let (slot, network, key) = (early.clone(), self.clone(), self.key(&request));
        let mut known = lock(&self.early);
        if known.contains_key(&key) {
            return;
        }
        let task = move || {
            let load = || network.send(request);
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(load));
            let failed = || Err(Error::Network("loading failed".to_owned()));
            *lock(&slot.result) = Some(result.unwrap_or_else(|_| failed()));
            slot.done.notify_all();
        };
        if std::thread::Builder::new().spawn(task).is_ok() {
            known.insert(key, early);
        }
    }
}

/// Tells the page's thread that there is something to do.
#[derive(Default)]
pub struct Signal {
    host: Mutex<Option<Waker>>,
    is_set: Mutex<bool>,
    changed: Condvar,
}

impl Signal {
    pub fn set_host(&self, waker: Option<Waker>) {
        *lock(&self.host) = waker;
    }

    pub fn host(&self) -> Option<Waker> {
        lock(&self.host).clone()
    }

    pub fn wake(&self) {
        if std::mem::replace(&mut *lock(&self.is_set), true) {
            return;
        }
        self.changed.notify_all();
        if let Some(host) = self.host() {
            host();
        }
    }

    pub fn clear(&self) {
        *lock(&self.is_set) = false;
    }

    /// Blocks until something happens or the time is over.
    pub fn wait(&self, most: Duration) {
        let end = Instant::now() + most;
        let mut is_set = lock(&self.is_set);
        while !*is_set {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            is_set = self.changed.wait_timeout(is_set, left).unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    /// Wakes the page at some time. One thread does this for all pages.
    pub fn wake_at(self: &Arc<Self>, time: Instant) {
        static CLOCK: OnceLock<Option<Sender<Alarm>>> = OnceLock::new();
        let clock = CLOCK.get_or_init(|| {
            let (sender, new) = channel::<Alarm>();
            let run = move || {
                let mut alarms = BinaryHeap::new();
                loop {
                    let now = Instant::now();
                    while alarms.peek().is_some_and(|alarm: &Alarm| alarm.time <= now) {
                        if let Some(signal) = alarms.pop().and_then(|alarm| alarm.signal.upgrade()) {
                            signal.wake();
                        }
                    }
                    let next = alarms.peek().map_or(Duration::from_secs(3600), |alarm| alarm.time - now);
                    match new.recv_timeout(next) {
                        Ok(alarm) => alarms.push(alarm),
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                }
            };
            std::thread::Builder::new().spawn(run).ok().map(|_| sender)
        });
        if let Some(clock) = clock {
            // The thread never ends while there is a sender.
            let _ = clock.send(Alarm { time, signal: Arc::downgrade(self) });
        }
    }
}

struct Alarm {
    time: Instant,
    signal: Weak<Signal>,
}

/// The earliest is the greatest.
impl Ord for Alarm {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        other.time.cmp(&self.time)
    }
}

impl PartialOrd for Alarm {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Alarm {
    fn eq(&self, other: &Self) -> bool {
        self.time == other.time
    }
}

impl Eq for Alarm {}

/// Most of them wait for a server, or for their turn at one.
const MAX_WORKERS: usize = 64;

type Job = Box<dyn FnOnce() + Send>;

/// Runs jobs on a few threads, in order.
#[derive(Clone, Default)]
pub struct Workers(Arc<Mutex<(VecDeque<Job>, usize)>>);

impl Workers {
    pub fn run(&self, job: impl FnOnce() + Send + 'static) {
        let mut work = lock(&self.0);
        work.0.push_back(Box::new(job));
        if work.1 == MAX_WORKERS {
            return;
        }
        let shared = self.0.clone();
        let task = move || {
            loop {
                let next = {
                    let mut work = lock(&shared);
                    let next = work.0.pop_front();
                    work.1 -= usize::from(next.is_none());
                    next
                };
                let Some(job) = next else { return };
                // What one job breaks must not stop the others.
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
            }
        };
        if std::thread::Builder::new().spawn(task).is_ok() {
            work.1 += 1;
        }
    }

    /// Forgets everything that has not started.
    pub fn clear(&self) {
        lock(&self.0).0.clear();
    }
}
