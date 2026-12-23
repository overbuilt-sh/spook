//! A document that is shown, with its style and layout. Scripts reach the
//! engine through this.

use crate::controls;
use crate::geometry::{self, Places};
use crate::images::{Image, Images, Pictures, Status};
use crate::loader;
use crate::network::{Network, Session, Signal, Storage, Workers};
use crate::paint::{self, Painting};
use crate::sheets::{LoadedSheet, Sheets};
use crate::web_fonts::WebFonts;
use spook_bindings::{Embedder, Navigation, Picture as PictureState, Rect, Request, Response, SharedSurface};
use spook_css::{
    ComputedStyle, CounterStyles, Display, LengthPercentage, MouseCursor, StyleMap, Viewport, media_matches,
};
use spook_dom::{Document, Interaction, NodeId};
use spook_encoding::Encoding;
use spook_graphics::{Surface, surface};
use spook_layout::{LayoutTree, Picture, layout};
use spook_net::Url;
use spook_text::{Fonts, TextShaper};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

/// Console messages kept until the host asks for them.
const MAX_MESSAGES: usize = 1000;

/// Something a page wrote to the console.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    /// Such as "log" or "error".
    pub level: String,
    pub text: String,
}

/// Identifies what there is to see.
pub type Stamp = (u64, u64, [u64; 2], u64, Interaction, Viewport, f32);

type Answer = (u64, Result<Response, String>);

pub struct View {
    pub document: Rc<RefCell<Document>>,
    fonts: Rc<Fonts>,
    session: Rc<Session>,
    /// `sessionStorage` by origin.
    storage: Rc<RefCell<HashMap<String, Storage>>>,
    pub signal: Arc<Signal>,
    network: Network,
    pub url: RefCell<Option<Url>>,
    pub encoding: Encoding,

    pub viewport: Cell<Viewport>,
    pub scale: Cell<f32>,
    pub scroll: Cell<f32>,
    sheets: RefCell<Sheets>,
    /// Whether style sheets may have come or gone, and with which version of
    /// the document that was last looked at.
    sheets_changed: Cell<bool>,
    sheets_seen: Cell<u64>,
    /// Whether the parser may still add style sheets without saying so.
    pub is_parsing: Cell<bool>,
    images: RefCell<Images>,
    web_fonts: RefCell<WebFonts>,
    surfaces: RefCell<HashMap<NodeId, Weak<Mutex<Surface>>>>,
    /// Counts changes to surfaces.
    drawings: Cell<u64>,
    styled: RefCell<Option<Rc<Styled>>>,
    frame: RefCell<Option<Rc<Frame>>>,

    workers: Workers,
    sender: Sender<Answer>,
    answers: Receiver<Answer>,
    navigations: RefCell<Vec<Navigation>>,
    messages: RefCell<Vec<Message>>,
    /// When there is something to do again.
    due: Cell<Option<Instant>>,
    pub wants_frame: Cell<bool>,
    /// How many entries the history has, and which one this is.
    pub history: Cell<(usize, usize)>,
}

/// What the styles were computed from.
#[derive(Clone, Copy, PartialEq)]
struct Basis {
    document: u64,
    sheets: u64,
    /// Lengths can depend on the size of letters.
    fonts: u64,
    viewport: Viewport,
}

struct Styled {
    basis: Basis,
    interaction: Cell<Interaction>,
    styles: StyleMap,
    counter_styles: CounterStyles,
}

pub struct Frame {
    styled: Rc<Styled>,
    images: u64,
    focused: Option<NodeId>,
    pub tree: LayoutTree,
    pub painting: Painting,
    places: OnceCell<Places>,
}

impl Frame {
    pub fn places(&self) -> &Places {
        self.places.get_or_init(|| self.tree.root.as_ref().map(geometry::places).unwrap_or_default())
    }
}

/// What a view gets from the page that shows it.
pub struct Setup {
    pub fonts: Rc<Fonts>,
    pub session: Rc<Session>,
    pub storage: Rc<RefCell<HashMap<String, Storage>>>,
    pub signal: Arc<Signal>,
    pub viewport: Viewport,
    pub scale: f32,
    /// Of the document.
    pub encoding: Encoding,
}

impl View {
    pub fn new(
        setup: Setup,
        document: Document,
        sheets: Vec<LoadedSheet>,
        url: Option<Url>,
        network: Network,
    ) -> Self {
        let Setup { fonts, session, storage, signal, viewport, scale, encoding } = setup;
        let (sender, answers) = channel();
        Self {
            document: Rc::new(RefCell::new(document)),
            web_fonts: RefCell::new(WebFonts::new(
                fonts.clone(),
                url.clone(),
                network.clone(),
                signal.clone(),
            )),
            fonts,
            session,
            storage,
            sheets: RefCell::new(Sheets::new(sheets, url.clone(), encoding, network.clone(), signal.clone())),
            sheets_changed: Cell::new(false),
            sheets_seen: Cell::new(0),
            is_parsing: Cell::new(false),
            images: RefCell::new(Images::new(url.clone(), network.clone(), signal.clone())),
            signal,
            network,
            url: RefCell::new(url),
            encoding,
            viewport: Cell::new(viewport),
            scale: Cell::new(scale),
            scroll: Cell::new(0.0),
            surfaces: RefCell::default(),
            drawings: Cell::new(0),
            styled: RefCell::default(),
            frame: RefCell::default(),
            workers: Workers::default(),
            sender,
            answers,
            navigations: RefCell::default(),
            messages: RefCell::default(),
            due: Cell::new(None),
            wants_frame: Cell::new(false),
            history: Cell::new((1, 0)),
        }
    }

    pub fn base(&self) -> Option<Url> {
        loader::base(&self.document.borrow(), self.url.borrow().as_ref())
    }

    // Work in the background.

    /// Takes in style sheets, pictures and fonts that have loaded.
    pub fn receive(&self) {
        self.images.borrow_mut().poll();
        self.web_fonts.borrow_mut().poll();
        self.sheets.borrow_mut().poll();
    }

    /// The next answer to a request of a script.
    pub fn answer(&self) -> Option<Answer> {
        self.answers.try_recv().ok()
    }

    pub fn navigations(&self) -> Vec<Navigation> {
        self.navigations.take()
    }

    pub fn messages(&self) -> Vec<Message> {
        self.messages.take()
    }

    pub fn is_loading(&self) -> bool {
        self.images.borrow().is_pending() || self.web_fonts.borrow().is_pending() || self.has_pending_sheets()
    }

    pub fn due(&self) -> Option<Instant> {
        self.due.get()
    }

    /// Asks to be woken at some time, unless that happens earlier anyway.
    pub fn wake_at(&self, time: Instant) {
        if self.due.get().is_none_or(|due| time < due) {
            self.due.set(Some(time));
            self.signal.wake_at(time);
        }
    }

    pub fn woken(&self) {
        if self.due.get().is_some_and(|due| due <= Instant::now()) {
            self.due.set(None);
        }
    }

    // Style and layout.

    fn update_sheets(&self) {
        let document = self.document.borrow();
        let is_new = self.is_parsing.get() && self.sheets_seen.get() != document.version();
        if self.sheets_changed.take() || is_new {
            self.sheets_seen.set(document.version());
            let base = loader::base(&document, self.url.borrow().as_ref());
            self.sheets.borrow_mut().update(&document, base.as_ref());
        }
    }

    /// Identifies what there is to see. A frame only changes along with it.
    pub fn stamp(&self) -> Stamp {
        let document = self.document.borrow();
        let (sheets, images) = (self.sheets.borrow().generation, self.images.borrow().generation);
        let loaded = [images, self.web_fonts.borrow().generation];
        let (viewport, scroll) = (self.viewport.get(), self.scroll.get());
        (document.version(), sheets, loaded, self.drawings.get(), document.interaction(), viewport, scroll)
    }

    fn styled(&self) -> Rc<Styled> {
        self.update_sheets();
        let document = self.document.borrow();
        let mut sheets = self.sheets.borrow_mut();
        let viewport = self.viewport.get();
        let mut web_fonts = self.web_fonts.borrow_mut();
        let fonts = web_fonts.generation;
        let basis = Basis { document: document.version(), sheets: sheets.generation, fonts, viewport };
        let interaction = document.interaction();
        let mut styled = self.styled.borrow_mut();
        let old = styled.as_ref().filter(|styled| styled.basis == basis);
        if let Some(old) = old
            && old.interaction.get() == interaction
        {
            return old.clone();
        }
        let engine = sheets.engine();
        web_fonts.select(&engine, viewport);
        let styles = engine.style(&document, viewport, &|font, unit| self.fonts.unit(font, unit));
        web_fonts.start();
        if let Some(old) = old
            && old.styles == styles
        {
            // The mouse moved to another element, but nothing looks different.
            old.interaction.set(interaction);
            return old.clone();
        }
        let counter_styles = engine.counter_styles(viewport);
        let new = Rc::new(Styled { basis, interaction: Cell::new(interaction), styles, counter_styles });
        styled.insert(new).clone()
    }

    pub fn frame(&self) -> Rc<Frame> {
        let styled = self.styled();
        let generation = self.images.borrow().generation;
        let focused = self.document.borrow().interaction().focused;
        if let Some(frame) = &*self.frame.borrow()
            && Rc::ptr_eq(&frame.styled, &styled)
            && frame.images == generation
            && frame.focused == focused
        {
            return frame.clone();
        }
        let document = &*self.document.borrow();
        let base = loader::base(document, self.url.borrow().as_ref());
        let mut images = self.images.borrow_mut();
        let pictures = Pictures::new(document, &mut images, |images, address| {
            match images.get(&loader::resolve(base.as_ref(), address)?) {
                Status::Loaded(image) => Some(image),
                _ => None,
            }
        });
        let surfaces = self.surfaces.borrow();
        let find = |picture: Picture| match picture {
            Picture::Element(node) if surfaces.contains_key(&node) => {
                surfaces.get(&node)?.upgrade().map(Image::Surface)
            }
            picture => pictures.get(picture),
        };
        let sizes = |picture: Picture| find(picture).as_ref().map(Image::natural_size);
        let viewport = self.viewport.get();
        let mut web_fonts = self.web_fonts.borrow_mut();
        web_fonts.activate();
        let tree = layout(document, &styled.styles, &styled.counter_styles, viewport, &*self.fonts, &sizes);
        let painting = paint::paint(document, &tree, viewport, &find, &self.fonts);
        web_fonts.start();
        let places = OnceCell::new();
        let frame = Rc::new(Frame { styled, images: generation, focused, tree, painting, places });
        *self.frame.borrow_mut() = Some(frame.clone());
        frame
    }

    /// The topmost element at a point of the viewport that has a box there.
    pub fn hit(&self, x: f32, y: f32) -> Option<NodeId> {
        self.frame().painting.hits.find([x, y], self.scroll.get())
    }

    /// The place in the text of a control under a point of the viewport.
    pub fn text_offset(&self, node: NodeId, x: f32, y: f32) -> Option<u32> {
        let frame = self.frame();
        let rect = self.boxes(node).first().copied()?;
        let fragment = geometry::find(frame.tree.root.as_ref()?, node)?;
        let point = [x - rect.x as f32, y - rect.y as f32];
        controls::offset_at(&self.document.borrow(), fragment, &self.fonts(), point)
    }

    /// What the mouse pointer should look like over a point.
    pub fn cursor(&self, x: f32, y: f32) -> MouseCursor {
        let Some(node) = self.hit(x, y) else { return MouseCursor::Default };
        let styled = self.styled();
        let cursor = styled.styles.get(&node).map_or(MouseCursor::Auto, |style| style.cursor);
        let document = self.document.borrow();
        let is_link = || {
            std::iter::once(node)
                .chain(document.ancestors(node))
                .any(|n| document.element(n).is_some_and(|e| e.name == "a" && e.attr("href").is_some()))
        };
        match cursor {
            MouseCursor::Auto if is_link() => MouseCursor::Pointer,
            MouseCursor::Auto => MouseCursor::Default,
            cursor => cursor,
        }
    }

    /// Returns whether this moved the page.
    pub fn scroll_by(&self, delta: f32) -> bool {
        self.set_scroll(self.scroll.get() + delta)
    }

    pub fn set_scroll(&self, position: f32) -> bool {
        let limit = (self.frame().tree.height - self.viewport.get().height).max(0.0);
        let position = position.clamp(0.0, limit);
        self.scroll.replace(position) != position
    }

    /// Scrolls to the element that an address names. Returns whether there is one.
    pub fn show_fragment(&self, name: &str) -> bool {
        let find = |name: &str| {
            let document = self.document.borrow();
            document.descendants(document.root()).find(|n| {
                document.element(*n).is_some_and(|e| {
                    e.attr("id") == Some(name) || (e.name == "a" && e.attr("name") == Some(name))
                })
            })
        };
        if let Some(target) = find(name).or_else(|| find(&percent_decode(name))) {
            let top = self.frame().places().get(&target).map(|boxes| boxes[0].rect.y as f32);
            if let Some(top) = top {
                self.set_scroll(top);
            }
            return true;
        }
        if name.is_empty() || name.eq_ignore_ascii_case("top") {
            self.set_scroll(0.0);
            return true;
        }
        false
    }

    /// The used value of a property that depends on the layout.
    fn used_value(&self, node: NodeId, style: &ComputedStyle, property: &str) -> Option<String> {
        let is_layout = matches!(property, "width" | "height" | "top" | "right" | "bottom" | "left")
            || property.starts_with("padding-")
            || property.starts_with("margin-");
        if !is_layout || matches!(style.display, Display::None | Display::Contents) {
            return None;
        }
        let frame = self.frame();
        let boxes = frame.places().get(&node)?;
        let place = boxes.first()?;
        let resolve = |length: &LengthPercentage| length.resolve(place.around);
        let (padding, margin) = (&style.padding, &style.margin);
        let value = match property {
            "width" | "height" if style.display == Display::Inline => return None,
            "width" if style.border_box => place.size[0],
            "height" if style.border_box => place.size[1],
            "width" => {
                let around = resolve(&padding.left) + resolve(&padding.right);
                place.size[0] - place.border.left - place.border.right - around
            }
            "height" => {
                let around = resolve(&padding.top) + resolve(&padding.bottom);
                place.size[1] - place.border.top - place.border.bottom - around
            }
            "padding-top" => resolve(&padding.top),
            "padding-right" => resolve(&padding.right),
            "padding-bottom" => resolve(&padding.bottom),
            "padding-left" => resolve(&padding.left),
            "margin-top" => margin.top.resolve(place.around)?,
            "margin-right" => margin.right.resolve(place.around)?,
            "margin-bottom" => margin.bottom.resolve(place.around)?,
            "margin-left" => margin.left.resolve(place.around)?,
            _ => return None,
        };
        let text = format!("{value:.4}");
        Some(format!("{}px", text.trim_end_matches('0').trim_end_matches('.')))
    }
}

fn percent_decode(text: &str) -> String {
    let decoded = url_decode(text.as_bytes());
    String::from_utf8_lossy(&decoded).into_owned()
}

fn url_decode(bytes: &[u8]) -> Vec<u8> {
    let digit = |at: usize| bytes.get(at).and_then(|b| char::from(*b).to_digit(16));
    let (mut out, mut at) = (Vec::new(), 0);
    while at < bytes.len() {
        match (bytes[at], digit(at + 1), digit(at + 2)) {
            (b'%', Some(high), Some(low)) => {
                out.push((high * 16 + low) as u8);
                at += 3;
            }
            (byte, ..) => {
                out.push(byte);
                at += 1;
            }
        }
    }
    out
}

impl Embedder for View {
    fn console(&self, level: &str, message: &str) {
        let mut messages = self.messages.borrow_mut();
        if messages.len() < MAX_MESSAGES {
            messages.push(Message { level: level.to_owned(), text: message.to_owned() });
        }
    }

    fn request(&self, id: u64, request: Request) {
        let (network, sender, signal) = (self.network.clone(), self.sender.clone(), self.signal.clone());
        self.workers.run(move || {
            let load = || network.fetch(&request).map_err(|error| error.to_string());
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(load));
            let result = result.unwrap_or_else(|_| Err("loading failed".to_owned()));
            if sender.send((id, result)).is_ok() {
                signal.wake();
            }
        });
    }

    fn request_now(&self, request: Request, limit: Duration) -> Result<Response, String> {
        let (network, (sender, answer)) = (self.network.clone(), channel());
        // The workers may all be busy.
        let load = move || _ = sender.send(network.fetch(&request).map_err(|error| error.to_string()));
        std::thread::Builder::new().spawn(load).map_err(|error| error.to_string())?;
        answer.recv_timeout(limit).map_err(|error| error.to_string())?
    }

    /// The answer is ignored when it comes.
    fn cancel(&self, _: u64) {}

    fn navigate(&self, navigation: Navigation) {
        if let Navigation::SameDocument { url, replace, .. } = &navigation {
            *self.url.borrow_mut() = Some(url.clone());
            if !replace {
                let (_, index) = self.history.get();
                self.history.set((index + 2, index + 1));
            }
        }
        self.navigations.borrow_mut().push(navigation);
        self.signal.wake();
    }

    fn alert(&self, message: &str) {
        self.console("alert", message);
    }

    fn reveal(&self, node: NodeId) {
        let Some(rect) = self.boxes(node).first().copied() else { return };
        let height = f64::from(self.viewport.get().height);
        if rect.y < 0.0 {
            self.scroll_by(rect.y as f32);
        } else if rect.y + rect.height > height {
            self.scroll_by((rect.y + rect.height - height).min(rect.y) as f32);
        }
    }

    fn wake_after(&self, delay: Duration) {
        if delay.is_zero() {
            self.signal.wake();
        } else {
            self.wake_at(Instant::now() + delay);
        }
    }

    fn wake_for_frame(&self) {
        self.wants_frame.set(true);
        self.signal.wake();
    }

    fn sheets_changed(&self) {
        self.sheets_changed.set(true);
    }

    fn has_pending_sheets(&self) -> bool {
        self.update_sheets();
        self.sheets.borrow().is_pending(self.viewport.get())
    }

    fn sheet_state(&self, node: NodeId) -> Option<bool> {
        self.update_sheets();
        self.sheets.borrow().state(node)
    }

    fn viewport(&self) -> [f64; 2] {
        let Viewport { width, height } = self.viewport.get();
        [width.into(), height.into()]
    }

    fn device_pixel_ratio(&self) -> f64 {
        self.scale.get().into()
    }

    fn boxes(&self, node: NodeId) -> Vec<Rect> {
        let scroll = f64::from(self.scroll.get());
        let frame = self.frame();
        let Some(boxes) = frame.places().get(&node) else { return Vec::new() };
        let to_window = |place: &geometry::Placed| Rect {
            y: place.rect.y - if place.is_fixed { 0.0 } else { scroll },
            ..place.rect
        };
        boxes.iter().map(to_window).collect()
    }

    fn borders(&self, node: NodeId) -> [f64; 4] {
        let frame = self.frame();
        let Some(place) = frame.places().get(&node).and_then(|boxes| boxes.first()) else { return [0.0; 4] };
        let border = place.border;
        [border.top, border.right, border.bottom, border.left].map(f64::from)
    }

    fn scroll_size(&self, node: NodeId) -> [f64; 2] {
        let frame = self.frame();
        let fragment = frame.tree.root.as_ref().and_then(|root| geometry::find(root, node));
        fragment.map_or([0.0; 2], |fragment| geometry::scroll_size(fragment).map(f64::from))
    }

    fn page_size(&self) -> [f64; 2] {
        [self.viewport.get().width.into(), self.frame().tree.height.into()]
    }

    fn scroll(&self) -> [f64; 2] {
        [0.0, self.scroll.get().into()]
    }

    fn scroll_to(&self, _: f64, y: f64) -> bool {
        self.set_scroll(y as f32)
    }

    fn element_at(&self, x: f64, y: f64) -> Option<NodeId> {
        let [width, height] = Embedder::viewport(self);
        if !(x >= 0.0 && y >= 0.0 && x < width && y < height) {
            return None;
        }
        self.hit(x as f32, y as f32).or_else(|| {
            let document = self.document.borrow();
            document.children(document.root()).find(|n| document.element(*n).is_some())
        })
    }

    fn computed_value(&self, node: NodeId, pseudo: Option<&str>, property: &str) -> Option<String> {
        let styled = self.styled();
        let style = styled.styles.get(&node)?;
        if let Some(pseudo) = pseudo {
            let parts = style.parts.as_ref();
            let part = match pseudo.trim_start_matches(':') {
                "before" => parts.and_then(|p| p.before.clone()),
                "after" => parts.and_then(|p| p.after.clone()),
                "marker" => parts.and_then(|p| p.marker.clone()),
                "first-letter" => parts.and_then(|p| p.first_letter.clone()),
                _ => None,
            };
            let part = part.unwrap_or_else(|| Rc::new(ComputedStyle::inheriting(style)));
            return part.value_text(property);
        }
        self.used_value(node, style, property).or_else(|| style.value_text(property))
    }

    fn custom_properties(&self, node: NodeId) -> Vec<String> {
        self.styled().styles.get(&node).map(|style| style.custom_names()).unwrap_or_default()
    }

    fn matches_media(&self, query: &str) -> bool {
        media_matches(query, self.viewport.get())
    }

    fn picture(&self, url: &Url) -> PictureState {
        match self.images.borrow_mut().get(url) {
            Status::Loading => PictureState::Loading,
            Status::Failed => PictureState::Failed,
            Status::Loaded(image) => {
                let size = image.natural_size();
                let whole = |length: Option<f32>| length.unwrap_or(0.0).round() as u32;
                PictureState::Loaded(whole(size.width), whole(size.height))
            }
        }
    }

    fn fonts(&self) -> Rc<Fonts> {
        self.web_fonts.borrow().activate();
        self.fonts.clone()
    }

    fn pixels(&self, url: &Url) -> Option<surface::Picture> {
        match self.images.borrow_mut().get(url) {
            Status::Loaded(Image::Bitmap(bitmap)) => Some(surface::Picture::of(&bitmap)),
            _ => None,
        }
    }

    fn show_surface(&self, node: NodeId, surface: &SharedSurface) {
        let mut surfaces = self.surfaces.borrow_mut();
        surfaces.retain(|_, surface| surface.strong_count() > 0);
        surfaces.insert(node, Arc::downgrade(surface));
        self.frame.take();
        self.surface_changed();
    }

    fn surface_changed(&self) {
        self.drawings.set(self.drawings.get() + 1);
    }

    fn cookies(&self, url: &Url) -> String {
        self.session.cookies.for_script(url)
    }

    fn set_cookie(&self, url: &Url, cookie: &str) {
        self.session.cookies.set_by_script(url, cookie);
    }

    fn storage(&self, origin: &str, session: bool) -> Storage {
        // Documents without a real origin share nothing.
        if origin == "null" {
            return Storage::default();
        }
        if !session {
            return self.session.storage(origin);
        }
        self.storage.borrow_mut().entry(origin.to_owned()).or_default().clone()
    }

    fn history_length(&self) -> usize {
        self.history.get().0
    }
}
