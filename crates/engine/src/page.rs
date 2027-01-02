mod asks;
mod borders;
mod find;
#[cfg(test)]
mod gone;
mod host;
mod kept;
mod print;
mod rest;
mod tabs;

pub use accessible::ReadFrom;
pub use asks::{Arrivals, Asker, NoticeOrder, Permits, SignIn, TellDevices, realm};
use borders::Way;
pub use borders::{Borders, Departure, about, elsewhere, is_file, is_web, number_elsewhere};
pub use find::Finding;
pub use host::{Context, Failure, FailureKind, Picture, Visit};
use kept::{Remains, Shelf};
use print::Printing;
pub use tabs::{Tabs, Wish};

mod accessible;

use crate::ahead::Ahead;
use crate::bars::{self, Bar};
use crate::counts::PAGES;
use crate::deck::Part;
use crate::find::Search;
use crate::loader::{self, Content, Found, Loaded};
use crate::network::{Network, Session, Signal};
use crate::playing::Player;
use crate::responsive::Screen;
use crate::resting::Resting;
use crate::scroll::Gesture;
use crate::services::Services;
use crate::site_data::SiteData;
use crate::timing::{Stage, measure};
use crate::view::resizing::Resizing;
use crate::view::{FirstLook, Frame, Message, Setup, View, background, leads_somewhere};
use spook_bindings::input::{self, Key, Landing, Modifiers, Mouse};
use spook_bindings::media_controls::Act;
use spook_bindings::user_activation;
use spook_bindings::{
    Behavior, ChosenFile, Clip, ClipItem, Coming, Connect, Embedder, Entry as Place, Home, Input, Kind,
    MAX_STEPS, Navigation as Wanted, Origin, Past, Region, Rest, SessionAreas, Sight, State, TextRequest,
    World, left, may_traverse, next_serial, open, reactivated_with_bounds, speculation, traversal_refused,
    traversed,
};
use spook_css::{MouseCursor, Needs, Viewport};
use spook_dom::{Alive, Document, Interaction, NodeId};
use spook_encoding::Encoding;
use spook_graphics::{Rasterizer, Scene};
use spook_js::{Error, Limits, Vm};
use spook_media::Mixer;
use spook_net::policies::{Destination, Policies};
use spook_net::{CacheMode, Cookie, Mode, Request, Revisit, Url, registrable};
use spook_text::Fonts;
use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

/// Time between two frames of an animation.
const FRAME: Duration = Duration::from_millis(16);
/// How long scripts may go on before the host gets its turn.
const TURN: Duration = Duration::from_millis(10);
/// The same while the user waits for something.
const SHORT_TURN: Duration = Duration::from_millis(3);
/// How long the previous page stays while the new one has nothing to show.
const PATIENCE: Duration = Duration::from_secs(5);
/// Give an app one second after load to rebuild a long list. Only retry on
/// normal page updates, without scheduling frames or keeping the page awake.
const SCROLL_GRACE: Duration = Duration::from_secs(1);

/// Called from any thread when [`Page::poll`] has something to do.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

pub struct Page {
    fonts: Rc<Fonts>,
    session: Rc<Session>,
    storage: Rc<SessionAreas>,
    signal: Arc<Signal>,
    rasterizer: Rasterizer,
    viewport: Viewport,
    scale: f32,
    opens_windows: bool,
    tabs: Rc<Tabs>,
    /// The document that the user last put something into.
    typed_in: Option<u64>,
    wishes: Vec<Wish>,
    wants_icons: bool,
    /// The control that files are chosen for, and the document that has it.
    wants_files: Option<(u64, NodeId)>,
    /// The same for its options.
    wants_choice: Option<(u64, NodeId)>,
    /// The same for a value.
    wants_value: Option<(u64, NodeId)>,

    shown: Shown,
    /// What to draw until the new document has something to show.
    previous: Option<(Rc<Frame>, [f32; 2])>,
    /// The state of the page that was drawn last.
    drawn: Option<Stamp>,
    /// How the scrollbars looked then.
    drawn_bars: Looks,
    /// And where the mouse had what it drags, with the caret for that.
    drawn_drag: (Option<[f32; 2]>, Option<spook_bindings::Point>),
    shows_bars: bool,
    has_caret: bool,
    keys_glide: bool,
    is_awaited: Arc<AtomicBool>,
    /// The scrollbar that the mouse holds, and where.
    dragged: Option<Dragged>,
    held: Option<Held>,
    /// The corner of a box that it resizes.
    resizing: Option<Resizing>,
    /// Whether that ended although the mouse is still pressed.
    has_let_go: bool,
    gesture: Option<Gesture<Target>>,
    /// Where the mouse was last pressed, for keys that scroll.
    pressed_at: Option<(Rc<View>, Option<NodeId>)>,
    /// Where the mouse is selecting text in the page.
    selecting: Option<Selecting>,
    carrying: Option<Carrying>,

    history: Vec<Entry>,
    /// Documents that history entries refer to.
    kept: kept::Place,
    current: usize,
    loading: Option<Navigation>,
    borders: Borders,
    /// Where the page wants to go beyond these.
    departure: Option<Departure>,
    /// Where the link under the mouse leads, and since when it is there.
    pointed: Option<(Url, Instant)>,
    printing: Option<Printing>,
    /// What came out of that.
    printed: Option<Vec<crate::Sheet>>,
    _alive: Alive,
}

/// The mouse selects text of the page.
struct Selecting {
    at: [f32; 2],
    modifiers: Modifiers,
    /// Something that is selected.
    node: NodeId,
    /// When this may scroll again.
    scrolls_at: Instant,
}

/// The mouse drags something in the page.
struct Carrying {
    /// When the page hears of it again.
    tells_at: Instant,
    /// Since when it is near an edge of something that scrolls.
    near_since: Option<Instant>,
    scrolls_at: Instant,
}

/// The time until a page hears again of what the mouse drags while it rests.
const AGAIN: Duration = Duration::from_millis(50);

/// How long that has to be near an edge until it scrolls, as it may only pass.
const LINGER: Duration = Duration::from_millis(200);

/// How near that is, at most.
const EDGE: f32 = 32.0;

/// The time between two steps of scrolling while the mouse selects something
/// further away, or drags something to an edge.
const STEP: Duration = Duration::from_millis(16);

/// How long the mouse is over a link before that seems to be on purpose.
const REST: Duration = Duration::from_millis(80);

type Stamp = (u64, crate::view::Stamp);
type Looks = Vec<(Option<NodeId>, usize, bool, u8)>;

/// Something that scrolls: a node's box in a document, or the document.
type Target = (Rc<View>, crate::scroll::WheelTarget);

/// Whether what was loaded for an entry again came from another origin. An
/// opaque origin equals no other, not even that of the same file, so that
/// takes the same address.
fn is_elsewhere(place: &Place, url: &Url) -> bool {
    let origin = url.origin();
    let resource = |url: &Url| url.as_str().split('#').next().map(str::to_owned);
    let is_same_file =
        || !origin.is_tuple() && !place.origin.is_tuple() && resource(&place.url) == resource(url);
    place.origin != origin && !is_same_file()
}

/// Navigation relative to the block flow of the receiving scroll container.
#[derive(Clone, Copy, Debug)]
pub enum BlockKey {
    PageUp,
    PageDown,
    Home,
    End,
}

struct Dragged {
    view: Rc<View>,
    node: Option<NodeId>,
    axis: usize,
    grab: f32,
}

/// The part of the controls of a film or sound that the mouse is pressed on.
struct Held {
    view: Rc<View>,
    node: NodeId,
    part: Part,
    /// Where the content of the element is on the page.
    corner: [f32; 2],
}

/// A document and what runs in it.
struct Shown {
    /// Different for all documents of all pages.
    id: u64,
    /// The history when it was new, until its scripts start.
    coming: Coming,
    view: Rc<View>,
    url: Option<Url>,
    /// Pages without scripts only get this once the user does something.
    scripts: Option<Scripts>,
    /// What scripts can know of how it came here, until they start: who asked
    /// for it, and when the server says that it changed.
    came_from: (String, Option<String>),
    /// The version of the document that the title is from.
    titled: u64,
    title: String,
    failure: Option<Failure>,
    sign_in: Option<SignIn>,
    icon: host::Icon,
    started: Instant,
    /// Where to scroll to as soon as the page is long enough.
    goal: Option<Goal>,
    last_frame: Option<(Instant, Stamp)>,
    /// The mouse, if it is still where it was moved to last.
    mouse: Option<Resting>,
    /// What was left of it, if it was here before. Its history entries have the same.
    remains: Rc<RefCell<Remains>>,
    /// Whether some of that is in its place again.
    is_filled: bool,
    /// Whether it was tidied up since scripts made much.
    is_tidy: bool,
}

struct Scripts {
    vm: Vm,
    world: Rc<World>,
}

impl Drop for Scripts {
    fn drop(&mut self) {
        self.world.close();
    }
}

/// Text that the address of a document names.
struct NamedText {
    text: Search,
    /// What else it names, if there is no such text.
    fallback: Option<String>,
    /// Whether only its own site asks for this.
    is_own: bool,
    /// Once it was not there, when to look again.
    again: Option<Again>,
}

/// Many pages only make their content once they are loaded. Then it is looked
/// for a little longer, if the page changes and did not scroll since.
struct Again {
    until: Instant,
    next: Instant,
    version: u64,
    request: u64,
}

/// How long text may take to come once a page is loaded.
const TEXT_GRACE: Duration = Duration::from_secs(3);
/// How long to wait at least before it is looked for again.
const TEXT_PAUSE: Duration = Duration::from_millis(250);

enum Goal {
    Text(NamedText),
    Fragment(String),
    Position { target: [f32; 2], request: u64, until: Option<Instant> },
}

/// A step in the history: the page came to another entry, or something in it did.
#[derive(Clone)]
struct Entry {
    /// Where the page is then. Its document is the [`Shown::id`] it was last shown
    /// with. Entries that only differ in their fragment or state share one.
    place: Place,
    step: u64,
    scroll: [f32; 2],
    /// Of the document, once that is gone.
    remains: Rc<RefCell<Remains>>,
}

struct Navigation {
    /// Whether the page asked for it, and may stop it.
    is_by_page: bool,
    text: TextRequest,
    url: Url,
    kind: NavigationKind,
    started: Instant,
    result: Receiver<Found>,
}

enum NavigationKind {
    New(Option<State>),
    Replace(Option<State>),
    /// To an existing history entry.
    Traverse(usize),
}

/// How much memory the scripts of a page may use.
const MAX_HEAP: usize = 1 << 30;

/// What the scripts of a page may use.
fn limits() -> Limits {
    let usual = Limits::default();
    let native_stack_bytes = crate::thread::space_for_scripts().unwrap_or(usual.native_stack_bytes);
    Limits { heap_bytes: MAX_HEAP, native_stack_bytes, ..usual }
}

impl Page {
    /// Creates an empty page of the given size in CSS pixels.
    pub fn new(width: f32, height: f32) -> Self {
        Self::with(width, height, Rc::new(Fonts::new()), Rc::default(), &Rc::default())
    }

    /// Creates a page that keeps cookies and stored data in a directory. Pages
    /// made any other way forget them, except for siblings of this one.
    pub fn with_profile(width: f32, height: f32, directory: &Path) -> std::io::Result<Self> {
        Ok(Self::with_services(width, height, Services::with_profile(directory)?))
    }

    /// Creates a page that has cookies, stored data and the network from
    /// somewhere else.
    pub fn with_services(width: f32, height: f32, services: Services) -> Self {
        Self::with(width, height, Rc::new(Fonts::new()), Rc::new(Session::new(services)), &Rc::default())
    }

    /// Whether what sites store now will be there after a restart. It will not
    /// if another process uses the directory.
    pub fn keeps_data(&self) -> bool {
        self.session.services.browser.keeps_data()
    }

    /// Keeps other processes from using the directory, also after the last page
    /// that does is gone. That is nothing if [`Page::keeps_data`] is not so.
    pub fn profile_lock(&self) -> Option<std::fs::File> {
        self.session.services.browser.lock()
    }

    /// Writes cookies and stored data to disk, and waits for that. Otherwise it
    /// happens on its own, a second after a change at most.
    pub fn save(&self) {
        self.session.save(true);
        self.session.stores.finish();
        self.session.services.browser.finish();
    }

    fn with(width: f32, height: f32, fonts: Rc<Fonts>, session: Rc<Session>, shelf: &Rc<Shelf>) -> Self {
        Self::for_tab(Viewport::screen(width, height), fonts, session, Rc::default(), Rc::default(), shelf)
    }

    fn for_tab(
        viewport: Viewport,
        fonts: Rc<Fonts>,
        session: Rc<Session>,
        storage: Rc<SessionAreas>,
        tabs: Rc<Tabs>,
        shelf: &Rc<Shelf>,
    ) -> Self {
        let signal = Arc::<Signal>::default();
        {
            let mut all = session.tabs.borrow_mut();
            all.retain(|areas| areas.strong_count() > 0);
            all.push(Rc::downgrade(&storage));
        }
        let network = Network::new(&session);
        let setup = Setup {
            tabs: tabs.clone(),
            fonts: fonts.clone(),
            session: session.clone(),
            storage: Rc::clone(&storage),
            signal: signal.clone(),
            viewport,
            scale: 1.0,
            encoding: Encoding::Utf8,
        };
        let view = View::new(setup, spook_html::parse(""), Vec::new(), None, network);
        Self {
            typed_in: None,
            rasterizer: Rasterizer::new(fonts.glyphs()),
            fonts,
            session,
            storage,
            signal,
            viewport,
            scale: 1.0,
            opens_windows: false,
            tabs,
            wishes: Vec::new(),
            wants_icons: false,
            wants_files: None,
            wants_choice: None,
            wants_value: None,
            shown: Shown::new(next_serial(), view, None, Coming::default()),
            previous: None,
            drawn: None,
            drawn_bars: Looks::new(),
            drawn_drag: (None, None),
            shows_bars: false,
            has_caret: false,
            keys_glide: false,
            is_awaited: Arc::default(),
            dragged: None,
            held: None,
            resizing: None,
            has_let_go: false,
            gesture: None,
            pressed_at: None,
            selecting: None,
            carrying: None,
            history: Vec::new(),
            kept: shelf.place(),
            current: 0,
            loading: None,
            borders: Borders::default(),
            departure: None,
            pointed: None,
            printing: None,
            printed: None,
            _alive: Alive::new(&PAGES),
        }
    }

    /// Creates another page that shares this one's font caches, cookies and
    /// stored data.
    pub fn sibling(&self) -> Self {
        let Viewport { width, height, .. } = self.viewport;
        let mut page =
            Self::with(width, height, self.fonts.clone(), self.session.clone(), &self.kept.shelf());
        page.inherit(self);
        if self.tabs.is_on.get() {
            page.set_opens_tabs(true);
        }
        page
    }

    /// Like [`Page::sibling`], but with cookies and stored data of its own.
    pub fn private_sibling(&self) -> Self {
        self.sibling_with(Services::default())
    }

    /// Like [`Page::sibling`], but with the cookies and stored data of another
    /// directory, see [`Page::with_profile`]. The directory must not be open yet.
    pub fn profile_sibling(&self, directory: &Path) -> std::io::Result<Self> {
        Ok(self.sibling_with(Services::with_profile(directory)?))
    }

    /// Like [`Page::sibling`], but with cookies and stored data from somewhere else.
    pub fn sibling_with(&self, services: Services) -> Self {
        let Viewport { width, height, .. } = self.viewport;
        let session = Session::new(services);
        session.region.replace(self.session.region.borrow().clone());
        session.mixer.replace(self.session.mixer.borrow().clone());
        let mut page = Self::with(width, height, self.fonts.clone(), Rc::new(session), &self.kept.shelf());
        page.inherit(self);
        page
    }

    /// Has the same host as another page.
    pub(crate) fn inherit(&mut self, other: &Self) {
        self.set_scale(other.scale);
        self.set_prefers_dark(other.viewport.dark);
        self.set_shows_scrollbars(other.shows_bars);
        self.set_has_caret(other.has_caret);
        self.set_needs(other.viewport.needs);
        self.keys_glide = other.keys_glide;
        self.borders = other.borders.clone();
        self.is_awaited = other.is_awaited.clone();
        self.signal.set_host(other.signal.host());
        self.set_asker(other.tabs.asks.asker.borrow().clone());
        self.set_saves_files(other.tabs.asks.saves_files.get());
        self.set_has_clip_items(other.tabs.asks.has_clip_items.get());
    }

    /// The cookies that this page has, also those that scripts do not see.
    pub fn cookies(&self) -> Vec<Cookie> {
        self.url().map(|url| self.session.services.browser.cookies(url)).unwrap_or_default()
    }

    /// Removes all cookies of this page's site, whatever their paths.
    pub fn remove_cookies(&self) {
        if let Some(host) = self.url().and_then(Url::host_str) {
            self.session.services.browser.remove_cookies(registrable(host));
        }
    }

    /// What every site has stored, sorted by name.
    pub fn site_data(&self) -> Vec<SiteData> {
        self.session.site_data()
    }

    /// Removes all that a site stored, by its name in [`Page::site_data`].
    pub fn remove_site_data(&self, site: &str) {
        self.session.remove_site_data(site);
    }

    /// Tells sites the user's languages and time zone, from the next document
    /// on, for this page and its siblings. Without this they are told US
    /// English and UTC.
    pub fn set_region(&mut self, region: Region) {
        *self.session.region.borrow_mut() = region;
    }

    /// Where the sound of this page and its siblings goes. Without this nobody
    /// hears any.
    pub fn set_mixer(&mut self, mixer: Option<Arc<Mixer>>) {
        self.session.mixer.replace(mixer);
    }

    /// Scripts make room sooner while this is set, as the user did something that
    /// the page does not know of yet.
    pub fn set_awaited(&mut self, is_awaited: Arc<AtomicBool>) {
        self.is_awaited = is_awaited;
    }

    /// Whether anyone can see the page. Films in hidden ones go on, but decode no
    /// pictures, and nothing waits for frames.
    pub fn set_hidden(&mut self, is_hidden: bool) {
        if is_hidden {
            self.let_go_of_corner();
        }
        if self.tabs.is_hidden.replace(is_hidden) != is_hidden {
            if let Some(Scripts { world, .. }) = &self.shown.scripts {
                world.players.watch(!is_hidden);
                world.visibility_changed();
            }
            self.signal.wake();
        }
    }

    /// Says whether the window of the page has the focus, which it has at first.
    /// What has it in the page stays the same.
    pub fn set_focused(&mut self, has_focus: bool) {
        if !has_focus {
            // Another window may get to know where the mouse goes from here.
            self.let_go_of_corner();
        }
        if self.tabs.is_unfocused.replace(!has_focus) == has_focus {
            if let Some(Scripts { world, .. }) = &self.shown.scripts {
                spook_bindings::focus_changed(world, has_focus);
            }
            self.signal.wake();
        }
    }

    /// Lets scripts open windows. Nobody sees them, so this is for hosts that
    /// have no screen; elsewhere the page itself goes to what it would open.
    pub fn set_opens_windows(&mut self, opens_windows: bool) {
        self.opens_windows = opens_windows;
        self.shown.view.opens_windows.set(opens_windows);
    }

    /// Has keys scroll bit by bit, and not at once.
    pub fn set_keys_glide(&mut self, glide: bool) {
        self.keys_glide = glide;
    }

    /// What the user asked the system for.
    pub fn set_needs(&mut self, needs: Needs) {
        self.set_viewport(Viewport { needs, ..self.viewport });
    }

    /// Has the arrow keys move a caret through all text, and not scroll.
    pub fn set_has_caret(&mut self, has_caret: bool) {
        self.has_caret = has_caret;
        let mut views = vec![self.shown.view.clone()];
        while let Some(view) = views.pop() {
            view.has_caret.set(has_caret);
            views.extend(view.children());
        }
    }

    /// Shows scrollbars while something scrolls. Without this there are none.
    pub fn set_shows_scrollbars(&mut self, shows: bool) {
        self.shows_bars = shows;
        self.shown.view.shows_bars.set(shows);
    }

    pub fn set_waker(&mut self, waker: Waker) {
        self.signal.set_host(Some(waker));
    }

    // Loading.

    /// Shows `html` right away. Relative links resolve against `base`. External
    /// style sheets load before this returns, unless the page has scripts:
    /// those start with the next call of [`Self::poll`].
    pub fn load_html(&mut self, html: &str, base: Option<Url>) {
        self.loading = None;
        let mut network = Network::new(&self.session);
        network.screen = Some(self.screen());
        let id = next_serial();
        let loaded = loader::parse(html.to_owned(), base, Encoding::Utf8, network);
        self.show(loaded, id, Coming::default(), false);
        self.previous = None;
    }

    /// Starts loading `url` on behalf of the user. The current document stays
    /// until [`Self::poll`] picks up the new one.
    pub fn navigate(&mut self, mut url: Url) {
        let directives = loader::take_directives(&mut url);
        let text = TextRequest { directives, is_by_user: true, asker: None };
        // The same address again takes the place of what is there, so that the way
        // back does not lead to the same page: https://html.spec.whatwg.org/#navigate
        let is_same = self.history.get(self.current).is_some_and(|entry| entry.place.url == url);
        let kind = if is_same { NavigationKind::Replace(None) } else { NavigationKind::New(None) };
        self.start_with_text(navigation_to(url), kind, text);
    }

    pub fn reload(&mut self) {
        self.reload_now();
    }

    /// Returns whether that began, as the user can want to stay.
    fn reload_now(&mut self) -> bool {
        let Some(entry) = self.history.get(self.current) else { return false };
        let request = Request {
            cache: CacheMode::NoCache,
            revisit: Revisit::Reload,
            ..navigation_to(entry.place.url.clone())
        };
        self.start(request, NavigationKind::Traverse(self.current))
    }

    /// The page asked for what is loading now.
    fn loads_for_page(&mut self) {
        if let Some(navigation) = &mut self.loading {
            navigation.is_by_page = true;
        }
    }

    pub fn can_go_back(&self) -> bool {
        self.current > 0
    }

    pub fn can_go_forward(&self) -> bool {
        self.current + 1 < self.history.len()
    }

    pub fn go_back(&mut self) {
        if self.can_go_back() {
            self.traverse(self.current - 1);
        }
    }

    pub fn go_forward(&mut self) {
        if self.can_go_forward() {
            self.traverse(self.current + 1);
        }
    }

    pub fn is_loading(&self) -> bool {
        self.loading.is_some() || self.previous.is_some()
    }

    /// Where the navigation in progress is going, and for how long it has been.
    pub fn loading(&self) -> Option<(&Url, Duration)> {
        self.loading.as_ref().map(|n| (&n.url, n.started.elapsed()))
    }

    /// Abandons the navigation in progress.
    pub fn stop(&mut self) {
        self.loading = None;
        self.previous = None;
    }

    fn traverse(&mut self, index: usize) {
        let Entry { place, scroll, step, .. } = self.history[index].clone();
        let is_same = self.history.get(self.current).is_some_and(|now| now.place.id == place.id);
        // A static reload can inherit several fragment entries. Install its
        // deferred activation before moving off that entry, while the view
        // still has the original URL. Child-only steps keep the same entry.
        if self.shown.scripts.is_none() && place.document == self.shown.id && !is_same {
            self.shown.scripts();
        }
        if let Some(Scripts { vm, world }) = &mut self.shown.scripts
            && !may_traverse(vm, world, &place)
        {
            return traversal_refused(vm, world, step);
        }
        let (url, document) = (place.url, place.document);
        let is_kept = self.kept.has(document);
        if document != self.shown.id && !is_kept {
            // This should look as it did, and not as it does now.
            let request =
                Request { cache: CacheMode::ForceCache, revisit: Revisit::History, ..navigation_to(url) };
            if !self.start(request, NavigationKind::Traverse(index)) {
                self.refuse_traversal(step);
            }
            return;
        }
        if document != self.shown.id && !self.may_leave() {
            return self.refuse_traversal(step);
        }
        self.loading = None;
        self.save_scroll();
        let from = self.history.get(self.current).filter(|_| is_kept).map(|entry| entry.place.clone());
        self.current = index;
        let past = self.past(from);
        if let Some(shown) = self.kept.take(document) {
            self.tabs.enter(&shown.view.policies(), shown.url.as_ref());
            self.replace(shown, Some((url.clone(), Kind::Traverse(place.id.clone()))), false);
            self.shown.view.viewport.set(self.viewport);
            self.shown.view.set_scale(self.scale);
            self.previous = None;
        }
        self.update_history();
        if matches!(self.shown.goal, Some(Goal::Text(..))) {
            self.shown.goal = None;
        }
        self.shown.view.set_url(url.clone());
        self.shown.update();
        let request = self.shown.view.viewport_requests.get();
        self.shown.view.traversal_scroll.set(scroll);
        self.shown.view.deferred_traversal.set(false);
        if !is_same && !place.manual_scroll.get() {
            self.shown.view.begin_box_restore();
        }
        if let Some(Scripts { vm, world }) = &mut self.shown.scripts {
            if is_kept {
                world.post.set_asleep(false);
                // Past collapses consecutive child steps into one main entry.
                // Only this document's steps can still belong to its frames.
                let mut visits = self.history.iter().filter(|e| e.place.document == document);
                let first = visits.next().map_or(past.step, |e| e.step);
                let last = visits.next_back().map_or(first, |e| e.step);
                measure(Stage::Script, || reactivated_with_bounds(vm, world, past, first, last));
            } else {
                measure(Stage::Script, || traversed(vm, world, past));
            }
        } else if is_kept {
            // A static page can first acquire a script realm after restoration.
            let kind = Kind::Traverse(place.id.clone());
            self.shown.coming = Coming { kind, past: Some(past), ..Coming::default() };
        }
        if !is_same {
            self.shown.goal = None;
            // The view sees even a same-URL replacement during popstate
            // before follow() receives the new entry and its restoration mode.
            if !place.manual_scroll.get()
                && !self.shown.view.deferred_traversal.get()
                && self.shown.view.is_current_entry(&place.id)
                && self.shown.view.viewport_requests.get() == request
            {
                self.restore_position(scroll, Some(Instant::now() + SCROLL_GRACE));
            }
        }
        self.signal.wake();
    }

    /// The user wants to stay, which scripts that asked for a step hear of.
    fn refuse_traversal(&mut self, step: u64) {
        if let Some(Scripts { vm, world }) = &mut self.shown.scripts {
            traversal_refused(vm, world, step);
        }
    }

    /// Returns whether that began, as the user can want to stay.
    fn start(&mut self, mut request: Request, kind: NavigationKind) -> bool {
        // Traversals go to where the user was, and not to text again.
        loader::take_directives(&mut request.url);
        self.start_with_text(request, kind, TextRequest::default())
    }

    fn start_with_text(&mut self, mut request: Request, kind: NavigationKind, text: TextRequest) -> bool {
        let way = self.borders.at(&request, &kind);
        if way == Way::Closed || !self.may_leave() {
            return false;
        }
        if way == Way::Out {
            // Nobody waits for where it went before.
            self.loading = None;
            if let Some(body) = request.body.take_if(|body| body.memory().is_none()) {
                request.left_body = self.session.services.network.leave_body(body, &request.url);
            }
            self.departure = Some(Departure::new(request, kind, text, self.tabs.traits()));
            self.signal.wake();
            return true;
        }
        request.files = self.files_of_navigations();
        // Replacing `loading` drops the old receiver, which cancels delivery.
        let (sender, result) = channel();
        let url = request.url.clone();
        let (signal, mut network) = (self.signal.clone(), Network::new(&self.session));
        let home = Home {
            loader: background(network.clone(), signal.clone()),
            region: self.session.region.borrow().clone(),
            limits: limits(),
            stores: self.session.stores.clone(),
        };
        network.announce(&self.session, &mut request, home);
        network.screen = Some(self.screen());
        let ahead = self.shown.view.prefetched.borrow_mut().take(&request);
        // Service workers did not see what came ahead.
        let ahead = ahead.filter(|_| !self.session.workers.would_answer(&url));
        std::thread::spawn(move || {
            let show = |loaded| {
                let is_wanted = sender.send(loaded).is_ok();
                signal.wake();
                is_wanted
            };
            loader::load(&request, ahead, network, show, || signal.wake());
        });
        let started = Instant::now();
        self.loading = Some(Navigation { is_by_page: false, url, kind, text, started, result });
        true
    }

    /// Lets the page go on: takes in finished background work and runs
    /// scripts. Returns true if the page should be drawn again.
    pub fn poll(&mut self) -> bool {
        self.signal.clear();
        if let Some(Dragged { view, .. }) = &self.dragged {
            view.hold();
        }
        self.follow_tracks();
        self.shown.view.woken();
        self.shown.view.glide();
        self.session.clear_as_asked();
        self.kept.shelf().tidy(Instant::now());
        if let Some(navigation) = &self.loading {
            match navigation.result.try_recv() {
                Ok(found) => {
                    self.session.clear_as_asked();
                    match found {
                        Found::Page(loaded) => self.finish(*loaded),
                        Found::File(download) => {
                            self.loading = None;
                            self.add_download(download);
                        }
                        Found::Nothing => self.loading = None,
                        Found::Elsewhere(request) => {
                            if let Some(Navigation { kind, text, .. }) = self.loading.take() {
                                self.departure =
                                    Some(Departure::new(*request, kind, text, self.tabs.traits()));
                            }
                        }
                    }
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.loading = None,
            }
        }
        if let Some((url, _)) = self.pointed.take_if(|(_, since)| since.elapsed() >= REST) {
            // No further than the page itself may go.
            let network = Network::new(&self.session).with(self.shown.view.policies());
            network.connect(&url, None, Connect::Fully { with_credentials: true });
            self.consider(false);
        }
        self.shown.view.receive();
        self.scroll_past_edge();
        self.carry_on();
        self.run_errands();
        self.turn();
        self.follow();
        self.settle();
        self.show_controls();
        self.go_on_printing();
        self.needs_drawing()
    }

    #[cfg(test)]
    pub(crate) fn collect_garbage(&mut self) {
        self.shown.scripts().vm.collect_garbage();
    }

    #[cfg(test)]
    pub(crate) fn next_step(&self) -> Option<Instant> {
        self.shown.view.next_step()
    }

    /// How long after the last frame the page asks for another one as its styles
    /// are brought up to date.
    #[cfg(test)]
    pub(crate) fn wait_after_styles(&self) -> Option<Duration> {
        let view = &self.shown.view;
        view.due_after_styles().map(|due| due.duration_since(view.motion.last().0))
    }

    /// Whether anything changed since the page was last drawn.
    pub fn needs_drawing(&self) -> bool {
        self.previous.is_none()
            && (self.drawn != Some(self.shown.stamp())
                || self.drawn_drag != self.shown.view.dragged_to()
                || (self.shows_bars && self.drawn_bars != bars::looks(&self.shown.view, Instant::now())))
    }

    /// Brings the controls of films and sounds up to date.
    fn show_controls(&mut self) {
        const NEXT: Duration = Duration::from_millis(250);
        let Some(Scripts { world, .. }) = &self.shown.scripts else { return };
        if spook_bindings::media_controls::show(world) && !self.shown.view.is_hidden() {
            self.shown.view.wake_at(Instant::now() + NEXT);
        }
    }

    /// Runs what scripts have to do now.
    fn turn(&mut self) {
        self.shown.view.advance_pictures();
        let first_look = &self.shown.view.first_look;
        if self.drawn.is_some() && matches!(first_look.get(), FirstLook::Unwanted) {
            first_look.set(FirstLook::Wanted(None));
        }
        let stamp = self.shown.stamp();
        // What nobody sees has no frames, but may have to become ready first.
        let is_unseen = self.tabs.is_hidden.get() && self.previous.is_none();
        let Shown { id, scripts, view, last_frame, mouse, .. } = &mut self.shown;
        let Some(Scripts { vm, world }) = scripts else {
            if is_unseen {
                return;
            }
            view.play_alone();
            if let Some(next) = view.next_motion() {
                view.wake_at(next);
            }
            return;
        };
        if world.is_stopped() {
            view.play_alone();
        }
        let next = if is_unseen { view.next_unseen_motion() } else { view.next_motion() };
        if let Some(next) = next {
            view.wake_at(next);
        }
        let limit = || {
            let start = Instant::now();
            let is_awaited = &self.is_awaited;
            move || {
                let limit = if is_awaited.load(Ordering::Relaxed) { SHORT_TURN } else { TURN };
                start.elapsed() > limit
            }
        };
        let is_enough = limit();
        while let Some((id, result)) = view.answer() {
            view.clear_as_asked();
            measure(Stage::Script, || world.respond(vm, id, result));
            if is_enough() {
                // The others can wait until this was drawn.
                view.wake_at(Instant::now());
                self.signal.wake();
                break;
            }
        }
        if let Some(due) = world.rendering_due() {
            view.wake_at(due);
        }
        match measure(Stage::Script, || world.run(vm, limit())) {
            Some(Duration::ZERO) => {
                // That there is more to do has to show.
                view.wake_at(Instant::now());
                self.signal.wake();
            }
            Some(delay) => view.wake_at(Instant::now() + delay),
            None => {}
        }
        view.is_parsing.set(world.is_parsing());
        // Views only know when they are woken next, so this is to say each time.
        if let Some(delay) = world.next_motion() {
            view.wake_at(Instant::now() + delay);
        }
        let is_new = last_frame.as_ref().is_none_or(|(_, last)| *last != stamp);
        if is_unseen {
            return;
        }
        if view.wants_frame.get()
            || world.wants_frame()
            || view.has_news()
            || is_new
            || view.next_motion().is_some_and(|next| next <= Instant::now())
        {
            let now = Instant::now();
            let next = last_frame.as_ref().map_or(now, |(time, _)| *time + FRAME);
            if next > now {
                view.wake_at(next);
                return;
            }
            view.wants_frame.set(false);
            measure(Stage::Script, || world.run_frame(vm));
            view.start_motion(world.is_complete());
            let stamp = view.stamp();
            *last_frame = Some((now, (*id, stamp)));
            // Hosts say themselves that something is dragged still.
            if let Some(resting) = mouse
                && input::dragged_at(world).is_none()
                && resting.wants_look(view.places(stamp))
            {
                measure(Stage::Script, || input::mouse_moved(vm, world, resting.mouse));
            }
            // What scripts do in a frame may move or resize something again.
            if world.has_view_changed() {
                view.wants_frame.set(true);
            }
            // What came up in there, such as tasks, was not counted above.
            view.wake_at(Instant::now());
            self.signal.wake();
        }
    }

    /// Goes where scripts want to go.
    fn follow(&mut self) {
        // What it asks for from then on is still wanted.
        if self.shown.view.stops_navigating.take() {
            self.loading.take_if(|navigation| navigation.is_by_page);
        }
        for wanted in self.shown.view.navigations() {
            match wanted {
                Wanted::To { request, replace, own, mut text } => {
                    // Pages may not make up others that look as if they had an address.
                    if matches!(request.url.scheme(), "http" | "https" | "file" | "about") {
                        let kind = match replace {
                            true => NavigationKind::Replace(own),
                            false => NavigationKind::New(own),
                        };
                        let here = self.shown.url.as_ref().map(Url::origin);
                        if text.asker == here {
                            text.is_by_user |= self.shown.view.carries_text.take();
                        }
                        if self.start_with_text(request, kind, text) {
                            self.loads_for_page();
                        }
                    }
                }
                Wanted::Reload { own } => {
                    if own.is_some() {
                        self.note(own);
                    }
                    if self.reload_now() {
                        self.loads_for_page();
                    }
                }
                Wanted::Note { id, own } => {
                    for entry in self.history.iter_mut().filter(|entry| entry.place.id == id) {
                        entry.place.own = Some(own.clone());
                    }
                }
                Wanted::RestoreScroll { id, request } => {
                    if let Some(entry) = self.history.get(self.current)
                        && entry.place.id == id
                        && self.shown.view.is_current_entry(&id)
                        && self.shown.view.viewport_requests.get() == request
                    {
                        self.restore_position(entry.scroll, Some(Instant::now() + SCROLL_GRACE));
                    }
                }
                Wanted::TraverseTo(key) => {
                    let places = 0..self.history.len();
                    let has_key = |place: &usize| self.history[*place].place.key == key;
                    let nearest = places.filter(has_key).min_by_key(|place| place.abs_diff(self.current));
                    if let Some(nearest) = nearest {
                        self.traverse(nearest);
                    }
                }
                Wanted::TraverseToStep { step, before } => {
                    let place = if before {
                        self.history.iter().rposition(|entry| entry.step < step)
                    } else {
                        self.history.iter().position(|entry| entry.step >= step)
                    };
                    if let Some(place) = place {
                        self.traverse(place);
                    }
                }
                Wanted::Inside { step } => {
                    self.save_scroll();
                    if let Some(entry) = self.history.get(self.current).cloned() {
                        self.push_history(Entry { step, ..entry });
                        self.update_history();
                    }
                }
                Wanted::ForgetInside { steps, .. } => {
                    self.forget_inside(&steps);
                }
                Wanted::Traverse(by) => {
                    let target = isize::try_from(by).ok().and_then(|by| self.current.checked_add_signed(by));
                    if let Some(target) = target.filter(|target| *target < self.history.len()) {
                        self.traverse(target);
                    }
                }
                Wanted::SameDocument { entry: place, replace, previous_scroll, scrolls, text } => {
                    let fragment = place.url.fragment().map(str::to_owned);
                    let view = &self.shown.view;
                    let is_kept = view.fragment_kept.get() == Some(view.viewport_requests.get());
                    let goal = match text {
                        // Another address or state for the same entry does not change
                        // where the page was asked to go.
                        None if replace && !scrolls && is_kept => match self.shown.goal.take() {
                            Some(Goal::Text(named)) if named.again.is_none() => {
                                view.fragment_pending.set(true);
                                Some(Goal::Text(NamedText { fallback: fragment, ..named }))
                            }
                            _ => None,
                        },
                        Some(text) => match (Search::directives(&text), fragment) {
                            (Some(text), fallback) => {
                                Some(Goal::Text(NamedText { text, fallback, is_own: true, again: None }))
                            }
                            (None, fragment) => fragment.map(Goal::Fragment),
                        },
                        None => scrolls.then(|| Goal::Fragment(fragment.unwrap_or_default())),
                    };
                    if let Some(entry) = self.history.get_mut(self.current) {
                        entry.scroll = previous_scroll;
                    }
                    if replace && !self.history.is_empty() {
                        self.change_place(&place);
                    } else {
                        let step = place.step;
                        let remains = self.shown.remains.clone();
                        self.push_history(Entry { place, step, scroll: [0.0; 2], remains });
                    }
                    self.update_history();
                    self.shown.goal = goal;
                }
            }
        }
    }

    fn restore_position(&mut self, target: [f32; 2], until: Option<Instant>) {
        let view = &self.shown.view;
        view.set_scroll(target);
        let request = view.viewport_requests.get();
        self.shown.goal = (view.page_scroll() != target).then_some(Goal::Position { target, request, until });
    }

    /// Goes to text that the address names once the page is complete, or else to
    /// what its fragment names.
    fn go_to_text(&mut self, mut named: NamedText, is_complete: bool) {
        let view = self.shown.view.clone();
        let is_here = self.history.get(self.current).is_some_and(|entry| {
            entry.place.document == self.shown.id && view.is_current_entry(&entry.place.id)
        });
        if !is_here {
            // The page may have replaced its entry just now.
            if view.fragment_kept.get().is_some() {
                self.shown.goal = Some(Goal::Text(named));
            }
            return;
        }
        let (now, version) = (Instant::now(), view.document.borrow().version());
        if let Some(again) = &mut named.again {
            if view.viewport_requests.get() != again.request || now >= again.until {
                return;
            }
            if version != again.version {
                if now < again.next {
                    view.wake_at(again.next);
                } else {
                    (again.version, again.next) = (version, now + TEXT_PAUSE);
                    if self.shown.show_text(&named.text) {
                        return;
                    }
                }
            }
            self.shown.goal = Some(Goal::Text(named));
            return;
        }
        if !view.fragment_pending.get() {
            return;
        }
        if !is_complete {
            self.shown.goal = Some(Goal::Text(named));
            return;
        }
        let may = named.is_own || self.tabs.is_alone();
        let is_found = may && self.shown.show_text(&named.text);
        if !is_found && let Some(name) = named.fallback.take() {
            self.shown.show_fragment(&name, Behavior::Instant, true);
        }
        view.fragment_pending.set(false);
        if may && !is_found {
            let request = view.viewport_requests.get();
            named.again = Some(Again { until: now + TEXT_GRACE, next: now + TEXT_PAUSE, version, request });
            self.shown.goal = Some(Goal::Text(named));
        }
    }

    /// Brings what depends on the document up to date after it changed.
    fn settle(&mut self) {
        self.shown.update();
        self.look_for_icon();
        if let Some(later) = self.session.save(false) {
            self.shown.view.wake_at(later);
        }
        let is_complete = self.shown.is_complete();
        let automatic = self
            .history
            .get(self.current)
            .is_some_and(|entry| entry.place.document == self.shown.id && !entry.place.manual_scroll.get());
        self.shown.view.restore_boxes(automatic);
        if self.shown.wants_filling() && !self.shown.view.is_parsing.get() {
            self.shown.fill_in(is_complete, self.history.get(self.current));
        }
        if self.previous.is_some() {
            let is_blocked = || self.shown.scripts.as_ref().is_some_and(|s| s.world.is_render_blocked());
            let has_content = !is_blocked()
                && !self.shown.view.has_pending_sheets()
                && !self.shown.view.frame().painting.list.items.is_empty();
            let waited = self.shown.started.elapsed();
            if has_content || is_complete || waited >= PATIENCE {
                self.previous = None;
            }
        }
        match self.shown.goal.take() {
            Some(Goal::Text(named)) => self.go_to_text(named, is_complete),
            // Nobody has seen where a new page starts.
            Some(Goal::Fragment(name)) => {
                if !self.shown.view.fragment_pending.get() {
                    return;
                }
                let is_seen = is_complete && self.drawn.is_some();
                let behavior = if is_seen { Behavior::Auto } else { Behavior::Instant };
                if !self.shown.show_fragment(&name, behavior, is_complete) && !is_complete {
                    self.shown.goal = Some(Goal::Fragment(name));
                }
            }
            Some(Goal::Position { target, request, until }) => {
                let now = Instant::now();
                let Some(entry) = self.history.get(self.current) else { return };
                let place = &entry.place;
                if place.document != self.shown.id
                    || !self.shown.view.is_current_entry(&place.id)
                    || place.manual_scroll.get()
                    || request != self.shown.view.viewport_requests.get()
                    || until.is_some_and(|end| now >= end)
                {
                    return;
                }
                if until.is_none() && !self.shown.matches_resource(&place.url) {
                    return;
                }
                if is_complete && until.is_none() {
                    self.restore_position(target, Some(now + SCROLL_GRACE));
                } else {
                    self.restore_position(target, until);
                }
                // What is still to come, like values and controls from scripts,
                // can move what is seen, and the page along with it.
                if !is_complete && until.is_none() {
                    let request = self.shown.view.viewport_requests.get();
                    self.shown.goal = Some(Goal::Position { target, request, until });
                }
            }
            None => {}
        }
    }

    /// Runs the page until `is_done` or the time is over, for hosts without an
    /// event loop.
    pub fn run_until(&mut self, limit: Duration, is_done: &mut dyn FnMut(&mut Self) -> bool) {
        let end = Instant::now() + limit;
        loop {
            self.poll();
            if is_done(self) || Instant::now() >= end {
                return;
            }
            let due = self.shown.view.due().map_or(end, |due| due.min(end));
            // Some pictures and fonts are only asked for once something shows them,
            // as a browser does whenever there is time.
            let is_blocked = || self.shown.scripts.as_ref().is_some_and(|s| s.world.is_render_blocked());
            if due.saturating_duration_since(Instant::now()) > FRAME
                && self.loading.is_none()
                && !is_blocked()
            {
                self.shown.view.prepare();
            }
            self.signal.wait(due.saturating_duration_since(Instant::now()));
        }
    }

    /// Waits until the page is loaded and nothing more happens for a while.
    /// Those that never rest get a few seconds.
    pub fn wait(&mut self) {
        let mut loaded = None;
        self.run_until(Duration::from_secs(60), &mut |page| {
            // Pictures are only asked for by a layout that needs them.
            page.shown.view.prepare();
            if page.loading.is_some() || !page.shown.is_complete() || page.shown.view.is_loading() {
                return false;
            }
            let loaded: &mut Instant = loaded.get_or_insert_with(Instant::now);
            let soon = Instant::now() + Duration::from_millis(300);
            page.shown.rest() > Rest::Until(soon) || loaded.elapsed() > Duration::from_secs(3)
        });
    }

    /// Whether nothing will happen anymore without input.
    pub fn is_at_rest(&self) -> bool {
        let is_at_rest = || {
            self.loading.is_none()
                && self.shown.is_complete()
                && !self.shown.view.is_loading()
                && self.shown.rest() == Rest::Forever
        };
        // Some pictures and fonts are only asked for once something shows them.
        is_at_rest() && {
            self.shown.view.prepare();
            is_at_rest()
        }
    }

    fn finish(&mut self, mut loaded: Loaded) {
        let Some(navigation) = self.loading.take() else { return };
        if loaded.url.is_none() {
            loaded.url = Some(navigation.url.clone());
        }
        let Some(url) = loaded.url.clone() else { return };
        self.save_scroll();
        let from = self.history.get(self.current).map(|entry| entry.place.clone());
        let id = next_serial();
        let new = |own: Option<State>, step: u64| {
            let referrer_policy = loaded.network.policies.referrer();
            let place = Place { own, step, referrer_policy, ..Place::new(url.clone(), id) };
            Entry { place, step, scroll: [0.0; 2], remains: Rc::default() }
        };
        let step = self.history.get(self.current).map_or(0, |entry| entry.step);
        let mut restored = None;
        let mut remains: Rc<RefCell<Remains>> = Rc::default();
        let kind = match navigation.kind {
            NavigationKind::Traverse(index)
                if self.history.get(index).is_some_and(|e| is_elsewhere(&e.place, &url)) =>
            {
                // A redirect to another origin creates a separate document
                // state. Sibling entries still belong to the old document.
                let is_again = std::mem::replace(&mut self.current, index) == index;
                let old = &self.history[index].place;
                let target = new(None, old.step);
                let previous = old.id.clone();
                for entry in self.history.iter_mut().filter(|e| e.place.id == previous) {
                    *entry = Entry { step: entry.step, ..target.clone() };
                }
                remains = target.remains;
                if is_again { Kind::Reload } else { Kind::Traverse(target.place.id) }
            }
            NavigationKind::Traverse(index) if index < self.history.len() => {
                // Entries for other parts of this document now mean the new one.
                let old = self.history[index].place.document;
                for entry in self.history.iter_mut().filter(|e| e.place.document == old) {
                    entry.place.document = id;
                }
                self.kept.retain(|document| document != old);
                let is_again = std::mem::replace(&mut self.current, index) == index;
                restored = Some(self.history[index].scroll);
                // What the user left there is for the new one now.
                remains = self.history[index].remains.clone();
                if is_again { Kind::Reload } else { Kind::Traverse(self.history[index].place.id.clone()) }
            }
            NavigationKind::Replace(own) if !self.history.is_empty() => {
                let new = new(own, step);
                let old = &self.history[self.current].place;
                let mut place = new.place;
                if old.origin == place.origin {
                    place.key.clone_from(&old.key);
                }
                self.change_place(&place);
                for entry in self.history.iter_mut().filter(|entry| entry.place.document == id) {
                    entry.remains = remains.clone();
                }
                Kind::Replace
            }
            NavigationKind::New(own) | NavigationKind::Replace(own) => {
                self.push_history(Entry { remains: remains.clone(), ..new(own, step + 1) });
                Kind::New
            }
            NavigationKind::Traverse(_) => {
                self.push_history(Entry { remains: remains.clone(), ..new(None, step + 1) });
                Kind::New
            }
        };
        let coming = Coming { kind, past: Some(self.past(from)), ..Coming::default() };
        let TextRequest { directives, is_by_user, asker } = navigation.text;
        let is_typed = is_by_user && asker.is_none();
        let directives = loaded.text.clone().or(directives);
        let carries_text = is_by_user && directives.is_none();
        let may = is_by_user
            && loaded.allows_text
            && loaded.failure.is_none()
            && matches!(url.scheme(), "http" | "https")
            && loaded.network.policies.sandbox().allows(spook_net::policies::Sandbox::SAME_ORIGIN);
        let text = directives.filter(|_| may).and_then(|text| Search::directives(&text));
        let starts_at_top = loaded.network.policies.starts_at_top();
        self.show(loaded, id, coming, is_typed);
        self.shown.view.carries_text.set(carries_text);
        if let Some(text) = text {
            let is_own = asker == Some(url.origin());
            let fallback = url.fragment().map(str::to_owned);
            self.shown.goal = Some(Goal::Text(NamedText { text, fallback, is_own, again: None }));
        }
        if starts_at_top {
            self.shown.goal = None;
            self.shown.view.fragment_pending.set(false);
            restored = None;
        }
        self.shown.remains = remains;
        self.shown.watch_old_boxes();
        self.forget_unused();
        if let Some(scroll) = restored {
            // A manual traversal must also suppress the new load's fragment goal.
            let place = &self.history[self.current].place;
            let automatic = !place.manual_scroll.get() && self.shown.matches_resource(&place.url);
            self.shown.goal = automatic.then_some(Goal::Position {
                target: scroll,
                request: self.shown.view.viewport_requests.get(),
                until: None,
            });
        }
        self.update_history();
    }

    fn forget_inside(&mut self, steps: &[u64]) {
        let mut removed = Vec::new();
        let mut index = 0;
        self.history.retain(|entry| {
            // Keep the oldest retained position and every top-level visit.
            let discard = index != 0
                && entry.place.document == self.shown.id
                && entry.step != entry.place.step
                && steps.binary_search(&entry.step).is_ok();
            if discard {
                removed.push(index);
            }
            index += 1;
            !discard
        });
        let adjust = |at| at - removed.partition_point(|&i| i <= at);
        self.current = adjust(self.current);
        if let Some(Navigation { kind: NavigationKind::Traverse(index), .. }) = &mut self.loading {
            *index = adjust(*index);
        }
        self.update_history();
    }

    fn push_history(&mut self, entry: Entry) {
        self.history.truncate(self.current + 1);
        self.history.push(entry);
        let over = self.history.len().saturating_sub(MAX_STEPS);
        if over != 0 {
            self.history.drain(..over);
            // Where a page that is loading belongs moves too, or is gone.
            if let Some(Navigation { kind: NavigationKind::Traverse(index), .. }) = &mut self.loading {
                match index.checked_sub(over) {
                    Some(place) => *index = place,
                    None => self.loading = None,
                }
            }
        }
        self.current = self.history.len() - 1;
        self.forget_unused();
    }

    /// Puts something else where the page is now, for all steps at which it is
    /// there.
    fn change_place(&mut self, new: &Place) {
        let id = self.history[self.current].place.id.clone();
        for entry in self.history.iter_mut().filter(|entry| entry.place.id == id) {
            entry.place = Place { step: entry.place.step, ..new.clone() };
        }
    }

    /// Notes what a script stored with the current entry.
    fn note(&mut self, own: Option<State>) {
        if let Some(entry) = self.history.get(self.current) {
            let place = Place { own, ..entry.place.clone() };
            self.change_place(&place);
        }
    }

    /// What the page may know of the history.
    fn past(&self, from: Option<Place>) -> Past {
        let mut entries: Vec<Place> = self.history.iter().map(|entry| entry.place.clone()).collect();
        entries.dedup_by(|next, entry| next.id == entry.id);
        let now = self.history.get(self.current);
        let at = now.and_then(|now| entries.iter().position(|entry| entry.id == now.place.id));
        Past { entries, at: at.unwrap_or(0), step: now.map_or(0, |now| now.step), from }
    }

    fn forget_unused(&mut self) {
        let history = &self.history;
        self.kept.retain(|document| history.iter().any(|entry| entry.place.document == document));
    }

    fn update_history(&self) {
        self.shown.view.history.set((self.history.len().max(1), self.current));
        if let Some(entry) = self.history.get(self.current) {
            self.shown.view.set_box_entry(&entry.place.id);
        }
    }

    /// Notes how the page is left.
    fn save_scroll(&mut self) {
        // Those after it only hear its address if it says so by now.
        let (id, policy) = (self.shown.id, self.shown.view.policies().referrer());
        for entry in self.history.iter_mut().filter(|entry| entry.place.document == id) {
            entry.place.referrer_policy = policy;
        }
        if let Some(entry) = self.history.get_mut(self.current) {
            self.shown.view.save_boxes();
            entry.scroll = self.shown.view.page_scroll();
        }
    }

    fn show(&mut self, loaded: Loaded, id: u64, coming: Coming, is_typed: bool) {
        let Loaded {
            allows_text: _,
            text: _,
            url,
            content,
            content_type,
            encoding,
            referrer,
            last_modified,
            wishes,
            language,
            network,
            before,
            failure,
            realm,
            navigated,
        } = loaded;
        for (url, headers) in &before {
            self.tabs.enter(&Policies::from_response(url, 0, headers), Some(url));
        }
        self.tabs.enter(&network.policies, url.as_ref());
        let setup = Setup {
            tabs: self.tabs.clone(),
            fonts: self.fonts.clone(),
            session: self.session.clone(),
            storage: self.storage.clone(),
            signal: self.signal.clone(),
            viewport: self.viewport,
            scale: self.scale,
            encoding,
        };
        // What another site did on the way there is not for the old page to know.
        let is_direct = |url: &Url| before.iter().all(|(hop, _)| hop.origin() == url.origin());
        let to = url.clone().filter(is_direct).map(|url| (url, coming.kind.clone()));
        let goal = url.as_ref().and_then(Url::fragment).map(|name| Goal::Fragment(name.to_owned()));
        let mut shown = match content {
            Content::Static(mut document, sheets) => {
                let root = document.root();
                if let Some(language) = language {
                    document.set_default_language(root, &language);
                }
                let metas = document.descendants(root).filter(|id| {
                    document.element(*id).is_some_and(|e| {
                        e.is_html("meta") && (e.attr("http-equiv").is_some() || e.is_color_scheme())
                    })
                });
                for meta in metas.collect::<Vec<_>>() {
                    document.read_language(meta);
                    document.read_scheme(meta);
                }
                let view = View::new(setup, *document, sheets, url, network);
                // Scripts can still come later, as from the console.
                view.opens_windows.set(self.opens_windows);
                Shown { came_from: (referrer, last_modified), ..Shown::new(id, view, goal, coming) }
            }
            content @ (Content::Scripted(_) | Content::Arriving(_)) => {
                let policies = network.policies.clone();
                let client = network.reserved.clone();
                let origin = Origin {
                    client,
                    referrer,
                    content_type,
                    encoding,
                    last_modified,
                    refresh: wishes.refresh,
                    speculation: wishes.speculation,
                    language,
                    load: navigated.map(Box::new),
                    ..origin(url.as_ref(), policies)
                };
                let view = View::new(setup, Document::new(), Vec::new(), url, network);
                view.is_parsing.set(true);
                view.opens_windows.set(self.opens_windows);
                let mut shown = Shown::new(id, view, goal, coming);
                let input = match content {
                    Content::Arriving(feed) => Input::Arriving(feed),
                    Content::Scripted(markup) => Input::Whole(markup),
                    Content::Static(..) => unreachable!("this has no scripts"),
                };
                shown.start_scripts(origin, input);
                // It is blank at first.
                let frame = self.previous.take();
                self.previous =
                    frame.or_else(|| Some((self.shown.view.frame(), self.shown.view.page_scroll())));
                // The page itself has nothing to do then, so it may rest before.
                self.signal.wake_at(shown.started + PATIENCE);
                shown
            }
        };
        shown.failure = failure;
        if shown.scripts.is_none() {
            self.previous = None;
        }
        shown.view.shows_bars.set(self.shows_bars);
        shown.view.has_caret.set(self.has_caret);
        self.replace(shown, to, is_typed);
        self.note_challenge(realm);
        self.signal.wake();
    }

    /// Shows a document, keeping the previous one if history may return to it.
    /// The old one hears where this goes, if that is of the same origin. It has
    /// no view transition to an address that the user typed.
    fn replace(&mut self, new: Shown, to: Option<(Url, Kind)>, is_typed: bool) {
        (self.dragged, self.gesture, self.pressed_at) = (None, None, None);
        self.held = None;
        let mut old = std::mem::replace(&mut self.shown, new);
        old.view.clear_article();
        if matches!(old.goal, Some(Goal::Text(..))) {
            old.goal = None;
        }
        // Documents without scripts can have view transitions too.
        if to.is_some() && !is_typed && old.scripts.is_none() && old.view.navigation_types().is_some() {
            let Scripts { vm, world } = old.scripts();
            // Only what was seen can go over into something else.
            world.run_frame(vm);
        }
        self.tabs.set_post(self.shown.scripts.as_ref().map(|scripts| scripts.world.post.clone()));
        if let Some(Scripts { vm, world }) = &mut old.scripts {
            left(vm, world, to, is_typed);
            // A sandbox makes the new one of another origin.
            let sandbox = self.shown.view.policies().sandbox();
            let is_own = sandbox.allows(spook_net::policies::Sandbox::SAME_ORIGIN);
            if let Some(captured) = old.view.take_captured().filter(|_| is_own) {
                self.shown.view.give_captured(captured);
                self.shown.scripts();
            }
            world.post.set_asleep(true);
            old.view.navigations();
        }
        // Dropping it closes its cameras, microphones and calls.
        let has_recorded = old
            .scripts
            .as_ref()
            .is_some_and(|scripts| scripts.world.tracks.has_recorded.get() || scripts.world.peers.are_open());
        if !has_recorded
            && self.history.iter().any(|entry| entry.place.document == old.id)
            && let Some(due) = self.kept.put(old)
        {
            self.signal.wake_at(due);
        }
    }

    // State.

    pub fn url(&self) -> Option<&Url> {
        self.shown.url.as_ref()
    }

    /// The document's title, or an empty string.
    pub fn title(&self) -> &str {
        &self.shown.title
    }

    /// Takes what the page wrote to the console since the last call.
    pub fn messages(&self) -> Vec<Message> {
        self.shown.view.messages()
    }

    /// Runs a script in the page, as if it was typed into the console, and
    /// returns the result as text.
    pub fn evaluate(&mut self, source: &str) -> Result<String, String> {
        let Scripts { vm, world } = self.shown.scripts();
        let result = world.clone().task(vm, |cx| {
            let result = cx.vm.run_script(source, "console").and_then(|value| cx.text(value));
            result.map_err(|error| match error {
                Error::Exception(value) => cx.text(value).unwrap_or_default(),
                _ => "the script was stopped".to_owned(),
            })
        });
        self.after_scripts();
        result
    }

    // Geometry. All in CSS pixels.

    pub fn resize(&mut self, width: f32, height: f32) {
        self.set_viewport(Viewport { width, height, ..self.viewport });
    }

    /// Whether the user prefers dark pages. It is up to them what they make of
    /// it.
    pub fn set_prefers_dark(&mut self, dark: bool) {
        self.set_viewport(Viewport { dark, ..self.viewport });
    }

    fn screen(&self) -> Screen {
        Screen { viewport: Viewport { density: self.scale, ..self.viewport }, scale: self.scale }
    }

    fn set_viewport(&mut self, viewport: Viewport) {
        if viewport != self.viewport {
            self.viewport = viewport;
            self.shown.view.viewport.set(viewport);
            self.shown.view.frame();
            self.signal.wake();
        }
    }

    /// Sets how many device pixels there are per CSS pixel, which is best known
    /// before a page loads. Drawing sets it too.
    pub fn set_scale(&mut self, scale: f32) {
        if self.scale != scale {
            self.scale = scale;
            self.shown.view.set_scale(scale);
            self.shown.last_frame = None;
            self.signal.wake();
        }
    }

    pub fn viewport_height(&self) -> f32 {
        self.viewport.height
    }

    pub fn scroll(&self) -> f32 {
        self.shown.view.page_scroll()[1]
    }

    /// Returns true if this moved the page.
    pub fn scroll_by(&mut self, delta: f32) -> bool {
        self.scroll_to(self.scroll() + delta)
    }

    pub fn scroll_to(&mut self, position: f32) -> bool {
        self.shown.goal = None;
        let [across, _] = self.shown.view.page_scroll();
        self.shown.view.set_scroll([across, position])
    }

    pub fn content_height(&mut self) -> f32 {
        self.shown.view.settled().tree.height
    }

    // Input. Points are relative to the viewport.

    /// The `id` attribute of the innermost element with one at a point.
    pub fn element_id_at(&mut self, x: f32, y: f32) -> Option<String> {
        self.around(x, y, |element| element.attr("id").map(str::to_owned))
    }

    /// Where the element with an `id` is: left, top, width and height.
    pub fn element_rect(&mut self, id: &str) -> Option<[f32; 4]> {
        let view = &self.shown.view;
        let node = {
            let document = view.document.borrow();
            document.element_by_id(document.root(), id)?
        };
        let rect = view.boxes(node).first().copied()?;
        Some([rect.x, rect.y, rect.width, rect.height].map(|length| length as f32))
    }

    /// These attributes of all elements that have the first of them, in the order
    /// of the document.
    pub fn attributes<const N: usize>(&self, names: [&str; N]) -> Vec<[Option<String>; N]> {
        let document = self.shown.view.document.borrow();
        let elements = document.descendants(document.root()).filter_map(|node| document.element(node));
        let known = elements.filter(|element| names.first().is_some_and(|name| element.attr(name).is_some()));
        known.map(|element| names.map(|name| element.attr(name).map(str::to_owned))).collect()
    }

    /// The target of the link at a point.
    pub fn link_at(&mut self, x: f32, y: f32) -> Option<Url> {
        let href = self.around(x, y, |e| e.link().filter(|_| leads_somewhere(e)).map(str::to_owned))?;
        let view = self.shown.view.view_at(x, y).0;
        if let Some(scripts) = &self.shown.scripts {
            return scripts.world.resolve(view.root, &href);
        }
        loader::resolve_in(view.encoding.get(), view.base().as_ref(), &href)
    }

    /// The first answer for the element at a point or one around it.
    fn around<T>(&self, x: f32, y: f32, find: impl Fn(&spook_dom::Element) -> Option<T>) -> Option<T> {
        let (view, x, y) = self.shown.view.view_at(x, y);
        let hit = view.hit(x, y)?;
        let document = self.shown.view.document.borrow();
        std::iter::once(hit).chain(document.ancestors(hit)).find_map(|n| find(document.element(n)?))
    }

    pub fn cursor_at(&self, x: f32, y: f32) -> MouseCursor {
        if let Some(resizing) = &self.resizing {
            return resizing.cursor;
        }
        if self.dragged.is_some() || self.bar_at([x, y]).is_some() {
            return MouseCursor::Default;
        }
        let (view, x, y) = self.shown.view.view_at(x, y);
        view.cursor(x, y)
    }

    /// The text control at a point, and where in its text that is.
    fn text_at(&self, x: f32, y: f32) -> Option<u32> {
        let (view, x, y) = self.shown.view.view_at(x, y);
        let node = view.hit(x, y)?;
        view.document.borrow().element(node).filter(|element| element.is_text_control())?;
        view.text_offset(node, x, y)
    }

    /// Presses and releases the mouse, and follows the link at a point, if
    /// any. Returns whether there was one.
    pub fn click(&mut self, x: f32, y: f32) -> bool {
        let is_link = self.link_at(x, y).is_some();
        self.mouse_pressed(x, y, 0, Modifiers::default());
        self.mouse_released(x, y, 0, Modifiers::default());
        is_link
    }

    pub fn mouse_moved(&mut self, x: f32, y: f32, modifiers: Modifiers) {
        self.shown.mouse = None;
        if self.corner_moved([x, y]) || self.bar_moved([x, y]) || self.deck_moved([x, y]) {
            return;
        }
        let view = &self.shown.view;
        let now = view.places(view.stamp());
        self.shown.mouse = Some(Resting::new(mouse(x, y, 0, modifiers), now));
        let hovered = |page: &Self| page.shown.view.document.borrow().interaction().hovered;
        let before = hovered(self);
        self.move_mouse(x, y, modifiers);
        if hovered(self) != before {
            self.point_at(x, y);
        }
    }

    /// Notes the link at a point, to connect to its server early if the mouse
    /// rests there. Nothing is sent that tells more than that.
    fn point_at(&mut self, x: f32, y: f32) {
        let link = self.link_at(x, y).filter(|url| matches!(url.scheme(), "http" | "https"));
        if link.as_ref() == self.pointed.as_ref().map(|(url, _)| url) {
            return;
        }
        self.pointed = link.map(|url| (url, Instant::now()));
        if self.pointed.is_some() {
            self.shown.view.wake_at(Instant::now() + REST);
        }
    }

    /// Lets the page say whether to load what the link under the mouse leads to.
    fn consider(&mut self, is_pressed: bool) {
        let link = {
            let document = self.shown.view.document.borrow();
            let Some(hovered) = document.interaction().hovered else { return };
            let mut around = std::iter::once(hovered).chain(document.ancestors(hovered));
            around.find(|n| document.element(*n).is_some_and(leads_somewhere))
        };
        if let (Some(link), Some(Scripts { vm, world })) = (link, &mut self.shown.scripts) {
            world.clone().task(vm, |cx| speculation::consider(cx, link, is_pressed));
        }
    }

    fn move_mouse(&mut self, x: f32, y: f32, modifiers: Modifiers) {
        if self.shown.scripts.is_some() {
            let mouse = mouse(x, y, 0, modifiers);
            let Scripts { vm, world } = self.shown.scripts();
            let moved = measure(Stage::Script, || input::mouse_moved(vm, world, mouse));
            if moved
                && let Some(node) = world.input.dragged_field()
                && let Some(offset) = self.shown.view.view_of(node).drag_offset(node, [x, y])
            {
                let Scripts { vm, world } = self.shown.scripts();
                measure(Stage::Script, || input::text_dragged(vm, world, offset));
            }
            self.select_until([x, y], modifiers);
            self.carry_on();
            return self.after_scripts();
        }
        let hovered = self.shown.view.hit(x, y);
        self.hover(hovered);
    }

    /// Selects text up to the mouse, if that is what it does.
    fn select_until(&mut self, at: [f32; 2], modifiers: Modifiers) {
        let Some(Scripts { vm, world }) = &mut self.shown.scripts else { return };
        let mouse = mouse(at[0], at[1], 0, modifiers);
        let node = measure(Stage::Script, || input::selection_dragged(vm, world, mouse));
        let scrolls_at = self.selecting.as_ref().map_or_else(Instant::now, |known| known.scrolls_at);
        self.selecting = node.map(|node| Selecting { at, modifiers, node, scrolls_at });
        self.scroll_past_edge();
    }

    /// Scrolls towards the mouse if it selects text and is further out than what
    /// it selects in can show. The further, the faster.
    fn scroll_past_edge(&mut self) {
        let now = Instant::now();
        let Some(Selecting { at, modifiers, node, scrolls_at }) = &mut self.selecting else { return };
        if now < *scrolls_at {
            return;
        }
        let inside = self.shown.view.view_of(*node);
        let mut moved = false;
        for (axis, sign) in [(0, -1.0), (0, 1.0), (1, -1.0), (1, 1.0)] {
            let Some((view, target)) = inside.find_scroller(Some(*node), axis, sign) else { continue };
            let Some((_, seen, ..)) = view.scrolled_area(target) else { continue };
            let at = at[axis] - view.corner()[axis];
            let far = if sign < 0.0 { seen[axis] - at } else { at - seen[axis] - seen[axis + 2] + 1.0 };
            if far > 0.0 {
                moved |= view.scroll_axis(target, axis, sign * (far * 0.3).clamp(2.0, 60.0));
            }
        }
        if moved {
            *scrolls_at = now + STEP;
            let (at, modifiers) = (*at, *modifiers);
            self.shown.goal = None;
            self.shown.view.wake_at(now + STEP);
            self.select_until(at, modifiers);
        }
    }

    /// Goes on with what the mouse drags while that rests. Only this wakes the
    /// page for it, so it sleeps again once nothing is dragged.
    fn carry_on(&mut self) {
        let scripts = self.shown.scripts.as_ref().filter(|scripts| !scripts.world.is_stopped());
        let Some(at) = scripts.and_then(|scripts| input::dragged_at(&scripts.world)) else {
            self.carrying = None;
            return;
        };
        let now = Instant::now();
        let new = Carrying { tells_at: now + AGAIN, near_since: None, scrolls_at: now };
        let Carrying { mut tells_at, near_since, mut scrolls_at } = self.carrying.take().unwrap_or(new);
        let steps = self.steps_at_edges(at.map(|side| side as f32));
        let near_since = (!steps.is_empty()).then(|| near_since.unwrap_or(now));
        if let Some(since) = near_since {
            scrolls_at = scrolls_at.max(since + LINGER);
            if now >= scrolls_at {
                scrolls_at = now + STEP;
                self.shown.goal = None;
                for (view, target, axis, by) in steps {
                    view.scroll_axis(target, axis, by);
                }
            }
        }
        let is_due = now >= tells_at;
        if is_due {
            tells_at = now + AGAIN;
        }
        let next = near_since.map_or(tells_at, |_| tells_at.min(scrolls_at));
        self.shown.view.wake_at(next);
        self.carrying = Some(Carrying { tells_at, near_since, scrolls_at });
        if is_due {
            let Scripts { vm, world } = self.shown.scripts();
            measure(Stage::Script, || input::drag_rests(vm, world));
            self.after_scripts();
        }
    }

    /// What scrolls, along which axis and how far, while the mouse has something
    /// near an edge. The nearer, the faster.
    fn steps_at_edges(&self, at: [f32; 2]) -> Vec<(Rc<View>, Option<NodeId>, usize, f32)> {
        let (inside, x, y) = self.shown.view.view_at(at[0], at[1]);
        let node = inside.hit_box(x, y);
        let step = |(axis, sign): (usize, f32)| {
            let (view, target) = inside.find_scroller(node, axis, sign)?;
            let (_, seen, ..) = view.scrolled_area(target)?;
            let from_start = at[axis] - view.corner()[axis] - seen[axis];
            let left = if sign < 0.0 { from_start } else { seen[axis + 2] - from_start };
            // Something has to be left in the middle where nothing scrolls.
            let edge = EDGE.min(seen[axis + 2] / 4.0);
            (left < edge).then(|| (view, target, axis, sign * ((edge - left) * 0.4).clamp(1.0, 20.0)))
        };
        [(0, -1.0), (0, 1.0), (1, -1.0), (1, 1.0)].into_iter().filter_map(step).collect()
    }

    /// The user has files from elsewhere over the page, of which only the types
    /// count. Returns what would become of them there.
    pub fn files_over(&mut self, x: f32, y: f32, modifiers: Modifiers, kinds: &[String]) -> Landing {
        let Scripts { vm, world } = self.shown.scripts();
        let mouse = mouse(x, y, 0, modifiers);
        let landing = measure(Stage::Script, || input::files_over(vm, world, mouse, kinds));
        self.after_scripts();
        landing
    }

    /// The user has the files elsewhere now, or they could not be read.
    pub fn files_left(&mut self) {
        let Scripts { vm, world } = self.shown.scripts();
        measure(Stage::Script, || input::files_left(vm, world));
        self.after_scripts();
    }

    /// Whether the page that shows now is the one that the user has files over.
    pub fn has_files_over(&self) -> bool {
        self.shown.scripts.as_ref().is_some_and(|scripts| input::has_files_over(&scripts.world))
    }

    /// The user drops files on the page. Whoever took time to read them has to look
    /// at [`Self::has_files_over`] first, as another page can be there by now.
    pub fn drop_files(&mut self, x: f32, y: f32, modifiers: Modifiers, files: Vec<ChosenFile>) -> Landing {
        self.note_typing();
        let Scripts { vm, world } = self.shown.scripts();
        let mouse = mouse(x, y, 0, modifiers);
        let landing = measure(Stage::Script, || input::drop_files(vm, world, mouse, files));
        self.after_scripts();
        landing
    }

    pub fn mouse_left(&mut self) {
        self.shown.mouse = None;
        // While it is pressed it can come back.
        if self.resizing.is_some() {
            return;
        }
        if let Some(Scripts { vm, world }) = &mut self.shown.scripts {
            measure(Stage::Script, || input::mouse_left(vm, world));
            return self.after_scripts();
        }
        self.hover(None);
    }

    fn hover(&mut self, hovered: Option<NodeId>) {
        let mut document = self.shown.view.document.borrow_mut();
        let now = document.interaction();
        document.set_interaction(Interaction { hovered, ..now });
    }

    /// `button` is 0 for the main button, 1 for the middle one and 2 for the
    /// other.
    pub fn mouse_pressed(&mut self, x: f32, y: f32, button: u8, modifiers: Modifiers) {
        if button == 0 {
            // Then nobody said that the mouse was released.
            (self.resizing, self.has_let_go) = (None, false);
            if self.bar_pressed([x, y]) || self.corner_pressed([x, y]) || self.deck_pressed([x, y]) {
                return;
            }
        } else if self.resizing.is_some() {
            return;
        }
        let (inside, left, top) = self.shown.view.view_at(x, y);
        let pressed = inside.hit_box(left, top);
        self.pressed_at = Some((inside, pressed));
        let offset = self.text_at(x, y);
        if button == 0 {
            self.consider(true);
        }
        let Scripts { vm, world } = self.shown.scripts();
        measure(Stage::Script, || input::mouse_pressed(vm, world, mouse(x, y, button, modifiers), offset));
        self.after_scripts();
    }

    /// Returns whether the host should show a menu for what is there, as the
    /// page has none of its own.
    pub fn mouse_released(&mut self, x: f32, y: f32, button: u8, modifiers: Modifiers) -> bool {
        if button == 0 && (self.dragged.take().is_some() || self.held.take().is_some()) {
            return false;
        }
        // The page did not hear of the press either, so there is no click.
        if self.resizing.is_some() || button == 0 && self.has_let_go {
            if button == 0 {
                (self.resizing, self.has_let_go) = (None, false);
            }
            return false;
        }
        self.selecting = None;
        let Scripts { vm, world } = self.shown.scripts();
        let shows_menu =
            measure(Stage::Script, || input::mouse_released(vm, world, mouse(x, y, button, modifiers)));
        self.after_scripts();
        shows_menu
    }

    /// Returns whether the mouse takes hold of the corner of a box.
    fn corner_pressed(&mut self, [x, y]: [f32; 2]) -> bool {
        let page = &self.shown.view;
        let (inside, left, top) = page.view_at(x, y);
        self.resizing = inside.hold_corner(page, [left, top], [x, y]);
        self.resizing.is_some()
    }

    /// Returns whether the mouse resizes a box.
    fn corner_moved(&mut self, point: [f32; 2]) -> bool {
        let Some(resizing) = &mut self.resizing else { return false };
        if !Rc::ptr_eq(&resizing.page, &self.shown.view) || !resizing.goes_on() {
            self.let_go_of_corner();
            return false;
        }
        let (node, values) = (resizing.node, resizing.follow(point));
        if !values.is_empty() {
            let Scripts { vm, world } = self.shown.scripts();
            measure(Stage::Script, || input::resized(vm, world, node, &values));
            self.after_scripts();
        }
        true
    }

    /// Ends that before the mouse is released. The box stays as it is. Returns
    /// whether there was one.
    fn let_go_of_corner(&mut self) -> bool {
        let is_held = self.resizing.take().is_some();
        self.has_let_go |= is_held;
        is_held
    }

    /// Returns whether the controls of a film or sound take the mouse.
    fn deck_moved(&mut self, [x, y]: [f32; 2]) -> bool {
        if let Some(Held { view, node, part, corner }) = &self.held {
            let (node, act) = (*node, view.deck_act(*node, *part, [x - corner[0], y - corner[1]]));
            if let Some(act) = act.filter(|act| matches!(act, Act::Seek(_) | Act::Volume(_))) {
                self.use_controls(node, act);
            }
            return true;
        }
        let (inside, left, top) = self.shown.view.view_at(x, y);
        if let Some((node, ..)) = inside.deck_at(left, top) {
            inside.use_deck(node);
            self.signal.wake();
        }
        false
    }

    /// The page does not hear of it, as it knows nothing about the controls:
    /// <https://html.spec.whatwg.org/multipage/media.html#user-interface>
    fn deck_pressed(&mut self, [x, y]: [f32; 2]) -> bool {
        let (inside, left, top) = self.shown.view.view_at(x, y);
        let Some((node, Some(part), point)) = inside.deck_at(left, top) else { return false };
        inside.use_deck(node);
        let act = inside.deck_act(node, part, point);
        self.held = Some(Held { view: inside, node, part, corner: [x - point[0], y - point[1]] });
        if let Some(act) = act {
            self.use_controls(node, act);
        }
        if part == Part::Fullscreen {
            self.toggle_fullscreen(node);
        }
        true
    }

    fn use_controls(&mut self, node: NodeId, act: Act) {
        let Scripts { vm, world } = self.shown.scripts();
        measure(Stage::Script, || spook_bindings::media_controls::act(vm, world, node, act));
        self.after_scripts();
    }

    fn bars(&self) -> Vec<Bar> {
        if !self.shows_bars {
            return Vec::new();
        }
        let window = [0.0, 0.0, self.viewport.width, self.viewport.height];
        bars::all(&self.shown.view, window, window)
    }

    fn bar_at(&self, point: [f32; 2]) -> Option<Bar> {
        self.bars().into_iter().rev().find(|bar| bar.is_at(point))
    }

    /// Returns whether a scrollbar takes the mouse.
    fn bar_moved(&mut self, point: [f32; 2]) -> bool {
        if let Some(Dragged { view, node, axis, grab }) = &self.dragged {
            view.show_bar(*node, *axis, true);
            let is_it = |bar: &Bar| {
                Rc::ptr_eq(&bar.view, view) && (bar.recent.node, bar.recent.axis) == (*node, *axis)
            };
            if let Some(bar) = self.bars().into_iter().find(is_it) {
                view.scroll_axis_to(*node, *axis, bar.follow(point, *grab));
            }
            return true;
        }
        let Some(bar) = self.bar_at(point) else { return false };
        bar.view.show_bar(bar.recent.node, bar.recent.axis, true);
        false
    }

    fn bar_pressed(&mut self, point: [f32; 2]) -> bool {
        let Some(bar) = self.bar_at(point) else { return false };
        self.shown.goal = None;
        let Bar { view, recent, .. } = &bar;
        self.dragged =
            Some(Dragged { view: view.clone(), node: recent.node, axis: recent.axis, grab: bar.grab(point) });
        self.bar_moved(point)
    }

    /// Turns the mouse wheel, which scrolls unless the page does something
    /// else. Returns true if this moved the page.
    pub fn wheel_turned(&mut self, x: f32, y: f32, by: [f32; 2], modifiers: Modifiers) -> bool {
        self.wheel_turned_at(x, y, by, modifiers, Instant::now())
    }

    /// The same for a turn that waited since `at`.
    pub fn wheel_turned_at(
        &mut self,
        x: f32,
        y: f32,
        by: [f32; 2],
        modifiers: Modifiers,
        at: Instant,
    ) -> bool {
        if let Some(Scripts { vm, world }) = &mut self.shown.scripts {
            let mouse = mouse(x, y, 0, modifiers);
            let goes_on =
                measure(Stage::Script, || input::wheel_turned(vm, world, mouse, by[0].into(), by[1].into()));
            self.after_scripts();
            if !goes_on {
                return false;
            }
        }
        self.shown.goal = None;
        let (inside, x, y) = self.shown.view.view_at(x, y);
        let hit = inside.hit_detail(x, y);
        let node = hit.map(|(node, ..)| node);
        let group = hit.and_then(|(_, _, marker)| marker?.host());
        let (by, mut gesture) = Gesture::turn(self.gesture.take(), by, at);
        let mut moved = false;
        for (axis, by) in by.into_iter().enumerate().filter(|(_, by)| *by != 0.0) {
            // The first scroller or contained boundary keeps the gesture.
            let held = gesture.as_ref().and_then(|gesture| gesture.targets[axis].clone());
            let find = || inside.wheel_target(node, group, axis, by, gesture.is_some());
            let Some((view, target)) = held.or_else(find) else { continue };
            moved |= view.wheel_axis(target, axis, by);
            if let Some(gesture) = &mut gesture {
                gesture.targets[axis] = Some((view, target));
            }
        }
        self.gesture = gesture;
        if let Some(Selecting { at, modifiers, .. }) = self.selecting.as_ref().filter(|_| moved) {
            self.select_until(*at, *modifiers);
        }
        moved
    }

    /// Says that fingers start to scroll on a trackpad, or that their momentum
    /// does. All turns of the wheel from here on belong together until there
    /// is a pause.
    pub fn wheel_started(&mut self) {
        self.wheel_started_at(Instant::now());
    }

    /// The same for one that waited since `at`.
    pub fn wheel_started_at(&mut self, at: Instant) {
        Gesture::start(&mut self.gesture, at);
    }

    /// What scrolls the last [`Self::scene`] while this page is busy. There is
    /// none if scripts may want to keep all of the page from scrolling.
    pub fn ahead(&self) -> Option<Ahead> {
        if self.previous.is_some() {
            return None;
        }
        let view = &self.shown.view;
        let blockers = self.shown.scripts.as_ref().map(|scripts| scripts.world.wheel_blockers());
        let blocked = view.inside(&blockers.unwrap_or_default())?;
        let current = self.gesture.as_ref().filter(|gesture| !gesture.is_over(Instant::now()));
        let own = |(inside, node): &Target| Rc::ptr_eq(inside, view).then_some(*node);
        let gesture = match current {
            Some(gesture) => Some(gesture.map(own)?),
            None => None,
        };
        Some(view.ahead(gesture, blocked))
    }

    fn key_origin(&self) -> (Rc<View>, Option<NodeId>) {
        let focused = self.shown.view.document.borrow().interaction().focused;
        let pressed = self
            .pressed_at
            .clone()
            .filter(|(view, node)| node.is_none_or(|node| view.document.borrow().is_connected(node)));
        match focused {
            Some(node) => (self.shown.view.view_of(node), Some(node)),
            None => pressed.unwrap_or_else(|| (self.shown.view.clone(), None)),
        }
    }

    /// Default action after the page and focused control have declined a key.
    pub fn scroll_block_by_key(&mut self, key: BlockKey) -> bool {
        self.shown.goal = None;
        let (view, node) = self.key_origin();
        view.scroll_block(node, key, self.keys_glide)
    }

    /// Scrolls for a key: what is around the element with the focus, or around
    /// where the mouse was last pressed. Lengths are in pixels, or in pages of
    /// what is scrolled.
    pub fn scroll_by_key(&mut self, by: [f32; 2], in_pages: bool) -> bool {
        self.shown.goal = None;
        let (view, node) = self.key_origin();
        let mut moved = false;
        for (axis, by) in by.into_iter().enumerate().filter(|(_, by)| *by != 0.0) {
            let Some((view, target)) = view.find_scroller(node, axis, by) else { continue };
            let page = if in_pages { view.page_length(target, axis) } else { 1.0 };
            moved |= match self.keys_glide {
                true => view.glide_axis(target, axis, by * page),
                false => view.jump_axis(target, axis, by * page),
            };
        }
        moved
    }

    /// Tells the page of a made up problem, for tests of what it does with them.
    pub fn report_test(&mut self, message: &str) {
        let Scripts { vm, world } = self.shown.scripts();
        spook_bindings::report_test(world, vm, message);
        self.after_scripts();
    }

    /// What the page asks to show on the whole screen. Here, it only fills the
    /// page. The host decides whether the window takes over the screen, and
    /// refuses that or ends it with [`Self::exit_fullscreen`].
    pub fn fullscreen_element(&self) -> Option<NodeId> {
        let document = self.shown.view.document.borrow();
        document.fullscreen_element(document.root())
    }

    pub fn wants_gamepads(&self) -> bool {
        self.shown.scripts.as_ref().is_some_and(|s| s.world.window(&s.vm).user.wants_gamepads.get())
    }

    pub fn gamepad(&mut self, index: usize, sample: Option<crate::Gamepad>) {
        if let Some(Scripts { vm, world }) = &mut self.shown.scripts {
            spook_bindings::gamepad::update(vm, world, index, sample);
            self.after_scripts();
        }
    }

    pub fn wants_pointer_lock(&self) -> bool {
        self.shown.scripts.as_ref().is_some_and(|s| spook_bindings::pointer_lock::requested(&s.world))
    }

    pub fn set_pointer_lock(&mut self, granted: bool) {
        if let Some(Scripts { vm, world }) = &mut self.shown.scripts {
            spook_bindings::pointer_lock::answer(vm, world, granted);
            self.after_scripts();
        }
    }

    pub fn relative_motion(&mut self, delta: (f64, f64), modifiers: Modifiers) {
        if let Some(Scripts { vm, world }) = &mut self.shown.scripts {
            input::relative_motion(vm, world, delta, modifiers);
            self.after_scripts();
        }
    }

    /// A click on the fullscreen button of a video.
    pub fn toggle_fullscreen(&mut self, node: NodeId) {
        let is_shown = {
            let document = self.shown.view.document.borrow();
            document.fullscreen_element(document.owner(node)) == Some(node)
        };
        let target = (!is_shown).then_some(node);
        let Scripts { vm, world } = self.shown.scripts();
        input::fullscreen(vm, world, target);
        self.after_scripts();
    }

    pub fn exit_fullscreen(&mut self) {
        if let Some(Scripts { vm, world }) = &mut self.shown.scripts {
            input::fullscreen(vm, world, None);
            self.after_scripts();
        }
    }

    /// Something used up that the user did something with the page. Returns
    /// whether that was still recent.
    pub fn use_up_activation(&mut self) -> bool {
        let Some(Scripts { world, .. }) = &self.shown.scripts else { return false };
        user_activation::use_up(world)
    }

    /// What the page hears of a mouse that rests has the keys that are held now.
    fn hold_modifiers(&mut self, key: &Key) {
        if let Some(resting) = &mut self.shown.mouse {
            resting.mouse.modifiers = key.modifiers;
        }
    }

    /// Returns whether the host may still use the key, as nothing here did.
    pub fn key_pressed(&mut self, key: &Key) -> bool {
        self.hold_modifiers(key);
        if self.typed_in != Some(self.shown.id) && self.caret_area().is_some() {
            self.note_typing();
        }
        if key.key == "Escape" && self.let_go_of_corner() {
            return false;
        }
        let is_command = key.modifiers.control || key.modifiers.meta;
        let selects_all = is_command && key.key.eq_ignore_ascii_case("a");
        let has_access_key = || {
            key.modifiers.alt
                && spook_bindings::access_keys::is_one(
                    &self.shown.view.document.borrow(),
                    self.shown.view.root,
                    key,
                )
        };
        let needs_scripts =
            selects_all || (key.key == "Tab" && !is_command) || has_access_key() || self.has_caret;
        if self.shown.scripts.is_none() && !needs_scripts {
            return true;
        }
        let Scripts { vm, world } = self.shown.scripts();
        let is_free = measure(Stage::Script, || input::key_pressed(vm, world, key));
        self.after_scripts();
        is_free
    }

    /// Selects all text of the control with the focus, or of the page.
    pub fn select_all(&mut self) {
        let Scripts { vm, world } = self.shown.scripts();
        measure(Stage::Script, || input::select_all(vm, world));
        self.after_scripts();
    }

    /// Undoes or redoes an edit chosen from the menu.
    pub fn replay_edit(&mut self, forward: bool) {
        if let Some(Scripts { vm, world }) = &mut self.shown.scripts {
            measure(Stage::Script, || input::replay_edit(vm, world, forward));
            self.after_scripts();
        }
    }

    pub fn key_released(&mut self, key: &Key) {
        self.hold_modifiers(key);
        if let Some(Scripts { vm, world }) = &mut self.shown.scripts {
            measure(Stage::Script, || input::key_released(vm, world, key));
            self.after_scripts();
        }
    }

    /// The window lost the keyboard. Drop a pending activation without
    /// delivering a key event or changing the focused element.
    pub fn cancel_key(&mut self) {
        if let Some(Scripts { world, .. }) = &self.shown.scripts
            && input::cancel_key(world).is_some()
        {
            self.signal.wake();
        }
    }

    /// Pastes something where the caret is, if the page lets it.
    pub fn paste(&mut self, clip: &Clip) {
        self.paste_item(&clip.clone().into());
    }

    /// The same with the picture there, if the page knows what to do with it.
    pub fn paste_item(&mut self, clip: &ClipItem) {
        self.note_typing();
        if let Some(Scripts { vm, world }) = &mut self.shown.scripts {
            measure(Stage::Script, || input::paste(vm, world, clip));
            self.after_scripts();
        }
    }

    /// What the user copies here, and removes too if it is `cut`. The page may
    /// make it something else.
    pub fn copy(&mut self, cut: bool) -> Option<Clip> {
        let Some(Scripts { vm, world }) = &mut self.shown.scripts else {
            return self.shown.view.copied_text().map(|text| Clip::from_selection(text, None));
        };
        measure(Stage::Script, || input::copy(vm, world, cut));
        self.after_scripts();
        self.copied()
    }

    /// Shows text that an input method is still changing where the caret is, and
    /// which bytes of it are selected. The last text is final.
    pub fn compose(&mut self, text: &str, selected: Option<(usize, usize)>, is_final: bool) {
        self.note_typing();
        if let Some(Scripts { vm, world }) = &mut self.shown.scripts {
            measure(Stage::Script, || input::compose(vm, world, text, selected, is_final));
            self.after_scripts();
        }
    }

    /// Keeps what an input method was changing as it is.
    pub fn finish_composing(&mut self) {
        if let Some(Scripts { vm, world }) = &mut self.shown.scripts {
            measure(Stage::Script, || input::finish_composing(vm, world));
            self.after_scripts();
        }
    }

    /// Where text is typed, as `[x, y, width, height]`.
    pub fn caret_area(&self) -> Option<[f32; 4]> {
        self.shown.view.caret_area()
    }

    /// The selected text in the control with the focus, or in the page.
    pub fn selected_text(&self) -> Option<String> {
        let own = input::selected_text(&self.shown.scripts.as_ref()?.world);
        own.or_else(|| self.shown.view.copied_text())
    }

    fn after_scripts(&mut self) {
        self.follow();
        self.settle();
        self.signal.wake();
    }

    // Drawing.

    /// Draws the visible part of the page. `pixels` receives `width` by
    /// `height` opaque RGBA pixels with no padding between rows, and `scale` is
    /// the number of them per CSS pixel. Returns false, drawing nothing, if the
    /// buffer is not exactly that size.
    pub fn render(&mut self, pixels: &mut [u8], width: u32, height: u32, scale: f32) -> bool {
        let scene = self.scene(scale);
        let rasterizer = &mut self.rasterizer;
        measure(Stage::Draw, || rasterizer.draw(&scene, pixels, width, height, scale))
    }

    #[cfg(test)]
    pub(crate) fn view(&self) -> &Rc<View> {
        &self.shown.view
    }

    #[cfg(test)]
    pub(crate) fn frame(&self) -> Rc<Frame> {
        self.shown.view.frame()
    }

    /// Gives back the memory of where everything is on the page, while nobody
    /// sees it. Drawing the page or asking for places in it brings all of that
    /// back, which takes as long as laying it out for the first time. Without
    /// anything to give back this costs nothing.
    pub fn drop_boxes(&mut self) {
        (self.previous, self.drawn) = (None, None);
        self.shown.view.drop_boxes();
    }

    /// The visible part of the page as it is now, for drawing it elsewhere with
    /// a [`Self::rasterizer`]. Counts as drawing it.
    pub fn scene(&mut self, scale: f32) -> Scene {
        self.set_scale(scale);
        if let Some((frame, scroll)) = &self.previous {
            return Scene::new(frame.painting.list.clone(), frame.painting.background, *scroll);
        }
        self.drawn = Some(self.shown.stamp());
        let view = &self.shown.view;
        let frame = view.frame();
        if let FirstLook::Wanted(end) = view.first_look.get()
            && !frame.painting.list.items.is_empty()
        {
            view.first_look.set(FirstLook::Over);
            if end.is_some() {
                self.signal.wake();
            }
        }
        let (own, background) = view.shown();
        let list = if view.has_embedded() { view.drawing() } else { own };
        let mut scene = Scene::new(list, background, view.page_scroll());
        if self.shows_bars {
            let now = Instant::now();
            self.drawn_bars = bars::looks(view, now);
            scene.over = bars::drawing(&self.bars(), now);
        }
        let view = &self.shown.view;
        self.drawn_drag = view.dragged_to();
        view.draw_dragged(&mut scene.over);
        scene
    }

    /// The same for somebody who plays its tracks. The page then sleeps while
    /// nothing else happens. So [`Self::catch_up`] has to come before anything
    /// else is done with it.
    pub fn played_scene(&mut self, scale: f32) -> Scene {
        let mut scene = self.scene(scale);
        if self.previous.is_none() {
            let view = &self.shown.view;
            let has_listeners = |scripts: &Scripts| scripts.world.hears_styles.get();
            let mut player = Player::new(self.shown.scripts.as_ref().is_some_and(has_listeners));
            // Whoever draws this does not keep it if it is heavy.
            player.can_play = !scene.is_heavy();
            view.play(&mut player);
            scene.tracks = player.tracks;
            // Something may have come into view.
            if let Some(next) = view.next_motion() {
                view.wake_at(next);
            }
        }
        scene
    }

    /// Brings animations to where they are by now, if they went on without the
    /// page.
    pub fn catch_up(&mut self) {
        if self.follow_tracks() {
            self.signal.wake();
        }
    }

    /// Does something about a point where the user pointed at some time. By
    /// now things may be elsewhere, but the user meant what showed there.
    pub fn pointed_at<T>(&mut self, at: Instant, [x, y]: [f32; 2], run: impl FnOnce(&mut Self) -> T) -> T {
        self.catch_up();
        self.shown.view.see(Some((at, [x, y])));
        let result = run(self);
        self.shown.view.see(None);
        result
    }

    /// Returns whether there was anything to do.
    fn follow_tracks(&mut self) -> bool {
        let Shown { id, scripts, view, last_frame, .. } = &mut self.shown;
        if self.previous.is_some() || !view.is_behind() {
            return false;
        }
        match scripts {
            Some(Scripts { vm, world }) if !world.is_stopped() => {
                measure(Stage::Script, || world.run_frame(vm));
                view.start_motion(world.is_complete());
                *last_frame = Some((Instant::now(), (*id, view.stamp())));
                self.follow();
                self.settle();
            }
            _ => view.advance_alone(),
        }
        true
    }

    /// Draws scenes of this page and its siblings, on any thread.
    pub fn rasterizer(&self) -> Rasterizer {
        Rasterizer::new(self.fonts.glyphs())
    }
}

#[test]
fn what_nobody_observes_costs_nothing() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html("<!doctype html><p id=p>text</p><script></script>", None);
    // With scripts, the document is only read once the page goes on.
    page.wait();
    let show = |page: &mut Page| {
        for step in 0..3 {
            page.evaluate(&format!("p.style.transform = 'translate({step}px)'")).unwrap();
            page.wait();
            page.scene(1.0);
        }
        page.wait();
    };
    show(&mut page);
    // Nobody looked for its largest content.
    assert_eq!(page.shown.view.searched.get(), [0; 3]);
    page.shown.view.wants_frame.set(false);
    page.key_pressed(&Key { key: "a".into(), ..Default::default() });
    assert!(!page.shown.view.wants_frame.get(), "an event asked for a frame");
    assert_eq!(page.evaluate("performance.eventCounts.get('keydown')").unwrap(), "1");

    // Whoever comes late hears of what is there.
    let mut page = Page::new(200.0, 100.0);
    page.load_html("<!doctype html><p id=p>text</p><script></script>", None);
    page.wait();
    show(&mut page);
    page.evaluate(
        "all = []; watch = new PerformanceObserver(list => all.push(...list.getEntries()));
        watch.observe({ type: 'largest-contentful-paint', buffered: true })",
    )
    .unwrap();
    show(&mut page);
    let known = "[all.length, all[0]?.element === p, all[0]?.startTime < performance.now()].join()";
    assert_eq!(page.evaluate(known).unwrap(), "1,true,true");
    let before = page.shown.view.searched.get();
    page.evaluate("watch.disconnect(); p.textContent = 'another text'").unwrap();
    show(&mut page);
    assert_eq!(page.shown.view.searched.get(), before);
}

#[test]
fn expired_history_scroll_leaves_late_content_alone() {
    let mut page = Page::new(200.0, 100.0);
    let url = Url::parse("https://example.org/list").unwrap();
    page.load_html("<!doctype html><body>", Some(url.clone()));
    page.push_history(Entry {
        place: Place::new(url, page.shown.id),
        step: 1,
        scroll: [0.0, 900.0],
        remains: Rc::default(),
    });
    page.update_history();
    page.restore_position([0.0, 900.0], Some(Instant::now()));
    assert!(page.shown.goal.is_some());
    page.evaluate("document.body.style.height='2000px'").unwrap();
    assert!(page.shown.goal.is_none());
    assert_eq!(page.scroll(), 0.0);
}

#[test]
fn view_transition_uses_css_animations() {
    let mut page = Page::new(24.0, 24.0);
    page.load_html(
        "<style>html { background:red } ::view-transition-group(root) {
         animation-duration: 1s; animation-timing-function: linear }</style>",
        None,
    );
    let view = page.shown.view.clone();
    assert!(view.capture_transition());
    page.evaluate("document.documentElement.style.background = 'blue'").unwrap();
    assert!(view.activate_transition());
    let now = view.motion.animations.borrow().now();
    view.motion.advance(now);
    assert!(view.transition_running());
    view.motion.advance(now + 500.0);
    let mut pixels = [0; 24 * 24 * 4];
    assert!(page.render(&mut pixels, 24, 24, 1.0));
    assert!(pixels[0].abs_diff(128) <= 1, "{:?}", &pixels[..4]);
    assert!(pixels[2].abs_diff(128) <= 1);
    view.motion.advance(now + 1001.0);
    assert!(!view.transition_running());
    view.end_transition();
    assert!(page.render(&mut pixels, 24, 24, 1.0));
    assert_eq!(&pixels[..4], &[0, 0, 255, 255]);
}

#[test]
fn ended_transitions_keep_no_pictures() {
    let mut page = Page::new(24.0, 24.0);
    page.load_html("<style>html { background:red }</style><iframe></iframe>", None);
    page.wait();
    let view = page.shown.view.clone();
    let mut pixels = [0; 24 * 24 * 4];
    for is_shown in [false, true] {
        assert!(view.capture_transition());
        assert!(page.render(&mut pixels, 24, 24, 1.0));
        let list = Arc::downgrade(&view.drawing());
        assert!(!is_shown || view.activate_transition());
        view.end_transition();
        assert!(!view.keeps_pictures());
        assert!(page.render(&mut pixels, 24, 24, 1.0));
        assert!(list.upgrade().is_none());
    }
}

impl Shown {
    /// What scripts wait for, here and in workers.
    fn rest(&self) -> Rest {
        let due = self.view.is_making_frames().then(Instant::now).or_else(|| self.view.due());
        let timer = due.map_or(Rest::Forever, Rest::Until);
        let Some(Scripts { world, .. }) = &self.scripts else { return timer };
        // Scripts still have to hear about these.
        let has_news = self.view.wants_frame.get() || self.view.has_news();
        let frame = if world.wants_frame() || has_news { Rest::Until(Instant::now()) } else { Rest::Forever };
        world.rest().min(timer).min(frame)
    }

    fn new(id: u64, view: View, goal: Option<Goal>, coming: Coming) -> Self {
        let mut shown = Self {
            id,
            coming,
            url: None,
            view: Rc::new(view),
            scripts: None,
            came_from: Default::default(),
            titled: u64::MAX,
            title: String::new(),
            failure: None,
            sign_in: None,
            icon: host::Icon::default(),
            started: Instant::now(),
            goal,
            last_frame: None,
            mouse: None,
            remains: Rc::default(),
            is_filled: false,
            is_tidy: false,
        };
        shown.update();
        shown
    }

    fn stamp(&self) -> Stamp {
        (self.id, self.view.stamp())
    }

    fn start_scripts(&mut self, origin: Origin, input: Input) -> &mut Scripts {
        let document = self.view.document.clone();
        let (mut vm, world) = World::new(document, self.view.clone(), limits());
        let origin = Origin { serial: self.id, coming: std::mem::take(&mut self.coming), ..origin };
        self.view.has_scripts.set(true);
        open(&mut vm, &world, origin, input);
        self.view.share_post(&world.post);
        self.scripts.insert(Scripts { vm, world })
    }

    fn scripts(&mut self) -> &mut Scripts {
        if self.scripts.is_none() {
            let encoding = self.view.encoding.get();
            let (referrer, last_modified) = std::mem::take(&mut self.came_from);
            let own = origin(self.view.url.borrow().as_ref(), self.view.policies());
            let origin = Origin { encoding, referrer, last_modified, ..own };
            self.start_scripts(origin, Input::None);
        }
        match &mut self.scripts {
            Some(scripts) => scripts,
            None => unreachable!("they were just started"),
        }
    }

    /// Opens what hides a node until it is looked for. Returns false if a
    /// listener stopped that.
    fn reveal(&mut self, node: NodeId) -> bool {
        if !spook_bindings::is_covered(&self.view.document.borrow(), node) {
            return true;
        }
        let Scripts { vm, world } = self.scripts();
        measure(Stage::Script, || spook_bindings::reveal(vm, world, node))
    }

    /// Scrolls to the text that an address names, after opening what hides it.
    /// Returns whether there is any.
    fn show_text(&mut self, text: &Search) -> bool {
        let sight = self.view.show_text(text);
        if let Sight::Hidden(node) = sight {
            self.reveal(node);
            self.view.show_text(text);
        }
        sight != Sight::Missing
    }

    /// Scrolls to what a fragment names, after opening what hides it. If a
    /// listener stops that, this only goes there `anyway`.
    fn show_fragment(&mut self, name: &str, behavior: Behavior, anyway: bool) -> bool {
        use spook_bindings::{FragmentTarget, fragment_target};

        let target = fragment_target(&self.view.document.borrow(), self.view.root, name);
        if let FragmentTarget::Element(node) = target
            && !self.reveal(node)
            && !anyway
        {
            return false;
        }
        self.view.show_fragment(name, behavior)
    }

    fn is_complete(&self) -> bool {
        self.scripts.as_ref().is_none_or(|scripts| scripts.world.is_complete())
    }

    /// Notes the address and the title, for the host.
    fn update(&mut self) {
        self.url.clone_from(&self.view.url.borrow());
        let document = self.view.document.borrow();
        if self.titled == document.version() {
            return;
        }
        self.titled = document.version();
        let title = document.title(document.root());
        let text = title.map(|n| document.text_content(n)).unwrap_or_default();
        self.title = text.split_whitespace().collect::<Vec<_>>().join(" ");
    }
}

fn origin(url: Option<&Url>, policies: Arc<Policies>) -> Origin {
    let blank = || Url::parse("about:blank").expect("this is a valid address");
    Origin {
        url: url.cloned().unwrap_or_else(blank),
        referrer: String::new(),
        content_type: "text/html".to_owned(),
        encoding: Encoding::Utf8,
        last_modified: None,
        refresh: None,
        speculation: None,
        language: None,
        serial: 0,
        coming: Coming::default(),
        policies,
        client: None,
        load: None,
    }
}

/// A request by the user.
fn navigation_to(url: Url) -> Request {
    let destination = Destination::Document;
    Request { mode: Mode::Navigate, destination, ..Request::get(url, None) }
}

fn mouse(x: f32, y: f32, button: u8, modifiers: Modifiers) -> Mouse {
    Mouse { x: x.into(), y: y.into(), button, modifiers }
}
