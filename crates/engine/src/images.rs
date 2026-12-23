//! Pictures: loading them in the background, and finding the one for an
//! element.

use crate::page::Waker;
use spook_dom::{Document, Element, NodeId};
use spook_graphics::{Bitmap, DisplayItem, Tiling};
use spook_layout::{Natural, Picture, svg_size};
use spook_net::{Url, fetch};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Pictures loaded per page. More are left out.
const MAX_IMAGES: usize = 1024;
const MAX_WORKERS: usize = 8;

#[derive(Clone)]
pub enum Image {
    Bitmap(Arc<Bitmap>),
    /// An SVG document and its root element.
    Vector(Arc<Document>, NodeId),
}

impl Image {
    fn load(url: &Url, initiator: Option<&Url>) -> Option<Self> {
        let response = fetch(url, initiator).ok()?;
        if response.status >= 400 {
            return None;
        }
        if response.mime_type != "image/svg+xml" && !url.path().ends_with(".svg") {
            return Bitmap::decode(&response.body).map(|bitmap| Self::Bitmap(bitmap.into()));
        }
        let text = spook_html::decode(&response.body, response.charset.as_deref());
        let document = spook_html::parse_xml(&text);
        let is_svg = |n: &NodeId| document.element(*n).is_some_and(|e| e.name == "svg");
        let root = document.children(document.root()).find(is_svg)?;
        Some(Self::Vector(document.into(), root))
    }

    pub fn natural_size(&self) -> Natural {
        match self {
            Self::Bitmap(bitmap) => Natural::exact(bitmap.width(), bitmap.height()),
            Self::Vector(document, root) => document.element(*root).map(svg_size).unwrap_or_default(),
        }
    }

    /// Draws the whole picture into `area`.
    pub fn draw(&self, area: [f32; 4], items: &mut Vec<DisplayItem>) {
        match self {
            Self::Bitmap(bitmap) => {
                items.push(DisplayItem::Image {
                    bitmap: bitmap.clone(),
                    rect: area,
                    tiling: Tiling::once(area),
                });
            }
            Self::Vector(document, root) => {
                items.push(DisplayItem::PushClip { rect: area, radii: Default::default() });
                spook_svg::render(document, *root, area, spook_css::Color::BLACK, true, items);
                items.push(DisplayItem::Pop);
            }
        }
    }
}

/// Finds the pictures of a page while it is laid out and painted. Only those
/// that something asks for are loaded.
pub struct Pictures<'a> {
    document: &'a Document,
    images: RefCell<&'a mut Images>,
    request: Request<'a>,
    /// Those from style sheets, by the address given there.
    addresses: RefCell<HashMap<Rc<str>, Option<Image>>>,
}

/// Looks up an address, and starts to load it if it is new.
type Request<'a> = Box<dyn Fn(&mut Images, &str) -> Option<Image> + 'a>;

impl<'a> Pictures<'a> {
    pub fn new(
        document: &'a Document,
        images: &'a mut Images,
        request: impl Fn(&mut Images, &str) -> Option<Image> + 'a,
    ) -> Self {
        Self {
            document,
            images: RefCell::new(images),
            request: Box::new(request),
            addresses: RefCell::default(),
        }
    }

    /// The picture, if it has loaded.
    pub fn get(&self, picture: Picture) -> Option<Image> {
        let load = |address: &str| (self.request)(&mut self.images.borrow_mut(), address);
        match picture {
            Picture::Element(node) => load(source(self.document.element(node)?)?),
            Picture::Address(address) => {
                if let Some(image) = self.addresses.borrow().get(address) {
                    return image.clone();
                }
                let image = load(address);
                self.addresses.borrow_mut().insert(address.into(), image.clone());
                image
            }
        }
    }
}

/// The address of the picture an element shows.
fn source(element: &Element) -> Option<&str> {
    let attribute = match element.name.as_str() {
        "img" | "embed" => "src",
        "object" => "data",
        "video" => "poster",
        "input" if element.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("image")) => "src",
        _ => return None,
    };
    element.attr(attribute).filter(|address| !address.trim().is_empty())
}

#[derive(Default)]
struct Work {
    queue: VecDeque<Url>,
    workers: usize,
}

type Finished = (Url, Option<Image>);

/// All pictures of a document. They load once something asks for them.
pub struct Images {
    /// `None` while loading, and after failing.
    known: HashMap<Url, Option<Image>>,
    pending: usize,
    work: Arc<Mutex<Work>>,
    sender: Sender<Finished>,
    finished: Receiver<Finished>,
}

impl Default for Images {
    fn default() -> Self {
        let (sender, finished) = channel();
        Self { known: HashMap::new(), pending: 0, work: Arc::default(), sender, finished }
    }
}

impl Drop for Images {
    fn drop(&mut self) {
        lock(&self.work).queue.clear();
    }
}

fn lock(work: &Mutex<Work>) -> MutexGuard<'_, Work> {
    work.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Images {
    /// Returns a picture if it is there, and starts loading it if it is new.
    pub fn get(&mut self, url: &Url, initiator: Option<&Url>, waker: Option<&Waker>) -> Option<Image> {
        if let Some(image) = self.known.get(url) {
            return image.clone();
        }
        if self.known.len() < MAX_IMAGES {
            self.known.insert(url.clone(), None);
            self.pending += 1;
            let mut work = lock(&self.work);
            work.queue.push_back(url.clone());
            if work.workers < MAX_WORKERS {
                work.workers += 1;
                self.start(initiator.cloned(), waker.cloned());
            }
        }
        None
    }

    fn start(&self, initiator: Option<Url>, waker: Option<Waker>) {
        let (work, sender) = (self.work.clone(), self.sender.clone());
        std::thread::spawn(move || {
            loop {
                let next = {
                    let mut work = lock(&work);
                    let next = work.queue.pop_front();
                    work.workers -= usize::from(next.is_none());
                    next
                };
                let Some(url) = next else { return };
                // A broken picture must not take the worker down with it.
                let load = || Image::load(&url, initiator.as_ref());
                let image = std::panic::catch_unwind(std::panic::AssertUnwindSafe(load)).unwrap_or(None);
                if sender.send((url, image)).is_err() {
                    return;
                }
                if let Some(waker) = &waker {
                    waker();
                }
            }
        });
    }

    fn receive(&mut self, (url, image): Finished) -> bool {
        self.pending -= 1;
        let changed = image.is_some();
        self.known.insert(url, image);
        changed
    }

    /// Takes in what has loaded. Returns whether anything new can be shown.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok(finished) = self.finished.try_recv() {
            changed |= self.receive(finished);
        }
        changed
    }

    /// Like [`Self::poll`], but waits for everything to load.
    pub fn wait(&mut self) -> bool {
        let mut changed = false;
        while self.pending > 0 {
            let Ok(finished) = self.finished.recv() else { break };
            changed |= self.receive(finished);
        }
        changed
    }
}
