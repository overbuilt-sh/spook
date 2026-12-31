//! The inside of a worker: its thread, and what its scripts see as `self`.

use super::host::Host;
use super::{Plan, Worker, read};
use crate::dom::events;
use crate::embedder::{Credentials, Destination, Policies, Request};
use crate::html::error::{self, Report};
use crate::html::messaging::{self, End, Port};
use crate::html::permission_status::Permits;
use crate::html::trusted_types::{self, Kind};
use crate::html::{navigator, policy, timers};
use crate::post::{Commons, Post, Rest};
use crate::service_workers::{self, Made, Service};
use crate::webidl::Member::{Attr, Get, Handler, Method};
use crate::webidl::{Cx, Interface, WORKLET, interface, world_of};
use crate::window::{self, SHARED};
use crate::world::World;
use spook_js::{Error, JsResult, Place, Value, Vm};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};
use url::Url;

/// How long a worker runs before it reads its letters again.
const TURN: Duration = Duration::from_millis(50);

const FRAME: Duration = Duration::from_micros(16_667);

/// What the world of a worker knows about that.
pub struct Inside {
    pub parent: Arc<Post>,
    pub is_shared: bool,
    pub is_module: bool,
    pub credentials: Credentials,
    /// Its address before any redirect.
    pub address: String,
    /// Who started it, and what that allows itself.
    pub creator: Url,
    pub creator_policies: Arc<Policies>,
    /// What the user lets who started it do.
    pub permits: Cell<Permits>,
    /// Whether it is of no origin that the user could have said anything about.
    is_opaque: bool,
    /// The port to who started it, unless it is shared.
    port: Option<Rc<Port>>,
    /// Whether its script was asked for, so that modules are only what that imports.
    pub has_asked: Cell<bool>,
    /// Whether its script ran.
    is_ready: Cell<bool>,
    /// Who wants to connect once it did.
    early: RefCell<Vec<End>>,
    /// Set if this is a service worker.
    pub service: Option<Service>,
    /// Whether it wants to end.
    pub is_closing: Cell<bool>,
}

impl Inside {
    pub fn destination(&self) -> Destination {
        if self.service.is_some() {
            return Destination::ServiceWorker;
        }
        super::destination(self.is_shared)
    }

    pub fn set_permits(&self, permits: Permits) {
        self.permits.set(if self.is_opaque { Permits::NONE } else { permits });
    }
}

/// Tells the parent that a worker is over, however that came.
struct Ending {
    post: Arc<Post>,
    parent: Arc<Post>,
    commons: Arc<Commons>,
}

impl Drop for Ending {
    fn drop(&mut self) {
        self.commons.workers.fetch_sub(1, Ordering::Relaxed);
        self.post.stop();
        let post = self.post.clone();
        self.parent.send(move |world, _| _ = world.end_worker(&post));
        self.post.end();
        // It may have waited for this to have nothing to do.
        if let Some(page) = self.commons.page.get().and_then(Weak::upgrade) {
            page.call();
        }
    }
}

/// The thread of a worker.
/// Whether this much time has passed since now.
fn limit(time: Duration) -> impl Fn() -> bool {
    let start = Instant::now();
    move || start.elapsed() > time
}

pub fn run(mut plan: Plan) {
    let (post, parent) = (plan.post.clone(), plan.parent.clone());
    let _ending = Ending { post: post.clone(), parent: parent.clone(), commons: plan.commons.clone() };
    let ends = [post.clone(), parent.clone()];
    let (region, place, stores) = (plan.region.clone(), plan.place.clone(), plan.stores.clone());
    let service = plan.service.as_ref().map(|service| service.ending().1);
    let is_service = service.is_some();
    let services = plan.services.clone();
    let host = Host::new(plan.loader.clone(), ends, region, place, stores, services, service);
    let worklet = plan.worklet.take();
    let scope = if worklet.is_some() {
        WORKLET
    } else if is_service {
        "ServiceWorkerGlobalScope"
    } else if plan.is_shared {
        "SharedWorkerGlobalScope"
    } else {
        "DedicatedWorkerGlobalScope"
    };
    let commons = plan.commons.clone();
    let (mut vm, world) = World::for_worker(Rc::new(host), plan.limits, scope, post.clone(), commons);
    let source = plan.source.take();
    let is_module = source.is_none();
    let address = plan.url.to_string();
    open(&mut vm, &world, plan, is_module);
    world.task(&mut vm, |cx| match worklet {
        Some(run) => run(cx),
        None => begin(cx, source, &address),
    });
    let mut frame = Instant::now();
    while !post.is_stopped() {
        // Service workers end if nobody needs them.
        let left = if is_service { service_workers::left(&world) } else { None };
        if is_service && left.is_none() {
            break;
        }
        let mut next = world.run(&mut vm, limit(TURN));
        if world.is_closing() {
            break;
        }
        if world.wants_frame() {
            let left = (frame + FRAME).saturating_duration_since(Instant::now());
            if left.is_zero() {
                frame = Instant::now();
                world.run_frame(&mut vm);
                continue;
            }
            next = Some(next.map_or(left, |next| next.min(left)));
        }
        match next {
            Some(Duration::ZERO) => {}
            next => {
                let timer = next.map_or(Rest::Forever, |next| Rest::Until(Instant::now() + next));
                let Some(rest) = world.look_at_rest() else { continue };
                let rest = rest.min(timer);
                if post.rest(rest) && rest != Rest::Never {
                    // It may have waited for this to have nothing to do.
                    parent.call();
                    service_workers::rested(&world);
                }
                post.wait(next.into_iter().chain(left).min());
            }
        }
    }
    world.close();
}

fn open(vm: &mut Vm, world: &Rc<World>, plan: Plan, is_module: bool) {
    let Plan {
        is_shared,
        url,
        name,
        origin,
        client,
        is_secure,
        is_isolated,
        is_keyed,
        permits,
        end,
        parent,
        credentials,
        ..
    } = plan;
    let address = url.to_string();
    let (creator, creator_policies, policies) = (plan.creator, plan.creator_policies, plan.policies);
    vm.task(|vm| {
        let mut cx = Cx::new(vm, world);
        let is_opaque = !origin.is_tuple();
        let standing = window::Standing { origin, is_secure, is_isolated, is_keyed, reserved: plan.reserved };
        let window = window::open_for_worker(&mut cx, name, url, client, policies, standing);
        if world.is_worklet() {
            return window::hide_memory(&mut cx);
        }
        let port = end.map(|end| Rc::new(Port::new(world, end)));
        if let Some(port) = &port {
            port.settle(&cx, window.global);
        }
        world.set_inside(Inside {
            parent,
            is_shared,
            is_module,
            credentials,
            address,
            creator,
            creator_policies,
            permits: Cell::new(if is_opaque { Permits::NONE } else { permits }),
            is_opaque,
            port,
            has_asked: Cell::new(!is_module),
            is_ready: Cell::new(false),
            early: RefCell::default(),
            service: plan.service.map(Made::settle),
            is_closing: Cell::new(false),
        });
        window::hide_memory(&mut cx);
    });
}

/// Runs the script, or loads and runs the module.
fn begin(cx: &mut Cx, source: Option<String>, address: &str) {
    if let Some(source) = source {
        let result = cx.vm.run_script(&source, address);
        let is_strict = is_first(cx);
        if result.is_err() && (is_strict || !cx.vm.is_script(&source)) {
            return fail(cx);
        }
        cx.as_script(|cx| cx.check(result));
        return ready(cx);
    }
    let name = address.to_owned();
    let promise = match cx.vm.import(address, address) {
        Ok(promise) => promise,
        Err(error) => {
            cx.check(Err(error));
            return;
        }
    };
    let done = cx.vm.react(promise, Vec::new(), move |vm, _, result| {
        let Some(world) = world_of(vm) else { return Ok(Value::Undefined) };
        let mut cx = Cx::new(vm, &world);
        match result {
            // It, or something that it imports, is not there or not a script.
            Err(_) if is_first(&cx) || !cx.vm.has_module_run(&name) => fail(&mut cx),
            Err(error) => {
                cx.report(error);
                ready(&mut cx);
            }
            // There may never be an end to waiting.
            Ok(_) if is_first(&cx) && cx.vm.has_waited_for_modules() => fail(&mut cx),
            Ok(_) => ready(&mut cx),
        }
        Ok(Value::Undefined)
    });
    cx.vm.set_handled(done);
}

/// Whether a service worker is not kept if its script fails, as it never ran.
fn is_first(cx: &Cx) -> bool {
    let service = cx.world.inside().and_then(|inside| inside.service.as_ref());
    service.is_some_and(|service| service.is_first)
}

/// Now messages may come.
fn ready(cx: &mut Cx) {
    let world = cx.world.clone();
    let Some(inside) = world.inside() else { return };
    inside.is_ready.set(true);
    service_workers::ready(cx, true);
    if let Some(port) = &inside.port {
        port.start(cx);
    }
    for end in inside.early.take() {
        connect(cx, end);
    }
}

/// Lets the parent know that there is nothing to run.
fn fail(cx: &mut Cx) {
    let world = cx.world.clone();
    let Some(inside) = world.inside() else { return };
    service_workers::ready(cx, false);
    let post = cx.world.post.clone();
    inside.parent.send(move |world, vm| world.task(vm, |cx| super::fail(cx, &post)));
    inside.is_closing.set(true);
}

/// Another `SharedWorker` is for this one.
pub fn connect(cx: &mut Cx, end: End) {
    let world = cx.world.clone();
    let Some(inside) = world.inside() else { return };
    if !inside.is_ready.get() {
        return inside.early.borrow_mut().push(end);
    }
    let Ok(port) = messaging::open(cx, end) else { return };
    let (ports, data) = (cx.vm.new_array(vec![port]), cx.vm.new_string(""));
    let fields = [("data", data), ("ports", ports.into()), ("source", port)];
    let event = events::create(cx, "MessageEvent", "connect", [false; 3], &fields);
    let global = cx.vm.global();
    events::dispatch(cx, global.into(), event);
}

/// Hands an error that nothing in the worker took care of to its parent.
pub fn report_outside(world: &World, report: Report) {
    let Some(inside) = world.inside().filter(|inside| !inside.is_shared) else { return };
    let post = world.post.clone();
    inside.parent.send(move |world, _| {
        let Some((window, object)) = world.worker_place(&post) else { return };
        // After the messages that the worker sent before.
        world.queue_for(Some(&window), vec![object.into()], move |cx, values| {
            // Nothing comes from a worker that was terminated since.
            if cx.state_of::<Worker>(values[0]).is_some_and(|worker| worker.port.is_open()) {
                error::report_from_worker(cx, object, &report);
            }
        });
    });
}

/// <https://html.spec.whatwg.org/multipage/workers.html#importing-scripts-and-libraries>
fn import_scripts(cx: &mut Cx) -> JsResult {
    let world = cx.world.clone();
    if world.inside().is_none_or(|inside| inside.is_module) {
        return cx.type_error("Modules have import instead");
    }
    let document = cx.window().document.get();
    let mut addresses = Vec::new();
    for index in 0..cx.arg_count() {
        let sink = "WorkerGlobalScope importScripts";
        let address = trusted_types::argument(cx, None, Kind::ScriptUrl, index, sink)?;
        match world.resolve_utf8(document, &address) {
            Some(url) => addresses.push(url),
            None => return cx.throw("SyntaxError", &format!("'{address}' is not a valid address")),
        }
    }
    let client = world.info(document).client();
    for url in addresses {
        let failed = format!("Cannot load the script {url}");
        let mut request = Request::get(url.clone(), client.clone());
        request.destination = Destination::Script;
        request.initiator = "other";
        request.cause = policy::cause(cx, None);
        let is_service = world.inside().is_some_and(|inside| inside.service.is_some());
        let found = if is_service {
            service_workers::import(cx, &url, request)
        } else {
            read(cx.request_now(request, None), true)
        };
        let Some((url, source)) = found else {
            return cx.throw("NetworkError", &failed);
        };
        let is_own = url.scheme() == "data" || url.origin() == cx.window().origin;
        let place = Place { is_muted: !is_own, ..Place::default() };
        match cx.vm.run_script_at(&source, url.as_str(), place) {
            Ok(_) => {}
            // Scripts of others do not tell what went wrong.
            Err(Error::Exception(_)) if !is_own => {
                return cx.throw("NetworkError", "The script of another origin failed");
            }
            Err(error) => return Err(error),
        }
    }
    Ok(Value::Undefined)
}

fn this_scope(cx: &mut Cx) -> JsResult {
    Ok(cx.vm.global().into())
}

pub const WORKER_SCOPE: Interface = interface("WorkerGlobalScope")
    .in_workers()
    .extends("EventTarget")
    .members(&[
        Get("self", this_scope),
        Get("location", |cx| cx.cached("location", |cx| cx.create("WorkerLocation", ()))),
        Get("navigator", |cx| cx.cached("navigator", |cx| cx.create("WorkerNavigator", ()))),
        Get("fonts", crate::cssom::fonts::of_document),
        Method("importScripts", 0, import_scripts),
        Handler("onerror"),
        Handler("onlanguagechange"),
        Handler("onoffline"),
        Handler("ononline"),
        Handler("onrejectionhandled"),
        Handler("onunhandledrejection"),
    ])
    .mixins(&[SHARED]);

/// `name`, which scripts may replace.
const NAME: crate::webidl::Member = Attr(
    "name",
    |cx| {
        let name = cx.window().navigable.name.borrow().clone();
        cx.new_string(&name)
    },
    |cx| {
        let (global, value) = (cx.vm.global(), cx.arg(0));
        cx.put(global, "name", value);
        Ok(Value::Undefined)
    },
);

fn close(cx: &mut Cx) -> JsResult {
    if let Some(inside) = cx.world.inside() {
        inside.is_closing.set(true);
    }
    Ok(Value::Undefined)
}

pub const DEDICATED_SCOPE: Interface =
    interface("DedicatedWorkerGlobalScope").in_itself().extends("WorkerGlobalScope").members(&[
        NAME,
        Method("postMessage", 1, |cx| {
            let port = cx.world.inside().and_then(|inside| inside.port.clone());
            port.map_or(Ok(Value::Undefined), |port| port.post(cx))
        }),
        Method("close", 0, close),
        Method("requestAnimationFrame", 1, timers::request_frame),
        Method("cancelAnimationFrame", 1, timers::cancel_frame),
        Handler("onmessage"),
        Handler("onmessageerror"),
    ]);

pub const SHARED_SCOPE: Interface = interface("SharedWorkerGlobalScope")
    .in_itself()
    .extends("WorkerGlobalScope")
    .members(&[NAME, Method("close", 0, close), Handler("onconnect")]);

pub const WORKER_NAVIGATOR: Interface =
    interface("WorkerNavigator").in_workers().mixins(&[navigator::EVERYWHERE]);

macro_rules! part {
    ($name:literal) => {
        Get($name, |cx| {
            let document = cx.window().document.get();
            let text = crate::url_api::part(&cx.world.info(document).url.borrow(), $name);
            cx.new_string(&text)
        })
    };
}

pub const WORKER_LOCATION: Interface = interface("WorkerLocation").in_workers().members(&[
    part!("href"),
    Method("toString", 0, |cx| {
        let document = cx.window().document.get();
        let text = cx.world.info(document).url.borrow().to_string();
        cx.new_string(&text)
    }),
    part!("origin"),
    part!("protocol"),
    part!("host"),
    part!("hostname"),
    part!("port"),
    part!("pathname"),
    part!("search"),
    part!("hash"),
]);
