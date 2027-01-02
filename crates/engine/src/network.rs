//! What background threads share with the page: loading, and waking it up.

use crate::page::Waker;
use crate::parsed::ParsedSheets;
use crate::profile::INTERVAL;
use crate::responsive::Screen;
use crate::services::Services;
use spook_bindings::{
    BlobLoader, Connect, Home, Post, Region, Reserved, ServiceWorkers, SessionAreas, StorageArea,
};
use spook_graphics::Bitmap;
use spook_media::Mixer;
use spook_net::policies::{Destination, Policies, ReferrerPolicy, Sandbox};
use spook_net::ports;
use spook_net::{
    CacheMode, Control, Credentials, Error, Event, EventStream, Load, Loading, Loads, Mode, Place, Request,
    Response, ScriptCookies, Socket, StreamNews, TellSocket, Url,
};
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

/// How many bytes of `localStorage` stay in memory although no page uses them.
const MAX_UNUSED: usize = 4 << 20;

/// How many requests wait until the page is there.
const MAX_LATE: usize = 32;

pub type GivenPictures = Rc<RefCell<HashMap<String, Arc<Bitmap>>>>;

/// What all pages of a browser share.
pub struct Session {
    pub services: Services,
    pub region: RefCell<Region>,
    /// `localStorage` by storage key.
    pub storage: RefCell<HashMap<String, Rc<StorageArea>>>,
    /// What `indexedDB` and `caches` have.
    pub stores: Arc<Stores>,
    pub workers: Arc<ServiceWorkers>,
    pub sheets: Rc<ParsedSheets>,
    /// What the host lets its own pages show, by name.
    pub pictures: GivenPictures,
    /// Where the sound of pages goes, if anyone can hear it.
    pub mixer: RefCell<Option<Arc<Mixer>>>,
    /// What sites know cameras and microphones by is made with this.
    pub device_secret: [u8; 32],
    /// The `sessionStorage` of every page.
    pub tabs: RefCell<Vec<rc::Weak<SessionAreas>>>,
    /// Where to reach the pages.
    pub posts: RefCell<Vec<Weak<Post>>>,
    /// Which versions of `localStorage` were written, and when.
    saved: RefCell<(HashMap<String, u64>, Option<Instant>)>,
}

impl Session {
    pub fn new(services: Services) -> Self {
        let stores = Arc::new(Stores::new(services.archives.clone()));
        let mut device_secret = [0; 32];
        // Sites are still told apart without it.
        let _ = getrandom::fill(&mut device_secret);
        Self {
            workers: Arc::new(ServiceWorkers::new(stores.clone())),
            stores,
            services,
            region: RefCell::default(),
            storage: RefCell::default(),
            sheets: Rc::default(),
            pictures: Rc::default(),
            mixer: RefCell::default(),
            device_secret,
            tabs: RefCell::default(),
            posts: RefCell::default(),
            saved: RefCell::default(),
        }
    }

    /// The `localStorage` of a storage key.
    pub fn storage(&self, key: &str) -> Rc<StorageArea> {
        if let Some(area) = self.storage.borrow().get(key) {
            return area.clone();
        }
        self.let_go();
        let area = Rc::new(StorageArea::from_text(&self.services.areas.read(key)));
        self.storage.borrow_mut().insert(key.to_owned(), area.clone());
        area
    }

    /// Frees the `localStorage` that no page uses, if that is much. It is read
    /// again when it is needed.
    fn let_go(&self) {
        let (mut areas, mut saved) = (self.storage.borrow_mut(), self.saved.borrow_mut());
        let versions = &mut saved.0;
        let is_unused = |area: &Rc<StorageArea>| Rc::strong_count(area) == 1;
        let unused: usize = areas.values().filter(|area| is_unused(area)).map(|area| area.bytes()).sum();
        if unused <= MAX_UNUSED {
            return;
        }
        // What was written can still be on its way, or did not work.
        let is_there = |key: &str, area: &StorageArea| {
            area.version() == 0
                || versions.get(key) == Some(&area.version())
                    && self.services.areas.read(key) == area.to_text()
        };
        areas.retain(|key, area| !is_unused(area) || !is_there(key, area));
        versions.retain(|key, _| areas.contains_key(key));
    }

    /// Has everything written that changed. Returns when to call this again, if
    /// it is too early for that and not wanted `now`.
    pub fn save(&self, now: bool) -> Option<Instant> {
        self.save_areas(now).into_iter().chain(self.services.browser.save(now)).min()
    }

    fn save_areas(&self, now: bool) -> Option<Instant> {
        let (areas, saved) = (self.storage.borrow(), &mut *self.saved.borrow_mut());
        let (versions, last) = saved;
        let is_new =
            |key: &str, area: &StorageArea| area.version() != versions.get(key).copied().unwrap_or(0);
        let changed: Vec<_> = areas.iter().filter(|(key, area)| is_new(key, area)).collect();
        if changed.is_empty() || !self.services.browser.keeps_data() {
            return None;
        }
        if let Some(last) = last.filter(|last| !now && last.elapsed() < INTERVAL) {
            return Some(last + INTERVAL);
        }
        *last = Some(Instant::now());
        for (key, area) in changed {
            versions.insert(key.clone(), area.version());
            self.services.areas.write(key, area.to_text());
        }
        None
    }
}

impl Default for Session {
    fn default() -> Self {
        Self::new(Services::default())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.save(true);
        self.workers.stop();
        self.stores.finish();
    }
}

/// More than this are not told to the page.
const MAX_LOADS: usize = 1000;

/// Requests that differ in any of these get answers of their own.
type Key = (Url, Option<String>, Option<Credentials>, Destination, ReferrerPolicy, [String; 2], bool);

type Done = Box<dyn FnOnce(Result<Response, Error>) + Send>;
pub(crate) type OnSize = Box<dyn FnOnce([u32; 2]) + Send>;

fn image_prefix(request: &Request, report: OnSize) -> spook_net::Prefix {
    let origin = request.url.origin();
    let inspect = move |response: &Response| {
        if let Some(size) = crate::images::partial_size(response, &origin) {
            report(size);
        }
    };
    (Bitmap::header_ready, Box::new(inspect))
}

/// Loads things for one document, on any thread.
#[derive(Clone)]
pub struct Network {
    /// Who does that.
    outside: Arc<dyn Loads>,
    /// What scripts see of the cookies.
    pub cookies: Arc<dyn ScriptCookies>,
    /// What the document allows itself, which every request is held to.
    pub policies: Arc<Policies>,
    pub place: Place,
    /// Where the document is going to be shown, if that is known already.
    pub screen: Option<Screen>,
    accept_language: Arc<str>,
    /// The address of the document, which scripts may change.
    url: Arc<Mutex<Option<Url>>>,
    /// Who may answer in place of a server.
    controller: Arc<Mutex<Control>>,
    /// What service workers know the document as before it has a window.
    pub reserved: Option<Arc<Reserved>>,
    /// Answers for what scripts made.
    blobs: Arc<Mutex<Option<BlobLoader>>>,
    /// Which external style sheet gave an address, and what it says about
    /// referrers.
    sheets: Arc<Mutex<HashMap<String, (Url, ReferrerPolicy)>>>,
    /// Requests that were sent before anything asked for them.
    early: Arc<Mutex<HashMap<Key, Early>>>,
    /// Those that wait until the page has everything that it needs itself, or
    /// nothing if it does.
    late: Arc<Mutex<Option<Vec<Request>>>>,
    /// What was loaded for the page, until that asks.
    loads: Arc<Mutex<Vec<Load>>>,
}

/// A request that was sent before the page asked for the answer.
struct Early {
    /// Those of the request alone, as nobody asked for it yet.
    policies: Arc<Policies>,
    state: EarlyState,
    /// The parser and the network can arrive in either order. Keep only
    /// validated dimensions, never another copy of the response body.
    size: Option<[u32; 2]>,
    on_size: Option<OnSize>,
}

enum EarlyState {
    /// With who asked in the meantime.
    Loading(Option<Done>, Option<Loading>),
    Ready(Box<Result<Response, Error>>),
    /// Someone has it. Whoever asks next sends a request of their own.
    Taken {
        has_worked: bool,
    },
}

impl Network {
    pub fn new(session: &Session) -> Self {
        let accept_language = session.region.borrow().accept_language().into();
        Self::made(
            (session.services.network.clone(), session.services.cookies.clone()),
            accept_language,
            Arc::default(),
            Place::default(),
        )
    }

    fn made(
        (outside, cookies): (Arc<dyn Loads>, Arc<dyn ScriptCookies>),
        accept_language: Arc<str>,
        policies: Arc<Policies>,
        place: Place,
    ) -> Self {
        Self {
            outside,
            cookies,
            policies,
            place,
            screen: None,
            accept_language,
            url: Arc::default(),
            controller: Arc::default(),
            reserved: None,
            blobs: Arc::default(),
            sheets: Arc::default(),
            early: Arc::default(),
            late: Arc::new(Mutex::new(Some(Vec::new()))),
            loads: Arc::default(),
        }
    }

    /// The same for another document.
    pub fn with(&self, policies: Arc<Policies>) -> Self {
        let (outside, accept_language) =
            ((self.outside.clone(), self.cookies.clone()), self.accept_language.clone());
        let mut network = Self::made(outside, accept_language, policies, self.place.clone());
        network.screen = self.screen;
        if let Some(reserved) = &self.reserved {
            // It is known by now who controls the document.
            network.controller = Arc::new(Mutex::new(reserved.control()));
            network.reserved = Some(reserved.clone());
        }
        network
    }

    /// Announces the document of a navigation to service workers.
    pub fn announce(&mut self, session: &Session, request: &mut Request, home: Home) {
        let reserved = session.workers.reserve(None, None, request.replaces.clone(), home);
        request.controller = Control::By(reserved.clone());
        self.reserved = Some(reserved);
    }

    pub fn use_controller(&self, controller: Control) {
        *lock(&self.controller) = controller;
    }

    /// Whether an address has the origin of the page.
    pub fn is_own(&self, url: &Url) -> bool {
        lock(&self.url).as_ref().is_some_and(|client| client.origin() == url.origin())
    }

    pub fn use_blobs(&self, blobs: BlobLoader) {
        *lock(&self.blobs) = Some(blobs);
    }

    /// The document is at `url`. In a sandbox, it does not ask in the name of
    /// its site.
    pub fn set_document(&self, url: Option<Url>) {
        let is_own = self.policies.sandbox().allows(Sandbox::SAME_ORIGIN);
        self.set_client(if is_own { url } else { Url::parse("data:,").ok() });
    }

    pub fn set_client(&self, client: Option<Url>) {
        *lock(&self.url) = client;
    }

    pub fn client(&self) -> Option<Url> {
        lock(&self.url).clone()
    }

    /// Remembers that an external style sheet mentions `address`.
    pub fn mentioned(&self, address: &str, sheet: &Url, policy: ReferrerPolicy) {
        // Which part of it is meant makes no difference for the request.
        let address = address.split('#').next().unwrap_or_default();
        lock(&self.sheets).entry(address.to_owned()).or_insert_with(|| (sheet.clone(), policy));
    }

    /// A request of the document.
    pub fn request(&self, url: Url) -> Request {
        Request::get(url, lock(&self.url).clone())
    }

    /// A request for something that the style of the document mentions. It
    /// comes from the style sheet, if that is not part of the document:
    /// <https://drafts.csswg.org/css-values/#fetch-a-style-resource>
    pub fn request_of_style(&self, url: Url) -> Request {
        let address = url.as_str().split('#').next().unwrap_or_default();
        let sheet = lock(&self.sheets).get(address).cloned();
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

    fn complete(&self, mut request: Request) -> Request {
        let is_chosen = |(name, _): &(String, String)| name.eq_ignore_ascii_case("accept-language");
        if !request.headers.iter().any(is_chosen) {
            request.headers.push(("Accept-Language".to_owned(), self.accept_language.to_string()));
            request.way.has_own_languages = true;
        }
        // Navigations know best where they lead.
        if request.mode != Mode::Navigate {
            request.policies.get_or_insert_with(|| self.policies.clone());
            request.place.get_or_insert_with(|| self.place.clone());
            if request.controller.is_unknown() {
                request.controller = lock(&self.controller).clone();
            }
        }
        // The page may choose another before this is on its way. That it has
        // none yet counts as well, or the network would ask again later.
        if let Some(policies) = &request.policies {
            let usual = ReferrerPolicy::StrictOriginWhenCrossOrigin;
            request.referrer_policy = request.referrer_policy.or(policies.referrer()).or(usual);
        }
        request
    }

    /// The same as [`Self::load`] for what no script asks for. The page is told
    /// about it.
    pub fn load_and_tell(
        &self,
        request: Request,
        done: impl FnOnce(Result<Response, Error>) + Send + 'static,
    ) -> Option<Loading> {
        self.observe_and_tell(request, None, done)
    }

    pub fn observe_and_tell(
        &self,
        request: Request,
        header: Option<OnSize>,
        done: impl FnOnce(Result<Response, Error>) + Send + 'static,
    ) -> Option<Loading> {
        let load = Load::start(&request);
        // What style sheets of others load is not for the page to know.
        let is_own =
            load.initiator != "css" || request.referrer.as_ref().is_none_or(|from| self.is_own(from));
        let loads = self.loads.clone();
        self.load_observed(request, header, move |result| {
            if is_own {
                tell(&loads, load.end(&result));
            }
            done(result);
        })
    }

    /// The same, blocking until it is complete.
    pub fn fetch_and_tell(&self, request: Request) -> Result<Response, Error> {
        wait(|done| self.load_and_tell(request, done))
    }

    pub fn has_loads(&self) -> bool {
        !lock(&self.loads).is_empty()
    }

    pub fn take_loads(&self) -> Vec<Load> {
        std::mem::take(&mut lock(&self.loads))
    }

    /// How much of all that is there.
    #[cfg(test)]
    pub fn count(&self) -> usize {
        lock(&self.late).iter().flatten().count()
            + lock(&self.early).len()
            + lock(&self.sheets).len()
            + lock(&self.loads).len()
    }

    fn key(&self, request: &Request) -> Key {
        let policies = request.policies.as_ref().unwrap_or(&self.policies);
        let cors = (request.mode == Mode::Cors).then_some(request.credentials);
        // Style sheets name the usual one for what they ask for.
        let usual = ReferrerPolicy::StrictOriginWhenCrossOrigin;
        let referrer_policy = request.referrer_policy.or(policies.referrer()).or(usual);
        // These wait for nobody, so nobody takes them.
        let is_prefetch = request.is_prefetch();
        // Pages put a nonce on all of their links, but style sheets have none for
        // a font, and nothing goes by it there.
        let nonce = if request.destination == Destination::Font { "" } else { request.nonce.as_str() };
        let proof = [nonce.to_owned(), request.integrity.clone()];
        // What one origin may read is not for others.
        let origin = request.client.as_ref().map(|client| client.origin().ascii_serialization());
        (request.url.clone(), origin, cors, request.destination, referrer_policy, proof, is_prefetch)
    }

    /// Loads something, and passes it on on another thread, where that must
    /// not take long. Dropping what this returns stops it.
    pub fn load(
        &self,
        request: Request,
        done: impl FnOnce(Result<Response, Error>) + Send + 'static,
    ) -> Option<Loading> {
        self.load_observed(request, None, done)
    }

    fn load_observed(
        &self,
        request: Request,
        header: Option<OnSize>,
        done: impl FnOnce(Result<Response, Error>) + Send + 'static,
    ) -> Option<Loading> {
        if request.url.scheme() == "blob" {
            // Scripts may take back what they made right after this.
            let blobs = lock(&self.blobs).clone();
            let request = self.complete(request);
            let answer = blobs.ok_or_else(|| "there is no such blob".to_owned()).and_then(|b| b(&request));
            done(answer.map_err(Error::Network));
            return None;
        }
        let is_plain = request.method == "GET" && request.headers.is_empty();
        if is_plain && request.cache == CacheMode::Default {
            let mut all = lock(&self.early);
            if let Some(Early { policies, state, size, on_size }) = all.get_mut(&self.key(&request)) {
                // What was not allowed is known only now to matter.
                let own = request.policies.as_ref().unwrap_or(&self.policies).clone();
                let (early, cause) = (policies.clone(), request.cause.clone());
                let hear = move || own.hear(&early, &cause);
                match state {
                    EarlyState::Loading(waiting @ None, _) => {
                        if let Some(report) = header {
                            if let Some(size) = size.take() {
                                report(size);
                            } else {
                                *on_size = Some(report);
                            }
                        }
                        *waiting = Some(Box::new(move |result| {
                            hear();
                            done(result);
                        }));
                        return None;
                    }
                    EarlyState::Ready(result) => {
                        let taken = EarlyState::Taken { has_worked: result.is_ok() };
                        if let EarlyState::Ready(result) = std::mem::replace(state, taken) {
                            drop(all);
                            hear();
                            done(*result);
                        }
                        return None;
                    }
                    EarlyState::Loading(..) | EarlyState::Taken { .. } => {}
                }
            }
        }
        let Some(report) = header else { return self.load_anew(request, done) };
        let is_kept = request.keepalive;
        let request = self.complete(request);
        let prefix = image_prefix(&request, report);
        let loading = self.outside.load_with_prefix(request, prefix, Box::new(done));
        keep(loading, is_kept)
    }

    /// The same as [`Self::load`], but never answers with what started early,
    /// as that is only for the document that it started for.
    pub fn load_anew(
        &self,
        request: Request,
        done: impl FnOnce(Result<Response, Error>) + Send + 'static,
    ) -> Option<Loading> {
        let is_kept = request.keepalive;
        keep(self.outside.load(self.complete(request), Box::new(done)), is_kept)
    }

    /// Loads something, blocking until it is complete.
    pub fn fetch(&self, request: &Request) -> Result<Response, Error> {
        wait(|done| self.load(request.clone(), done))
    }

    /// Loads something, and tells what arrives when it does.
    pub fn stream(&self, request: Request, tell: impl FnMut(Event) + Send + 'static) -> Loading {
        self.outside.start(self.complete(request), Box::new(tell))
    }

    pub fn open_socket(
        &self,
        request: Request,
        origin: String,
        protocols: Vec<String>,
        limits: spook_net::Limits,
        tell: TellSocket,
    ) -> Socket {
        self.outside.open_socket(request, origin, protocols, limits, tell)
    }

    /// Opens ports for a call between pages.
    pub fn open_ports(&self, settings: ports::Settings, tell: ports::Tell) -> ports::Ports {
        self.outside.open_ports(settings, tell)
    }

    /// Opens a stream of messages.
    pub fn listen(&self, request: Request, tell: impl FnMut(StreamNews) + Send + 'static) -> EventStream {
        let loads = self.loads.clone();
        let ended = move |load| self::tell(&loads, load);
        self.outside.listen(self.complete(request), Box::new(ended), Box::new(tell))
    }

    /// The same for scripts, which may ask for something that started early.
    pub fn stream_known(
        &self,
        request: Request,
        mut tell: impl FnMut(Event) + Send + 'static,
    ) -> Option<Loading> {
        let is_early = lock(&self.early).contains_key(&self.key(&request));
        if !is_early {
            let is_kept = request.keepalive;
            let loading = self.stream(request, tell);
            if is_kept {
                loading.detach();
                return None;
            }
            return Some(loading);
        }
        self.load(request, move |result| match result {
            Ok(mut response) => {
                let body = std::mem::take(&mut response.body);
                tell(Event::Start(Box::new(response)));
                tell(Event::Data(body.into()));
                tell(Event::End(Ok(())));
            }
            Err(error) => tell(Event::End(Err(error))),
        })
    }

    /// The same as [`Self::start_early`] for what only later pages profit from,
    /// so that the page is there first.
    pub fn start_late(&self, request: Request) {
        if let Some(late) = &mut *lock(&self.late) {
            if late.len() < MAX_LATE {
                late.push(request);
            }
            return;
        }
        self.start_early(request);
    }

    /// The page has everything that it needs.
    pub fn page_loaded(&self) {
        let late = lock(&self.late).take();
        for request in late.into_iter().flatten() {
            self.start_early(request);
        }
    }

    /// Forgets what is only for the document, as that is gone. Service workers
    /// may go on with this for as long as the browser runs.
    pub fn end(&self) {
        lock(&self.late).take();
        // These can stop requests, which may have something to say.
        let early = std::mem::take(&mut *lock(&self.early));
        drop(early);
        lock(&self.sheets).clear();
        lock(&self.loads).clear();
    }

    /// Starts to load something that the page will ask for soon. Returns whether
    /// nothing had done so before.
    pub fn start_early(&self, mut request: Request) -> bool {
        // Nobody takes these, so they only have to be in the cache.
        let is_for_later = request.is_prefetch() || request.destination == Destination::CompressionDictionary;
        let own = request.policies.as_ref().unwrap_or(&self.policies);
        // Nobody asks for these again who could hear about violations.
        let policies = if is_for_later { own.clone() } else { Arc::new(own.inherit()) };
        request.policies = Some(policies.clone());
        let key = self.key(&request);
        let mut early = lock(&self.early);
        if early.contains_key(&key) {
            return false;
        }
        // A transport may report the prefix or complete synchronously.
        // Reserve the key before starting it and never hold the map lock
        // across the call into the transport.
        early.insert(
            key.clone(),
            Early { policies, state: EarlyState::Loading(None, None), size: None, on_size: None },
        );
        drop(early);
        // This must not keep alive what would stop it.
        let (all, own) = (Arc::downgrade(&self.early), key.clone());
        // Pages know of what they ask for like this even if nothing uses it.
        let load = (request.initiator == "link").then(|| (Load::start(&request), self.loads.clone()));
        let done = move |mut result: Result<Response, Error>| {
            if let Some((load, loads)) = load {
                tell(&loads, load.end(&result));
                if let Ok(response) = &mut result {
                    response.times.is_told = true;
                }
            }
            let Some(all) = all.upgrade() else { return };
            let mut all = lock(&all);
            let Some(Early { state, on_size, size, .. }) = all.get_mut(&own) else { return };
            *on_size = None;
            *size = None;
            let taken = EarlyState::Taken { has_worked: result.is_ok() };
            match std::mem::replace(state, taken) {
                EarlyState::Loading(Some(done), _) => {
                    drop(all);
                    done(result);
                }
                // It is in the cache now, if it may be.
                _ if is_for_later => {}
                _ => *state = EarlyState::Ready(result.into()),
            }
        };
        let request = self.complete(request);
        let loading = if request.destination == Destination::Image
            && request.integrity.is_empty()
            && matches!(request.url.scheme(), "http" | "https")
            && self.is_own(&request.url)
        {
            let (all, own) = (Arc::downgrade(&self.early), key.clone());
            let report = move |dimensions| {
                let Some(all) = all.upgrade() else { return };
                let mut all = lock(&all);
                let Some(entry) = all.get_mut(&own) else { return };
                if let Some(report) = entry.on_size.take() {
                    drop(all);
                    report(dimensions);
                } else {
                    entry.size = Some(dimensions);
                }
            };
            let prefix = image_prefix(&request, Box::new(report));
            self.outside.load_with_prefix(request, prefix, Box::new(done))
        } else {
            self.outside.load(request, Box::new(done))
        };
        let mut early = lock(&self.early);
        if let Some(Early { state: EarlyState::Loading(_, handle), .. }) = early.get_mut(&key) {
            *handle = Some(loading);
        }
        true
    }

    /// Whether [`Self::load`] would answer this with something that started
    /// early and that nobody has taken yet.
    pub fn has_early(&self, request: &Request) -> bool {
        let is_plain = request.method == "GET" && request.headers.is_empty();
        is_plain
            && request.cache == CacheMode::Default
            && matches!(
                lock(&self.early).get(&self.key(request)).map(|early| &early.state),
                Some(EarlyState::Loading(None, _) | EarlyState::Ready(_))
            )
    }

    /// Whether something that started early arrived, or `None` if it is on its
    /// way.
    pub fn early_state(&self, request: &Request) -> Option<bool> {
        let key = self.key(request);
        if lock(&self.late).iter().flatten().any(|late| self.key(late) == key) {
            return None;
        }
        match lock(&self.early).get(&key).map(|early| &early.state) {
            Some(EarlyState::Loading(..)) => None,
            Some(EarlyState::Ready(result)) => Some(result.is_ok()),
            Some(EarlyState::Taken { has_worked }) => Some(*has_worked),
            None => Some(false),
        }
    }

    /// Prepares for requests to a server that will come soon.
    pub fn connect(&self, url: &Url, place: Option<&Place>, how: Connect) {
        match how {
            Connect::Fully { with_credentials } => {
                self.outside.preconnect(url, place, with_credentials, self.policies.space());
            }
            Connect::OnlyName => self.outside.prepare_name(url, place),
        }
    }
}

/// Has something go on by itself if it outlives the page.
fn keep(loading: Loading, is_kept: bool) -> Option<Loading> {
    if is_kept {
        loading.detach();
        return None;
    }
    Some(loading)
}

fn tell(loads: &Mutex<Vec<Load>>, load: Load) {
    let mut loads = lock(loads);
    if load.has_news() && loads.len() < MAX_LOADS {
        loads.push(load);
    }
}

fn wait(start: impl FnOnce(Done) -> Option<Loading>) -> Result<Response, Error> {
    let (sender, result) = channel();
    let _loading = start(Box::new(move |result| _ = sender.send(result)));
    result.recv().unwrap_or_else(|_| Err(Error::Network("loading failed".to_owned())))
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

/// They only compute, as nobody waits for the network here.
const MAX_WORKERS: usize = 8;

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
