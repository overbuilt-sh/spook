//! Which worker gets to see a request:
//! <https://w3c.github.io/ServiceWorker/#handle-fetch>

use super::lifecycle::{NavigationPreload, State};
use super::preload::Preload;
use super::routes::{self, Source};
use super::{Asked, Home, Inside, ServiceWorkers, Setting, fetch};
use crate::embedder::{Destination, Embedder, Mode, Request};
use crate::post::{Commons, lock};
use crate::webidl::Cx;
use crate::window::Window;
use spook_js::Limits;
use spook_net::policies::is_trustworthy;
use spook_net::{Control, Controller, Place, Reply};
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use url::Url;

/// Lets the worker that controls a client answer what that asks for.
#[derive(Debug)]
struct Controlled {
    all: Arc<ServiceWorkers>,
    client: String,
}

impl Controller for Controlled {
    fn ask(&self, request: &Request, reply: Reply) {
        // Plugins do without: <https://w3c.github.io/ServiceWorker/#implementer-concerns>
        if matches!(request.destination, Destination::Embed | Destination::Object | Destination::Report) {
            return reply.nobody();
        }
        let own = self.client.clone();
        // The first module of a worker is the worker itself.
        let is_worker = matches!(request.destination, Destination::Worker | Destination::SharedWorker);
        let clients =
            if is_worker { [String::new(), own, String::new()] } else { [own, String::new(), String::new()] };
        self.all.change(|inside| {
            // Modules are looked for once there is a worker, and may lead elsewhere.
            // What the first one imports has the same destination, but not its mode.
            let is_first = is_worker && request.mode == Mode::SameOrigin;
            let known = inside.life.clients.get(&self.client).filter(|_| is_first);
            let is_elsewhere = |url: &Url| url.origin() == request.url.origin() && *url != request.url;
            let moved = known.filter(|known| is_elsewhere(&known.url)).map(|known| known.key.clone());
            let worker = match moved {
                Some(key) => inside.life.announce(&self.client, &key, &request.url),
                None => inside.life.controller(&self.client),
            };
            self.all.ask(inside, worker, Asked { request: request.clone(), clients, reply });
            inside.life.refresh(worker);
        });
    }
}

/// A document or worker that is about to be loaded, and will be a client. Once
/// it has a window, that takes its place.
pub struct Reserved {
    all: Arc<ServiceWorkers>,
    /// Its identifier and the origin that it is for.
    known: Mutex<(String, Option<url::Origin>)>,
    /// Who asked for it.
    from: Option<String>,
    /// Whose place it takes.
    replaces: Option<String>,
    /// What a worker that nobody used yet is run with.
    home: Home,
}

impl fmt::Debug for Reserved {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Reserved").field(&lock(&self.known).0).finish()
    }
}

impl Reserved {
    pub fn id(&self) -> String {
        lock(&self.known).0.clone()
    }

    /// Whose place it takes.
    pub fn replaces(&self) -> Option<&str> {
        self.replaces.as_deref()
    }

    /// Who asked for it, if that is a client.
    pub fn from(&self) -> Option<String> {
        self.from.clone()
    }

    /// Who answers what the client asks for itself.
    pub fn control(&self) -> Control {
        Control::By(Arc::new(Controlled { all: self.all.clone(), client: self.id() }))
    }
}

impl Drop for Reserved {
    fn drop(&mut self) {
        self.all.forget(&self.id());
        if let Some(old) = &self.replaces {
            self.all.navigated(old, None);
        }
    }
}

impl Controller for Reserved {
    fn ask(&self, request: &Request, reply: Reply) {
        let url = &request.url;
        let place = match (&request.place, request.mode) {
            (Some(place), Mode::Navigate) => place.inside(url),
            (Some(place), _) => place.clone(),
            (None, _) => Place::top(url),
        };
        let origin = url.origin();
        let id = {
            let mut known = lock(&self.known);
            // Others must not find out that this was at another site before.
            if known.1.as_ref().is_some_and(|before| *before != origin) {
                self.all.forget(&known.0);
                known.0 = crate::crypto::random_uuid().unwrap_or_default();
            }
            known.1 = Some(origin.clone());
            known.0.clone()
        };
        let key = place.storage_key(&origin).filter(|_| is_trustworthy(url) && !id.is_empty());
        let Some(key) = key else { return reply.nobody() };
        self.all.look_up(&key);
        self.all.change(|inside| {
            // Nobody else may have been there since the browser started.
            let is_known = !inside.is_over && inside.life.find(&key, url).is_some();
            if let Some(space) = inside.known.get(&key).filter(|_| is_known) {
                let setting = || Setting {
                    home: self.home.clone(),
                    place: place.clone(),
                    space: *space,
                    origin: origin.clone(),
                    commons: Commons::new(self.all.shared.clone()),
                };
                inside.settings.entry(key.clone()).or_insert_with(setting);
                inside.life.wake(&key);
            }
            let worker = inside.life.announce(&id, &key, url);
            let from = self.from.clone().filter(|_| request.mode != Mode::Navigate);
            // Others must not find out what else this window showed.
            let replaces = self.replaces.clone();
            let is_same = |old: &String| inside.life.clients.get(old).is_some_and(|old| old.key == key);
            let replaces = replaces.filter(is_same).unwrap_or_default();
            let clients = [from.unwrap_or_default(), id, replaces];
            self.all.ask(inside, worker, Asked { request: request.clone(), clients, reply });
            // Whether there is a new version is looked at whenever a page opens.
            if let Some(registration) = inside.life.registration_of(worker) {
                self.all.update_later(inside, registration);
            }
        });
    }
}

/// How long after a page was asked for a new version of its worker is looked for.
/// The page is more urgent, and wants to hear of it.
const PATIENCE: Duration = Duration::from_secs(1);

impl ServiceWorkers {
    fn update_later(self: &Arc<Self>, inside: &mut Inside, which: u64) {
        if inside.updating.contains_key(&which) {
            return;
        }
        inside.updating.insert(which, Instant::now() + PATIENCE);
        let all = Arc::downgrade(self);
        let update = move || {
            std::thread::sleep(PATIENCE);
            let Some(all) = all.upgrade() else { return };
            let key = all.change(|inside| {
                inside.updating.remove(&which);
                inside.life.update(which)
            });
            if let Some(key) = key {
                all.checked(&key);
            }
        };
        // Without a thread it has to wait for the next page.
        if std::thread::Builder::new().name("update".to_owned()).spawn(update).is_err() {
            inside.updating.remove(&which);
        }
    }

    /// Announces a client that `from` asked for. It has a new identifier unless it
    /// takes over `old`, that of an empty document.
    pub fn reserve(
        self: &Arc<Self>,
        from: Option<String>,
        old: Option<String>,
        replaces: Option<String>,
        home: Home,
    ) -> Arc<Reserved> {
        let id = old.or_else(crate::crypto::random_uuid).unwrap_or_default();
        Arc::new(Reserved { all: self.clone(), known: Mutex::new((id, None)), from, replaces, home })
    }

    /// Whether a worker would answer a request of the user for a page.
    pub fn would_answer(&self, url: &Url) -> bool {
        let Some(key) = Place::top(url).storage_key(&url.origin()) else { return false };
        self.look_up(&key);
        self.inside().life.find(&key, url).is_some()
    }

    /// Forgets a client that was announced, unless it is there now.
    fn forget(self: &Arc<Self>, id: &str) {
        self.change(|inside| {
            if !inside.clients.contains_key(id) {
                inside.life.leave(id);
                inside.client_came(id);
            }
        });
    }

    fn ask(self: &Arc<Self>, inside: &mut Inside, worker: Option<u64>, mut asked: Asked) {
        let found = worker.and_then(|worker| Some((worker, inside.life.workers.get(&worker)?)));
        if let Some((worker, own)) = found.filter(|(_, own)| !own.routes.is_empty()) {
            let began = Instant::now();
            let source = routes::find(&own.routes, &asked.request, inside.running.contains_key(&worker));
            asked.reply = routes::note(asked.reply, source.as_ref(), began);
            match source {
                Some(Source::Network) => return asked.reply.nobody(),
                Some(Source::Cache(name)) => {
                    let key = inside.life.key_of(worker).unwrap_or_default();
                    return routes::look_up(inside, key, name, asked);
                }
                Some(Source::Race) if asked.request.method == "GET" => asked.reply = asked.reply.race(),
                _ => {}
            }
        }
        match found {
            Some((worker, own)) if own.events.contains("fetch") => {
                if own.state == State::Activating {
                    inside.held.push((worker, asked));
                } else {
                    self.answer(inside, worker, asked);
                }
            }
            _ => asked.reply.nobody(),
        }
    }

    fn answer(self: &Arc<Self>, inside: &mut Inside, worker: u64, asked: Asked) {
        let preload = self.preload(inside, worker, &asked.request);
        self.dispatch(inside, worker, Box::new(|_, _| {}), move |world, _, token| {
            fetch::handle(world, asked, preload, token);
        });
    }

    /// Asks for a page ahead, if the registration wants that.
    fn preload(&self, inside: &Inside, worker: u64, request: &Request) -> Option<Preload> {
        let registration = inside.life.workers.get(&worker)?.registration;
        let registration = inside.life.registrations.get(&registration)?;
        let is_page = request.mode == Mode::Navigate && request.method == "GET";
        let setting = inside.settings.get(&registration.key)?;
        let NavigationPreload { is_enabled, header } = &registration.preload;
        (is_page && *is_enabled).then(|| Preload::start(&*setting.home.loader, request, header))
    }

    /// Calls `look` with the settings for a registration and whether it has an
    /// active worker.
    pub fn with_preload<T>(
        self: &Arc<Self>,
        registration: u64,
        look: impl FnOnce(&mut NavigationPreload, bool) -> T,
    ) -> Option<T> {
        self.change(|inside| {
            let own = inside.life.registrations.get_mut(&registration)?;
            let before = own.preload.clone();
            let result = look(&mut own.preload, own.active.is_some());
            if own.preload != before {
                inside.life.touch(registration);
            }
            Some(result)
        })
    }

    /// Passes on what had to wait until a worker was activated. Returns whether
    /// there was anything.
    pub(super) fn answer_held(self: &Arc<Self>, inside: &mut Inside) -> bool {
        let is_waiting =
            |worker: &u64| inside.life.workers.get(worker).is_some_and(|own| own.state == State::Activating);
        let (held, ready): (Vec<_>, Vec<_>) =
            std::mem::take(&mut inside.held).into_iter().partition(|(worker, _)| is_waiting(worker));
        inside.held = held;
        let had_any = !ready.is_empty();
        for (worker, asked) in ready {
            self.answer(inside, worker, asked);
        }
        had_any
    }
}

/// Says who may answer a request of a window or worker.
pub fn sign(window: &Window, request: &mut Request) {
    if request.controller.is_unknown() && request.mode != Mode::Navigate {
        request.controller = control(window);
    }
}

/// Who answers what a window or worker asks for.
pub fn control(window: &Window) -> Control {
    let all = window.view.service_workers();
    window
        .services
        .client
        .get()
        .map_or(Control::Nobody, |client| Control::By(Arc::new(Controlled { all, client: client.clone() })))
}

/// What a page gives the workers that it uses.
pub fn home(view: &dyn Embedder, limits: Limits) -> Home {
    Home { loader: view.loader(), region: view.region(), limits, stores: view.stores() }
}

/// Announces what a script asks for, maybe in place of an empty document.
pub fn reserve(cx: &Cx, old: Option<&Window>, replaces: Option<String>) -> Arc<Reserved> {
    let window = cx.window();
    let id = |window: &Window| window.services.client.get().cloned();
    window.view.service_workers().reserve(
        id(&window),
        old.and_then(id),
        replaces,
        home(&*window.view, cx.world.limits),
    )
}
