//! <https://html.spec.whatwg.org/multipage/nav-history-apis.html#the-window-object>

use crate::animations::{Objects, transition as view_transition};
use crate::cssom::{css, declaration, media, view};
use crate::dom::document::body;
use crate::dom::{events, range};
use crate::embedder::{Dialog, Embedder, Entry, Kind, Made, Past, Policies, Request, State};
use crate::fetch;
use crate::fetch::blob::Owner;
use crate::fetch::streaming;
use crate::html::error;
use crate::html::feed::Input;
use crate::html::loads::Loads;
use crate::html::markup::Markup;
use crate::html::navigable::{self, Navigable, Shape};
use crate::html::overlays::close_watcher::Manager;
use crate::html::refresh::{self, Refresh};
use crate::html::reporting::Reports;
use crate::html::script::{self, AnyParser, ReadyState, Scripts};
use crate::html::session::{self, Coming};
use crate::html::speculation::{self, Speculation};
use crate::html::trusted_types::{self, Types};
use crate::html::user_activation::User;
use crate::html::{canvas, event_source, filled};
use crate::html::{
    console, cross_origin, custom_elements, encoding, handlers, idle, location, messaging, navigation,
    storage, tabs, timers,
};
use crate::html::{permissions, policy};
use crate::performance::Timeline;
use crate::post::Rest;
use crate::service_workers::{self, Reserved, Services};
use crate::webidl::Member::{self, Attr, Get, Method, Secure, Unforgeable};
use crate::webidl::{self, Cx, Held, Interface, Platform, interface, world_of};
use crate::world::{MAX_STOPS, World};
use spook_dom::{Document, Namespace, NodeId};
use spook_encoding::Encoding;
use spook_js::{Flags, HostClass, HostData, JsResult, ObjectId, PropertyKey, Tracer, Value, Vm};
use spook_net::policies::isolation::Opener;
use spook_net::policies::{Feature, Sandbox};
use spook_net::{Mode, Navigated, Place, files};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;
use url::Url;

/// A realm and the document it shows.
pub struct Window {
    pub realm: u32,
    pub global: ObjectId,
    /// What scripts get for it: itself, or a proxy that outlives it.
    pub this: ObjectId,
    pub navigable: Rc<Navigable>,
    pub view: Rc<dyn Embedder>,
    /// Only pages of the same origin may look into it.
    pub origin: url::Origin,
    /// What it may do.
    pub sandbox: Sandbox,
    /// Whether nobody on the network could have changed this or what is around
    /// it: <https://html.spec.whatwg.org/multipage/webappapis.html#secure-context>
    pub is_secure: bool,
    /// Whether everything in its group of windows agreed to be there:
    /// <https://html.spec.whatwg.org/multipage/document-sequences.html#cross-origin-isolation-mode>
    pub is_isolated: bool,
    /// Whether only windows of its own origin are in its agent cluster:
    /// <https://html.spec.whatwg.org/multipage/webappapis.html#is-origin-keyed>
    pub is_keyed: bool,
    /// The address that the document had at first:
    /// <https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-creation-url>
    pub address: Url,
    /// The origins of the documents around it that it may know, from the inside out.
    pub ancestors: Vec<String>,
    pub is_closed: Cell<bool>,
    /// Visible transitions whose listeners can still change autoplay eligibility.
    pub pending_visibility: Cell<usize>,
    /// Since when scripts change its history a lot, and how often they did.
    pub history_calls: Cell<(Option<Instant>, u32)>,
    /// How often its scripts had to be stopped, as they took too long.
    pub stops: Cell<u32>,
    /// Whether it was told that its document goes away.
    pub is_leaving: Cell<bool>,
    /// Whether nobody sees it because its document went away, for good or not.
    is_put_away: Cell<bool>,
    /// Whether it is being asked if it may be left.
    is_asked: Cell<bool>,
    /// See [`session::next_serial`].
    pub serial: u64,
    pub navigation: navigation::Api,
    prototypes: Vec<ObjectId>,
    constructors: Vec<Value>,
    pub platform: Rc<Platform>,
    pub document: Cell<NodeId>,
    /// `window.event`
    pub event: Cell<Value>,
    /// Whether an error is being reported at the moment.
    pub reporting: Cell<bool>,
    pub scripts: Scripts,
    /// Whether a script has asked for `document.fonts`.
    pub watches_fonts: Cell<bool>,
    /// Where the user may go next.
    pub speculation: Speculation,
    pub loads: Loads,
    pub rendering: crate::html::rendering::Rendering,
    pub reports: Reports,
    pub timeline: Timeline,
    pub types: Types,
    pub animations: Objects,
    /// The registry returned by `CSS.highlights`, once requested.
    pub highlights: Cell<Value>,
    pub close_watchers: Manager,
    pub elements: crate::html::custom_elements::Definitions,
    pub autofocus: crate::html::autofocus::Autofocus,
    pub editing: Rc<crate::editing::State>,
    /// Documents and text controls with a selectionchange task in this window.
    pub selection_changes: RefCell<HashSet<NodeId>>,
    pub user: User,
    pub services: Services,
    /// Prototypes of iterators by interface, and others that are made once.
    pub iterators: RefCell<HashMap<u16, ObjectId>>,
    /// The functions of unforgeable members by interface.
    pub unforgeable: RefCell<HashMap<u16, Rc<[webidl::Own]>>>,
    /// What it got for windows of other origins: whose, its name and value.
    pub elsewhere: RefCell<Vec<(ObjectId, &'static str, Value)>>,
    /// The bytes of its requests that may outlive it and have no answer yet.
    pub kept_alive: Cell<usize>,
    /// The view as scripts were last told.
    seen: Cell<Option<ViewState>>,
}

/// The size of the viewport, how far it is scrolled, its pixel ratio, and
/// whether the user prefers dark pages and less movement.
type ViewState = ([f64; 2], [f64; 2], f64, [bool; 5]);

/// Keeps a window that is closed for as long as its functions are used.
struct Kept(Rc<Window>);

impl HostData for Kept {
    fn trace(&self, tracer: &mut Tracer) {
        self.0.trace(tracer);
    }
}

impl Window {
    /// Whether its scripts get no more turns.
    pub fn is_stopped(&self) -> bool {
        self.stops.get() >= MAX_STOPS
    }

    /// Whether its scripts hear that it goes away, or may do so:
    /// <https://html.spec.whatwg.org/multipage/document-lifecycle.html#unload-counter>
    pub fn is_unloading(&self) -> bool {
        self.is_leaving.get() || self.is_asked.get()
    }

    /// <https://html.spec.whatwg.org/multipage/interaction.html#visibility-state>
    pub fn is_hidden(&self) -> bool {
        self.is_put_away.get() || self.view.is_hidden()
    }

    /// Its document goes away, or comes back. It hears of that unless nobody
    /// saw it anyway:
    /// <https://html.spec.whatwg.org/multipage/interaction.html#update-the-visibility-state>
    pub fn put_away(&self, cx: &mut Cx, is_away: bool) {
        if self.is_put_away.replace(is_away) != is_away && !self.view.is_hidden() {
            events::fire_at(cx, self.document.get(), "visibilitychange", true, false);
        }
    }

    /// The time that its scripts have: `performance.now()`.
    pub fn now(&self) -> f64 {
        self.timeline.time_of(Instant::now())
    }

    pub fn prototype(&self, interface: u16) -> ObjectId {
        self.prototypes[interface as usize]
    }

    /// Names what this window's origin stores here, unless it has none.
    pub fn storage_key(&self) -> Option<String> {
        self.view.place().storage_key(&self.origin)
    }

    /// Who the addresses of blobs belong to that scripts here make.
    pub fn owner(&self) -> Owner {
        (self.origin.clone(), self.storage_key())
    }

    /// Says where a request comes from, which decides about cookies.
    pub fn sign(&self, request: &mut Request) {
        // Navigations are about where they lead.
        if request.mode != Mode::Navigate && request.place.is_none() {
            request.place = Some(self.view.place());
        }
        // Service workers can pass on navigations, which are not their own.
        if request.place.is_none() && !request.way.is_passed && self.services.is_inside.get() {
            request.place = Some(self.view.place());
        }
        service_workers::sign(self, request);
    }

    pub fn trace(&self, tracer: &mut Tracer) {
        tracer.object(self.global);
        self.prototypes.iter().for_each(|o| tracer.object(*o));
        self.constructors.iter().for_each(|v| tracer.value(*v));
        tracer.value(self.event.get());
        self.platform.trace(tracer);
        tracer.object(self.navigable.proxy);
        self.elements.trace(tracer);
        self.animations.trace(tracer);
        tracer.value(self.highlights.get());
        self.close_watchers.trace(tracer);
        self.navigation.trace(tracer);
        self.editing.trace(&self.platform.world, tracer);
        self.reports.trace(tracer);
        self.timeline.trace(tracer);
        self.types.trace(tracer);
        self.services.trace(tracer);
        self.loads.trace(tracer);
        self.iterators.borrow().values().for_each(|o| tracer.object(*o));
        self.unforgeable.borrow().values().flat_map(|own| own.iter()).for_each(|own| own.trace(tracer));
        self.elsewhere.borrow().iter().for_each(|(.., v)| tracer.value(*v));
        let world = &self.platform.world;
        world.watchers.trace_queries(self.realm, tracer);
        let waiting = [vec![self.document.get()], self.scripts.nodes(), self.loads.nodes()].concat();
        waiting.into_iter().for_each(|node| world.trace_tree(node, tracer));
    }

    /// Whether scripts may run in here.
    pub fn scripts_run(&self) -> bool {
        self.sandbox.allows(Sandbox::SCRIPTS)
    }

    fn view_state(&self) -> ViewState {
        (self.view.viewport(), self.view.scroll(), self.view.device_pixel_ratio(), self.view.preferences())
    }

    pub fn has_view_changed(&self) -> bool {
        let now = self.view_state();
        match self.seen.get() {
            Some(known) => known != now || self.view.has_scrolled(),
            None => {
                self.seen.set(Some(now));
                false
            }
        }
    }

    /// Gives a window that a script opened the size that it asked for.
    pub fn take_shape(&self, shape: Shape) {
        if shape.size.iter().any(Option::is_some) {
            let usual = self.view.viewport();
            self.view.resize([0, 1].map(|axis| shape.size[axis].unwrap_or(usual[axis])));
        }
    }

    /// Tells the page about its size, even if that stays the same.
    pub fn expect_resize(&self) {
        let (_, scroll, scale, preferences) = self.view_state();
        self.seen.set(Some(([0.0; 2], scroll, scale, preferences)));
    }

    /// Changes count from now on, if not before.
    pub fn watch_view(&self) {
        if self.seen.get().is_none() {
            self.seen.set(Some(self.view_state()));
        }
    }

    /// Whether the view was resized and scrolled since this was last asked, and
    /// whether pictures may be chosen differently.
    pub fn take_view_change(&self) -> (bool, bool, bool) {
        let now = self.view_state();
        let before = self.seen.replace(Some(now)).unwrap_or(now);
        let is_other = (before.0, before.2, before.3) != (now.0, now.2, now.3);
        ((before.0, before.2) != (now.0, now.2), before.1 != now.1, is_other)
    }
}

/// What is known about a document besides its nodes.
pub struct DocumentInfo {
    /// The realm of the window that shows it.
    pub realm: Cell<Option<u32>>,
    /// The realm that its nodes are made in, even after that window is gone.
    pub home: Cell<Option<u32>>,
    /// When it had loaded, in milliseconds.
    pub loaded: Cell<f64>,
    pub url: RefCell<Url>,
    /// Who it acts for when it has no address of its own.
    pub creator: RefCell<Option<Url>>,
    /// What addresses in it are relative to in that case.
    pub base: RefCell<Option<Url>>,
    pub referrer: RefCell<String>,
    pub policies: RefCell<Arc<Policies>>,
    pub encoding: Cell<Encoding>,
    pub content_type: RefCell<String>,
    /// What the server said about that, if it did.
    pub last_modified: RefCell<Option<String>>,
    pub ready: Cell<ReadyState>,
    /// What `document.write` adds to while no window shows the document.
    pub stream: RefCell<Option<Box<spook_html::Parser>>>,
    pub refresh: RefCell<Refresh>,
    /// The native field representing the document selection, if any.
    pub field_selection: RefCell<Option<range::FieldSelection>>,
    /// What a script stored with the current history entry.
    pub state: RefCell<Option<State>>,
}

impl Default for DocumentInfo {
    fn default() -> Self {
        Self {
            loaded: Cell::new(0.0),
            realm: Cell::new(None),
            home: Cell::new(None),
            url: RefCell::new(Url::parse("about:blank").expect("this is a valid address")),
            creator: RefCell::default(),
            base: RefCell::default(),
            referrer: RefCell::default(),
            policies: RefCell::default(),
            encoding: Cell::default(),
            content_type: RefCell::new("text/html".to_owned()),
            last_modified: RefCell::default(),
            ready: Cell::default(),
            stream: RefCell::default(),
            refresh: RefCell::default(),
            field_selection: RefCell::default(),
            state: RefCell::default(),
        }
    }
}

impl DocumentInfo {
    fn belong_to(&self, world: &World, realm: u32) {
        self.realm.set(Some(realm));
        world.set_home(self, realm);
    }

    pub fn policies(&self) -> Arc<Policies> {
        self.policies.borrow().clone()
    }

    /// The address that requests of this document come from.
    pub fn client(&self) -> Url {
        self.creator.borrow().as_ref().unwrap_or(&self.url.borrow()).clone()
    }

    /// <https://html.spec.whatwg.org/multipage/urls-and-fetching.html#fallback-base-url>
    pub fn fallback_base(&self) -> Url {
        self.base.borrow().as_ref().unwrap_or(&self.url.borrow()).clone()
    }

    /// Takes over what a copy or a new document gets from another one.
    pub fn copy(&self, from: &Self) {
        *self.url.borrow_mut() = from.url.borrow().clone();
        *self.creator.borrow_mut() = from.creator.borrow().clone();
        *self.base.borrow_mut() = from.base.borrow().clone();
        *self.policies.borrow_mut() = from.policies();
        self.encoding.set(from.encoding.get());
        *self.content_type.borrow_mut() = from.content_type.borrow().clone();
        self.ready.set(from.ready.get());
    }
}

/// Where a document came from.
#[derive(Clone, Debug)]
pub struct Origin {
    pub url: Url,
    pub referrer: String,
    pub content_type: String,
    pub encoding: Encoding,
    pub last_modified: Option<String>,
    /// What a header says about going elsewhere.
    pub refresh: Option<String>,
    /// Where a header says that rules are for what to load ahead.
    pub speculation: Option<String>,
    /// The language that a header names.
    pub language: Option<String>,
    /// See [`crate::next_serial`].
    pub serial: u64,
    pub coming: Coming,
    pub policies: Arc<Policies>,
    /// What service workers know it as already.
    pub client: Option<Arc<Reserved>>,
    /// How it was loaded, if it was.
    pub load: Option<Box<Navigated>>,
}

/// Makes the window for the world's main document. With markup, it is parsed
/// into the document as `World::run` is called; without, the document is
/// complete already.
pub fn open(vm: &mut Vm, world: &Rc<World>, origin: Origin, input: Input) {
    let document = world.document.borrow().root();
    let is_xml = files::is_xml(&origin.content_type);
    let needs_doctype = Markup::needs_doctype(&origin.content_type, &origin.url);
    vm.task(|vm| {
        let name = world.embedder.own_tab().map(|tab| tab.name()).unwrap_or_default();
        let opener = world.embedder.known_tabs().0.map(|spot| tabs::navigable(vm, world, &spot));
        let navigable = Navigable::new(vm, None, None, opener, name);
        world.navigables.borrow_mut().push(navigable.clone());
        let window = {
            let sandbox = Sandbox::OPEN;
            let slot = Slot { navigable: &navigable, document, creator: None, sandbox, old: None };
            create(&mut Cx::new(vm, world), slot, origin)
        };
        let (text, feed) = match input {
            Input::None => return world.info(document).ready.set(ReadyState::Complete),
            Input::Whole(text) => (text, None),
            Input::Arriving(feed) => (String::new(), Some(feed)),
        };
        let parser = if is_xml {
            AnyParser::Xml(Box::new(spook_html::XmlParser::new(&text, document)))
        } else {
            let scripting = window.scripts_run();
            let options = spook_html::Options { shadow_roots: true, scripting };
            let mut parser = spook_html::Parser::new(&text, document, options);
            if feed.is_some() {
                parser.keep_open();
            }
            if !needs_doctype {
                parser.needs_no_doctype();
            }
            // Whoever loaded the page has looked at it on the way.
            parser.set_known();
            AnyParser::Html(Box::new(parser))
        };
        window.scripts.feed.replace(feed);
        script::start(world, &window, parser);
    });
}

/// What a worker is among others.
pub struct Standing {
    pub origin: url::Origin,
    pub is_secure: bool,
    pub is_isolated: bool,
    /// Whether only windows of its own origin are in its agent cluster:
    /// <https://html.spec.whatwg.org/multipage/webappapis.html#is-origin-keyed>
    pub is_keyed: bool,
    /// What service workers know it as already.
    pub reserved: Option<Arc<Reserved>>,
}

/// Makes what stands for the window in a worker, with an empty document that
/// nothing shows.
pub fn open_for_worker(
    cx: &mut Cx,
    name: String,
    url: Url,
    client: Url,
    policies: Arc<Policies>,
    standing: Standing,
) -> Rc<Window> {
    let Standing { origin, is_secure, is_isolated, is_keyed, reserved } = standing;
    let world = cx.world.clone();
    let document = world.document.borrow().root();
    let navigable = Navigable::new(cx.vm, None, None, None, name);
    world.navigables.borrow_mut().push(navigable.clone());
    let info = world.info(document);
    *info.url.borrow_mut() = url;
    *info.creator.borrow_mut() = Some(client.clone());
    *info.policies.borrow_mut() = policies;
    info.belong_to(&world, cx.vm.current_realm());
    info.ready.set(ReadyState::Complete);
    let view = world.embedder.clone();
    let sandbox = Sandbox::OPEN;
    let parts = Parts {
        navigable: &navigable,
        document,
        view,
        origin,
        sandbox,
        is_secure,
        is_isolated,
        is_keyed,
        address: client,
        reserved,
        ancestors: Vec::new(),
        serial: session::next_serial(),
    };
    let window = install(cx.vm, &world, parts, true);
    *navigable.window.borrow_mut() = Rc::downgrade(&window);
    window
}

/// Where a new window goes.
pub struct Slot<'a> {
    pub navigable: &'a Rc<Navigable>,
    pub document: NodeId,
    /// The window that a document without an address of its own belongs to.
    pub creator: Option<&'a Rc<Window>>,
    /// What others allow its content to do.
    pub sandbox: Sandbox,
    /// The window that was there, and whether it only had its first document.
    pub old: Option<(Rc<Window>, bool)>,
}

/// Makes the window that shows a document. The first one is that of the page.
pub fn create(cx: &mut Cx, slot: Slot, mut origin: Origin) -> Rc<Window> {
    let Slot { navigable, document, creator, sandbox, old } = slot;
    let world = cx.world.clone();
    let info = world.info(document);
    let sandbox = sandbox.and(origin.policies.sandbox());
    let is_own = sandbox.allows(Sandbox::SAME_ORIGIN);
    let known = origin.coming.made.take();
    let made = creator.map(|creator| {
        known.clone().unwrap_or_else(|| {
            let from = creator.document.get();
            let (client, base) = (world.info(from).client(), world.base_url(from));
            let policies = origin.policies.inherit();
            Rc::new(Made { origin: creator.origin.clone(), client, base, policies })
        })
    });
    let who = match &made {
        Some(made) if is_own => made.origin.clone(),
        _ if is_own => origin.url.origin(),
        _ => url::Origin::new_opaque(),
    };
    if let Some(made) = &made {
        *info.creator.borrow_mut() = Some(made.client.clone());
        *info.base.borrow_mut() = Some(made.base.clone());
    }
    origin.coming.made = match origin.url.scheme() {
        "about" => made.clone(),
        // Only the policies of these are those of another document.
        "data" => known.or_else(|| {
            let (client, base, policies) =
                (origin.url.clone(), origin.url.clone(), origin.policies.inherit());
            Some(Rc::new(Made { origin: who.clone(), client, base, policies }))
        }),
        _ => None,
    };
    if !is_own {
        *info.creator.borrow_mut() = Url::parse("data:,").ok();
    }
    info.policies.borrow_mut().clone_from(&origin.policies);
    info.policies().set_address(&origin.url);
    let address = made.as_ref().map_or(&origin.url, |made| &made.client).clone();
    let name = origin.url.to_string();
    *info.url.borrow_mut() = origin.url;
    let is_first = world.windows.borrow().is_empty();
    let view = if is_first {
        world.embedder.clone()
    } else {
        let around = navigable.parent.as_ref().and_then(|n| n.window()).map(|w| w.view.clone());
        let url = info.client();
        let place = around.as_ref().map_or_else(|| Place::top(&url), |around| around.place().inside(&url));
        let around = around.unwrap_or_else(|| world.embedder.clone());
        around.open_view(document, &url, origin.encoding, navigable.container, place, origin.policies)
    };
    view.act_for(&info.client(), &info.fallback_base());
    *info.referrer.borrow_mut() = origin.referrer;
    info.encoding.set(origin.encoding);
    *info.content_type.borrow_mut() = origin.content_type;
    if let Some(language) = origin.language {
        world.document.borrow_mut().set_default_language(document, &language);
    }
    *info.last_modified.borrow_mut() = origin.last_modified;
    let around = match &navigable.parent {
        Some(parent) => parent.window(),
        // Those who open a window decide what is in it.
        None => creator.cloned(),
    };
    let is_secure = spook_net::policies::is_trustworthy(&address)
        && around.as_ref().is_none_or(|around| around.is_secure);
    let is_isolated = match &around {
        Some(around) => around.is_isolated,
        None => info.policies().opener() == Opener::SameOriginPlusCoep,
    };
    permissions::enter(cx, &info.policies(), Some(&who), navigable.container, around.as_ref());
    if !is_secure {
        info.policies().trust_all();
    }
    view.use_blobs(world.blob_loader((who.clone(), view.place().storage_key(&who))));
    let ancestors = location::ancestors(cx, navigable, &who);
    // The first document of an origin decides for all.
    let is_keyed = !who.is_tuple() || {
        let mut known = world.keyed.borrow_mut();
        *known.entry(who.clone()).or_insert_with(|| is_secure && info.policies().wants_own_agents())
    };
    let parts = Parts {
        navigable,
        document,
        view,
        origin: who,
        sandbox,
        is_secure,
        is_isolated,
        is_keyed,
        address,
        reserved: origin.client,
        ancestors,
        serial: origin.serial,
    };
    // Scripts may have prepared the global object of an empty window for what
    // comes next: <https://html.spec.whatwg.org/multipage/document-lifecycle.html#initialise-the-document-object>
    let kept = old.as_ref().filter(|(old, is_initial)| *is_initial && parts.fits(old)).map(|(old, _)| old);
    let window = if let Some(old) = kept {
        info.belong_to(&world, old.realm);
        cx.vm.in_realm(old.realm, |vm| replace(vm, &world, parts, old))
    } else {
        if let Some((old, _)) = &old {
            world.close_realm(cx.vm, old);
        }
        let realm = if is_first { cx.vm.current_realm() } else { cx.vm.create_realm() };
        info.belong_to(&world, realm);
        let window = cx.vm.in_realm(realm, |vm| install(vm, &world, parts, is_first));
        cx.in_realm(realm, hide_memory);
        window
    };
    window.take_shape(navigable.shape.get());
    window.timeline.began(name, origin.load);
    *navigable.window.borrow_mut() = Rc::downgrade(&window);
    let was_blank = old.as_ref().is_some_and(|(_, is_initial)| *is_initial);
    session::enter(cx, &window, origin.coming, was_blank);
    if kept.is_some() {
        navigation::taken_over(cx, &window);
    }
    if let Some(refresh) = origin.refresh {
        refresh::plan(cx, document, &refresh);
    }
    if let Some(list) = origin.speculation {
        speculation::fetch(cx, &window, &list);
    }
    window
}

struct Parts<'a> {
    navigable: &'a Rc<Navigable>,
    document: NodeId,
    view: Rc<dyn Embedder>,
    origin: url::Origin,
    sandbox: Sandbox,
    is_secure: bool,
    is_isolated: bool,
    is_keyed: bool,
    address: Url,
    reserved: Option<Arc<Reserved>>,
    ancestors: Vec<String>,
    serial: u64,
}

impl Parts<'_> {
    /// Whether these may have the global object of another window.
    fn fits(&self, old: &Window) -> bool {
        self.origin == old.origin
            && self.sandbox == old.sandbox
            && (self.is_secure, self.is_isolated) == (old.is_secure, old.is_isolated)
    }
}

/// What a window has in its realm.
struct Inside {
    global: ObjectId,
    this: ObjectId,
    prototypes: Vec<ObjectId>,
    constructors: Vec<Value>,
    platform: Rc<Platform>,
    iterators: HashMap<u16, ObjectId>,
}

/// Puts a window in the place of another, whose global object it keeps.
fn replace(vm: &mut Vm, world: &Rc<World>, parts: Parts, old: &Window) -> Rc<Window> {
    // These are about the document.
    location::forget_ancestors(vm, world, old);
    old.platform.cache.retain(|(name, _)| {
        !matches!(*name, "activation" | "activeViewTransition" | "customElements" | "history" | "status")
    });
    let inside = Inside {
        global: old.global,
        this: old.this,
        prototypes: old.prototypes.clone(),
        constructors: old.constructors.clone(),
        platform: old.platform.clone(),
        iterators: old.iterators.borrow().clone(),
    };
    enter(vm, world, parts, inside)
}

fn install(vm: &mut Vm, world: &Rc<World>, parts: Parts, is_first: bool) -> Rc<Window> {
    let global = vm.global();
    let this = if is_first { global } else { parts.navigable.proxy };
    if !is_first {
        vm.set_global_this(this);
    }
    let (prototypes, constructors) = world.install(vm, parts.is_secure);
    let id = world.interface_id(world.scope);
    let prototype = prototypes[id as usize];
    if !world.is_worker() {
        // Elements with names are found between the two.
        let named =
            vm.new_host_object(Some(Rc::new(Named(vm.current_realm()))), 0, None, vm.prototype(prototype));
        let tag = vm.new_string("WindowProperties");
        let key = vm.symbol_to_string_tag();
        vm.define_value(named, key, tag, Flags::CONFIGURABLE);
        vm.set_prototype(prototype, Some(named));
        vm.set_global_class(Rc::new(Numbered(vm.current_realm())));
    }
    vm.set_prototype(global, Some(prototype));
    // <https://webidl.spec.whatwg.org/#platform-object-setprototypeof>
    vm.settle_prototypes(global);
    if !world.is_worker() {
        // <https://html.spec.whatwg.org/multipage/nav-history-apis.html#windowproxy-preventextensions>
        vm.keep_extensible();
    }
    let platform = Platform {
        world: world.clone(),
        realm: vm.current_realm(),
        interface: id,
        node: None,
        listeners: Held::default(),
        cache: Held::default(),
        state: Rc::new(()),
    };
    let platform = Rc::new(platform);
    let inside = Inside { global, this, prototypes, constructors, platform, iterators: HashMap::new() };
    let window = enter(vm, world, parts, inside);
    vm.set_code_guard(policy::guard_code);
    console::install(vm, world);
    if !world.is_worklet() {
        css::install(vm, !world.is_worker());
    }
    window
}

/// Makes the window of the current realm.
fn enter(vm: &mut Vm, world: &Rc<World>, parts: Parts, inside: Inside) -> Rc<Window> {
    let realm = vm.current_realm();
    let window = Rc::new(Window {
        realm,
        global: inside.global,
        this: inside.this,
        navigable: parts.navigable.clone(),
        view: parts.view,
        origin: parts.origin,
        sandbox: parts.sandbox,
        is_secure: parts.is_secure,
        is_isolated: parts.is_isolated,
        is_keyed: parts.is_keyed,
        address: parts.address,
        ancestors: parts.ancestors,
        is_closed: Cell::new(false),
        pending_visibility: Cell::new(0),
        history_calls: Cell::default(),
        stops: Cell::new(0),
        is_leaving: Cell::new(false),
        is_put_away: Cell::new(false),
        is_asked: Cell::new(false),
        serial: parts.serial,
        navigation: navigation::Api::default(),
        animations: Objects::default(),
        highlights: Cell::default(),
        close_watchers: Manager::default(),
        elements: Default::default(),
        autofocus: Default::default(),
        editing: Rc::default(),
        selection_changes: RefCell::default(),
        types: Types::default(),
        user: User::default(),
        services: Services::default(),
        prototypes: inside.prototypes,
        constructors: inside.constructors,
        platform: inside.platform,
        document: Cell::new(parts.document),
        event: Cell::new(Value::Undefined),
        reporting: Cell::new(false),
        scripts: Scripts::default(),
        watches_fonts: Cell::new(false),
        speculation: Speculation::default(),
        loads: Loads::default(),
        rendering: Default::default(),
        timeline: Timeline::default(),
        reports: Reports::default(),
        iterators: RefCell::new(inside.iterators),
        unforgeable: RefCell::default(),
        elsewhere: RefCell::default(),
        kept_alive: Cell::default(),
        seen: Cell::new(None),
    });
    let mut windows = world.windows.borrow_mut();
    if windows.len() <= realm as usize {
        windows.resize(realm as usize + 1, None);
    }
    windows[realm as usize] = Some(window.clone());
    drop(windows);
    vm.set_realm_data(Rc::new(Kept(window.clone())));
    service_workers::enter(world, &window, parts.reserved.as_deref());
    window
}

/// The page went back or forward to an entry of the same document, which may be
/// about something in it.
pub fn traversed(vm: &mut Vm, world: &Rc<World>, past: Past) {
    world.task(vm, |cx| session::traversed(cx, past, false));
}

/// Refresh the cached window's entry list before its pageshow listeners run.
pub fn reactivated(vm: &mut Vm, world: &Rc<World>, past: Past) {
    world.task(vm, |cx| session::traversed(cx, past, true));
}

/// The host knows the range of joint steps, including those omitted from Past.
pub fn reactivated_with_bounds(vm: &mut Vm, world: &Rc<World>, past: Past, first: u64, last: u64) {
    world.task(vm, |cx| {
        session::restore_children(cx, first, last);
        session::traversed(cx, past, true);
    });
}

/// Whether the page lets itself be taken to one of its entries.
pub fn may_traverse(vm: &mut Vm, world: &Rc<World>, entry: &Entry) -> bool {
    world.task(vm, |cx| session::may_traverse(cx, entry))
}

/// The page does not go to a step after all.
pub fn traversal_refused(vm: &mut Vm, world: &Rc<World>, step: u64) {
    let main = world.main();
    world.task(vm, |cx| session::refused(cx, &main, step));
}

/// The document is left for one at an address, or for what it may not know. It
/// may come back as it was. There is no view transition to an address that the
/// user typed.
pub fn left(vm: &mut Vm, world: &Rc<World>, to: Option<(Url, Kind)>, is_typed: bool) {
    world.task(vm, |cx| {
        let window = cx.window();
        let to = to.filter(|(url, _)| url.origin() == window.origin);
        navigation::swap(cx, &window, to, is_typed);
        page_transition(cx, false);
        cx.in_realm(window.realm, |cx| view_transition::left(cx, &window));
    });
}

/// Tells a window that it goes away, or may do so. Until it knows, nothing here
/// can open windows.
pub(crate) fn telling<T>(cx: &mut Cx, window: &Window, tell: impl FnOnce(&mut Cx) -> T) -> T {
    cx.world.leaving.update(|count| count + 1);
    let result = cx.in_realm(window.realm, tell);
    cx.world.leaving.update(|count| count - 1);
    result
}

/// Tells the page and all of its frames.
pub(crate) fn page_transition(cx: &mut Cx, is_shown: bool) {
    let kind = if is_shown { "pageshow" } else { "pagehide" };
    let windows = windows_in(cx, &cx.world.main());
    for window in &windows {
        window.is_leaving.set(!is_shown);
        if is_shown {
            window.rendering.returned();
        }
    }
    for window in &windows {
        // Nobody has seen the first document of a frame.
        if window.is_closed.get() || window.navigable.is_initial.get() && !window.navigable.is_top() {
            continue;
        }
        let tell = |cx: &mut Cx| {
            if is_shown {
                window.put_away(cx, false);
            }
            let values = [("persisted", Value::TRUE)];
            let event = events::create(cx, "PageTransitionEvent", kind, [true, true, false], &values);
            events::dispatch_as(cx, window.this.into(), event, true);
            if !is_shown {
                window.put_away(cx, true);
            }
        };
        if is_shown { cx.in_realm(window.realm, tell) } else { telling(cx, window, tell) }
    }
    // They may come back.
    windows.iter().for_each(|window| window.is_leaving.set(false));
}

/// Tells a document that it is about to be seen:
/// <https://html.spec.whatwg.org/multipage/browsing-the-web.html#reveal>
pub fn reveal(vm: &mut Vm, world: &Rc<World>, window: &Rc<Window>) {
    let captured = window.view.take_captured();
    let has_transition = captured.is_some();
    if !has_transition && !listens(&Cx::new(vm, world), window, "pagereveal") {
        return;
    }
    world.run_for(vm, Some(&Rc::downgrade(window)), &[], |cx| {
        let window = cx.window();
        let transition = captured.and_then(|captured| view_transition::arrive(cx, &window, captured));
        let transition = transition.unwrap_or(Value::Null);
        cx.hold(&[transition]);
        if listens(cx, &window, "pagereveal") {
            let fields = [("viewTransition", transition)];
            let event = events::create(cx, "PageRevealEvent", "pagereveal", [false; 3], &fields);
            events::dispatch_as(cx, window.this.into(), event, true);
        }
    });
    // Promises that were settled until then come first.
    if has_transition {
        world.run_for(vm, Some(&Rc::downgrade(window)), &[], view_transition::activate);
    }
}

/// Tells a page and its frames that it is about to be printed, or was:
/// <https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#printing-steps>
pub fn printing(vm: &mut Vm, world: &Rc<World>, is_over: bool) {
    let kind = if is_over { "afterprint" } else { "beforeprint" };
    for window in world.open_windows() {
        world.task(vm, |cx| {
            cx.in_realm(window.realm, |cx| {
                let event = crate::dom::events::create(cx, "Event", kind, [false; 3], &[]);
                crate::dom::events::dispatch_as(cx, window.this.into(), event, true);
            });
        });
    }
}

/// Shows a dialog, unless the window may not do that:
/// <https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#cannot-show-simple-dialogs>
fn ask(cx: &Cx, dialog: &Dialog) -> Option<String> {
    let window = cx.window();
    // Others in frames would look as if the page itself was asking.
    let is_own = cx.world.open_windows().first().is_some_and(|top| top.origin == window.origin);
    if is_own && window.sandbox.allows(Sandbox::MODALS) { cx.world.ask(dialog) } else { None }
}

/// Whether the user did something with a window that wants to know before it is
/// left, so that it may have something to say.
pub fn may_object(vm: &mut Vm, world: &Rc<World>) -> bool {
    let cx = Cx::new(vm, world);
    world.open_windows().iter().any(|window| window.user.has_been_active() && wants_to_know(&cx, window))
}

/// Whether something would be lost if a page that nobody looks at was loaded again later:
/// what somebody filled in, connections, or anything that plays or records.
pub fn has_to_stay(vm: &mut Vm, world: &Rc<World>) -> bool {
    let plays = world.players.all().iter().any(|(_, media)| !media.is_paused.get());
    let is_connected = !world.sockets.is_empty()
        || !world.sources.is_empty()
        || !world.pending.borrow().is_empty()
        || world.peers.are_open();
    // Nobody knows what workers do.
    let works = !world.workers.borrow().is_empty() || world.audio.rest() != Rest::Forever;
    if plays || is_connected || works || world.tracks.has_recorded.get() {
        return true;
    }
    let is_touched = {
        let document = world.document.borrow();
        world.documents.borrow().keys().any(|root| filled::is_touched(&document, *root))
    };
    let cx = Cx::new(vm, world);
    is_touched || world.open_windows().iter().any(|window| wants_to_know(&cx, window))
}

fn wants_to_know(cx: &Cx, window: &Window) -> bool {
    listens(cx, window, "beforeunload")
}

pub fn listens(cx: &Cx, window: &Window, kind: &str) -> bool {
    cx.listeners(window.this.into()).iter().any(|listener| *listener.kind == *kind)
}

/// The windows of a frame or page and of all that is in it, from the outside.
fn windows_in(cx: &Cx, navigable: &Rc<Navigable>) -> Vec<Rc<Window>> {
    let mut inside: Vec<_> = {
        let all = cx.world.navigables.borrow();
        let is_inside = |other: &&Rc<Navigable>| {
            Rc::ptr_eq(other, navigable) || other.around().any(|around| Rc::ptr_eq(&around, navigable))
        };
        all.iter().filter(is_inside).cloned().collect()
    };
    inside.sort_by_key(|navigable| navigable.around().count());
    inside.iter().filter_map(|navigable| navigable.window()).collect()
}

/// Tells a window that it may be left. Returns whether that has to wait for
/// the user, who only decides about windows that they used.
fn object(cx: &mut Cx, window: &Rc<Window>) -> bool {
    if window.is_closed.get() || !wants_to_know(cx, window) {
        return false;
    }
    telling(cx, window, |cx| {
        let cancelable = [false, true, false];
        let event = events::create(cx, "BeforeUnloadEvent", "beforeunload", cancelable, &[]);
        let goes_on = events::dispatch_as(cx, window.this.into(), event, true);
        let answer = cx.state_of::<events::Event>(event).map(|event| event.field("returnValue"));
        let answer = answer.filter(|text| *text != Value::Null);
        let has_text = answer.is_some_and(|text| cx.text(text).is_ok_and(|text| !text.is_empty()));
        (!goes_on || has_text) && window.user.has_been_active()
    })
}

/// Whether a frame or an opened window, with all that is in it, can go away.
/// The user is asked if that loses something.
pub fn may_leave(cx: &mut Cx, navigable: &Rc<Navigable>) -> bool {
    let windows = windows_in(cx, navigable);
    windows.iter().for_each(|window| window.is_asked.set(true));
    let mut needs_answer = false;
    for window in &windows {
        needs_answer |= object(cx, window) && window.sandbox.allows(Sandbox::MODALS);
    }
    windows.iter().for_each(|window| window.is_asked.set(false));
    !needs_answer || cx.world.ask(&Dialog::Leave).is_some()
}

/// Asks the windows of a page whether leaving it now loses something:
/// <https://html.spec.whatwg.org/multipage/document-lifecycle.html#checking-if-unloading-is-canceled>
pub fn objects(vm: &mut Vm, world: &Rc<World>) -> bool {
    let windows = world.open_windows();
    let listens = |cx: &Cx| windows.iter().any(|window| wants_to_know(cx, window));
    if !listens(&Cx::new(vm, world)) {
        return false;
    }
    windows.iter().for_each(|window| window.is_asked.set(true));
    let mut any = false;
    for window in &windows {
        any |= world.task(vm, |cx| object(cx, window));
    }
    windows.iter().for_each(|window| window.is_asked.set(false));
    any
}

/// Whether a window has an element as a property of this name. Attributes in a
/// namespace do not count.
fn is_named(document: &Document, node: NodeId, name: &str) -> bool {
    document.element(node).is_some_and(|element| {
        let has = |key: &str| {
            let mut all = element.attributes.iter();
            all.any(|attribute| {
                attribute.namespace.is_none() && attribute.name == key && attribute.value == name
            })
        };
        let can_have_name = element.namespace == Namespace::Html
            && matches!(element.name.as_str(), "embed" | "form" | "img" | "object");
        has("id") || (can_have_name && has("name"))
    })
}

/// `window[0]`, the frames in a window by number:
/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#windowproxy-getownproperty>
struct Numbered(u32);

impl Numbered {
    fn frames(&self, vm: &mut Vm) -> Vec<Rc<Navigable>> {
        // Scripts of other windows ask too.
        let world = world_of(vm);
        let found = world.and_then(|world| Some(world.listed_children(&world.window_in(self.0)?.navigable)));
        found.unwrap_or_default()
    }
}

impl HostClass for Numbered {
    fn only_indexes(&self) -> bool {
        true
    }

    fn get(&self, vm: &mut Vm, _: ObjectId, key: PropertyKey) -> JsResult<Option<(Value, Flags)>> {
        let PropertyKey::Index(index) = key else { return Ok(None) };
        let Some(child) = self.frames(vm).get(index as usize).cloned() else { return Ok(None) };
        let Some(world) = world_of(vm) else { return Ok(None) };
        let flags = Flags::ENUMERABLE.with(Flags::CONFIGURABLE, true);
        Ok(Some((child.value(&Cx::new(vm, &world)), flags)))
    }

    fn set(&self, _: &mut Vm, _: ObjectId, key: PropertyKey, _: Value) -> JsResult<Option<bool>> {
        Ok(matches!(key, PropertyKey::Index(_)).then_some(false))
    }

    fn delete(&self, vm: &mut Vm, _: ObjectId, key: PropertyKey) -> JsResult<Option<bool>> {
        let PropertyKey::Index(index) = key else { return Ok(None) };
        Ok(Some(index as usize >= self.frames(vm).len()))
    }

    fn keys(&self, vm: &mut Vm, _: ObjectId) -> JsResult<Vec<PropertyKey>> {
        Ok((0..self.frames(vm).len() as u32).map(PropertyKey::Index).collect())
    }
}

/// `window.name` for elements:
/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#named-access-on-the-window-object>
struct Named(u32);

impl HostClass for Named {
    fn get(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey) -> JsResult<Option<(Value, Flags)>> {
        let Some(world) = world_of(vm).filter(|_| !vm.is_symbol(key)) else { return Ok(None) };
        // Scripts of other windows ask too.
        let Some(window) = world.window_in(self.0) else { return Ok(None) };
        let name = vm.key_name(key).to_string();
        let child = navigable::child(&Cx::new(vm, &world), &window.navigable, &name);
        let root = window.document.get();
        let (child, found) = {
            let Ok(document) = world.document.try_borrow() else { return Ok(None) };
            // The page inside may have chosen the name. If it is of another
            // origin, it must not decide what scripts out here find.
            let is_safe = |child: &Rc<Navigable>| {
                child.window().is_some_and(|inner| inner.origin == window.origin)
                    || child.container.and_then(|node| document.element(node)?.attr("name"))
                        == Some(name.as_str())
            };
            let child = child.filter(is_safe);
            // Pages often ask for what is not there, so this has to be fast.
            let found: Vec<NodeId> = match &child {
                Some(_) => Vec::new(),
                None => {
                    let named = document.elements_named(root, &name);
                    named.into_iter().filter(|node| is_named(&document, *node, &name)).collect()
                }
            };
            (child, found)
        };
        if name.is_empty() || (child.is_none() && found.is_empty()) {
            return Ok(None);
        }
        // What all windows have comes first, whatever has its name.
        if let Some(parent) = vm.prototype(object)
            && vm.has_property(parent, key)?
        {
            return Ok(None);
        }
        if let Some(child) = child {
            return Ok(Some((child.value(&Cx::new(vm, &world)), Flags::HIDDEN)));
        }
        let value = Cx::new(vm, &world).in_realm(self.0, |cx| match found[..] {
            [one] => cx.wrap(one),
            _ => crate::dom::collection::live(cx, "HTMLCollection", root, false, move |document, node| {
                is_named(document, node, &name)
            }),
        })?;
        Ok(Some((value, Flags::HIDDEN)))
    }
}

/// An attribute that scripts may replace with a value of their own.
macro_rules! replaceable {
    ($name:literal, $get:expr) => {
        Attr($name, $get, |cx| replace_attribute(cx, $name))
    };
}

/// <https://webidl.spec.whatwg.org/#Replaceable>
fn replace_attribute(cx: &mut Cx, name: &str) -> JsResult {
    let (global, key, value) = (cx.vm.global(), cx.vm.key(name), cx.arg(0));
    cx.vm.create_property_or_throw(global, key, value)?;
    Ok(Value::Undefined)
}

fn this_window(cx: &mut Cx) -> JsResult {
    Ok(cx.vm.global_this().into())
}

fn document(cx: &Cx) -> NodeId {
    cx.window().document.get()
}

fn page_offset(cx: &mut Cx, axis: usize) -> JsResult {
    Ok(cx.view().settled_scroll()[axis].into())
}

fn view_size(cx: &mut Cx, axis: usize) -> JsResult {
    Ok(cx.view().viewport()[axis].into())
}

fn screen_place(cx: &mut Cx, axis: usize) -> JsResult {
    Ok(cx.window().navigable.top().shape.get().place[axis].into())
}

/// Whether scripts may do what is only safe among those who agreed to it:
/// <https://html.spec.whatwg.org/multipage/webappapis.html#concept-settings-object-cross-origin-isolated-capability>
pub fn is_isolated(cx: &Cx) -> bool {
    // Shared workers have nobody around them who could agree.
    let is_alone = cx.world.inside().is_some_and(|inside| inside.is_shared);
    let is_isolated = if is_alone { cx.policies().embedder().is_strict() } else { cx.window().is_isolated };
    is_isolated && cx.policies().permits(Feature::ISOLATION, None)
}

/// Whether the running script shares its agent cluster with no other origin.
pub fn is_keyed(cx: &Cx) -> bool {
    cx.window().is_keyed || is_isolated(cx)
}

/// Scripts that may not share memory do not get to see how to make it. A
/// thread that counts in there would be a clock that is good enough to find out
/// what the processor did for others.
pub fn hide_memory(cx: &mut Cx) {
    if !is_isolated(cx) {
        let (global, key) = (cx.vm.global(), cx.vm.key("SharedArrayBuffer"));
        _ = cx.vm.delete(global, key);
    }
}

/// What windows and workers have in common:
/// <https://html.spec.whatwg.org/multipage/webappapis.html#windoworworkerglobalscope>
pub const SHARED: &[Member] = &[
    replaceable!("performance", crate::performance::own),
    replaceable!("scheduler", crate::html::scheduler::own),
    Get("crypto", |cx| cx.cached("crypto", |cx| cx.create("Crypto", ()))),
    Get("indexedDB", crate::indexed_db::factory),
    Secure(&Get("caches", crate::caches::storage)),
    replaceable!("origin", |cx| {
        let origin = cx.window().origin.ascii_serialization();
        cx.new_string(&origin)
    }),
    Get("isSecureContext", |cx| Ok(cx.window().is_secure.into())),
    Get("trustedTypes", trusted_types::factory),
    Get("crossOriginIsolated", |cx| Ok(is_isolated(cx).into())),
    Get("crossOriginEmbedderPolicy", |cx| {
        let policy = cx.policies().embedder();
        cx.new_string(policy.name())
    }),
    Method("setTimeout", 1, timers::set_timeout),
    Method("setInterval", 1, timers::set_interval),
    Method("clearTimeout", 0, timers::clear),
    Method("clearInterval", 0, timers::clear),
    Method("queueMicrotask", 1, |cx| {
        let callback = cx.function(0)?;
        let run = cx.vm.new_function_from("", 1, |vm, call| {
            let callback = call.arg(vm, 0);
            if let Some(world) = world_of(vm) {
                let mut cx = Cx::new(vm, &world);
                cx.call_back(callback, Value::Undefined, &[]);
            }
            Ok(Value::Undefined)
        });
        cx.vm.queue_job(run.into(), vec![callback]);
        Ok(Value::Undefined)
    }),
    Method("structuredClone", 1, messaging::structured_clone),
    Method("reportError", 1, error::report_given),
    Method("atob", 1, encoding::atob),
    Method("btoa", 1, encoding::btoa),
    Member::Async("fetch", 1, fetch::fetch),
    Member::Async("createImageBitmap", 1, canvas::create_bitmap),
];

pub const WINDOW: Interface = interface("Window")
    .extends("EventTarget")
    .members(&[
        Unforgeable(&Get("window", this_window)),
        replaceable!("self", this_window),
        replaceable!("frames", this_window),
        replaceable!("parent", |cx| Ok(cross_origin::parent(cx, &cx.window().navigable.clone()))),
        Unforgeable(&Get("top", |cx| Ok(cross_origin::top(cx, &cx.window().navigable.clone())))),
        Attr(
            "opener",
            |cx| {
                let window = cx.window();
                let opener = window.navigable.opener.borrow().clone().filter(|_| !window.is_closed.get());
                Ok(opener.filter(|o| !o.is_gone()).map_or(Value::Null, |opener| opener.value(cx)))
            },
            |cx| {
                if cx.arg(0) == Value::Null {
                    cx.window().navigable.opener.take();
                    return Ok(Value::Undefined);
                }
                replace_attribute(cx, "opener")
            },
        ),
        Get("frameElement", |cx| {
            let window = cx.window();
            let container = window.navigable.container.filter(|_| !window.navigable.is_closed.get());
            let around = container.and_then(|node| cx.world.window_for(node));
            cx.wrap_opt(container.filter(|_| around.is_some_and(|a| a.origin == window.origin)))
        }),
        replaceable!("length", |cx| Ok(
            (cx.world.listed_children(&cx.window().navigable).len() as f64).into()
        )),
        Unforgeable(&Get("document", |cx| {
            let document = document(cx);
            cx.wrap(document)
        })),
        Attr(
            "name",
            |cx| {
                // Windows that are gone have none anymore.
                let window = cx.window();
                let name = window.navigable.name.borrow().clone();
                cx.new_string(if window.is_closed.get() { "" } else { &name })
            },
            |cx| {
                let name = cx.string(0)?;
                if cx.window().is_closed.get() {
                    return Ok(Value::Undefined);
                }
                let navigable = cx.window().navigable.clone();
                if let Some(tab) = cx.world.embedder.own_tab().filter(|_| navigable.is_top()) {
                    tab.set_name(&name);
                }
                *navigable.name.borrow_mut() = name;
                Ok(Value::Undefined)
            },
        ),
        Attr(
            "status",
            |cx| cx.cached("status", |cx| cx.new_string("")),
            |cx| {
                let text = cx.string(0)?;
                let text = cx.vm.new_string(&text);
                cx.set_cached("status", text);
                Ok(Value::Undefined)
            },
        ),
        Unforgeable(&Attr(
            "location",
            |cx| {
                let window = cx.window();
                location::object(cx, &window)
            },
            |cx| {
                let address = cx.string(0)?;
                let window = cx.window();
                if window.is_closed.get() {
                    return Ok(Value::Undefined);
                }
                location::go(cx, &window, &address, false)
            },
        )),
        Get("history", crate::html::history::of_window),
        Get("navigation", navigation::of_window),
        Get("customElements", custom_elements::registry::of_window),
        Get("navigator", |cx| cx.cached("navigator", |cx| cx.create("Navigator", ()))),
        replaceable!("clientInformation", |cx| cx.cached("navigator", |cx| cx.create("Navigator", ()))),
        replaceable!("screen", |cx| cx.cached("screen", |cx| cx.create("Screen", ()))),
        Member::Secure(&crate::html::cookies::STORE),
        Get("localStorage", |cx| storage::area(cx, false)),
        Get("sessionStorage", |cx| storage::area(cx, true)),
        Get("closed", |cx| Ok(cx.window().navigable.is_gone().into())),
        Get("originAgentCluster", |cx| Ok(is_keyed(cx).into())),
        replaceable!("event", |cx| Ok(cx.window().event.get())),
        // Views
        replaceable!("visualViewport", crate::cssom::visual_viewport::of_window),
        replaceable!("innerWidth", |cx| view_size(cx, 0)),
        replaceable!("innerHeight", |cx| view_size(cx, 1)),
        replaceable!("outerWidth", |cx| view_size(cx, 0)),
        replaceable!("outerHeight", |cx| view_size(cx, 1)),
        replaceable!("scrollX", |cx| page_offset(cx, 0)),
        replaceable!("scrollY", |cx| page_offset(cx, 1)),
        replaceable!("pageXOffset", |cx| page_offset(cx, 0)),
        replaceable!("pageYOffset", |cx| page_offset(cx, 1)),
        replaceable!("screenX", |cx| screen_place(cx, 0)),
        replaceable!("screenY", |cx| screen_place(cx, 1)),
        replaceable!("screenLeft", |cx| screen_place(cx, 0)),
        replaceable!("screenTop", |cx| screen_place(cx, 1)),
        replaceable!("devicePixelRatio", |cx| Ok(cx.view().device_pixel_ratio().into())),
        Method("scroll", 0, |cx| view::scroll_page(cx, false)),
        Method("scrollTo", 0, |cx| view::scroll_page(cx, false)),
        Method("scrollBy", 0, |cx| view::scroll_page(cx, true)),
        Method("matchMedia", 1, media::match_media),
        Method("getComputedStyle", 1, declaration::computed_style),
        Method("getSelection", 0, |cx| {
            let node = document(cx);
            cx.this = cx.wrap(node)?;
            cx.cached("selection", |cx| range::new_selection(cx, node))
        }),
        Method("moveTo", 0, |_| Ok(Value::Undefined)),
        Method("moveBy", 0, |_| Ok(Value::Undefined)),
        Method("resizeTo", 0, |_| Ok(Value::Undefined)),
        Method("resizeBy", 0, |_| Ok(Value::Undefined)),
        // Timers
        Method("requestAnimationFrame", 1, timers::request_frame),
        Method("cancelAnimationFrame", 1, timers::cancel_frame),
        Method("requestIdleCallback", 1, idle::request),
        Method("cancelIdleCallback", 1, idle::cancel),
        Method("postMessage", 1, messaging::post_to_window),
        // Prompts and the window itself
        Method("alert", 0, |cx| {
            let text = cx.string_or(0, "")?;
            ask(cx, &Dialog::Alert(text));
            Ok(Value::Undefined)
        }),
        Method("confirm", 0, |cx| {
            let text = cx.string_or(0, "")?;
            Ok(ask(cx, &Dialog::Confirm(text)).is_some().into())
        }),
        Method("prompt", 0, |cx| {
            let (text, start) = (cx.string_or(0, "")?, cx.string_or(1, "")?);
            match ask(cx, &Dialog::Prompt(text, start)) {
                Some(answer) => cx.new_string(&answer),
                None => Ok(Value::Null),
            }
        }),
        // Known gap: frames cannot print only themselves.
        Method("print", 0, |cx| {
            let window = cx.window();
            if Rc::ptr_eq(&window.navigable, &cx.world.main()) && window.sandbox.allows(Sandbox::MODALS) {
                cx.world.embedder.print();
            }
            Ok(Value::Undefined)
        }),
        Method("open", 0, navigable::open),
        Method("close", 0, cross_origin::close),
        Method("stop", 0, |cx| {
            let navigable = cx.window().navigable.clone();
            if navigable::stop(cx, &navigable) {
                event_source::stop(cx);
                streaming::stop(cx);
                script::abort_parser(cx);
            }
            Ok(Value::Undefined)
        }),
        Method("focus", 0, cross_origin::focus),
        Method("blur", 0, |_| Ok(Value::Undefined)),
        Method("captureEvents", 0, |_| Ok(Value::Undefined)),
        Method("releaseEvents", 0, |_| Ok(Value::Undefined)),
        Get("external", |cx| cx.cached("external", |cx| cx.create("External", External))),
        replaceable!("locationbar", |cx| bar(cx, "locationbar")),
        replaceable!("menubar", |cx| bar(cx, "menubar")),
        replaceable!("personalbar", |cx| bar(cx, "personalbar")),
        replaceable!("scrollbars", |cx| bar(cx, "scrollbars")),
        replaceable!("statusbar", |cx| bar(cx, "statusbar")),
        replaceable!("toolbar", |cx| bar(cx, "toolbar")),
    ])
    .mixins(&[SHARED, handlers::GLOBAL_HANDLERS, handlers::WINDOW_HANDLERS]);

/// <https://html.spec.whatwg.org/multipage/obsolete.html#external>
struct External;

impl webidl::State for External {}

pub const EXTERNAL: Interface = interface("External").members(&[
    Method("AddSearchProvider", 0, |_| Ok(Value::Undefined)),
    Method("IsSearchProviderInstalled", 0, |_| Ok(Value::Undefined)),
]);

/// A part of the browser around a window:
/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#barprop>
struct Bar(Rc<Navigable>);

impl webidl::State for Bar {}

fn bar(cx: &mut Cx, name: &'static str) -> JsResult {
    cx.cached(name, |cx| {
        let navigable = cx.window().navigable.clone();
        cx.create("BarProp", Bar(navigable))
    })
}

pub const BAR: Interface = interface("BarProp").members(&[Get("visible", |cx| {
    let navigable = cx.state::<Bar>()?.0.clone();
    let is_open = navigable.window().is_some_and(|window| !window.is_closed.get());
    Ok((is_open && !navigable.top().shape.get().is_popup).into())
})]);

/// The element that stands for the viewport when a page is scrolled.
pub fn scrolls_page(cx: &Cx, node: NodeId) -> bool {
    let document = cx.world.document.borrow();
    let owner = document.owner(node);
    let is_quirky = document.kind(node).mode == spook_dom::Mode::Quirks;
    let root =
        if is_quirky { body(&document, owner) } else { crate::dom::document::root_element(&document, owner) };
    root == Some(node)
}
