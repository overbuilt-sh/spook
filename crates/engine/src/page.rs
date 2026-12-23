mod host;
mod tabs;

pub use host::{Context, Failure, FailureKind, Picture, Visit};
pub use tabs::{Tabs, Wish};

use crate::loader::{self, Content, Loaded};
use crate::network::{Network, Session, Signal};
use crate::profile::Profile;
use crate::site_data::SiteData;
use crate::view::{Frame, Message, Setup, View};
use spook_bindings::input::{self, Key, Modifiers, Mouse};
use spook_bindings::user_activation;
use spook_bindings::{
    Connect, Embedder, Input, Navigation as Wanted, Origin, Region, Rest, SessionAreas, State, World, open,
    shown, speculation, traversed,
};
use spook_css::{MouseCursor, Viewport};
use spook_dom::{Document, Interaction, NodeId};
use spook_encoding::Encoding;
use spook_graphics::Rasterizer;
use spook_js::{Error, Limits, Vm};
use spook_net::policies::Policies;
use spook_net::{Access, CacheMode, Cookie, Mode, Request, Url, registrable};
use spook_text::Fonts;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

/// Documents kept for going back and forward without loading them again.
const MAX_KEPT: usize = 8;
/// Time between two frames of an animation.
const FRAME: Duration = Duration::from_millis(16);
/// How long scripts may go on before the host gets its turn.
const TURN: Duration = Duration::from_millis(10);
/// How long the previous page stays while the new one has nothing to show.
const PATIENCE: Duration = Duration::from_secs(5);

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
    wishes: Vec<Wish>,
    wants_icons: bool,

    shown: Shown,
    /// What to draw until the new document has something to show.
    previous: Option<(Rc<Frame>, f32)>,
    /// The state of the page that was drawn last.
    drawn: Option<Stamp>,
    /// Whether the mouse is selecting text in a control.
    is_selecting: bool,

    history: Vec<Entry>,
    /// Documents that history entries refer to, oldest first.
    kept: Vec<Shown>,
    next_id: u64,
    current: usize,
    loading: Option<Navigation>,
    /// Where the link under the mouse leads, and since when it is there.
    pointed: Option<(Url, Instant)>,
}

/// How long the mouse is over a link before that seems to be on purpose.
const REST: Duration = Duration::from_millis(80);

type Stamp = (u64, crate::view::Stamp);

/// A document and what runs in it.
struct Shown {
    id: u64,
    view: Rc<View>,
    url: Option<Url>,
    /// Pages without scripts only get this once the user does something.
    scripts: Option<Scripts>,
    /// The version of the document that the title is from.
    titled: u64,
    title: String,
    failure: Option<Failure>,
    icon: host::Icon,
    started: Instant,
    /// Where to scroll to as soon as the page is long enough.
    goal: Option<Goal>,
    last_frame: Option<(Instant, Stamp)>,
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

enum Goal {
    Fragment(String),
    Position(f32),
}

struct Entry {
    url: Url,
    /// The [`Shown::id`] it was last shown with. Entries that only differ in
    /// their fragment or state share one.
    document: u64,
    scroll: f32,
    state: Option<State>,
    /// Of the document, once that is gone.
    title: String,
}

struct Navigation {
    url: Url,
    kind: NavigationKind,
    started: Instant,
    result: Receiver<Loaded>,
}

#[derive(Clone, Copy)]
enum NavigationKind {
    New,
    Replace,
    /// To an existing history entry.
    Traverse(usize),
}

/// How much memory the scripts of a page may use.
const MAX_HEAP: usize = 1 << 30;

impl Page {
    /// Creates an empty page of the given size in CSS pixels.
    pub fn new(width: f32, height: f32) -> Self {
        Self::with(width, height, Rc::new(Fonts::new()), Rc::default())
    }

    /// Creates a page that keeps cookies and stored data in a directory. Pages
    /// made any other way forget them, except for siblings of this one.
    pub fn with_profile(width: f32, height: f32, directory: &Path) -> std::io::Result<Self> {
        let session = Session::with_profile(Profile::open(directory)?);
        Ok(Self::with(width, height, Rc::new(Fonts::new()), Rc::new(session)))
    }

    /// Whether what sites store now will be there after a restart. It will not
    /// if another process uses the directory.
    pub fn keeps_data(&self) -> bool {
        self.session.profile.as_ref().is_some_and(Profile::is_kept)
    }

    /// Writes cookies and stored data to disk, and waits for that. Otherwise it
    /// happens on its own, a second after a change at most.
    pub fn save(&self) {
        self.session.save(true);
        if let Some(profile) = &self.session.profile {
            profile.finish();
            self.session.client.finish();
        }
    }

    fn with(width: f32, height: f32, fonts: Rc<Fonts>, session: Rc<Session>) -> Self {
        Self::for_tab(Viewport { width, height }, fonts, session, Rc::default(), Rc::default())
    }

    fn for_tab(
        viewport: Viewport,
        fonts: Rc<Fonts>,
        session: Rc<Session>,
        storage: Rc<SessionAreas>,
        tabs: Rc<Tabs>,
    ) -> Self {
        let signal = Arc::<Signal>::default();
        session.tabs.borrow_mut().push(Rc::downgrade(&storage));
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
            fonts,
            session,
            storage,
            signal,
            rasterizer: Rasterizer::default(),
            viewport,
            scale: 1.0,
            opens_windows: false,
            tabs,
            wishes: Vec::new(),
            wants_icons: false,
            shown: Shown::new(0, view, None),
            previous: None,
            drawn: None,
            is_selecting: false,
            history: Vec::new(),
            kept: Vec::new(),
            next_id: 1,
            current: 0,
            loading: None,
            pointed: None,
        }
    }

    /// Creates another page that shares this one's font caches, cookies and
    /// stored data.
    pub fn sibling(&self) -> Self {
        let Viewport { width, height } = self.viewport;
        let mut page = Self::with(width, height, self.fonts.clone(), self.session.clone());
        page.set_scale(self.scale);
        page.signal.set_host(self.signal.host());
        if self.tabs.is_on.get() {
            page.set_opens_tabs(true);
        }
        page
    }

    /// Like [`Page::sibling`], but with cookies and stored data of its own.
    pub fn private_sibling(&self) -> Self {
        let Viewport { width, height } = self.viewport;
        let mut session = Session::default();
        session.region.clone_from(&self.session.region);
        let mut page = Self::with(width, height, self.fonts.clone(), Rc::new(session));
        page.set_scale(self.scale);
        page.signal.set_host(self.signal.host());
        page
    }

    /// The cookies that this page has, also those that scripts do not see.
    pub fn cookies(&self) -> Vec<Cookie> {
        let list = |url| self.session.client.cookies.list(url, &Access::user(url));
        self.url().map(list).unwrap_or_default()
    }

    /// Removes all cookies of this page's site, whatever their paths.
    pub fn remove_cookies(&self) {
        if let Some(host) = self.url().and_then(Url::host_str) {
            let site = registrable(host);
            self.session.client.cookies.remove(|cookie| registrable(&cookie.domain) == site);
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

    /// Lets scripts open windows. Nobody sees them, so this is for hosts that
    /// have no screen; elsewhere the page itself goes to what it would open.
    pub fn set_opens_windows(&mut self, opens_windows: bool) {
        self.opens_windows = opens_windows;
        self.shown.view.opens_windows.set(opens_windows);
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
        let network = Network::new(&self.session);
        self.show(loader::parse(html.to_owned(), base, Encoding::Utf8, network), None);
        self.previous = None;
    }

    /// Starts loading `url` on behalf of the user. The current document stays
    /// until [`Self::poll`] picks up the new one.
    pub fn navigate(&mut self, url: Url) {
        self.start(navigation_to(url), NavigationKind::New);
    }

    pub fn reload(&mut self) {
        if let Some(entry) = self.history.get(self.current) {
            let request = Request { cache: CacheMode::NoCache, ..navigation_to(entry.url.clone()) };
            self.start(request, NavigationKind::Traverse(self.current));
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
        let Entry { url, document, scroll, state, .. } = &self.history[index];
        let (url, document, scroll, state) = (url.clone(), *document, *scroll, state.clone());
        let kept = self.kept.iter().position(|shown| shown.id == document);
        if document != self.shown.id && kept.is_none() {
            // This should look as it did, and not as it does now.
            let request = Request { cache: CacheMode::ForceCache, ..navigation_to(url) };
            return self.start(request, NavigationKind::Traverse(index));
        }
        self.loading = None;
        self.save_scroll();
        self.current = index;
        if let Some(kept) = kept {
            let shown = self.kept.remove(kept);
            self.replace(shown);
            self.shown.view.viewport.set(self.viewport);
            self.shown.view.scale.set(self.scale);
            self.previous = None;
        }
        self.update_history();
        self.shown.view.set_url(url.clone());
        self.shown.update();
        if let Some(Scripts { vm, world }) = &mut self.shown.scripts {
            if kept.is_some() {
                world.post.set_asleep(false);
                shown(vm, world, true);
            }
            traversed(vm, world, url, state);
        }
        self.shown.view.set_scroll(scroll);
        self.signal.wake();
    }

    fn start(&mut self, request: Request, kind: NavigationKind) {
        // Replacing `loading` drops the old receiver, which cancels delivery.
        let (sender, result) = channel();
        let url = request.url.clone();
        let (signal, network) = (self.signal.clone(), Network::new(&self.session));
        let ahead = self.shown.view.prefetched.borrow_mut().take(&request);
        std::thread::spawn(move || {
            let show = |loaded| {
                let is_wanted = sender.send(loaded).is_ok();
                signal.wake();
                is_wanted
            };
            loader::load(&request, ahead, network, show, || signal.wake());
        });
        self.loading = Some(Navigation { url, kind, started: Instant::now(), result });
    }

    /// Lets the page go on: takes in finished background work and runs
    /// scripts. Returns true if the page should be drawn again.
    pub fn poll(&mut self) -> bool {
        self.signal.clear();
        self.shown.view.woken();
        self.session.clear_as_asked();
        if let Some(navigation) = &self.loading {
            match navigation.result.try_recv() {
                Ok(loaded) => {
                    self.session.clear_as_asked();
                    self.finish(loaded);
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.loading = None,
            }
        }
        if let Some((url, _)) = self.pointed.take_if(|(_, since)| since.elapsed() >= REST) {
            Network::new(&self.session).connect(&url, None, Connect::Fully { with_credentials: true });
            self.consider(false);
        }
        self.shown.view.receive();
        self.run_errands();
        self.turn();
        self.follow();
        self.settle();
        self.needs_drawing()
    }

    /// Whether anything changed since the page was last drawn.
    pub fn needs_drawing(&self) -> bool {
        self.previous.is_none() && self.drawn != Some(self.shown.stamp())
    }

    /// Runs what scripts have to do now.
    fn turn(&mut self) {
        self.shown.view.advance_pictures();
        let stamp = self.shown.stamp();
        let Shown { id, scripts, view, last_frame, .. } = &mut self.shown;
        let Some(Scripts { vm, world }) = scripts else { return };
        while let Some((id, result)) = view.answer() {
            view.clear_as_asked();
            world.respond(vm, id, result);
        }
        match world.run(vm, TURN) {
            Some(Duration::ZERO) => {
                // That there is more to do has to show.
                view.wake_at(Instant::now());
                self.signal.wake();
            }
            Some(delay) => view.wake_at(Instant::now() + delay),
            None => {}
        }
        view.is_parsing.set(world.is_parsing());
        let is_new = last_frame.as_ref().is_none_or(|(_, last)| *last != stamp);
        if view.wants_frame.get() || world.wants_frame() || is_new {
            let now = Instant::now();
            let next = last_frame.as_ref().map_or(now, |(time, _)| *time + FRAME);
            if next > now {
                view.wake_at(next);
                return;
            }
            view.wants_frame.set(false);
            world.run_frame(vm);
            *last_frame = Some((now, (*id, view.stamp())));
            if world.wants_frame() {
                view.wake_at(now + FRAME);
            }
        }
    }

    /// Goes where scripts want to go.
    fn follow(&mut self) {
        for wanted in self.shown.view.navigations() {
            match wanted {
                Wanted::To { request, replace } => {
                    // Pages may not make up others that look as if they had an address.
                    if matches!(request.url.scheme(), "http" | "https" | "file" | "about") {
                        let kind = if replace { NavigationKind::Replace } else { NavigationKind::New };
                        self.start(request, kind);
                    }
                }
                Wanted::Reload => self.reload(),
                Wanted::Traverse(by) => {
                    let target = isize::try_from(by).ok().and_then(|by| self.current.checked_add_signed(by));
                    if let Some(target) = target.filter(|target| *target < self.history.len()) {
                        self.traverse(target);
                    }
                }
                Wanted::SameDocument { url, replace, state } => {
                    let fragment = state.is_none().then(|| url.fragment().unwrap_or("").to_owned());
                    self.save_scroll();
                    if replace && let Some(entry) = self.history.get_mut(self.current) {
                        (entry.url, entry.state) = (url, state);
                    } else {
                        self.push_history(url, state);
                    }
                    self.update_history();
                    self.shown.goal = fragment.map(Goal::Fragment);
                }
            }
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
        if self.previous.is_some() {
            let has_content = !self.shown.view.has_pending_sheets()
                && !self.shown.view.frame().painting.list.items.is_empty();
            let waited = self.shown.started.elapsed();
            if has_content || is_complete || waited >= PATIENCE {
                self.previous = None;
            }
        }
        let is_there = match &self.shown.goal {
            Some(Goal::Fragment(name)) => self.shown.view.show_fragment(name),
            Some(Goal::Position(position)) => {
                self.shown.view.set_scroll(*position);
                self.shown.view.scroll.get() >= *position
            }
            None => return,
        };
        if is_there || is_complete {
            self.shown.goal = None;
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
            self.signal.wait(due.saturating_duration_since(Instant::now()));
        }
    }

    /// Waits until the page is loaded and nothing more happens for a while.
    /// Those that never rest get a few seconds.
    pub fn wait(&mut self) {
        let mut loaded = None;
        self.run_until(Duration::from_secs(60), &mut |page| {
            // Pictures are only asked for by a layout that needs them.
            page.shown.view.frame();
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
        self.loading.is_none()
            && self.shown.is_complete()
            && !self.shown.view.is_loading()
            && self.shown.rest() == Rest::Forever
    }

    fn finish(&mut self, mut loaded: Loaded) {
        let Some(navigation) = self.loading.take() else { return };
        if loaded.url.is_none() {
            loaded.url = Some(navigation.url);
        }
        let Some(url) = loaded.url.clone() else { return };
        self.save_scroll();
        let traversed = match navigation.kind {
            NavigationKind::Traverse(index) => Some(index).filter(|index| *index < self.history.len()),
            _ => None,
        };
        let state = traversed.and_then(|index| self.history[index].state.clone());
        self.show(loaded, state);
        match (navigation.kind, traversed) {
            (_, Some(index)) => {
                // Entries for other parts of this document now mean the new one.
                let old = self.history[index].document;
                for entry in self.history.iter_mut().filter(|e| e.document == old) {
                    entry.document = self.shown.id;
                }
                self.kept.retain(|shown| shown.id != old);
                self.current = index;
                self.shown.goal = Some(Goal::Position(self.history[index].scroll));
            }
            (NavigationKind::Replace, _) if !self.history.is_empty() => {
                let document = self.shown.id;
                self.history[self.current] =
                    Entry { url, document, scroll: 0.0, state: None, title: String::new() };
                self.forget_unused();
            }
            _ => self.push_history(url, None),
        }
        self.update_history();
    }

    fn push_history(&mut self, url: Url, state: Option<State>) {
        self.history.truncate(self.current + 1);
        let (document, title) = (self.shown.id, String::new());
        self.history.push(Entry { url, document, scroll: 0.0, state, title });
        self.current = self.history.len() - 1;
        self.forget_unused();
    }

    fn forget_unused(&mut self) {
        let history = &self.history;
        self.kept.retain(|shown| history.iter().any(|entry| entry.document == shown.id));
    }

    fn update_history(&self) {
        self.shown.view.history.set((self.history.len().max(1), self.current));
    }

    fn save_scroll(&mut self) {
        if let Some(entry) = self.history.get_mut(self.current) {
            entry.scroll = self.shown.view.scroll.get();
        }
    }

    fn show(&mut self, loaded: Loaded, state: Option<State>) {
        let Loaded {
            url,
            content,
            content_type,
            encoding,
            referrer,
            last_modified,
            refresh,
            network,
            failure,
        } = loaded;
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
        let id = self.next_id;
        self.next_id += 1;
        let goal = url.as_ref().and_then(Url::fragment).map(|name| Goal::Fragment(name.to_owned()));
        let mut shown = match content {
            Content::Static(document, sheets) => {
                Shown::new(id, View::new(setup, *document, sheets, url, network), goal)
            }
            content @ (Content::Scripted(_) | Content::Arriving(_)) => {
                let policies = network.policies.clone();
                let origin = Origin {
                    referrer,
                    content_type,
                    encoding,
                    last_modified,
                    refresh,
                    state,
                    ..origin(url.as_ref(), policies)
                };
                let view = View::new(setup, Document::new(), Vec::new(), url, network);
                view.is_parsing.set(true);
                view.opens_windows.set(self.opens_windows);
                let mut shown = Shown::new(id, view, goal);
                let input = match content {
                    Content::Arriving(feed) => Input::Arriving(feed),
                    Content::Scripted(markup) => Input::Whole(markup),
                    Content::Static(..) => unreachable!("this has no scripts"),
                };
                shown.start_scripts(origin, input);
                // It is blank at first.
                let frame = self.previous.take();
                self.previous =
                    frame.or_else(|| Some((self.shown.view.frame(), self.shown.view.scroll.get())));
                // The page itself has nothing to do then, so it may rest before.
                self.signal.wake_at(shown.started + PATIENCE);
                shown
            }
        };
        shown.failure = failure;
        if shown.scripts.is_none() {
            self.previous = None;
        }
        self.replace(shown);
        self.signal.wake();
    }

    /// Shows a document, keeping the previous one if history may return to it.
    fn replace(&mut self, new: Shown) {
        let mut old = std::mem::replace(&mut self.shown, new);
        self.tabs.set_post(self.shown.scripts.as_ref().map(|scripts| scripts.world.post.clone()));
        if let Some(Scripts { vm, world }) = &mut old.scripts {
            shown(vm, world, false);
            world.post.set_asleep(true);
            old.view.navigations();
        }
        if self.history.iter().any(|entry| entry.document == old.id) {
            if self.kept.len() == MAX_KEPT {
                let forgotten = self.kept.remove(0);
                self.remember_title(&forgotten);
            }
            self.kept.push(old);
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
        let viewport = Viewport { width, height };
        if viewport != self.viewport {
            self.viewport = viewport;
            self.shown.view.viewport.set(viewport);
            self.shown.view.scroll_by(0.0);
            self.signal.wake();
        }
    }

    /// Sets how many device pixels there are per CSS pixel, which is best known
    /// before a page loads. Drawing sets it too.
    pub fn set_scale(&mut self, scale: f32) {
        if self.scale != scale {
            self.scale = scale;
            self.shown.view.scale.set(scale);
            self.shown.last_frame = None;
            self.signal.wake();
        }
    }

    pub fn viewport_height(&self) -> f32 {
        self.viewport.height
    }

    pub fn scroll(&self) -> f32 {
        self.shown.view.scroll.get()
    }

    /// Returns true if this moved the page.
    pub fn scroll_by(&mut self, delta: f32) -> bool {
        self.scroll_to(self.scroll() + delta)
    }

    pub fn scroll_to(&mut self, position: f32) -> bool {
        self.shown.goal = None;
        let moved = self.shown.view.set_scroll(position);
        if moved && self.shown.scripts.is_some() {
            self.signal.wake();
        }
        moved
    }

    pub fn content_height(&mut self) -> f32 {
        self.shown.view.frame().tree.height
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

    /// The target of the link at a point.
    pub fn link_at(&mut self, x: f32, y: f32) -> Option<Url> {
        let href = self.around(x, y, |e| e.attr("href").filter(|_| e.name == "a").map(str::to_owned))?;
        loader::resolve(self.shown.view.view_at(x, y).0.base().as_ref(), &href)
    }

    /// The first answer for the element at a point or one around it.
    fn around<T>(&self, x: f32, y: f32, find: impl Fn(&spook_dom::Element) -> Option<T>) -> Option<T> {
        let (view, x, y) = self.shown.view.view_at(x, y);
        let hit = view.hit(x, y)?;
        let document = self.shown.view.document.borrow();
        std::iter::once(hit).chain(document.ancestors(hit)).find_map(|n| find(document.element(n)?))
    }

    pub fn cursor_at(&self, x: f32, y: f32) -> MouseCursor {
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
            around.find(|n| document.element(*n).is_some_and(|e| e.name == "a" && e.attr("href").is_some()))
        };
        if let (Some(link), Some(Scripts { vm, world })) = (link, &mut self.shown.scripts) {
            world.clone().task(vm, |cx| speculation::consider(cx, link, is_pressed));
        }
    }

    fn move_mouse(&mut self, x: f32, y: f32, modifiers: Modifiers) {
        if self.shown.scripts.is_some() {
            let mouse = mouse(x, y, 0, modifiers);
            let Scripts { vm, world } = self.shown.scripts();
            input::mouse_moved(vm, world, mouse);
            let focused =
                self.shown.view.document.borrow().interaction().focused.filter(|_| self.is_selecting);
            if let Some(offset) = focused.and_then(|node| self.shown.view.text_offset(node, x, y)) {
                let Scripts { vm, world } = self.shown.scripts();
                input::text_dragged(vm, world, offset);
            }
            return self.after_scripts();
        }
        let hovered = self.shown.view.hit(x, y);
        self.hover(hovered);
    }

    pub fn mouse_left(&mut self) {
        if let Some(Scripts { vm, world }) = &mut self.shown.scripts {
            input::mouse_left(vm, world);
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
        let offset = self.text_at(x, y);
        self.is_selecting = button == 0 && offset.is_some();
        if button == 0 {
            self.consider(true);
        }
        let Scripts { vm, world } = self.shown.scripts();
        input::mouse_pressed(vm, world, mouse(x, y, button, modifiers), offset);
        self.after_scripts();
    }

    /// Returns whether the host should show a menu for what is there, as the
    /// page has none of its own.
    pub fn mouse_released(&mut self, x: f32, y: f32, button: u8, modifiers: Modifiers) -> bool {
        self.is_selecting = false;
        let Scripts { vm, world } = self.shown.scripts();
        let shows_menu = input::mouse_released(vm, world, mouse(x, y, button, modifiers));
        self.after_scripts();
        shows_menu
    }

    /// Turns the mouse wheel, which scrolls unless the page does something
    /// else. Returns true if this moved the page.
    pub fn wheel_turned(&mut self, x: f32, y: f32, by: [f32; 2], modifiers: Modifiers) -> bool {
        if let Some(Scripts { vm, world }) = &mut self.shown.scripts {
            let mouse = mouse(x, y, 0, modifiers);
            let goes_on = input::wheel_turned(vm, world, mouse, by[0].into(), by[1].into());
            self.after_scripts();
            if !goes_on {
                return false;
            }
        }
        // What is inside goes first, until it is at its end.
        let (inside, ..) = self.shown.view.view_at(x, y);
        if !Rc::ptr_eq(&inside, &self.shown.view) && inside.scroll_by(by[1]) {
            self.signal.wake();
            return true;
        }
        self.scroll_by(by[1])
    }

    /// Tells the page of a made up problem, for tests of what it does with them.
    pub fn report_test(&mut self, message: &str) {
        let Scripts { vm, world } = self.shown.scripts();
        spook_bindings::report_test(world, vm, message);
        self.after_scripts();
    }

    /// Something used up that the user did something with the page. Returns
    /// whether that was still recent.
    pub fn use_up_activation(&mut self) -> bool {
        let Some(Scripts { world, .. }) = &self.shown.scripts else { return false };
        user_activation::use_up(world)
    }

    /// Returns whether the host may still use the key, as nothing here did.
    pub fn key_pressed(&mut self, key: &Key) -> bool {
        let needs_scripts = key.key == "Tab" && !key.modifiers.control && !key.modifiers.meta;
        if self.shown.scripts.is_none() && !needs_scripts {
            return true;
        }
        let Scripts { vm, world } = self.shown.scripts();
        let is_free = input::key_pressed(vm, world, key);
        self.after_scripts();
        is_free
    }

    pub fn key_released(&mut self, key: &Key) {
        if let Some(Scripts { vm, world }) = &mut self.shown.scripts {
            input::key_released(vm, world, key);
            self.after_scripts();
        }
    }

    /// Puts text where the caret is, as pasting does.
    pub fn insert_text(&mut self, text: &str) {
        if let Some(Scripts { vm, world }) = &mut self.shown.scripts {
            input::insert_text(vm, world, text);
            self.after_scripts();
        }
    }

    /// The selected text in the control with the focus.
    pub fn selected_text(&self) -> Option<String> {
        input::selected_text(&self.shown.scripts.as_ref()?.world)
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
        self.set_scale(scale);
        let (frame, scroll) = match &self.previous {
            Some((frame, scroll)) => (frame.clone(), *scroll),
            None => {
                self.drawn = Some(self.shown.stamp());
                (self.shown.view.frame(), self.scroll())
            }
        };
        let painting = &frame.painting;
        let offset = [0.0, scroll];
        let whole =
            (self.previous.is_none() && self.shown.view.has_embedded()).then(|| self.shown.view.drawing());
        let (list, background) = (whole.as_ref().unwrap_or(&painting.list), painting.background);
        self.rasterizer.draw(list, &self.fonts, background, pixels, width, height, scale, offset)
    }
}

impl Shown {
    /// What scripts wait for, here and in workers.
    fn rest(&self) -> Rest {
        let timer = self.view.due().map_or(Rest::Forever, Rest::Until);
        let Some(Scripts { world, .. }) = &self.scripts else { return timer };
        let frame = if world.wants_frame() { Rest::Until(Instant::now()) } else { Rest::Forever };
        world.rest().min(timer).min(frame)
    }

    fn new(id: u64, view: View, goal: Option<Goal>) -> Self {
        let mut shown = Self {
            id,
            url: None,
            view: Rc::new(view),
            scripts: None,
            titled: u64::MAX,
            title: String::new(),
            failure: None,
            icon: host::Icon::default(),
            started: Instant::now(),
            goal,
            last_frame: None,
        };
        shown.update();
        shown
    }

    fn stamp(&self) -> Stamp {
        (self.id, self.view.stamp())
    }

    fn start_scripts(&mut self, origin: Origin, input: Input) -> &mut Scripts {
        let document = self.view.document.clone();
        let (mut vm, world) =
            World::new(document, self.view.clone(), Limits { heap_bytes: MAX_HEAP, ..Limits::default() });
        open(&mut vm, &world, origin, input);
        self.view.share_post(&world.post);
        self.scripts.insert(Scripts { vm, world })
    }

    fn scripts(&mut self) -> &mut Scripts {
        if self.scripts.is_none() {
            let encoding = self.view.encoding;
            let origin = Origin { encoding, ..origin(self.view.url.borrow().as_ref(), self.view.policies()) };
            self.start_scripts(origin, Input::None);
        }
        match &mut self.scripts {
            Some(scripts) => scripts,
            None => unreachable!("they were just started"),
        }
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
        let mut nodes = document.descendants(document.root());
        let title = nodes.find(|n| document.element(*n).is_some_and(|e| e.is_html("title")));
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
        state: None,
        policies,
    }
}

/// A request by the user.
fn navigation_to(url: Url) -> Request {
    Request { mode: Mode::Navigate, ..Request::get(url, None) }
}

fn mouse(x: f32, y: f32, button: u8, modifiers: Modifiers) -> Mouse {
    Mouse { x: x.into(), y: y.into(), button, modifiers }
}
