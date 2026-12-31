//! Scripts on threads of their own: <https://html.spec.whatwg.org/multipage/workers.html>
//!
//! Every worker has a runtime and a world that nothing else can touch. What goes
//! in and out are copies, by way of its post box.

mod fonts;
mod host;
mod scope;

pub use scope::{DEDICATED_SCOPE, SHARED_SCOPE, WORKER_LOCATION, WORKER_NAVIGATOR, WORKER_SCOPE};
pub use scope::{Inside, report_outside};

use crate::dom::events;
use crate::embedder::{Credentials, Destination, Loader, Mode, Policies, Request, Response};
use crate::html::messaging::{self, End, Port, pipe};
use crate::html::permission_status::{self, Permits};
use crate::html::policy;
use crate::html::trusted_types;
use crate::post::{Commons, Post, Rest};
use crate::region::Region;
use crate::service_workers::{self, Made, Reserved, ServiceWorkers, Setting};
use crate::webidl::Member::{Get, Handler, Method};
use crate::webidl::{Cx, Interface, State, interface};
use crate::window::{self, Window};
use crate::world::World;
use spook_encoding::Encoding;
use spook_js::{JsResult, Limits, ObjectId, Tracer, Value};
use spook_net::Control;
use spook_net::{Place, is_javascript};
use spook_storage::Stores;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use url::Url;

/// How many workers a page may have, with those that its workers start.
const MAX_WORKERS: usize = 200;
/// How much native stack the thread of a worker has, which is what the main
/// thread has elsewhere.
const STACK: usize = 8 << 20;
/// How much of that nested calls between scripts and what is built in may use.
const FOR_SCRIPTS: usize = 1 << 20;

type Begin = Box<dyn FnOnce(&mut Cx) + Send>;

/// Everything a worker is started with.
struct Plan {
    is_shared: bool,
    url: Url,
    /// The text of a classic script. Modules are loaded by the worker.
    source: Option<String>,
    credentials: Credentials,
    name: String,
    origin: url::Origin,
    /// The address that its requests come from, if not its own.
    client: Url,
    policies: Arc<Policies>,
    /// Who starts it, and what that allows itself.
    creator: Url,
    creator_policies: Arc<Policies>,
    is_secure: bool,
    is_isolated: bool,
    is_keyed: bool,
    /// What the user lets who starts it do.
    permits: Permits,
    place: Place,
    stores: Arc<Stores>,
    services: Arc<ServiceWorkers>,
    /// Set if this is a service worker.
    service: Option<Made>,
    /// What service workers know it as already.
    reserved: Option<Arc<Reserved>>,
    /// The port to who started it, unless it is shared.
    end: Option<End>,
    /// Set if this is a worklet, which runs nothing but this at first.
    worklet: Option<Begin>,
    post: Arc<Post>,
    parent: Arc<Post>,
    commons: Arc<Commons>,
    loader: Arc<dyn Loader>,
    region: Region,
    limits: Limits,
}

/// A worker that this thread started. It ends when this is dropped.
pub struct Running {
    post: Arc<Post>,
    /// The windows that want it.
    windows: Vec<Weak<Window>>,
    /// The `Worker` object, or all of the `SharedWorker` ones.
    objects: Vec<ObjectId>,
    /// What identifies it, if it is shared.
    key: Option<Key>,
    kind: Kind,
}

#[derive(Clone, PartialEq)]
struct Key {
    origin: url::Origin,
    url: Url,
    name: String,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.post.leave();
    }
}

impl Running {
    pub fn trace(&self, tracer: &mut Tracer) {
        self.objects.iter().for_each(|object| tracer.object(*object));
    }

    pub fn state(&self) -> Rest {
        self.post.state()
    }

    /// Forgets a window. Returns whether another one still wants this.
    pub fn leave(&mut self, window: &Rc<Window>) -> bool {
        self.windows.retain(|of| of.upgrade().is_some_and(|of| !Rc::ptr_eq(&of, window)));
        !self.windows.is_empty()
    }
}

/// What a `Worker` holds.
struct Worker {
    port: Rc<Port>,
    post: Arc<Post>,
}

impl State for Worker {
    fn trace(&self, tracer: &mut Tracer) {
        self.port.trace(tracer);
    }
}

struct SharedWorker(Value);

impl State for SharedWorker {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.0);
    }
}

struct Options {
    url: Url,
    name: String,
    kind: Kind,
}

/// What all that share a worker have to agree on.
#[derive(Clone, Copy, PartialEq)]
struct Kind {
    is_module: bool,
    credentials: Credentials,
    is_extended: bool,
}

fn options(cx: &mut Cx) -> JsResult<Options> {
    let is_shared = cx.constructed_interface() == cx.world.interface_id("SharedWorker");
    let sink = if is_shared { "SharedWorker constructor" } else { "Worker constructor" };
    let address = trusted_types::argument(cx, None, trusted_types::Kind::ScriptUrl, 0, sink)?;
    let options = cx.arg(1);
    let (mut is_module, mut credentials, mut name) = (false, Credentials::SameOrigin, String::new());
    let mut is_extended = false;
    if let Value::Object(_) = options {
        let options = cx.dict(1)?;
        credentials = match cx.member_string(options, "credentials")?.as_deref() {
            None | Some("same-origin") => credentials,
            Some("omit") => Credentials::Omit,
            Some("include") => Credentials::Include,
            Some(_) => return cx.type_error("There are no such credentials"),
        };
        name = cx.member_string(options, "name")?.unwrap_or_default();
        is_module = match cx.member_string(options, "type")?.as_deref() {
            None | Some("classic") => false,
            Some("module") => true,
            Some(_) => return cx.type_error("There is no such type of worker"),
        };
        is_extended = cx.member(options, "extendedLifetime")?.is_some_and(|value| cx.vm.to_boolean(value));
    } else if !options.is_nullish() && is_shared {
        name = cx.text(options)?;
    }
    match cx.world.resolve(cx.window().document.get(), &address) {
        Some(url) => Ok(Options { url, name, kind: Kind { is_module, credentials, is_extended } }),
        None => cx.throw("SyntaxError", &format!("'{address}' is not a valid address")),
    }
}

/// Starts a worker whose events go to `object`.
fn start(cx: &mut Cx, options: Options, object: ObjectId, end: Option<End>, post: Arc<Post>) {
    let window = cx.window();
    let world = cx.world.clone();
    let Options { mut url, name, kind } = options;
    let creator_policies = world.info(window.document.get()).policies();
    creator_policies.upgrade(&mut url, destination(end.is_none()), false);
    let is_shared = end.is_none();
    let key = is_shared.then(|| Key { origin: window.origin.clone(), url: url.clone(), name: name.clone() });
    let windows = vec![Rc::downgrade(&window)];
    world.workers.borrow_mut().push(Running {
        post: post.clone(),
        windows,
        objects: vec![object],
        key,
        kind,
    });
    let is_own = match url.scheme() {
        "data" => true,
        "blob" => world.commons.shared.blobs.owner(&url).is_none_or(|owner| owner == window.owner()),
        _ => url.origin() == window.origin,
    };
    // What has no address of its own is opaque.
    let origin = if url.scheme() == "data" { url::Origin::new_opaque() } else { window.origin.clone() };
    let own = world.info(window.document.get()).client();
    let client = match url.scheme() {
        "data" => url.clone(),
        "blob" => own.clone(),
        _ => url.clone(),
    };
    let plan = Plan {
        is_shared,
        url: url.clone(),
        source: None,
        // Classic ones have no say in this.
        credentials: if kind.is_module { kind.credentials } else { Credentials::SameOrigin },
        name,
        origin,
        client,
        policies: {
            let of_blob = world.commons.shared.blobs.policies(&url);
            let policies = of_blob.as_ref().unwrap_or(&creator_policies).inherit();
            policies.set_address(&url);
            Arc::new(policies)
        },
        creator: own.clone(),
        creator_policies,
        is_secure: window.is_secure,
        is_isolated: !is_shared && url.scheme() != "data" && window::is_isolated(cx),
        is_keyed: !is_shared && window::is_keyed(cx),
        permits: Permits::of(cx),
        place: window.view.place(),
        stores: window.view.stores(),
        services: window.view.service_workers(),
        service: None,
        reserved: None,
        end,
        worklet: None,
        post: post.clone(),
        parent: world.post.clone(),
        commons: world.commons.clone(),
        loader: window.view.loader(),
        region: window.view.region(),
        limits: Limits { can_block: true, native_stack_bytes: FOR_SCRIPTS, ..world.limits },
    };
    if !is_own {
        return cx.queue(Vec::new(), move |cx, _| fail(cx, &post));
    }
    if kind.is_module {
        return launch(cx, plan);
    }
    let mut request = Request::get(url, own);
    request.mode = Mode::SameOrigin;
    request.credentials = plan.credentials;
    request.destination = destination(is_shared);
    request.cause = policy::cause(cx, None);
    let reserved = service_workers::reserve(cx, None, None);
    request.controller = Control::By(reserved.clone());
    let plan = Plan { reserved: Some(reserved), ..plan };
    cx.request(request, Vec::new(), false, move |cx, _, result| {
        let policies = match &result {
            Ok(response) if matches!(response.url.scheme(), "http" | "https") => {
                let policies = response.policies();
                if !plan.is_secure {
                    policies.trust_all();
                }
                Arc::new(policies)
            }
            _ => plan.policies.clone(),
        };
        let is_allowed = plan.is_shared
            || result.as_ref().is_ok_and(|response| {
                let first_url = response.before.first().map_or(&response.url, |(url, _)| url);
                plan.creator_policies.allows_worker(&policies, first_url)
            });
        if !is_allowed {
            return fail(cx, &plan.post);
        }
        match read(result, false) {
            Some((url, source)) if !plan.post.is_stopped() => {
                let is_web = matches!(url.scheme(), "http" | "https");
                let client = if is_web { url.clone() } else { plan.client.clone() };
                launch(cx, Plan { url, client, policies, source: Some(source), ..plan });
            }
            _ => fail(cx, &plan.post),
        }
    });
}

fn destination(is_shared: bool) -> Destination {
    if is_shared { Destination::SharedWorker } else { Destination::Worker }
}

/// The final address and text of a classic script for a worker, if it is one.
/// `is_strict` asks for the right type however it was loaded.
fn read(result: Result<Response, String>, is_strict: bool) -> Option<(Url, String)> {
    let response = result.ok().filter(Response::is_ok)?;
    let kind = response.mime_type();
    if (is_strict || matches!(response.url.scheme(), "http" | "https")) && !is_javascript(&kind) {
        return None;
    }
    Some((response.url.clone(), spook_encoding::decode(&response.body, Encoding::Utf8)))
}

fn launch(cx: &mut Cx, plan: Plan) {
    let post = plan.post.clone();
    if !spawn(plan) {
        fail(cx, &post);
    }
}

/// Starts the thread, unless there are too many.
fn spawn(plan: Plan) -> bool {
    let (commons, post) = (plan.commons.clone(), plan.post.clone());
    post.begin(&commons.leaving);
    let has_room = commons.workers.fetch_add(1, Ordering::Relaxed) < MAX_WORKERS;
    let name = if plan.worklet.is_some() { "worklet" } else { "worker" };
    let thread = std::thread::Builder::new().name(name.to_owned()).stack_size(STACK);
    let has_started = has_room && thread.spawn(move || scope::run(plan)).is_ok();
    if !has_started {
        post.end();
        commons.workers.fetch_sub(1, Ordering::Relaxed);
    }
    has_started
}

/// Starts the thread of a worklet for a window, where `begin` runs first. Ends
/// with the window, or once its post box is stopped. Returns nothing if there
/// are too many threads.
pub fn launch_worklet(
    cx: &Cx,
    window: &Rc<Window>,
    begin: impl FnOnce(&mut Cx) + Send + 'static,
) -> Option<Arc<Post>> {
    let world = &cx.world;
    let info = world.info(window.document.get());
    let (client, policies) = (info.client(), info.policies());
    let credentials = Credentials::SameOrigin;
    let post = Post::new(None);
    let plan = Plan {
        is_shared: false,
        url: client.clone(),
        source: None,
        credentials,
        name: String::new(),
        origin: window.origin.clone(),
        client: client.clone(),
        policies: policies.clone(),
        creator: client,
        creator_policies: policies,
        is_secure: window.is_secure,
        // Worklets cannot share memory yet.
        is_isolated: false,
        is_keyed: window.is_keyed,
        permits: Permits::NONE,
        place: window.view.place(),
        stores: window.view.stores(),
        services: window.view.service_workers(),
        service: None,
        reserved: None,
        end: None,
        worklet: Some(Box::new(begin)),
        post: post.clone(),
        parent: world.post.clone(),
        commons: world.commons.clone(),
        loader: window.view.loader(),
        region: window.view.region(),
        limits: Limits { can_block: false, native_stack_bytes: FOR_SCRIPTS, ..world.limits },
    };
    if !spawn(plan) {
        return None;
    }
    world.workers.borrow_mut().push(Running {
        post: post.clone(),
        windows: vec![Rc::downgrade(window)],
        objects: Vec::new(),
        key: None,
        kind: Kind { is_module: true, credentials, is_extended: false },
    });
    Some(post)
}

/// Starts the thread of a service worker, which is a module if there is no
/// `source`.
pub fn launch_service(
    url: Url,
    source: Option<String>,
    policies: Arc<Policies>,
    setting: Setting,
    service: Made,
    post: Arc<Post>,
) {
    // It has no parent.
    let parent = Post::new(None);
    parent.stop();
    let (all, id) = service.ending();
    let credentials = if source.is_some() { Credentials::SameOrigin } else { Credentials::Omit };
    let plan = Plan {
        is_shared: true,
        source,
        client: url.clone(),
        creator: url.clone(),
        url,
        credentials,
        name: String::new(),
        origin: setting.origin,
        creator_policies: policies.clone(),
        policies,
        is_secure: true,
        is_isolated: false,
        is_keyed: false,
        permits: Permits::NONE,
        place: setting.place,
        stores: setting.home.stores,
        services: service.all(),
        service: Some(service),
        reserved: None,
        end: None,
        worklet: None,
        post: post.clone(),
        parent,
        commons: setting.commons,
        loader: setting.home.loader,
        region: setting.home.region,
        limits: Limits {
            can_block: false,
            can_import: false,
            native_stack_bytes: FOR_SCRIPTS,
            ..setting.home.limits
        },
    };
    plan.commons.workers.fetch_add(1, Ordering::Relaxed);
    // Whatever happens, there is no worker without a thread.
    let end = move || all.ended(id, &post);
    let run = move || {
        _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| scope::run(plan)));
        end();
    };
    let thread = std::thread::Builder::new().name("service worker".to_owned()).stack_size(STACK);
    if let Err(error) = thread.spawn(run) {
        eprintln!("could not start a service worker: {error}");
    }
}

/// Tells the workers of this thread what the user lets their windows do now.
pub fn permits_changed(cx: &mut Cx) {
    let running: Vec<(Arc<Post>, Rc<Window>)> = {
        let workers = cx.world.workers.borrow();
        // Worklets have no object, and cannot ask.
        let workers = workers.iter().filter(|worker| !worker.objects.is_empty());
        workers.filter_map(|w| Some((w.post.clone(), w.windows.iter().find_map(Weak::upgrade)?))).collect()
    };
    for (post, window) in running {
        let permits = cx.in_realm(window.realm, |cx| Permits::of(cx));
        post.send(move |world, vm| {
            if let Some(inside) = world.inside() {
                inside.set_permits(permits);
                permission_status::tell(vm, world);
            }
        });
    }
}

/// A worker's script could not be loaded.
fn fail(cx: &mut Cx, post: &Arc<Post>) {
    for object in cx.world.end_worker(post) {
        cx.hold(&[object.into()]);
        events::fire(cx, object.into(), "error", false, false);
    }
}

impl World {
    /// The objects of a worker.
    fn worker_objects(&self, post: &Arc<Post>) -> Vec<ObjectId> {
        let workers = self.workers.borrow();
        workers.iter().find(|w| Arc::ptr_eq(&w.post, post)).map_or_else(Vec::new, |w| w.objects.clone())
    }

    /// The `Worker` object of a worker that is not shared, and its window.
    fn worker_place(&self, post: &Arc<Post>) -> Option<(Rc<Window>, ObjectId)> {
        let workers = self.workers.borrow();
        let own = workers.iter().find(|w| Arc::ptr_eq(&w.post, post))?;
        Some((own.windows.first()?.upgrade()?, *own.objects.first()?))
    }

    /// Stops a worker, unless it is over already, and returns its objects.
    fn end_worker(&self, post: &Arc<Post>) -> Vec<ObjectId> {
        let objects = self.worker_objects(post);
        let ended = {
            let mut workers = self.workers.borrow_mut();
            let index = workers.iter().position(|w| Arc::ptr_eq(&w.post, post));
            index.map(|index| workers.swap_remove(index))
        };
        drop(ended);
        objects
    }
}

pub const WORKER: Interface = interface("Worker")
    .lasting()
    .extends("EventTarget")
    .constructor(1, |cx| {
        let options = options(cx)?;
        let [own, end] = pipe(&cx.world.commons);
        let post = Post::new(None);
        let port = Rc::new(Port::new(&cx.world, own));
        let object = cx.construct(Worker { port: port.clone(), post: post.clone() })?;
        if let Value::Object(id) = object {
            port.settle(cx, id);
            port.start(cx);
            start(cx, options, id, Some(end), post);
        }
        Ok(object)
    })
    .members(&[
        Method("postMessage", 1, |cx| cx.state::<Worker>()?.port.post(cx)),
        Method("terminate", 0, |cx| {
            let worker = cx.state::<Worker>()?;
            cx.world.end_worker(&worker.post);
            drop(worker.port.take(&cx.world));
            Ok(Value::Undefined)
        }),
        Handler("onmessage"),
        Handler("onmessageerror"),
        Handler("onerror"),
    ]);

pub const SHARED_WORKER: Interface = interface("SharedWorker")
    .extends("EventTarget")
    .constructor(1, |cx| {
        let options = options(cx)?;
        let [own, end] = pipe(&cx.world.commons);
        let port = messaging::open(cx, own)?;
        let object = cx.construct(SharedWorker(port))?;
        let Value::Object(id) = object else { return Ok(object) };
        let window = cx.window();
        let key = Key { origin: window.origin.clone(), url: options.url.clone(), name: options.name.clone() };
        let known = {
            let mut workers = cx.world.workers.borrow_mut();
            let known = workers.iter_mut().find(|w| w.key.as_ref() == Some(&key));
            known.map(|known| {
                let fits = known.kind == options.kind;
                if fits {
                    known.objects.push(id);
                    known.windows.push(Rc::downgrade(&window));
                }
                fits.then(|| known.post.clone())
            })
        };
        if let Some(None) = known {
            cx.queue(vec![object], |cx, values| _ = events::fire(cx, values[0], "error", false, false));
            return Ok(object);
        }
        let post = known.flatten().unwrap_or_else(|| {
            let post = Post::new(None);
            start(cx, options, id, None, post.clone());
            post
        });
        post.send(move |world, vm| world.task(vm, |cx| scope::connect(cx, end)));
        Ok(object)
    })
    .members(&[Get("port", |cx| Ok(cx.state::<SharedWorker>()?.0)), Handler("onerror")]);
