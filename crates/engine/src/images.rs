//! Pictures: loading them in the background, and finding the one for an
//! element.

use crate::network::{Network, Signal, Workers};
use spook_bindings::SharedSurface;
use spook_dom::{Document, Element, NodeId};
use spook_graphics::{Bitmap, DisplayItem, Tiling};
use spook_layout::{Natural, Picture, svg_size};
use spook_net::{Request, Url};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, PoisonError};

/// Pictures loaded per page. More are left out.
const MAX_IMAGES: usize = 1024;

#[derive(Clone)]
pub enum Image {
    Bitmap(Arc<Bitmap>),
    /// An SVG document and its root element.
    Vector(Arc<Document>, NodeId),
    /// What a `<canvas>` shows.
    Surface(SharedSurface),
}

impl Image {
    fn load(request: &Request, network: &Network) -> Option<Self> {
        let response = network.fetch(request).ok()?;
        if response.status >= 400 {
            return None;
        }
        if response.mime_type() != "image/svg+xml" && !request.url.path().ends_with(".svg") {
            return Bitmap::decode(&response.body).map(|bitmap| Self::Bitmap(bitmap.into()));
        }
        let (text, _) = spook_html::decode_xml(&response.body, response.charset().as_deref());
        let document = spook_html::parse_xml(&text);
        let is_svg = |n: &NodeId| document.element(*n).is_some_and(|e| e.name == "svg");
        let root = document.children(document.root()).find(is_svg)?;
        Some(Self::Vector(document.into(), root))
    }

    pub fn natural_size(&self) -> Natural {
        match self {
            Self::Bitmap(bitmap) => Natural::exact(bitmap.width(), bitmap.height()),
            Self::Vector(document, root) => document.element(*root).map(svg_size).unwrap_or_default(),
            Self::Surface(surface) => {
                let surface = surface.lock().unwrap_or_else(PoisonError::into_inner);
                Natural::exact(surface.width() as f32, surface.height() as f32)
            }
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
            Self::Surface(surface) => {
                items.push(DisplayItem::Surface { surface: surface.clone(), rect: area });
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
    request: Lookup<'a>,
    /// Those from style sheets, by the address given there.
    addresses: RefCell<HashMap<Rc<str>, Option<Image>>>,
}

/// Looks up an address, and starts to load it if it is new.
type Lookup<'a> = Box<dyn Fn(&mut Images, &str) -> Option<Image> + 'a>;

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

/// How a picture is doing.
#[derive(Clone)]
pub enum Status {
    Loading,
    Failed,
    Loaded(Image),
}

/// All pictures of a document. They load once something asks for them.
pub struct Images {
    known: HashMap<Url, Status>,
    pending: usize,
    network: Network,
    signal: Arc<Signal>,
    client: Option<Url>,
    workers: Workers,
    sender: Sender<(Url, Option<Image>)>,
    finished: Receiver<(Url, Option<Image>)>,
    /// Counts pictures that can be shown.
    pub generation: u64,
}

impl Drop for Images {
    fn drop(&mut self) {
        self.workers.clear();
    }
}

impl Images {
    pub fn new(client: Option<Url>, network: Network, signal: Arc<Signal>) -> Self {
        let (sender, finished) = channel();
        Self {
            known: HashMap::new(),
            pending: 0,
            network,
            signal,
            client,
            workers: Workers::default(),
            sender,
            finished,
            generation: 0,
        }
    }

    /// Looks up a picture, and starts loading it if it is new.
    pub fn get(&mut self, url: &Url) -> Status {
        if let Some(status) = self.known.get(url) {
            return status.clone();
        }
        if self.known.len() >= MAX_IMAGES {
            return Status::Failed;
        }
        self.known.insert(url.clone(), Status::Loading);
        self.pending += 1;
        let request = Request::get(url.clone(), self.client.clone());
        let (network, signal, sender) = (self.network.clone(), self.signal.clone(), self.sender.clone());
        self.workers.run(move || {
            // A broken picture must not take the worker down with it.
            let load = || Image::load(&request, &network);
            let image = std::panic::catch_unwind(std::panic::AssertUnwindSafe(load)).unwrap_or(None);
            if sender.send((request.url, image)).is_ok() {
                signal.wake();
            }
        });
        Status::Loading
    }

    pub fn is_pending(&self) -> bool {
        self.pending > 0
    }

    /// Takes in what has loaded.
    pub fn poll(&mut self) {
        while let Ok((url, image)) = self.finished.try_recv() {
            self.pending -= 1;
            self.generation += u64::from(image.is_some());
            self.known.insert(url, image.map_or(Status::Failed, Status::Loaded));
        }
    }
}
