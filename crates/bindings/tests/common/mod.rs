//! A page without a browser: resources come from memory, and layout is made up.

use spook_bindings::{
    Embedder, Input, Loader, Navigation, Notice, Origin, Permission, Permit, Picture, Rect, Request,
    Response, ResponseKind, Rest, ServiceWorkers, SessionAreas, StorageArea, World, open,
};
use spook_dom::{Document, NodeId};
use spook_js::{Limits, Vm};
use spook_net::ports;
use spook_net::{Changed, Client, Cookies, Place, ScriptCookie, ScriptCookies, Socket, TellSocket};
use spook_storage::Stores;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use url::Url;

type OpenSocket = fn(TellSocket) -> Socket;

/// What there is on the network, by address, with its type, and what scripts
/// asked for. Sockets use a real server unless the test supplies a peer.
#[derive(Clone, Default)]
pub struct Resources(
    Arc<Mutex<HashMap<String, (String, String)>>>,
    pub Arc<Mutex<Vec<Request>>>,
    pub Client,
    Arc<OnceLock<OpenSocket>>,
    Arc<OnceLock<Arc<Far>>>,
);

/// Cookies in another process, where it takes a while to ask what changed.
struct Far(Arc<Cookies>);

impl ScriptCookies for Far {
    fn text(&self, url: &Url, place: &Place) -> String {
        self.0.text(url, place)
    }
    fn list(&self, url: &Url, place: &Place) -> Vec<ScriptCookie> {
        ScriptCookies::list(&*self.0, url, place)
    }
    fn set(&self, url: &Url, place: &Place, text: &str) -> bool {
        ScriptCookies::set(&*self.0, url, place, text)
    }
    fn changes(&self, whose: &[(Url, Place)], seen: &mut u64) -> Vec<Changed> {
        std::thread::sleep(Duration::from_millis(5));
        ScriptCookies::changes(&*self.0, whose, seen)
    }
    fn watch(&self, watcher: Box<dyn Fn() -> bool + Send>) {
        ScriptCookies::watch(&*self.0, watcher);
    }
}

/// What a request sends, if that is in memory.
#[allow(dead_code)]
pub fn sent(request: &Request) -> Option<&[u8]> {
    Some(request.body.as_ref()?.memory()?)
}

impl Loader for Resources {
    fn load(&self, request: Request, done: Box<dyn FnOnce(Result<Response, String>) + Send>) {
        self.1.lock().unwrap().push(request.clone());
        done(Ok(self.answer(&request)));
    }
    fn cookies(&self) -> Arc<dyn ScriptCookies> {
        self.4.get_or_init(|| Arc::new(Far(self.2.cookies.clone()))).clone()
    }
    fn open_socket(
        &self,
        request: Request,
        origin: String,
        protocols: Vec<String>,
        limits: spook_net::Limits,
        tell: TellSocket,
    ) -> Socket {
        if let Some(open) = self.3.get() {
            return open(tell);
        }
        Socket::open(request, origin, protocols, self.2.clone(), limits, tell)
    }
    fn open_ports(&self, settings: ports::Settings, tell: ports::Tell) -> ports::Ports {
        ports::Ports::open(settings, tell)
    }
    fn wake(&self) {}
}

thread_local! {
    /// How often pages of this test collect garbage; see `Limits::stress_gc`.
    pub static STRESS: Cell<u32> = const { Cell::new(0) };
    /// How much memory the scripts of pages in this test may use.
    pub static HEAP: Cell<usize> = Cell::new(Limits::default().heap_bytes);
}

#[derive(Default)]
pub struct Host {
    pub resources: Resources,
    pub services: Arc<ServiceWorkers>,
    pub log: RefCell<Vec<String>>,
    pub requests: RefCell<Vec<(u64, Request)>>,
    pub seen: RefCell<Vec<Request>>,
    pub navigations: RefCell<Vec<Navigation>>,
    pub frame_requested: Cell<bool>,
    pub picture_choices: Cell<usize>,
    pub scroll: Cell<[f64; 2]>,
    pub width: Cell<f64>,
    /// How often something scrolled.
    pub scrolls: Cell<u64>,
    pub under_mouse: Cell<Option<NodeId>>,
    /// What the user says to anything that pages want.
    pub permit: Cell<Permit>,
    /// Whether sound has to wait until the user does something.
    pub is_quiet: Cell<bool>,
    /// The notifications that are shown, and the numbers of those that were closed.
    pub notices: RefCell<Vec<Notice>>,
    pub closed_notices: RefCell<Vec<u64>>,
    local: SessionAreas,
    session: Rc<SessionAreas>,
    stores: Arc<Stores>,
    fonts: Rc<spook_text::Fonts>,
}

impl Embedder for Host {
    fn permit(&self, _: Permission) -> Permit {
        self.permit.get()
    }
    fn may_start_sound(&self) -> bool {
        !self.is_quiet.get()
    }
    fn notify(&self, notice: Notice) {
        self.notices.borrow_mut().push(notice);
    }
    fn close_notice(&self, id: u64) {
        self.closed_notices.borrow_mut().push(id);
    }
    fn console(&self, level: &str, message: &str) {
        let line = if level == "log" { message.to_owned() } else { format!("{level}: {message}") };
        self.log.borrow_mut().push(line);
    }
    fn request(&self, id: u64, request: Request) {
        self.seen.borrow_mut().push(request.clone());
        self.requests.borrow_mut().push((id, request));
    }
    fn prefetch(&self, request: Request) {
        self.seen.borrow_mut().push(request);
    }
    fn cancel(&self, id: u64) {
        self.requests.borrow_mut().retain(|(known, _)| *known != id);
    }
    fn request_now(&self, request: Request, _: Duration) -> Result<Response, String> {
        if request.url.path().ends_with("broken") {
            Err("broken".to_owned())
        } else {
            Ok(self.resources.answer(&request))
        }
    }
    fn loader(&self) -> Arc<dyn Loader> {
        Arc::new(self.resources.clone())
    }
    fn navigate(&self, navigation: Navigation) {
        self.navigations.borrow_mut().push(navigation);
    }
    fn open_view(
        self: Rc<Self>,
        _: NodeId,
        _: &Url,
        _: spook_encoding::Encoding,
        _: Option<NodeId>,
        _: Place,
        _: Arc<spook_bindings::Policies>,
    ) -> Rc<dyn Embedder> {
        self
    }
    fn wake_after(&self, _: Duration) {}
    fn wake_for_frame(&self) {
        self.frame_requested.set(true);
    }
    fn fonts(&self) -> Rc<spook_text::Fonts> {
        self.fonts.clone()
    }
    fn sheets_changed(&self) {}
    fn has_pending_sheets(&self) -> bool {
        false
    }
    fn sheet_state(&self, _: NodeId) -> Option<bool> {
        Some(true)
    }
    fn viewport(&self) -> [f64; 2] {
        [self.width.get(), 600.0]
    }
    fn device_pixel_ratio(&self) -> f64 {
        2.0
    }
    fn layout_number(&self) -> [u64; 2] {
        [self.width.get().to_bits(), self.scrolls.get()]
    }
    fn boxes(&self, _: NodeId) -> Vec<Rect> {
        vec![Rect { x: 10.0, y: 20.0, width: self.width.get() / 2.0, height: 50.0 }]
    }
    fn borders(&self, _: NodeId) -> [f64; 4] {
        [1.0; 4]
    }
    fn scroll_size(&self, _: NodeId) -> [f64; 2] {
        [100.0, 50.0]
    }
    fn page_size(&self) -> [f64; 2] {
        [800.0, 2000.0]
    }
    fn scroll(&self) -> [f64; 2] {
        self.scroll.get()
    }
    fn scroll_to(&self, spook_bindings::Scrolling { to, .. }: spook_bindings::Scrolling) {
        self.scroll.set(to);
    }
    fn element_at(&self, _: f64, _: f64) -> Option<NodeId> {
        self.under_mouse.get()
    }
    fn computed_value(&self, _: NodeId, _: Option<&str>, property: &str) -> Option<String> {
        let value = match property {
            "display" => "block",
            "visibility" => "visible",
            "position" => "static",
            _ => "",
        };
        Some(value.to_owned())
    }
    fn custom_properties(&self, _: NodeId) -> Vec<String> {
        Vec::new()
    }
    fn matches_media(&self, query: &str) -> bool {
        query == "(min-width: 700px)" && self.width.get() >= 700.0
    }
    fn picture_choice(&self, _: NodeId) -> Option<spook_bindings::PictureChoice> {
        self.picture_choices.set(self.picture_choices.get() + 1);
        None
    }
    fn picture(&self, _: &spook_bindings::PictureSource) -> Picture {
        Picture::Loaded(3, 4)
    }
    fn place(&self) -> Place {
        Place::top(&Url::parse("https://example.org/dir/page.html").unwrap())
    }
    fn cookies(&self) -> Arc<dyn ScriptCookies> {
        self.resources.cookies()
    }
    fn stores(&self) -> Arc<Stores> {
        self.stores.clone()
    }
    fn service_workers(&self) -> Arc<ServiceWorkers> {
        self.services.clone()
    }
    fn local_storage(&self, key: &str) -> Rc<StorageArea> {
        self.local.get(key)
    }
    fn session_storage(&self) -> Rc<SessionAreas> {
        self.session.clone()
    }
    fn history_length(&self) -> usize {
        1
    }
}

impl Resources {
    #[allow(dead_code)]
    pub fn serve_sockets(&self, open: OpenSocket) {
        self.3.set(open).unwrap();
    }

    pub fn insert(&self, address: String, content: (String, String)) {
        self.0.lock().unwrap().insert(address, content);
    }

    fn answer(&self, request: &Request) -> Response {
        let mut address = request.url.clone();
        address.set_fragment(None);
        let known = self.0.lock().unwrap().get(address.as_str()).cloned();
        let status = if known.is_some() { 200 } else { 404 };
        let (kind, body) = known.unwrap_or_default();
        let is_foreign = !address.as_str().starts_with("https://example.org/");
        let hides = is_foreign && request.mode == spook_net::Mode::NoCors;
        Response {
            before: Vec::new(),
            url: request.url.clone(),
            redirected: false,
            status,
            status_text: String::new(),
            headers: vec![("Content-Type".to_owned(), kind), ("X-Own".to_owned(), "1".to_owned())],
            body: body.into_bytes(),
            kind: if hides { ResponseKind::Opaque } else { ResponseKind::Basic },
            referrer: request.referrer.clone(),
            times: Default::default(),
            space: Default::default(),
            is_anonymous: false,
            part: Vec::new(),
            rest: None,
        }
    }
}

pub struct Page {
    pub vm: Vm,
    pub world: Rc<World>,
    pub host: Rc<Host>,
}

impl Drop for Page {
    fn drop(&mut self) {
        self.world.close();
    }
}

#[allow(dead_code)]
impl Page {
    /// Opens a page at <https://example.org/dir/page.html>. Resources are given by
    /// name, with what is in them.
    pub fn new(markup: &str, resources: &[(&str, &str)]) -> Self {
        let mut page = Self::start(markup, resources);
        page.settle();
        page
    }

    pub fn start(markup: &str, resources: &[(&str, &str)]) -> Self {
        let host = Rc::new(Host::default());
        host.width.set(800.0);
        for (name, content) in resources {
            let kind = match name.rsplit('.').next() {
                Some("js") => "text/javascript",
                Some("json") => "application/json",
                Some("html") => "text/html",
                Some("wasm") => "application/wasm",
                _ => "text/plain",
            };
            let address = format!("https://example.org/dir/{name}");
            host.resources.insert(address, (kind.to_owned(), (*content).to_owned()));
        }
        let document = Rc::new(RefCell::new(Document::new()));
        let limits = Limits { stress_gc: STRESS.get(), heap_bytes: HEAP.get(), ..Limits::default() };
        let (mut vm, world) = World::new(document, host.clone(), limits);
        let origin = Origin {
            url: Url::parse("https://example.org/dir/page.html").unwrap(),
            referrer: String::new(),
            content_type: "text/html".to_owned(),
            encoding: spook_encoding::Encoding::Utf8,
            last_modified: None,
            refresh: None,
            speculation: None,
            language: None,
            serial: spook_bindings::next_serial(),
            coming: spook_bindings::Coming::default(),
            client: None,
            load: None,
            policies: Arc::default(),
        };
        open(&mut vm, &world, origin, Input::Whole(markup.to_owned()));
        Self { vm, world, host }
    }

    /// Runs what is due. Returns when to come back, and whether something came
    /// that may have led to more.
    pub fn step(&mut self) -> (Option<Duration>, bool) {
        let requests = self.host.requests.take();
        let answered = !requests.is_empty();
        for (id, request) in requests {
            let answer = self.host.resources.answer(&request);
            self.world.respond(&mut self.vm, id, Ok(answer));
        }
        let start = Instant::now();
        let next = self.world.run(&mut self.vm, || start.elapsed() > Duration::from_millis(50));
        let had_frame = self.world.wants_frame();
        self.world.run_frame(&mut self.vm);
        (next, answered || had_frame)
    }

    /// Runs until nothing is left to do but timers that are far away.
    pub fn settle(&mut self) {
        // Only ends what hangs. The longest test takes 5 seconds, and machines
        // that share their processors can be many times slower.
        let end = Instant::now() + Duration::from_secs(120);
        loop {
            assert!(Instant::now() < end, "the page does not settle: {:?}", self.host.log.borrow());
            let (next, is_new) = self.step();
            match next {
                _ if is_new => {}
                Some(wait) if wait < Duration::from_millis(100) => std::thread::sleep(wait),
                _ if self.world.rest() < Rest::Until(Instant::now() + Duration::from_millis(100)) => {
                    std::thread::sleep(Duration::from_millis(1));
                }
                _ => return,
            }
        }
    }

    /// Runs a script and returns what the console got from it, joined.
    pub fn run(&mut self, source: &str) -> String {
        self.host.log.borrow_mut().clear();
        self.world.clone().task(&mut self.vm, |cx| {
            let result = cx.vm.run_script(source, "test.js");
            cx.check(result);
        });
        self.settle();
        self.log()
    }

    /// The value of an expression as text.
    pub fn eval(&mut self, expression: &str) -> String {
        self.run(&format!("console.log(String({expression}))"))
    }

    pub fn log(&self) -> String {
        self.host.log.borrow().join("\n")
    }
}

/// What a page writes to the console while it loads.
#[allow(dead_code)]
pub fn output(markup: &str, resources: &[(&str, &str)]) -> String {
    Page::new(markup, resources).log()
}
