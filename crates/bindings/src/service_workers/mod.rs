//! Scripts that answer for a site without a page:
//! <https://w3c.github.io/ServiceWorker/>
//!
//! See `docs/decisions/0014-service-workers.md`.

mod container;
mod global;
mod lifecycle;
mod scripts;

pub use container::{
    CONTAINER, NAVIGATOR, REGISTRATION, SERVICE_WORKER, Services, enter, focus_moved, start,
};
pub use global::{
    CLIENT, CLIENTS, EXTENDABLE_EVENT, EXTENDABLE_MESSAGE_EVENT, INSTALL_EVENT, Made, SCOPE, Service,
    WINDOW_CLIENT, import, keep_module, kept_module, left, ready, rested,
};

use crate::embedder::{Loader, Policies};
use crate::html::messaging::Message;
use crate::post::{Commons, Post, Rest, Shared, lock};
use crate::region::Region;
use crate::world::World;
use lifecycle::{Effect, Failure, Lifecycle, News, Outcome, Snapshot, Spot, State, Task, WorkerInfo};
use spook_js::{Limits, Vm};
use spook_net::Place;
use spook_net::policies::Space;
use spook_storage::{Answer, Stores};
use std::collections::{BTreeMap, HashMap};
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
    pub(crate) shared: Shared,
}

#[derive(Default)]
struct Inside {
    life: Lifecycle,
    settings: HashMap<String, Setting>,
    clients: HashMap<String, Reach>,
    tickets: HashMap<u64, Ticket>,
    running: HashMap<u64, Running>,
    last: u64,
}

type Ticket = Box<dyn FnOnce(Result<Settled, Failure>) + Send>;
type Done = Box<dyn FnOnce(&mut Lifecycle, bool) + Send>;

/// What workers of a storage key are run with. It comes from the pages there.
#[derive(Clone)]
pub struct Setting {
    pub loader: Arc<dyn Loader>,
    pub region: Region,
    pub place: Place,
    /// How far into the network the pages may reach.
    pub space: Space,
    pub limits: Limits,
    pub stores: Arc<Stores>,
    pub origin: url::Origin,
    pub commons: Arc<Commons>,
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
        })
    }

    fn tell(&self, client: String, news: News) {
        if let Some(reach) = self.clients.get(&client) {
            reach.post.send(move |world, _| container::hear(world, Some(&client), news));
        }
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
                if effects.is_empty() {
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
                            let key = |spot: &Spot| inside.settings.get(&spot.0).cloned();
                            if let Effect::Load { spot, .. } = &load
                                && let Some(setting) = key(spot)
                            {
                                loads.push((load, setting));
                            }
                        }
                    }
                }
            }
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
        let Some(key) = inside.life.key_of(worker) else { return };
        let of_key = inside.life.clients.iter().filter(|(_, client)| client.key == key);
        of_key.filter_map(|(id, _)| inside.clients.get(id)).for_each(|reach| reach.post.call());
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

    /// Adds a client. Returns the worker that controls it.
    fn enter(
        self: &Arc<Self>,
        id: &str,
        (key, address): (String, Url),
        reach: Reach,
        setting: impl FnOnce(Arc<Commons>) -> Setting,
    ) -> Option<WorkerInfo> {
        self.change(|inside| {
            // These pages are the last to know how to load something.
            let known = inside.settings.get(&key).map(|setting| setting.commons.clone());
            let commons = known.unwrap_or_else(|| Commons::new(self.shared.clone()));
            inside.settings.insert(key.clone(), setting(commons));
            let order = (inside.next(), 0);
            inside.clients.insert(id.to_owned(), Reach { order, ..reach });
            let worker = inside.life.enter(id.to_owned(), key, address)?;
            inside.life.worker(worker)
        })
    }

    /// Says which windows of a page have the focus: one and those around it.
    fn focus(&self, clients: Vec<(String, bool)>) {
        let mut inside = self.inside();
        for (client, is_focused) in clients {
            let now = inside.next();
            if let Some(reach) = inside.clients.get_mut(&client)
                && std::mem::replace(&mut reach.is_focused, is_focused) != is_focused
                && is_focused
            {
                reach.order.1 = now;
            }
        }
    }

    pub fn leave(self: &Arc<Self>, client: &str) {
        self.change(|inside| {
            inside.clients.remove(client);
            inside.life.leave(client);
        });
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

    fn registration_of(&self, worker: u64) -> Option<Snapshot> {
        let inside = self.inside();
        inside.life.snapshot(inside.life.workers.get(&worker)?.registration)
    }

    /// A script that a worker imported when it was installed.
    fn resource(&self, worker: u64, url: &Url) -> Option<Answer> {
        self.inside().life.workers.get(&worker)?.script.resources.get(url.as_str()).cloned()
    }

    fn keep_resource(&self, worker: u64, url: &Url, answer: Answer) {
        if let Some(own) = self.inside().life.workers.get_mut(&worker) {
            own.script.resources.insert(url.to_string(), answer);
        }
    }

    /// What all workers wait for.
    pub fn rest(&self) -> Rest {
        let inside = self.inside();
        let rest = inside.running.values().map(|running| running.post.state()).min();
        if inside.tickets.is_empty() { rest.unwrap_or(Rest::Forever) } else { Rest::Never }
    }

    pub fn has_threads(&self) -> bool {
        !self.inside().running.is_empty()
    }

    /// Ends all workers of a storage key, and forgets its registrations.
    pub fn clear(self: &Arc<Self>, key: &str) {
        self.change(|inside| inside.life.clear(key));
    }

    /// How much the scripts take, by storage key. Those that only just asked for
    /// a worker are there too.
    pub fn sizes(&self) -> BTreeMap<String, u64> {
        self.inside().life.sizes()
    }

    /// Ends all threads.
    pub fn stop(&self) {
        self.inside().running.values().for_each(|running| running.post.stop());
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
