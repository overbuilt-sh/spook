//! A document that is shown, with its style and layout. Scripts reach the
//! engine through this.

use crate::controls;
use crate::geometry::{self, Places};
use crate::images::{Image, Images, Pictures, Status};
use crate::loader;
use crate::network::{Network, Session, Signal};
use crate::page::Tabs;
use crate::paint::{self, Painting};
use crate::prefetch::Prefetched;
use crate::sheets::{LoadedSheet, Sheets};
use crate::svg_queries;
use crate::vector::{Foreign, Instances, Surroundings};
use crate::web_fonts::WebFonts;
use spook_bindings::{
    BlobLoader, Connect, Embedder, FontState, Loader, Navigation, NewTab, Picture as PictureState,
    PictureSource, Post, Rect, Region, Request, Response, ScriptSheet, SessionAreas, SharedSurface, Side,
    StorageArea, SvgLetter, Tab,
};
use spook_css::font::FontFace;
use spook_css::{
    ComputedStyle, CounterStyles, Display, LengthPercentage, MouseCursor, PointerEvents, StyleInput,
    StyleMap, Styles, Viewport, join_sides, media_matches, side_names,
};
use spook_databases::Databases;
use spook_dom::{Document, Interaction, Namespace, NodeId};
use spook_encoding::Encoding;
use spook_graphics::{DisplayItem, DisplayList, Surface, surface};
use spook_layout::{FragmentContent, LayoutTree, Picture, layout};
use spook_net::policies::{Cause, Policies};
use spook_net::{Cookies, Loading, Place, Url};
use spook_svg::{Scene, outermost};
use spook_text::{Fonts, OutlineCommand, TextShaper};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::{self, Rc};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock, Weak};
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
pub type Stamp = (u64, u64, [u64; 2], u64, Interaction, Viewport, f32, u64);

type Answer = (u64, Result<Response, String>);

pub struct View {
    pub document: Rc<RefCell<Document>>,
    /// The document node, as others share the tree.
    pub root: NodeId,
    /// The view around this one, and the element there that shows it.
    around: Option<(rc::Weak<View>, NodeId)>,
    children: RefCell<Vec<(Option<NodeId>, rc::Weak<View>)>>,
    /// Whether scripts may open windows, which nobody sees.
    pub opens_windows: Cell<bool>,
    pub fonts: Rc<Fonts>,
    session: Rc<Session>,
    /// `sessionStorage` by origin.
    storage: Rc<SessionAreas>,
    tabs: Rc<Tabs>,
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
    pub styles: RefCell<Styles>,
    /// What the styles were computed from.
    basis: Cell<Option<Basis>>,
    counter_styles: RefCell<CounterStyles>,
    instances: Instances,
    /// Counts changes that a frame shows.
    looks: Cell<u64>,
    frame: RefCell<Option<Rc<Frame>>>,

    /// Those of scripts that are on their way. Dropping them stops them.
    requests: RefCell<HashMap<u64, Loading>>,
    sender: Sender<Answer>,
    answers: Receiver<Answer>,
    navigations: RefCell<Vec<Navigation>>,
    pub prefetched: RefCell<Prefetched>,
    messages: RefCell<Vec<Message>>,
    /// When there is something to do again.
    due: Cell<Option<Instant>>,
    pub wants_frame: Cell<bool>,
    /// Counts styles that need another layout.
    boxes: Cell<u64>,
    /// How many entries the history has, and which one this is.
    pub history: Cell<(usize, usize)>,
}

/// What the styles were computed from.
#[derive(Clone, Copy, PartialEq)]
struct Basis {
    document: u64,
    animated: u64,
    interaction: Interaction,
    sheets: u64,
    /// Lengths can depend on the size of letters.
    fonts: u64,
    viewport: Viewport,
}

pub struct Frame {
    looks: u64,
    boxes: u64,
    /// The version of what animations do.
    animated: u64,
    images: u64,
    /// How often pictures had moved.
    moves: u64,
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
    pub tabs: Rc<Tabs>,
    pub fonts: Rc<Fonts>,
    pub session: Rc<Session>,
    pub storage: Rc<SessionAreas>,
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
        let root = document.root();
        Self::of(setup, Rc::new(RefCell::new(document)), root, sheets, url, network)
    }

    fn of(
        setup: Setup,
        document: Rc<RefCell<Document>>,
        root: NodeId,
        sheets: Vec<LoadedSheet>,
        url: Option<Url>,
        network: Network,
    ) -> Self {
        let Setup { tabs, fonts, session, storage, signal, viewport, scale, encoding } = setup;
        let (sender, answers) = channel();
        let given = session.pictures.clone();
        network.set_client(url.clone());
        Self {
            document,
            root,
            around: None,
            children: RefCell::default(),
            opens_windows: Cell::new(false),
            web_fonts: RefCell::new(WebFonts::new(fonts.clone(), network.clone(), signal.clone())),
            fonts: fonts.clone(),
            session,
            storage,
            tabs,
            sheets: RefCell::new(Sheets::new(sheets, encoding, network.clone(), signal.clone())),
            sheets_changed: Cell::new(false),
            sheets_seen: Cell::new(0),
            is_parsing: Cell::new(false),
            images: RefCell::new(Images::new(network.clone(), given, signal.clone(), fonts.clone())),
            signal,
            network,
            url: RefCell::new(url),
            encoding,
            viewport: Cell::new(viewport),
            scale: Cell::new(scale),
            scroll: Cell::new(0.0),
            surfaces: RefCell::default(),
            drawings: Cell::new(0),
            styles: RefCell::default(),
            basis: Cell::new(None),
            counter_styles: RefCell::default(),
            instances: Instances::default(),
            looks: Cell::new(0),
            frame: RefCell::default(),
            requests: RefCell::default(),
            sender,
            answers,
            navigations: RefCell::default(),
            prefetched: RefCell::default(),
            messages: RefCell::default(),
            due: Cell::new(None),
            wants_frame: Cell::new(false),
            boxes: Cell::new(0),
            history: Cell::new((1, 0)),
        }
    }

    pub fn set_url(&self, url: Url) {
        self.network.set_client(Some(url.clone()));
        *self.url.borrow_mut() = Some(url);
    }

    pub fn policies(&self) -> Arc<Policies> {
        self.network.policies.clone()
    }

    // Documents inside of this one.

    fn children(&self) -> Vec<Rc<Self>> {
        self.children.borrow().iter().filter_map(|(_, view)| view.upgrade()).collect()
    }

    fn child(&self, container: NodeId) -> Option<Rc<Self>> {
        self.children.borrow().iter().find(|(node, _)| *node == Some(container))?.1.upgrade()
    }

    /// The size of the window, or of the box that shows this.
    pub fn current_viewport(&self) -> Viewport {
        let Some((around, container)) = &self.around else { return self.viewport.get() };
        let area = around.upgrade().and_then(|around| around.content_area(*container));
        let [_, _, width, height] = area.unwrap_or_default();
        Viewport { width, height }
    }

    /// The element of another document that shows this one.
    fn container(&self) -> Option<NodeId> {
        self.around.as_ref().map(|(_, container)| *container)
    }

    /// The content box of an element, relative to the viewport.
    fn content_area(&self, node: NodeId) -> Option<[f32; 4]> {
        let frame = self.frame();
        let place = *frame.places().get(&node)?.first()?;
        let style = self.style_of(node)?;
        let padding = &style.padding;
        let resolve = |length: &LengthPercentage| length.resolve(place.around);
        let [left, top] =
            [resolve(&padding.left) + place.border.left, resolve(&padding.top) + place.border.top];
        let [right, bottom] =
            [resolve(&padding.right) + place.border.right, resolve(&padding.bottom) + place.border.bottom];
        let scroll = if place.is_fixed { 0.0 } else { self.scroll.get() };
        let size = [place.size[0] - left - right, place.size[1] - top - bottom].map(|length| length.max(0.0));
        Some([place.rect.x as f32 + left, place.rect.y as f32 + top - scroll, size[0], size[1]])
    }

    /// The innermost document at a point of the viewport, and where the point
    /// is in there.
    pub fn view_at(self: &Rc<Self>, x: f32, y: f32) -> (Rc<Self>, f32, f32) {
        let (mut view, mut x, mut y) = (self.clone(), x, y);
        loop {
            let hit = view.hit(x, y);
            let inside = hit.and_then(|node| Some((view.child(node)?, view.content_area(node)?)));
            match inside {
                Some((child, [left, top, width, height]))
                    if x >= left && y >= top && x < left + width && y < top + height =>
                {
                    (view, x, y) = (child, x - left, y - top);
                }
                _ => return (view, x, y),
            }
        }
    }

    /// Whether anything of another document is drawn in this one.
    pub fn has_embedded(&self) -> bool {
        !self.children.borrow().is_empty()
    }

    /// Everything to draw, with the documents inside in their places.
    pub fn drawing(&self) -> DisplayList {
        let mut drawing = DisplayList::default();
        self.draw(None, &mut drawing.items, &mut Vec::new());
        drawing.finish();
        drawing
    }

    /// `scroll` is that of a document inside of another, and `open` are the
    /// pushes around what follows.
    fn draw(&self, scroll: Option<f32>, items: &mut Vec<DisplayItem>, open: &mut Vec<DisplayItem>) {
        let frame = self.frame();
        for item in &frame.painting.list.items {
            let item = match (item, scroll) {
                (&DisplayItem::Embedded(node, area), _) => {
                    let node = NodeId::from_bits(node);
                    if let Some(child) = self.child(node) {
                        self.draw_child(node, &child, area, items, open);
                    }
                    continue;
                }
                // Only the page itself has a window that it could be fixed to.
                (DisplayItem::PushFixed, Some(scroll)) => {
                    DisplayItem::PushTransform([1.0, 0.0, 0.0, 1.0, 0.0, scroll])
                }
                _ => item.clone(),
            };
            if item.is_push() {
                open.push(item.clone());
            } else if matches!(item, DisplayItem::Pop) {
                open.pop();
            }
            items.push(item);
        }
    }

    fn draw_child(
        &self,
        node: NodeId,
        child: &Self,
        [x, y, width, height]: [f32; 4],
        items: &mut Vec<DisplayItem>,
        open: &mut Vec<DisplayItem>,
    ) {
        // Filters could mislead about what other sites show, or measure it, so
        // these are drawn in between two filtered parts.
        let is_filter = |item: &DisplayItem| matches!(item, DisplayItem::PushEffects(_));
        let first = open.iter().position(is_filter).filter(|_| self.is_foreign(node, child));
        let filtered = first.map(|first| open.split_off(first));
        if let Some(filtered) = &filtered {
            items.extend(filtered.iter().map(|_| DisplayItem::Pop));
            open.extend(filtered.iter().filter(|item| !is_filter(item)).cloned());
            items.extend_from_slice(&open[first.unwrap_or(0)..]);
        }
        let scroll = child.scroll.get();
        let frame = child.frame();
        if !frame.painting.is_clear {
            let (rect, color) = ([x, y, width, height], frame.painting.background);
            items.push(DisplayItem::Rect { rect, radii: Default::default(), color });
        }
        let moved = DisplayItem::PushTransform([1.0, 0.0, 0.0, 1.0, x, y - scroll]);
        open.push(moved.clone());
        items.push(moved);
        child.draw(Some(scroll), items, open);
        items.push(DisplayItem::Pop);
        open.pop();
        if let (Some(filtered), Some(first)) = (filtered, first) {
            items.extend(open.drain(first..).map(|_| DisplayItem::Pop));
            items.extend_from_slice(&filtered);
            open.extend(filtered);
        }
    }

    /// Whether a document inside of this one is from somewhere else.
    fn is_foreign(&self, node: NodeId, child: &Self) -> bool {
        let document = self.document.borrow();
        let sandbox = document.element(node).and_then(|element| element.attr("sandbox"));
        let is_apart = |list: &str| {
            !list.split_ascii_whitespace().any(|word| word.eq_ignore_ascii_case("allow-same-origin"))
        };
        let (own, other) = (self.url.borrow(), child.url.borrow());
        sandbox.is_some_and(is_apart)
            || match (own.as_ref(), other.as_ref()) {
                (Some(own), Some(other)) => other.scheme() != "about" && own.origin() != other.origin(),
                _ => false,
            }
    }

    pub fn base(&self) -> Option<Url> {
        loader::base(&self.document.borrow(), self.root, self.url.borrow().as_ref())
    }

    // Work in the background.

    /// Takes in style sheets, pictures and fonts that have loaded.
    pub fn receive(&self) {
        self.images.borrow_mut().poll();
        self.web_fonts.borrow_mut().poll();
        self.sheets.borrow_mut().poll();
        self.children.borrow_mut().retain(|(_, view)| view.strong_count() > 0);
        self.children().iter().for_each(|child| child.receive());
    }

    /// The next answer to a request of a script.
    pub fn answer(&self) -> Option<Answer> {
        let answer = self.answers.try_recv().ok()?;
        self.requests.borrow_mut().remove(&answer.0);
        Some(answer)
    }

    pub fn navigations(&self) -> Vec<Navigation> {
        self.navigations.take()
    }

    pub fn messages(&self) -> Vec<Message> {
        self.messages.take()
    }

    pub fn is_loading(&self) -> bool {
        self.images.borrow().is_pending()
            || self.web_fonts.borrow().is_pending()
            || self.has_pending_sheets()
            || self.children().iter().any(|child| child.is_loading())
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
            let base = loader::base(&document, self.root, self.url.borrow().as_ref());
            self.sheets.borrow_mut().update(&document, self.root, base.as_ref());
        }
    }

    /// Identifies what there is to see. A frame only changes along with it.
    pub fn stamp(&self) -> Stamp {
        let document = self.document.borrow();
        let (sheets, images) = (self.sheets.borrow().generation, self.images.borrow().generation);
        let images = images + self.images.borrow().moves;
        let loaded = [images, self.web_fonts.borrow().generation];
        let (viewport, scroll) = (self.current_viewport(), self.scroll.get());
        let mut inside = DefaultHasher::new();
        for child in self.children() {
            let (_, sheets, loaded, drawings, .., scroll, inner) = child.stamp();
            (sheets, loaded, drawings, scroll.to_bits(), inner).hash(&mut inside);
        }
        let drawings = self.drawings.get();
        let interaction = document.interaction();
        let version = document.version() + document.animation_version();
        (version, sheets, loaded, drawings, interaction, viewport, scroll, inside.finish())
    }

    /// Brings the styles up to date. Returns the number of what a frame shows.
    pub fn update_styles(&self) -> u64 {
        self.update_sheets();
        let document = self.document.borrow();
        let mut sheets = self.sheets.borrow_mut();
        let viewport = self.current_viewport();
        let mut web_fonts = self.web_fonts.borrow_mut();
        let basis = Basis {
            document: document.version(),
            animated: document.animation_version(),
            interaction: document.interaction(),
            sheets: sheets.generation,
            fonts: web_fonts.generation,
            viewport,
        };
        let before = self.basis.replace(Some(basis));
        if before == Some(basis) {
            return self.looks.get();
        }
        let engine = sheets.engine(self.root);
        if before.is_none_or(|b| (b.sheets, b.viewport) != (basis.sheets, viewport)) {
            web_fonts.select(&engine, viewport);
            *self.counter_styles.borrow_mut() = engine.counter_styles(viewport);
            self.looks.set(self.looks.get() + 1);
            self.boxes.set(self.looks.get());
        }
        web_fonts.activate();
        let input = StyleInput {
            engine: &engine,
            document: &document,
            root: self.root,
            container: self.container(),
            viewport,
            units: &|font, unit| self.fonts.unit(font, unit),
            fonts: basis.fonts,
        };
        let mut styles = self.styles.borrow_mut();
        let changes = styles.update(&input);
        if is_checking()
            && let Err(difference) = styles.check(&input)
        {
            panic!("a style is out of date: {difference}");
        }
        web_fonts.start();
        self.instances.clear();
        if changes.shows(styles.map()) || before.is_none_or(|before| before.fonts != basis.fonts) {
            self.looks.set(self.looks.get() + 1);
            let is_drawing = before.is_some_and(|before| {
                let nodes = document.animated_since(before.animated).unwrap_or_default();
                let is_inside = |node: &NodeId| {
                    let outer = outermost(&document, *node);
                    outer != *node && document.element(outer).is_some_and(|element| element.name == "svg")
                };
                Basis { animated: basis.animated, ..before } == basis
                    && !nodes.is_empty()
                    && nodes.iter().all(is_inside)
            });
            if !is_drawing {
                self.boxes.set(self.looks.get());
            }
        }
        self.looks.get()
    }

    pub fn style_of(&self, node: NodeId) -> Option<Rc<ComputedStyle>> {
        self.update_styles();
        self.styles.borrow().map().get(&node).cloned()
    }

    /// The last frame with other drawings in its SVG elements, if nothing else
    /// is different.
    fn redrawn(&self, old: Rc<Frame>, looks: u64) -> Option<Rc<Frame>> {
        let document = &*self.document.borrow();
        let nodes = document.animated_since(old.animated)?;
        // What others can refer to may show in any of them.
        let mut own = Some(Vec::new());
        for node in nodes {
            let outer = outermost(document, node);
            let mut next = Some(node);
            while let Some(node) = next.filter(|node| *node != outer) {
                let element = document.element(node)?;
                // Boxes of the page can use these too.
                if matches!(element.name.as_str(), "filter" | "mask" | "clipPath") {
                    return None;
                }
                if element.attr("id").is_some() {
                    own = None;
                }
                next = document.parent(node);
            }
            own.iter_mut().for_each(|own| own.push(outer));
        }
        let mut frame = Rc::try_unwrap(old).ok()?;
        (frame.looks, frame.animated) = (looks, document.animation_version());
        let is_done = self.with_scene(document, |scene, _| frame.painting.redraw(scene, own.as_deref()));
        is_done.then(|| Rc::new(frame))
    }

    /// Moves what is animated in pictures.
    pub fn advance_pictures(&self) {
        for child in self.children() {
            child.advance_pictures();
        }
        let due = self.images.borrow_mut().advance();
        if let Some(due) = due {
            self.wake_at(due);
        }
    }

    pub fn frame(&self) -> Rc<Frame> {
        let looks = self.update_styles();
        let (generation, moves) = {
            let images = self.images.borrow();
            (images.generation, images.moves)
        };
        let focused = self.document.borrow().interaction().focused;
        if let Some(frame) = &*self.frame.borrow()
            && frame.looks == looks
            && frame.images == generation
            && frame.moves == moves
            && frame.focused == focused
        {
            return frame.clone();
        }
        let old = self.frame.take().filter(|old| {
            old.boxes == self.boxes.get() && old.images == generation && old.focused == focused
        });
        let viewport = self.current_viewport();
        if let Some(old) = old {
            let new = if old.moves == moves {
                self.redrawn(old, looks)
            } else if old.looks == looks
                && let Ok(old) = Rc::try_unwrap(old)
            {
                // Pictures that move keep their size.
                self.images.borrow_mut().forget_shown();
                let document = &*self.document.borrow();
                let painting = self.with_scene(document, |scene, find| {
                    paint::paint(document, &old.tree, viewport, find, &self.fonts, scene)
                });
                Some(Rc::new(Frame { moves, painting, ..old }))
            } else {
                None
            };
            if let Some(frame) = new {
                *self.frame.borrow_mut() = Some(frame.clone());
                return frame;
            }
        }
        self.images.borrow_mut().forget_shown();
        let document = &*self.document.borrow();
        self.web_fonts.borrow().activate();
        let (tree, painting) = self.with_scene(document, |scene, find| {
            let sizes = |picture: Picture| find(picture).as_ref().map(Image::natural_size);
            let (styles, counters) = (self.styles.borrow(), self.counter_styles.borrow());
            let tree = layout(document, self.root, styles.map(), &counters, viewport, &*self.fonts, &sizes);
            let painting = paint::paint(document, &tree, viewport, find, &self.fonts, scene);
            (tree, painting)
        });
        self.web_fonts.borrow_mut().start();
        let places = OnceCell::new();
        let frame = Rc::new(Frame {
            looks,
            boxes: self.boxes.get(),
            animated: document.animation_version(),
            images: generation,
            moves,
            focused,
            tree,
            painting,
            places,
        });
        *self.frame.borrow_mut() = Some(frame.clone());
        frame
    }

    /// Calls `run` with what SVG elements need to know, and with a way to find
    /// pictures.
    pub fn with_scene<T>(&self, document: &Document, run: impl FnOnce(&Scene, paint::Pictures) -> T) -> T {
        self.with_styles(document, None, run)
    }

    /// `detached` are the styles of elements outside of the page.
    pub fn with_styles<T>(
        &self,
        document: &Document,
        detached: Option<&StyleMap>,
        run: impl FnOnce(&Scene, paint::Pictures) -> T,
    ) -> T {
        let base = loader::base(document, self.root, self.url.borrow().as_ref());
        let mut images = self.images.borrow_mut();
        let pictures = Pictures::new(document, &mut images, |images, address, element| {
            let url = loader::resolve(base.as_ref(), address)?;
            let source = element.map_or_else(|| url.clone().into(), |e| PictureSource::of(e, url.clone()));
            match images.get(&source) {
                Status::Loaded(image, _) => Some(image),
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
        let styles = self.styles.borrow();
        let host = Surroundings {
            document,
            styles: &styles,
            instances: &self.instances,
            fonts: &self.fonts,
            pictures: &find,
            foreign: Foreign::default(),
        };
        run(&Scene::new(document, detached.unwrap_or(styles.map()), &self.fonts, &host), &find)
    }

    /// The topmost element at a point of the viewport that has a box there.
    pub fn hit(&self, x: f32, y: f32) -> Option<NodeId> {
        let frame = self.frame();
        let document = self.document.borrow();
        frame.painting.hits.find([x, y], self.scroll.get(), |node, point| {
            if document.is_inert(node) {
                return None;
            }
            if document.element(node).is_none_or(|e| e.name != "svg" || e.namespace != Namespace::Svg) {
                return Some(node);
            }
            let fragment = geometry::find(frame.tree.root.as_ref()?, node)?;
            let inside = match &fragment.content {
                FragmentContent::Replaced { area, .. } => {
                    let area = [area.x, area.y, area.width, area.height];
                    self.with_scene(&document, |scene, _| {
                        spook_svg::hit(scene, node, area, spook_svg::IDENTITY, point)
                    })
                }
                _ => None,
            };
            let is_hit = fragment.style.pointer_events != PointerEvents::None;
            inside.or(is_hit.then_some(node))
        })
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
        let cursor = self.style_of(node).map_or(MouseCursor::Auto, |style| style.cursor);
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
        let limit = (self.frame().tree.height - self.current_viewport().height).max(0.0);
        let position = position.clamp(0.0, limit);
        self.scroll.replace(position) != position
    }

    /// Scrolls to the element that an address names. Returns whether there is one.
    pub fn show_fragment(&self, name: &str) -> bool {
        let find = |name: &str| {
            let document = self.document.borrow();
            document.descendants(self.root).find(|n| {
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

/// Whether to compare all that is kept between changes to what comes out from
/// nothing, which is slow but finds mistakes: `SPOOK_CHECK=1`.
fn is_checking() -> bool {
    static CHECKS: OnceLock<bool> = OnceLock::new();
    *CHECKS.get_or_init(|| std::env::var_os("SPOOK_CHECK").is_some())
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

/// Loads for the workers of a page.
struct Background {
    network: Network,
    signal: Arc<Signal>,
}

impl Loader for Background {
    fn load(&self, request: Request, done: Box<dyn FnOnce(Result<Response, String>) + Send>) {
        let loading = self.network.load(request, |result| done(result.map_err(|error| error.to_string())));
        // A worker that is gone does not listen.
        if let Some(loading) = loading {
            loading.detach();
        }
    }

    fn wake(&self) {
        self.signal.wake();
    }
}

impl View {
    pub fn clear_as_asked(&self) {
        self.session.clear_as_asked();
    }

    /// Lets other pages reach the scripts of this one.
    pub fn share_post(&self, post: &Arc<Post>) {
        let mut posts = self.session.posts.borrow_mut();
        posts.retain(|post| post.strong_count() > 0);
        posts.push(Arc::downgrade(post));
        self.tabs.set_post(Some(post.clone()));
    }
}

impl Embedder for View {
    fn loader(&self) -> Arc<dyn Loader> {
        Arc::new(Background { network: self.network.clone(), signal: self.signal.clone() })
    }

    fn console(&self, level: &str, message: &str) {
        let mut messages = self.messages.borrow_mut();
        if messages.len() < MAX_MESSAGES {
            messages.push(Message { level: level.to_owned(), text: message.to_owned() });
        }
    }

    fn request(&self, id: u64, request: Request) {
        let (sender, signal) = (self.sender.clone(), self.signal.clone());
        let loading = self.network.load(request, move |result| {
            if sender.send((id, result.map_err(|error| error.to_string()))).is_ok() {
                signal.wake();
            }
        });
        if let Some(loading) = loading {
            self.requests.borrow_mut().insert(id, loading);
        }
    }

    fn preload(&self, request: Request) {
        self.network.start_early(request);
    }

    fn preload_state(&self, request: &Request) -> Option<bool> {
        self.network.early_state(request)
    }

    fn prefetch(&self, request: Request) {
        self.prefetched.borrow_mut().add(request, &self.network);
    }

    fn connect(&self, url: &Url, how: Connect) {
        self.network.connect(url, Some(&self.network.place), how);
    }

    fn request_now(&self, request: Request, limit: Duration) -> Result<Response, String> {
        let (network, (sender, answer)) = (self.network.clone(), channel());
        let done = move |result: Result<_, spook_net::Error>| {
            _ = sender.send(result.map_err(|error| error.to_string()));
        };
        let _loading = network.load(request, done);
        answer.recv_timeout(limit).map_err(|error| error.to_string())?
    }

    fn cancel(&self, id: u64) {
        self.requests.borrow_mut().remove(&id);
    }

    fn open_view(
        self: Rc<Self>,
        document: NodeId,
        url: &Url,
        encoding: Encoding,
        container: Option<NodeId>,
        place: Place,
        policies: Arc<Policies>,
    ) -> Rc<dyn Embedder> {
        let setup = Setup {
            tabs: self.tabs.clone(),
            fonts: self.fonts.clone(),
            session: self.session.clone(),
            storage: self.storage.clone(),
            signal: self.signal.clone(),
            viewport: self.viewport.get(),
            scale: self.scale.get(),
            encoding,
        };
        let network = self.network.with(policies).at(place);
        let mut view =
            Self::of(setup, self.document.clone(), document, Vec::new(), Some(url.clone()), network);
        view.around = container.map(|node| (Rc::downgrade(&self), node));
        view.is_parsing.set(true);
        let view = Rc::new(view);
        let mut children = self.children.borrow_mut();
        children.retain(|(node, view)| view.strong_count() > 0 && (node.is_none() || *node != container));
        children.push((container, Rc::downgrade(&view)));
        view
    }

    fn region(&self) -> Region {
        self.session.region.borrow().clone()
    }

    fn own_tab(&self) -> Option<Arc<Tab>> {
        self.tabs.own()
    }

    fn known_tabs(&self) -> (Option<Arc<Tab>>, Vec<Arc<Tab>>) {
        self.tabs.known()
    }

    fn open_tab(&self, new: NewTab) {
        self.tabs.open(new);
        self.signal.wake();
    }

    fn opens_windows(&self) -> bool {
        self.opens_windows.get()
    }

    fn use_blobs(&self, blobs: BlobLoader) {
        self.network.use_blobs(blobs);
    }

    fn navigate(&self, navigation: Navigation) {
        if let Navigation::SameDocument { url, replace, .. } = &navigation {
            self.set_url(url.clone());
            if self.around.is_some() {
                self.show_fragment(url.fragment().unwrap_or(""));
                return;
            }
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
        let height = f64::from(self.current_viewport().height);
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
        self.sheets.borrow().is_pending(|| self.current_viewport())
    }

    fn sheet_state(&self, node: NodeId) -> Option<bool> {
        self.update_sheets();
        self.sheets.borrow().state(node)
    }

    fn font_faces(&self) -> Vec<Rc<FontFace>> {
        self.update_sheets();
        let engine = self.sheets.borrow_mut().engine(self.root);
        engine.font_faces(self.current_viewport()).cloned().collect()
    }

    fn add_fonts(&self, faces: Vec<Rc<FontFace>>) {
        self.web_fonts.borrow_mut().add(faces);
    }

    fn change_font(&self, old: &Rc<FontFace>, new: &Rc<FontFace>) {
        self.web_fonts.borrow_mut().change(old, new);
    }

    fn load_font(&self, face: &Rc<FontFace>, data: Option<Vec<u8>>) {
        self.web_fonts.borrow_mut().load(face, data);
    }

    fn font_state(&self, face: &Rc<FontFace>) -> FontState {
        self.web_fonts.borrow_mut().state(face)
    }

    fn is_loading_fonts(&self) -> bool {
        self.web_fonts.borrow().is_pending()
    }

    fn has_fonts_for_text(&self) -> bool {
        self.frame();
        !self.web_fonts.borrow().is_pending()
    }

    fn sheet(&self, node: NodeId) -> Option<Rc<ScriptSheet>> {
        self.update_sheets();
        self.sheets.borrow_mut().script(node)
    }

    fn sheets(&self, root: NodeId) -> Vec<NodeId> {
        self.update_sheets();
        self.sheets.borrow().nodes(Some(root).filter(|root| *root != self.root))
    }

    fn rules_changed(&self, sheet: &Rc<ScriptSheet>) {
        self.sheets.borrow_mut().rules_changed(sheet);
    }

    fn adopt_sheets(&self, root: NodeId, sheets: Vec<Rc<ScriptSheet>>) {
        self.sheets.borrow_mut().adopt(root, sheets);
    }

    fn viewport(&self) -> [f64; 2] {
        let Viewport { width, height } = self.current_viewport();
        [width.into(), height.into()]
    }

    fn device_pixel_ratio(&self) -> f64 {
        self.scale.get().into()
    }

    fn boxes(&self, node: NodeId) -> Vec<Rect> {
        let scroll = f64::from(self.scroll.get());
        let frame = self.frame();
        let Some(boxes) = frame.places().get(&node) else {
            let document = self.document.borrow();
            let is_svg = document.element(node).is_some_and(|e| e.namespace == Namespace::Svg);
            drop(document);
            return if is_svg { self.svg_box(node).into_iter().collect() } else { Vec::new() };
        };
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

    fn svg_unit(&self, node: Option<NodeId>, unit: &str, side: Side) -> f64 {
        self.unit(node, unit, side).into()
    }

    fn svg_bounds(&self, node: NodeId, strokes: bool) -> Rect {
        let bounds = self.ask(node, |scene, placed| scene.script_bounds(node, placed.view, strokes));
        svg_queries::rect(bounds.unwrap_or_default())
    }

    fn svg_matrix(&self, node: NodeId, to_page: bool) -> [f64; 6] {
        self.svg_matrix_of(node, to_page).map(f64::from)
    }

    fn svg_outline(&self, node: NodeId) -> Vec<OutlineCommand> {
        self.ask(node, |scene, placed| scene.outline(node, placed.view)).unwrap_or_default()
    }

    fn svg_contains(&self, node: NodeId, point: [f64; 2], on_line: bool) -> bool {
        let point = point.map(|n| n as f32);
        self.ask(node, |scene, placed| scene.contains(node, placed, point, on_line)).unwrap_or(false)
    }

    fn svg_letters(&self, node: NodeId) -> Vec<Option<SvgLetter>> {
        let letters = self.ask(node, |scene, placed| scene.letters(node, placed.view)).unwrap_or_default();
        letters.into_iter().map(|letter| letter.map(svg_queries::letter)).collect()
    }

    fn svg_touching(&self, svg: NodeId, area: Rect, enclosed: bool) -> Vec<NodeId> {
        let area = [area.x, area.y, area.width, area.height].map(|n| n as f32);
        self.ask(svg, |scene, placed| scene.touching(svg, placed.content(scene), area, enclosed))
            .unwrap_or_default()
    }

    fn page_size(&self) -> [f64; 2] {
        [self.current_viewport().width.into(), self.frame().tree.height.into()]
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
            document.children(self.root).find(|n| document.element(*n).is_some())
        })
    }

    fn target_at(&self, x: f64, y: f64) -> Option<NodeId> {
        let inside = self.element_at(x, y)?;
        let Some(child) = self.child(inside) else { return Some(inside) };
        let Some([left, top, ..]) = self.content_area(inside) else { return Some(inside) };
        child.target_at(x - f64::from(left), y - f64::from(top)).or(Some(inside))
    }

    fn computed_value(&self, node: NodeId, pseudo: Option<&str>, property: &str) -> Option<String> {
        let style = &self.style_of(node)?;
        if let Some(sides) = side_names(property).filter(|sides| sides.len() == 2) {
            let values: Option<_> =
                sides.iter().map(|side| self.computed_value(node, pseudo, side)).collect();
            return values.map(join_sides);
        }
        let property = &*style.placed_name(property);
        if let Some(pseudo) = pseudo {
            let parts = style.parts.as_ref();
            let part = match pseudo.trim_start_matches(':') {
                "before" => parts.and_then(|p| p.before.clone()),
                "after" => parts.and_then(|p| p.after.clone()),
                "marker" => parts.and_then(|p| p.marker.clone()),
                "backdrop" => parts.and_then(|p| p.backdrop.clone()),
                "first-letter" => parts.and_then(|p| p.first_letter.clone()),
                _ => None,
            };
            let part = part.unwrap_or_else(|| Rc::new(ComputedStyle::inheriting(style)));
            return part.value_text(property);
        }
        self.used_value(node, style, property).or_else(|| style.value_text(property))
    }

    fn unanimated_value(&self, node: NodeId, property: &str, value: Option<&str>) -> Option<String> {
        self.update_styles();
        let document = self.document.borrow();
        let units = |font: &_, unit| self.fonts.unit(font, unit);
        let value = value.map(|value| (property, value));
        self.styles.borrow().unanimated(&document, node, value, &units)?.value_text(property)
    }

    fn custom_properties(&self, node: NodeId) -> Vec<String> {
        self.style_of(node).map(|style| style.custom_names()).unwrap_or_default()
    }

    fn matches_media(&self, query: &str) -> bool {
        media_matches(query, self.current_viewport())
    }

    fn picture(&self, source: &PictureSource) -> PictureState {
        self.picture_for(source, Cause::default())
    }

    fn picture_for(&self, source: &PictureSource, cause: Cause) -> PictureState {
        match self.images.borrow_mut().get_for(source, cause) {
            Status::Loading => PictureState::Loading,
            Status::Failed => PictureState::Failed,
            Status::Loaded(image, _) => {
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

    fn pixels(&self, source: &PictureSource) -> Option<(surface::Picture, bool)> {
        match self.images.borrow_mut().get(source) {
            Status::Loaded(Image::Bitmap(bitmap), is_shared) => {
                Some((surface::Picture::of(&bitmap), is_shared))
            }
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

    fn surface_resized(&self) {
        self.frame.take();
        self.surface_changed();
    }

    fn surface_changed(&self) {
        self.drawings.set(self.drawings.get() + 1);
    }

    fn place(&self) -> Place {
        self.network.place.clone()
    }

    fn cookies(&self) -> Arc<Cookies> {
        self.session.client.cookies.clone()
    }

    fn databases(&self) -> Arc<Databases> {
        self.session.databases.clone()
    }

    fn local_storage(&self, key: &str) -> Rc<StorageArea> {
        self.session.storage(key)
    }

    fn session_storage(&self) -> Rc<SessionAreas> {
        self.storage.clone()
    }

    fn posts(&self) -> Vec<Arc<Post>> {
        self.session.posts.borrow().iter().filter_map(Weak::upgrade).collect()
    }

    fn history_length(&self) -> usize {
        self.history.get().0
    }
}
