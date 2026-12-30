//! A world without a page around it.

use super::fonts::WorkerFonts;
use crate::embedder::{
    Embedder, FontState, Loader, Navigation, Picture, PictureSource, Policies, Rect, Request, Response,
    Scrolling,
};
use crate::html::storage::{SessionAreas, StorageArea};
use crate::post::Post;
use crate::region::Region;
use crate::service_workers::ServiceWorkers;
use spook_css::font::FontFace;
use spook_dom::NodeId;
use spook_encoding::Encoding;
use spook_net::{Cookies, Place, ScriptCookies};
use spook_storage::Stores;
use spook_text::FontData;
use std::cell::{OnceCell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};
use url::Url;

/// How soon a script that waits for the network notices that it has to end.
const PATIENCE: Duration = Duration::from_millis(50);

pub struct Host {
    loader: Arc<dyn Loader>,
    post: Arc<Post>,
    parent: Arc<Post>,
    region: Region,
    place: Place,
    stores: Arc<Stores>,
    services: Arc<ServiceWorkers>,
    /// The number of the service worker that this is for, if it is for one.
    service: Option<u64>,
    fonts: OnceCell<Rc<spook_text::Fonts>>,
    own_fonts: RefCell<WorkerFonts>,
    /// Whether the parent knows that something was drawn, and did not look yet.
    has_drawn: Arc<AtomicBool>,
}

impl Host {
    /// `post` is its own and that of who started it.
    pub fn new(
        loader: Arc<dyn Loader>,
        [post, parent]: [Arc<Post>; 2],
        region: Region,
        place: Place,
        stores: Arc<Stores>,
        services: Arc<ServiceWorkers>,
        service: Option<u64>,
    ) -> Self {
        Self {
            loader,
            post,
            parent,
            region,
            place,
            stores,
            services,
            service,
            fonts: OnceCell::new(),
            own_fonts: RefCell::default(),
            has_drawn: Arc::default(),
        }
    }
}

/// Nothing is shown, so there are no sizes and no style.
impl Embedder for Host {
    fn console(&self, level: &str, message: &str) {
        if let Some(worker) = self.service {
            return self.services.console(worker, level, message);
        }
        let (level, message) = (level.to_owned(), message.to_owned());
        self.parent.send(move |world, _| world.embedder.console(&level, &message));
    }

    fn request(&self, id: u64, request: Request) {
        let post = self.post.clone();
        let done = move |result| post.send(move |world, vm| world.respond(vm, id, result));
        self.loader.load(request, Box::new(done));
    }

    fn cancel(&self, _: u64) {}

    fn request_now(&self, request: Request, limit: Duration) -> Result<Response, String> {
        let (sender, answer) = channel();
        self.loader.load(request, Box::new(move |result| _ = sender.send(result)));
        let end = Instant::now() + limit;
        while Instant::now() < end && !self.post.is_stopped() {
            match answer.recv_timeout(PATIENCE) {
                Err(RecvTimeoutError::Timeout) => {}
                Err(error) => return Err(error.to_string()),
                Ok(result) => return result,
            }
        }
        Err("it took too long".to_owned())
    }

    fn loader(&self) -> Arc<dyn Loader> {
        self.loader.clone()
    }

    fn region(&self) -> Region {
        self.region.clone()
    }

    fn navigate(&self, _: Navigation) {}

    fn open_view(
        self: Rc<Self>,
        _: NodeId,
        _: &Url,
        _: Encoding,
        _: Option<NodeId>,
        _: Place,
        _: Arc<Policies>,
    ) -> Rc<dyn Embedder> {
        self
    }

    // The thread looks for itself when to go on.
    fn wake_after(&self, _: Duration) {}

    fn wake_for_frame(&self) {}

    fn sheets_changed(&self) {}

    fn has_pending_sheets(&self) -> bool {
        false
    }

    fn sheet_state(&self, _: NodeId) -> Option<bool> {
        None
    }

    fn viewport(&self) -> [f64; 2] {
        [0.0; 2]
    }

    fn device_pixel_ratio(&self) -> f64 {
        1.0
    }

    fn layout_number(&self) -> [u64; 2] {
        [0; 2]
    }

    fn boxes(&self, _: NodeId) -> Vec<Rect> {
        Vec::new()
    }

    fn borders(&self, _: NodeId) -> [f64; 4] {
        [0.0; 4]
    }

    fn scroll_size(&self, _: NodeId) -> [f64; 2] {
        [0.0; 2]
    }

    fn page_size(&self) -> [f64; 2] {
        [0.0; 2]
    }

    fn scroll(&self) -> [f64; 2] {
        [0.0; 2]
    }

    fn scroll_to(&self, _: Scrolling) {}

    fn element_at(&self, _: f64, _: f64) -> Option<NodeId> {
        None
    }

    fn computed_value(&self, _: NodeId, _: Option<&str>, _: &str) -> Option<String> {
        None
    }

    fn custom_properties(&self, _: NodeId) -> Vec<String> {
        Vec::new()
    }

    fn matches_media(&self, _: &str) -> bool {
        false
    }

    fn picture(&self, _: &PictureSource) -> Picture {
        Picture::Failed
    }

    fn fonts(&self) -> Rc<spook_text::Fonts> {
        self.fonts.get_or_init(|| Rc::new(spook_text::Fonts::new())).clone()
    }

    fn add_fonts(&self, faces: Vec<Rc<FontFace>>) {
        self.own_fonts.borrow_mut().select(&self.fonts(), &faces);
    }

    fn change_font(&self, old: &Rc<FontFace>, new: &Rc<FontFace>) {
        self.own_fonts.borrow_mut().change(&self.fonts(), old, new);
    }

    /// Scripts ask the loader for what is not in `data`.
    fn load_font(&self, face: &Rc<FontFace>, data: Option<Vec<u8>>) {
        match data {
            Some(data) => {
                let unpack = std::panic::AssertUnwindSafe(|| FontData::unpack(data));
                self.finish_font(face, std::panic::catch_unwind(unpack).unwrap_or(None));
            }
            None => self.own_fonts.borrow_mut().start(&self.fonts(), face),
        }
    }

    fn finish_font(&self, face: &Rc<FontFace>, data: Option<FontData>) {
        self.own_fonts.borrow_mut().finish(&self.fonts(), face, data);
    }

    fn font_state(&self, face: &Rc<FontFace>) -> FontState {
        self.own_fonts.borrow_mut().state(&self.fonts(), face)
    }

    fn is_loading_fonts(&self) -> bool {
        self.own_fonts.borrow().is_loading()
    }

    fn surface_changed(&self) {
        if !self.has_drawn.swap(true, Ordering::Relaxed) {
            let has_drawn = self.has_drawn.clone();
            self.parent.send(move |world, _| {
                has_drawn.store(false, Ordering::Relaxed);
                world.embedder.surface_changed();
            });
        }
    }

    fn surface_resized(&self) {
        self.parent.send(|world, _| world.embedder.surface_resized());
    }

    fn place(&self) -> Place {
        self.place.clone()
    }

    /// Only documents see them, and service workers.
    fn cookies(&self) -> Arc<dyn ScriptCookies> {
        if self.service.is_some() { self.loader.cookies() } else { Arc::new(Cookies::default()) }
    }

    fn stores(&self) -> Arc<Stores> {
        self.stores.clone()
    }

    fn service_workers(&self) -> Arc<ServiceWorkers> {
        self.services.clone()
    }

    fn local_storage(&self, _: &str) -> Rc<StorageArea> {
        Rc::default()
    }

    fn session_storage(&self) -> Rc<SessionAreas> {
        Rc::default()
    }

    fn history_length(&self) -> usize {
        0
    }
}
