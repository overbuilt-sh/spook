//! A world without a page around it.

use crate::embedder::{Embedder, Loader, Navigation, Picture, Rect, Request, Response};
use crate::post::Post;
use crate::region::Region;
use spook_dom::NodeId;
use spook_encoding::Encoding;
use std::rc::Rc;
use std::sync::Arc;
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
}

impl Host {
    pub fn new(loader: Arc<dyn Loader>, post: Arc<Post>, parent: Arc<Post>, region: Region) -> Self {
        Self { loader, post, parent, region }
    }
}

/// Nothing is shown, so there are no sizes and no style.
impl Embedder for Host {
    fn console(&self, level: &str, message: &str) {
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

    fn open_view(self: Rc<Self>, _: NodeId, _: &Url, _: Encoding, _: Option<NodeId>) -> Rc<dyn Embedder> {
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

    fn scroll_to(&self, _: f64, _: f64) -> bool {
        false
    }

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

    fn picture(&self, _: &Url) -> Picture {
        Picture::Failed
    }

    fn fonts(&self) -> Rc<spook_text::Fonts> {
        Rc::new(spook_text::Fonts::new())
    }

    fn cookies(&self, _: &Url) -> String {
        String::new()
    }

    fn set_cookie(&self, _: &Url, _: &str) {}

    fn storage(&self, _: &str, _: bool) -> Rc<crate::StorageArea> {
        Rc::default()
    }

    fn history_length(&self) -> usize {
        0
    }
}
