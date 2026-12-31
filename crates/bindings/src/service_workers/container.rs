//! What pages have: `navigator.serviceWorker`, registrations and workers.

use super::lifecycle::{Failure, News, Snapshot, State as Stage, Task, ViaCache, WorkerInfo};
use super::{
    ClientKind, Reach, Reserved, ServiceWorkers, Setting, Settled, Source, control, cookies, notices, preload,
};
use crate::dom::events;
use crate::fetch::body;
use crate::html::messaging::{self, Message};
use crate::html::permission_status::Permission;
use crate::html::{focus, location, navigable, trusted_types};
use crate::jobs;
use crate::webidl::Member::{self, Async, AsyncGet, Attr, Get, Handler, Method, Secure, WithServiceWorkers};
use crate::webidl::{Cx, Interface, State, interface};
use crate::window::Window;
use crate::world::World;
use spook_js::{JsResult, Tracer, Value};
use spook_net::Control;
use spook_net::policies::Destination;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use url::Url;

/// What a window or worker has of service workers.
#[derive(Default)]
pub struct Services {
    /// Whether this is the inside of a service worker.
    pub is_inside: Cell<bool>,
    /// Its name as a client.
    pub client: OnceCell<String>,
    /// The objects for registrations and workers, which stay the same.
    registrations: RefCell<HashMap<u64, Value>>,
    workers: RefCell<HashMap<u64, Value>>,
    container: Cell<Value>,
    controller: RefCell<Option<WorkerInfo>>,
    /// The promise `ready`, and whether it is settled.
    ready: Cell<Value>,
    is_ready: Cell<bool>,
    /// Messages that wait for `startMessages()`, unless that was called.
    waiting: RefCell<Option<Vec<(Message, WorkerInfo)>>>,
    has_started: Cell<bool>,
}

impl Services {
    pub fn trace(&self, tracer: &mut Tracer) {
        self.registrations.borrow().values().for_each(|value| tracer.value(*value));
        self.workers.borrow().values().for_each(|value| tracer.value(*value));
        tracer.value(self.container.get());
        tracer.value(self.ready.get());
    }
}

struct Worker {
    id: u64,
    url: Url,
    stage: Cell<Stage>,
}

impl State for Worker {}

pub struct Registration {
    pub id: u64,
    /// Of what it knows.
    version: Cell<u64>,
    pub scope: Url,
    via_cache: Cell<ViaCache>,
    workers: RefCell<[Option<WorkerInfo>; 3]>,
}

impl State for Registration {}

impl Registration {
    pub fn is_active(&self) -> bool {
        self.workers.borrow()[2].is_some()
    }
}

/// Makes a window or worker known as a client, if it can have service workers.
///
/// If it was announced as `reserved`, that decided what controls it.
pub fn enter(world: &Rc<World>, window: &Rc<Window>, reserved: Option<&Reserved>) {
    window.services.is_inside.set(world.scope == "ServiceWorkerGlobalScope");
    let Some(key) = window.storage_key().filter(|_| window.is_secure) else {
        return window.view.use_controller(Control::Nobody);
    };
    let kind = match world.scope {
        "Window" => ClientKind::Window {
            is_nested: window.navigable.parent.is_some(),
            is_auxiliary: window.navigable.opener.borrow().is_some(),
        },
        "DedicatedWorkerGlobalScope" => ClientKind::Worker,
        "SharedWorkerGlobalScope" => ClientKind::SharedWorker,
        _ => return,
    };
    let Some(id) = reserved.map(Reserved::id).or_else(crate::crypto::random_uuid) else { return };
    let setting = |commons| Setting {
        home: control::home(&*window.view, world.limits),
        place: window.view.place(),
        space: world.info(window.document.get()).policies().space(),
        origin: window.origin.clone(),
        commons,
    };
    let url = world.info(window.document.get()).url.borrow().clone();
    let reach = Reach {
        post: world.post.clone(),
        url,
        is_focused: false,
        order: (0, 0),
        kind,
        ancestors: window.ancestors.clone(),
    };
    if matches!(kind, ClientKind::Window { is_nested: false, .. }) {
        notices::tell_permit(window, window.view.permit(Permission::Notifications));
    }
    let all = window.view.service_workers();
    // What has no address of its own is like whoever made it.
    let is_local = matches!(reach.url.scheme(), "about" | "blob");
    let maker = is_local.then(|| {
        let around = window.navigable.parent.clone().or_else(|| window.navigable.opener.borrow().clone());
        let around = around.and_then(|around| around.window()?.services.client.get().cloned());
        reserved.and_then(Reserved::from).or(around)
    });
    let place = (key, window.address.clone(), maker.flatten());
    let controller = all.enter(&id, reserved.and_then(Reserved::replaces), place, reach, setting);
    *window.services.controller.borrow_mut() = controller;
    _ = window.services.client.set(id);
    if !world.is_worker() {
        window.view.use_controller(control::control(window));
    }
    focus_moved(world);
}

/// Lets service workers know which windows have the focus.
pub fn focus_moved(world: &World) {
    if world.is_worker() {
        return;
    }
    let focused = world.document.borrow().interaction().focused;
    let innermost = focus::window_with(world, focused);
    // A new window is not in its place yet.
    let around = std::iter::successors(innermost.navigable.parent.clone(), |own| own.parent.clone());
    let around = around.filter_map(|navigable| navigable.window());
    let having: Vec<Rc<Window>> = std::iter::once(innermost).chain(around).collect();
    let is_used = world.embedder.has_focus();
    let clients = world.open_windows().into_iter().filter_map(|window| {
        let has_it = is_used && having.iter().any(|other| Rc::ptr_eq(other, &window));
        Some((window.services.client.get()?.clone(), has_it))
    });
    world.embedder.service_workers().focus(clients.collect());
}

pub fn window_of(world: &World, client: &str) -> Option<Rc<Window>> {
    let is_it = |window: &Rc<Window>| window.services.client.get().is_some_and(|own| own == client);
    world.open_windows().into_iter().find(is_it)
}

/// A service worker wants a window to go somewhere else:
/// <https://w3c.github.io/ServiceWorker/#dom-windowclient-navigate>
pub fn navigate(world: &World, client: &str, url: Url) {
    let all = world.embedder.service_workers();
    let Some(window) = window_of(world, client) else { return all.navigated(client, None) };
    let (own, id) = (window.clone(), client.to_owned());
    world.queue_for(Some(&window), Vec::new(), move |cx, _| {
        let current = cx.world.info(own.document.get()).url.borrow().clone();
        let stays = url.fragment().is_some() && location::is_same_document(&url, &current);
        navigable::navigate(cx, &own.navigable, url, false);
        if stays {
            all.navigated(&id, Some(&id));
        }
    });
}

/// Something happened to a registration or worker.
pub fn hear(world: &World, client: Option<&str>, news: News) {
    let window = client.map_or_else(|| Some(world.window_of(0)), |client| window_of(world, client));
    let Some(window) = window else { return };
    let own = window.clone();
    world.queue_for(Some(&window), Vec::new(), move |cx, _| {
        let services = &own.services;
        match news {
            News::Changed(snapshot) => {
                let known = services.registrations.borrow().get(&snapshot.id).copied();
                if let Some(state) = known.and_then(|known| cx.state_of::<Registration>(known))
                    && state.version.get() < snapshot.version
                {
                    state.version.set(snapshot.version);
                    state.via_cache.set(snapshot.via_cache);
                    *state.workers.borrow_mut() = snapshot.workers;
                }
            }
            News::Found(id) => {
                let known = services.registrations.borrow().get(&id).copied();
                if let Some(known) = known {
                    events::fire(cx, known, "updatefound", false, false);
                }
            }
            News::State(id, stage) => {
                // Workers that have no object yet get one from this.
                let known: Vec<Value> = services.registrations.borrow().values().copied().collect();
                for state in known.into_iter().filter_map(|known| cx.state_of::<Registration>(known)) {
                    let mut workers = state.workers.borrow_mut();
                    workers.iter_mut().flatten().filter(|own| own.id == id).for_each(|own| own.state = stage);
                }
                let known = services.workers.borrow().get(&id).copied();
                if let Some((known, state)) =
                    known.and_then(|known| Some((known, cx.state_of::<Worker>(known)?)))
 // Objects may have been made with what is news only now.
 && state.stage.get() < stage
                {
                    state.stage.set(stage);
                    events::fire(cx, known, "statechange", false, false);
                }
            }
            News::Controlled(worker) => {
                *services.controller.borrow_mut() = worker;
                let container = services.container.get();
                if !container.is_undefined() {
                    events::fire(cx, container, "controllerchange", false, false);
                }
            }
            News::Ready(snapshot) => settle_ready(cx, snapshot),
        }
    });
}

fn settle_ready(cx: &mut Cx, snapshot: Snapshot) {
    let window = cx.window();
    let ready = window.services.ready.get();
    if !ready.is_undefined() && !window.services.is_ready.replace(true) {
        let object = registration(cx, snapshot);
        body::settle(cx, ready, object);
    }
}

/// The object for a worker in this window.
pub fn worker(cx: &mut Cx, info: Option<WorkerInfo>) -> JsResult {
    let Some(info) = info else { return Ok(Value::Null) };
    let window = cx.window();
    if let Some(known) = window.services.workers.borrow().get(&info.id) {
        return Ok(*known);
    }
    let state = Worker { id: info.id, url: info.url, stage: Cell::new(info.state) };
    let object = cx.create("ServiceWorker", state)?;
    window.services.workers.borrow_mut().insert(info.id, object);
    Ok(object)
}

/// The object for a registration in this window.
pub fn registration(cx: &mut Cx, snapshot: Snapshot) -> JsResult {
    let window = cx.window();
    let known = window.services.registrations.borrow().get(&snapshot.id).copied();
    if let Some(known) = known {
        return Ok(known);
    }
    let Snapshot { id, version, scope, via_cache, workers } = snapshot;
    let state = Registration {
        id,
        version: Cell::new(version),
        scope,
        via_cache: Cell::new(via_cache),
        workers: RefCell::new(workers),
    };
    let object = cx.create("ServiceWorkerRegistration", state)?;
    window.services.registrations.borrow_mut().insert(id, object);
    Ok(object)
}

/// A worker sent a message.
pub fn receive(world: &World, client: &str, message: Message, from: WorkerInfo) {
    let Some(window) = window_of(world, client) else { return };
    let services = &window.services;
    let has_loaded =
        world.info(window.document.get()).ready.get() == crate::html::script::ReadyState::Complete;
    if !services.has_started.get() && !has_loaded {
        services.waiting.borrow_mut().get_or_insert_default().push((message, from));
        return;
    }
    start(world, &window);
    deliver(world, &window, message, from);
}

fn deliver(world: &World, window: &Rc<Window>, message: Message, from: WorkerInfo) {
    world.queue_for(Some(window), Vec::new(), move |cx, _| {
        let Ok(target) = container(cx) else { return };
        let origin = from.url.origin();
        let source = worker(cx, Some(from)).unwrap_or(Value::Null);
        messaging::receive(cx, target, message, Some(origin), source);
    });
}

/// Lets messages come:
/// <https://w3c.github.io/ServiceWorker/#dom-serviceworkercontainer-startmessages>
pub fn start(world: &World, window: &Rc<Window>) {
    if !window.services.has_started.replace(true) {
        for (message, from) in window.services.waiting.take().unwrap_or_default() {
            deliver(world, window, message, from);
        }
    }
}

struct Container;

impl State for Container {}

fn container(cx: &mut Cx) -> JsResult {
    let window = cx.window();
    let known = window.services.container.get();
    if !known.is_undefined() {
        return Ok(known);
    }
    let object = cx.create("ServiceWorkerContainer", Container)?;
    window.services.container.set(object);
    Ok(object)
}

/// `navigator.serviceWorker`
pub const NAVIGATOR: Member = Secure(&Get("serviceWorker", |cx| {
    if !cx.world.is_worker() && cx.window().storage_key().is_none() {
        return cx.throw("SecurityError", "Service workers need an origin");
    }
    cx.cached("serviceWorker", container)
}));

/// Whether the window that an object is from was closed, or is about to be.
fn is_gone(cx: &Cx) -> bool {
    cx.world.window_in(cx.vm.current_realm()).is_none() || cx.window().navigable.is_gone()
}

/// The storage key and all service workers, or why there are none here.
pub fn all(cx: &mut Cx) -> JsResult<(String, Arc<ServiceWorkers>)> {
    let window = cx.window();
    if is_gone(cx) {
        return cx.throw("InvalidStateError", "The window is closed");
    }
    match window.storage_key().filter(|_| window.is_secure) {
        Some(key) => Ok((key, window.view.service_workers())),
        None => cx.throw("SecurityError", "Service workers need a secure origin"),
    }
}

/// The window of the object that something was called on, which addresses are
/// relative to.
fn home(cx: &Cx) -> Rc<Window> {
    let prototype = cx.this.as_object().and_then(|object| cx.vm.prototype(object));
    let id = cx.world.interface_id("ServiceWorkerContainer");
    let mut windows = cx.world.open_windows().into_iter();
    windows.find(|window| Some(window.prototype(id)) == prototype).unwrap_or_else(|| cx.window())
}

/// A promise for what comes out of a job.
fn schedule(cx: &mut Cx, scope: Url, task: Task) -> JsResult {
    let from = cx.world.info(cx.window().document.get()).client();
    let (key, all) = all(cx)?;
    let promise = cx.vm.new_host_promise().into();
    let is_update = matches!(task, Task::Update { .. });
    let tell = jobs::expect(cx, vec![promise], move |cx, values, result: Result<Settled, Failure>| {
        let made = match result {
            Ok(Settled::Registration(snapshot)) => registration(cx, *snapshot),
            Ok(Settled::Unregistered(was_there)) => Ok(was_there.into()),
            // Pages expect different errors for this.
            Err(Failure::Redirected) if is_update => cx.type_error("The script is somewhere else now"),
            Err(Failure::Security | Failure::Redirected) => {
                cx.throw("SecurityError", "The script may not control this scope")
            }
            Err(Failure::Broken) => cx.type_error("The service worker could not be loaded or run"),
            Err(Failure::Aborted) => cx.throw("AbortError", "The data of the site was cleared"),
        };
        body::settle(cx, values[0], made);
    });
    all.schedule(&key, scope, task, Some(from), Box::new(tell));
    Ok(promise)
}

/// Whether an address can be a script or scope.
fn check_path(cx: &mut Cx, url: &Url) -> JsResult<()> {
    if !matches!(url.scheme(), "http" | "https") {
        return cx.type_error("Only addresses with HTTP can have service workers");
    }
    let path = url.path().to_ascii_lowercase();
    if path.contains("%2f") || path.contains("%5c") {
        return cx.type_error("The address has a slash that is escaped");
    }
    Ok(())
}

/// <https://w3c.github.io/ServiceWorker/#start-register-algorithm>
fn register(cx: &mut Cx) -> JsResult {
    let sink = "ServiceWorkerContainer register";
    let address = trusted_types::argument(cx, None, trusted_types::Kind::ScriptUrl, 0, sink)?;
    let options = cx.dict(1)?;
    let scope = cx.member_string(options, "scope")?;
    let is_module = match cx.member_string(options, "type")?.as_deref() {
        None | Some("classic") => false,
        Some("module") => true,
        Some(_) => return cx.type_error("There is no such type of worker"),
    };
    let via_cache = match cx.member_string(options, "updateViaCache")?.as_deref() {
        None | Some("imports") => ViaCache::Imports,
        Some("all") => ViaCache::All,
        Some("none") => ViaCache::None,
        Some(_) => return cx.type_error("There is no such way to use the cache"),
    };
    all(cx)?;
    let window = home(cx);
    let document = window.document.get();
    let Some(mut script) = cx.world.resolve_utf8(document, &address) else {
        return cx.type_error("The address of the script is not valid");
    };
    script.set_fragment(None);
    check_path(cx, &script)?;
    let scope = match scope {
        Some(scope) => cx.world.resolve_utf8(document, &scope),
        None => script.join("./").ok(),
    };
    let Some(mut scope) = scope else { return cx.type_error("The scope is not valid") };
    scope.set_fragment(None);
    check_path(cx, &scope)?;
    if script.origin() != window.origin || scope.origin() != window.origin {
        return cx.throw("SecurityError", "The script and its scope have to be of the same origin");
    }
    let mut request = crate::embedder::Request::get(script.clone(), cx.world.info(document).client());
    request.destination = Destination::ServiceWorker;
    request.cause = crate::html::policy::cause(cx, None);
    request.policies = Some(cx.policies());
    if !request.is_allowed() {
        return cx.throw("SecurityError", "The policy of the page does not allow this script");
    }
    schedule(cx, scope, Task::Register { script, is_module, via_cache })
}

fn snapshot_for(cx: &mut Cx, url: &Url) -> JsResult<Option<Snapshot>> {
    let (key, all) = all(cx)?;
    let inside = all.inside();
    Ok(inside.life.find(&key, url).and_then(|id| inside.life.snapshot(id)))
}

pub const CONTAINER: Interface =
    interface("ServiceWorkerContainer").everywhere().secure().extends("EventTarget").members(&[
        Get("controller", |cx| {
            let window = cx.window();
            if is_gone(cx) {
                return Ok(Value::Null);
            }
            let info = window.services.controller.borrow().clone();
            worker(cx, info)
        }),
        AsyncGet("ready", |cx| {
            let window = cx.window();
            let known = window.services.ready.get();
            if !known.is_undefined() {
                return Ok(known);
            }
            let promise = cx.vm.new_host_promise().into();
            window.services.ready.set(promise);
            // It comes after everything that was told before.
            if let Some(client) = window.services.client.get() {
                window.view.service_workers().ask_ready(client);
            }
            Ok(promise)
        }),
        Async("register", 1, register),
        Async("getRegistration", 0, |cx| {
            let address = cx.string_or(0, "")?;
            let window = home(cx);
            let Some(url) = cx.world.resolve_utf8(window.document.get(), &address) else {
                return cx.type_error("The address is not valid");
            };
            if url.origin() != window.origin {
                return cx.throw("SecurityError", "The address has another origin");
            }
            let found = snapshot_for(cx, &url)?;
            found.map_or(Ok(Value::Undefined), |found| registration(cx, found))
        }),
        Async("getRegistrations", 0, |cx| {
            let (key, all) = all(cx)?;
            let found: Vec<Snapshot> = {
                let inside = all.inside();
                inside.life.of_key(&key).into_iter().filter_map(|id| inside.life.snapshot(id)).collect()
            };
            let objects =
                found.into_iter().map(|found| registration(cx, found)).collect::<JsResult<Vec<_>>>()?;
            Ok(cx.vm.new_array(objects).into())
        }),
        Method("startMessages", 0, |cx| {
            start(&cx.world, &cx.window());
            Ok(Value::Undefined)
        }),
        Handler("oncontrollerchange"),
        // Setting it starts the messages.
        Attr(
            "onmessage",
            |cx| crate::html::handlers::get(cx, "message"),
            |cx| {
                crate::html::handlers::set(cx, "message")?;
                start(&cx.world, &cx.window());
                Ok(Value::Undefined)
            },
        ),
        Handler("onmessageerror"),
    ]);

/// One of the workers of a registration.
fn slot(cx: &mut Cx, index: usize) -> JsResult {
    let info = cx.state::<Registration>()?.workers.borrow()[index].clone();
    worker(cx, info)
}

pub const REGISTRATION: Interface =
    interface("ServiceWorkerRegistration").everywhere().secure().extends("EventTarget").members(&[
        Get("installing", |cx| slot(cx, 0)),
        Get("waiting", |cx| slot(cx, 1)),
        Get("active", |cx| slot(cx, 2)),
        Get("scope", |cx| {
            let state = cx.state::<Registration>()?;
            cx.new_string(state.scope.as_str())
        }),
        Get("updateViaCache", |cx| {
            let name = cx.state::<Registration>()?.via_cache.get().name();
            cx.new_string(name)
        }),
        Async("update", 0, |cx| {
            let state = cx.state::<Registration>()?;
            let is_empty = state.workers.borrow().iter().all(Option::is_none);
            if is_empty {
                return cx.throw("InvalidStateError", "The registration has no worker");
            }
            if cx
                .world
                .inside()
                .and_then(|inside| inside.service.as_ref())
                .is_some_and(|own| own.is_installing())
            {
                return cx.throw("InvalidStateError", "The worker is not installed yet");
            }
            schedule(cx, state.scope.clone(), Task::Update { bypasses_cache: false })
        }),
        Async("unregister", 0, |cx| {
            let scope = cx.state::<Registration>()?.scope.clone();
            schedule(cx, scope, Task::Unregister)
        }),
        Get("navigationPreload", |cx| cx.cached("navigationPreload", preload::manager)),
        WithServiceWorkers(&Get("cookies", |cx| cx.cached("cookies", cookies::manager))),
        WithServiceWorkers(&Async("showNotification", 1, notices::show)),
        WithServiceWorkers(&Async("getNotifications", 0, notices::list)),
        Handler("onupdatefound"),
    ]);

pub const SERVICE_WORKER: Interface =
    interface("ServiceWorker").everywhere().secure().extends("EventTarget").members(&[
        Get("scriptURL", |cx| {
            let state = cx.state::<Worker>()?;
            cx.new_string(state.url.as_str())
        }),
        Get("state", |cx| {
            let name = match cx.state::<Worker>()?.stage.get() {
                Stage::Parsed => "parsed",
                Stage::Installing => "installing",
                Stage::Installed => "installed",
                Stage::Activating => "activating",
                Stage::Activated => "activated",
                Stage::Redundant => "redundant",
            };
            cx.new_string(name)
        }),
        Method("postMessage", 1, |cx| {
            let id = cx.state::<Worker>()?.id;
            let message = messaging::message(cx)?;
            let window = cx.window();
            if is_gone(cx) {
                return cx.throw("InvalidStateError", "The window is closed");
            }
            let own = cx.world.inside().and_then(|inside| inside.service.as_ref()).map(|service| service.id);
            window.view.service_workers().post(id, message, |inside| match own {
                Some(own) => inside.life.worker(own).map(Source::Worker),
                None => inside.client(window.services.client.get()?).map(Source::Client),
            });
            Ok(Value::Undefined)
        }),
        Handler("onstatechange"),
        Handler("onerror"),
    ]);
