//! Scripts that answer for a site without a page:
//! <https://w3c.github.io/ServiceWorker/>
//!
//! See `docs/decisions/0014-service-workers.md`.

mod container;
mod control;
mod cookies;
mod fetch;
mod global;
mod lifecycle;
mod notices;
mod preload;
mod routes;
mod saved;
mod scripts;

pub use container::{
    CONTAINER, NAVIGATOR, REGISTRATION, SERVICE_WORKER, Services, enter, focus_moved, start,
};
pub use control::{Reserved, reserve, sign};
pub use cookies::{EVENT as COOKIE_EVENT, MANAGER as COOKIE_MANAGER};
pub use fetch::FETCH_EVENT;
pub use global::{
    CLIENT, CLIENTS, EXTENDABLE_EVENT, EXTENDABLE_MESSAGE_EVENT, INSTALL_EVENT, Made, NOTIFICATION_EVENT,
    SCOPE, Service, WINDOW_CLIENT, cache_mode, import, keep_module, kept_module, left, ready, rested,
};
pub use notices::{noticed, permit_inside, permits_changed, tell_permit};
pub use preload::MANAGER as PRELOAD_MANAGER;

use crate::embedder::{Loader, Policies, Request};
use crate::html::messaging::Message;
use crate::html::permission_status::Permit;
use crate::post::{Commons, Post, Rest, Shared, lock};
use crate::region::Region;
use crate::world::World;
use lifecycle::{Effect, Failure, Lifecycle, News, Outcome, Snapshot, State, Task, WorkerInfo};
use spook_js::{Limits, Vm};
use spook_net::policies::{Space, is_trustworthy};
use spook_net::{Place, Reply};
use spook_storage::{Answer, Stores};
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use url::Url;

/// How long a worker stays without anything to do.
const IDLE: Duration = Duration::from_secs(30);
/// How long an event may take with everything that it waits for.
const LONGEST: Duration = Duration::from_secs(5 * 60);

/// The service workers of all pages.
#[derive(Default)]
pub struct ServiceWorkers {
    inside: Mutex<Inside>,
    /// Where they are when the browser is closed.
    stores: Arc<Stores>,
    cookies: cookies::Watch,
    pub(crate) shared: Shared,
}

#[derive(Default)]
struct Inside {
    /// Whether all pages are gone, and nobody will ask for anything any more.
    is_over: bool,
    life: Lifecycle,
    settings: HashMap<String, Setting>,
    /// The storage keys whose workers were looked up, and how far those reach into
    /// the network before there is a page that knows.
    known: HashMap<String, Space>,
    clients: HashMap<String, Reach>,
    tickets: HashMap<u64, Ticket>,
    running: HashMap<u64, Running>,
    /// Workers that asked for a client that is only announced.
    awaited: Vec<Awaited>,
    /// Clients that a worker sends elsewhere, and who waits for what is there then.
    leaving: Vec<Awaited>,
    /// Requests for workers that are still being activated.
    held: Vec<(u64, Asked)>,
    /// The registrations that are updated soon, and when.
    updating: HashMap<u64, Instant>,
    notices: Vec<notices::Kept>,
    /// What the user said about notifications, by storage key.
    permits: HashMap<String, Permit>,
    last: u64,
}

/// A request for a worker, and where the answer goes.
struct Asked {
    request: Request,
    /// Who asks, who the answer is for if it becomes a client, and whom that
    /// replaces.
    clients: [String; 3],
    reply: Reply,
}

type Ticket = Box<dyn FnOnce(Result<Settled, Failure>) + Send>;

struct Awaited {
    client: String,
    tell: Box<dyn FnOnce(Option<ClientInfo>) + Send>,
}

impl fmt::Debug for ServiceWorkers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ServiceWorkers")
    }
}

type Done = Box<dyn FnOnce(&mut Lifecycle, bool) + Send>;

/// What pages give the workers that they use.
#[derive(Clone)]
pub struct Home {
    pub loader: Arc<dyn Loader>,
    pub region: Region,
    pub limits: Limits,
    pub stores: Arc<Stores>,
}

/// What workers of a storage key are run with. It comes from the pages there, or
/// from the first one that is about to be loaded.
#[derive(Clone)]
pub struct Setting {
    pub home: Home,
    pub place: Place,
    /// How far into the network the pages may reach.
    pub space: Space,
    pub origin: url::Origin,
    pub commons: Arc<Commons>,
}

/// What is known about a script that a worker imports.
enum Resource {
    Known(Answer),
    /// It was looked for just now, and is not there.
    Missing,
    Unknown,
}

/// How to talk to a client.
struct Reach {
    post: Arc<Post>,
    /// Its address when it was made.
    url: Url,
    is_focused: bool,
    /// When it was made and when it last got the focus. Larger is later.
    order: (u64, u64),
    kind: ClientKind,
    ancestors: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientKind {
    Window {
        is_nested: bool,
        /// Whether another window opened it.
        is_auxiliary: bool,
    },
    Worker,
    SharedWorker,
}

/// What a worker knows of a client.
#[derive(Clone, Debug)]
pub struct ClientInfo {
    pub id: String,
    pub url: Url,
    pub kind: ClientKind,
    pub is_focused: bool,
    /// The origins of the documents around it, from the inside out.
    pub ancestors: Vec<String>,
}

/// A worker that has a thread.
struct Running {
    post: Arc<Post>,
    events: HashMap<u64, (Instant, Done)>,
    since: Instant,
}

pub enum Settled {
    Registration(Box<Snapshot>),
    Unregistered(bool),
}

/// Who sent a message to a worker.
pub enum Source {
    Client(ClientInfo),
    Worker(WorkerInfo),
}

impl Inside {
    fn next(&mut self) -> u64 {
        self.last += 1;
        self.last
    }

    fn client(&self, id: &str) -> Option<ClientInfo> {
        let reach = self.clients.get(id)?;
        Some(ClientInfo {
            id: id.to_owned(),
            url: reach.url.clone(),
            kind: reach.kind,
            is_focused: reach.is_focused,
            ancestors: reach.ancestors.clone(),
        })
    }

    fn tell(&self, client: String, news: News) {
        if let Some(reach) = self.clients.get(&client) {
            reach.post.send(move |world, _| container::hear(world, Some(&client), news));
        }
    }

    /// A client that was announced is there now, or will never be.
    fn client_came(&mut self, id: &str) {
        let info = self.client(id);
        for awaited in self.awaited.extract_if(.., |awaited| awaited.client == id) {
            (awaited.tell)(info.clone());
        }
    }

    /// The window of the client `old` shows another document now, or could not. It
    /// is the client `new`, if service workers can know it.
    fn navigated(&mut self, old: &str, new: Option<&str>) {
        let info = new.and_then(|new| self.client(new));
        for awaited in self.leaving.extract_if(.., |awaited| awaited.client == old) {
            (awaited.tell)(info.clone());
        }
    }

    /// Lets the pages of a storage key look whether anything is left to wait for.
    fn wake(&self, key: &str) {
        let of_key = self.life.clients.iter().filter(|(_, client)| client.key == key);
        of_key.filter_map(|(id, _)| self.clients.get(id)).for_each(|reach| reach.post.call());
    }

    /// Tells everyone of a storage key, and workers as well.
    fn tell_all(&self, key: &str, news: &News) {
        for (id, _) in self.life.clients.iter().filter(|(_, client)| client.key == key) {
            self.tell(id.clone(), news.clone());
        }
        for (worker, running) in &self.running {
            if self.life.key_of(*worker) == Some(key) {
                let news = news.clone();
                running.post.send(move |world, _| container::hear(world, None, news));
            }
        }
    }
}

impl ServiceWorkers {
    /// Keeps workers there, and finds those of the last time.
    pub fn new(stores: Arc<Stores>) -> Self {
        Self { stores, ..Self::default() }
    }

    fn inside(&self) -> MutexGuard<'_, Inside> {
        lock(&self.inside)
    }

    /// Changes something, and does what follows from it.
    fn change<T>(self: &Arc<Self>, change: impl FnOnce(&mut Inside) -> T) -> T {
        let mut loads = Vec::new();
        let result = {
            let inside = &mut *self.inside();
            let result = change(inside);
            loop {
                let effects = inside.life.take();
                if effects.is_empty() && !self.answer_held(inside) {
                    break;
                }
                for effect in effects {
                    match effect {
                        Effect::Settle(ticket, outcome) => {
                            let settled = match outcome {
                                Outcome::Failed(failure) => Err(failure),
                                Outcome::Unregistered(was_there) => Ok(Settled::Unregistered(was_there)),
                                Outcome::Registered(own) => Ok(Settled::Registration(own)),
                            };
                            if let Some(ticket) = inside.tickets.remove(&ticket) {
                                ticket(settled);
                            }
                        }
                        Effect::Tell(client, news) => inside.tell(client, news),
                        Effect::TellAll(key, news) => inside.tell_all(&key, &news),
                        Effect::Evaluate(worker) => _ = self.start(inside, worker),
                        Effect::Fire(worker, event) => {
                            let done = Box::new(move |life: &mut Lifecycle, is_fine| {
                                life.fired(worker, event, is_fine);
                            });
                            self.dispatch(inside, worker, done, move |world, vm, token| {
                                global::fire(world, vm, event, token);
                            });
                        }
                        Effect::Stop(worker) => self.end(inside, worker),
                        load @ Effect::Load { .. } => {
                            let Effect::Load { spot, .. } = &load else { continue };
                            match inside.settings.get(&spot.0).cloned() {
                                Some(setting) => loads.push((load, setting)),
                                None => inside.life.loaded(spot, Err(Failure::Aborted)),
                            }
                        }
                    }
                }
            }
            self.save(inside);
            result
        };
        // These may be done at once.
        for (load, setting) in loads {
            scripts::load(self.clone(), load, setting);
        }
        result
    }

    /// The thread of a worker, which is started if there is none.
    fn start(self: &Arc<Self>, inside: &mut Inside, worker: u64) -> Option<Arc<Post>> {
        if let Some(running) = inside.running.get(&worker) {
            return Some(running.post.clone());
        }
        let own = inside.life.workers.get(&worker)?;
        let registration = inside.life.registrations.get(&own.registration)?;
        let setting = inside.settings.get(&registration.key)?.clone();
        let is_first = own.state == State::Parsed;
        let service = Service::new(self.clone(), worker, is_first);
        let post = Post::new(None);
        let policies = own
            .script
            .resources
            .get(own.script.url.as_str())
            .map(|answer| policies_of(answer, setting.space));
        let policies = policies.unwrap_or_default();
        let main = own.script.resources.get(own.script.url.as_str());
        let source = main.and_then(|main| main.body.clone()).unwrap_or_default();
        let source = (!own.script.is_module).then(|| crate::fetch::body::text_of(&source));
        let url = own.script.url.clone();
        crate::workers::launch_service(url, source, policies, setting, service, post.clone());
        let running = Running { post: post.clone(), events: HashMap::new(), since: Instant::now() };
        inside.running.insert(worker, running);
        Some(post)
    }

    /// Lets a worker do something for an event. `done` gets whether everything
    /// went well, at the latest when the worker ends.
    fn dispatch(
        self: &Arc<Self>,
        inside: &mut Inside,
        worker: u64,
        done: Done,
        run: impl FnOnce(&Rc<World>, &mut Vm, u64) + Send + 'static,
    ) {
        let Some(post) = self.start(inside, worker) else { return done(&mut inside.life, false) };
        let token = inside.next();
        if let Some(running) = inside.running.get_mut(&worker) {
            running.events.insert(token, (Instant::now(), done));
        }
        inside.life.set_busy(worker, true);
        post.send(move |world, vm| {
            global::when_ready(world, vm, Box::new(move |world, vm| run(world, vm, token)))
        });
    }

    /// Stops a worker, whatever it does.
    fn end(&self, inside: &mut Inside, worker: u64) {
        let Some(running) = inside.running.remove(&worker) else { return };
        running.post.stop();
        for (_, (_, done)) in running.events {
            done(&mut inside.life, false);
            inside.life.set_busy(worker, false);
        }
    }

    // What the threads of workers say.

    fn evaluated(self: &Arc<Self>, worker: u64, events: Option<Vec<String>>) {
        let events = events.map(|events| events.into_iter().collect());
        self.change(|inside| inside.life.evaluated(worker, events));
    }

    fn finished(self: &Arc<Self>, worker: u64, token: u64, is_fine: bool) {
        self.change(|inside| {
            let Some(running) = inside.running.get_mut(&worker) else { return };
            running.since = Instant::now();
            if let Some((_, done)) = running.events.remove(&token) {
                done(&mut inside.life, is_fine);
                inside.life.set_busy(worker, false);
            }
        });
    }

    /// How long a worker may wait for something to do, or `None` if it should end
    /// now. The next event starts another thread then.
    fn left(self: &Arc<Self>, worker: u64) -> Option<Duration> {
        self.change(|inside| {
            let running = inside.running.get(&worker)?;
            let oldest = running.events.values().map(|(since, _)| since.elapsed()).max();
            let left = match oldest {
                Some(oldest) => LONGEST.checked_sub(oldest),
                None => IDLE.checked_sub(running.since.elapsed()),
            };
            if left.is_none() {
                self.end(inside, worker);
            }
            left
        })
    }

    /// Wakes the pages that may have waited for a worker to have nothing to do.
    fn rested(&self, worker: u64) {
        let inside = self.inside();
        if let Some(key) = inside.life.key_of(worker) {
            inside.wake(key);
        }
    }

    /// Wakes the pages that may have waited for a check of the scripts.
    fn checked(&self, key: &str) {
        self.inside().wake(key);
    }

    /// The thread of a worker is gone.
    pub fn ended(self: &Arc<Self>, worker: u64, post: &Arc<Post>) {
        self.change(|inside| {
            if inside.running.get(&worker).is_some_and(|running| Arc::ptr_eq(&running.post, post)) {
                self.end(inside, worker);
                inside.life.evaluated(worker, None);
            }
        });
    }

    // What pages say.

    /// Adds a client, which `maker` made if that decides what controls it. Returns the worker that controls it.
    fn enter(
        self: &Arc<Self>,
        id: &str,
        replaces: Option<&str>,
        (key, address, maker): (String, Url, Option<String>),
        reach: Reach,
        setting: impl FnOnce(Arc<Commons>) -> Setting,
    ) -> Option<WorkerInfo> {
        let mut old = None;
        self.look_up(&key);
        self.change(|inside| {
            // A worker can start while its page goes. What it would leave here knows
            // this in turn, so that neither would ever go.
            if inside.is_over {
                return None;
            }
            // These pages are the last to know how to load something. What the one
            // before knew can say goodbye to this, so it goes once this is unlocked.
            let known = inside.settings.get(&key).map(|setting| setting.commons.clone());
            let commons = known.unwrap_or_else(|| Commons::new(self.shared.clone()));
            old = inside.settings.insert(key.clone(), setting(commons));
            let order = (inside.next(), 0);
            inside.clients.insert(id.to_owned(), Reach { order, ..reach });
            inside.client_came(id);
            if let Some(before) = replaces {
                inside.navigated(before, Some(id));
                inside.hand_notices(before, id);
            }
            inside.life.wake(&key);
            self.watch_cookies(inside);
            let id = id.to_owned();
            let worker = match maker {
                Some(maker) => inside.life.enter_like(id, key, address, &maker),
                None => inside.life.enter(id, key, address),
            }?;
            inside.life.worker(worker)
        })
    }

    /// Says which windows of a page have the focus: one and those around it.
    fn focus(&self, clients: Vec<(String, bool)>) {
        let mut inside = self.inside();
        let gains = |(client, is_focused): &(String, bool)| {
            *is_focused && inside.clients.get(client).is_some_and(|reach| !reach.is_focused)
        };
        // Those around the one that gets it have it since the same moment.
        let now = clients.iter().any(gains).then(|| inside.next());
        for (client, is_focused) in clients {
            if let Some(reach) = inside.clients.get_mut(&client) {
                reach.is_focused = is_focused;
                if let Some(now) = now.filter(|_| is_focused) {
                    reach.order.1 = now;
                }
            }
        }
    }

    pub fn leave(self: &Arc<Self>, client: &str) {
        let key = self.change(|inside| {
            inside.clients.remove(client);
            let key = inside.life.clients.get(client).map(|own| own.key.clone());
            inside.life.leave(client);
            key
        });
        // Without workers, nobody needs to know how the last page of a site
        // loaded something. That keeps much of the page, and may have something to
        // say when it goes, so this must not be locked then.
        let setting = key.and_then(|key| {
            let mut inside = self.inside();
            if inside.life.is_in_use(&key) { None } else { inside.settings.remove(&key) }
        });
        drop(setting);
    }

    /// Tells a client of the registration for it, if that has an active worker.
    fn ask_ready(&self, client: &str) {
        let inside = self.inside();
        let Some(own) = inside.life.clients.get(client) else { return };
        let found = inside.life.find(&own.key, &own.url).and_then(|id| inside.life.snapshot(id));
        if let Some(found) = found.filter(|found| found.workers[2].is_some()) {
            inside.tell(client.to_owned(), News::Ready(found));
        }
    }

    /// `from` is the page that asks, for the request of the script.
    fn schedule(self: &Arc<Self>, key: &str, scope: Url, task: Task, from: Option<Url>, tell: Ticket) {
        self.change(|inside| {
            let ticket = inside.next();
            inside.tickets.insert(ticket, tell);
            inside.life.schedule(key, scope, task, from, Some(ticket));
        });
    }

    /// Sends a message to a worker.
    fn post(self: &Arc<Self>, worker: u64, message: Message, source: impl FnOnce(&Inside) -> Option<Source>) {
        self.change(|inside| {
            let source = source(inside);
            self.dispatch(inside, worker, Box::new(|_, _| {}), move |world, vm, token| {
                global::receive(world, vm, message, source, token);
            });
        });
    }

    /// Lets a window that a worker controls go somewhere else. Returns whether it
    /// does control it. `tell` gets the client that is there then, if any.
    fn navigate(
        &self,
        client: &str,
        url: Url,
        worker: u64,
        tell: impl FnOnce(Option<ClientInfo>) + Send + 'static,
    ) -> bool {
        let mut inside = self.inside();
        let registration = inside.life.workers.get(&worker).map(|own| own.registration);
        let is_active = registration
            .and_then(|id| inside.life.registrations.get(&id))
            .is_some_and(|own| own.active == Some(worker));
        let controller = inside.life.clients.get(client).and_then(|own| own.controller);
        if !is_active || controller != registration {
            return false;
        }
        let Some(reach) = inside.clients.get(client) else { return false };
        // What is inside of others must not be mixed content.
        let is_nested = matches!(reach.kind, ClientKind::Window { is_nested: true, .. });
        if is_nested && reach.url.scheme() == "https" && !is_trustworthy(&url) {
            return false;
        }
        let id = client.to_owned();
        reach.post.send(move |world, _| container::navigate(world, &id, url));
        inside.leaving.push(Awaited { client: client.to_owned(), tell: Box::new(tell) });
        true
    }

    /// The window of a client went to another place, or could not.
    fn navigated(&self, old: &str, new: Option<&str>) {
        self.inside().navigated(old, new);
    }

    /// Sends a message to a client.
    fn post_to_client(&self, client: &str, message: Message, worker: u64) {
        let inside = self.inside();
        let (Some(reach), Some(from)) = (inside.clients.get(client), inside.life.worker(worker)) else {
            return;
        };
        let client = client.to_owned();
        reach.post.send(move |world, _| container::receive(world, &client, message, from));
    }

    /// Shows what a worker wrote in the console of one page: one that it controls
    /// if there is any, and the one that was used last.
    pub fn console(&self, worker: u64, level: &str, message: &str) {
        let inside = self.inside();
        let Some(key) = inside.life.key_of(worker) else { return };
        let own = inside.life.workers.get(&worker).map(|own| own.registration);
        let of_key = inside.life.clients.iter().filter(|(_, client)| client.key == key);
        let best = of_key.filter_map(|(id, client)| {
            let reach = inside.clients.get(id)?;
            let (made, focused) = reach.order;
            Some(((client.controller == own, focused, made), reach))
        });
        let Some((_, reach)) = best.max_by_key(|(order, _)| *order) else { return };
        let (level, message) = (level.to_owned(), message.to_owned());
        reach.post.send(move |world, _| world.embedder.console(&level, &message));
    }

    /// The clients that a worker may know of. `is_wanted` gets whether its
    /// registration controls them, too.
    fn clients_of(&self, worker: u64, is_wanted: impl Fn(&ClientInfo, bool) -> bool) -> Vec<ClientInfo> {
        let inside = self.inside();
        let Some(own) = inside.life.workers.get(&worker) else { return Vec::new() };
        let Some(key) = inside.life.registrations.get(&own.registration).map(|own| &own.key) else {
            return Vec::new();
        };
        let is_active = inside.life.registrations[&own.registration].active == Some(worker);
        let clients = inside.life.clients.iter().filter(|(_, client)| client.key == *key);
        let clients = clients.filter_map(|(id, client)| {
            let info = inside.client(id)?;
            let is_controlled = is_active && client.controller == Some(own.registration);
            is_wanted(&info, is_controlled).then_some((inside.clients.get(id)?.order, info))
        });
        let mut clients: Vec<_> = clients.collect();
        // Windows that had the focus come first, the last of them before all others.
        clients.sort_by_key(|((made, focused), info)| {
            (!matches!(info.kind, ClientKind::Window { .. }), std::cmp::Reverse(*focused), *made)
        });
        clients.into_iter().map(|(_, info)| info).collect()
    }

    /// Looks up one of these, and waits for it if it is not there yet.
    fn client_for(&self, worker: u64, id: &str, tell: impl FnOnce(Option<ClientInfo>) + Send + 'static) {
        let found = self.clients_of(worker, |info, _| info.id == id).pop();
        let mut inside = self.inside();
        let is_announced = !inside.clients.contains_key(id)
            && inside.life.clients.get(id).is_some_and(|own| Some(&*own.key) == inside.life.key_of(worker));
        if is_announced {
            inside.awaited.push(Awaited { client: id.to_owned(), tell: Box::new(tell) });
        } else {
            drop(inside);
            tell(found);
        }
    }

    fn registration_of(&self, worker: u64) -> Option<Snapshot> {
        let inside = self.inside();
        inside.life.snapshot(inside.life.workers.get(&worker)?.registration)
    }

    /// A script that a worker imported when it was installed.
    fn resource(&self, worker: u64, url: &Url) -> Resource {
        let mut inside = self.inside();
        let Some(own) = inside.life.workers.get_mut(&worker) else { return Resource::Missing };
        if own.script.checked.get(url.as_str()) == Some(&false) {
            return Resource::Missing;
        }
        own.script.checked.remove(url.as_str());
        own.script.resources.get(url.as_str()).cloned().map_or(Resource::Unknown, Resource::Known)
    }

    fn keep_resource(&self, worker: u64, url: &Url, answer: Answer) {
        if let Some(own) = self.inside().life.workers.get_mut(&worker) {
            own.script.resources.insert(url.to_string(), answer);
        }
    }

    /// What all workers wait for.
    pub fn rest(&self) -> Rest {
        let inside = self.inside();
        if !inside.tickets.is_empty() || inside.life.has_jobs() || self.cookies.is_busy() {
            return Rest::Never;
        }
        let updates = inside.updating.values().map(|due| Rest::Until(*due));
        let running = inside.running.values().map(|running| running.post.state());
        running.chain(updates).min().unwrap_or(Rest::Forever)
    }

    pub fn has_threads(&self) -> bool {
        !self.inside().running.is_empty()
    }

    /// Ends all workers of a storage key, and forgets its registrations.
    pub fn clear(self: &Arc<Self>, key: &str) {
        self.change(|inside| {
            // What is in the file goes with it.
            inside.known.entry(key.to_owned()).or_insert(Space::Public);
            inside.life.clear(key);
            inside.forget_notices(key);
        });
    }

    /// How much the scripts take, by storage key. Those that only just asked for
    /// a worker are there too.
    pub fn sizes(&self) -> BTreeMap<String, u64> {
        let mut sizes = self.stores.workers.sizes();
        let inside = self.inside();
        sizes.retain(|key, _| !inside.known.contains_key(key));
        sizes.extend(inside.life.sizes());
        sizes
    }
}

impl ServiceWorkers {
    /// Ends all threads, once there are no pages anymore.
    pub fn stop(&self) {
        let left = {
            let inside = &mut *self.inside();
            inside.is_over = true;
            inside.running.values().for_each(|running| running.post.stop());
            let waiting = (std::mem::take(&mut inside.awaited), std::mem::take(&mut inside.leaving));
            let asked = (std::mem::take(&mut inside.held), std::mem::take(&mut inside.tickets));
            (std::mem::take(&mut inside.settings), waiting, asked)
        };
        // These may know this, and have something to say when they go.
        drop(left);
    }
}

/// What a script answers to. Only the pages that use it know how far away its
/// server is, and it may not reach what they cannot.
fn policies_of(answer: &Answer, space: Space) -> Arc<Policies> {
    let policies = match Url::parse(&answer.url) {
        Ok(url) => Policies::from_response(&url, answer.status, &answer.headers),
        Err(_) => Policies::default(),
    };
    policies.set_space(space);
    policies.into()
}
