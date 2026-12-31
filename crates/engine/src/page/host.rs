//! What browsers want to know of a page besides how it looks.

use super::{Entry, NavigationKind, Page, Place, Remains, navigation_to, next_serial};
use crate::images::Image;
use crate::loader;
use crate::network::Network;
use crate::responsive;
use crate::vector::Vector;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use spook_bindings::Embedder;
use spook_css::{ComputedStyle, FontFamily};
use spook_dom::Document;
use spook_graphics::{Bitmap, DisplayList};
use spook_net::policies::Destination;
use spook_net::{Distrust, Error, Mode, Request, Response, Url};
use spook_text::{FontRequest, TextShaper};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::Duration;

/// The size that icons are drawn at, which is enough for twice their usual one.
const ICON_SIZE: u32 = 64;
/// How long an icon is used without asking whether there is another one, as many
/// servers do not say, and each visit would ask again.
const ICON_LIFE: Duration = Duration::from_secs(24 * 60 * 60);

/// A small picture, such as the icon of a site. It can go to other threads.
#[derive(Clone)]
pub struct Picture(pub(crate) Arc<Bitmap>);

impl Picture {
    /// Decodes PNG, JPEG, GIF, WebP, BMP or ICO.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        Some(Self(Bitmap::decode_partial(bytes)?.into()))
    }

    /// Its size, and its pixels as RGBA that is not multiplied by the alpha.
    pub fn pixels(&self) -> (u32, u32, Vec<u8>) {
        self.0.pixels()
    }
}

impl PartialEq for Picture {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0.is_same(&other.0)
    }
}

impl Serialize for Picture {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let (width, height, pixels) = self.pixels();
        (width, height, pixels).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Picture {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let (width, height, pixels) = <(u32, u32, Vec<u8>)>::deserialize(deserializer)?;
        let bitmap = Bitmap::from_pixels(width, height, &pixels);
        Ok(Self(bitmap.ok_or_else(|| D::Error::custom("this is no picture"))?.into()))
    }
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Picture({}x{})", self.0.width(), self.0.height())
    }
}

/// A place in the history of a page.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Visit {
    pub url: Url,
    pub title: String,
    pub scroll: f32,
}

/// What is at a point of a page, for a menu.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Context {
    pub link: Option<Url>,
    pub picture: Option<Url>,
    /// Whether text can be typed there.
    pub is_editable: bool,
    /// The selected text.
    pub selection: Option<String>,
}

/// Why a page could not be shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum FailureKind {
    /// There is no host of that name, or no connection to ask for it.
    NotFound,
    /// The server does not accept connections.
    Refused,
    /// The connection was closed in the middle.
    Closed,
    TimedOut,
    /// Whether this really is the site cannot be known.
    Insecure(Distrust),
    TooLarge,
    /// There is no such file, or it may not be read.
    File,
    /// Nothing here knows what to do with such an address.
    Unsupported,
    /// The server says that something went wrong, and nothing more.
    Empty,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Failure {
    pub kind: FailureKind,
    pub url: Url,
    /// For people who know about these things.
    pub detail: String,
}

impl Failure {
    pub(crate) fn new(url: Url, error: &Error) -> Self {
        let detail = error.to_string();
        let text = detail.to_ascii_lowercase();
        let has = |words: &[&str]| words.iter().any(|word| text.contains(word));
        let kind = match error {
            Error::UnsupportedScheme(_) => FailureKind::Unsupported,
            Error::File(_) => FailureKind::File,
            Error::TooLarge => FailureKind::TooLarge,
            Error::Insecure(why, _) => FailureKind::Insecure(*why),
            // The libraries below only say these in words.
            _ if has(&["host not found", "resolve", "lookup", "no such host", "dns"]) => {
                FailureKind::NotFound
            }
            _ if has(&["certificate", "tls", "handshake"]) => FailureKind::Insecure(Distrust::Other),
            _ if has(&["timeout", "timed out"]) => FailureKind::TimedOut,
            _ if has(&["refused", "unreachable", "connection failed"]) => FailureKind::Refused,
            _ if has(&["reset", "closed", "aborted", "eof", "broken pipe"]) => FailureKind::Closed,
            _ => FailureKind::Other,
        };
        Self { kind, url, detail }
    }
}

/// Where the icon of a document is.
#[derive(Default)]
pub(super) enum Icon {
    #[default]
    Unknown,
    Loading(Receiver<Option<Found>>),
    Known(Option<Picture>),
}

/// Vectors are drawn on the thread of the page, as that has the fonts.
pub(super) enum Found {
    Bitmap(Bitmap),
    Vector(Box<Document>),
}

impl Page {
    /// Asks for the icons of sites, which are not loaded otherwise.
    pub fn set_wants_icons(&mut self, wants_icons: bool) {
        self.wants_icons = wants_icons;
    }

    /// The icon of the document, once it is known.
    pub fn icon(&self) -> Option<&Picture> {
        match &self.shown.icon {
            Icon::Known(icon) => icon.as_ref(),
            _ => None,
        }
    }

    /// What is at a point, for a menu.
    pub fn context_at(&mut self, x: f32, y: f32) -> Context {
        Context {
            link: self.link_at(x, y),
            picture: self.picture_at(x, y),
            is_editable: self
                .around(x, y, |e| (e.is_text_control() && e.attr("readonly").is_none()).then_some(()))
                .is_some(),
            selection: self.selected_text(),
        }
    }

    fn picture_at(&self, x: f32, y: f32) -> Option<Url> {
        let (view, x, y) = self.shown.view.view_at(x, y);
        let node = view.hit_box(x, y)?;
        let plain = {
            let document = view.document.borrow();
            let element = document.element(node).filter(|element| element.is_html("img"))?;
            responsive::plain(element).filter(|_| !responsive::has_choice(&document, node, element))
        };
        let choice = plain.or_else(|| view.picture_choice(node))?;
        let base =
            view.document.borrow().element(node).and_then(loader::picture_base).or_else(|| view.base());
        loader::resolve_in(view.encoding.get(), base.as_ref(), &choice.address)
    }

    /// Why there is an error instead of the page.
    pub fn failure(&self) -> Option<&Failure> {
        self.shown.failure.as_ref()
    }

    /// Lets the documents of this page and its siblings show a picture, at the
    /// address `picture:name`. This is for hosts that draw their interface with
    /// pages, and not for pages from anywhere else.
    pub fn set_picture(&self, name: &str, picture: Option<Picture>) {
        let mut pictures = self.session.pictures.borrow_mut();
        match picture {
            Some(picture) => _ = pictures.insert(name.to_owned(), picture.0),
            None => _ = pictures.remove(name),
        }
    }

    /// How wide a line of text is in the font of the system.
    pub fn text_width(&self, text: &str, size: f32, weight: u16) -> f32 {
        let families = Rc::new([FontFamily::SystemUi]);
        let font = FontRequest { families, size, weight, ..ComputedStyle::default().font() };
        self.fonts.shape(&font, text).width
    }

    /// The history of this page, and which one of it is shown.
    pub fn visits(&self) -> (Vec<Visit>, usize) {
        let visit = |entry: &Entry| {
            let title = match entry.place.document == self.shown.id {
                true => self.shown.title.clone(),
                false => {
                    let kept = self.kept.title(entry.place.document);
                    kept.unwrap_or_else(|| entry.remains.borrow().title.clone())
                }
            };
            Visit { url: entry.place.url.clone(), title, scroll: entry.scroll[1] }
        };
        let mut visits: Vec<_> = self.history.iter().map(visit).collect();
        if let Some(current) = self.history.get(self.current).filter(|e| e.place.document == self.shown.id) {
            visits[self.current] = Visit { scroll: self.scroll(), ..visit(current) };
        }
        (visits, self.current)
    }

    /// Gives a new page the history of an old one. Nothing is loaded until
    /// [`Page::reload`] or a move in the history.
    pub fn restore(&mut self, visits: Vec<Visit>, current: usize) {
        self.history = Vec::new();
        for Visit { url, title, scroll } in visits {
            let step = self.history.len() as u64;
            let place = Place { step, ..Place::new(url, next_serial()) };
            self.history.push(Entry { place, step, scroll: [0.0, scroll], remains: Remains::titled(title) });
        }
        self.current = current.min(self.history.len().saturating_sub(1));
    }

    /// Goes to an address without leaving a way back to the current one.
    pub fn navigate_instead(&mut self, url: Url) {
        self.start(navigation_to(url), NavigationKind::Replace(None));
    }

    /// Finds the icon of the document once that is complete.
    pub(super) fn look_for_icon(&mut self) {
        if !self.wants_icons {
            return;
        }
        match &self.shown.icon {
            Icon::Loading(result) => match result.try_recv() {
                Ok(found) => {
                    self.shown.icon = Icon::Known(found.and_then(|found| self.draw_picture(found, ICON_SIZE)))
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.shown.icon = Icon::Known(None),
            },
            Icon::Unknown if self.shown.is_complete() => {
                let addresses = self.icon_addresses();
                let (sender, result) = channel();
                let signal = self.signal.clone();
                // The page wants it, so it is held to what the page may load.
                let network = Network::new(&self.session);
                let network = network.with(self.shown.view.policies()).at(self.shown.view.place());
                network.set_client(self.shown.url.clone());
                std::thread::spawn(move || {
                    let found = addresses.into_iter().find_map(|url| load_icon(url, &network));
                    if sender.send(found).is_ok() {
                        signal.wake();
                    }
                });
                self.shown.icon = Icon::Loading(result);
            }
            _ => {}
        }
    }

    /// Best first: <https://html.spec.whatwg.org/multipage/links.html#rel-icon>
    fn icon_addresses(&self) -> Vec<Url> {
        let Some(url) = self.shown.url.as_ref().filter(|_| self.shown.failure.is_none()) else {
            return Vec::new();
        };
        let (base, encoding) = (self.shown.view.base(), self.shown.view.encoding.get());
        let document = self.shown.view.document.borrow();
        let mut icons: Vec<(u32, Url)> = Vec::new();
        for element in document.descendants(document.root()).filter_map(|n| document.element(n)) {
            let rel = element.attr("rel").filter(|_| element.is_html("link")).unwrap_or("");
            let has = |word: &str| rel.split_ascii_whitespace().any(|w| w.eq_ignore_ascii_case(word));
            if !(has("icon") || has("apple-touch-icon")) {
                continue;
            }
            let href = element.attr("href");
            let Some(url) = href.and_then(|href| loader::resolve_in(encoding, base.as_ref(), href)) else {
                continue;
            };
            let is_vector =
                element.attr("type").is_some_and(|t| t.contains("svg")) || url.path().ends_with(".svg");
            let size = element.attr("sizes").and_then(|s| s.split(['x', 'X', ' ']).next()?.parse().ok());
            icons.push((worth(is_vector, size, has("icon")), url));
        }
        icons.sort_by_key(|(worth, _)| std::cmp::Reverse(*worth));
        let mut addresses: Vec<Url> = icons.into_iter().map(|(_, url)| url).take(4).collect();
        if matches!(url.scheme(), "http" | "https") {
            addresses.extend(url.join("/favicon.ico"));
        }
        addresses
    }

    /// Draws an SVG document as a square picture, with nothing behind it.
    pub fn draw_svg(&mut self, svg: &str, size: u32) -> Option<Picture> {
        self.draw_picture(Found::Vector(spook_html::parse_xml(svg).into()), size)
    }

    fn draw_picture(&mut self, found: Found, pixels: u32) -> Option<Picture> {
        let image = match found {
            Found::Bitmap(bitmap) => Image::Bitmap(bitmap.into()),
            Found::Vector(document) => {
                let root = root_of(&document)?;
                Image::Vector(
                    Vector::new(*document, root, None, "", self.fonts.clone(), HashMap::new()).into(),
                )
            }
        };
        let size = pixels as f32;
        let area = match &image {
            // Those that are not square stay in shape.
            Image::Bitmap(bitmap) => {
                let scale = size / bitmap.width().max(bitmap.height());
                let [width, height] = [bitmap.width() * scale, bitmap.height() * scale];
                [(size - width) / 2.0, (size - height) / 2.0, width, height]
            }
            _ => [0.0, 0.0, size, size],
        };
        let mut list = DisplayList::default();
        image.draw(area, false, &mut list.items);
        list.finish();
        Some(Picture(self.rasterizer.picture(&list, pixels, pixels)?.into()))
    }
}

fn worth(is_vector: bool, size: Option<u32>, is_icon: bool) -> u32 {
    let of_size = match size {
        _ if is_vector => 60,
        // Large enough for sharp displays, and no larger than needed.
        Some(size @ 32..) => 50 - (size / 32).min(20),
        Some(_) => 20,
        None => 25,
    };
    of_size + if is_icon { 10 } else { 0 }
}

fn root_of(document: &Document) -> Option<spook_dom::NodeId> {
    document.children(document.root()).find(|n| document.element(*n).is_some_and(|e| e.name == "svg"))
}

fn load_icon(url: Url, network: &Network) -> Option<Found> {
    let is_named_vector = url.path().ends_with(".svg");
    let request = Request {
        mode: Mode::NoCors,
        destination: Destination::Image,
        good_for: ICON_LIFE,
        ..network.request(url)
    };
    let response: Response = network.fetch(&request).ok()?;
    if response.status >= 400 {
        return None;
    }
    if !crate::images::is_vector(&response, is_named_vector) {
        return Some(Found::Bitmap(Bitmap::decode_partial(&response.body)?));
    }
    let (text, _) = spook_html::decode_xml(&response.body, response.charset().as_deref());
    let document = spook_html::parse_xml(&text);
    root_of(&document)?;
    Some(Found::Vector(document.into()))
}
