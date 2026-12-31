//! The inside of a service worker.

use super::fetch::Fetching;
use super::lifecycle::Event as Stage;
use super::{ClientInfo, ClientKind, Resource, ServiceWorkers, Source, container, notices, routes, scripts};
use crate::dom::events;
use crate::embedder::{CacheMode, Destination, Request, Response};
use crate::fetch::body;
use crate::fetch::response::{answer, from_answer};
use crate::html::cookies;
use crate::html::messaging::{self, Message};
use crate::jobs;
use crate::post::Letter;
use crate::streams::{queue_microtask, react, resolved};
use crate::webidl::Field::{Any, Object, Required, Str};
use crate::webidl::Member::{Async, Field, Get, Handler, Method};
use crate::webidl::{Cx, Interface, State, interface};
use crate::world::World;
use spook_js::{JsResult, Tracer, Value, Vm};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use url::Url;

/// What a worker knows about being one.
pub struct Service {
    pub(super) all: Arc<ServiceWorkers>,
    pub id: u64,
    /// Whether its script never ran before.
    pub is_first: bool,
    /// What came before its script had run.
    early: RefCell<Vec<Letter>>,
    is_ready: Cell<bool>,
    /// Events that are not over, by their tokens.
    events: RefCell<HashMap<u64, Rc<Extended>>>,
    pub user: notices::Acted,
}

/// An event that may take longer than its listeners.
pub struct Extended {
    token: u64,
    /// How much it waits for.
    pub pending: Cell<usize>,
    has_failed: Cell<bool>,
    pub is_dispatching: Cell<bool>,
    /// What it has to answer.
    pub fetching: Option<Rc<Fetching>>,
}

// It moves to its thread before anything is in there.
pub struct Made {
    all: Arc<ServiceWorkers>,
    id: u64,
    is_first: bool,
}

impl Service {
    #[expect(clippy::new_ret_no_self, reason = "it is only whole on its own thread")]
    pub fn new(all: Arc<ServiceWorkers>, id: u64, is_first: bool) -> Made {
        Made { all, id, is_first }
    }

    pub fn trace(&self, tracer: &mut Tracer) {
        for event in self.events.borrow().values() {
            event.fetching.iter().for_each(|own| own.trace(tracer));
        }
    }

    pub fn is_installing(&self) -> bool {
        use super::lifecycle::State::{Installing, Parsed};
        self.all
            .inside()
            .life
            .workers
            .get(&self.id)
            .is_some_and(|own| matches!(own.state, Parsed | Installing))
    }
}

impl Made {
    pub fn settle(self) -> Service {
        let Self { all, id, is_first } = self;
        let (early, events) = (RefCell::default(), RefCell::default());
        let user = notices::Acted::default();
        Service { all, id, is_first, early, is_ready: Cell::new(false), events, user }
    }

    /// What to call when the thread is over.
    pub fn ending(&self) -> (Arc<ServiceWorkers>, u64) {
        (self.all.clone(), self.id)
    }

    pub fn all(&self) -> Arc<ServiceWorkers> {
        self.all.clone()
    }
}

pub(super) fn service(world: &World) -> Option<&Service> {
    world.inside()?.service.as_ref()
}

/// How long a worker may wait, or `None` if it should end now.
pub fn left(world: &World) -> Option<Duration> {
    let own = service(world)?;
    own.all.left(own.id)
}

/// The worker has nothing more to do for now.
pub fn rested(world: &World) {
    if let Some(own) = service(world) {
        own.all.rested(own.id);
    }
}

/// A request that is not answered yet, or not completely.
pub fn fetching(world: &World, token: u64) -> Option<Rc<Fetching>> {
    let event = service(world)?.events.borrow().get(&token)?.clone();
    event.fetching.clone()
}

/// The script ran, or could not.
pub fn ready(cx: &mut Cx, is_fine: bool) {
    let world = cx.world.clone();
    let Some(own) = service(&world) else { return };
    let kinds = is_fine.then(|| {
        let platform = cx.window().platform.clone();
        let listeners = platform.listeners.borrow();
        listeners.iter().map(|listener| listener.kind.to_string()).collect()
    });
    own.is_ready.set(true);
    if own.is_first {
        own.all.evaluated(own.id, kinds);
    }
    let early = own.early.take();
    cx.queue(Vec::new(), move |cx, _| {
        let world = cx.world.clone();
        early.into_iter().for_each(|letter| letter(&world, cx.vm));
    });
}

/// Does something once the script has run.
pub fn when_ready(world: &Rc<World>, vm: &mut Vm, letter: Letter) {
    match service(world).filter(|own| !own.is_ready.get()) {
        Some(own) => own.early.borrow_mut().push(letter),
        None => letter(world, vm),
    }
}

// Events.

/// Fires an event that can wait for promises, and tells once it is over.
/// `after` runs once all listeners did.
pub fn dispatch(
    world: &Rc<World>,
    token: u64,
    fetching: Option<Rc<Fetching>>,
    make: impl FnOnce(&mut Cx) -> Value + 'static,
    after: impl FnOnce(&mut Cx, Value, &Extended) + 'static,
) {
    let window = world.window_of(0);
    world.queue_for(Some(&window), Vec::new(), move |cx, _| {
        let world = cx.world.clone();
        let Some(own) = service(&world) else { return };
        let event = make(cx);
        cx.hold(&[event]);
        let extended = Rc::new(Extended {
            token,
            pending: Cell::new(0),
            has_failed: Cell::new(false),
            is_dispatching: Cell::new(true),
            fetching,
        });
        own.events.borrow_mut().insert(token, extended.clone());
        cx.set_cached_in(event, "token", (token as f64).into());
        let global = cx.vm.global();
        events::dispatch(cx, global.into(), event);
        extended.is_dispatching.set(false);
        after(cx, event, &extended);
        finish(cx, &extended);
    });
}

/// Lets others know that an event is over, if it is.
pub fn finish(cx: &Cx, event: &Extended) {
    let world = cx.world.clone();
    let Some(own) = service(&world) else { return };
    let is_over = event.pending.get() == 0 && !event.is_dispatching.get();
    if is_over && own.events.borrow_mut().remove(&event.token).is_some() {
        let (token, is_fine) = (event.token, !event.has_failed.get());
        // What comes from it runs before anything that follows from its end.
        cx.queue(Vec::new(), move |cx, _| {
            if let Some(own) = service(&cx.world) {
                own.all.finished(own.id, token, is_fine);
            }
        });
    }
}

/// `event.waitUntil(promise)`:
/// <https://w3c.github.io/ServiceWorker/#dom-extendableevent-waituntil>
fn wait_until(cx: &mut Cx) -> JsResult {
    let promise = promise(cx);
    let Some(event) = extended(cx)? else {
        return cx.throw("InvalidStateError", "The event is over, or was made by a script");
    };
    extend(cx, &event, promise);
    Ok(Value::Undefined)
}

/// An argument that is to be a promise. Other promises for the same would be
/// settled later.
pub fn promise(cx: &mut Cx) -> Value {
    let value = cx.arg(0);
    if cx.vm.is_promise(value) { value } else { resolved(cx, value) }
}

/// What is known about the event that a method was called on, unless it is over.
pub fn extended(cx: &mut Cx) -> JsResult<Option<Rc<Extended>>> {
    let token = cx.cached("token", |_| Ok(Value::Undefined))?;
    let world = cx.world.clone();
    Ok(token.as_number().and_then(|token| service(&world)?.events.borrow().get(&(token as u64)).cloned()))
}

/// Lets an event wait for a promise.
pub fn extend(cx: &mut Cx, event: &Rc<Extended>, promise: Value) {
    event.pending.set(event.pending.get() + 1);
    let event = event.clone();
    react(cx, promise, &[], move |cx, _, result| {
        event.has_failed.set(event.has_failed.get() || result.is_err());
        let event = event.clone();
        // Who reacts to the same promise can still make the event longer.
        queue_microtask(cx, Vec::new(), move |cx, _| {
            event.pending.set(event.pending.get() - 1);
            finish(cx, &event);
        });
        Ok(Value::Undefined)
    });
}

pub fn fire(world: &Rc<World>, _: &mut Vm, stage: Stage, token: u64) {
    let make = move |cx: &mut Cx| match stage {
        Stage::Install => events::create(cx, "InstallEvent", "install", [false; 3], &[]),
        Stage::Activate => events::create(cx, "ExtendableEvent", "activate", [false; 3], &[]),
    };
    dispatch(world, token, None, make, |_, _, _| {});
}

/// A message came from a client or worker.
pub fn receive(world: &Rc<World>, _: &mut Vm, message: Message, source: Option<Source>, token: u64) {
    let make = move |cx: &mut Cx| {
        let (sender, source) = match source {
            Some(Source::Client(info)) => (Some(info.url.origin()), client(cx, info)),
            Some(Source::Worker(info)) => (Some(info.url.origin()), container::worker(cx, Some(info))),
            None => (None, Ok(Value::Null)),
        };
        let source = source.unwrap_or(Value::Null);
        cx.hold(&[source]);
        messaging::open_message(cx, message, |cx, kind, data, ports| {
            let origin = sender.as_ref().map(url::Origin::ascii_serialization).unwrap_or_default();
            let origin = cx.vm.new_string(&origin);
            let fields = [("data", data), ("ports", ports), ("origin", origin), ("source", source)];
            let object = events::create(cx, "ExtendableMessageEvent", kind, [false; 3], &fields);
            if let Some(event) = cx.state_of::<events::Event>(object) {
                *event.sender.borrow_mut() = sender;
            }
            object
        })
    };
    dispatch(world, token, None, make, |_, _, _| {});
}

const fn event(name: &'static str) -> Interface {
    interface(name)
        .within("ServiceWorkerGlobalScope")
        .extends("ExtendableEvent")
        .constructor(1, events::construct)
}

pub const EXTENDABLE_EVENT: Interface =
    event("ExtendableEvent").extends("Event").members(&[Method("waitUntil", 1, wait_until)]);

pub const INSTALL_EVENT: Interface = event("InstallEvent").members(&[Async("addRoutes", 1, routes::add)]);

pub const NOTIFICATION_EVENT: Interface = event("NotificationEvent")
    .constructor(2, construct_notification_event)
    .members(&[Field("notification", Required), Field("action", Str(""))]);

/// `new NotificationEvent(type, options)`
fn construct_notification_event(cx: &mut Cx) -> JsResult {
    let options = cx.dict(1)?;
    let notification = cx.member(options, "notification")?.unwrap_or_default();
    if !cx.is(notification, "Notification") {
        return cx.type_error("The event is about no notification");
    }
    events::construct(cx)
}

/// `new ExtendableMessageEvent(type, options)`
fn construct_message_event(cx: &mut Cx) -> JsResult {
    let options = cx.dict(1)?;
    let source = cx.member(options, "source")?.unwrap_or(Value::Null);
    let kinds = ["Client", "ServiceWorker", "MessagePort"];
    if source != Value::Null && !kinds.iter().any(|kind| cx.is(source, kind)) {
        return cx.type_error("The source is no client, service worker or port");
    }
    let mut ports = Vec::new();
    if let Some(given) = cx.member(options, "ports")? {
        if !given.is_object() {
            return cx.type_error("The ports are no list");
        }
        ports = cx.vm.values_of(given)?;
        if !ports.iter().all(|port| cx.is(*port, "MessagePort")) {
            return cx.type_error("The ports are not all a MessagePort");
        }
    }
    let event = events::construct(cx)?;
    let ports = cx.vm.new_array(ports);
    cx.freeze(ports)?;
    if let Some(state) = cx.state_of::<events::Event>(event) {
        state.set_field("ports", ports.into());
    }
    Ok(event)
}

pub const EXTENDABLE_MESSAGE_EVENT: Interface =
    event("ExtendableMessageEvent").constructor(1, construct_message_event).members(&[
        Field("data", Any),
        Field("origin", Str("")),
        Field("lastEventId", Str("")),
        Field("source", Object),
        Field("ports", Any),
    ]);

// Clients.

struct Client(ClientInfo);

impl State for Client {}

fn client(cx: &mut Cx, info: ClientInfo) -> JsResult {
    let interface = if matches!(info.kind, ClientKind::Window { .. }) { "WindowClient" } else { "Client" };
    cx.create(interface, Client(info))
}

pub const CLIENT: Interface = interface("Client").within("ServiceWorkerGlobalScope").members(&[
    Get("url", |cx| {
        let state = cx.state::<Client>()?;
        cx.new_string(state.0.url.as_str())
    }),
    Get("id", |cx| {
        let state = cx.state::<Client>()?;
        cx.new_string(&state.0.id)
    }),
    Get("frameType", |cx| {
        let kind = cx.state::<Client>()?.0.kind;
        cx.new_string(match kind {
            ClientKind::Window { is_nested: true, .. } => "nested",
            ClientKind::Window { is_auxiliary: true, .. } => "auxiliary",
            ClientKind::Window { .. } => "top-level",
            _ => "none",
        })
    }),
    Get("type", |cx| {
        let kind = cx.state::<Client>()?.0.kind;
        cx.new_string(match kind {
            ClientKind::Window { .. } => "window",
            ClientKind::Worker => "worker",
            ClientKind::SharedWorker => "sharedworker",
        })
    }),
    Method("postMessage", 1, |cx| {
        let state = cx.state::<Client>()?;
        let message = messaging::message(cx)?;
        if let Some(own) = service(&cx.world) {
            own.all.post_to_client(&state.0.id, message, own.id);
        }
        Ok(Value::Undefined)
    }),
]);

pub const WINDOW_CLIENT: Interface =
    interface("WindowClient").within("ServiceWorkerGlobalScope").extends("Client").members(&[
        Get("visibilityState", |cx| cx.new_string("visible")),
        Get("focused", |cx| Ok(cx.state::<Client>()?.0.is_focused.into())),
        Async("navigate", 1, |cx| {
            let address = cx.string(0)?;
            let state = cx.state::<Client>()?;
            let url = cx.world.resolve(cx.window().document.get(), &address);
            let Some(url) = url.filter(|url| matches!(url.scheme(), "http" | "https")) else {
                return cx.type_error("The address is not one that a window can go to");
            };
            let world = cx.world.clone();
            let Some(own) = service(&world) else { return Ok(Value::Undefined) };
            let promise = cx.vm.new_host_promise().into();
            let origin = cx.window().origin.clone();
            let tell = jobs::expect(cx, vec![promise], move |cx, values, found: Option<ClientInfo>| {
                let found = found.filter(|info| info.url.origin() == origin);
                let made = found.map_or(Ok(Value::Null), |info| client(cx, info));
                body::settle(cx, values[0], made);
            });
            if own.all.navigate(&state.0.id, url, own.id, tell) {
                Ok(promise)
            } else {
                cx.type_error("The worker does not control this window")
            }
        }),
        Get("ancestorOrigins", |cx| {
            cx.cached("ancestorOrigins", |cx| {
                let state = cx.state::<Client>()?;
                let origins = state.0.ancestors.iter().map(|origin| cx.vm.new_string(origin)).collect();
                let list = cx.vm.new_array(origins);
                cx.freeze(list)?;
                Ok(list.into())
            })
        }),
        Async("focus", 0, |cx| {
            let state = cx.state::<Client>()?;
            notices::focus(cx, &state.0.id)?;
            client(cx, ClientInfo { is_focused: true, ..state.0.clone() })
        }),
    ]);

/// `clients.matchAll(options)`
fn match_all(cx: &mut Cx) -> JsResult {
    let options = cx.dict(0)?;
    let is_wide = cx.member_bool(options, "includeUncontrolled")?;
    let wanted = cx.member_string(options, "type")?.unwrap_or_else(|| "window".to_owned());
    if !matches!(wanted.as_str(), "window" | "worker" | "sharedworker" | "all") {
        return cx.type_error("There is no such type of client");
    }
    let world = cx.world.clone();
    let Some(own) = service(&world) else { return Ok(Value::Undefined) };
    let found = own.all.clients_of(own.id, |info, is_controlled| {
        let kind = match info.kind {
            ClientKind::Window { .. } => "window",
            ClientKind::Worker => "worker",
            ClientKind::SharedWorker => "sharedworker",
        };
        (is_controlled || is_wide) && (wanted == "all" || wanted == kind)
    });
    let objects = found.into_iter().map(|info| client(cx, info)).collect::<JsResult<Vec<_>>>()?;
    let array = cx.vm.new_array(objects);
    cx.freeze(array)?;
    Ok(array.into())
}

pub const CLIENTS: Interface = interface("Clients").within("ServiceWorkerGlobalScope").members(&[
    Async("get", 1, |cx| {
        let id = cx.string(0)?;
        let world = cx.world.clone();
        let Some(own) = service(&world) else { return Ok(Value::Undefined) };
        let promise = cx.vm.new_host_promise().into();
        let tell = jobs::expect(cx, vec![promise], |cx, values, found: Option<ClientInfo>| {
            let made = found.map_or(Ok(Value::Undefined), |info| client(cx, info));
            body::settle(cx, values[0], made);
        });
        own.all.client_for(own.id, &id, tell);
        Ok(promise)
    }),
    Async("matchAll", 0, match_all),
    Async("openWindow", 1, notices::open_window),
    Async("claim", 0, |cx| {
        let world = cx.world.clone();
        let is_active = service(&world).is_some_and(|own| own.all.change(|inside| inside.life.claim(own.id)));
        if is_active {
            Ok(Value::Undefined)
        } else {
            cx.throw("InvalidStateError", "The worker is not active")
        }
    }),
]);

/// `importScripts` takes what was there when the worker was installed.
/// Returns the address after redirects and the text, or None if there is none.
pub fn import(cx: &mut Cx, url: &Url, request: Request) -> Option<(Url, String)> {
    let world = cx.world.clone();
    let own = service(&world)?;
    let answer = match own.all.resource(own.id, url) {
        Resource::Known(answer) => answer,
        Resource::Unknown if own.is_installing() => {
            let request = Request { destination: Destination::Script, cache: cache_mode(&world), ..request };
            let answer = scripts::check(cx.request_now(request, None)).ok()?;
            own.all.keep_resource(own.id, url, answer.clone());
            answer
        }
        _ => return None,
    };
    let body = answer.body.unwrap_or_default();
    Some((Url::parse(&answer.url).unwrap_or_else(|_| url.clone()), crate::fetch::body::text_of(&body)))
}

/// Whether what a service worker imports may come from the cache of the network.
pub fn cache_mode(world: &World) -> CacheMode {
    let asks_again = |own: &Service| own.all.inside().life.workers.get(&own.id).is_some_and(|w| w.asks_again);
    match service(world).is_some_and(asks_again) {
        true => CacheMode::NoCache,
        false => CacheMode::Default,
    }
}

/// What there is for a module of a service worker, or `None` if the network has
/// to be asked.
pub fn kept_module(world: &World, url: &Url) -> Option<Result<Response, String>> {
    let own = service(world)?;
    match own.all.resource(own.id, url) {
        Resource::Known(answer) => Some(Ok(from_answer(answer, url))),
        Resource::Unknown if own.is_first => None,
        _ => Some(Err("it was not there when the worker was installed".to_owned())),
    }
}

/// Remembers a module for the next time that a service worker starts.
pub fn keep_module(world: &World, url: &Url, result: &Result<Response, String>) {
    if let (Some(own), Ok(response)) = (service(world), result)
        && response.is_ok()
    {
        own.all.keep_resource(own.id, url, answer(response.clone(), "GET"));
    }
}

pub const SCOPE: Interface =
    interface("ServiceWorkerGlobalScope").in_itself().extends("WorkerGlobalScope").members(&[
        Get("clients", |cx| cx.cached("clients", |cx| cx.create("Clients", ()))),
        Get("registration", |cx| {
            let world = cx.world.clone();
            let own = service(&world);
            let snapshot = own.and_then(|own| own.all.registration_of(own.id));
            snapshot.map_or(Ok(Value::Null), |snapshot| container::registration(cx, snapshot))
        }),
        Get("serviceWorker", |cx| {
            let world = cx.world.clone();
            let info = service(&world).and_then(|own| own.all.inside().life.worker(own.id));
            container::worker(cx, info)
        }),
        Async("skipWaiting", 0, |cx| {
            let world = cx.world.clone();
            if let Some(own) = service(&world) {
                own.all.change(|inside| inside.life.skip_waiting(own.id));
            }
            // An event for that comes first.
            let promise = cx.vm.new_host_promise().into();
            let tell = jobs::expect(cx, vec![promise], |cx, values, ()| {
                body::settle(cx, values[0], Ok(Value::Undefined));
            });
            tell(());
            Ok(promise)
        }),
        cookies::STORE,
        Handler("oncookiechange"),
        Handler("oninstall"),
        Handler("onactivate"),
        Handler("onfetch"),
        Handler("onmessage"),
        Handler("onmessageerror"),
        Handler("onnotificationclick"),
        Handler("onnotificationclose"),
    ]);
