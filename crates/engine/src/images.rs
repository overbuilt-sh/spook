//! Pictures: loading them in the background, and finding the one for an
//! element.

use crate::network::{GivenPictures, Network, Signal, Workers};
use crate::onlookers::{Onlookers, Sight};
use crate::reel::{Place, Reel};
use crate::responsive;
use crate::vector::Vector;
use spook_bindings::{PictureSource, SharedSurface};
use spook_css::{ComputedStyle, PictureMotion};
use spook_dom::{Document, Element, NodeId};
use spook_graphics::{Animation, Bitmap, DisplayItem, Tiling};
use spook_layout::{Natural, Picture};
use spook_media::Screen;
use spook_net::policies::Cause;
use spook_net::{Loading, Request, Response, ResponseKind, Url};
use spook_svg::smil::Next;
use spook_text::Fonts;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

/// Pictures loaded per page. More are left out.
const MAX_IMAGES: usize = 1024;

#[derive(Clone)]
pub enum Image {
    Bitmap(Arc<Bitmap>),
    /// One with frames.
    Reel(Rc<Reel>),
    Vector(Rc<Vector>),
    /// What a `<canvas>` shows.
    Surface(SharedSurface),
    /// What a `<video>` shows, and how large that is.
    Film(Screen, [u32; 2]),
    /// One of an element that is still loading. Its box is there already, with
    /// the size that the page gives it, so that nothing moves later:
    /// <https://html.spec.whatwg.org/multipage/rendering.html#images-3>
    Awaited([u32; 2]),
    /// One that whoever asked for the painting puts there, by a number of its
    /// own. It is of this size.
    Held(u64, [f32; 2]),
    /// One with more or fewer pixels than its size in CSS.
    Dense(Rc<Image>, f32),
}

/// A picture as it comes from the thread that loads it.
enum Loaded {
    Bitmap(Bitmap),
    Reel(Bitmap, Box<Animation>),
    /// An SVG document, its root element, and the pictures in it by address.
    Vector(Box<Document>, NodeId, HashMap<String, Loaded>),
}

/// How deep pictures can be in others.
const MAX_DEPTH: usize = 8;

/// Require a validated header and sniff only untyped binary responses.
fn image_header(response: &Response) -> Option<[u32; 2]> {
    let (mime, size) = if let Some(size) = Bitmap::gif_size(&response.body) {
        ("image/gif", size)
    } else {
        ("image/png", Bitmap::png_size(&response.body)?)
    };
    match response.mime_type().as_str() {
        kind if kind == mime => Some(size),
        "application/octet-stream" if !response.nosniff() => Some(size),
        "" if response.header("content-type").is_none() && !response.nosniff() => Some(size),
        _ => None,
    }
}

/// Whether an answer is an SVG image. Some servers do not say so, which leaves
/// the name of the file, but others keep that name for the bitmaps that they
/// make from one.
pub(crate) fn is_vector(response: &Response, is_named_vector: bool) -> bool {
    response.mime_type() == "image/svg+xml" || (is_named_vector && !Bitmap::is_known(&response.body))
}

pub(crate) fn partial_size(response: &Response, origin: &spook_net::Origin) -> Option<[u32; 2]> {
    if response.kind != ResponseKind::Basic
        || response.status != 200
        || response.redirected
        || &response.url.origin() != origin
    {
        return None;
    }
    image_header(response)
}

impl Loaded {
    /// Reads a document that others refer to elements of.
    fn read_document(response: &Response) -> Option<(Self, bool)> {
        if response.status >= 400 || response.kind == ResponseKind::Opaque {
            return None;
        }
        let document = if response.mime_type() == "text/html" {
            let encoding = spook_html::encoding(&response.body, response.charset().as_deref());
            spook_html::parse(&spook_encoding::decode(&response.body, encoding.unwrap_or_default()))
        } else {
            let (text, _) = spook_html::decode_xml(&response.body, response.charset().as_deref());
            spook_html::parse_xml(&text)
        };
        let root = document.children(document.root()).find(|n| document.element(*n).is_some())?;
        Some((Self::Vector(document.into(), root, HashMap::new()), true))
    }

    fn read(response: &Response, is_named_vector: bool) -> Option<(Self, bool)> {
        let is_shared = response.kind != ResponseKind::Opaque;
        // Servers can send a picture to say that something is missing.
        // <https://html.spec.whatwg.org/multipage/images.html#update-the-image-data>
        Self::decode(response, is_named_vector, 0).map(|loaded| (loaded, is_shared))
    }

    fn decode(response: &Response, is_named_vector: bool, depth: usize) -> Option<Self> {
        if !is_vector(response, is_named_vector) {
            let bitmap = Bitmap::decode_partial(&response.body)?;
            // Nothing plays those that are inside of another one.
            let is_still = depth > 0 || bitmap.is_turned();
            return Some(match Animation::read(&response.body).filter(|_| !is_still) {
                Some(animation) => Self::Reel(bitmap, animation.into()),
                None => Self::Bitmap(bitmap),
            });
        }
        let (text, _) = spook_html::decode_xml(&response.body, response.charset().as_deref());
        let document = spook_html::parse_xml(&text);
        let is_svg = |n: &NodeId| document.element(*n).is_some_and(|e| e.name == "svg");
        let root = document.children(document.root()).find(is_svg)?;
        // Nothing else is loaded for a picture:
        // <https://svgwg.org/svg2-draft/conform.html#secure-static-mode>
        let mut inner = HashMap::new();
        for element in document.descendants(root).filter_map(|n| document.element(n)) {
            let Some(address) = source(element).filter(|_| depth < MAX_DEPTH) else { continue };
            if inner.contains_key(address) || inner.len() >= MAX_IMAGES {
                continue;
            }
            let read = |url: Url| {
                let is_named_vector = url.path().ends_with(".svg");
                Self::decode(&spook_net::read_data(&url).ok()?, is_named_vector, depth + 1)
            };
            let url = Url::parse(address).ok().filter(|url| url.scheme() == "data");
            if let Some(picture) = url.and_then(read) {
                inner.insert(address.to_owned(), picture);
            }
        }
        Some(Self::Vector(document.into(), root, inner))
    }

    fn finish(self, url: Option<&Url>, fragment: &str, fonts: &Rc<Fonts>) -> Image {
        match self {
            Self::Bitmap(bitmap) => Image::Bitmap(bitmap.into()),
            Self::Reel(bitmap, animation) => Image::Reel(Reel::new(bitmap, *animation).into()),
            Self::Vector(document, root, inner) => {
                let inner = inner.into_iter().map(|(address, picture)| {
                    let fragment = address.split_once('#').map_or("", |(_, fragment)| fragment);
                    let picture = picture.finish(None, fragment, fonts);
                    (address, picture)
                });
                let inner = inner.collect();
                Image::Vector(Rc::new(Vector::new(
                    *document,
                    root,
                    url.cloned(),
                    fragment,
                    fonts.clone(),
                    inner,
                )))
            }
        }
    }
}

impl Image {
    /// Reads a picture from a `data:` address.
    pub fn from_data(address: &str, fonts: &Rc<Fonts>) -> Option<Self> {
        let url = Url::parse(address.trim()).ok().filter(|url| url.scheme() == "data")?;
        let loaded = Loaded::decode(&spook_net::read_data(&url).ok()?, false, 1)?;
        Some(loaded.finish(None, url.fragment().unwrap_or(""), fonts))
    }

    /// The same as the camera took it.
    pub fn unturned(self) -> Self {
        match self {
            Self::Bitmap(bitmap) => Self::Bitmap(bitmap.unturned()),
            Self::Dense(image, density) => Self::Dense((*image).clone().unturned().into(), density),
            other => other,
        }
    }

    /// Whether it may look different some time later.
    pub fn changes(&self) -> bool {
        match self {
            Self::Bitmap(_) | Self::Awaited(_) | Self::Held(..) => false,
            // One that is over has its last frame made again after nobody saw it.
            Self::Reel(_) => true,
            Self::Vector(vector) => vector.is_animated(),
            Self::Surface(_) | Self::Film(..) => true,
            Self::Dense(image, _) => image.changes(),
        }
    }

    pub fn natural_size(&self) -> Natural {
        match self {
            Self::Bitmap(bitmap) => Natural::exact(bitmap.natural_size()[0], bitmap.natural_size()[1]),
            Self::Reel(reel) => {
                let [width, height] = reel.still.natural_size();
                Natural::exact(width, height)
            }
            Self::Vector(vector) => vector.natural_size(),
            Self::Awaited([width, height]) => Natural::exact(*width as f32, *height as f32),
            Self::Held(_, [width, height]) => Natural::exact(*width, *height),
            Self::Film(_, [width, height]) => Natural::exact(*width as f32, *height as f32),
            Self::Dense(image, density) => {
                let natural = image.natural_size();
                let scaled = |length: Option<f32>| length.map(|length| length / density);
                Natural { width: scaled(natural.width), height: scaled(natural.height), ..natural }
            }
            Self::Surface(surface) => {
                let surface = surface.lock().unwrap_or_else(PoisonError::into_inner);
                Natural::exact(surface.width() as f32, surface.height() as f32)
            }
        }
    }

    /// The pixels, if it has any that stay the same.
    pub fn bitmap(&self) -> Option<&Arc<Bitmap>> {
        match self {
            Self::Bitmap(bitmap) => Some(bitmap),
            Self::Dense(image, _) => image.bitmap(),
            _ => None,
        }
    }

    /// The pixels where nothing can move, if it is made of any.
    pub fn still(&self) -> Option<&Arc<Bitmap>> {
        match self {
            Self::Bitmap(bitmap) => Some(bitmap),
            Self::Reel(reel) => Some(&reel.still),
            _ => None,
        }
    }

    /// How large it is where nothing else is said, in 300 by 150 pixels:
    /// <https://drafts.csswg.org/css-images/#default-sizing>
    pub fn default_size(&self) -> [f32; 2] {
        match self.natural_size() {
            Natural { width: Some(width), height: Some(height), .. } => [width, height],
            Natural { width: Some(width), ratio, .. } => [width, ratio.map_or(150.0, |ratio| width / ratio)],
            Natural { height: Some(height), ratio, .. } => {
                [ratio.map_or(300.0, |ratio| height * ratio), height]
            }
            Natural { ratio: Some(ratio), .. } if ratio > 2.0 => [300.0, 300.0 / ratio],
            Natural { ratio: Some(ratio), .. } => [150.0 * ratio, 150.0],
            _ => [300.0, 150.0],
        }
    }

    /// Notes that the box of an element is what shows it next, so that it does not
    /// move while nobody can see that.
    pub fn name_onlooker(&self, node: NodeId) {
        match self {
            Self::Reel(reel) => reel.onlookers.name(node),
            Self::Vector(vector) => vector.onlookers.name(node),
            Self::Dense(image, _) => image.name_onlooker(node),
            _ => {}
        }
    }

    /// The same as some box shows it, which can keep it from moving.
    ///
    /// Known gap: drawings that move go on.
    pub fn played(self, place: Place, motion: PictureMotion) -> Self {
        match self {
            Self::Reel(reel) => match reel.held(place, motion) {
                Some(frame) => Self::Bitmap(frame),
                None => Self::Reel(reel),
            },
            Self::Dense(image, density) => {
                Self::Dense((*image).clone().played(place, motion).into(), density)
            }
            other => other,
        }
    }

    /// The same in an element that is shown larger. Drawings have lines of their
    /// own width in it, which grow too.
    pub fn draw_zoomed(&self, area: [f32; 4], style: &ComputedStyle, items: &mut Vec<DisplayItem>) {
        let zoom = style.scale;
        if zoom == 1.0 || !matches!(self, Self::Vector(_)) {
            return self.draw(area, style.has_sharp_pictures(), items);
        }
        let [x, y, width, height] = area;
        items.push(DisplayItem::PushTransform([zoom, 0.0, 0.0, zoom, x, y]));
        self.draw([0.0, 0.0, width / zoom, height / zoom], false, items);
        items.push(DisplayItem::Pop);
    }

    /// Draws the whole picture into `area`. Pixels may have to keep their
    /// edges, which lines and films have no use for.
    pub fn draw(&self, area: [f32; 4], is_sharp: bool, items: &mut Vec<DisplayItem>) {
        let tiling = Tiling { is_sharp, ..Tiling::once(area) };
        match self {
            Self::Bitmap(bitmap) => {
                items.push(DisplayItem::Image { bitmap: bitmap.clone(), rect: area, tiling });
            }
            Self::Reel(reel) => {
                items.push(DisplayItem::Image { bitmap: reel.draw(), rect: area, tiling });
            }
            Self::Surface(surface) => {
                items.push(DisplayItem::Surface { surface: surface.clone(), rect: area, is_sharp });
            }
            Self::Film(screen, _) => {
                items.push(DisplayItem::Film { screen: screen.clone(), rect: area });
            }
            Self::Vector(vector) => vector.draw(area, items),
            Self::Dense(image, _) => image.draw(area, is_sharp, items),
            Self::Held(id, _) => items.push(DisplayItem::Embedded(*id, area)),
            Self::Awaited(_) => {}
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

/// Looks up an address, maybe of an element, and starts to load it if it is
/// new.
type Lookup<'a> = Box<dyn Fn(&mut Images, Picture, Option<(NodeId, &Element)>) -> Option<Image> + 'a>;

impl<'a> Pictures<'a> {
    pub fn new(
        document: &'a Document,
        images: &'a mut Images,
        request: impl Fn(&mut Images, Picture, Option<(NodeId, &Element)>) -> Option<Image> + 'a,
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
        let load = |picture, element| (self.request)(&mut self.images.borrow_mut(), picture, element);
        match picture {
            Picture::Element(node) => {
                let element = self.document.element(node)?;
                // Which one it is depends on the screen, too.
                let has_choice = responsive::has_choice(self.document, node, element);
                let address = if has_choice { "" } else { source(element)? };
                load(Picture::Address(address), Some((node, element)))
            }
            Picture::Unturned(_) | Picture::Shared(..) | Picture::Document(..) => load(picture, None),
            Picture::Address(address) => {
                if let Some(image) = self.addresses.borrow().get(address) {
                    return image.clone();
                }
                let image = load(picture, None);
                self.addresses.borrow_mut().insert(address.into(), image.clone());
                image
            }
        }
    }
}

/// The address of the picture an element shows, unless it has a choice.
pub fn source(element: &Element) -> Option<&str> {
    let attribute = match element.name.as_str() {
        "img" => "src",
        "feImage" => {
            // Elements of the page are not loaded.
            return spook_svg::href(element).filter(|address| !address.trim().starts_with('#'));
        }
        "image" => return spook_svg::href(element),
        // Those that are to be documents have windows instead.
        "object" if element.embedded_document().is_none() => "data",
        "embed" if element.embedded_document().is_none() => "src",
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
    /// With whether scripts may know what it shows.
    Loaded(Image, bool),
}

/// What came of a picture, and whether scripts may know it.
enum Answer {
    Header(PictureSource, u64, [u32; 2]),
    Finished(PictureSource, Option<(Loaded, bool)>),
}

struct InFlight {
    id: u64,
    size: Option<[u32; 2]>,
    // Dropping this stops a direct load. Lookahead owns its own handle.
    _handle: Option<Loading>,
}

/// All pictures of a document. They load once something asks for them.
pub struct Images {
    known: HashMap<PictureSource, Status>,
    /// What elements asked for, and not only the layout.
    asked: HashSet<PictureSource>,
    next_request: u64,
    loading: HashMap<PictureSource, InFlight>,
    network: Network,
    given: GivenPictures,
    signal: Arc<Signal>,
    fonts: Rc<Fonts>,
    workers: Workers,
    sender: Sender<Answer>,
    finished: Receiver<Answer>,
    /// Changes on new dimensions, completion or failure.
    pub generation: u64,
    /// Counts how often some of them moved.
    pub moves: u64,
    /// Those that have animations.
    animated: Vec<Rc<Vector>>,
    reels: Vec<Rc<Reel>>,
    /// When they move again.
    due: Option<Instant>,
}

impl Drop for Images {
    fn drop(&mut self) {
        self.workers.clear();
    }
}

impl Images {
    pub fn new(network: Network, given: GivenPictures, signal: Arc<Signal>, fonts: Rc<Fonts>) -> Self {
        let (sender, finished) = channel();
        Self {
            known: HashMap::new(),
            asked: HashSet::new(),
            next_request: 0,
            loading: HashMap::new(),
            network,
            given,
            signal,
            fonts,
            workers: Workers::default(),
            sender,
            finished,
            generation: 0,
            moves: 0,
            animated: Vec::new(),
            reels: Vec::new(),
            due: None,
        }
    }

    /// Looks up a picture, and starts loading it if it is new.
    pub fn get(&mut self, source: &PictureSource) -> Status {
        self.get_for(source, Cause::default())
    }

    /// How a picture is doing if something asked for it.
    pub fn known(&self, source: &PictureSource) -> Option<Status> {
        self.known.get(source).cloned()
    }

    /// The same for an element that asks now. What failed is tried again then,
    /// as only pictures that are there count as known:
    /// <https://html.spec.whatwg.org/multipage/images.html#list-of-available-images>
    pub fn get_again(&mut self, source: &PictureSource, cause: Cause) -> Status {
        let is_new = self.asked.insert(source.clone());
        if !is_new && matches!(self.known.get(source), Some(Status::Failed)) {
            self.known.remove(source);
        }
        // Every element has a request of its own as far as policies know.
        if !is_new && matches!(self.known.get(source), Some(Status::Loading)) {
            self.request(source, cause).tell_shared(&self.network.policies);
            return Status::Loading;
        }
        self.get_for(source, cause)
    }

    fn get_for(&mut self, source: &PictureSource, cause: Cause) -> Status {
        if let Some(status) = self.known.get(source) {
            return status.clone();
        }
        if source.url.scheme() == "picture" {
            let given = self.given.borrow().get(source.url.path()).cloned();
            return given.map_or(Status::Failed, |bitmap| Status::Loaded(Image::Bitmap(bitmap), false));
        }
        if self.known.len() >= MAX_IMAGES {
            return Status::Failed;
        }
        self.known.insert(source.clone(), Status::Loading);
        let id = self.next_request;
        self.next_request += 1;
        let key = source.clone();
        let request = self.request(source, cause);
        let source = source.clone();
        let (signal, sender) = (self.signal.clone(), self.sender.clone());
        let observe = source.initiator == "img"
            && !source.is_document
            && !source.is_from_style
            && source.integrity.is_empty()
            && matches!(source.url.scheme(), "http" | "https")
            && self.network.is_own(&source.url);
        let header: Option<crate::network::OnSize> = if observe {
            let (key, sender, signal) = (source.clone(), sender.clone(), signal.clone());
            Some(Box::new(move |size| {
                if sender.send(Answer::Header(key, id, size)).is_ok() {
                    signal.wake();
                }
            }))
        } else {
            None
        };
        let done = self.reader(source);
        let loading = self.network.observe_and_tell(request, header, done);
        self.loading.insert(key, InFlight { id, size: None, _handle: loading });
        Status::Loading
    }

    fn request(&self, source: &PictureSource, cause: Cause) -> Request {
        let url = source.url.clone();
        let from =
            if source.is_from_style { self.network.request_of_style(url) } else { self.network.request(url) };
        Request { cause, ..source.request(from) }
    }

    /// Takes an answer that is there already, if nothing asked for the picture.
    pub fn give(&mut self, source: &PictureSource, response: Response) {
        let is_known = matches!(self.known.get(source), Some(Status::Loading | Status::Loaded(..)));
        if is_known || self.known.len() >= MAX_IMAGES {
            return;
        }
        self.known.insert(source.clone(), Status::Loading);
        let id = self.next_request;
        self.next_request += 1;
        self.loading.insert(source.clone(), InFlight { id, size: None, _handle: None });
        self.reader(source.clone())(Ok(response));
    }

    /// Reads the answer to a request for a picture once it is there.
    fn reader(
        &self,
        source: PictureSource,
    ) -> impl FnOnce(Result<Response, spook_net::Error>) + Send + use<> {
        let (workers, signal, sender) = (self.workers.clone(), self.signal.clone(), self.sender.clone());
        let is_named_vector = source.url.path().ends_with(".svg");
        move |result: Result<Response, spook_net::Error>| {
            // A failed transfer has nothing to decode. Retire its dimensions
            // without waiting behind unrelated images in the worker queue.
            let Ok(response) = result else {
                if sender.send(Answer::Finished(source, None)).is_ok() {
                    signal.wake();
                }
                return;
            };
            workers.run(move || {
                let read = || match source.is_document {
                    true => Loaded::read_document(&response),
                    false => Loaded::read(&response, is_named_vector),
                };
                // A broken picture must not take the worker down with it.
                let image = std::panic::catch_unwind(std::panic::AssertUnwindSafe(read)).unwrap_or(None);
                if sender.send(Answer::Finished(source, image)).is_ok() {
                    signal.wake();
                }
            });
        }
    }

    /// The same picture with values from the page.
    pub fn vary(&mut self, image: Image, passed: &[(Rc<str>, String)]) -> Image {
        let Image::Vector(vector) = &image else { return image };
        if passed.is_empty() {
            return image;
        }
        let (vector, is_new) = vector.vary(passed);
        if is_new && vector.is_animated() {
            self.animated.push(vector.clone());
            self.due = None;
        }
        Image::Vector(vector)
    }

    fn onlookers(&self) -> impl Iterator<Item = &Onlookers> {
        let reels = self.reels.iter().map(|reel| &reel.onlookers);
        reels.chain(self.animated.iter().map(|vector| &vector.onlookers))
    }

    /// The elements with pictures that may move.
    pub fn watched(&self) -> HashSet<NodeId> {
        self.onlookers().flat_map(Onlookers::nodes).collect()
    }

    /// Finds out which pictures to move, from how well those can be seen. Returns
    /// whether some can be seen better than before.
    pub fn look(&mut self, sights: &HashMap<NodeId, Sight>) -> bool {
        let sight = |node: NodeId| sights.get(&node).copied().unwrap_or_default();
        let better = self.onlookers().filter(|all| all.look(sight)).count();
        if better > 0 {
            self.due = None;
        }
        better > 0
    }

    /// Whether one of them soon goes on without being asked.
    pub fn is_making_frames(&self) -> bool {
        self.reels.iter().any(|reel| reel.is_decoding())
    }

    /// When one of them goes on.
    fn next_reel(&self) -> Option<Instant> {
        self.reels.iter().filter_map(|reel| reel.due()).min()
    }

    /// The same after something was painted, which may show others than before.
    pub fn next_move(&self) -> Option<Instant> {
        let is_stopped = self.due.is_none() && self.animated.iter().any(|vector| vector.onlookers.is_seen());
        self.next_reel().into_iter().chain(self.due).chain(is_stopped.then(Instant::now)).min()
    }

    /// Moves what is animated in the pictures of the last frame. Returns when
    /// to do it again.
    pub fn advance(&mut self) -> Option<Instant> {
        // First there is more room for the others. The old frames stay in memory for
        // as long as they are part of what was painted.
        let is_away = |reel: &&Rc<Reel>| reel.onlookers.is_away();
        self.moves += self.reels.iter().filter(is_away).filter(|reel| reel.rest()).count() as u64;
        for reel in self.reels.iter().filter(|reel| !reel.onlookers.is_away()) {
            self.moves += u64::from(reel.advance(&self.workers, &self.signal));
        }
        // What somebody sees goes first. The page is woken for it then.
        if self.reels.iter().any(|reel| reel.is_waiting()) {
            self.moves += self.reels.iter().filter(|reel| reel.give_way()).count() as u64;
        }
        self.advance_vectors().into_iter().chain(self.next_reel()).min()
    }

    fn advance_vectors(&mut self) -> Option<Instant> {
        const FRAME: Duration = Duration::from_millis(16);
        if self.animated.is_empty() {
            return None;
        }
        let now = Instant::now();
        if self.due.is_some_and(|due| due > now) {
            return self.due;
        }
        let mut next: Option<Duration> = None;
        for vector in self.animated.iter().filter(|vector| vector.onlookers.is_seen()) {
            let (is_new, after) = vector.advance();
            self.moves += u64::from(is_new);
            let after = match after {
                Next::Never => continue,
                Next::Always => FRAME,
                Next::After(seconds) => Duration::from_secs_f64(seconds.clamp(0.016, 1e6)),
            };
            next = Some(next.map_or(after, |next| next.min(after)));
        }
        self.due = next.map(|next| now + next);
        self.due
    }

    /// Lets go of all frames of pictures, as nobody sees the page. Returns whether
    /// there were any.
    pub fn rest(&self) -> bool {
        self.reels.iter().filter(|reel| reel.rest()).count() > 0
    }

    /// Before a new frame says which pictures it has.
    pub fn forget_shown(&mut self) {
        self.onlookers().for_each(Onlookers::forget);
        self.due = None;
    }

    /// How much memory the decoded ones take.
    pub fn bytes(&self) -> usize {
        let of = |status: &Status| match status {
            Status::Loaded(Image::Bitmap(bitmap), _) => bitmap.bytes(),
            Status::Loaded(Image::Reel(reel), _) => reel.bytes(),
            _ => 0,
        };
        self.known.values().map(of).sum()
    }

    pub fn is_pending(&self) -> bool {
        !self.loading.is_empty()
    }

    pub fn partial_size(&self, source: &PictureSource) -> Option<[u32; 2]> {
        self.loading.get(source)?.size
    }

    /// Elements have their own load blockers. In particular, a lazy image
    /// can be loading without delaying the window's load event.
    pub fn has_pending_style_pictures(&self) -> bool {
        self.is_pending()
            && self
                .known
                .iter()
                .any(|(source, status)| source.is_from_style && matches!(status, Status::Loading))
    }

    /// Takes in what has loaded.
    pub fn poll(&mut self) {
        while let Ok(answer) = self.finished.try_recv() {
            let (source, image) = match answer {
                Answer::Header(source, id, size) => {
                    // A retry can have the same cache key as a failed load.
                    if let Some(load) = self.loading.get_mut(&source)
                        && load.id == id
                    {
                        load.size = Some(size);
                        self.generation += 1;
                    }
                    continue;
                }
                Answer::Finished(source, image) => (source, image),
            };
            self.loading.remove(&source);
            self.generation += 1;
            let status = image.map_or(Status::Failed, |(image, is_shared)| {
                let image = image.finish(Some(&source.url), source.url.fragment().unwrap_or(""), &self.fonts);
                match &image {
                    Image::Vector(vector) if vector.is_animated() => {
                        self.animated.push(vector.clone());
                        self.due = None;
                    }
                    Image::Reel(reel) => self.reels.push(reel.clone()),
                    _ => {}
                }
                Status::Loaded(image, is_shared)
            });
            self.known.insert(source, status);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitmaps_can_have_the_name_of_an_svg_image() {
        let is_shown = |kind: &str, body: &[u8], is_named_vector| {
            let url = Url::parse("https://example.org/logo.svg").unwrap();
            is_vector(&Response::found(url, kind, body.to_vec()), is_named_vector)
        };
        for body in [&b"\xff\xd8\xff\xe0"[..], b"RIFF\x04\0\0\0WEBPVP8 ", b"\x89PNG\r\n\x1a\n", b"GIF89a"] {
            assert!(!is_shown("image/jpeg", body, true), "{body:?}");
            assert!(!is_shown("text/plain", body, true), "{body:?}");
        }
        assert!(is_shown("text/plain", b"<svg/>", true));
        assert!(is_shown("image/svg+xml", b"<svg/>", false));
        assert!(!is_shown("text/plain", b"<svg/>", false));
    }

    #[test]
    fn partial_dimensions_require_a_valid_direct_same_origin_response() {
        let url = Url::parse("https://example.org/photo").unwrap();
        let origin = url.origin();
        let mut response = Response::found(url, "image/gif", b"GIF89a\x28\0\x14\0\0\0\0".to_vec());
        assert_eq!(partial_size(&response, &origin), Some([40, 20]));
        assert_eq!(partial_size(&response, &Url::parse("https://other.example/").unwrap().origin()), None);
        response.redirected = true;
        assert_eq!(partial_size(&response, &origin), None);
        response.redirected = false;
        response.kind = ResponseKind::Opaque;
        assert_eq!(partial_size(&response, &origin), None);
        response.kind = ResponseKind::Basic;
        response.status = 404;
        assert_eq!(partial_size(&response, &origin), None);
        response.status = 200;
        response.body[0] = b'X';
        assert_eq!(partial_size(&response, &origin), None);
    }
}
