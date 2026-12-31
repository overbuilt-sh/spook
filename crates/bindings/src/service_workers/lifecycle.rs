//! What becomes of registrations, and nothing else: no threads, scripts or
//! network. Every call returns what has to be done now, and whoever does it
//! comes back with the result.
//!
//! <https://w3c.github.io/ServiceWorker/#algorithms>

use super::cookies::Subscription;
use super::routes::Route;
use spook_storage::Answer;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::{Duration, SystemTime};
use url::Url;

/// How long the cache of the network may hide a new version of a worker.
const LONGEST_UNCHECKED: Duration = Duration::from_secs(24 * 60 * 60);

/// <https://w3c.github.io/ServiceWorker/#dom-serviceworkerstate>
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd)]
pub enum State {
    Parsed,
    Installing,
    Installed,
    Activating,
    Activated,
    Redundant,
}

/// Which scripts may come from the HTTP cache.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ViaCache {
    #[default]
    Imports,
    All,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Install,
    Activate,
}

/// Where registrations are: a storage key and a scope.
pub type Spot = (String, String);

/// What a worker is made of.
#[derive(Clone, Debug)]
pub struct Script {
    pub url: Url,
    pub is_module: bool,
    /// All scripts by address, as the network gave them.
    pub resources: BTreeMap<String, Answer>,
    /// What the check found of what the version before imported: whether it is
    /// still there. The worker drops those that it does not import itself.
    pub checked: BTreeMap<String, bool>,
}

#[derive(Debug)]
pub struct Worker {
    pub registration: u64,
    pub script: Script,
    pub state: State,
    /// What it had listeners for once its script had run the first time.
    pub events: BTreeSet<String>,
    /// Who answers which requests instead of it.
    pub routes: Vec<Route>,
    skips_waiting: bool,
    /// Whether what it imports while it is installed has to be asked for again,
    /// even if the cache of the network has it.
    pub asks_again: bool,
    /// How many events it has not finished.
    busy: usize,
}

impl Worker {
    pub fn new(registration: u64, script: Script, state: State, events: BTreeSet<String>) -> Self {
        let (routes, skips_waiting, asks_again, busy) = Default::default();
        Self { registration, script, state, events, routes, skips_waiting, asks_again, busy }
    }
}

/// Whether servers are asked for pages at once, and what they are told then.
#[derive(Clone, Debug, PartialEq)]
pub struct NavigationPreload {
    pub is_enabled: bool,
    pub header: String,
}

impl Default for NavigationPreload {
    fn default() -> Self {
        Self { is_enabled: false, header: "true".to_owned() }
    }
}

#[derive(Debug)]
pub struct Registration {
    version: u64,
    pub key: String,
    pub scope: Url,
    pub via_cache: ViaCache,
    pub preload: NavigationPreload,
    /// Which cookies it wants to hear of.
    pub cookies: Vec<Subscription>,
    /// When the server was last asked for its script.
    pub checked: Option<SystemTime>,
    pub installing: Option<u64>,
    pub waiting: Option<u64>,
    pub active: Option<u64>,
}

impl Registration {
    pub fn new(key: String, scope: Url, via_cache: ViaCache) -> Self {
        let preload = NavigationPreload::default();
        let (installing, waiting, active) = (None, None, None);
        let cookies = Vec::new();
        Self {
            version: 0,
            key,
            scope,
            via_cache,
            preload,
            cookies,
            checked: None,
            installing,
            waiting,
            active,
        }
    }

    fn newest(&self) -> Option<u64> {
        self.installing.or(self.waiting).or(self.active)
    }

    /// Whether caches may have kept a new version from it for too long.
    fn is_stale(&self) -> bool {
        self.checked.is_some_and(|checked| checked.elapsed().is_ok_and(|age| age > LONGEST_UNCHECKED))
    }

    fn spot(&self) -> Spot {
        (self.key.clone(), self.scope.to_string())
    }

    fn workers(&self) -> impl Iterator<Item = u64> + use<> {
        [self.installing, self.waiting, self.active].into_iter().flatten()
    }
}

/// A window or worker that could be controlled.
#[derive(Debug)]
pub struct Client {
    pub key: String,
    pub url: Url,
    /// The registration that controls it.
    pub controller: Option<u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Task {
    Register { script: Url, is_module: bool, via_cache: ViaCache },
    Update { bypasses_cache: bool },
    Unregister,
}

struct Job {
    task: Task,
    /// The page that asked for it.
    from: Option<Url>,
    /// Who waits for the result.
    tickets: Vec<u64>,
    /// Once this is false, the same job would have to be done again.
    is_open: bool,
    /// See [`Worker::asks_again`].
    asks_again: bool,
    /// The worker that it makes.
    worker: Option<u64>,
}

/// A worker as others see it.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkerInfo {
    pub id: u64,
    pub url: Url,
    pub state: State,
}

/// A registration as others see it, with its workers: installing, waiting and
/// active.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub id: u64,
    /// What came later has a larger one.
    pub version: u64,
    pub scope: Url,
    pub via_cache: ViaCache,
    pub workers: [Option<WorkerInfo>; 3],
}

/// What came out of a job.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Registered(Box<Snapshot>),
    Unregistered(bool),
    Failed(Failure),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The rules do not allow it.
    Security,
    /// It is somewhere else, where it may not be.
    Redirected,
    /// It is not there, or no script that runs.
    Broken,
    /// Everything was cleared.
    Aborted,
}

/// What a client gets to know.
#[derive(Clone, Debug, PartialEq)]
pub enum News {
    Changed(Snapshot),
    Found(u64),
    State(u64, State),
    /// Another worker, or none, controls it.
    Controlled(Option<WorkerInfo>),
    /// A registration for it has an active worker.
    Ready(Snapshot),
}

/// What has to be done.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    Settle(u64, Outcome),
    /// Load the scripts, and call [`Lifecycle::loaded`].
    Load {
        spot: Spot,
        script: Url,
        from: Option<Url>,
        is_module: bool,
        via_cache: ViaCache,
        known: Option<u64>,
    },
    /// Run the script the first time, and call [`Lifecycle::evaluated`].
    Evaluate(u64),
    /// Fire an event, and call [`Lifecycle::fired`] once it is over.
    Fire(u64, Event),
    Stop(u64),
    /// Tell a client something.
    Tell(String, News),
    /// Tell everyone of a storage key.
    TellAll(String, News),
}

/// What [`Effect::Load`] found.
pub enum Loaded {
    /// The same as before.
    Unchanged,
    Changed(Script),
}

#[derive(Default)]
pub struct Lifecycle {
    pub registrations: BTreeMap<u64, Registration>,
    /// Those that were not unregistered.
    map: BTreeMap<Spot, u64>,
    pub workers: BTreeMap<u64, Worker>,
    pub clients: BTreeMap<String, Client>,
    jobs: BTreeMap<Spot, VecDeque<Job>>,
    last: u64,
    effects: Vec<Effect>,
    /// The storage keys of which something has to be stored.
    touched: BTreeSet<String>,
}

/// An address as a scope or script: without its fragment.
fn plain(mut url: Url) -> Url {
    url.set_fragment(None);
    url
}

impl Lifecycle {
    /// What has to be done since this was last called.
    pub fn take(&mut self) -> Vec<Effect> {
        std::mem::take(&mut self.effects)
    }

    pub fn take_touched(&mut self) -> BTreeSet<String> {
        std::mem::take(&mut self.touched)
    }

    /// Something about a registration changed that should outlive the browser.
    pub fn touch(&mut self, registration: u64) {
        if let Some(own) = self.registrations.get(&registration) {
            self.touched.insert(own.key.clone());
        }
    }

    pub fn add(&mut self, id: u64, registration: Registration) {
        self.map.insert(registration.spot(), id);
        self.registrations.insert(id, registration);
    }

    /// Goes on with what waited for a page, or for the browser to start again.
    pub fn wake(&mut self, key: &str) {
        self.of_key(key).into_iter().for_each(|id| self.try_activate(id));
    }

    pub fn id(&mut self) -> u64 {
        self.last += 1;
        self.last
    }

    /// The registration for exactly this scope.
    pub fn at(&self, spot: &Spot) -> Option<u64> {
        self.map.get(spot).copied()
    }

    pub fn worker(&self, id: u64) -> Option<WorkerInfo> {
        let worker = self.workers.get(&id)?;
        Some(WorkerInfo { id, url: worker.script.url.clone(), state: worker.state })
    }

    pub fn snapshot(&self, id: u64) -> Option<Snapshot> {
        let own = self.registrations.get(&id)?;
        let workers = [own.installing, own.waiting, own.active]
            .map(|worker| worker.and_then(|worker| self.worker(worker)));
        let (scope, via_cache, version) = (own.scope.clone(), own.via_cache, own.version);
        Some(Snapshot { id, version, scope, via_cache, workers })
    }

    /// The storage key that a worker is for.
    pub fn key_of(&self, worker: u64) -> Option<&str> {
        let registration = self.workers.get(&worker)?.registration;
        Some(&self.registrations.get(&registration)?.key)
    }

    /// <https://w3c.github.io/ServiceWorker/#scope-match-algorithm>
    pub fn find(&self, key: &str, url: &Url) -> Option<u64> {
        let url = plain(url.clone());
        let of_key = self.map.range((key.to_owned(), String::new())..).take_while(|((of, _), _)| of == key);
        let fitting = of_key.filter(|((_, scope), _)| url.as_str().starts_with(scope.as_str()));
        fitting.max_by_key(|((_, scope), _)| scope.len()).map(|(_, id)| *id)
    }

    /// All registrations of a storage key, in the order that they were made.
    pub fn of_key(&self, key: &str) -> Vec<u64> {
        let mut ids: Vec<u64> = self.map.iter().filter(|((of, _), _)| of == key).map(|(_, id)| *id).collect();
        ids.sort_unstable();
        ids
    }

    // Jobs.

    /// <https://w3c.github.io/ServiceWorker/#schedule-job-algorithm>
    pub fn schedule(&mut self, key: &str, scope: Url, task: Task, from: Option<Url>, ticket: Option<u64>) {
        let spot = (key.to_owned(), plain(scope).to_string());
        let jobs = self.jobs.entry(spot.clone()).or_default();
        if let Some(last) = jobs.back_mut().filter(|last| last.is_open && last.task == task) {
            return last.tickets.extend(ticket);
        }
        jobs.push_back(Job {
            task,
            from,
            tickets: ticket.into_iter().collect(),
            is_open: true,
            asks_again: false,
            worker: None,
        });
        if jobs.len() == 1 {
            self.run(&spot);
        }
    }

    pub fn has_jobs(&self) -> bool {
        self.jobs.values().any(|jobs| !jobs.is_empty())
    }

    fn job(&mut self, spot: &Spot) -> Option<&mut Job> {
        self.jobs.get_mut(spot)?.front_mut()
    }

    fn registered(&self, id: u64) -> Outcome {
        self.snapshot(id).map_or(Outcome::Failed(Failure::Aborted), |own| Outcome::Registered(own.into()))
    }

    fn settle(&mut self, spot: &Spot, outcome: &Outcome) {
        let Some(job) = self.job(spot) else { return };
        job.is_open = false;
        let tickets = std::mem::take(&mut job.tickets);
        self.effects.extend(tickets.into_iter().map(|ticket| Effect::Settle(ticket, outcome.clone())));
    }

    fn finish(&mut self, spot: &Spot) {
        let Some(jobs) = self.jobs.get_mut(spot) else { return };
        jobs.pop_front();
        if jobs.is_empty() {
            self.jobs.remove(spot);
        } else {
            self.run(spot);
        }
    }

    /// Ends a job that made nothing. A registration that never had a worker goes.
    fn fail(&mut self, spot: &Spot, failure: Failure) {
        self.settle(spot, &Outcome::Failed(failure));
        self.drop_empty(spot);
        self.finish(spot);
    }

    fn drop_empty(&mut self, spot: &Spot) {
        let Some(id) = self.at(spot) else { return };
        if self.registrations[&id].newest().is_none() {
            self.map.remove(spot);
            self.touched.insert(spot.0.clone());
            self.registrations.remove(&id);
        }
    }

    fn run(&mut self, spot: &Spot) {
        let Some(task) = self.job(spot).map(|job| job.task.clone()) else { return };
        match task {
            Task::Register { script, is_module, via_cache } => {
                self.register(spot, plain(script), is_module, via_cache);
            }
            Task::Update { bypasses_cache } => {
                let known = self.at(spot).and_then(|id| Some((id, self.registrations[&id].newest()?)));
                let Some((id, newest)) = known else { return self.fail(spot, Failure::Broken) };
                let Script { url, is_module, .. } = self.workers[&newest].script.clone();
                let own = self.registrations[&id].via_cache;
                let via_cache = if bypasses_cache { ViaCache::None } else { own };
                self.load(spot, url, is_module, via_cache, Some(newest));
            }
            Task::Unregister => {
                let known = self.map.remove(spot);
                self.touched.insert(spot.0.clone());
                self.settle(spot, &Outcome::Unregistered(known.is_some()));
                if let Some(id) = known {
                    self.try_clear(id);
                }
                self.finish(spot);
            }
        }
    }

    /// <https://w3c.github.io/ServiceWorker/#register-algorithm>
    fn register(&mut self, spot: &Spot, script: Url, is_module: bool, via_cache: ViaCache) {
        let Ok(scope) = Url::parse(&spot.1) else { return self.fail(spot, Failure::Broken) };
        if script.origin() != scope.origin() {
            return self.fail(spot, Failure::Security);
        }
        let known = match self.at(spot) {
            Some(id) => {
                let registration = &self.registrations[&id];
                let newest = registration.newest();
                let is_same = newest.is_some_and(|newest| {
                    let own = &self.workers[&newest].script;
                    own.url == script && own.is_module == is_module && registration.via_cache == via_cache
                });
                if is_same {
                    let registered = self.registered(id);
                    self.settle(spot, &registered);
                    return self.finish(spot);
                }
                newest
            }
            None => {
                let id = self.id();
                self.add(id, Registration::new(spot.0.clone(), scope, via_cache));
                None
            }
        };
        self.load(spot, script, is_module, via_cache, known);
    }

    fn load(&mut self, spot: &Spot, script: Url, is_module: bool, via_cache: ViaCache, known: Option<u64>) {
        let is_stale = self.at(spot).is_some_and(|id| self.registrations[&id].is_stale());
        let via_cache = if is_stale { ViaCache::None } else { via_cache };
        let mut from = None;
        if let Some(job) = self.job(spot) {
            from = job.from.take();
            job.asks_again = via_cache == ViaCache::None;
        }
        self.effects.push(Effect::Load { spot: spot.clone(), script, from, is_module, via_cache, known });
    }

    /// The server was asked for the script of a registration.
    pub fn checked(&mut self, spot: &Spot) {
        let Some(id) = self.at(spot) else { return };
        let Some(own) = self.registrations.get_mut(&id) else { return };
        let now = SystemTime::now();
        let old = own.checked.replace(now);
        // This happens for every page, and need not be known exactly.
        if old.is_none_or(|old| now.duration_since(old).is_ok_and(|age| age > LONGEST_UNCHECKED / 24)) {
            self.touch(id);
        }
    }

    /// Looks for a new version of a worker. Returns the storage key.
    pub fn update(&mut self, registration: u64) -> Option<String> {
        let own = self.registrations.get(&registration)?;
        let (key, scope) = (own.key.clone(), own.scope.clone());
        if self.at(&own.spot()) == Some(registration) {
            self.schedule(&key, scope, Task::Update { bypasses_cache: false }, None, None);
        }
        Some(key)
    }

    /// The same for one that a client uses, if it is time.
    pub fn refresh(&mut self, worker: Option<u64>) {
        let registration = self.registration_of(worker);
        if let Some(id) = registration.filter(|id| self.registrations[id].is_stale()) {
            self.update(id);
        }
    }

    /// The scripts of a job arrived, or did not.
    pub fn loaded(&mut self, spot: &Spot, result: Result<Loaded, Failure>) {
        // Everything may have been cleared meanwhile.
        let (Some(id), Some(job)) = (self.at(spot), self.job(spot)) else { return };
        let (task, asks_again) = (job.task.clone(), job.asks_again);
        match result {
            Err(failure) => self.fail(spot, failure),
            Ok(Loaded::Unchanged) => {
                self.set_via_cache(id, &task);
                let registered = self.registered(id);
                self.settle(spot, &registered);
                self.finish(spot);
            }
            Ok(Loaded::Changed(script)) => {
                let worker = self.id();
                let made = Worker::new(id, script, State::Parsed, BTreeSet::new());
                let made = Worker { asks_again, ..made };
                self.workers.insert(worker, made);
                if let Some(job) = self.job(spot) {
                    job.worker = Some(worker);
                }
                self.effects.push(Effect::Evaluate(worker));
            }
        }
    }

    fn set_via_cache(&mut self, id: u64, task: &Task) {
        if let Task::Register { via_cache, .. } = *task
            && self.registrations.get(&id).is_some_and(|own| own.via_cache != via_cache)
        {
            self.assign(id, |own| own.via_cache = via_cache);
        }
    }

    /// The registration and job that a new worker is for.
    fn place_of(&mut self, worker: u64) -> Option<(u64, Spot)> {
        let id = self.workers.get(&worker)?.registration;
        let spot = self.registrations.get(&id)?.spot();
        (self.job(&spot)?.worker == Some(worker)).then_some((id, spot))
    }

    /// A script ran the first time and has listeners for these events, or it
    /// failed.
    pub fn evaluated(&mut self, worker: u64, events: Option<BTreeSet<String>>) {
        if self.workers.get(&worker).is_none_or(|own| own.state != State::Parsed) {
            return;
        }
        let Some((id, spot)) = self.place_of(worker) else { return };
        let Some(events) = events else {
            self.workers.remove(&worker);
            self.effects.push(Effect::Stop(worker));
            return self.fail(&spot, Failure::Broken);
        };
        let installs = events.contains("install");
        if let Some(own) = self.workers.get_mut(&worker) {
            own.events = events;
        }
        // <https://w3c.github.io/ServiceWorker/#installation-algorithm>
        if let Some(task) = self.job(&spot).map(|job| job.task.clone()) {
            self.set_via_cache(id, &task);
        }
        self.assign(id, |own| own.installing = Some(worker));
        self.set_state(worker, State::Installing);
        let registered = self.registered(id);
        self.settle(&spot, &registered);
        self.tell_all(id, News::Found(id));
        if installs {
            self.effects.push(Effect::Fire(worker, Event::Install));
        } else {
            self.fired(worker, Event::Install, true);
        }
    }

    /// An event is over, and everything that it waited for. `is_fine` is false
    /// if any of that failed.
    pub fn fired(&mut self, worker: u64, event: Event, is_fine: bool) {
        let Some(own) = self.workers.get(&worker) else { return };
        let (id, state) = (own.registration, own.state);
        match (event, state) {
            (Event::Install, State::Installing) => self.installed(id, worker, is_fine),
            // Whatever went wrong, there is no way back from here.
            (Event::Activate, State::Activating) => {
                self.set_state(worker, State::Activated);
                self.try_activate(id);
            }
            _ => {}
        }
    }

    fn installed(&mut self, id: u64, worker: u64, is_fine: bool) {
        let Some((_, spot)) = self.place_of(worker) else { return };
        if !is_fine {
            self.assign(id, |own| own.installing = None);
            self.retire(worker);
            self.drop_empty(&spot);
            return self.finish(&spot);
        }
        if let Some(old) = self.registrations[&id].waiting {
            self.retire(old);
        }
        self.assign(id, |own| own.waiting = own.installing.take());
        self.set_state(worker, State::Installed);
        // It may have been unregistered meanwhile.
        self.try_activate(id);
        self.finish(&spot);
        self.try_clear(id);
    }

    // Workers.

    /// Changes which workers a registration has, and tells everyone.
    fn assign(&mut self, id: u64, change: impl FnOnce(&mut Registration)) {
        let Some(own) = self.registrations.get_mut(&id) else { return };
        change(own);
        self.last += 1;
        own.version = self.last;
        self.touch(id);
        if let Some(own) = self.snapshot(id) {
            self.tell_all(id, News::Changed(own));
        }
    }

    fn tell_all(&mut self, registration: u64, news: News) {
        if let Some(own) = self.registrations.get(&registration) {
            self.effects.push(Effect::TellAll(own.key.clone(), news));
        }
    }

    fn set_state(&mut self, worker: u64, state: State) {
        let Some(own) = self.workers.get_mut(&worker) else { return };
        own.state = state;
        if state == State::Installed {
            for (address, _) in std::mem::take(&mut own.script.checked) {
                own.script.resources.remove(&address);
            }
        }
        let registration = own.registration;
        self.touch(registration);
        self.tell_all(registration, News::State(worker, state));
    }

    /// Ends a worker for good.
    fn retire(&mut self, worker: u64) {
        self.effects.push(Effect::Stop(worker));
        self.set_state(worker, State::Redundant);
        self.workers.remove(&worker);
    }

    fn is_used(&self, registration: u64) -> bool {
        self.clients.values().any(|client| client.controller == Some(registration))
    }

    fn is_busy(&self, worker: Option<u64>) -> bool {
        worker.and_then(|worker| self.workers.get(&worker)).is_some_and(|worker| worker.busy > 0)
    }

    /// <https://w3c.github.io/ServiceWorker/#try-activate-algorithm>
    fn try_activate(&mut self, id: u64) {
        let Some(own) = self.registrations.get(&id) else { return };
        let (Some(next), old) = (own.waiting, own.active) else { return };
        if let Some(old) = old {
            let is_activating = self.workers.get(&old).is_some_and(|old| old.state == State::Activating);
            let may_replace = self.workers[&next].skips_waiting || !self.is_used(id);
            if is_activating || self.is_busy(Some(old)) || !may_replace {
                return;
            }
            self.retire(old);
        }
        // <https://w3c.github.io/ServiceWorker/#activation-algorithm>
        self.assign(id, |own| own.active = own.waiting.take());
        self.set_state(next, State::Activating);
        let Some(own) = self.snapshot(id) else { return };
        let key = &self.registrations[&id].key;
        let is_ready = |client: &Client| {
            client.key == *key && self.find(&client.key, &client.url).is_some_and(|found| found == id)
        };
        let ready: Vec<_> =
            self.clients.iter().filter(|(_, c)| is_ready(c)).map(|(id, _)| id.clone()).collect();
        self.effects.extend(ready.into_iter().map(|client| Effect::Tell(client, News::Ready(own.clone()))));
        let used = self.clients.iter().filter(|(_, client)| client.controller == Some(id));
        let news = News::Controlled(self.worker(next));
        self.effects.extend(used.map(|(client, _)| Effect::Tell(client.clone(), news.clone())));
        if self.workers[&next].events.contains("activate") {
            self.effects.push(Effect::Fire(next, Event::Activate));
        } else {
            self.fired(next, Event::Activate, true);
        }
    }

    /// Removes a registration that was unregistered once nobody needs it.
    /// <https://w3c.github.io/ServiceWorker/#try-clear-registration-algorithm>
    fn try_clear(&mut self, id: u64) {
        let Some(own) = self.registrations.get(&id) else { return };
        let is_known = self.at(&own.spot()) == Some(id);
        let is_busy = own.workers().any(|worker| self.is_busy(Some(worker)));
        if !is_known && !is_busy && own.installing.is_none() && !self.is_used(id) {
            self.remove(id);
        }
    }

    fn remove(&mut self, id: u64) {
        let Some(own) = self.registrations.get(&id) else { return };
        let workers = own.workers();
        self.assign(id, |own| (own.installing, own.waiting, own.active) = (None, None, None));
        workers.for_each(|worker| self.retire(worker));
        self.registrations.remove(&id);
    }

    /// A worker has one event more or less to finish.
    pub fn set_busy(&mut self, worker: u64, is_more: bool) {
        let Some(own) = self.workers.get_mut(&worker) else { return };
        own.busy = if is_more { own.busy + 1 } else { own.busy.saturating_sub(1) };
        let (id, busy) = (own.registration, own.busy);
        if busy == 0 {
            self.try_activate(id);
            self.try_clear(id);
        }
    }

    /// `skipWaiting()`
    pub fn skip_waiting(&mut self, worker: u64) {
        let Some(own) = self.workers.get_mut(&worker) else { return };
        own.skips_waiting = true;
        let id = own.registration;
        self.try_activate(id);
    }

    // Clients.

    /// Adds a client, which is controlled from the start if there is something
    /// for its address or that of its creator. Returns by which worker.
    ///
    /// One that was announced keeps what it got then.
    pub fn enter(&mut self, id: String, key: String, url: Url) -> Option<u64> {
        if let Some(known) = self.clients.get(&id).filter(|known| known.key == key) {
            return self.registrations.get(&known.controller?)?.active;
        }
        self.leave(&id);
        let found = self.find(&key, &url);
        let active = |id: &u64| self.registrations.get(id).and_then(|own| own.active);
        let controller = found.filter(|found| active(found).is_some());
        self.clients.insert(id, Client { key, url, controller });
        controller.as_ref().and_then(active)
    }

    /// Announces a client for what is at an address, and returns the worker to ask.
    /// If there is none for it, whoever sent it there still controls it.
    pub fn announce(&mut self, id: &str, key: &str, url: &Url) -> Option<u64> {
        if self.clients.get(id).is_some_and(|old| old.key != key) {
            self.leave(id);
        }
        let old = self.clients.remove(id).and_then(|old| old.controller);
        let active = |id: &u64| self.registrations.get(id).and_then(|own| own.active);
        let found = self.find(key, url).filter(|found| active(found).is_some());
        let worker = found.as_ref().and_then(active);
        let client = Client { key: key.to_owned(), url: url.clone(), controller: found.or(old) };
        self.clients.insert(id.to_owned(), client);
        if let Some(old) = old.filter(|_| found.is_some_and(|found| Some(found) != old)) {
            self.try_clear(old);
            self.try_activate(old);
        }
        worker
    }

    /// Adds a client that has no address of its own, and is controlled as the one
    /// that made it.
    pub fn enter_like(&mut self, id: String, key: String, url: Url, maker: &str) -> Option<u64> {
        let controller = self.clients.get(maker).filter(|own| own.key == key).and_then(|own| own.controller);
        self.leave(&id);
        self.clients.insert(id, Client { key, url, controller });
        self.registrations.get(&controller?)?.active
    }

    /// <https://w3c.github.io/ServiceWorker/#on-client-unload-algorithm>
    pub fn leave(&mut self, client: &str) {
        let Some(controller) = self.clients.remove(client).and_then(|client| client.controller) else {
            return;
        };
        self.try_clear(controller);
        self.try_activate(controller);
    }

    pub fn registration_of(&self, worker: Option<u64>) -> Option<u64> {
        let registration = self.workers.get(&worker?)?.registration;
        self.registrations.contains_key(&registration).then_some(registration)
    }

    /// Whether a storage key has anyone who needs its workers, or something for
    /// them to do.
    pub fn is_in_use(&self, key: &str) -> bool {
        self.clients.values().any(|client| client.key == key)
            || self.registrations.values().any(|own| own.key == key)
            || self.jobs.iter().any(|((of, _), jobs)| of == key && !jobs.is_empty())
    }

    /// The worker that answers for a client.
    pub fn controller(&self, client: &str) -> Option<u64> {
        self.registrations.get(&self.clients.get(client)?.controller?)?.active
    }

    /// `clients.claim()`, or false if the worker is not active.
    pub fn claim(&mut self, worker: u64) -> bool {
        let Some(id) = self.workers.get(&worker).map(|worker| worker.registration) else { return false };
        let Some(own) = self.registrations.get(&id).filter(|own| own.active == Some(worker)) else {
            return false;
        };
        let is_ours = |client: &Client| {
            client.key == own.key
                && client.controller != Some(id)
                && self.find(&own.key, &client.url) == Some(id)
        };
        let ours: Vec<_> =
            self.clients.iter().filter(|(_, c)| is_ours(c)).map(|(id, _)| id.clone()).collect();
        let mut left = BTreeSet::new();
        for client in ours {
            if let Some(own) = self.clients.get_mut(&client) {
                left.extend(own.controller.replace(id));
            }
            self.effects.push(Effect::Tell(client, News::Controlled(self.worker(worker))));
        }
        for id in left {
            self.try_clear(id);
            self.try_activate(id);
        }
        true
    }

    /// How many bytes the scripts of each storage key take.
    pub fn sizes(&self) -> BTreeMap<String, u64> {
        let mut sizes: BTreeMap<String, u64> = self.jobs.keys().map(|(key, _)| (key.clone(), 0)).collect();
        for own in self.registrations.values() {
            let scripts = own.workers().filter_map(|id| self.workers.get(&id));
            let resources = scripts.flat_map(|worker| &worker.script.resources);
            let bytes =
                resources.map(|(url, answer)| url.len() + answer.body.as_ref().map_or(0, |b| b.len()));
            *sizes.entry(own.key.clone()).or_default() += bytes.sum::<usize>() as u64;
        }
        sizes
    }

    /// Someone wants the data of a site gone, now.
    pub fn clear(&mut self, key: &str) {
        let of_key = |spot: &Spot| spot.0 == key;
        let spots: Vec<Spot> = self.jobs.keys().filter(|spot| of_key(spot)).cloned().collect();
        for spot in spots {
            for job in self.jobs.remove(&spot).unwrap_or_default() {
                let failed = Outcome::Failed(Failure::Aborted);
                self.effects.extend(job.tickets.into_iter().map(|t| Effect::Settle(t, failed.clone())));
                // Those with a state are retired below.
                if let Some(worker) =
                    job.worker.filter(|w| self.workers.get(w).is_some_and(|w| w.state == State::Parsed))
                {
                    self.workers.remove(&worker);
                    self.effects.push(Effect::Stop(worker));
                }
            }
        }
        self.map.retain(|spot, _| !of_key(spot));
        self.touched.insert(key.to_owned());
        for (id, client) in self.clients.iter_mut().filter(|(_, client)| client.key == key) {
            if client.controller.take().is_some() {
                self.effects.push(Effect::Tell(id.clone(), News::Controlled(None)));
            }
        }
        let ids: Vec<u64> =
            self.registrations.iter().filter(|(_, own)| own.key == key).map(|(id, _)| *id).collect();
        ids.into_iter().for_each(|id| self.remove(id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [&str; 2] = ["install", "activate"];

    fn url(path: &str) -> Url {
        Url::parse("https://a.example/").unwrap().join(path).unwrap()
    }

    fn spot(scope: &str) -> Spot {
        ("a".to_owned(), url(scope).to_string())
    }

    fn register(all: &mut Lifecycle, scope: &str, script: &str, ticket: u64) {
        let task = Task::Register { script: url(script), is_module: false, via_cache: ViaCache::Imports };
        all.schedule("a", url(scope), task, None, Some(ticket));
    }

    /// Lets the scripts arrive and run the first time. Returns the worker.
    fn arrive(all: &mut Lifecycle, scope: &str, script: &str, events: &[&str]) -> u64 {
        let script = Script {
            url: url(script),
            is_module: false,
            resources: BTreeMap::new(),
            checked: BTreeMap::new(),
        };
        all.loaded(&spot(scope), Ok(Loaded::Changed(script)));
        let effects = all.take();
        let Some(Effect::Evaluate(worker)) = effects.last() else { panic!("{effects:?}") };
        all.evaluated(*worker, Some(events.iter().map(|&event| event.to_owned()).collect()));
        *worker
    }

    fn state(all: &Lifecycle, worker: u64) -> Option<State> {
        all.workers.get(&worker).map(|worker| worker.state)
    }

    /// Makes a registration with an active worker.
    fn active(all: &mut Lifecycle, scope: &str) -> u64 {
        register(all, scope, "sw.js", 0);
        let worker = arrive(all, scope, "sw.js", &[]);
        assert_eq!(state(all, worker), Some(State::Activated));
        all.take();
        worker
    }

    #[test]
    fn workers_go_through_all_states() {
        let all = &mut Lifecycle::default();
        assert_eq!(all.enter("c".into(), "a".into(), url("page")), None);
        register(all, "", "sw.js", 1);
        register(all, "", "sw.js#other", 2);
        let effects = all.take();
        assert!(matches!(&effects[..], [Effect::Load { known: None, .. }]), "{effects:?}");
        let worker = arrive(all, "", "sw.js", &ALL);
        let id = all.at(&spot("")).unwrap();
        let tell = |news| Effect::Tell("c".to_owned(), news);
        let effects = all.take();
        let Effect::TellAll(key, News::Changed(own)) = &effects[0] else { panic!("{effects:?}") };
        let states = own.workers.each_ref().map(|own| own.as_ref().map(|own| (own.id, own.state)));
        assert_eq!((key.as_str(), own.id, states), ("a", id, [Some((worker, State::Parsed)), None, None]));
        let Effect::Settle(1, Outcome::Registered(own)) = &effects[2] else { panic!("{effects:?}") };
        assert_eq!(own.workers[0].as_ref().map(|own| own.state), Some(State::Installing));
        let tell_all = |news| Effect::TellAll("a".to_owned(), news);
        assert_eq!(effects[1], tell_all(News::State(worker, State::Installing)));
        assert_eq!(effects[3..], [tell_all(News::Found(id)), Effect::Fire(worker, Event::Install)]);
        all.fired(worker, Event::Install, true);
        let effects = all.take();
        assert!(
            effects.iter().any(|effect| matches!(effect, Effect::Tell(_, News::Ready(own)) if own.id == id))
        );
        assert!(effects.iter().any(|effect| matches!(effect, Effect::Settle(2, Outcome::Registered(_)))));
        assert_eq!(state(all, worker), Some(State::Activating));
        all.fired(worker, Event::Activate, false);
        assert_eq!(state(all, worker), Some(State::Activated));
        // Nothing takes over a page that was there before, unless it is asked to.
        assert_eq!(all.clients["c"].controller, None);
        all.take();
        assert!(all.claim(worker));
        assert_eq!(all.take(), [tell(News::Controlled(all.worker(worker)))]);
    }

    #[test]
    fn what_fails_leaves_nothing() {
        let all = &mut Lifecycle::default();
        let gone = |all: &Lifecycle| {
            all.at(&spot("")).is_none() && all.registrations.is_empty() && all.workers.is_empty()
        };
        register(all, "", "sw.js", 1);
        all.take();
        all.loaded(&spot(""), Err(Failure::Security));
        assert_eq!(all.take(), [Effect::Settle(1, Outcome::Failed(Failure::Security))]);
        assert!(gone(all));
        register(all, "", "sw.js", 2);
        let worker = arrive(all, "", "sw.js", &ALL);
        all.fired(worker, Event::Install, false);
        assert!(gone(all) && all.jobs.is_empty());
        all.schedule("a", url(""), Task::Update { bypasses_cache: false }, None, Some(3));
        all.schedule("a", url(""), Task::Unregister, None, Some(4));
        assert!(all.take().ends_with(&[
            Effect::Settle(3, Outcome::Failed(Failure::Broken)),
            Effect::Settle(4, Outcome::Unregistered(false)),
        ]));
        // A worker for the scripts of someone else is none.
        register(all, "", "https://b.example/sw.js", 5);
        assert_eq!(all.take(), [Effect::Settle(5, Outcome::Failed(Failure::Security))]);
    }

    #[test]
    fn caches_hide_new_versions_for_a_day_at_most() {
        let all = &mut Lifecycle::default();
        active(all, "");
        let id = all.at(&spot("")).unwrap();
        let hour = Duration::from_secs(60 * 60);
        for (hours, expected) in [(23, ViaCache::Imports), (25, ViaCache::None)] {
            all.registrations.get_mut(&id).unwrap().checked = Some(SystemTime::now() - hours * hour);
            all.update(id);
            let effects = all.take();
            let [Effect::Load { via_cache, .. }] = &effects[..] else { panic!("{effects:?}") };
            assert_eq!(*via_cache, expected);
            all.checked(&spot(""));
            assert!(!all.registrations[&id].is_stale());
            all.loaded(&spot(""), Ok(Loaded::Unchanged));
        }
        // A clock that was set back is no reason to hide anything, or to panic.
        all.registrations.get_mut(&id).unwrap().checked = Some(SystemTime::now() + 48 * hour);
        assert!(!all.registrations[&id].is_stale());
    }

    #[test]
    fn new_versions_wait_for_pages() {
        let all = &mut Lifecycle::default();
        let old = active(all, "");
        assert_eq!(all.enter("c".into(), "a".into(), url("page")), Some(old));
        register(all, "", "new.js", 1);
        let new = arrive(all, "", "new.js", &ALL);
        all.fired(new, Event::Install, true);
        assert_eq!((state(all, old), state(all, new)), (Some(State::Activated), Some(State::Installed)));
        // An event that is not finished holds it up as well.
        all.set_busy(old, true);
        all.leave("c");
        assert_eq!(state(all, new), Some(State::Installed));
        all.set_busy(old, false);
        assert_eq!((state(all, old), state(all, new)), (None, Some(State::Activating)));
        // One that comes while another activates waits for that.
        register(all, "", "newer.js", 2);
        let newer = arrive(all, "", "newer.js", &[]);
        assert_eq!(state(all, newer), Some(State::Installed));
        all.fired(new, Event::Activate, true);
        assert_eq!((state(all, new), state(all, newer)), (None, Some(State::Activated)));

        all.enter("d".into(), "a".into(), url("page"));
        register(all, "", "newest.js", 3);
        let newest = arrive(all, "", "newest.js", &[]);
        all.take();
        all.skip_waiting(newest);
        let is_told = |effect: &Effect| matches!(effect, Effect::Tell(_, News::Controlled(Some(own))) if own.id == newest);
        assert!(all.take().iter().any(is_told));
    }

    #[test]
    fn the_longest_scope_wins_within_a_key() {
        let all = &mut Lifecycle::default();
        let [root, deep] = ["", "deep/"].map(|scope| active(all, scope));
        let of = |all: &Lifecycle, key: &str, path: &str| {
            all.find(key, &url(path)).and_then(|id| all.registrations[&id].active)
        };
        assert_eq!([of(all, "a", "deep/x#y"), of(all, "a", "deep")], [Some(deep), Some(root)]);
        // The same site inside of another one has a key of its own.
        assert_eq!([of(all, "a b", "deep/"), of(all, "", "deep/")], [None, None]);
    }

    #[test]
    fn unregistered_ones_stay_as_long_as_they_are_used() {
        let all = &mut Lifecycle::default();
        let worker = active(all, "");
        all.enter("c".into(), "a".into(), url("page"));
        all.schedule("a", url(""), Task::Unregister, None, Some(1));
        assert_eq!(all.take(), [Effect::Settle(1, Outcome::Unregistered(true))]);
        assert_eq!((all.at(&spot("")), state(all, worker)), (None, Some(State::Activated)));
        // Registering again makes another one.
        let other = active(all, "");
        assert_ne!(other, worker);
        all.leave("c");
        assert_eq!((state(all, worker), state(all, other)), (None, Some(State::Activated)));
        assert_eq!(all.registrations.len(), 1);
    }

    #[test]
    fn clearing_ends_everything_at_once() {
        let all = &mut Lifecycle::default();
        let worker = active(all, "");
        all.enter("c".into(), "a".into(), url("page"));
        all.set_busy(worker, true);
        register(all, "other/", "sw.js", 7);
        register(all, "late/", "sw.js", 8);
        let script = Script {
            url: url("sw.js"),
            is_module: false,
            resources: BTreeMap::new(),
            checked: BTreeMap::new(),
        };
        all.loaded(&spot("late/"), Ok(Loaded::Changed(script)));
        all.take();
        all.clear("a");
        let effects = all.take();
        for ticket in [7, 8] {
            assert!(effects.contains(&Effect::Settle(ticket, Outcome::Failed(Failure::Aborted))));
        }
        assert!(effects.contains(&Effect::Stop(worker)));
        assert!(effects.contains(&Effect::Tell("c".into(), News::Controlled(None))));
        assert!(all.registrations.is_empty() && all.workers.is_empty() && all.jobs.is_empty());
        // What was on its way comes to nothing.
        all.loaded(&spot("other/"), Err(Failure::Broken));
        all.leave("c");
        assert_eq!(all.take(), []);
    }
}
