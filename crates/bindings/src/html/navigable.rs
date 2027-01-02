//! Windows inside of windows, and those that scripts open:
//! <https://html.spec.whatwg.org/multipage/document-sequences.html#navigables>

use super::cross_origin::new_proxy;
use super::form_data;
use super::loads::{self, Lazy};
use super::markup::{self, Markup};
use super::navigation::{self, Cause as Reason, Going};
use super::overlays::fullscreen;
use super::script::{AnyParser, ReadyState};
use super::session::{self, Coming, Entries};
use super::storage::SessionAreas;
use super::tabs::{self, Errand, Tab, TabFrame};
use super::{history, location, policy, reporting, reveal, script, trusted_types, user_activation};
use crate::animations::transition as view_transition;
use crate::dom::{events, mutation};
use crate::embedder::{
    CacheMode, Destination, Kind, Mode, Navigation, NewTab, Policies, ReferrerPolicy, Request, Response,
    Revisit, Sight, State, TextRequest,
};
use crate::jobs;
use crate::performance::Step;
use crate::service_workers;
use crate::webidl::Cx;
use crate::window::{self, Origin, Window};
use crate::world::World;
use spook_css::Display;
use spook_dom::{Document, DocumentKind, Element, NodeData, NodeId};
use spook_encoding::Encoding;
use spook_js::{JsResult, ObjectId, Value, Vm};
use spook_net::policies::isolation::{self, Opener, Openers};
use spook_net::policies::{Cause, Entry, Inline, Sandbox, without_secrets};
use spook_net::{Control, Files, Load, Navigated, files};
use std::cell::{Cell, OnceCell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Instant;
use url::Url;

mod frame;
pub(crate) use frame::FrameStream;

/// How many windows a page may have at once.
const MAX_WINDOWS: usize = 256;
/// How deep they may be inside of each other.
const MAX_DEPTH: usize = 16;

/// Where one document after the other is shown.
pub struct Navigable {
    /// The element that shows it.
    pub container: Option<NodeId>,
    pub parent: Option<Rc<Navigable>>,
    pub opener: RefCell<Option<Rc<Navigable>>>,
    pub name: RefCell<String>,
    /// What other tabs know it by, if it is a frame.
    pub serial: u64,
    /// What scripts have instead of the window itself, which changes.
    pub proxy: ObjectId,
    pub window: RefCell<Weak<Window>>,
    pub entries: Entries,
    /// The request for the next document.
    navigation: Cell<Option<u64>>,
    /// Text that the document goes to once it is loaded.
    text: RefCell<Option<String>>,
    /// Whether the user asked for the document, and its address named no text to
    /// go to, so that one that it goes on to by itself still may, once.
    carries_text: Cell<bool>,
    /// A submission that is about to start, and its form.
    planned: Cell<Option<Plan>>,
    /// Whether a form navigates it right now, in a task of its own. What needs
    /// no server is there at the end of that.
    is_due: Cell<bool>,
    /// How many `javascript:` addresses have yet to run that the page around it
    /// sent it to.
    unstarted: Cell<u32>,
    /// Whether it only loaded once the user came near.
    is_late: Cell<bool>,
    /// Whether the element around did not hear that the document loaded, as that
    /// was about to be left.
    is_untold: Cell<bool>,
    pub is_closed: Cell<bool>,
    /// Whether a script asked for that, which happens once it is done.
    pub is_closing: Cell<bool>,
    /// Whether it still shows what it was made with.
    pub is_initial: Cell<bool>,
    /// Whether that is all that a script asked for, so that what comes next is
    /// another page and gets another window object.
    is_settled: Cell<bool>,
    /// How a script wanted it to look.
    pub shape: Cell<Shape>,
    /// Which windows know each other by name. Those without an opener start a
    /// group of their own.
    group: Cell<u64>,
    /// The sandbox that whoever opened this is in, and did not let it out of.
    sandbox: Cell<Sandbox>,
    /// The window in a sandbox that opened this, which may navigate it.
    maker: RefCell<Weak<Self>>,
    /// The `sessionStorage` of a window that was opened by a script. Pages have
    /// that of their tab.
    areas: OnceCell<Rc<SessionAreas>>,
    /// What this stands for if that is in another tab. It has no window.
    pub tab: Option<TabFrame>,
}

/// <https://drafts.csswg.org/cssom-view/#set-up-browsing-context-features>
#[derive(Clone, Copy, Default)]
pub struct Shape {
    /// Whether it has nothing around it but its title.
    pub is_popup: bool,
    /// How wide and high it is, if not like any other.
    pub size: [Option<f64>; 2],
    pub place: [f64; 2],
}

/// How and why a window goes somewhere.
#[derive(Clone, Default)]
pub struct Trip {
    /// What happens to its history, if that does not depend on where it goes.
    pub kind: Option<Kind>,
    /// What `navigation` stores with the new entry.
    pub own: Option<State>,
    pub referrer_policy: ReferrerPolicy,
    pub reason: Reason,
    /// What a form sends.
    pub form: Option<Rc<form_data::Entries>>,
    /// Whether the user asked for this, even if a new window used that up. See
    /// [`TextRequest`].
    pub finds_text: bool,
}

impl Trip {
    /// One that nobody can go back from, or like any other.
    pub fn new(replace: bool) -> Self {
        Self { kind: replace.then_some(Kind::Replace), ..Self::default() }
    }
}

/// What a form does soon.
#[derive(Clone, Copy, PartialEq)]
struct Plan {
    id: u64,
    form: NodeId,
    /// The document that is there until then. Without it, nothing happens.
    leaves: Option<NodeId>,
}

impl Navigable {
    /// Has the document go to text that its address names now once it is loaded.
    pub fn wait_for_text(&self, directives: String) {
        self.text.replace(Some(directives));
    }

    /// Whether it is on its way to somewhere else.
    pub fn is_leaving(&self) -> bool {
        self.navigation.get().is_some()
    }

    /// The same, also if a link or form was used that only does so in a task.
    pub fn is_going(&self) -> bool {
        self.is_leaving() || self.planned.get().is_some()
    }

    /// Whether a form is about to take the place of a document. That is not loaded
    /// before, or it would seem as if it were what was asked for.
    pub fn is_about_to_leave(&self, document: NodeId) -> bool {
        self.planned.get().is_some_and(|plan| plan.leaves == Some(document))
    }

    pub fn new(
        vm: &mut Vm,
        container: Option<NodeId>,
        parent: Option<Rc<Self>>,
        opener: Option<Rc<Self>>,
        name: String,
    ) -> Rc<Self> {
        Self::with(vm, container, parent, opener, name, None)
    }

    /// See [`tabs::navigable`].
    pub fn for_tab(vm: &mut Vm, spot: TabFrame) -> Rc<Self> {
        Self::with(vm, None, None, None, String::new(), Some(spot))
    }

    fn with(
        vm: &mut Vm,
        container: Option<NodeId>,
        parent: Option<Rc<Self>>,
        opener: Option<Rc<Self>>,
        name: String,
        tab: Option<TabFrame>,
    ) -> Rc<Self> {
        let (proxy, place) = new_proxy(vm);
        let navigable = Rc::new(Self {
            container,
            parent,
            opener: RefCell::new(opener),
            name: RefCell::new(name),
            serial: session::next_serial(),
            proxy,
            window: RefCell::default(),
            entries: Entries::default(),
            navigation: Cell::new(None),
            text: RefCell::default(),
            carries_text: Cell::default(),
            planned: Cell::new(None),
            is_due: Cell::default(),
            unstarted: Cell::new(0),
            is_late: Cell::new(false),
            is_untold: Cell::new(false),
            is_closed: Cell::new(false),
            is_closing: Cell::new(false),
            is_initial: Cell::new(false),
            is_settled: Cell::new(false),
            shape: Cell::default(),
            group: Cell::new(0),
            sandbox: Cell::default(),
            maker: RefCell::default(),
            areas: OnceCell::new(),
            tab,
        });
        _ = place.set(navigable.clone());
        navigable
    }

    /// The window that is shown, or was last.
    pub fn window(&self) -> Option<Rc<Window>> {
        self.window.borrow().upgrade()
    }

    /// The `sessionStorage` for everything in this window.
    pub fn session_areas(self: &Rc<Self>, world: &World) -> Rc<SessionAreas> {
        self.top().areas.get().cloned().unwrap_or_else(|| world.embedder.session_storage())
    }

    pub fn is_gone(&self) -> bool {
        self.tab.as_ref().map_or(self.is_closed.get() || self.is_closing.get(), TabFrame::is_gone)
    }

    pub fn is_top(&self) -> bool {
        self.parent.is_none()
    }

    pub fn top(self: &Rc<Self>) -> Rc<Self> {
        let mut top = self;
        while let Some(parent) = &top.parent {
            top = parent;
        }
        top.clone()
    }

    fn depth(&self) -> usize {
        std::iter::successors(self.parent.as_ref(), |n| n.parent.as_ref()).count()
    }

    /// The windows around this one, from the inside.
    pub fn around(&self) -> impl Iterator<Item = Rc<Self>> {
        std::iter::successors(self.parent.clone(), |n| n.parent.clone())
    }

    /// Whether the load event of what is around it has to wait.
    fn is_loading(&self, world: &World) -> bool {
        let is_complete = |w: Rc<Window>| {
            w.is_stopped() || world.info(w.document.get()).ready.get() == ReadyState::Complete
        };
        let is_loaded = self.navigation.get().is_none()
            && self.unstarted.get() == 0
            && self.planned.get().is_none()
            && self.window().is_none_or(is_complete);
        !self.is_late.get() && !is_loaded
    }

    /// What the running script gets for this window.
    pub fn value(&self, cx: &Cx) -> Value {
        match self.window() {
            Some(window) if window.origin == cx.window().origin => window.this.into(),
            _ => self.proxy.into(),
        }
    }
}

impl World {
    /// The windows inside of another one, in tree order.
    pub fn children(&self, parent: &Rc<Navigable>) -> Vec<Rc<Navigable>> {
        let all = self.navigables.borrow();
        let is_child = |n: &&Rc<Navigable>| n.parent.as_ref().is_some_and(|p| Rc::ptr_eq(p, parent));
        let mut children: Vec<_> = all.iter().filter(is_child).cloned().collect();
        if children.len() > 1
            && let Ok(document) = self.document.try_borrow()
        {
            children.sort_by(|a, b| match (a.container, b.container) {
                (Some(a), Some(b)) => document.compare(a, b),
                _ => std::cmp::Ordering::Equal,
            });
        }
        children
    }

    /// Those of them that scripts find in the window, which are not in shadow
    /// trees:
    /// <https://html.spec.whatwg.org/multipage/document-sequences.html#document-tree-child-navigables>
    pub fn listed_children(&self, parent: &Rc<Navigable>) -> Vec<Rc<Navigable>> {
        let mut children = self.children(parent);
        if let Ok(document) = self.document.try_borrow()
            && document.has_shadow_trees()
        {
            let is_listed = |node: NodeId| document.root_of(node) == document.owner(node);
            children.retain(|child| child.container.is_none_or(is_listed));
        }
        children
    }

    pub fn navigable_in(&self, container: NodeId) -> Option<Rc<Navigable>> {
        self.navigables.borrow().iter().find(|n| n.container == Some(container)).cloned()
    }

    /// Whether anything inside of a window still loads.
    pub fn has_loading_children(&self, navigable: &Rc<Navigable>) -> bool {
        self.children(navigable).iter().any(|child| child.is_loading(self))
    }
}

pub fn is_container(name: &str) -> bool {
    matches!(name, "iframe" | "frame" | "object" | "embed")
}

/// Finds elements that the parser added, which have no windows yet.
pub fn find_containers(cx: &mut Cx, new: &[NodeId]) {
    let found: Vec<NodeId> = {
        let tree = cx.world.document.borrow();
        let is_new = |n: &NodeId| {
            tree.element(*n)
                .is_some_and(|e| is_container(&e.name) && e.namespace == spook_dom::Namespace::Html)
                && cx.world.navigable_in(*n).is_none()
        };
        new.iter().copied().filter(is_new).collect()
    };
    for node in found {
        connected(cx, node);
    }
}

/// A container is in a document now:
/// <https://html.spec.whatwg.org/multipage/iframe-embed-object.html#the-iframe-element>
pub fn connected(cx: &mut Cx, node: NodeId) {
    let Some(parent) = cx.world.window_for(node).filter(|_| super::is_shown(cx, node)) else { return };
    let is_full = cx.world.navigables.borrow().len() >= MAX_WINDOWS;
    if is_full || parent.navigable.depth() >= MAX_DEPTH || cx.world.navigable_in(node).is_some() {
        return;
    }
    let is_object = is_object(cx, node);
    let holds_document = !is_object || is_document(cx, node);
    if is_object && !is_used(cx, node) {
        return;
    }
    if is_object && !has_box(cx, node) {
        let mut hidden = cx.world.hidden_objects.borrow_mut();
        if !hidden.contains(&node) {
            hidden.push(node);
        }
        return;
    }
    if !holds_document {
        let has = |name| mutation::attr(cx, node, name).is_some_and(|text| !text.trim().is_empty());
        if has("type") && !has(if is_embed(cx, node) { "src" } else { "data" }) {
            super::policy::check_object(cx, node);
        }
        return loads::image_connected(cx, node);
    }
    // It keeps that name when the attribute changes later.
    let name = mutation::attr(cx, node, "name").unwrap_or_default();
    let navigable = Navigable::new(cx.vm, Some(node), Some(parent.navigable.clone()), None, name);
    cx.world.navigables.borrow_mut().push(navigable.clone());
    if is_object {
        set_holds_document(cx, node, true);
        for inner in objects_inside(cx, node) {
            disconnected(cx, inner);
        }
    }
    show_blank(cx, &navigable, &parent);
    load_attributes(cx, &navigable, node, true);
}

/// Whether this is an `<object>` or `<embed>`, which show documents or others.
fn is_object(cx: &Cx, node: NodeId) -> bool {
    matches!(super::html_name(cx, node).as_str(), "object" | "embed")
}

fn is_embed(cx: &Cx, node: NodeId) -> bool {
    super::html_name(cx, node) == "embed"
}

/// Whether an `<object>` or `<embed>` is to show a document.
fn is_document(cx: &Cx, node: NodeId) -> bool {
    cx.world.document.borrow().element(node).is_some_and(|element| element.embedded_document().is_some())
}

/// Whether an `<object>` or `<embed>` is to show anything. What is inside of an
/// `<object>` only matters if that one shows nothing itself.
fn is_used(cx: &Cx, node: NodeId) -> bool {
    let tree = cx.world.document.borrow();
    let hides =
        |element: &Element| element.holds_document() || element.is_html("audio") || element.is_html("video");
    let around: Vec<NodeId> =
        std::iter::successors(tree.parent(node), |around| tree.parent(*around)).collect();
    if around.iter().any(|around| tree.element(*around).is_some_and(hides)) {
        return false;
    }
    let is_object = |node: &NodeId| tree.element(*node).is_some_and(|element| element.is_html("object"));
    let objects: Vec<NodeId> = around.into_iter().filter(is_object).collect();
    drop(tree);
    // Until a picture turns out to be none, that one is what shows.
    let shows_picture = |node: NodeId| {
        loads::image_source(cx, node).is_some_and(|source| !cx.view_of(node).picture_failed(&source))
    };
    !objects.into_iter().any(shows_picture)
}

/// Whether an `<object>` or `<embed>` is in nothing that is not displayed. Until then, it
/// asks for nothing:
/// <https://html.spec.whatwg.org/multipage/iframe-embed-object.html#the-object-element>
fn has_box(cx: &Cx, node: NodeId) -> bool {
    let around: Vec<NodeId> = cx.world.document.borrow().flat_ancestors(node).collect();
    let view = cx.view_of(node);
    let is_gone = |node: NodeId| view.layout_style(node).is_some_and(|s| s.display == Display::None);
    !std::iter::once(node).chain(around).any(is_gone)
}

/// Looks at the objects that had no box so far.
pub fn look_at_objects(cx: &mut Cx) {
    for node in cx.world.hidden_objects.take() {
        if cx.world.document.borrow().is_connected(node) {
            connected(cx, node);
        }
    }
}

fn objects_inside(cx: &Cx, node: NodeId) -> Vec<NodeId> {
    let tree = cx.world.document.borrow();
    let is_object =
        |node: &NodeId| tree.element(*node).is_some_and(|e| e.is_html("object") || e.is_html("embed"));
    tree.descendants(node).filter(is_object).collect()
}

fn set_holds_document(cx: &Cx, node: NodeId, holds: bool) {
    let mut tree = cx.world.document.borrow_mut();
    // Asking for the element to change it counts as a change.
    if tree.element(node).is_some_and(|element| element.holds_document() != holds)
        && let Some(element) = tree.element_mut(node)
    {
        element.extra_mut().holds_document = holds;
    }
}

/// Remembers whether the server said that an `<object>` shows a picture.
fn set_shows_picture(cx: &Cx, node: NodeId, shows: bool) {
    let mut tree = cx.world.document.borrow_mut();
    let known = tree.element(node).and_then(|e| e.extra.as_ref()).is_some_and(|extra| extra.shows_picture);
    if known != shows
        && let Some(element) = tree.element_mut(node)
    {
        element.extra_mut().shows_picture = shows;
    }
}

/// There is no picture where an element said that there is one. Other objects
/// may have waited inside of an `<object>`, which shows those now.
pub fn picture_failed(cx: &mut Cx, node: NodeId) {
    if super::html_name(cx, node) == "object" {
        for inner in objects_inside(cx, node) {
            connected(cx, inner);
        }
    }
}

/// What an `<object>` or `<embed>` shows changed. That is a new window every
/// time for the first. The other goes elsewhere if it had one.
pub fn object_changed(cx: &mut Cx, node: NodeId) {
    set_shows_picture(cx, node, false);
    if is_embed(cx, node)
        && let Some(navigable) = cx.world.navigable_in(node).filter(|_| is_document(cx, node))
    {
        return load_attributes(cx, &navigable, node, false);
    }
    // It may have waited for a picture.
    loads::leaving_document(cx, node);
    disconnected(cx, node);
    connected(cx, node);
}

/// The document of an `<object>` cannot be shown, so what is inside of the
/// element is. Other objects may have waited in there.
fn fall_back(cx: &mut Cx, navigable: &Rc<Navigable>, node: NodeId) {
    close(cx, navigable);
    // This has nothing else to show, and tells nobody.
    if is_embed(cx, node) {
        return;
    }
    for inner in objects_inside(cx, node) {
        connected(cx, inner);
    }
    cx.world.clone().queue_for(None, Vec::new(), move |cx, _| {
        if let Some(around) = cx.world.window_for(node) {
            cx.in_realm(around.realm, |cx| events::fire_at(cx, node, "error", false, false));
        }
    });
}

/// The `<object>` that still waits for the document it asked for.
fn waiting_object(cx: &Cx, navigable: &Navigable) -> Option<NodeId> {
    let is_waiting = |node: &NodeId| navigable.is_initial.get() && super::html_name(cx, *node) == "object";
    navigable.container.filter(is_waiting)
}

/// Shows an empty document that belongs to whoever asked for it.
fn show_blank(cx: &mut Cx, navigable: &Rc<Navigable>, creator: &Rc<Window>) {
    let blank = Url::parse("about:blank").expect("this is a valid address");
    let policies = cx.world.info(creator.document.get()).policies().inherit();
    if navigable.is_top() {
        policies.set_openers(opener_policies(cx, creator).unwrap_or_default());
    }
    show(cx, navigable, Source::from(blank, Markup::default(), policies), Some(creator));
    navigable.is_initial.set(true);
    // Opening the initial blank document enables entries later, but does
    // not activate a document. Lazy and eager Navigation reads must agree.
    if let Some(window) = navigable.window() {
        window.navigation.activation.take();
    }
}

/// The opener policies of the page that a window is in, if both are of the same
/// origin.
fn opener_policies(cx: &Cx, window: &Rc<Window>) -> Option<Openers> {
    let top = window.navigable.top().window()?;
    (top.origin == window.origin).then(|| cx.world.info(top.document.get()).policies().openers())
}

/// Whether windows that this one opens may know of it:
/// <https://html.spec.whatwg.org/multipage/document-sequences.html#the-rules-for-choosing-a-navigable>
fn may_be_opener(cx: &Cx) -> bool {
    let window = cx.window();
    let is_separate = |top: Rc<Window>| {
        top.origin != window.origin
            && matches!(
                cx.world.info(top.document.get()).policies().opener(),
                Opener::SameOrigin | Opener::SameOriginPlusCoep
            )
    };
    !window.navigable.top().window().is_some_and(is_separate)
}

/// A document that is about to be shown in a window of its own.
struct Arrival<'a> {
    policies: &'a Policies,
    url: &'a Url,
    origin: url::Origin,
    referrer: &'a str,
    /// Whether what is shown now, or something of the same origin, asked for it.
    is_own: bool,
}

/// Something that a window shows, or that led to the next.
struct Stop<'a> {
    policies: &'a Policies,
    openers: Openers,
    url: Url,
    origin: url::Origin,
}

/// Whether the answer to a request, or one that led there, must not know the
/// windows that the page before it knew. `None` stands for something in a
/// sandbox that asks for that, which must not be shown. Servers hear of it if
/// they want to: <https://html.spec.whatwg.org/multipage/browsers.html#coop-enforce>
fn is_separated(
    cx: &mut Cx,
    navigable: &Rc<Navigable>,
    new: Arrival<'_>,
    before: &[(Url, Vec<(String, String)>)],
) -> Option<bool> {
    let Some(old) = navigable.window() else { return Some(false) };
    let info = cx.world.info(old.document.get());
    let policies = info.policies();
    // An empty document is known by the address of who made it.
    let (openers, url) = (policies.openers(), info.client());
    let mut now = Stop { policies: &policies, openers, url, origin: old.origin.clone() };
    let is_initial = navigable.is_initial.get();
    let group = navigable.group.get();
    let is_other = |n: &Rc<Navigable>| {
        n.is_top() && n.group.get() == group && !n.is_closed.get() && !Rc::ptr_eq(n, navigable)
    };
    // Nothing is lost if there is nobody to know.
    let has_others = cx.world.navigables.borrow().iter().any(is_other);
    let hops: Vec<_> =
        before.iter().map(|(url, headers)| (Policies::from_response(url, 0, headers), url)).collect();
    let hops = hops.iter().map(|(policies, url)| (policies, *url, url.origin()));
    let (mut is_separated, mut is_own) = (false, new.is_own);
    for (policies, url, origin) in hops.chain([(new.policies, new.url, new.origin)]) {
        let sandbox = navigable.sandbox.get().and(policies.sandbox());
        let origin = if sandbox.allows(Sandbox::SAME_ORIGIN) { origin } else { url::Origin::new_opaque() };
        let next = Stop { policies, openers: policies.openers(), url: url.clone(), origin };
        let opener = next.openers.enforced.0;
        if !sandbox.is_open() && opener != Opener::UnsafeNone {
            return None;
        }
        let separates =
            isolation::separates((now.openers.enforced.0, &now.origin), (opener, &next.origin), is_initial);
        is_separated |= separates;
        if has_others {
            if separates {
                report_separation(cx, &now, &next, true, new.referrer, is_own);
            }
            let old = (&now.openers, &now.origin);
            if isolation::would_separate(old, (&next.openers, &next.origin), is_initial) {
                report_separation(cx, &now, &next, false, new.referrer, is_own);
            }
        }
        // Whatever led on did so itself.
        (now, is_own) = (next, true);
    }
    Some(is_separated)
}

/// Lets the servers of two documents after each other know that windows do not
/// know each other anymore, or would not if what is for reports only counted:
/// <https://html.spec.whatwg.org/multipage/browsers.html#coop-violation-navigation-to>
fn report_separation(cx: &mut Cx, old: &Stop, new: &Stop, is_enforced: bool, referrer: &str, is_own: bool) {
    let is_same = old.origin == new.origin;
    let address =
        |url: &Url, may_know: bool| Entry::Text(if may_know { without_secrets(url) } else { String::new() });
    let to = vec![
        ("previousResponseURL", address(&old.url, is_same)),
        ("referrer", Entry::Text(referrer.to_owned())),
        ("type", Entry::Text("navigation-to-response".to_owned())),
    ];
    let from = vec![
        ("nextResponseURL", address(&new.url, is_same || is_own)),
        ("type", Entry::Text("navigation-from-response".to_owned())),
    ];
    for (stop, more) in [(new, to), (old, from)] {
        let (policy, endpoint) = if is_enforced { &stop.openers.enforced } else { &stop.openers.reported };
        let disposition = if is_enforced { "enforce" } else { "reporting" };
        let start = [("disposition", disposition), ("effectivePolicy", policy.name())];
        let start = start.map(|(name, text)| (name, Entry::Text(text.to_owned())));
        let entries: reporting::Entries =
            start.into_iter().chain(more).map(|(name, entry)| (name.into(), entry)).collect();
        let url = &stop.url;
        let subject = reporting::Subject { policies: stop.policies, url, client: url, referrer: Some(url) };
        reporting::send(cx, subject, "coop", endpoint.as_deref(), &entries);
    }
}

/// Makes a window that nobody knows, in place of one that looks closed then:
/// <https://html.spec.whatwg.org/multipage/browsers.html#obtain-browsing-context-navigation>
fn separate(cx: &mut Cx, old: &Rc<Navigable>) -> Rc<Navigable> {
    let new = Navigable::new(cx.vm, None, None, None, String::new());
    new.sandbox.set(old.sandbox.get());
    if let Some(areas) = old.areas.get() {
        _ = new.areas.set(areas.clone());
    }
    new.shape.set(old.shape.get());
    new.group.set(session::next_serial());
    cx.world.navigables.borrow_mut().push(new.clone());
    close(cx, old);
    new
}

/// <https://html.spec.whatwg.org/multipage/iframe-embed-object.html#process-the-iframe-attributes>
fn load_attributes(cx: &mut Cx, navigable: &Rc<Navigable>, node: NodeId, is_new: bool) {
    let Some(parent) = cx.world.window_for(node) else { return };
    let is_object = is_object(cx, node);
    let source = match is_object {
        true => {
            cx.world.document.borrow().element(node).and_then(|e| e.embedded_document().map(str::to_owned))
        }
        false => mutation::attr(cx, node, "src").filter(|src| !src.trim().is_empty()),
    };
    let url = source.and_then(|src| cx.world.resolve(node, &src));
    // Unlike frames, these run no scripts from addresses, and have something
    // else to show.
    if is_object
        && url.as_ref().is_none_or(|url| url.scheme() == "javascript" || is_inside_itself(cx, navigable, url))
    {
        return fall_back(cx, navigable, node);
    }
    // Shared iframe/frame attribute processing updates the initial document
    // before lazy loading or firing load. Keep its inherited origin and base.
    if is_new
        && let Some(blank) = url.as_ref()
        && &blank[..url::Position::AfterPath] == "about:blank"
        && markup_of(cx, node).is_none()
    {
        if (blank.query().is_some() || blank.fragment().is_some())
            && let Some(window) = navigable.window()
        {
            cx.in_realm(window.realm, |cx| {
                history::update(cx, blank.clone(), &Kind::Replace, None, None, history::Change::Address);
            });
        }
        if !is_object {
            return loaded(cx, navigable, navigable.is_leaving());
        }
        // Unlike for frames, this only comes after the script.
        let id = cx.world.next_id();
        navigable.navigation.set(Some(id));
        let navigable = navigable.clone();
        cx.world.queue_for(None, Vec::new(), move |cx, _| {
            if navigable.navigation.get() == Some(id) && !navigable.is_closed.get() {
                navigable.navigation.set(None);
                loaded(cx, &navigable, navigable.is_leaving());
            }
        });
        return;
    }
    let load = FrameLoad { is_new, url, policy: referrer_policy(cx, node) };
    if !is_object && loads::put_off(cx, node, Lazy::Frame(load.clone())) {
        return call_off(cx, navigable);
    }
    navigable.is_late.set(false);
    load_now(cx, navigable, node, load, &parent);
}

/// What a frame is going to show, which does not change while it waits.
#[derive(Clone)]
pub struct FrameLoad {
    /// Whether nothing was loaded there before.
    is_new: bool,
    url: Option<Url>,
    policy: ReferrerPolicy,
}

/// The user may soon see a frame that did not load so far.
pub fn come_near(cx: &mut Cx, node: NodeId, load: FrameLoad) {
    if let (Some(navigable), Some(parent)) = (cx.world.navigable_in(node), cx.world.window_for(node)) {
        navigable.is_late.set(true);
        load_now(cx, &navigable, node, load, &parent);
    }
}

/// Loads what a window had with one of its entries.
pub fn load_entry(cx: &mut Cx, navigable: &Rc<Navigable>, url: Url, trip: Trip) {
    let Some(window) = navigable.window() else { return };
    let request = Request::get(url, cx.world.info(window.document.get()).client());
    let revisit = Revisit::History;
    send(cx, navigable, Request { cache: CacheMode::ForceCache, revisit, ..request }, trip);
}

/// Shows the `srcdoc` of a frame.
fn show_markup(cx: &Cx, navigable: &Rc<Navigable>, text: String, parent: &Rc<Window>, coming: Coming) {
    let address = Url::parse("about:srcdoc").expect("this is a valid address");
    let markup = Markup { text, encoding: Encoding::Utf8, ..Markup::default() };
    let (navigable, parent) = (navigable.clone(), parent.clone());
    let made = navigable.entries.made(&coming.kind);
    let coming = Coming { made, ..coming };
    let id = cx.world.next_id();
    navigable.navigation.set(Some(id));
    // Whoever asked for this may be gone until then.
    cx.world.queue_for(None, Vec::new(), move |cx, _| {
        if navigable.navigation.get() == Some(id) && !navigable.is_closed.get() {
            navigable.navigation.set(None);
            let policies = match &coming.made {
                Some(made) => made.policies.inherit(),
                None => cx.world.info(parent.document.get()).policies().inherit(),
            };
            show(cx, &navigable, Source::from(address, markup, policies).with(coming), Some(&parent));
        }
    });
}

/// What the `srcdoc` of a frame says.
fn markup_of(cx: &Cx, node: NodeId) -> Option<String> {
    mutation::attr(cx, node, "srcdoc").filter(|_| super::html_name(cx, node) == "iframe")
}

fn load_now(cx: &mut Cx, navigable: &Rc<Navigable>, node: NodeId, load: FrameLoad, parent: &Rc<Window>) {
    let FrameLoad { is_new, url, policy } = load;
    let kind = kind_for(cx, navigable);
    if let Some(text) = markup_of(cx, node) {
        // As for others, only a frame of the same origin hears of this before.
        if let Some(window) = navigable.window().filter(|window| !is_new && window.origin == parent.origin) {
            let address = Url::parse("about:srcdoc").expect("this is a valid address");
            let going = Going::to(address, kind.clone(), false);
            let goes_on = cx.in_realm(parent.realm, |cx| navigation::may_go(cx, &window, going));
            if !goes_on || navigable.is_closed.get() {
                return;
            }
        }
        cancel(cx, navigable);
        return show_markup(cx, navigable, text, parent, Coming { kind, ..Coming::default() });
    }
    let url = url.filter(|url| !is_inside_itself(cx, navigable, url));
    let is_blank = |url: &Url| url.as_str().starts_with("about:blank");
    match url {
        Some(url) if url.scheme() == "javascript" => {
            cx.in_realm(parent.realm, |cx| run_address(cx, navigable, url, Some((node, is_new))));
        }
        Some(url) if !(is_new && is_blank(&url)) => {
            let trip = Trip { kind: Some(kind), referrer_policy: policy, ..Trip::default() };
            cx.in_realm(parent.realm, |cx| navigate_with(cx, navigable, url, trip));
        }
        _ if is_new => loaded(cx, navigable, navigable.is_leaving()),
        _ => {
            let blank = Url::parse("about:blank").expect("this is a valid address");
            let trip = Trip { kind: Some(kind), ..Trip::default() };
            cx.in_realm(parent.realm, |cx| navigate_with(cx, navigable, blank, trip));
        }
    }
}

/// What scripts that send a window elsewhere now do to its history. Nobody goes
/// back to a document that was not even loaded. What the user clicks is always
/// a step of its own.
pub fn kind_for(cx: &Cx, navigable: &Navigable) -> Kind {
    let is_loaded = |window: Rc<Window>| {
        let is_in = |step| window.timeline.has_reached(step);
        // Empty documents are there at once, without an event for it.
        cx.world.info(window.document.get()).ready.get() == ReadyState::Complete
            && (is_in(Step::LoadEnd) || !is_in(Step::LoadStart))
            // `pageshow` comes before a document counts as completely loaded.
            && !window.scripts.is_showing.get()
    };
    let is_there = !navigable.is_initial.get() && navigable.window().is_some_and(is_loaded);
    if is_there { Kind::New } else { Kind::Replace }
}

/// What an element wants links and frames to tell about the page.
pub fn referrer_policy(cx: &Cx, node: NodeId) -> ReferrerPolicy {
    let name = mutation::attr(cx, node, "referrerpolicy");
    name.and_then(|name| ReferrerPolicy::from_name(&name)).unwrap_or_default()
}

/// Whether a window would show what is around it.
fn is_inside_itself(cx: &Cx, navigable: &Navigable, url: &Url) -> bool {
    let mut url = url.clone();
    url.set_fragment(None);
    navigable.around().any(|around| {
        around.window().is_some_and(|window| {
            let mut own = cx.world.info(window.document.get()).url.borrow().clone();
            own.set_fragment(None);
            own == url && url.scheme() != "about"
        })
    })
}

/// The `src` or `srcdoc` of a container changed.
pub fn source_changed(cx: &mut Cx, node: NodeId, attribute: &str) {
    let Some(navigable) = cx.world.navigable_in(node) else { return };
    if attribute == "srcdoc" || mutation::attr(cx, node, "srcdoc").is_none() {
        load_attributes(cx, &navigable, node, false);
    }
}

/// A container is no longer in a document:
/// <https://html.spec.whatwg.org/multipage/document-sequences.html#destroy-a-child-navigable>
pub fn disconnected(cx: &mut Cx, node: NodeId) {
    if let Some(navigable) = cx.world.navigable_in(node) {
        // The empty document that a frame starts with hears nothing of this.
        let is_told = !navigable.is_initial.get();
        end(cx, &navigable, is_told);
    }
}

pub fn close(cx: &mut Cx, navigable: &Rc<Navigable>) {
    end(cx, navigable, true);
}

fn end(cx: &mut Cx, navigable: &Rc<Navigable>, is_told: bool) {
    if navigable.is_closed.replace(true) {
        return;
    }
    if let Some(node) = navigable.container {
        set_holds_document(cx, node, false);
    }
    session::discard_frame(cx, navigable);
    navigable.entries.forget_edits();
    if let Some(window) = navigable.window() {
        navigation::gone(cx, &window);
    }
    cancel(cx, navigable);
    cx.world.navigables.borrow_mut().retain(|n| !Rc::ptr_eq(n, navigable));
    if let Some(window) = navigable.window() {
        leave(cx, &window, is_told);
        cx.world.clone().close_realm(cx.vm, &window);
    }
    // Two windows may have opened each other.
    navigable.opener.take();
    if let Some(tab) = cx.world.embedder.own_tab() {
        tab.lose_frame(navigable.serial);
    }
    cx.world.embedder.wake_after(std::time::Duration::ZERO);
}

/// Gives up going elsewhere, here and in what is inside:
/// <https://html.spec.whatwg.org/multipage/document-lifecycle.html#nav-stop>
/// Returns whether the caller can continue cleanup on the same stream.
pub fn stop(cx: &mut Cx, navigable: &Rc<Navigable>) -> bool {
    let window = navigable.window();
    let stream = window.as_ref().map(|w| w.scripts.rewrites.get());
    let current = || {
        window.as_ref().is_none_or(|w| navigation::is_active(w) && Some(w.scripts.rewrites.get()) == stream)
    };
    let can_stop = window.as_ref().is_none_or(|window| navigation::can_stop(window));
    if can_stop {
        call_off(cx, navigable);
        if Rc::ptr_eq(navigable, &cx.world.main()) {
            cx.world.embedder.stop_navigating();
        }
    }
    if let Some(window) = &window {
        window.scripts.restore.set(None);
        if can_stop {
            navigation::abort_while(cx, window, current);
        }
    }
    if !current() {
        return false;
    }
    for child in cx.world.children(navigable) {
        if stop(cx, &child)
            && let Some(window) = child.window().filter(|w| w.scripts.frame_load.get().is_some())
        {
            cx.in_realm(window.realm, script::abort_parser);
        }
        if !current() {
            return false;
        }
    }
    true
}

pub(super) fn cancel(cx: &mut Cx, navigable: &Navigable) {
    navigable.planned.set(None);
    if let Some(id) = navigable.navigation.take() {
        cx.world.cancel(id);
    }
}

/// The same if nothing else comes in its place, so that all who waited for that
/// have to look again.
pub(super) fn call_off(cx: &mut Cx, navigable: &Rc<Navigable>) {
    cancel(cx, navigable);
    cx.world.embedder.wake_after(std::time::Duration::ZERO);
    if navigable.is_untold.get() {
        let navigable = navigable.clone();
        cx.world.clone().queue_for(None, Vec::new(), move |cx, _| stayed(cx, &navigable));
    }
}

/// A document that was about to be left stays after all. If it loaded in the
/// meantime, the element around hears of that now.
fn stayed(cx: &mut Cx, navigable: &Rc<Navigable>) {
    let is_loaded =
        |window: Rc<Window>| cx.world.info(window.document.get()).ready.get() == ReadyState::Complete;
    if !navigable.is_going() && navigable.window().is_some_and(is_loaded) && navigable.is_untold.take() {
        tell(cx, navigable);
    }
}

/// What a lazy frame would show is not wanted anymore, as it goes elsewhere.
fn forget_lazy(cx: &Cx, navigable: &Navigable) {
    if let Some(node) = navigable.container {
        loads::forget_frame(cx, node);
    }
}

/// A form navigates soon, unless something else does until then:
/// <https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#planned-navigation>
pub fn plan(
    cx: &Cx,
    form: NodeId,
    replaces: bool,
    navigable: Rc<Navigable>,
    values: Vec<Value>,
    navigate: impl FnOnce(&mut Cx, &Rc<Navigable>) + 'static,
) {
    // A submission with a submit event supersedes what its listeners planned,
    // whatever the target. The standard also says so for `submit()`, but in
    // every other browser a script can submit one form to several windows.
    if replaces {
        forget_plans(cx, form);
    }
    let (target, source) = (navigable.window(), cx.window());
    let leaves = target.as_ref().map(|window| window.document.get());
    let plan = Some(Plan { id: cx.world.next_id(), form, leaves });
    navigable.planned.set(plan);
    forget_lazy(cx, &navigable);
    // Both the document with the form and that in the target may be gone until then.
    cx.world.queue_for(None, values, move |cx, _| {
        if navigable.planned.get() == plan {
            navigable.planned.set(None);
            let was_planned = navigable.is_due.replace(true);
            cx.in_realm(source.realm, |cx| navigate(cx, &navigable));
            navigable.is_due.set(was_planned);
        }
        stayed(cx, &navigable);
        // The document that is there may have waited for this.
        cx.world.embedder.wake_after(std::time::Duration::ZERO);
    });
}

fn forget_plans(cx: &Cx, form: NodeId) {
    for navigable in cx.world.navigables.borrow().iter() {
        if navigable.planned.get().is_some_and(|plan| plan.form == form) {
            navigable.planned.set(None);
        }
    }
}

/// The document of a window goes away:
/// <https://html.spec.whatwg.org/multipage/document-lifecycle.html#unload-a-document>
///
/// Returns when its scripts were told, and when they were done with that, if
/// they are to hear of it at all.
fn leave(cx: &mut Cx, window: &Rc<Window>, is_told: bool) -> (Instant, Instant) {
    // Most of the time, nobody has seen the first document of a window.
    let is_unknown =
        !is_told || window.navigable.is_initial.get() && cx.listeners(window.this.into()).is_empty();
    let mut before = Instant::now();
    window.is_leaving.set(true);
    window::telling(cx, window, |cx| {
        if is_unknown {
            return;
        }
        let fields = [("persisted", Value::FALSE)];
        let hide = events::create(cx, "PageTransitionEvent", "pagehide", [true, true, false], &fields);
        events::dispatch_as(cx, window.this.into(), hide, true);
        window.put_away(cx, true);
        view_transition::left(cx, window);
        before = Instant::now();
        let unload = events::create(cx, "Event", "unload", [false; 3], &[]);
        events::dispatch_as(cx, window.this.into(), unload, true);
    });
    let after = Instant::now();
    cx.in_realm(window.realm, |cx| loads::give_up(cx, window));
    let children: Vec<_> = {
        let tree = cx.world.document.borrow();
        let is_inside =
            |n: &&Rc<Navigable>| n.container.is_some_and(|c| tree.owner(c) == window.document.get());
        cx.world.navigables.borrow().iter().filter(is_inside).cloned().collect()
    };
    for child in children {
        close(cx, &child);
    }
    fullscreen::unloading(cx, window);
    super::pointer_lock::unloading(cx, window);
    cx.world.close_window(window);
    (before, after)
}

/// Where a new document comes from.
struct Source {
    origin: Origin,
    markup: Markup,
    feed: Option<(u64, super::feed::Feed)>,
    /// Only successful HTML responses can be revisited with form edits.
    can_restore_edits: bool,
    /// Whether the script of a `javascript:` address made it, so that it takes
    /// the place of the document there without anyone going anywhere.
    is_written: bool,
}

impl Source {
    fn from(url: Url, markup: Markup, policies: Policies) -> Self {
        let origin = Origin {
            url,
            referrer: String::new(),
            content_type: markup.content_type.clone(),
            encoding: markup.encoding,
            last_modified: None,
            refresh: None,
            speculation: None,
            language: None,
            serial: session::next_serial(),
            coming: Coming::default(),
            policies: Arc::new(policies),
            client: None,
            load: None,
        };
        Self { origin, markup, feed: None, can_restore_edits: false, is_written: false }
    }

    fn with(mut self, coming: Coming) -> Self {
        self.origin.coming = coming;
        self
    }
}

/// Puts a new document into a window, in place of the one that is there.
/// `creator` gives its origin to those that have none of their own.
fn show(cx: &mut Cx, navigable: &Rc<Navigable>, source: Source, creator: Option<&Rc<Window>>) {
    let Source { mut origin, markup, feed, can_restore_edits, is_written } = source;
    navigable.is_untold.set(false);
    let is_xml = files::is_xml(&origin.content_type);
    let old = navigable.window();
    let is_first = old.is_none();
    let mut left = None;
    let mut saved = None;
    let mut captured = None;
    if let Some(old) = &old {
        if !navigable.is_initial.get() {
            saved = navigable.entries.snapshot(cx, old, &origin.coming.kind);
        }
        let is_own = match creator.filter(|_| origin.url.scheme() == "about") {
            Some(creator) => {
                origin.coming.made.as_ref().map_or(&creator.origin, |made| &made.origin) == &old.origin
            }
            None => origin.url.origin() == old.origin,
        };
        let is_direct = origin.load.as_ref().is_none_or(|load| load.is_direct);
        let to = (is_own && is_direct).then(|| (origin.url.clone(), origin.coming.kind.clone()));
        navigation::swap(cx, old, to, false);
        captured = old.view.take_captured().map(|captured| (captured, old.origin.clone()));
        if navigable.is_closed.get() {
            cx.world.clone().close_realm(cx.vm, old);
            return;
        }
        let info = cx.world.info(old.document.get());
        let (before, after) = leave(cx, old, true);
        // A `<meta>` may have changed it since the document came.
        let policy = info.policies().referrer();
        for entry in navigable.entries.all.borrow_mut().iter_mut().filter(|e| e.document == old.serial) {
            entry.referrer_policy = policy;
        }
        left = (!navigable.is_initial.get()).then(|| (before, after, old.origin.clone()));
        if navigable.is_closed.get() {
            cx.world.clone().close_realm(cx.vm, old);
            return;
        }
    }
    let is_initial = navigable.is_initial.replace(false) && !navigable.is_settled.replace(false);
    let document = {
        let mut tree = cx.world.document.borrow_mut();
        let document =
            tree.create(NodeData::Document(DocumentKind { xml: is_xml, ..DocumentKind::default() }));
        tree.set_owner(document, document);
        document
    };
    // The others with nothing in them are loaded like any page.
    let is_blank = markup.text.is_empty() && origin.url.as_str().starts_with("about:blank");
    let words = navigable.container.and_then(|node| mutation::attr(cx, node, "sandbox"));
    let mut sandbox = navigable.sandbox.get();
    if let Some(words) = words {
        sandbox = sandbox.and(Sandbox::parse(words.split_ascii_whitespace()));
    }
    if let Some(around) = navigable.parent.as_ref().and_then(|parent| parent.window()) {
        sandbox = sandbox.and(around.sandbox);
        origin.policies.inside(&cx.world.info(around.document.get()).policies());
    }
    // Those that others go to know what a request for them would tell.
    let is_asked_for = !is_first && origin.url.as_str() != "about:srcdoc";
    if let Some(creator) = creator.filter(|_| !is_written && !is_asked_for) {
        let info = cx.world.info(creator.document.get());
        let (from, policy) = (info.client(), info.policies().referrer());
        // What a window shows before anything else tells all.
        origin.referrer = match is_first {
            true => info.url.borrow().to_string(),
            false => policy.referrer(&from, &from).map(String::from).unwrap_or_default(),
        };
    }
    if is_blank {
        fill_blank(&mut cx.world.document.borrow_mut(), document);
    }
    let place = window::Slot { navigable, document, creator, sandbox, old: old.map(|old| (old, is_initial)) };
    // Others must not find out that something was here.
    let left = left.filter(|_| origin.load.as_ref().is_none_or(|load| load.is_direct));
    let edits = navigable.entries.take_edits(&origin);
    let window = window::create(cx, place, origin);
    if let Some(saved) = saved.filter(|_| !navigable.is_closed.get()) {
        navigable.entries.remember(saved);
    }
    if let Some((before, after, _)) = left.filter(|(_, _, old)| *old == window.origin) {
        window.timeline.was_left(before, after);
    }
    // A sandbox can still make it one of another origin.
    if let Some((captured, _)) = captured.filter(|(_, origin)| *origin == window.origin) {
        window.view.give_captured(captured);
    }
    let options = spook_html::Options { shadow_roots: true, scripting: window.scripts_run() };
    let parser = if is_blank {
        None
    } else if is_xml {
        Some(AnyParser::Xml(Box::new(spook_html::XmlParser::new(&markup.text, document))))
    } else {
        let mut parser = spook_html::Parser::new(&markup.text, document, options);
        if !Markup::needs_doctype(&markup.content_type, &cx.world.info(document).url.borrow()) {
            parser.needs_no_doctype();
        }
        if let Some((id, feed)) = feed {
            parser.keep_open();
            window.scripts.frame_load.set(Some(id));
            window.scripts.feed.replace(Some(feed));
        }
        Some(AnyParser::Html(Box::new(parser)))
    };
    match parser {
        Some(parser) => {
            script::start(&cx.world, &window, parser);
            // A sandbox can give the new document a different origin even at the same URL.
            if can_restore_edits && window.origin.is_tuple() {
                window.scripts.can_restore_edits.set(true);
                if let Some(edits) = edits.filter(|edits| edits.origin == window.origin) {
                    window.scripts.restore.set(Some(edits.controls));
                }
            }
            cx.world.embedder.wake_after(std::time::Duration::ZERO);
        }
        None => cx.world.info(document).ready.set(ReadyState::Complete),
    }
}

/// The elements that even an empty document has.
fn fill_blank(tree: &mut Document, document: NodeId) {
    let mut parser = spook_html::Parser::new("", document, spook_html::Options::default());
    let outer = tree.set_current(document);
    while parser.run(tree) != spook_html::Step::Done {}
    tree.set_current(outer);
}

/// Shows what the address of a document inside of another names, unless that was
/// scrolled already. `load` comes after it, so listeners see where that is:
/// <https://html.spec.whatwg.org/multipage/browsing-the-web.html#try-to-scroll-to-the-fragment>
pub fn bring_to_fragment(cx: &mut Cx, navigable: &Rc<Navigable>, is_leaving: bool) {
    // The host scrolls the page itself.
    if Rc::ptr_eq(navigable, &cx.world.main()) {
        return;
    }
    let Some(window) = navigable.window() else { return };
    let text = navigable.text.borrow().clone();
    if !window.view.awaits_fragment() {
        return;
    }
    let info = cx.world.info(window.document.get());
    let (url, stays) = (info.url.borrow().clone(), info.policies().starts_at_top());
    let text = text.filter(|_| !is_leaving);
    if text.is_some_and(|text| go_to_text(cx, &window, &text) != Sight::Missing) || stays {
        return;
    }
    let Some(fragment) = url.fragment() else { return };
    let is_manual = window.navigation.was_traversal()
        && navigable.entries.current().is_some_and(|entry| entry.manual_scroll.get());
    if !is_manual {
        location::reveal_target(cx, &window, fragment);
        window.view.scroll_to_fragment(fragment);
    }
}

/// Tells the container that its document is loaded:
/// <https://html.spec.whatwg.org/multipage/iframe-embed-object.html#iframe-load-event-steps>
///
/// One that was about to go elsewhere before that does not count.
pub fn loaded(cx: &mut Cx, navigable: &Rc<Navigable>, was_leaving: bool) {
    if Rc::ptr_eq(navigable, &cx.world.main()) {
        return;
    }
    // Listeners may have made what the address names.
    bring_to_fragment(cx, navigable, was_leaving);
    navigable.text.take();
    navigable.is_untold.set(was_leaving);
    if !was_leaving {
        tell(cx, navigable);
    }
}

/// Fires `load` at the element around a window.
fn tell(cx: &mut Cx, navigable: &Rc<Navigable>) {
    let Some(container) = navigable.container else { return };
    let window = navigable.window();
    if window.as_ref().is_some_and(|window| window.scripts.is_muted.get()) {
        cx.world.embedder.wake_after(std::time::Duration::ZERO);
        return;
    }
    if let Some(around) = cx.world.window_for(container)
        && !navigable.is_closed.get()
    {
        let announce = |is_announced| {
            window.iter().for_each(|window| window.scripts.is_announced.set(is_announced));
        };
        announce(true);
        cx.world.told.set(true);
        cx.in_realm(around.realm, |cx| events::fire_at(cx, container, "load", false, false));
        announce(false);
        cx.world.embedder.wake_after(std::time::Duration::ZERO);
    }
}

/// Scrolls to text that an address names, after opening what hides it.
pub fn go_to_text(cx: &mut Cx, window: &Window, directives: &str) -> Sight {
    let sight = window.view.go_to_text(directives);
    let Sight::Hidden(node) = sight else { return sight };
    cx.in_realm(window.realm, |cx| reveal::uncover(cx, node));
    match window.view.go_to_text(directives) {
        // A listener took it away, or keeps it closed.
        Sight::Missing => sight,
        sight => sight,
    }
}

/// Whether no other page can reach a window, or tell when it scrolls.
fn is_alone(cx: &Cx, navigable: &Rc<Navigable>) -> bool {
    let is_near = |other: &Rc<Navigable>| {
        other.is_top()
            && !Rc::ptr_eq(other, navigable)
            && !other.is_closed.get()
            && other.group.get() == navigable.group.get()
    };
    !is_near(&cx.world.main()) && !cx.world.navigables.borrow().iter().any(is_near)
}

/// Whether a window has something to do with another: it is a page, one inside
/// of its own, or in a document that it could change anyway. Otherwise any page
/// could put something else into the frames of one that it opened, where
/// nobody would notice.
fn may_reach(source: &Rc<Window>, target: &Rc<Navigable>) -> bool {
    let is_own = |other: &Rc<Navigable>| Rc::ptr_eq(other, &source.navigable);
    let is_known =
        |other: Rc<Navigable>| is_own(&other) || other.window().is_some_and(|w| w.origin == source.origin);
    target.is_top() || is_known(target.clone()) || target.around().any(is_known)
}

/// Whether a frame would take the page around it away from the user, who did
/// nothing in the frame. Advertisements do that. Other browsers do not let them
/// either, unless the page says so or stays on its site, as after signing in.
fn takes_away(source: &Rc<Window>, target: &Rc<Navigable>, url: Option<&Url>) -> bool {
    if source.navigable.is_top() || !Rc::ptr_eq(target, &source.navigable.top()) {
        return false;
    }
    let Some(top) = target.window() else { return false };
    source.sandbox.is_open()
        && source.origin != top.origin
        && !source.user.has_been_active()
        && url.is_none_or(|url| !spook_net::is_same_site(url, &top.address))
}

/// Whether a window is in no sandbox that keeps it from navigating another:
/// <https://html.spec.whatwg.org/multipage/browsing-the-web.html#allowed-to-navigate>
pub fn may_navigate(source: &Rc<Window>, target: &Rc<Navigable>, url: Option<&Url>) -> bool {
    if !may_reach(source, target) || takes_away(source, target, url) {
        return false;
    }
    let own = &source.navigable;
    let is_own = |other: &Rc<Navigable>| Rc::ptr_eq(other, own);
    if source.sandbox.is_open() || is_own(target) || target.around().any(|n| is_own(&n)) {
        return true;
    }
    if Rc::ptr_eq(target, &own.top()) {
        return source.sandbox.allows(Sandbox::TOP_NAVIGATION)
            || (source.sandbox.allows(Sandbox::TOP_NAVIGATION_BY_USER) && source.user.is_active());
    }
    target.is_top() && target.maker.borrow().upgrade().is_some_and(|maker| is_own(&maker))
}

/// The same for scripts that set a location, which hear about it:
/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#location-object-navigate>
pub fn navigate_or_throw(cx: &mut Cx, navigable: &Rc<Navigable>, url: Url, replace: bool) -> JsResult<()> {
    if !may_navigate(&cx.window(), navigable, Some(&url)) {
        return cx.throw("SecurityError", "The page may not navigate this window");
    }
    navigate(cx, navigable, url, replace);
    Ok(())
}

/// Goes to an address on behalf of the running script:
/// <https://html.spec.whatwg.org/multipage/browsing-the-web.html#navigate>
pub fn navigate(cx: &mut Cx, navigable: &Rc<Navigable>, url: Url, replace: bool) {
    navigate_with(cx, navigable, url, Trip::new(replace));
}

pub fn navigate_with(cx: &mut Cx, navigable: &Rc<Navigable>, url: Url, trip: Trip) {
    let source = cx.window();
    if navigable.tab.is_some() && matches!(url.scheme(), "http" | "https" | "file") {
        let mut request = Request::get(url, cx.world.info(source.document.get()).client());
        request.referrer_policy = trip.referrer_policy;
        return send(cx, navigable, request, trip);
    }
    let Some(target) = navigable.window().filter(|_| may_navigate(&source, navigable, Some(&url))) else {
        return;
    };
    if url.scheme() == "javascript" {
        return run_address(cx, navigable, url, None);
    }
    if is_fragment_of(cx, &target, &url) {
        return navigate_to_fragment(cx, &source, &target, url, trip);
    }
    let mut request = Request::get(url, cx.world.info(source.document.get()).client());
    request.referrer_policy = trip.referrer_policy;
    send(cx, navigable, request, trip);
}

/// Whether an address is another part of what a window shows already.
fn is_fragment_of(cx: &Cx, target: &Window, url: &Url) -> bool {
    let info = cx.world.info(target.document.get());
    url.fragment().is_some() && location::is_same_document(url, &info.url.borrow())
}

/// The target hears of this whatever the origin of the source, unlike of
/// navigations that leave its document. It learns nothing from the event that
/// `hashchange` would not tell, and the source does not hear of it at all.
fn navigate_to_fragment(cx: &mut Cx, source: &Window, target: &Rc<Window>, url: Url, trip: Trip) {
    let is_own = source.origin == target.origin;
    cx.in_realm(target.realm, |cx| location::go_to_fragment(cx, url, trip, is_own));
}

/// Submits a form without a body, which stays in the document if only the
/// fragment of its address is new.
pub fn send_form(cx: &mut Cx, navigable: &Rc<Navigable>, request: Request, trip: Trip) {
    let source = cx.window();
    if let Some(target) = navigable.window()
        && is_fragment_of(cx, &target, &request.url)
    {
        if !navigable.is_closed.get() && may_navigate(&source, navigable, Some(&request.url)) {
            navigate_to_fragment(cx, &source, &target, request.url, trip);
        }
        return;
    }
    send(cx, navigable, request, trip);
}

/// Loads the document that answers a request.
pub fn send(cx: &mut Cx, navigable: &Rc<Navigable>, mut request: Request, trip: Trip) {
    // As in other browsers, nothing happens then. It would not be opened anyway.
    let is_local = |url: &Url| url.scheme() == "file";
    if is_local(&request.url) && request.client.as_ref().is_some_and(|client| !is_local(client)) {
        return;
    }
    request.place = navigable.parent.as_ref().and_then(|parent| parent.window()).map(|w| w.view.place());
    let source = cx.window();
    let mut text = TextRequest {
        directives: location::take_directives(&mut request.url),
        is_by_user: trip.finds_text || source.user.is_active(),
        asker: Some(source.origin.clone()),
    };
    if let Some(spot) = &navigable.tab {
        let replace = trip.kind == Some(Kind::Replace);
        if !(source.sandbox.is_open() || source.sandbox.allows(Sandbox::POPUPS_ESCAPE)) {
            return;
        }
        if spot.is_page() {
            request.mode = Mode::Navigate;
            request.destination = Destination::Document;
            request.cause = policy::cause(cx, None);
            request.policies = Some(cx.world.info(source.document.get()).policies());
            spot.tab.send(Errand::Navigate { request, replace, text });
        } else if request.body.is_none() {
            spot.navigate_frame(&source, request.url, replace);
        }
        return;
    }
    let Some(target) = navigable.window() else { return };
    // What is about to be left can no longer choose where to go.
    if navigable.is_closed.get()
        || target.is_unloading()
        || !may_navigate(&source, navigable, Some(&request.url))
    {
        return;
    }
    let is_own = source.origin == target.origin;
    let kind = trip.kind.clone().unwrap_or_else(|| {
        // What a form sends there can lead to something else.
        let is_same = is_own
            && request.body.is_none()
            && *cx.world.info(target.document.get()).url.borrow() == request.url;
        if is_same { Kind::Replace } else { Kind::New }
    });
    // Nobody can go back to where nothing was.
    let kind = if navigable.is_initial.get() && kind == Kind::New { Kind::Replace } else { kind };
    let is_known = matches!(request.url.scheme(), "about" | "blob" | "data" | "file" | "http" | "https");
    if is_own && is_known && !matches!(kind, Kind::Traverse(_)) {
        let kept = navigable.entries.current().filter(|_| kind == Kind::Reload).and_then(|entry| entry.own);
        let own = trip.own.clone().or(kept);
        let form = trip.form.as_ref().filter(|_| request.body.is_some());
        let form = form.map(|entries| (**entries).clone());
        let going = Going { own, form, ..Going::to(request.url.clone(), kind.clone(), false) }.by(&trip);
        let goes_on = navigation::may_go(cx, &target, going);
        if !goes_on || navigable.is_closed.get() {
            return;
        }
    }
    let own = cx.world.info(source.document.get()).policies();
    let may_save = [&source, &target].iter().all(|window| window.sandbox.allows(Sandbox::DOWNLOADS));
    request.mode = Mode::Navigate;
    request.is_by_user = source.user.is_active();
    request.replaces = target.services.client.get().cloned();
    request.cause = policy::cause(cx, None);
    request.policies = Some(own.clone());
    request.around = navigable
        .parent
        .as_ref()
        .and_then(|n| n.window())
        .map(|w| cx.world.info(w.document.get()).policies());
    request.destination = match navigable.container.map(|node| super::html_name(cx, node)).as_deref() {
        None => Destination::Document,
        Some("frame") => Destination::Frame,
        Some("object") => Destination::Object,
        Some("embed") => Destination::Embed,
        Some(_) => Destination::Iframe,
    };
    if navigable.is_top() && Rc::ptr_eq(navigable, &cx.world.main()) {
        let replace = kind == Kind::Replace;
        target.view.navigate(Navigation::To { request, replace, own: trip.own, text });
        return;
    }
    request.files = Files::Unshown;
    let destination = request.destination;
    // Those that traverse were asked before.
    if !matches!(kind, Kind::Traverse(_)) && !window::may_leave(cx, navigable) || navigable.is_closed.get() {
        return;
    }
    cancel(cx, navigable);
    forget_lazy(cx, navigable);
    navigable.text.take();
    text.is_by_user |= source.navigable.carries_text.take();
    navigable.carries_text.set(false);
    let made = navigable.entries.made(&kind);
    let coming = Coming { kind, own: trip.own, past: None, made: made.clone() };
    let is_markup = request.url.as_str() == "about:srcdoc";
    // Only the page around a frame can ask for the text that it has for it.
    let is_foreign = is_markup
        && matches!(coming.kind, Kind::New | Kind::Replace)
        && navigable
            .parent
            .as_ref()
            .and_then(|parent| parent.window())
            .is_some_and(|w| w.origin != source.origin);
    if is_markup
        && !is_foreign
        && let Some(node) = navigable.container
        && let (Some(text), Some(parent)) = (markup_of(cx, node), cx.world.window_for(node))
    {
        return show_markup(cx, navigable, text, &parent, coming);
    }
    if request.url.scheme() == "about" {
        let id = cx.world.next_id();
        navigable.navigation.set(Some(id));
        let mut navigable = navigable.clone();
        let policy = request.referrer_policy.or(own.referrer());
        let from = request.client.as_ref().filter(|_| !own.is_nameless());
        let referrer = from.and_then(|from| policy.referrer(from, &request.url));
        let url = request.url;
        let is_due = navigable.is_due.get();
        let run = move |cx: &mut Cx, _: &[Value]| {
            if navigable.navigation.get() == Some(id) && !navigable.is_closed.get() {
                navigable.navigation.set(None);
                let policies = made.as_ref().map_or(&*own, |made| &made.policies).inherit();
                if is_foreign || !is_wanted(cx, &navigable, &policies, &url) {
                    return fail(cx, &navigable);
                }
                if navigable.is_top() {
                    policies.set_openers(opener_policies(cx, &source).unwrap_or_default());
                    let origin = made.as_ref().map_or(&source.origin, |made| &made.origin).clone();
                    let new = Arrival { policies: &policies, url: &url, origin, referrer: "", is_own };
                    if is_separated(cx, &navigable, new, &[]) == Some(true) {
                        navigable = separate(cx, &navigable);
                    }
                }
                let mut new = Source::from(url, Markup::default(), policies).with(coming);
                new.origin.referrer = referrer.map(String::from).unwrap_or_default();
                show(cx, &navigable, new, Some(&source));
                loaded(cx, &navigable, navigable.is_leaving());
            }
        };
        if is_due {
            run(cx, &[]);
        } else {
            cx.world.clone().queue_for(None, Vec::new(), run);
        }
        return;
    }
    let blob_policies = cx.world.commons.shared.blobs.policies(&request.url);
    let fragment = request.url.fragment().map(str::to_owned);
    let answered = navigable.clone();
    // Where a document goes by itself is not for the one around it to know.
    let around = navigable.parent.as_ref().and_then(|parent| parent.window());
    let started = Instant::now();
    let asked = Request { body: None, ..request.clone() };
    let asks =
        around.filter(|window| Rc::ptr_eq(window, &source)).map(|window| (window, Load::start(&request)));
    // What is in a sandbox has nobody.
    let words = navigable.container.and_then(|node| mutation::attr(cx, node, "sandbox"));
    let sandbox = words.map_or(Sandbox::OPEN, |words| Sandbox::parse(words.split_ascii_whitespace()));
    let is_apart = !sandbox.and(navigable.sandbox.get()).allows(Sandbox::SAME_ORIGIN);
    let reserved = (!is_apart).then(|| {
        let old = target.clone();
        let is_empty = navigable.is_initial.get() && old.origin == request.url.origin();
        service_workers::reserve(cx, is_empty.then_some(&*old), request.replaces.clone())
    });
    request.controller = reserved.clone().map_or(Control::Nobody, |reserved| Control::By(reserved));
    let known = Rc::new(Cell::new(None));
    let expected = known.clone();
    let was_ahead = Rc::new(Cell::new(false));
    let came_ahead = was_ahead.clone();
    let arrived =
        move |cx: &mut Cx, result: Result<Response, String>, mut stream: Option<&mut FrameStream>| {
            let mut navigable = answered;
            // Files that cannot be shown are not a part of the page.
            let is_shown = |response: &Response| {
                let kind = response.mime_type();
                !response.is_ok() || files::is_shown(&kind) || markup::is_film(&kind)
            };
            // Elsewhere those are saved, except where the page has something else to
            // show, or where others show it in the frame.
            let is_file = |response: &Response| {
                files::is_attached(response)
                    || !is_shown(response)
                        && match destination {
                            Destination::Object | Destination::Embed => false,
                            Destination::Document => true,
                            _ => response.mime_type() != "application/pdf",
                        }
            };
            let asks = asks.filter(|_| result.as_ref().is_ok_and(is_shown) || result.is_err());
            if let Some((window, load)) = asks {
                let load = load.end(&result);
                if let Some(stream) = stream.as_deref_mut() {
                    stream.report_at_end(&window, load);
                } else {
                    window.timeline.heard(load);
                }
            }
            // It may have been stopped by now.
            if navigable.is_closed.get() || navigable.navigation.get() != expected.get() {
                return;
            }
            navigable.navigation.set(None);
            let mut response = match result {
                // Nothing to show, so what is there stays.
                Ok(response) if matches!(response.status, 204 | 205) => return stayed(cx, &navigable),
                Ok(response) if is_file(&response) => {
                    if may_save {
                        cx.world.embedder.save(response);
                    }
                    return stayed(cx, &navigable);
                }
                Ok(response) => response,
                Err(_) => return fail(cx, &navigable),
            };
            if let Some(node) = waiting_object(cx, &navigable) {
                let kind = response.mime_type();
                if !response.is_ok() || !is_shown(&response) {
                    return fail(cx, &navigable);
                }
                // Pictures have a size of their own, and no window.
                if kind.starts_with("image/") {
                    close(cx, &navigable);
                    set_shows_picture(cx, node, true);
                    return loads::picture_came(cx, node, response);
                }
            }
            // What has no server of its own is held to what its creator is.
            let policies = match response.url.scheme() {
                "blob" => blob_policies.as_deref().map(Policies::inherit).unwrap_or_default(),
                "data" => made.as_ref().map_or(&*own, |made| &made.policies).inherit(),
                _ => response.policies(),
            };
            let referrer = response.referrer.as_ref().map(Url::to_string).unwrap_or_default();
            let first_url = response.before.first().map_or(&response.url, |(url, _)| url);
            if !is_wanted(cx, &navigable, &policies, first_url) {
                return fail(cx, &navigable);
            }
            if navigable.is_top() {
                let (url, origin) = (&response.url, response.url.origin());
                let new = Arrival { policies: &policies, url, origin, referrer: &referrer, is_own };
                match is_separated(cx, &navigable, new, &response.before) {
                    Some(true) => navigable = separate(cx, &navigable),
                    Some(false) => {}
                    None => {
                        navigable = separate(cx, &navigable);
                        return fail(cx, &navigable);
                    }
                }
            }
            if !may_be_inside(&navigable, &response, &policies) {
                policy::report_unshown(cx, &policies, &response.url);
                return fail(cx, &navigable);
            }
            // A redirect can name something else to go to.
            let named = location::take_directives(&mut response.url);
            response.before.iter_mut().for_each(|(url, _)| _ = location::take_directives(url));
            let goes_elsewhere = response.url.fragment().is_some_and(|own| Some(own) != fragment.as_deref());
            if named.is_some() || goes_elsewhere {
                text.directives = named;
            } else if response.url.fragment().is_none() {
                response.url.set_fragment(fragment.as_deref());
            }
            if navigable.is_top() && text.is_by_user {
                let may = response.is_ok()
                    && matches!(response.mime_type().as_str(), "text/html" | "text/plain")
                    && !policies.starts_at_top()
                    && policies.sandbox().allows(Sandbox::SAME_ORIGIN)
                    && (text.asker == Some(response.url.origin()) || is_alone(cx, &navigable));
                navigable.carries_text.set(text.directives.is_none());
                navigable.text.replace(text.directives.filter(|_| may));
            }
            let around = encoding_around(cx, &navigable, &response.url, &policies);
            let mut feed = None;
            let markup = match stream {
                Some(stream) => {
                    let load = Navigated::new(&asked, started, &response);
                    let (markup, input) = stream.begin(&mut response, around, load.clone());
                    feed = Some((stream.id, input, load));
                    markup
                }
                None => markup::read_inside(&response, around),
            };
            let mut new = Source::from(response.url.clone(), markup, policies).with(coming);
            new.can_restore_edits = response.is_ok() && new.origin.content_type == "text/html";
            new.origin.referrer = referrer;
            new.origin.client = reserved;
            new.origin.last_modified = response.header("last-modified").map(str::to_owned);
            new.origin.refresh = response.header("refresh").map(str::to_owned);
            new.origin.speculation = response.list("speculation-rules");
            new.origin.language = response.header("content-language").map(str::to_owned);
            if let Some((id, input, load)) = feed {
                new.feed = Some((id, input));
                new.origin.load = Some(load.into());
            } else if matches!(response.url.scheme(), "http" | "https") {
                let new_load = Navigated::new(&asked, started, &response);
                let load = Navigated { was_ahead: came_ahead.get(), ..new_load };
                load.ended(response.body.len());
                new.origin.load = Some(load.into());
            }
            show(cx, &navigable, new, None);
        };
    if navigable.container.is_some()
        && matches!(request.url.scheme(), "http" | "https")
        && let Some(loader) = cx.world.embedder.frame_loader()
    {
        let id = frame::start(cx, loader, request, arrived);
        known.set(Some(id));
        navigable.navigation.set(Some(id));
        return;
    }
    let ahead = if navigable.is_top() { target.view.take_prefetched(&request) } else { None };
    let (own_known, waiting) = (known.clone(), navigable.clone());
    let go_on = move |cx: &mut Cx, ahead: Option<Response>| {
        if let Some(response) = ahead {
            was_ahead.set(true);
            return arrived(cx, Ok(response), None);
        }
        let id = cx.world.request_for(None, request, Vec::new(), false, move |cx, _, result| {
            // It takes the way of other news, so that what came before is told before.
            let tell = jobs::expect(cx, Vec::new(), |cx, _, result| {
                cx.world.clone().queue_for(None, Vec::new(), move |cx, _| arrived(cx, result, None));
            });
            tell(result);
        });
        own_known.set(Some(id));
        waiting.navigation.set(Some(id));
    };
    let Some(ahead) = ahead else { return go_on(cx, None) };
    let id = cx.world.next_id();
    known.set(Some(id));
    navigable.navigation.set(Some(id));
    let navigable = navigable.clone();
    let tell = jobs::expect(cx, Vec::new(), move |cx, _, response| {
        cx.world.clone().queue_for(None, Vec::new(), move |cx, _| {
            // It may have been stopped by now.
            if navigable.navigation.get() == Some(id) && !navigable.is_closed.get() {
                go_on(cx, response);
            }
        });
    });
    std::thread::spawn(move || tell(ahead()));
}

/// The encoding of the document around, if it may be the one of what is inside:
/// <https://html.spec.whatwg.org/multipage/parsing.html#determining-the-character-encoding>
fn encoding_around(cx: &Cx, navigable: &Navigable, url: &Url, policies: &Policies) -> Option<Encoding> {
    let around = navigable.parent.as_ref()?.window()?;
    let words = navigable.container.and_then(|node| mutation::attr(cx, node, "sandbox"));
    let sandbox = words.map_or(Sandbox::OPEN, |words| Sandbox::parse(words.split_ascii_whitespace()));
    let is_own =
        sandbox.and(policies.sandbox()).allows(Sandbox::SAME_ORIGIN) && around.origin == url.origin();
    let encoding = cx.world.info(around.document.get()).encoding.get();
    // Those with two bytes for every character were never taken over.
    (is_own && encoding.for_output() == encoding).then_some(encoding)
}

/// Whether the document around a window takes in one with other policies.
fn is_wanted(cx: &Cx, navigable: &Navigable, policies: &Policies, url: &Url) -> bool {
    let around = navigable.parent.as_ref().and_then(|parent| parent.window());
    let destination = match navigable.container.map(|node| super::html_name(cx, node)).as_deref() {
        Some("frame") => Destination::Frame,
        Some("object") => Destination::Object,
        Some("embed") => Destination::Embed,
        _ => Destination::Iframe,
    };
    around.is_none_or(|around| {
        cx.world.info(around.document.get()).policies().allows_inside(policies, url, destination)
    })
}

/// Shows that something could not be loaded, without telling what.
fn fail(cx: &mut Cx, navigable: &Rc<Navigable>) {
    if let Some(node) = waiting_object(cx, navigable) {
        return fall_back(cx, navigable, node);
    }
    let address = Url::parse("data:,").expect("this is a valid address");
    let markup = Markup { text: "<!DOCTYPE html><p>This cannot be shown.".to_owned(), ..Markup::default() };
    show(cx, navigable, Source::from(address, markup, Policies::default()), None);
}

/// <https://html.spec.whatwg.org/multipage/document-lifecycle.html#the-x-frame-options-header>
fn may_be_inside(navigable: &Navigable, response: &Response, policies: &Policies) -> bool {
    if navigable.is_top() {
        return true;
    }
    let around: Vec<url::Origin> =
        navigable.around().filter_map(|n| Some(n.window()?.origin.clone())).collect();
    if let Some(is_allowed) = policies.allows_ancestors(&response.url, &around) {
        return is_allowed;
    }
    let headers = response.headers.iter().filter(|(name, _)| name.eq_ignore_ascii_case("x-frame-options"));
    let mut options: Vec<String> = headers
        .flat_map(|(_, value)| value.split(','))
        .map(|option| option.trim().to_ascii_lowercase())
        .collect();
    options.sort();
    options.dedup();
    let origin = response.url.origin();
    match options.as_slice() {
        [one] if one == "deny" => false,
        [one] if one == "sameorigin" => around.iter().all(|around| *around == origin),
        [_] | [] => true,
        // Who contradicts themselves means at least one of them.
        many => !many.iter().any(|option| matches!(option.as_str(), "deny" | "allowall" | "sameorigin")),
    }
}

/// <https://html.spec.whatwg.org/multipage/browsing-the-web.html#the-javascript:-url-special-case>
///
/// It can come from the element that shows the window, which may be new.
fn run_address(cx: &mut Cx, navigable: &Rc<Navigable>, url: Url, element: Option<(NodeId, bool)>) {
    let (initiator, cause) = (cx.window(), policy::cause(cx, element.map(|(node, _)| node)));
    let Some(target) = navigable.window() else { return };
    if initiator.origin != target.origin || !target.scripts_run() {
        return;
    }
    let navigable = navigable.clone();
    let stream = target.scripts.rewrites.get();
    let is_new = element.is_some_and(|(_, is_new)| is_new);
    // The page around a frame waits for what it asked for itself. Others may be
    // gone before that runs, and nobody would then say that it is over.
    let is_awaited = navigable.parent.as_ref().and_then(|parent| parent.window());
    let is_awaited = is_awaited.is_some_and(|around| Rc::ptr_eq(&around, &initiator));
    if is_awaited {
        navigable.unstarted.update(|count| count + 1);
    }
    let before = navigable.navigation.get();
    // Something else may be in the target by then, but who asks still has to
    // hear that this is not allowed.
    cx.world.clone().queue_for(Some(&initiator.clone()), Vec::new(), move |cx, _| {
        // What was asked for after this takes its place.
        let is_late = navigable.navigation.get().is_some_and(|now| before != Some(now));
        let text = text_of_address(cx, (&initiator, &target), url, &cause, stream);
        if is_awaited {
            navigable.unstarted.update(|count| count - 1);
        }
        // What is around it may have waited for that.
        cx.world.embedder.wake_after(std::time::Duration::ZERO);
        let Some((text, going)) = text else { return };
        let is_there = navigable.window().is_some_and(|now| Rc::ptr_eq(&now, &target));
        let is_same = is_there && target.scripts.rewrites.get() == stream;
        let Some(text) = text else {
            // Nothing else comes, so what a new frame shows already is all.
            if is_new && is_same && navigable.is_initial.get() {
                loaded(cx, &navigable, navigable.is_going());
            }
            return;
        };
        if Rc::ptr_eq(&navigable, &cx.world.main())
            || navigable.planned.get().is_some()
            // A script such as `location = "…"` is text, but goes elsewhere.
            || navigable.navigation.get() != going
            || is_late
            || !is_there
        {
            return;
        }
        let address = cx.world.info(target.document.get()).url.borrow().clone();
        let markup = Markup { text, encoding: Encoding::Utf8, ..Markup::default() };
        let policies = cx.world.info(target.document.get()).policies().inherit();
        cancel(cx, &navigable);
        forget_lazy(cx, &navigable);
        let mut new = Source { is_written: true, ..Source::from(address, markup, policies) };
        new.origin.referrer.clone_from(&cx.world.info(target.document.get()).referrer.borrow());
        show(cx, &navigable, new, Some(&target));
        // Without any text, there is nothing to parse, and so no end of that.
        let is_complete =
            |window: Rc<Window>| cx.world.info(window.document.get()).ready.get() == ReadyState::Complete;
        if navigable.window().is_some_and(is_complete) {
            loaded(cx, &navigable, navigable.is_going());
        }
    });
}

/// Runs the script in a `javascript:` address. Returns the text that replaces the
/// document, if it is any, and where the window was going before. Or nothing at
/// all if the script may not run, or not anymore.
fn text_of_address(
    cx: &mut Cx,
    (initiator, target): (&Rc<Window>, &Rc<Window>),
    url: Url,
    cause: &Cause,
    stream: u64,
) -> Option<(Option<String>, Option<u64>)> {
    let url = trusted_types::check_address(cx, initiator, url, cause)?;
    let policies = cx.world.info(initiator.document.get()).policies();
    let allows = |policies: &Policies, cause: &Cause| {
        !policies.has_csp() || policies.allows_inline(Inline::Navigation, "", url.as_str(), cause)
    };
    if !allows(&policies, cause) {
        return None;
    }
    // It then runs in the target, which may not allow this either.
    let is_elsewhere = !Rc::ptr_eq(initiator, target);
    if is_elsewhere && !allows(&cx.world.info(target.document.get()).policies(), &Cause::default()) {
        return None;
    }
    // `document.open()` also stops this.
    if target.is_closed.get() || target.scripts.rewrites.get() != stream {
        return None;
    }
    let source = location::percent_decode(url.as_str().strip_prefix("javascript:").unwrap_or(""));
    let going = target.navigable.navigation.get();
    let result = cx.vm.in_realm(target.realm, |vm| vm.run_script(&source, "javascript:"));
    let text = match cx.check(result) {
        Some(value @ Value::String(_)) => cx.text(value).ok(),
        _ => None,
    };
    Some((text, going))
}

/// The window that a link, form or script means by a name:
/// <https://html.spec.whatwg.org/multipage/document-sequences.html#the-rules-for-choosing-a-navigable>
///
/// Without one, it opens a new one for `url`, and says so.
pub fn choose(cx: &mut Cx, name: &str, has_opener: bool, url: Option<&Url>) -> Option<(Rc<Navigable>, bool)> {
    let own = cx.window().navigable.clone();
    match name.to_ascii_lowercase().as_str() {
        "" | "_self" => return Some((own, false)),
        "_parent" => return Some((own.parent.clone().unwrap_or(own), false)),
        "_top" => return Some((own.top(), false)),
        "_blank" => {}
        _ => {
            if let Some(known) = find_named(cx, &own, name) {
                return Some((known, false));
            }
        }
    }
    let creator = cx.window();
    let is_apart = !creator.sandbox.allows(Sandbox::POPUPS);
    let is_known = may_be_opener(cx);
    let has_opener = has_opener && is_known;
    let name = if !is_known || name.eq_ignore_ascii_case("_blank") { String::new() } else { name.to_owned() };
    if cx.world.embedder.own_tab().is_some() {
        // A page of its own cannot be held to the sandbox of this one.
        let is_open = creator.sandbox.is_open() || creator.sandbox.allows(Sandbox::POPUPS_ESCAPE);
        if is_apart || !is_open {
            return None;
        }
        let is_wanted = creator.user.is_active();
        let tab = Tab::from_script(name);
        let asker = TabFrame::of(&cx.world, &own).filter(|_| has_opener);
        let new = NewTab { tab: tab.clone(), opener: asker, is_in_front: true, is_wanted, url: url.cloned() };
        cx.world.embedder.open_tab(new);
        user_activation::use_up(&cx.world);
        return is_wanted.then(|| (tabs::navigable(cx.vm, &cx.world.clone(), &TabFrame::page(tab)), true));
    }
    if !cx.world.embedder.opens_windows() {
        return Some((own.top(), false));
    }
    if is_apart || cx.world.navigables.borrow().len() >= MAX_WINDOWS {
        return None;
    }
    let navigable = Navigable::new(cx.vm, None, None, has_opener.then(|| own.clone()), name);
    _ = navigable.areas.set(own.session_areas(&cx.world).open(has_opener));
    navigable.group.set(if has_opener { own.top().group.get() } else { session::next_serial() });
    if !creator.sandbox.is_open() {
        *navigable.maker.borrow_mut() = Rc::downgrade(&own);
        if !creator.sandbox.allows(Sandbox::POPUPS_ESCAPE) {
            navigable.sandbox.set(creator.sandbox);
        }
    }
    cx.world.navigables.borrow_mut().push(navigable.clone());
    show_blank(cx, &navigable, &creator);
    user_activation::use_up(&cx.world);
    Some((navigable, true))
}

/// The nearest window with a name: inside, then around, then any other in the
/// same group: <https://html.spec.whatwg.org/multipage/document-sequences.html#find-a-navigable-by-target-name>
fn find_named(cx: &mut Cx, own: &Rc<Navigable>, name: &str) -> Option<Rc<Navigable>> {
    let window = cx.window();
    let has_name = |n: &Rc<Navigable>| *n.name.borrow() == name && may_reach(&window, n);
    let mut around = Some(own.clone());
    while let Some(next) = around {
        let mut inside = vec![next.clone()];
        while let Some(one) = inside.pop() {
            if has_name(&one) {
                return Some(one);
            }
            inside.extend(cx.world.children(&one).into_iter().rev());
        }
        around = next.parent.clone();
    }
    let group = own.top().group.get();
    let is_near = |n: &Rc<Navigable>| n.top().group.get() == group;
    if let Some(known) = cx.world.navigables.borrow().iter().find(|n| has_name(n) && is_near(n)) {
        return Some(known.clone());
    }
    let (opener, opened) = cx.world.embedder.known_tabs();
    let opener = opener.map(|spot| spot.tab);
    let tab = opened.into_iter().chain(opener).find(|tab| !tab.is_closed() && tab.name() == name)?;
    Some(tabs::navigable(cx.vm, &cx.world.clone(), &TabFrame::page(tab)))
}

/// Opens an address in a tab because the user asked for that, whatever the page
/// wants. Returns whether there can be others.
pub fn open_beside(cx: &mut Cx, url: Url, is_in_front: bool, policy: ReferrerPolicy) -> bool {
    if cx.world.embedder.own_tab().is_none() || !matches!(url.scheme(), "http" | "https" | "file") {
        return false;
    }
    let tab = Arc::new(Tab::default());
    let new = NewTab { tab: tab.clone(), opener: None, is_in_front, is_wanted: true, url: Some(url.clone()) };
    cx.world.embedder.open_tab(new);
    let target = tabs::navigable(cx.vm, &cx.world.clone(), &TabFrame::page(tab));
    navigate_with(cx, &target, url, Trip { referrer_policy: policy, finds_text: true, ..Trip::default() });
    true
}

/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-window-open-features-tokenize>
fn window_features(text: &str) -> Vec<(String, String)> {
    let is_space = |c: char| c.is_ascii_whitespace();
    let is_separator = |c: char| is_space(c) || matches!(c, '=' | ',');
    let mut features = Vec::new();
    let mut rest = text.trim_start_matches(is_separator);
    while !rest.is_empty() {
        let (name, after) = rest.split_at(rest.find(is_separator).unwrap_or(rest.len()));
        rest = after.trim_start_matches(is_space);
        let mut value = "";
        if rest.starts_with('=') {
            rest = rest.trim_start_matches(|c| is_space(c) || c == '=');
            (value, rest) = rest.split_at(rest.find(is_separator).unwrap_or(rest.len()));
        }
        // Some have older names as well.
        let name = match name {
            "screenx" => "left",
            "screeny" => "top",
            "innerwidth" => "width",
            "innerheight" => "height",
            name => name,
        };
        features.push((name.to_owned(), value.to_owned()));
        rest = rest.trim_start_matches(is_separator);
    }
    features
}

/// The last of the features with a name counts.
fn feature<'a>(features: &'a [(String, String)], name: &str) -> Option<&'a str> {
    features.iter().rev().find(|(known, _)| known == name).map(|(_, value)| value.as_str())
}

/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-window-open-features-parse-boolean>
fn is_on(value: &str) -> bool {
    matches!(value, "" | "yes" | "true")
        || super::reflect::parse_integer(value).is_some_and(|number| number != 0)
}

/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#popup-window-is-requested>
fn wants_popup(features: &[(String, String)]) -> bool {
    let is_set = |name: &str, otherwise: bool| feature(features, name).map_or(otherwise, is_on);
    if features.is_empty() {
        return false;
    }
    if let Some(value) = feature(features, "popup") {
        return is_on(value);
    }
    // What asks to be next to this window is no popup.
    let has_bars = (is_set("location", false) || is_set("toolbar", false))
        && ["menubar", "scrollbars", "status"].iter().all(|name| is_set(name, false))
        && is_set("resizable", true);
    !has_bars && !is_set("split", false)
}

fn shape_of(features: &[(String, String)]) -> Shape {
    let number = |name: &str| {
        feature(features, name).and_then(super::reflect::parse_integer).map_or(0.0, |number| number as f64)
    };
    let side =
        |name: &str| Some(number(name)).filter(|side| *side != 0.0).map(|side| side.clamp(100.0, 10_000.0));
    let is_split = feature(features, "split").is_some_and(is_on);
    let is_popup = wants_popup(features);
    if is_split && !is_popup {
        return Shape::default();
    }
    Shape {
        is_popup,
        size: ["width", "height"].map(side),
        place: ["left", "top"].map(|name| number(name).max(0.0)),
    }
}

/// `window.open(url, target, features)`:
/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#window-open-steps>
pub fn open(cx: &mut Cx) -> JsResult {
    let (address, mut name) = (cx.string_or(0, "")?, cx.string_or(1, "_blank")?);
    // Unlike for links, no name means a new window here in all browsers.
    if name.is_empty() {
        "_blank".clone_into(&mut name);
    }
    // Without a value there are none, not one with the name `undefined`.
    let features = if cx.has(2) { cx.string_not_null(2)? } else { String::new() };
    let features = window_features(&features.to_ascii_lowercase());
    if cx.world.leaving.get() > 0 {
        return Ok(Value::Null);
    }
    let source = cx.entry();
    let url = if address.is_empty() {
        None
    } else {
        match cx.world.resolve(source.document.get(), &address) {
            Some(url) => Some(url),
            None => return cx.throw("SyntaxError", &format!("'{address}' is not a valid address")),
        }
    };
    let has = |name: &str| feature(&features, name).is_some_and(is_on);
    let has_opener = !(has("noopener") || has("noreferrer"));
    let is_by_user = cx.window().user.is_active();
    let Some((target, is_new)) = choose(cx, &name, has_opener, url.as_ref()) else { return Ok(Value::Null) };
    if is_new && !source.sandbox.is_open() {
        // The script that asked may navigate it, whichever window it asked.
        *target.maker.borrow_mut() = Rc::downgrade(&source.navigable);
    }
    if is_new && has_opener && target.tab.is_none() {
        // Other browsers show windows that do not know this one like any other.
        let mut features = features.clone();
        features.retain(|(name, _)| !matches!(name.as_str(), "noopener" | "noreferrer"));
        let shape = shape_of(&features);
        target.shape.set(shape);
        if let Some(window) = target.window() {
            window.take_shape(shape);
        }
    }
    let is_blank = |url: &Url| url.as_str() == "about:blank";
    if is_new && url.as_ref().is_none_or(is_blank) {
        target.is_settled.set(url.is_some());
        // It got its size only after it was made.
        if let Some(window) = target.window() {
            window.expect_resize();
        }
    }
    match url {
        Some(url) if !(is_new && is_blank(&url)) => {
            let policy = if has("noreferrer") { ReferrerPolicy::NoReferrer } else { ReferrerPolicy::Unset };
            let trip = Trip { referrer_policy: policy, finds_text: is_by_user, ..Trip::new(is_new) };
            cx.in_realm(source.realm, |cx| navigate_with(cx, &target, url, trip));
        }
        _ => {}
    }
    // These name windows that the page knows anyway.
    let is_around = ["_self", "_parent", "_top"].iter().any(|word| name.eq_ignore_ascii_case(word));
    let is_known = has_opener && (!is_new || may_be_opener(cx));
    let embedder = &cx.world.embedder;
    let is_own = !is_new && !embedder.opens_windows() && embedder.own_tab().is_none() && target.is_top();
    let own = cx.window().navigable.clone();
    // One around this window would lose its own opener to one that goes away
    // with the page that is there.
    let is_inside = Rc::ptr_eq(&target, &own) || own.around().any(|around| Rc::ptr_eq(&around, &target));
    if !is_new && !is_own && has_opener && target.tab.is_none() && !is_inside {
        *target.opener.borrow_mut() = Some(own);
    }
    Ok(if is_around || is_known && !is_own { target.value(cx) } else { Value::Null })
}

// What scripts see.

/// `iframe.contentWindow`
pub fn content_window(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    Ok(cx.world.navigable_in(node).map_or(Value::Null, |n| n.value(cx)))
}

/// `iframe.contentDocument`
pub fn content_document(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let window = cx.world.navigable_in(node).and_then(|n| n.window());
    match window.filter(|w| w.origin == cx.window().origin) {
        Some(window) => cx.wrap(window.document.get()),
        None => Ok(Value::Null),
    }
}

/// A window inside of this one by its place or name.
pub fn child(cx: &Cx, parent: &Rc<Navigable>, name: &str) -> Option<Rc<Navigable>> {
    let children = cx.world.listed_children(parent);
    children.into_iter().find(|n| !name.is_empty() && *n.name.borrow() == name)
}
