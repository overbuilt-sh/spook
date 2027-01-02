//! Everything the scripts of a page share: the nodes, the objects that stand
//! for them, windows, and the event loop. See docs/decisions/0005-script-objects.md.

use crate::cpu;
use crate::cssom::observers::Watchers;
use crate::dom::events::Fields;
use crate::dom::observer::Observers;
use crate::dom::queries::Queries;
use crate::dom::range::LiveRange;
use crate::dom::shadow::Signals;
use crate::embedder::{BlobLoader, Dialog, Embedder, Policies, Request, Response};
use crate::fetch::blob::{BlobResponse, Owner};
use crate::fetch::streaming::Streams;
use crate::html::broadcast::Listening;
use crate::html::canvas::Surfaces;
use crate::html::custom_elements::Reactions;
use crate::html::geolocation::Requests;
use crate::html::idle::Idle;
use crate::html::input::Input;
use crate::html::location::is_same_document;
use crate::html::media::session::Sessions;
use crate::html::messaging::Known;
use crate::html::navigable::Navigable;
use crate::html::notifications::Notices;
use crate::html::overlays::Overlays;
use crate::html::permission_status::Statuses;
use crate::html::reflect::Linked;
use crate::html::rendering;
use crate::html::script::ReadyState;
use crate::html::timers::Timers;
use crate::post::{self, Commons, Post, Rest};
use crate::svg::smil::Smil;
use crate::wasm::{self, Machine};
use crate::webidl::{
    self, Cx, Held, Interface, Listener, Member, Platform, State, WORKLET, install, prepare,
};
use crate::window::{DocumentInfo, Window};
use crate::workers::{Inside, Running};
use crate::wrappers::Wrappers;
use spook_dom::{Document, NodeData, NodeId};
use spook_encoding::Encoding;
use spook_js::{Error, FastMap, HostClass, JsResult, Limits, ModuleSource, ObjectId, Tracer, Value, Vm};
use spook_net::Load;
use std::borrow::Cow;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::{Rc, Weak};
use std::sync::atomic::Ordering;
use std::sync::{Arc, LazyLock};
use std::thread::Thread;
use std::time::{Duration, Instant};
use url::Url;

/// How long one task may compute before it is stopped. Waiting is free.
const TASK_BUDGET: Duration = Duration::from_secs(10);
/// The same, once a window had to be stopped before.
const REDUCED_BUDGET: Duration = Duration::from_millis(500);
/// Workers may take as long as they like, until they are ended.
const WORKER_BUDGET: Duration = Duration::from_secs(60 * 60 * 24 * 365);
/// How often a window may be stopped before it gets no more turns.
pub const MAX_STOPS: u32 = 5;

/// How long one task may wait for the network on top of that.
const PATIENCE: Duration = Duration::from_secs(30);
/// Milliseconds without a timer in which memory can be given back. More than
/// that is a pause that one notices.
const LONG_WAIT: f64 = 50.0;

/// Something to do later, with values that are kept until then.
pub type Action = Box<dyn FnOnce(&mut Cx, &[Value])>;
type Done = dyn FnOnce(&mut Cx, &[Value], Result<Response, String>);

/// Something for the event loop to do, and the values it needs.
pub struct Task {
    pub run: Action,
    pub values: Vec<Value>,
    /// The window it is for. It does not run once that is gone.
    pub window: Option<Weak<Window>>,
    /// When it was queued.
    since: f64,
}

/// What to do with the answer to a request, with the values it needs.
pub struct Pending {
    pub done: Box<Done>,
    pub values: Vec<Value>,
    /// Whether the load event of the document waits for this.
    pub blocks_load: bool,
    pub window: Option<Weak<Window>>,
    /// What the window is told about this.
    pub load: Load,
}

/// What there is to know about the interfaces by their number.
struct Tables {
    ids: FastMap<&'static str, u16>,
    parents: Vec<Option<u16>>,
}

static TABLES: LazyLock<Tables> = LazyLock::new(|| {
    let ids: FastMap<_, _> =
        crate::INTERFACES.iter().enumerate().map(|(id, i)| (i.name, id as u16)).collect();
    let parents = crate::INTERFACES.iter().map(|i| i.parent.and_then(|p| ids.get(p).copied())).collect();
    Tables { ids, parents }
});

/// Whether nobody removed a listener yet.
fn is_there(listener: &Weak<Listener>) -> bool {
    listener.upgrade().is_some_and(|listener| !listener.removed.get())
}

/// An address in a document of some encoding, which its query is in:
/// <https://html.spec.whatwg.org/multipage/urls-and-fetching.html#encoding-parsing-a-url>
pub fn resolve_in(encoding: Encoding, base: Option<&Url>, address: &str) -> Option<Url> {
    let encode: &dyn Fn(&str) -> Cow<'_, [u8]> =
        &|query| spook_encoding::encode_query(encoding, query).into();
    let encode = (encoding.for_output() != Encoding::Utf8).then_some(encode);
    Url::options().base_url(base).encoding_override(encode).parse(address).ok()
}

pub struct World {
    pub document: Rc<RefCell<Document>>,
    pub embedder: Rc<dyn Embedder>,
    /// The interface of the global objects.
    pub scope: &'static str,
    pub limits: Limits,
    pub wasm: Rc<Machine>,
    interfaces: &'static [&'static Interface],
    tables: &'static Tables,
    /// How objects of each interface behave, its own way or that of its parent.
    classes: Vec<Option<Rc<dyn HostClass>>>,
    /// The interface whose unforgeable members its objects have, if any.
    unforgeable: Vec<Option<u16>>,
    /// The state of objects that have none, which are most nodes.
    nothing: Rc<dyn State>,
    /// By their realms.
    pub windows: RefCell<Vec<Option<Rc<Window>>>>,
    /// The first is the page's own.
    pub navigables: RefCell<Vec<Rc<Navigable>>>,
    /// What stands for pages in other tabs.
    pub tabs: RefCell<Vec<Rc<Navigable>>>,
    pub documents: RefCell<FastMap<NodeId, Rc<DocumentInfo>>>,
    /// Selects with a microtask that updates their `<selectedcontent>`, unless
    /// something else does so before.
    pub(crate) stale_selects: RefCell<HashSet<NodeId>>,
    /// Objects that ask for their documents once they have a box.
    pub(crate) hidden_objects: RefCell<Vec<NodeId>>,
    /// The realms of nodes that are in a document of another one since.
    homes: RefCell<FastMap<NodeId, u32>>,
    /// The document whose home was asked for last, and that. Scripts mostly make
    /// objects for the nodes of one document.
    last_home: Cell<Option<(NodeId, u32)>>,
    /// How often objects needed more than that to know their realm.
    pub home_lookups: Cell<u32>,
    pub(crate) form_past_names: RefCell<FastMap<NodeId, indexmap::IndexMap<String, NodeId>>>,
    /// Weak references: a live list holds its form, never the reverse.
    pub(crate) form_lists: RefCell<HashMap<(NodeId, bool, String), ObjectId>>,
    wrappers: RefCell<Wrappers>,
    /// Those made since the last collection. Collections of new objects keep
    /// all of them, so that they need not look through whole documents.
    new_wrappers: RefCell<Vec<ObjectId>>,
    /// Values that came into objects of the platform since the last collection.
    new_values: RefCell<FastMap<ObjectId, ()>>,
    new_strings: RefCell<Vec<Value>>,
    /// Whether the collection that goes on is one of new objects.
    is_partial: Cell<bool>,

    // The event loop.
    pub tasks: RefCell<VecDeque<Task>>,
    pub scheduler: crate::html::scheduler::Tasks,
    pub timers: RefCell<Timers>,
    pub next_timer: Cell<u32>,
    pub timer_nesting: Cell<u32>,
    /// How many windows are being told that they go away, or may do so:
    /// <https://html.spec.whatwg.org/multipage/document-lifecycle.html#termination-nesting-level>
    pub leaving: Cell<u32>,
    /// Whether an element just heard that what is in it is loaded.
    pub told: Cell<bool>,
    /// The timer whose callback runs, or 0.
    pub running_timer: Cell<u32>,
    pub idle: Idle,
    pub requests: Requests,
    pub notices: Notices,
    pub sessions: Sessions,
    pub statuses: Statuses,
    /// How often scripts or users copied something here.
    pub clips: Cell<u64>,
    pub frames: RefCell<Vec<(u32, Value)>>,
    /// Callbacks of the frame that is being made, the last first.
    pub running_frames: RefCell<Vec<(u32, Value)>>,
    pub pending: RefCell<HashMap<u64, Pending>>,
    pub(crate) frame_loads: RefCell<HashMap<u64, crate::html::navigable::FrameStream>>,
    /// Requests whose answers scripts get in parts.
    pub streams: Streams,
    next_request: Cell<u64>,
    /// The step that the page itself is at in its history.
    pub step: Cell<u64>,
    pub started: Instant,
    /// How many natives are running that a script called.
    pub depth: Cell<u32>,
    /// The time of the thread at which the running task is stopped.
    deadline: Cell<Option<Duration>>,
    /// When the letter that is read now was sent.
    sent: Cell<Option<Instant>>,
    /// How long this task may still wait for the network.
    patience: Cell<Duration>,

    pub observers: Observers,
    /// Whether a script changes single properties of a `style` attribute.
    pub is_styling: Cell<bool>,
    /// Listeners that can keep the wheel from scrolling, and the nodes that they
    /// are on.
    wheel_blockers: RefCell<Vec<(Option<NodeId>, Weak<Listener>)>>,
    /// Whether anything listens for events of animations from styles.
    pub hears_styles: Cell<bool>,
    /// Whether anything listens for `pointerrawupdate`.
    pub hears_raw_moves: Cell<bool>,
    pub(crate) view_names: RefCell<crate::animations::ViewNames>,
    /// The time of the last frame, which all in it agree on.
    frame_time: Cell<Instant>,
    pub ranges: RefCell<Vec<Weak<LiveRange>>>,
    pub slot_signals: Signals,
    /// How often scripts changed a tree, an attribute or text.
    pub tree_changes: Cell<u64>,
    pub queries: Queries,
    /// What events of each interface have.
    pub event_fields: RefCell<FastMap<u16, Fields>>,
    pub iterators_over: RefCell<Vec<Weak<crate::dom::traversal::NodeIterator>>>,
    pub surfaces: Surfaces,
    #[cfg(feature = "webgl")]
    pub webgl: std::cell::OnceCell<spook_webgl::Budget>,
    pub input: Input,
    pub overlays: Overlays,
    pub linked: Linked,
    pub smil: Smil,
    pub watchers: Watchers,
    pub reactions: Reactions,
    pub databases: crate::indexed_db::Live,
    pub sockets: crate::html::websocket::Sockets,
    pub peers: crate::peer::Peers,
    pub sources: crate::html::event_source::Sources,
    pub players: crate::html::media::Players,
    pub audio: crate::webaudio::Contexts,
    pub tracks: crate::capture::Tracks,
    /// How many tasks there were, to tell whether this still is the same one.
    pub tasks_begun: Cell<u64>,
    pub jobs: crate::jobs::Jobs,
    pub locks: crate::html::locks::Locks,
    /// Objects that have to stay although no script can reach them.
    pub kept: RefCell<Vec<ObjectId>>,

    // Threads.
    /// Where other threads leave something to do for this one.
    pub post: Arc<Post>,
    pub commons: Arc<Commons>,
    /// Set if this is a worker.
    inside: OnceCell<Inside>,
    /// Set if this is a worklet.
    worklet: OnceCell<crate::webaudio::Scope>,
    pub workers: RefCell<Vec<Running>>,
    pub ports: RefCell<HashMap<u64, Known>>,
    pub channels: RefCell<HashMap<u64, Listening>>,
    /// Whether the documents of an origin share their agents with no other one.
    pub keyed: RefCell<HashMap<url::Origin, bool>>,

    // Collection.
    visited: RefCell<HashSet<NodeId>>,
    /// Animations that this collection only keeps along with an element.
    loose_animations: RefCell<crate::animations::Loose>,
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
        self.0.post.is_stopped() || self.0.is_late()
    }

    fn will_block(&mut self, thread: Option<Thread>) -> bool {
        // Being late is about time that a thread computes, which it does not then.
        self.0.post.set_blocked(thread);
        true
    }

    fn resolve_module(&mut self, realm: u32, specifier: &str, referrer: &str) -> Result<String, String> {
        let window = self.0.window_of(realm);
        // Handlers and the like are not from an address of their own.
        if Url::parse(referrer).is_ok_and(|url| url.scheme() != "javascript") {
            window.scripts.resolve(specifier, referrer)
        } else {
            window.scripts.find(specifier, self.0.base_url(window.document.get()).as_str())
        }
    }

    fn load_module(&mut self, realm: u32, address: &str, kind: Option<&str>) -> ModuleSource {
        if kind == Some("css") && self.0.is_worker() {
            return ModuleSource::Invalid("TypeError", "Workers have no style sheets".to_owned());
        }
        let window = self.0.window_of(realm);
        let source = window.scripts.load(address, kind);
        if matches!(source, ModuleSource::Pending)
            && let Ok(url) = Url::parse(address)
            && url.scheme() == "blob"
        {
            let blob = self.0.open_blob(Some(&window), Request::get(url, None));
            window.scripts.hold_blob(address, blob);
        }
        source
    }

    fn handled_late(&mut self, promise: ObjectId, reason: Value, realm: u32) {
        let Some(window) = self.0.window_in(realm) else { return };
        self.0.queue_for(Some(&window), vec![promise.into(), reason], |cx, values| {
            crate::html::error::tell_of_rejection(cx, "rejectionhandled", values);
        });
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
        limits: Limits,
    ) -> (Vm, Rc<Self>) {
        document.borrow_mut().validity = crate::html::forms::selector_validity;
        document.borrow_mut().in_range = crate::html::forms::selector_range;
        let post = Post::new(Some(embedder.loader()));
        let commons = Commons::new(embedder.service_workers().shared.clone());
        _ = commons.page.set(Arc::downgrade(&post));
        Self::make(document, embedder, limits, "Window", post, commons)
    }

    /// The world of a worker, which has no document to show.
    pub fn for_worker(
        embedder: Rc<dyn Embedder>,
        limits: Limits,
        scope: &'static str,
        post: Arc<Post>,
        commons: Arc<Commons>,
    ) -> (Vm, Rc<Self>) {
        Self::make(Rc::new(RefCell::new(Document::new())), embedder, limits, scope, post, commons)
    }

    fn make(
        document: Rc<RefCell<Document>>,
        embedder: Rc<dyn Embedder>,
        limits: Limits,
        scope: &'static str,
        post: Arc<Post>,
        commons: Arc<Commons>,
    ) -> (Vm, Rc<Self>) {
        let interfaces: &'static [&'static Interface] = &crate::INTERFACES;
        let mut classes: Vec<Option<Rc<dyn HostClass>>> = Vec::with_capacity(interfaces.len());
        let mut unforgeable: Vec<Option<u16>> = Vec::with_capacity(interfaces.len());
        for (interface, parent) in interfaces.iter().zip(&TABLES.parents) {
            let has_own = interface.members.iter().any(|member| matches!(member, Member::Unforgeable(_)));
            let inherited = || unforgeable.get(usize::from((*parent)?)).copied().flatten();
            let from = if has_own { Some(unforgeable.len() as u16) } else { inherited() };
            unforgeable.push(from);
            let inherited = || classes.get(usize::from((*parent)?)).cloned().flatten();
            let class = interface.class.map(|class| class()).or_else(inherited);
            classes.push(class);
        }
        let world = Rc::new(Self {
            document,
            embedder,
            scope,
            limits,
            wasm: Rc::default(),
            interfaces,
            tables: &TABLES,
            classes,
            unforgeable,
            nothing: Rc::new(()),
            windows: RefCell::default(),
            documents: RefCell::default(),
            stale_selects: RefCell::default(),
            hidden_objects: RefCell::default(),
            homes: RefCell::default(),
            last_home: Cell::default(),
            home_lookups: Cell::default(),
            form_past_names: RefCell::default(),
            form_lists: RefCell::default(),
            wrappers: RefCell::default(),
            new_wrappers: RefCell::default(),
            new_values: RefCell::default(),
            new_strings: RefCell::default(),
            is_partial: Cell::default(),
            navigables: RefCell::default(),
            tabs: RefCell::default(),
            tasks: RefCell::default(),
            scheduler: crate::html::scheduler::Tasks::default(),
            timers: RefCell::default(),
            idle: Idle::default(),
            requests: Requests::default(),
            notices: Notices::default(),
            sessions: Sessions::default(),
            statuses: Statuses::default(),
            clips: Cell::new(0),
            next_timer: Cell::new(1),
            timer_nesting: Cell::new(0),
            leaving: Cell::new(0),
            told: Cell::default(),
            running_timer: Cell::new(0),
            frames: RefCell::default(),
            running_frames: RefCell::default(),
            pending: RefCell::default(),
            frame_loads: RefCell::default(),
            streams: Streams::default(),
            next_request: Cell::new(1),
            step: Cell::new(0),
            started: Instant::now(),
            depth: Cell::new(0),
            deadline: Cell::new(None),
            sent: Cell::new(None),
            patience: Cell::default(),
            wheel_blockers: RefCell::default(),
            hears_styles: Cell::new(false),
            hears_raw_moves: Cell::new(false),
            view_names: RefCell::default(),
            frame_time: Cell::new(Instant::now()),
            observers: Observers::default(),
            is_styling: Cell::new(false),
            ranges: RefCell::default(),
            slot_signals: Signals::default(),
            tree_changes: Cell::default(),
            queries: Queries::default(),
            event_fields: RefCell::default(),
            iterators_over: RefCell::default(),
            surfaces: Surfaces::default(),
            #[cfg(feature = "webgl")]
            webgl: Default::default(),
            input: Input::default(),
            overlays: Overlays::default(),
            linked: Linked::default(),
            smil: Smil::default(),
            watchers: Watchers::default(),
            reactions: Reactions::default(),
            databases: crate::indexed_db::Live::default(),
            sockets: crate::html::websocket::Sockets::default(),
            peers: crate::peer::Peers::default(),
            sources: crate::html::event_source::Sources::default(),
            players: crate::html::media::Players::default(),
            audio: crate::webaudio::Contexts::default(),
            tracks: crate::capture::Tracks::default(),
            tasks_begun: Cell::default(),
            jobs: crate::jobs::Jobs::default(),
            locks: crate::html::locks::Locks::default(),
            kept: RefCell::default(),
            post,
            commons,
            inside: OnceCell::new(),
            worklet: OnceCell::new(),
            workers: RefCell::default(),
            ports: RefCell::default(),
            channels: RefCell::default(),
            keyed: RefCell::default(),
            visited: RefCell::default(),
            loose_animations: RefCell::default(),
            doomed: RefCell::default(),
            held: RefCell::default(),
        });
        world.wasm.set_stress(limits.stress_gc > 0);
        let mut vm = Vm::new(Box::new(Hooks(world.clone())), limits);
        vm.set_resizer(wasm::resize);
        let post = world.post.clone();
        vm.set_waker(Arc::new(move || {
            post.send(|world, vm| world.task(vm, |cx| cx.vm.settle_waiters()));
        }));
        vm.set_host_data(Box::new(world.clone()));
        (vm, world)
    }

    /// Lets go of everything, as objects and the world refer to each other. No
    /// script can run after this.
    pub fn close(&self) {
        // Workers end with whoever started them.
        self.workers.take();
        self.close_channels(|_, _| true);
        self.commons.shared.blobs.close(&self.post);
        self.databases.close(|_| true);
        self.sockets.close(|_| true);
        self.peers.close(|_| true);
        self.sources.close(|_| true);
        self.players.close(|_| true);
        self.audio.close(None);
        self.tracks.close(|_| true);
        self.jobs.close(None);
        self.locks.close(None);
        self.ports.take();
        if !self.is_worker() {
            self.commons.pipes.clear();
        }
        for window in self.open_windows() {
            if let Some(client) = window.services.client.get() {
                window.view.service_workers().leave(client);
            }
        }
        self.post.stop();
        self.windows.take();
        self.navigables.take();
        self.tabs.take();
        self.tasks.take();
        self.scheduler.clear();
        self.timers.take();
        self.idle.clear();
        self.requests.close(None);
        self.notices.close(None);
        self.statuses.close(None);
        self.pending.take();
        self.frame_loads.take();
        self.streams.close(|_| true);
    }

    // Workers.

    pub fn is_worker(&self) -> bool {
        self.scope != "Window"
    }

    pub fn inside(&self) -> Option<&Inside> {
        self.inside.get()
    }

    pub fn set_inside(&self, inside: Inside) {
        _ = self.inside.set(inside);
    }

    /// Whether this is the world of a worklet, which is like that of a worker.
    pub fn is_worklet(&self) -> bool {
        self.scope == WORKLET
    }

    pub fn worklet(&self) -> Option<&crate::webaudio::Scope> {
        self.worklet.get()
    }

    pub fn set_worklet(&self, scope: crate::webaudio::Scope) {
        _ = self.worklet.set(scope);
    }

    /// Whether this is a worker that wants to end.
    pub fn is_closing(&self) -> bool {
        self.inside().is_some_and(|inside| inside.is_closing.get())
    }

    /// Installs the interfaces in the current realm.
    pub fn install(&self, vm: &mut Vm, is_secure: bool) -> (Vec<ObjectId>, Vec<Value>) {
        prepare(vm);
        let installed = install(vm, self.interfaces, &self.tables.parents, self.scope, is_secure);
        wasm::install(vm, self, &installed);
        installed
    }

    // Interfaces.

    pub fn interface(&self, id: u16) -> &'static Interface {
        self.interfaces[id as usize]
    }

    /// The number of an interface. All names in this crate are in the table,
    /// which a test checks.
    pub fn interface_id(&self, name: &str) -> u16 {
        self.tables.ids.get(name).copied().unwrap_or(0)
    }

    pub fn inherits(&self, mut interface: u16, from: u16) -> bool {
        loop {
            if interface == from {
                return true;
            }
            match self.tables.parents[interface as usize] {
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
        match vm.host_object::<Platform>(value) {
            Some(platform) => self.inherits(platform.interface, interface),
            None => self.platform(vm, value).is_some_and(|p| self.inherits(p.interface, interface)),
        }
    }

    // Windows and documents.

    pub fn window_of(&self, realm: u32) -> Rc<Window> {
        let windows = self.windows.borrow();
        let window = windows.get(realm as usize).and_then(Option::as_ref);
        window.or(windows[0].as_ref()).expect("the page's own window is always there").clone()
    }

    /// The window that a realm is of, while it is there.
    pub fn window_in(&self, realm: u32) -> Option<Rc<Window>> {
        self.windows.borrow().get(realm as usize).cloned().flatten()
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

    /// Lets go of a window and its document. What its realm has goes on until
    /// [`Self::close_realm`], as another window may take that over.
    pub fn close_window(&self, window: &Rc<Window>) {
        window.is_closed.set(true);
        window.scripts.stop(self);
        self.info(window.document.get()).realm.set(None);
        self.overlays.forget(&self.document, window.document.get());
        let is_own = |of: &Option<Weak<Window>>| {
            of.as_ref().is_some_and(|of| of.upgrade().is_none_or(|of| Rc::ptr_eq(&of, window)))
        };
        self.tasks.borrow_mut().retain(|task| !is_own(&task.window));
        self.scheduler.close(window.realm);
        self.pending.borrow_mut().retain(|id, pending| {
            let is_gone = is_own(&pending.window);
            if is_gone {
                self.embedder.cancel(*id);
            }
            !is_gone
        });
        self.streams.close(|of| of.upgrade().is_none_or(|of| Rc::ptr_eq(&of, window)));
        self.jobs.close(Some(window));
        self.audio.close(Some(window));
        if let Some(client) = window.services.client.get() {
            window.view.service_workers().leave(client);
        }
        self.locks.close(Some(window));
        let ended: Vec<Running> = self.workers.borrow_mut().extract_if(.., |w| !w.leave(window)).collect();
        drop(ended);
        window.view.closed();
    }

    /// Functions of its scripts still work if anyone has them.
    pub fn close_realm(&self, vm: &mut Vm, window: &Window) {
        self.timers.borrow_mut().close(window.realm);
        self.idle.close(window.realm);
        self.requests.close(Some(window.realm));
        self.notices.close(Some(window.realm));
        self.sessions.close(window.realm);
        self.statuses.close(Some(window.realm));
        self.frames.borrow_mut().retain(|(_, callback)| vm.realm_of(*callback) != Some(window.realm));
        // What these leave behind may send something.
        let ports: Vec<Known> = {
            let mut known = self.ports.borrow_mut();
            known.extract_if(|_, port| port.realm == window.realm).map(|(_, port)| port).collect()
        };
        ports.iter().for_each(Known::close);
        self.close_channels(|_, listening| listening.realm == window.realm);
        self.databases.close(|realm| realm == window.realm);
        self.sockets.close(|realm| realm == window.realm);
        self.peers.close(|realm| realm == window.realm);
        self.sources.close(|realm| realm == window.realm);
        self.players.close(|realm| realm == window.realm);
        self.players.discard_callbacks(|callback| vm.realm_of(callback) == Some(window.realm));
        self.tracks.close(|realm| realm == window.realm);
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
        let tree = self.document.borrow();
        if tree.template_document(document) == Some(document) {
            info.ready.set(ReadyState::Complete);
            if tree.kind(document).xml {
                "application/xml".clone_into(&mut info.content_type.borrow_mut());
            }
        }
        self.documents.borrow_mut().insert(document, info.clone());
        info
    }

    /// The window that shows the document a node belongs to.
    pub fn window_for(&self, node: NodeId) -> Option<Rc<Window>> {
        let realm = self.info(node).realm.get()?;
        Some(self.window_of(realm))
    }

    /// The realm that a node was made in, if that is known:
    /// <https://github.com/whatwg/dom/issues/977>
    pub(crate) fn home_of(&self, node: NodeId) -> Option<u32> {
        let homes = self.homes.borrow();
        if !homes.is_empty()
            && let Some(home) = homes.get(&node)
        {
            return Some(*home);
        }
        let document = self.info_document(node);
        if let Some((_, home)) = self.last_home.get().filter(|(last, _)| *last == document) {
            return Some(home);
        }
        self.home_lookups.set(self.home_lookups.get() + 1);
        let home = self.info(document).home.get()?;
        self.last_home.set(Some((document, home)));
        Some(home)
    }

    /// Has the nodes of a document made in a realm from now on.
    pub fn set_home(&self, info: &DocumentInfo, realm: u32) {
        info.home.set(Some(realm));
        self.last_home.set(None);
    }

    /// Whether there never was a window but the page's own, so that everything
    /// is from there.
    pub fn has_one_realm(&self) -> bool {
        self.windows.borrow().len() <= 1
    }

    /// Notes where a node is from before a document of another realm takes it.
    /// Its object has to be from there, even if nobody asked for that so far.
    pub fn leave_home(&self, node: NodeId) {
        if self.wrapper(node).is_none()
            && let Some(home) = self.home_of(node)
        {
            self.homes.borrow_mut().insert(node, home);
        }
    }

    /// The document that a node belongs to.
    pub fn info_document(&self, node: NodeId) -> NodeId {
        self.document.borrow().owner(node)
    }

    /// <https://html.spec.whatwg.org/multipage/urls-and-fetching.html#document-base-url>
    pub fn base_url(&self, node: NodeId) -> Url {
        let address = self.info(node).fallback_base();
        let (owner, base) = {
            let document = self.document.borrow();
            let owner = document.owner(node);
            (owner, document.base(owner).map(str::to_owned))
        };
        // Parse the first href against the fallback, never against itself.
        // https://html.spec.whatwg.org/multipage/semantics.html#set-the-frozen-base-url
        let base = base.and_then(|href| self.resolve_against(owner, &address, &href));
        let is_allowed = |base: &Url| {
            !matches!(base.scheme(), "data" | "javascript")
                && self.info(owner).policies().would_allow_base(base)
        };
        base.filter(is_allowed).unwrap_or(address)
    }

    /// An address as it is meant in the document of a node. Queries are in the
    /// document's encoding:
    /// <https://html.spec.whatwg.org/multipage/urls-and-fetching.html#encoding-parsing-a-url>
    pub fn resolve(&self, node: NodeId, address: &str) -> Option<Url> {
        self.resolve_against(node, &self.base_url(node), address)
    }

    pub(crate) fn resolve_against(&self, node: NodeId, base: &Url, address: &str) -> Option<Url> {
        resolve_in(self.info(node).encoding.get(), Some(base), address)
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
        let home = node.and_then(|node| self.home_of(node));
        let window = home.and_then(|home| self.window_in(home));
        let realm = window.as_ref().map_or_else(|| vm.current_realm(), |w| w.realm);
        let prototype =
            prototype.unwrap_or_else(|| window.unwrap_or_else(|| self.window(vm)).prototype(interface));
        let platform = Platform {
            world: self.clone(),
            realm,
            interface,
            node,
            listeners: Held::default(),
            cache: Held::default(),
            state,
        };
        if let Some(node) = node
            && home.is_none()
        {
            // What is in a document that no window shows belongs to who asked first.
            self.set_home(&self.info(node), realm);
        }
        let class = self.classes[interface as usize].clone();
        let object = vm.new_host_object(class, 0, Some(Rc::new(platform)), Some(prototype));
        if let Some(from) = self.unforgeable[interface as usize] {
            webidl::add_unforgeable(vm, self, object, from, realm);
        }
        object
    }

    /// The object for a node. It lives at least as long as the node can be
    /// reached, so scripts always see the same one.
    pub fn wrap(self: &Rc<Self>, vm: &mut Vm, node: NodeId) -> Value {
        match self.wrapper(node) {
            Some(object) => vm.keep(object.into()),
            None => self.wrap_new(vm, node),
        }
    }

    /// The same for a node that has no object.
    pub(crate) fn wrap_new(self: &Rc<Self>, vm: &mut Vm, node: NodeId) -> Value {
        let name = {
            let document = self.document.borrow();
            match document.data(node) {
                // Even in XML parsing mode a template owner implements Document.
                Some(NodeData::Document(_)) if document.template_document(node) == Some(node) => "Document",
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
        let object = self.create(vm, interface, Some(node), self.nothing.clone(), prototype);
        self.wrappers.borrow_mut().insert(node, object);
        self.new_wrappers.borrow_mut().push(object);
        // Handlers in the markup count from the start.
        crate::html::handlers::add_from_attributes(self, vm, node, object);
        object.into()
    }

    /// Keeps what an object of the platform just got until the next collection,
    /// which does not ask old objects.
    pub fn hold_new(&self, value: Value) {
        match value {
            // Few, however often a script sets the same.
            Value::Object(object) => _ = self.new_values.borrow_mut().insert(object, ()),
            Value::String(_) | Value::Symbol(_) | Value::BigInt(_) => {
                let mut strings = self.new_strings.borrow_mut();
                if strings.last() != Some(&value) {
                    strings.push(value);
                }
            }
            _ => {}
        }
    }

    pub fn wrapper(&self, node: NodeId) -> Option<ObjectId> {
        self.wrappers.borrow().get(node)
    }

    // Collection.

    fn trace_roots(&self, tracer: &mut Tracer) {
        self.is_partial.set(tracer.is_partial());
        if tracer.is_partial() {
            self.new_wrappers.borrow().iter().for_each(|object| tracer.object(*object));
            self.new_values.borrow().keys().for_each(|object| tracer.object(*object));
            self.new_strings.borrow().iter().for_each(|string| tracer.value(*string));
            // Trees are not looked through now, so nobody asks what belongs to a node.
            self.reactions.trace_all(tracer);
            self.observers.trace_all(tracer);
            self.watchers.trace_all(tracer);
        } else {
            self.visited.borrow_mut().clear();
            self.watchers.start_tracing();
            let mut loose = self.loose_animations.borrow_mut();
            loose.clear();
            let document = self.document.try_borrow().ok();
            for window in self.windows.borrow().iter().flatten() {
                window.animations.sort_out(document.as_deref(), &mut loose);
            }
        }
        for window in self.windows.borrow().iter().flatten().filter(|w| !w.is_closed.get()) {
            window.trace(tracer);
        }
        if let Some(service) = self.inside.get().and_then(|inside| inside.service.as_ref()) {
            service.trace(tracer);
        }
        if let Some(scope) = self.worklet() {
            scope.trace(tracer);
        }
        self.navigables.borrow().iter().for_each(|n| tracer.object(n.proxy));
        self.tabs.borrow().iter().for_each(|n| tracer.object(n.proxy));
        // Documents stay as long as a window shows them.
        let shown = self.documents.borrow();
        for (node, _) in shown.iter().filter(|(_, info)| info.realm.get().is_some()) {
            self.trace_tree(*node, tracer);
        }
        self.tasks.borrow().iter().flat_map(|t| &t.values).for_each(|v| tracer.value(*v));
        self.scheduler.trace(tracer);
        for timer in self.timers.borrow().values() {
            tracer.value(timer.callback);
            timer.arguments.iter().for_each(|v| tracer.value(*v));
        }
        self.idle.values().iter().for_each(|v| tracer.value(*v));
        self.requests.trace(tracer);
        self.notices.trace(tracer);
        self.sessions.trace(tracer);
        self.statuses.trace(tracer);
        self.frames.borrow().iter().for_each(|(_, v)| tracer.value(*v));
        self.running_frames.borrow().iter().for_each(|(_, v)| tracer.value(*v));
        self.pending.borrow().values().flat_map(|p| &p.values).for_each(|v| tracer.value(*v));
        self.streams.trace(tracer);
        self.kept.borrow().iter().for_each(|o| tracer.object(*o));
        self.databases.trace(tracer);
        self.sockets.trace(tracer);
        self.peers.trace(tracer);
        self.sources.trace(tracer);
        self.players.trace(tracer);
        self.audio.trace(tracer);
        self.jobs.trace(tracer);
        self.locks.trace(tracer);
        self.ports.borrow().values().for_each(|port| port.trace(self, tracer));
        self.channels.borrow().values().for_each(|channel| tracer.object(channel.object));
        self.workers.borrow().iter().for_each(|worker| worker.trace(tracer));
        self.observers.trace(tracer);
        self.wasm.trace_roots(tracer);
        self.reactions.trace(tracer);
        for node in self.held.borrow().iter() {
            self.trace_tree(*node, tracer);
        }
    }

    /// Marks the objects of every node in the tree that `node` is in, as
    /// scripts can get from one to all others.
    pub fn trace_tree(&self, node: NodeId, tracer: &mut Tracer) {
        if tracer.is_partial() {
            return;
        }
        let Ok(document) = self.document.try_borrow() else { return };
        let mut roots = vec![document.shadow_including_root(node)];
        while let Some(root) = roots.pop() {
            if !self.visited.borrow_mut().insert(root) {
                continue;
            }
            // A retained fragment can outlive both its template and its
            // creator. The inert document has no link back to that creator.
            if let Some(inert) = document.template_document(document.owner(root))
                && root != inert
            {
                roots.push(inert);
            }
            let wrappers = self.wrappers.borrow();
            let loose = self.loose_animations.borrow();
            let mut bytes = 0;
            for id in std::iter::once(root).chain(document.descendants(root)) {
                if let Some(object) = wrappers.get(id) {
                    tracer.object(object);
                    self.reactions.trace_node(id, tracer);
                    self.players.trace_node(id, tracer);
                }
                if !loose.is_empty() {
                    loose.get(&id).into_iter().flatten().for_each(|object| tracer.value(*object));
                }
                self.reactions.trace_registry(document.registry(id), tracer);
                self.observers.trace_node(id, tracer);
                self.watchers.trace_node(id, tracer);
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
        self.new_wrappers.borrow_mut().clear();
        self.new_values.borrow_mut().clear();
        self.new_strings.borrow_mut().clear();
        self.form_lists.borrow_mut().retain(|_, list| is_live(*list));
        if !self.is_partial.get() {
            self.reactions.collected(is_live);
            self.wrappers.borrow_mut().retain(is_live);
        }
        self.wasm.collected(is_live);
        self.databases.collected(is_live);
        self.sockets.collected(is_live);
        self.peers.collected(is_live);
        self.sources.collected(is_live);
        self.players.collected(is_live);
        self.tracks.collected(is_live);
        for window in self.windows.borrow().iter().flatten() {
            window.animations.collected(is_live);
        }
        self.audio.collected(is_live);
        let mut left = Vec::new();
        for place in self.windows.borrow_mut().iter_mut() {
            if let Some(window) = place.take_if(|w| w.is_closed.get() && !is_live(w.global)) {
                left.push(window.document.get());
            }
        }
        self.ports.borrow_mut().retain(|_, port| port.is_live(is_live));
        self.watchers.collected(is_live);
        self.observers.collected(is_live);
        self.ranges.borrow_mut().retain(|range| range.strong_count() > 0);
        self.iterators_over.borrow_mut().retain(|iterator| iterator.strong_count() > 0);
        if self.is_partial.get() {
            return;
        }
        let Ok(mut document) = self.document.try_borrow_mut() else { return };
        let visited = self.visited.borrow();
        // An algorithm may have made nodes that nothing refers to yet, so trees
        // go only once they were not needed twice. None runs in a window that is
        // gone, whose documents are large.
        let main = document.root();
        let unused: HashSet<NodeId> =
            document.loose_roots().filter(|root| *root != main && !visited.contains(root)).collect();
        let mut doomed = self.doomed.borrow_mut();
        let is_left = |root: &NodeId| !left.is_empty() && left.contains(&document.owner(*root));
        let gone: Vec<NodeId> =
            unused.iter().copied().filter(|root| doomed.contains(root) || is_left(root)).collect();
        for root in &gone {
            // Scripts may have the content of a template, but not the template.
            document.remove_except(*root, |root| visited.contains(&root));
            self.documents.borrow_mut().remove(root);
        }
        document.sort_places();
        *doomed = unused;
        self.form_past_names.borrow_mut().retain(|form, _| document.contains(*form));
        self.stale_selects.borrow_mut().retain(|select| document.contains(*select));
        document.retain_registries(|number| self.reactions.has_registry(number));
        self.hidden_objects.borrow_mut().retain(|object| document.contains(*object));
        self.homes.borrow_mut().retain(|node, _| document.contains(*node));
        self.last_home.set(None);
        self.reactions.forget(&document);
        self.overlays.sweep(&document);
        self.linked.sweep(&document);
        for window in self.windows.borrow().iter().flatten() {
            window.loads.sweep(&document);
        }
    }

    // Running scripts.

    /// When the last frame was.
    pub fn frame_time(&self) -> Instant {
        self.frame_time.get()
    }

    /// Whether the page itself had to be stopped too often. Frames only stop
    /// by themselves.
    pub fn is_stopped(&self) -> bool {
        self.window_of(0).is_stopped()
    }

    fn is_late(&self) -> bool {
        self.deadline.get().is_some_and(|deadline| cpu::time() > deadline)
    }

    /// Runs something as one task, with everything that follows from it.
    pub fn task<T>(self: &Rc<Self>, vm: &mut Vm, f: impl FnOnce(&mut Cx) -> T) -> T {
        // What a script does, it does now.
        self.sent.set(None);
        let outermost = self.deadline.get().is_none();
        if outermost {
            self.tasks_begun.set(self.tasks_begun.get() + 1);
            let budget = match self.window_of(vm.current_realm()).stops.get() {
                // Nobody waits for these.
                _ if self.is_worker() => WORKER_BUDGET,
                0 => TASK_BUDGET,
                _ => REDUCED_BUDGET,
            };
            self.deadline.set(Some(cpu::time() + budget));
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
            let ran_out = vm.take_ran_out();
            let (realm, place) = vm.take_stopped_at().unwrap_or_default();
            let place = if place.is_empty() { place } else { format!("\n{place}") };
            let tell =
                |why| self.embedder.console("error", &format!("A script was stopped because {why}{place}"));
            if self.is_late() {
                self.window_of(realm).stops.update(|count| count + 1);
                // The page around does not wait for a frame that has to stop.
                self.embedder.wake_after(Duration::ZERO);
                tell("it took too long");
            } else if ran_out {
                tell("the page uses too much memory");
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
        let window = window.map(Rc::downgrade);
        // Letters are only read between tasks, but what they tell may have
        // happened before a script queued something.
        let since = self.sent.get().map_or_else(|| self.precise_now(), |at| self.precise(at));
        self.add_task(Task { run: Box::new(run), values, window, since });
    }

    /// Puts a task before those of what happened later.
    fn add_task(&self, task: Task) {
        let mut tasks = self.tasks.borrow_mut();
        let place = tasks.iter().rposition(|known| known.since <= task.since).map_or(0, |last| last + 1);
        tasks.insert(place, task);
        drop(tasks);
        self.embedder.wake_after(Duration::ZERO);
    }

    /// Queues a task for something that happened a while ago, elsewhere. It
    /// runs before what came later.
    pub fn queue_since(
        &self,
        at: Instant,
        window: &Rc<Window>,
        run: impl FnOnce(&mut Cx, &[Value]) + 'static,
    ) {
        let (window, since) = (Some(Rc::downgrade(window)), self.precise(at));
        self.add_task(Task { run: Box::new(run), values: Vec::new(), window, since });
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
        mut request: Request,
        values: Vec<Value>,
        blocks_load: bool,
        done: impl FnOnce(&mut Cx, &[Value], Result<Response, String>) + 'static,
    ) -> u64 {
        let id = self.next_id();
        if let Some(window) = window
            && request.policies.is_none()
        {
            request.policies = Some(self.info(window.document.get()).policies());
        }
        if request.url.scheme() == "blob" {
            let result = self.open_blob(window.map(|window| &**window), request);
            match (result, window) {
                (Ok(blob), Some(window)) if blob.is_on_disk() => {
                    let work = move || blob.read();
                    crate::jobs::start_for(self, window, values, work, move |cx, values, result| {
                        done(
                            cx,
                            values,
                            result.unwrap_or_else(|| Err("the file could not be read".to_owned())),
                        );
                    });
                }
                (result, _) => self.queue_for(window, values, move |cx, values| {
                    done(cx, values, result.and_then(BlobResponse::read));
                }),
            }
            return id;
        }
        if let Some(window) = window {
            window.sign(&mut request);
        }
        let (of, load) = (window.map(Rc::downgrade), Load::start(&request));
        let pending = Pending { done: Box::new(done), values, blocks_load, window: of, load };
        self.pending.borrow_mut().insert(id, pending);
        // Frames look ahead for themselves.
        let request = match window {
            Some(window) => window.view.request_early(id, request),
            None => Some(request),
        };
        if let Some(request) = request {
            self.embedder.request(id, request);
        }
        id
    }

    /// Runs something for a window, unless that is gone.
    pub fn run_for(
        self: &Rc<Self>,
        vm: &mut Vm,
        window: Option<&Weak<Window>>,
        values: &[Value],
        run: impl FnOnce(&mut Cx),
    ) {
        let window = match window.map(Weak::upgrade) {
            None => self.window_of(0),
            Some(Some(window)) if !window.is_closed.get() && !window.is_stopped() => window,
            Some(_) => return,
        };
        vm.in_realm(window.realm, |vm| {
            self.task(vm, |cx| {
                cx.hold(values);
                run(cx);
            });
        });
    }

    /// The answer to a request for something that a script made.
    /// Only its own origin may read it, unless `origin` is nothing, as when a
    /// document is made of it.
    fn open_blob(&self, window: Option<&Window>, request: Request) -> Result<BlobResponse, String> {
        // What a document is made of is its own, wherever it was made.
        let is_itself = |window: &&Window| {
            let url = self.info(window.document.get()).url.borrow().clone();
            is_same_document(&url, &request.url)
        };
        let who = window
            .filter(|window| !is_itself(window))
            .map(|window| (window.origin.clone(), window.storage_key()));
        open_blob(&self.commons, who.as_ref(), request)
    }

    /// The same for what is not a script.
    pub fn blob_loader(&self, who: Owner) -> BlobLoader {
        let commons = self.commons.clone();
        Arc::new(move |request| open_blob(&commons, Some(&who), request.clone()).and_then(BlobResponse::read))
    }

    /// Does something that is not the script's own time. Where the clock only
    /// counts computing, waiting is free anyway.
    fn off_the_clock<T>(&self, f: impl FnOnce() -> T) -> T {
        let start = cpu::time();
        let result = f();
        let spent = cpu::time().saturating_sub(start);
        self.deadline.set(self.deadline.get().map(|deadline| deadline + spent));
        result
    }

    /// Asks the user something. The time does not count as the script's own.
    pub fn ask(&self, dialog: &Dialog) -> Option<String> {
        self.off_the_clock(|| self.embedder.ask(dialog))
    }

    /// Sends a request and waits for the answer. The time does not count as the
    /// script's own.
    fn request_now(
        &self,
        window: &Window,
        request: Request,
        limit: Option<Duration>,
    ) -> Result<Response, String> {
        if request.url.scheme() == "blob" {
            return self.open_blob(Some(window), request).and_then(BlobResponse::read);
        }
        let (start, patience) = (Instant::now(), self.patience.get());
        let limit = limit.unwrap_or(patience).min(patience);
        let result = self.off_the_clock(|| self.embedder.request_now(request, limit));
        self.patience.set(patience.saturating_sub(start.elapsed()));
        result
    }

    pub fn cancel(&self, id: u64) {
        self.frame_loads.borrow_mut().remove(&id);
        if self.pending.borrow_mut().remove(&id).is_some() {
            self.embedder.cancel(id);
        }
    }

    /// Hands over the answer to a request.
    pub fn respond(self: &Rc<Self>, vm: &mut Vm, id: u64, result: Result<Response, String>) {
        let Some(pending) = self.pending.borrow_mut().remove(&id) else { return };
        let Pending { done, values, window, load, .. } = pending;
        if let Some(window) = window.as_ref().and_then(Weak::upgrade) {
            window.timeline.heard(load.end(&result));
        }
        self.run_for(vm, window.as_ref(), &values, |cx| done(cx, &values, result));
    }

    /// Runs what is due: tasks, and timers whose time has come. Asks after each
    /// whether that is enough for now. Returns when to come back, if anything is
    /// left.
    pub fn run(self: &Rc<Self>, vm: &mut Vm, is_enough: impl Fn() -> bool) -> Option<Duration> {
        loop {
            for (at, letter) in self.post.take() {
                self.sent.set(Some(at));
                letter(self, vm);
            }
            self.sent.set(None);
            if self.is_stopped() || self.is_closing() {
                return None;
            }
            if vm.next_timeout().is_some_and(|end| end <= Instant::now()) {
                self.task(vm, |cx| cx.vm.settle_waiters());
            }
            crate::html::policy::collect(self);
            // Within a priority, what came first runs first.
            let next = self.tasks.borrow().front().map(|task| task.since);
            let ran = self.scheduler.run(self, vm, next) || crate::html::timers::run_due(self, vm, next);
            let task = if ran { None } else { self.tasks.borrow_mut().pop_front() };
            let is_idle = !ran && task.is_none() && self.tasks.borrow().is_empty() && self.post.is_empty();
            if let Some(Task { run, values, window, .. }) = task {
                self.run_for(vm, window.as_ref(), &values, |cx| run(cx, &values));
            }
            if self.is_closing() {
                return None;
            }
            self.scripts_progress(vm);
            let ran_idle = crate::html::idle::run(self, vm, is_idle && self.tasks.borrow().is_empty());
            crate::html::policy::collect(self);
            if is_idle && !ran_idle && self.tasks.borrow().is_empty() && self.post.is_empty() {
                let next = self.timers.borrow().next().map(|(due, _)| due);
                // Documents of closed windows are large, and else stay until
                // some script has to stop for this.
                let has_time = next.is_none_or(|due| due - self.precise_now() >= LONG_WAIT);
                if has_time && self.frames.borrow().is_empty() && vm.has_lost_much() {
                    vm.collect_garbage();
                    continue;
                }
                let timer =
                    next.map(|due| Duration::from_secs_f64((due - self.precise_now()).max(0.0) / 1000.0));
                let timeout = vm.next_timeout().map(|end| end.saturating_duration_since(Instant::now()));
                let idle = self.idle.next(self).map(|wait| Duration::from_secs_f64(wait / 1000.0));
                let stall = self.players.check_stalls(self);
                return timer
                    .into_iter()
                    .chain(timeout)
                    .chain(idle)
                    .chain(stall)
                    .chain(self.scheduler.next(self))
                    .min();
            }
            if is_enough() {
                return Some(Duration::ZERO);
            }
        }
    }

    /// Tells documents that somebody can see them now, or nobody anymore:
    /// <https://html.spec.whatwg.org/multipage/interaction.html#page-visibility>
    pub fn visibility_changed(&self) {
        for window in self.open_windows() {
            let document = window.document.get();
            let visible = !window.view.is_hidden();
            if visible {
                window.pending_visibility.set(window.pending_visibility.get() + 1);
            }
            self.queue_for(Some(&window), Vec::new(), move |cx, _| {
                crate::animations::transition::visibility_changed(cx);
                if !visible {
                    // No frame shows what these did.
                    crate::performance::events::finish(cx);
                }
                crate::dom::events::fire_at(cx, document, "visibilitychange", true, false);
                if visible {
                    let window = cx.window();
                    window.pending_visibility.set(window.pending_visibility.get().saturating_sub(1));
                    crate::html::media::visibility_changed(cx, document);
                }
            });
        }
    }

    pub fn precise_now(&self) -> f64 {
        self.precise(Instant::now())
    }

    fn precise(&self, at: Instant) -> f64 {
        at.saturating_duration_since(self.started).as_secs_f64() * 1000.0
    }

    /// Lets the parser and waiting scripts go on.
    pub fn scripts_progress(self: &Rc<Self>, vm: &mut Vm) {
        self.told.set(false);
        self.each_progresses(vm);
        // The page around a frame may have waited only for that. It is loaded
        // before any timer that the frame's `load` event started.
        if self.told.take() {
            self.each_progresses(vm);
        }
    }

    fn each_progresses(self: &Rc<Self>, vm: &mut Vm) {
        for window in self.open_windows().into_iter().filter(|window| !window.is_stopped()) {
            if window.timeline.has_news(&window) {
                self.run_for(vm, Some(&Rc::downgrade(&window)), &[], crate::performance::collect);
            }
            if window.scripts.has_work(self, &window) || window.watches_fonts.get() {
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
        let frame = Instant::now();
        self.frame_time.set(frame);
        self.idle.last_frame.set(self.precise_now());
        let windows = rendering::begin(self, self.open_windows());
        if windows.is_empty() {
            return;
        }
        for window in &windows {
            if window.rendering.reveal() && !self.is_worker() {
                crate::window::reveal(vm, self, window);
            }
        }
        for window in windows.iter().filter(|window| window.autofocus.is_waiting()) {
            self.run_for(vm, Some(&Rc::downgrade(window)), &[], crate::html::autofocus::flush);
        }
        for window in &windows {
            if window.has_view_changed() {
                self.run_for(vm, Some(&Rc::downgrade(window)), &[], crate::cssom::media::view_changed);
            }
        }
        for window in &windows {
            let now = window.timeline.time_of(frame);
            let is_moving = |animations: &RefCell<spook_animation::Animations>| {
                let is_empty = animations.borrow().is_empty();
                if is_empty {
                    // Only the time goes on.
                    window.view.animate(now);
                }
                !is_empty
            };
            let has_any = window.view.animations().is_some_and(is_moving);
            if has_any || crate::animations::wants_frame(window) {
                self.run_for(vm, Some(&Rc::downgrade(window)), &[], |cx| {
                    crate::animations::run_frame(cx, now);
                });
            }
        }
        if self.document.borrow().has_animations() {
            crate::svg::smil::update(self);
        }
        if self.overlays.has_events() {
            self.task(vm, crate::html::overlays::fullscreen::run_steps);
        }
        if !self.frames.borrow().is_empty() || self.wants_video_frame() {
            self.task(vm, crate::html::timers::run_frames);
            // What scripts just animated starts with this frame.
            for animations in windows.iter().filter_map(|window| window.view.animations()) {
                animations.borrow_mut().start_waiting();
            }
        }
        if self.players.has_lazy() {
            self.task(vm, crate::html::media::look);
        }
        if !self.hidden_objects.borrow().is_empty() {
            self.task(vm, crate::html::navigable::look_at_objects);
        }
        if self.players.may_have_to_pause(self) {
            self.task(vm, crate::html::media::pause_hidden);
        }
        if self.audio.may_be_hidden(self) {
            self.task(vm, crate::webaudio::look_at_frames);
        }
        for window in &windows {
            if window.loads.has_lazy() {
                self.run_for(vm, Some(&Rc::downgrade(window)), &[], crate::html::loads::look_around);
            }
        }
        for window in &windows {
            if window.speculation.wants_look(self, window.document.get()) {
                self.run_for(vm, Some(&Rc::downgrade(window)), &[], crate::html::speculation::look);
            }
        }
        self.embedder.settle_places();
        for window in &windows {
            let changes = window.view.take_near_changes();
            if !changes.is_empty() {
                self.run_for(vm, Some(&Rc::downgrade(window)), &[], |cx| {
                    crate::cssom::view::nearness_changed(cx, changes);
                });
            }
        }
        let observing = self.watchers.has_observers();
        if observing {
            self.task(vm, crate::cssom::observers::resize);
        }
        if !self.document.borrow().top_layer().is_empty() {
            self.task(vm, crate::html::overlays::popover::picker::fix);
        }
        // Resize callbacks may make the focused control visible again, or
        // move focus to another control before this frame is painted.
        if self.document.borrow().interaction().focused.is_some() {
            self.task(vm, crate::html::focus::fix);
        }
        if self.input.suggested.borrow().is_some() {
            self.task(vm, crate::html::pickers::look_again);
        }
        if observing {
            self.task(vm, crate::cssom::observers::intersections);
        }
        // Not those that are held back.
        for window in &windows {
            window.view.show_first();
            if window.timeline.has_new_paint(window) {
                self.run_for(vm, Some(&Rc::downgrade(window)), &[], crate::performance::painted);
            }
            // Nothing is larger before there is anything.
            if window.timeline.largest.is_wanted() && window.view.painted()[1].is_some() {
                self.run_for(vm, Some(&Rc::downgrade(window)), &[], crate::performance::largest::look);
            }
            if window.timeline.interactions.is_waiting() {
                self.run_for(vm, Some(&Rc::downgrade(window)), &[], crate::performance::events::finish);
            }
        }
        if self.document.borrow().has_animations() {
            crate::svg::smil::look(self);
        }
    }

    /// Whether the document can be drawn. Until then, the one before it may stay.
    pub fn is_render_blocked(&self) -> bool {
        !self.is_stopped() && rendering::is_blocked(self, &self.window_of(0))
    }

    /// When a document that is not drawn yet will be in any case.
    pub fn rendering_due(&self) -> Option<Instant> {
        if self.is_stopped() {
            return None;
        }
        let windows = self.open_windows();
        let blocked = windows.iter().filter(|window| rendering::is_blocked(self, window));
        blocked.filter_map(|window| window.rendering.end()).min()
    }

    /// Notes a listener for an event that may be one of the wheel, and the node
    /// that it is on.
    pub fn note_listener(&self, listener: &Rc<Listener>, node: Option<NodeId>) {
        let kind = &*listener.kind;
        if matches!(kind, "wheel" | "mousewheel") && listener.passive != Some(true) {
            let mut blockers = self.wheel_blockers.borrow_mut();
            blockers.retain(|(_, listener)| is_there(listener));
            blockers.push((node, Rc::downgrade(listener)));
        }
        if crate::animations::is_about_styles(kind) {
            self.hears_styles.set(true);
        }
        if kind == "pointerrawupdate" {
            self.hears_raw_moves.set(true);
        }
        if kind == "repeatEvent" {
            self.smil.hears_repeats.set(true);
        }
    }

    /// The nodes where scripts may keep the wheel from scrolling, so that it has
    /// to wait for them. `None` stands for a whole window.
    pub fn wheel_blockers(&self) -> Vec<Option<NodeId>> {
        let blockers = self.wheel_blockers.borrow();
        blockers.iter().filter(|(_, listener)| is_there(listener)).map(|(node, _)| *node).collect()
    }

    /// Whether windows have to hear that they were resized or scrolled.
    pub fn has_view_changed(&self) -> bool {
        self.open_windows().iter().any(|window| window.has_view_changed())
    }

    /// Whether a new frame matters to scripts even if nothing changed.
    pub fn wants_frame(&self) -> bool {
        if self.is_stopped() {
            return false;
        }
        let (mut has_new, mut has_any) = (false, false);
        for window in self.open_windows() {
            let has_begun = window.rendering.has_begun();
            has_new |= !has_begun && !rendering::is_blocked(self, &window) || window.rendering.wants_reveal();
            let has_frames = window.rendering.has_frames();
            has_any |= has_frames;
            has_new |= has_frames && window.speculation.wants_look(self, window.document.get());
        }
        has_new
            || has_any
                && (!self.frames.borrow().is_empty()
                    || self.wants_video_frame()
                    || self.overlays.has_events())
            || self.smil.is_due(self.precise_now())
    }

    pub(crate) fn wants_video_frame(&self) -> bool {
        !self.embedder.is_hidden() && self.players.wants_video_frame(self)
    }

    /// How long the animations of SVG can wait for a frame, unless they want
    /// one now.
    pub fn next_motion(&self) -> Option<Duration> {
        let due = self.smil.due().filter(|_| !self.is_stopped())?;
        let delay = (due - self.precise_now()) / 1000.0;
        // More than this is as good as never.
        (delay > 0.0).then(|| Duration::from_secs_f64(delay.min(1e6)))
    }

    pub fn is_parsing(&self) -> bool {
        self.window_of(0).scripts.is_parsing()
    }

    /// Whether the page had its `load` event, or never gets it.
    pub fn is_complete(&self) -> bool {
        self.is_stopped() || self.info(self.document.borrow().root()).ready.get() == ReadyState::Complete
    }

    /// What this and its workers wait for, except for the timers here.
    pub fn rest(&self) -> Rest {
        self.look_at_rest().unwrap_or(Rest::Never)
    }

    /// The same, or `None` if it changed while this looked. Whoever goes to
    /// sleep has to look again then, as nothing may ever wake it.
    pub fn look_at_rest(&self) -> Option<Rest> {
        let sent = post::sent();
        // These may send something and rest right after, so they come first.
        let mut rest = self.workers.borrow().iter().map(Running::state).min().unwrap_or(Rest::Forever);
        // What ended ones send is there before they are gone.
        let has_leaving = !self.is_worker() && self.commons.leaving.load(Ordering::SeqCst) > 0;
        let services = self.embedder.service_workers();
        let has_workers = !self.workers.borrow().is_empty() || services.has_threads();
        if !self.is_worker() {
            rest = rest.min(services.rest());
        }
        let is_busy = has_leaving
            || !self.tasks.borrow().is_empty()
            || self.scheduler.next(self) == Some(Duration::ZERO)
            || !self.pending.borrow().is_empty()
            || !self.frame_loads.borrow().is_empty()
            || self.streams.is_busy()
            || !self.post.is_empty()
            || self.databases.is_busy()
            || self.jobs.is_busy()
            || self
                .open_windows()
                .iter()
                .filter(|window| !window.is_stopped())
                .any(|window| window.scripts.has_work(self, window) || window.timeline.has_news(window));
        if is_busy {
            return Some(Rest::Never);
        }
        // Without workers there is only one post box, which tells by itself.
        (!has_workers || post::sent() == sent).then(|| {
            let sound = self.players.rest().min(self.audio.rest());
            rest.min(self.sockets.rest()).min(self.peers.rest()).min(self.sources.rest()).min(sound)
        })
    }
}

fn open_blob(commons: &Commons, who: Option<&Owner>, mut request: Request) -> Result<BlobResponse, String> {
    let owner = commons.shared.blobs.owner(&request.url);
    if who.is_some_and(|who| owner.is_some_and(|owner| owner != *who)) {
        return Err("this belongs to someone else".to_owned());
    }
    spook_net::prepare(&mut request).map_err(|error| error.to_string())?;
    commons.shared.blobs.respond(&request)
}

impl Cx<'_> {
    /// The window whose script runs.
    pub fn window(&self) -> Rc<Window> {
        self.world.window(self.vm)
    }

    /// The window whose script or callback the browser runs, while it is there.
    /// Addresses that go somewhere are relative to its document, even if that
    /// calls functions of other windows.
    pub fn entry(&self) -> Rc<Window> {
        let window = self.world.window_in(self.vm.entry_realm()).filter(|window| !window.is_closed.get());
        window.unwrap_or_else(|| self.world.window_of(self.vm.caller_realm()))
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
        request: Request,
        values: Vec<Value>,
        blocks_load: bool,
        done: impl FnOnce(&mut Cx, &[Value], Result<Response, String>) + 'static,
    ) -> u64 {
        self.world.request_for(Some(&self.window()), request, values, blocks_load, done)
    }

    /// The same, but waits for the answer.
    pub fn request_now(&self, mut request: Request, limit: Option<Duration>) -> Result<Response, String> {
        request.policies = Some(self.policies());
        let window = self.window();
        window.sign(&mut request);
        let load = Load::start(&request);
        let result = self.world.request_now(&window, request, limit);
        window.timeline.heard(load.end(&result));
        result
    }

    /// What the document of this window allows itself.
    pub fn policies(&self) -> Arc<Policies> {
        self.world.info(self.window().document.get()).policies()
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
            let result = cx.vm.as_entry(Some(realm), |vm| vm.call(callback, this, arguments));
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

    /// Does several things as one script would: microtasks wait until all of
    /// them are done, and then run unless a script is still running.
    /// <https://html.spec.whatwg.org/multipage/webappapis.html#prepare-to-run-script>
    pub fn as_script<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        let depth = self.world.depth.get();
        self.world.depth.set(depth + 1);
        let result = f(self);
        self.world.depth.set(depth);
        self.checkpoint_if_done();
        result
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
        crate::indexed_db::deactivate(self);
    }

    /// <https://html.spec.whatwg.org/multipage/webappapis.html#report-the-exception>
    pub fn report(&mut self, error: Value) {
        crate::html::error::report(self, error);
    }

    /// An object's listener list, if it can have one.
    /// Removes what listens to something.
    pub fn forget_listeners(&self, target: Value) {
        if let Some(platform) = self.world.platform(self.vm, target) {
            platform.listeners.take().iter().for_each(|l| l.removed.set(true));
        }
    }

    pub fn listeners(&self, target: Value) -> Vec<Rc<Listener>> {
        self.world.platform(self.vm, target).map_or_else(Vec::new, |p| p.listeners.borrow().clone())
    }
}
