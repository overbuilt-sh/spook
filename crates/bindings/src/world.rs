//! Everything the scripts of a page share: the nodes, the objects that stand
//! for them, windows, and the event loop. See docs/decisions/0005-script-objects.md.

use crate::cssom::observers::Watchers;
use crate::dom::observer::Observers;
use crate::dom::range::LiveRange;
use crate::dom::shadow::Signals;
use crate::embedder::{Embedder, Response};
use crate::fetch::blob::Blobs;
use crate::html::canvas::Surfaces;
use crate::html::custom_elements::Reactions;
use crate::html::input::Input;
use crate::html::navigable::Navigable;
use crate::html::script::ReadyState;
use crate::webidl::{Cx, Interface, Listener, Platform, State, install, prepare};
use crate::window::{DocumentInfo, Window};
use spook_dom::{Document, NodeData, NodeId};
use spook_encoding::Encoding;
use spook_js::{Error, JsResult, ObjectId, Tracer, Value, Vm};
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};
use url::Url;

/// How long one task may run before it is stopped.
const TASK_BUDGET: Duration = Duration::from_secs(5);
/// The same, once a page had to be stopped before.
const REDUCED_BUDGET: Duration = Duration::from_millis(500);
/// How often a page may be stopped before it gets no more turns.
const MAX_STOPS: u32 = 5;

/// How long one task may wait for the network on top of that.
const PATIENCE: Duration = Duration::from_secs(30);

/// Something to do later, with values that are kept until then.
pub type Action = Box<dyn FnOnce(&mut Cx, &[Value])>;
type Done = dyn FnOnce(&mut Cx, &[Value], Result<Response, String>);

/// Something for the event loop to do, and the values it needs.
pub struct Task {
    pub run: Action,
    pub values: Vec<Value>,
    /// The window it is for. It does not run once that is gone.
    pub window: Option<Weak<Window>>,
}

pub struct Timer {
    pub callback: Value,
    pub arguments: Vec<Value>,
    pub interval: Option<f64>,
    pub nesting: u32,
    pub realm: u32,
}

/// What to do with the answer to a request, with the values it needs.
pub struct Pending {
    pub done: Box<Done>,
    pub values: Vec<Value>,
    /// Whether the load event of the document waits for this.
    pub blocks_load: bool,
    pub window: Option<Weak<Window>>,
}

pub struct World {
    pub document: Rc<RefCell<Document>>,
    pub embedder: Rc<dyn Embedder>,
    interfaces: &'static [&'static Interface],
    ids: HashMap<&'static str, u16>,
    parents: Vec<Option<u16>>,
    /// By their realms.
    pub windows: RefCell<Vec<Option<Rc<Window>>>>,
    /// The first is the page's own.
    pub navigables: RefCell<Vec<Rc<Navigable>>>,
    pub documents: RefCell<HashMap<NodeId, Rc<DocumentInfo>>>,
    wrappers: RefCell<HashMap<NodeId, ObjectId>>,

    // The event loop.
    pub tasks: RefCell<VecDeque<Task>>,
    /// By when they are due, in milliseconds since the start, and their id.
    pub timers: RefCell<BTreeMap<(u64, u32), Timer>>,
    pub next_timer: Cell<u32>,
    pub timer_nesting: Cell<u32>,
    /// The timer whose callback runs, or 0.
    pub running_timer: Cell<u32>,
    pub frames: RefCell<Vec<(u32, Value)>>,
    /// Callbacks of the frame that is being made, the last first.
    pub running_frames: RefCell<Vec<(u32, Value)>>,
    pub pending: RefCell<HashMap<u64, Pending>>,
    next_request: Cell<u64>,
    pub started: Instant,
    /// How many natives are running that a script called.
    pub depth: Cell<u32>,
    deadline: Cell<Option<Instant>>,
    /// How long this task may still wait for the network.
    patience: Cell<Duration>,
    stops: Cell<u32>,

    pub observers: Observers,
    pub ranges: RefCell<Vec<Weak<LiveRange>>>,
    /// Nodes that scripts assigned to slots.
    pub manual_slots: RefCell<Vec<(NodeId, Vec<NodeId>)>>,
    pub slot_signals: Signals,
    pub iterators_over: RefCell<Vec<Weak<crate::dom::traversal::NodeIterator>>>,
    pub surfaces: Surfaces,
    pub input: Input,
    pub watchers: Watchers,
    pub blobs: Blobs,
    pub reactions: Reactions,
    /// Objects that have to stay although no script can reach them.
    pub kept: RefCell<Vec<ObjectId>>,

    // Collection.
    visited: RefCell<HashSet<NodeId>>,
    /// Trees that nothing could reach the last time.
    doomed: RefCell<HashSet<NodeId>>,
    /// Nodes that running algorithms need.
    pub held: RefCell<Vec<NodeId>>,
}

/// The runtime's way to the world.
struct Hooks(Rc<World>);

impl spook_js::Hooks for Hooks {
    fn time_zone(&mut self) -> String {
        self.0.embedder.region().time_zone().to_owned()
    }

    fn locale(&mut self) -> String {
        self.0.embedder.region().locale().to_owned()
    }

    fn should_interrupt(&mut self) -> bool {
        self.0.deadline.get().is_some_and(|deadline| Instant::now() > deadline)
    }

    fn resolve_module(&mut self, realm: u32, specifier: &str, referrer: &str) -> Result<String, String> {
        self.0.window_of(realm).scripts.resolve(specifier, referrer)
    }

    fn load_module(&mut self, realm: u32, address: &str, kind: Option<&str>) -> spook_js::ModuleSource {
        self.0.window_of(realm).scripts.load(address, kind)
    }

    fn trace_roots(&self, tracer: &mut Tracer) {
        self.0.trace_roots(tracer);
    }

    fn collected(&mut self, is_live: &dyn Fn(ObjectId) -> bool) {
        self.0.collected(is_live);
    }
}

impl World {
    pub fn new(
        document: Rc<RefCell<Document>>,
        embedder: Rc<dyn Embedder>,
        limits: spook_js::Limits,
    ) -> (Vm, Rc<Self>) {
        let interfaces = crate::INTERFACES;
        let ids: HashMap<_, _> = interfaces.iter().enumerate().map(|(id, i)| (i.name, id as u16)).collect();
        let parents = interfaces.iter().map(|i| i.parent.and_then(|p| ids.get(p).copied())).collect();
        let world = Rc::new(Self {
            document,
            embedder,
            interfaces,
            ids,
            parents,
            windows: RefCell::default(),
            documents: RefCell::default(),
            wrappers: RefCell::default(),
            navigables: RefCell::default(),
            tasks: RefCell::default(),
            timers: RefCell::default(),
            next_timer: Cell::new(1),
            timer_nesting: Cell::new(0),
            running_timer: Cell::new(0),
            frames: RefCell::default(),
            running_frames: RefCell::default(),
            pending: RefCell::default(),
            next_request: Cell::new(1),
            started: Instant::now(),
            depth: Cell::new(0),
            deadline: Cell::new(None),
            patience: Cell::default(),
            stops: Cell::new(0),
            observers: Observers::default(),
            ranges: RefCell::default(),
            manual_slots: RefCell::default(),
            slot_signals: Signals::default(),
            iterators_over: RefCell::default(),
            surfaces: Surfaces::default(),
            input: Input::default(),
            watchers: Watchers::default(),
            blobs: Blobs::default(),
            reactions: Reactions::default(),
            kept: RefCell::default(),
            visited: RefCell::default(),
            doomed: RefCell::default(),
            held: RefCell::default(),
        });
        let mut vm = Vm::new(Box::new(Hooks(world.clone())), limits);
        vm.set_host_data(Box::new(world.clone()));
        (vm, world)
    }

    /// Lets go of everything, as objects and the world refer to each other. No
    /// script can run after this.
    pub fn close(&self) {
        self.windows.take();
        self.navigables.take();
        self.tasks.take();
        self.timers.take();
        self.pending.take();
    }

    /// Installs the interfaces in the current realm.
    pub fn install(&self, vm: &mut Vm) -> (Vec<ObjectId>, Vec<Value>) {
        prepare(vm);
        install(vm, self.interfaces)
    }

    // Interfaces.

    pub fn interface(&self, id: u16) -> &'static Interface {
        self.interfaces[id as usize]
    }

    /// The number of an interface. All names in this crate are in the table,
    /// which a test checks.
    pub fn interface_id(&self, name: &str) -> u16 {
        self.ids.get(name).copied().unwrap_or(0)
    }

    pub fn inherits(&self, mut interface: u16, from: u16) -> bool {
        loop {
            if interface == from {
                return true;
            }
            match self.parents[interface as usize] {
                Some(parent) => interface = parent,
                None => return false,
            }
        }
    }

    pub fn platform(&self, vm: &Vm, value: Value) -> Option<Rc<Platform>> {
        if let Some(platform) = vm.host_object_data::<Platform>(value) {
            return Some(platform);
        }
        Some(self.window_by(vm, value.as_object()?)?.platform.clone())
    }

    pub fn is_a(&self, vm: &Vm, value: Value, interface: u16) -> bool {
        self.platform(vm, value).is_some_and(|p| self.inherits(p.interface, interface))
    }

    // Windows and documents.

    pub fn window_of(&self, realm: u32) -> Rc<Window> {
        let windows = self.windows.borrow();
        let window = windows.get(realm as usize).and_then(Option::as_ref);
        window.or(windows[0].as_ref()).expect("the page's own window is always there").clone()
    }

    /// The window that an object is, or stands for.
    pub fn window_by(&self, vm: &Vm, object: ObjectId) -> Option<Rc<Window>> {
        if let Some(navigable) = crate::html::cross_origin::proxied(vm, object) {
            return navigable.window();
        }
        let windows = self.windows.borrow();
        windows.iter().flatten().find(|w| w.global == object).cloned()
    }

    /// Where the page itself is shown.
    pub fn main(&self) -> Rc<Navigable> {
        self.window_of(0).navigable.clone()
    }

    /// The windows that are open, the page's own first.
    pub fn open_windows(&self) -> Vec<Rc<Window>> {
        self.windows.borrow().iter().flatten().filter(|w| !w.is_closed.get()).cloned().collect()
    }

    /// Whether the running script may use an object: windows of other origins
    /// only answer through their proxies.
    pub fn may_use(&self, vm: &Vm, value: Value) -> bool {
        let window = value.as_object().and_then(|object| self.window_by(vm, object));
        window.is_none_or(|window| window.origin == self.window(vm).origin)
    }

    /// Lets go of a window. Functions of its scripts still work if anyone has them.
    pub fn close_window(&self, vm: &mut Vm, window: &Rc<Window>) {
        window.is_closed.set(true);
        window.scripts.stop();
        self.info(window.document.get()).realm.set(None);
        let is_own = |of: &Option<Weak<Window>>| {
            of.as_ref().is_some_and(|of| of.upgrade().is_none_or(|of| Rc::ptr_eq(&of, window)))
        };
        self.timers.borrow_mut().retain(|_, timer| timer.realm != window.realm);
        self.frames.borrow_mut().retain(|(_, callback)| vm.realm_of(*callback) != Some(window.realm));
        self.tasks.borrow_mut().retain(|task| !is_own(&task.window));
        self.pending.borrow_mut().retain(|id, pending| {
            let is_gone = is_own(&pending.window);
            if is_gone {
                self.embedder.cancel(*id);
            }
            !is_gone
        });
        vm.release_realm(window.realm);
    }

    pub fn window(&self, vm: &Vm) -> Rc<Window> {
        self.window_of(vm.current_realm())
    }

    /// What is known about the document a node belongs to.
    pub fn info(&self, node: NodeId) -> Rc<DocumentInfo> {
        let document = self.document.borrow().owner(node);
        if let Some(info) = self.documents.borrow().get(&document) {
            return info.clone();
        }
        let info = Rc::new(DocumentInfo::default());
        self.documents.borrow_mut().insert(document, info.clone());
        info
    }

    /// The window that shows the document a node belongs to.
    pub fn window_for(&self, node: NodeId) -> Option<Rc<Window>> {
        let realm = self.info(node).realm.get()?;
        Some(self.window_of(realm))
    }

    /// The document that a node belongs to.
    pub fn info_document(&self, node: NodeId) -> NodeId {
        self.document.borrow().owner(node)
    }

    /// <https://html.spec.whatwg.org/multipage/urls-and-fetching.html#document-base-url>
    pub fn base_url(&self, node: NodeId) -> Url {
        let address = self.info(node).fallback_base();
        let document = self.document.borrow();
        let owner = document.owner(node);
        let base = document
            .descendants(owner)
            .find_map(|n| document.element(n).filter(|e| e.is_html("base")).and_then(|e| e.attr("href")));
        base.and_then(|href| address.join(href).ok()).unwrap_or(address)
    }

    /// An address as it is meant in the document of a node. Queries are in the
    /// document's encoding:
    /// <https://html.spec.whatwg.org/multipage/urls-and-fetching.html#encoding-parsing-a-url>
    pub fn resolve(&self, node: NodeId, address: &str) -> Option<Url> {
        let encoding = self.info(node).encoding.get().for_output();
        if encoding != Encoding::Utf8 {
            let encode: &dyn Fn(&str) -> Cow<'_, [u8]> = &|query| {
                let replace = &mut |c: char, out: &mut Vec<u8>| {
                    out.extend(format!("%26%23{}%3B", u32::from(c)).bytes());
                };
                Cow::Owned(spook_encoding::encode(encoding, query, replace))
            };
            let base = self.base_url(node);
            return Url::options().base_url(Some(&base)).encoding_override(Some(encode)).parse(address).ok();
        }
        self.resolve_utf8(node, address)
    }

    /// An address for an interface that does not care about the document's
    /// encoding.
    pub fn resolve_utf8(&self, node: NodeId, address: &str) -> Option<Url> {
        self.base_url(node).join(address).ok()
    }

    // Objects.

    pub fn create(
        self: &Rc<Self>,
        vm: &mut Vm,
        interface: u16,
        node: Option<NodeId>,
        state: Rc<dyn State>,
        prototype: Option<ObjectId>,
    ) -> ObjectId {
        let prototype = prototype.unwrap_or_else(|| self.window(vm).prototype(interface));
        let platform = Platform {
            world: self.clone(),
            interface,
            node,
            listeners: RefCell::default(),
            cache: RefCell::default(),
            state,
        };
        let mut class = None;
        let mut next = Some(interface);
        while let Some(id) = next.filter(|_| class.is_none()) {
            class = self.interfaces[id as usize].class.map(|class| class());
            next = self.parents[id as usize];
        }
        vm.new_host_object(class, 0, Some(Rc::new(platform)), Some(prototype))
    }

    /// The object for a node. It lives at least as long as the node can be
    /// reached, so scripts always see the same one.
    pub fn wrap(self: &Rc<Self>, vm: &mut Vm, node: NodeId) -> Value {
        if let Some(object) = self.wrapper(node) {
            return vm.keep(object.into());
        }
        let name = {
            let document = self.document.borrow();
            match document.data(node) {
                Some(data) => crate::dom::interface_name(data),
                None => return Value::Null,
            }
        };
        self.wrap_as(vm, node, self.interface_id(name), None)
    }

    pub fn wrap_as(
        self: &Rc<Self>,
        vm: &mut Vm,
        node: NodeId,
        interface: u16,
        prototype: Option<ObjectId>,
    ) -> Value {
        let prototype = prototype
            .unwrap_or_else(|| self.window_for(node).unwrap_or_else(|| self.window(vm)).prototype(interface));
        let object = self.create(vm, interface, Some(node), Rc::new(()), Some(prototype));
        self.wrappers.borrow_mut().insert(node, object);
        // Handlers in the markup count from the start.
        crate::html::handlers::add_from_attributes(self, vm, node, object);
        object.into()
    }

    pub fn wrapper(&self, node: NodeId) -> Option<ObjectId> {
        self.wrappers.borrow().get(&node).copied()
    }

    // Collection.

    fn trace_roots(&self, tracer: &mut Tracer) {
        self.visited.borrow_mut().clear();
        for window in self.windows.borrow().iter().flatten().filter(|w| !w.is_closed.get()) {
            window.trace(tracer);
        }
        self.navigables.borrow().iter().for_each(|n| tracer.object(n.proxy));
        // Documents stay as long as a window shows them.
        let shown = self.documents.borrow();
        for (node, _) in shown.iter().filter(|(_, info)| info.realm.get().is_some()) {
            self.trace_tree(*node, tracer);
        }
        self.tasks.borrow().iter().flat_map(|t| &t.values).for_each(|v| tracer.value(*v));
        for timer in self.timers.borrow().values() {
            tracer.value(timer.callback);
            timer.arguments.iter().for_each(|v| tracer.value(*v));
        }
        self.frames.borrow().iter().for_each(|(_, v)| tracer.value(*v));
        self.running_frames.borrow().iter().for_each(|(_, v)| tracer.value(*v));
        self.pending.borrow().values().flat_map(|p| &p.values).for_each(|v| tracer.value(*v));
        self.kept.borrow().iter().for_each(|o| tracer.object(*o));
        self.observers.trace(self, tracer);
        self.reactions.trace(tracer);
        self.watchers.trace(self, tracer);
        for node in self.held.borrow().iter() {
            self.trace_tree(*node, tracer);
        }
    }

    /// Marks the objects of every node in the tree that `node` is in, as
    /// scripts can get from one to all others.
    pub fn trace_tree(&self, node: NodeId, tracer: &mut Tracer) {
        let Ok(document) = self.document.try_borrow() else { return };
        let mut roots = vec![document.shadow_including_root(node)];
        while let Some(root) = roots.pop() {
            if !self.visited.borrow_mut().insert(root) {
                continue;
            }
            let wrappers = self.wrappers.borrow();
            let mut bytes = 0;
            for id in std::iter::once(root).chain(document.descendants(root)) {
                if let Some(object) = wrappers.get(&id) {
                    tracer.object(*object);
                }
                bytes += 200;
                roots.extend(document.attached(id));
            }
            tracer.add_bytes(bytes);
            // The other way around: an attribute's element.
            if let Some(NodeData::Attribute { owner: Some(owner), .. }) = document.data(root) {
                roots.push(document.shadow_including_root(*owner));
            }
        }
    }

    fn collected(&self, is_live: &dyn Fn(ObjectId) -> bool) {
        self.wrappers.borrow_mut().retain(|_, object| is_live(*object));
        for window in self.windows.borrow_mut().iter_mut() {
            if window.as_ref().is_some_and(|w| w.is_closed.get() && !is_live(w.global)) {
                *window = None;
            }
        }
        self.watchers.collected(is_live);
        self.ranges.borrow_mut().retain(|range| range.strong_count() > 0);
        self.iterators_over.borrow_mut().retain(|iterator| iterator.strong_count() > 0);
        let Ok(mut document) = self.document.try_borrow_mut() else { return };
        let visited = self.visited.borrow();
        // An algorithm may have made nodes that nothing refers to yet, so trees
        // go only once they were not needed twice.
        let main = document.root();
        let unused: HashSet<NodeId> =
            document.loose_roots().filter(|root| *root != main && !visited.contains(root)).collect();
        let mut doomed = self.doomed.borrow_mut();
        for root in unused.iter().filter(|root| doomed.contains(root)) {
            document.remove(*root);
            self.documents.borrow_mut().remove(root);
        }
        *doomed = unused;
        self.manual_slots.borrow_mut().retain(|(slot, _)| document.contains(*slot));
        self.reactions.forget(&document);
    }

    // Running scripts.

    pub fn now(&self) -> f64 {
        // Coarse enough that it does not tell much about other pages.
        (self.started.elapsed().as_micros() / 100) as f64 / 10.0
    }

    /// Whether the page had to be stopped too often.
    pub fn is_stopped(&self) -> bool {
        self.stops.get() >= MAX_STOPS
    }

    /// Runs something as one task, with everything that follows from it.
    pub fn task<T>(self: &Rc<Self>, vm: &mut Vm, f: impl FnOnce(&mut Cx) -> T) -> T {
        let outermost = self.deadline.get().is_none();
        if outermost {
            let budget = if self.stops.get() > 0 { REDUCED_BUDGET } else { TASK_BUDGET };
            self.deadline.set(Some(Instant::now() + budget));
            self.patience.set(PATIENCE);
        }
        let world = self.clone();
        let result = vm.task(|vm| {
            let mut cx = Cx::new(vm, &world);
            let result = f(&mut cx);
            cx.checkpoint();
            result
        });
        if outermost {
            if self.deadline.get().is_some_and(|deadline| Instant::now() > deadline) {
                self.stops.set(self.stops.get() + 1);
                self.embedder.console("error", "A script was stopped because it took too long");
            }
            self.deadline.set(None);
        }
        result
    }

    /// Queues a task that runs in a window's realm, if it is still open then,
    /// or in that of the page.
    pub fn queue_for(
        &self,
        window: Option<&Rc<Window>>,
        values: Vec<Value>,
        run: impl FnOnce(&mut Cx, &[Value]) + 'static,
    ) {
        let task = Task { run: Box::new(run), values, window: window.map(Rc::downgrade) };
        self.tasks.borrow_mut().push_back(task);
        self.embedder.wake_after(Duration::ZERO);
    }

    /// Whether a window's load event waits for a request.
    pub fn blocks_load(&self, window: &Rc<Window>) -> bool {
        let pending = self.pending.borrow();
        let is_own = |of: &Weak<Window>| std::ptr::eq(of.as_ptr(), Rc::as_ptr(window));
        pending.values().any(|p| p.blocks_load && p.window.as_ref().is_some_and(is_own))
    }

    pub fn next_id(&self) -> u64 {
        self.next_request.replace(self.next_request.get() + 1)
    }

    /// Sends a request. `done` runs in a task of its own.
    pub fn request_for(
        &self,
        window: Option<&Rc<Window>>,
        request: crate::embedder::Request,
        values: Vec<Value>,
        blocks_load: bool,
        done: impl FnOnce(&mut Cx, &[Value], Result<Response, String>) + 'static,
    ) -> u64 {
        let id = self.next_id();
        if request.url.scheme() == "blob" {
            let result = self.blobs.respond(&request);
            self.queue_for(window, values, move |cx, values| done(cx, values, result));
            return id;
        }
        let window = window.map(Rc::downgrade);
        let pending = Pending { done: Box::new(done), values, blocks_load, window };
        self.pending.borrow_mut().insert(id, pending);
        self.embedder.request(id, request);
        id
    }

    /// Runs something for a window, unless that is gone.
    fn run_for(
        self: &Rc<Self>,
        vm: &mut Vm,
        window: Option<&Weak<Window>>,
        values: &[Value],
        run: impl FnOnce(&mut Cx),
    ) {
        let window = match window.map(Weak::upgrade) {
            None => self.window_of(0),
            Some(Some(window)) if !window.is_closed.get() => window,
            Some(_) => return,
        };
        vm.in_realm(window.realm, |vm| {
            self.task(vm, |cx| {
                cx.hold(values);
                run(cx);
            });
        });
    }

    /// Sends a request and waits for the answer. The time does not count as the
    /// script's own.
    pub fn request_now(
        &self,
        request: crate::embedder::Request,
        limit: Option<Duration>,
    ) -> Result<Response, String> {
        if request.url.scheme() == "blob" {
            return self.blobs.respond(&request);
        }
        let (start, patience) = (Instant::now(), self.patience.get());
        let result = self.embedder.request_now(request, limit.unwrap_or(patience).min(patience));
        let waited = start.elapsed();
        self.patience.set(patience.saturating_sub(waited));
        self.deadline.set(self.deadline.get().map(|deadline| deadline + waited.min(patience)));
        result
    }

    pub fn cancel(&self, id: u64) {
        if self.pending.borrow_mut().remove(&id).is_some() {
            self.embedder.cancel(id);
        }
    }

    /// Hands over the answer to a request.
    pub fn respond(self: &Rc<Self>, vm: &mut Vm, id: u64, result: Result<Response, String>) {
        let Some(pending) = self.pending.borrow_mut().remove(&id) else { return };
        let Pending { done, values, window, .. } = pending;
        self.run_for(vm, window.as_ref(), &values, |cx| done(cx, &values, result));
    }

    /// Runs what is due: tasks, and timers whose time has come. Returns when
    /// to come back, if anything is left.
    pub fn run(self: &Rc<Self>, vm: &mut Vm, budget: Duration) -> Option<Duration> {
        let end = Instant::now() + budget;
        loop {
            if self.is_stopped() {
                return None;
            }
            let task = self.tasks.borrow_mut().pop_front();
            let is_idle = task.is_none();
            if let Some(Task { run, values, window }) = task {
                self.run_for(vm, window.as_ref(), &values, |cx| run(cx, &values));
            }
            let ran_timer = crate::html::timers::run_due(self, vm);
            self.scripts_progress(vm);
            if is_idle && !ran_timer && self.tasks.borrow().is_empty() {
                let next = self.timers.borrow().keys().next().map(|(due, _)| *due as f64);
                return next.map(|due| Duration::from_secs_f64((due - self.precise_now()).max(0.0) / 1000.0));
            }
            if Instant::now() > end {
                return Some(Duration::ZERO);
            }
        }
    }

    pub fn precise_now(&self) -> f64 {
        self.started.elapsed().as_secs_f64() * 1000.0
    }

    /// Lets the parser and waiting scripts go on.
    pub fn scripts_progress(self: &Rc<Self>, vm: &mut Vm) {
        for window in self.open_windows() {
            if window.scripts.has_work(self, &window) {
                self.run_for(vm, Some(&Rc::downgrade(&window)), &[], crate::html::script::progress);
            }
        }
    }

    /// What comes before a new frame is drawn:
    /// <https://html.spec.whatwg.org/multipage/webappapis.html#update-the-rendering>
    pub fn run_frame(self: &Rc<Self>, vm: &mut Vm) {
        if self.is_stopped() {
            return;
        }
        for window in self.open_windows() {
            if window.has_view_changed() {
                self.run_for(vm, Some(&Rc::downgrade(&window)), &[], crate::cssom::media::view_changed);
            }
        }
        if !self.frames.borrow().is_empty() {
            self.task(vm, crate::html::timers::run_frames);
        }
        if self.watchers.has_observers() {
            self.task(vm, crate::cssom::observers::run);
        }
    }

    /// Whether a new frame matters to scripts even if nothing changed.
    pub fn wants_frame(&self) -> bool {
        !self.is_stopped() && !self.frames.borrow().is_empty()
    }

    pub fn is_parsing(&self) -> bool {
        self.window_of(0).scripts.is_parsing()
    }

    /// Whether the page had its `load` event, or never gets it.
    pub fn is_complete(&self) -> bool {
        self.is_stopped() || self.info(self.document.borrow().root()).ready.get() == ReadyState::Complete
    }

    /// Whether anything is going on that may change the page by itself.
    pub fn is_busy(&self) -> bool {
        !self.tasks.borrow().is_empty()
            || !self.pending.borrow().is_empty()
            || self.open_windows().iter().any(|w| !w.scripts.is_done(self, w))
    }
}

impl Cx<'_> {
    /// The window whose script runs.
    pub fn window(&self) -> Rc<Window> {
        self.world.window(self.vm)
    }

    /// How that window's document is shown.
    pub fn view(&self) -> Rc<dyn Embedder> {
        self.window().view.clone()
    }

    /// How the document of a node is shown.
    pub fn view_of(&self, node: NodeId) -> Rc<dyn Embedder> {
        self.world.window_for(node).unwrap_or_else(|| self.window()).view.clone()
    }

    /// Queues a task for this window.
    pub fn queue(&self, values: Vec<Value>, run: impl FnOnce(&mut Cx, &[Value]) + 'static) {
        self.world.queue_for(Some(&self.window()), values, run);
    }

    /// Sends a request on behalf of this window.
    pub fn request(
        &self,
        request: crate::embedder::Request,
        values: Vec<Value>,
        blocks_load: bool,
        done: impl FnOnce(&mut Cx, &[Value], Result<Response, String>) + 'static,
    ) -> u64 {
        self.world.request_for(Some(&self.window()), request, values, blocks_load, done)
    }

    /// Keeps values that a task took from its queue.
    pub fn hold(&mut self, values: &[Value]) {
        values.iter().for_each(|value| _ = self.vm.keep(*value));
    }

    /// Calls a function on behalf of the browser: errors are reported, not
    /// passed on. <https://webidl.spec.whatwg.org/#invoke-a-callback-function>
    pub fn call_back(&mut self, callback: Value, this: Value, arguments: &[Value]) -> Option<Value> {
        let realm = self.vm.realm_of(callback).unwrap_or(self.vm.current_realm());
        let result = self.in_realm(realm, |cx| {
            let result = cx.vm.call(callback, this, arguments);
            cx.check(result)
        });
        self.checkpoint_if_done();
        result
    }

    /// Reports an exception, if that is what this is.
    pub fn check(&mut self, result: JsResult) -> Option<Value> {
        match result {
            Ok(value) => Some(value),
            Err(Error::Exception(error)) => {
                self.report(error);
                None
            }
            Err(_) => None,
        }
    }

    /// <https://html.spec.whatwg.org/multipage/webappapis.html#clean-up-after-running-script>
    pub fn checkpoint_if_done(&mut self) {
        if self.world.depth.get() == 0 {
            self.checkpoint();
        }
    }

    /// <https://html.spec.whatwg.org/multipage/webappapis.html#perform-a-microtask-checkpoint>
    pub fn checkpoint(&mut self) {
        let depth = self.world.depth.replace(1);
        // Callbacks in here must not start another checkpoint.
        loop {
            for error in self.vm.run_jobs() {
                self.report(error);
            }
            if !self.vm.has_jobs() {
                break;
            }
        }
        self.world.depth.set(depth);
        crate::html::error::report_rejections(self);
    }

    /// <https://html.spec.whatwg.org/multipage/webappapis.html#report-the-exception>
    pub fn report(&mut self, error: Value) {
        crate::html::error::report(self, error);
    }

    /// An object's listener list, if it can have one.
    pub fn listeners(&self, target: Value) -> Vec<Rc<Listener>> {
        self.world.platform(self.vm, target).map_or_else(Vec::new, |p| p.listeners.borrow().clone())
    }
}
