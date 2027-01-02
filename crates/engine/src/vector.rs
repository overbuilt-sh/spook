//! What SVG elements need from the page around them, and SVG documents that
//! are pictures.

use crate::backgrounds;
use crate::deck::Decks;
use crate::images::{Image, source};
use crate::onlookers::Onlookers;
use crate::paint::{self, Pictures};
use crate::scroll::Tree;
use crate::sheets;
use crate::web_fonts::OwnFonts;
use spook_css::background::Layer;
use spook_css::link;
use spook_css::{
    ComputedStyle, CounterStyles, PictureMotion, StyleEngine, StyleInput, StyleMap, Styles, Viewport,
};
use spook_dom::{Attribute, Document, NodeId};
use spook_graphics::{DisplayItem, DisplayList, Rasterizer, surface};
use spook_layout::{Input, Natural, Picture, Rect, Sources, layout, svg_size};
use spook_net::Url;
use spook_svg::smil::{Around, Next, Timeline};
use spook_svg::{
    Area, Fragment, Highlights, Host, IDENTITY, Matrix, Scene, Side, fit, invert, multiply, view_box,
};
use spook_text::{Fonts, OutlineCommand, TextShaper};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

/// The styles of what `<use>` elements show. Each is as if it was a child of
/// the element.
#[derive(Default)]
pub struct Instances {
    /// By the `<use>` element, what it refers to and the address of its style,
    /// which has to exist for as long.
    known: RefCell<HashMap<(NodeId, NodeId, *const ComputedStyle), Instance>>,
    /// What the boxes in `<foreignObject>` elements look like, by the address of
    /// their styles and by their size.
    boxes: RefCell<HashMap<BoxesKey, Rc<[DisplayItem]>>>,
    /// Those that are being drawn. With `<use>` they could be in themselves.
    open: RefCell<Vec<NodeId>>,
}

type Instance = (Rc<ComputedStyle>, Rc<StyleMap>);
type BoxesKey = (NodeId, *const StyleMap, [u32; 2]);

/// More are thrown away.
const MAX_INSTANCES: usize = 10_000;

impl Instances {
    /// To be called when any style may be another one.
    pub fn clear(&self) {
        self.known.borrow_mut().clear();
        self.boxes.borrow_mut().clear();
    }

    fn get(
        &self,
        scene: &Surroundings,
        user: NodeId,
        target: NodeId,
        parent: &Rc<ComputedStyle>,
    ) -> Rc<StyleMap> {
        let key = (user, target, Rc::as_ptr(parent));
        if let Some((_, styles)) = self.known.borrow().get(&key) {
            return styles.clone();
        }
        let document = scene.document;
        let units = |font: &_, unit| scene.fonts.unit(font, unit);
        let styles = scene.styles.instance(document, target, parent, &units);
        let styles = Rc::new(styles);
        let mut known = self.known.borrow_mut();
        if known.len() >= MAX_INSTANCES {
            known.clear();
            self.boxes.borrow_mut().clear();
        }
        known.insert(key, (parent.clone(), styles.clone()));
        styles
    }
}

/// The page around SVG elements.
pub struct Surroundings<'a> {
    pub document: &'a Document,
    pub styles: &'a Styles,
    pub instances: &'a Instances,
    pub fonts: &'a Fonts,
    pub pictures: Pictures<'a>,
    pub kind: Kind,
    pub highlights: Option<Rc<Highlights>>,
    /// That of the document, without a fragment.
    pub address: Option<&'a str>,
    /// What it says after that.
    pub fragment: Option<&'a str>,
}

/// What kind of document SVG elements are in.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The boxes in `<foreignObject>` elements are part of its layout.
    Page,
    /// Nothing in it changes by itself.
    Picture,
    /// One that others show parts of, with pictures that can still load.
    Lent,
}

impl Host for Surroundings<'_> {
    fn instance(&self, user: NodeId, target: NodeId, parent: &Rc<ComputedStyle>) -> Rc<StyleMap> {
        self.instances.get(self, user, target, parent)
    }

    fn window(&self) -> [f32; 2] {
        self.styles.window()
    }

    fn highlights(&self) -> Option<&Highlights> {
        self.highlights.as_deref()
    }

    fn picture_size(&self, node: NodeId) -> Option<[f32; 2]> {
        let Natural { width, height, ratio } = (self.pictures)(Picture::Element(node))?.natural_size();
        let ratio = ratio.unwrap_or(2.0);
        Some(match (width, height) {
            (Some(width), Some(height)) => [width, height],
            (Some(width), None) => [width, width / ratio],
            (None, Some(height)) => [height * ratio, height],
            (None, None) => [300.0, 300.0 / ratio],
        })
    }

    fn picture_fills(&self, node: NodeId) -> [bool; 2] {
        let natural = (self.pictures)(Picture::Element(node)).map(|image| image.natural_size());
        natural
            .filter(|natural| natural.ratio.is_none())
            .map_or([false; 2], |Natural { width, height, .. }| [width.is_none(), height.is_none()])
    }

    fn draw_picture(&self, node: NodeId, area: Area, is_sharp: bool, out: &mut Vec<DisplayItem>) {
        let motion =
            self.styles.map().get(&node).map_or(PictureMotion::Running, |style| style.picture_motion());
        match (self.pictures)(Picture::Element(node)).map(|image| image.played((Some(node), false), motion)) {
            // The element has its own say in how they fit.
            Some(Image::Vector(vector)) => vector.draw_as(area, Some("none"), out),
            Some(image) => image.draw(area, is_sharp, out),
            None => {}
        }
    }

    fn draw_layer(&self, layer: &Layer, origin: Area, clip: Area, out: &mut Vec<DisplayItem>) -> bool {
        let [origin, clip] = [origin, clip].map(|[x, y, width, height]| Rect { x, y, width, height });
        backgrounds::mask_layer(layer, &ComputedStyle::default(), [origin, clip], self.pictures, out);
        match layer.image {
            spook_css::image::Image::Url(address) => {
                (self.pictures)(Picture::Shared(address, true)).is_some()
            }
            _ => true,
        }
    }

    fn adds_boxes(&self, styles: &StyleMap) -> bool {
        self.kind == Kind::Page && std::ptr::eq(styles, self.styles.map())
    }

    fn draw_boxes(&self, scene: &Scene, node: NodeId, size: [f32; 2], out: &mut Vec<DisplayItem>) {
        let key = (node, std::ptr::from_ref(scene.styles), size.map(f32::to_bits));
        if let Some(known) = self.instances.boxes.borrow().get(&key) {
            out.extend_from_slice(known);
            return;
        }
        if self.instances.open.borrow().contains(&node) {
            return;
        }
        self.instances.open.borrow_mut().push(node);
        let items = self.boxes(scene, node, size);
        self.instances.open.borrow_mut().pop();
        out.extend_from_slice(&items);
        if self.kind == Kind::Picture {
            self.instances.boxes.borrow_mut().insert(key, items);
        }
    }

    fn is_own(&self, address: &str) -> bool {
        self.address == Some(address)
    }

    fn asked_view(&self, svg: NodeId) -> Option<Fragment> {
        let fragment = self.fragment.filter(|fragment| !fragment.is_empty())?;
        // That of a frame is in a tree of its own.
        let root = self.document.owner(svg);
        let is_whole = self.document.parent(svg) == Some(root);
        is_whole.then(|| Fragment::parse(fragment, self.document, root))
    }

    fn picture_changes(&self, node: NodeId) -> bool {
        (self.pictures)(Picture::Element(node)).is_some_and(|image| image.changes())
    }

    fn external(&self, address: &str, is_attribute: bool, run: &mut dyn FnMut(&Scene, NodeId)) -> bool {
        let (address, fragment) = match address.split_once('#') {
            Some((address, fragment)) => (address, Some(fragment)),
            None => (address, None),
        };
        match (self.pictures)(Picture::Document(address.trim(), is_attribute)) {
            Some(Image::Vector(vector)) => vector.lend(fragment, self.pictures, run) && !vector.is_animated(),
            _ => true,
        }
    }
}

impl Surroundings<'_> {
    /// Lays out what is in a `<foreignObject>` and draws it.
    fn boxes(&self, scene: &Scene, node: NodeId, [width, height]: [f32; 2]) -> Rc<[DisplayItem]> {
        let viewport = Viewport::screen(width, height);
        let sources = Sources {
            shaper: self.fonts,
            pictures: &|picture| (self.pictures)(picture).as_ref().map(Image::natural_size),
            foreign: &|node, size| scene.foreign(node, size),
            draw: &|picture| backgrounds::opacity(picture, self.pictures, self.fonts),
        };
        let counters = CounterStyles::default();
        let tree = layout(&Input {
            scrolls: None,
            document: self.document,
            root: node,
            styles: scene.styles,
            counter_styles: &counters,
            viewport,
            sources,
        });
        let movers = Tree::new(self.document, &tree, viewport);
        let decks = Decks::default();
        let source = paint::Source {
            decks: &decks,
            tree: &tree,
            movers: &movers,
            finds: None,
            selected: None,
            turning: None,
            paper: None,
            loaded: Default::default(),
            old: None,
            touched: None,
        };
        let painting = paint::paint(self.document, source, viewport, self.pictures, self.fonts, scene);
        let items = painting.list.items.iter().filter_map(|item| match item {
            // There are no documents in pictures, and no window either.
            DisplayItem::Embedded(..) => None,
            DisplayItem::PushFixed => Some(DisplayItem::PushTransform(IDENTITY)),
            item => Some(item.clone()),
        });
        items.collect()
    }
}

/// An SVG document that is shown as a picture. It has no scripts, and nothing
/// is loaded for it.
pub struct Vector {
    document: RefCell<Document>,
    root: NodeId,
    url: Option<Url>,
    /// Whether another document draws some of it right now.
    is_lent: Cell<bool>,
    /// What moves in it, if anything does, and when it started.
    timeline: Option<(RefCell<Timeline>, Instant)>,
    pub onlookers: Onlookers,
    engine: Rc<StyleEngine>,
    fonts: Rc<OwnFonts>,
    /// What its address says about how to show it.
    fragment: Fragment,
    /// The pictures in it, by address.
    pictures: HashMap<String, Image>,
    /// Those that style sheets have in them.
    data: RefCell<HashMap<String, Option<Image>>>,
    /// What was drawn into canvases last.
    drawn: RefCell<Vec<surface::Picture>>,
    /// The same with other values from the page, by what those are.
    varied: RefCell<Vec<(Passed, Rc<Vector>)>>,
    /// By the size that media queries see.
    styled: RefCell<Vec<Styled>>,
}

/// Names and values from the page:
/// <https://drafts.csswg.org/css-link-params/>
type Passed = Vec<(Rc<str>, String)>;

struct Styled {
    size: [f32; 2],
    styles: Styles,
    instances: Instances,
}

impl Vector {
    pub fn new(
        mut document: Document,
        root: NodeId,
        url: Option<Url>,
        fragment: &str,
        fonts: Rc<Fonts>,
        pictures: HashMap<String, Image>,
    ) -> Self {
        let fragment = Fragment::parse(fragment, &document, document.root());
        document.set_target(document.root(), fragment.target);
        if let Some(element) = document.element_mut(root) {
            let mut set =
                |name: &str, value: String| match element.attributes.iter_mut().find(|a| a.name == name) {
                    Some(attribute) => attribute.value = value,
                    None => element.attributes.push(Attribute::new(name, value)),
                };
            if let Some(ratio) = &fragment.ratio {
                set("preserveAspectRatio", ratio.clone());
            }
            if let Some(view) = &fragment.view_box {
                set("viewBox", view.clone());
            }
        }
        let engine = Rc::new(StyleEngine::new(sheets::inline(&document)));
        let fonts = OwnFonts::new(fonts, &engine, Viewport::screen(300.0, 150.0));
        Self::with(document, root, url, engine, fragment, (fonts.into(), pictures), Instant::now())
    }

    /// The same document with values from the page, and whether that is new.
    pub fn vary(&self, passed: &[(Rc<str>, String)]) -> (Rc<Self>, bool) {
        const MAX_KEPT: usize = 16;
        let mut varied = self.varied.borrow_mut();
        if let Some((_, known)) = varied.iter().find(|(known, _)| known == passed) {
            return (known.clone(), false);
        }
        let mut document = self.document.borrow().copy();
        if let Some(element) = document.element_mut(self.root) {
            for (name, value) in passed {
                let name = match &**name {
                    // Its own style comes first.
                    "color" if element.attributes.iter().any(|a| a.name == "color") => continue,
                    "color" => "color".to_owned(),
                    name => format!("env({name}"),
                };
                element.attributes.retain(|attribute| attribute.name != name);
                element.attributes.push(Attribute::new(name, value));
            }
        }
        let start = self.timeline.as_ref().map_or_else(Instant::now, |(_, start)| *start);
        let new = Rc::new(Self::with(
            document,
            self.root,
            self.url.clone(),
            self.engine.clone(),
            self.fragment.clone(),
            (self.fonts.clone(), self.pictures.clone()),
            start,
        ));
        if varied.len() >= MAX_KEPT {
            varied.remove(0);
        }
        varied.push((passed.to_vec(), new.clone()));
        (new, true)
    }

    fn with(
        document: Document,
        root: NodeId,
        url: Option<Url>,
        engine: Rc<StyleEngine>,
        fragment: Fragment,
        (fonts, pictures): (Rc<OwnFonts>, HashMap<String, Image>),
        start: Instant,
    ) -> Self {
        let timeline = document.has_animations().then(|| (RefCell::new(Timeline::new(root)), start));
        let styled = RefCell::default();
        let new = Self {
            document: document.into(),
            root,
            url,
            is_lent: Cell::new(false),
            timeline,
            onlookers: Onlookers::default(),
            engine,
            fonts,
            fragment,
            pictures,
            data: RefCell::default(),
            drawn: RefCell::default(),
            varied: RefCell::default(),
            styled,
        };
        new.advance();
        new
    }

    pub fn is_animated(&self) -> bool {
        self.timeline.is_some()
    }

    /// Moves what is animated. Returns whether that changed anything, and when
    /// to do it again.
    pub fn advance(&self) -> (bool, Next) {
        let Some((timeline, start)) = &self.timeline else { return (false, Next::Never) };
        let mut timeline = timeline.borrow_mut();
        let time = start.elapsed().as_secs_f64() + self.fragment.time;
        // The end is not part of the range, so what is there just before it stays:
        // <https://www.w3.org/TR/media-frags/#naming-time>
        let last = self.fragment.end.map(|end| (end - 0.001).max(self.fragment.time));
        let is_over = last.is_some_and(|last| time >= last);
        let time = last.map_or(time, |last| time.min(last));
        timeline.advance(&self.document.borrow(), time, false);
        let before = self.document.borrow().animation_version();
        if self.styled.borrow().is_empty() {
            let natural = self.natural_size();
            self.style([natural.width.unwrap_or(300.0), natural.height.unwrap_or(150.0)]);
        }
        timeline.show(&self.document, self);
        let document = self.document.borrow();
        let is_new = document.animation_version() != before;
        if is_new {
            // There is only one of these, as changes are only told once.
            for Styled { size, styles, instances } in &mut *self.styled.borrow_mut() {
                self.update(&document, *size, styles);
                instances.clear();
            }
            self.drawn.borrow_mut().clear();
        }
        (is_new, if is_over { Next::Never } else { timeline.next() })
    }

    /// Computes styles for a size, if they are not known. Returns their place.
    fn style(&self, size: [f32; 2]) -> usize {
        let mut all = self.styled.borrow_mut();
        all.iter().position(|styled| styled.size == size).unwrap_or_else(|| {
            let max = if self.timeline.is_some() { 1 } else { 4 };
            if all.len() >= max {
                all.remove(0);
            }
            let mut styles = Styles::of_picture();
            self.update(&self.document.borrow(), size, &mut styles);
            all.push(Styled { size, styles, instances: Instances::default() });
            all.len() - 1
        })
    }

    fn update(&self, document: &Document, [width, height]: [f32; 2], styles: &mut Styles) {
        let input = StyleInput {
            engine: &self.engine,
            document,
            root: document.root(),
            container: None,
            viewport: Viewport::screen(width, height),
            units: &|font, unit| self.fonts.fonts.unit(font, unit),
            fonts: 0,
        };
        self.fonts.lend(|| styles.update(&input));
    }

    /// Calls `run` with what is needed to draw it with some of the styles.
    /// `outer` finds what it refers to, if it may do that.
    fn with_scene<T>(&self, styled: &Styled, outer: Option<Pictures>, run: impl FnOnce(&Scene) -> T) -> T {
        let document = &*self.document.borrow();
        let Styled { styles, instances, .. } = styled;
        let resolve = |address: &str| self.url.as_ref()?.join(link::split(address).0.trim()).ok();
        let pictures = |picture: Picture| match picture {
            Picture::Element(node) => {
                let address = source(document.element(node)?)?;
                let own = self.pictures.get(address).cloned();
                own.or_else(|| outer?(Picture::Address(resolve(address)?.as_str())))
            }
            Picture::Address(address) | Picture::Unturned(address) | Picture::Shared(address, _)
                if is_data(address) =>
            {
                let known = self.data.borrow().get(address).cloned();
                known.unwrap_or_else(|| {
                    let picture = Image::from_data(address, &self.fonts.fonts);
                    self.data.borrow_mut().insert(address.to_owned(), picture.clone());
                    picture
                })
            }
            Picture::Address(address) => outer?(Picture::Address(resolve(address)?.as_str())),
            Picture::Unturned(address) => outer?(Picture::Unturned(resolve(address)?.as_str())),
            Picture::Shared(address, turns) => outer?(Picture::Shared(resolve(address)?.as_str(), turns)),
            Picture::Document(address, _) => outer?(Picture::Document(resolve(address)?.as_str(), false)),
        };
        let kind = if outer.is_some() { Kind::Lent } else { Kind::Picture };
        let host = Surroundings {
            document,
            styles,
            instances,
            fonts: &self.fonts.fonts,
            pictures: &pictures,
            kind,
            highlights: None,
            address: None,
            fragment: None,
        };
        self.fonts.lend(|| run(&Scene::new(document, styles.map(), &self.fonts.fonts, &host)))
    }

    /// Calls `run` with an element for another document, or with the root. Returns
    /// whether that looks the same until something else has loaded.
    fn lend(&self, fragment: Option<&str>, outer: Pictures, run: &mut dyn FnMut(&Scene, NodeId)) -> bool {
        // Two documents can refer to each other.
        if self.is_lent.replace(true) {
            return true;
        }
        self.onlookers.add();
        let size = [300.0, 150.0];
        let mut index = self.style(size);
        let target = fragment.and_then(|id| {
            let styled = &self.styled.borrow()[index];
            // Few have rules for it, and all others can keep their styles.
            let target = |scene: &Scene| scene.target(self.root, &format!("#{id}"));
            styled.styles.uses_target().then(|| self.with_scene(styled, None, target))
        });
        let known = {
            let document = self.document.borrow();
            document.target(document.root())
        };
        if let Some(target) = target.filter(|target| known != *target) {
            let mut document = self.document.borrow_mut();
            let root = document.root();
            document.set_target(root, target);
            drop(document);
            self.styled.borrow_mut().clear();
            index = self.style(size);
        }
        let stays = self.with_scene(&self.styled.borrow()[index], Some(outer), |scene| {
            let node = match fragment {
                Some(id) => scene.target(self.root, &format!("#{id}")),
                None => Some(self.root),
            };
            if let Some(node) = node {
                run(scene, node);
            }
            // Nothing in there changes by itself, and nobody marks its text.
            scene.sources().is_some()
        });
        self.is_lent.set(false);
        stays
    }

    pub fn natural_size(&self) -> Natural {
        let size = self.document.borrow().element(self.root).map(svg_size).unwrap_or_default();
        // Many are off by a rounding error of the program that wrote them.
        let even = |n: f32| if (n - n.round()).abs() < 1e-3 { n.round() } else { n };
        Natural { width: size.width.map(even), height: size.height.map(even), ..size }
    }

    /// Its pixels when it is drawn this much larger than it is, and its size.
    pub fn pixels(&self, scale: &dyn Fn([f64; 2]) -> f64) -> Option<(surface::Picture, [f64; 2])> {
        const MAX_SIDE: f64 = 8192.0;
        const MAX_KEPT: usize = 8;
        let natural = self.natural_size();
        let ratio = natural.ratio.unwrap_or(2.0);
        let size = match (natural.width, natural.height) {
            (Some(width), Some(height)) => [width, height],
            (Some(width), None) => [width, width / ratio],
            (None, Some(height)) => [height * ratio, height],
            (None, None) => [(150.0 * ratio).min(300.0), (300.0 / ratio).min(150.0)],
        };
        let size = size.map(|side| f64::from(side.round()));
        if size.iter().any(|side| *side < 1.0) {
            return None;
        }
        let most = MAX_SIDE / size[0].max(size[1]);
        // Steps, so that growing slowly does not draw it anew every time.
        let scale = scale(size).max(0.01);
        let scale = if scale == 1.0 { 1.0 } else { (scale * 8.0).ceil() / 8.0 };
        let scale = if scale.is_finite() { scale.min(most) } else { 1.0 };
        let [width, height] = size.map(|side| (side * scale).round().max(1.0) as u32);
        let mut drawn = self.drawn.borrow_mut();
        if let Some(known) = drawn.iter().find(|picture| picture.size() == [width, height]) {
            return Some((known.clone(), size));
        }
        let mut list = DisplayList::default();
        self.draw([0.0, 0.0, size[0] as f32, size[1] as f32], &mut list.items);
        let [across, down] = [f64::from(width) / size[0], f64::from(height) / size[1]].map(|n| n as f32);
        list.items.insert(0, DisplayItem::PushTransform([across, 0.0, 0.0, down, 0.0, 0.0]));
        list.items.push(DisplayItem::Pop);
        list.finish();
        let bitmap = Rasterizer::new(self.fonts.fonts.glyphs()).picture(&list, width, height)?;
        let picture = surface::Picture::of(&bitmap);
        if drawn.len() >= MAX_KEPT {
            drawn.remove(0);
        }
        drawn.push(picture.clone());
        Some((picture, size))
    }

    /// The size that one without a `viewBox` is laid out for before it is made
    /// to fill its area, in the directions that its size is known for.
    fn own_size(&self, area: [f32; 2]) -> [f32; 2] {
        let document = self.document.borrow();
        let Some(element) = document.element(self.root).filter(|e| view_box(e).is_none()) else {
            return area;
        };
        let natural = self.natural_size();
        let side = |name: &str, natural: Option<f32>, area: f32| {
            let share = || element.attr(name)?.trim().strip_suffix('%')?.parse::<f32>().ok();
            let size = natural.or_else(|| share().map(|share| share / 100.0 * area));
            size.filter(|size| *size > 0.0 && size.is_finite()).unwrap_or(area)
        };
        [side("width", natural.width, area[0]), side("height", natural.height, area[1])]
    }

    /// The transform that makes part of the picture fill all of it, or that
    /// makes it fit in another way than it says.
    fn enlarged(&self, size: [f32; 2], ratio: Option<&str>) -> Option<Matrix> {
        let document = self.document.borrow();
        let element = document.element(self.root)?;
        let whole = [0.0, 0.0, size[0], size[1]];
        let own_ratio = element.shown_attr("preserveAspectRatio").unwrap_or("");
        let all = view_box(element);
        let usual = all.map_or(Some(IDENTITY), |all| invert(fit(own_ratio, all, whole)))?;
        let ratio = ratio.unwrap_or(own_ratio);
        if self.fragment.region.is_none() {
            return Some(multiply(usual, fit(ratio, all?, whole)));
        }
        let natural = self.natural_size();
        let part = self.fragment.part(all, natural.width.zip(natural.height).map(|(w, h)| [w, h]))?;
        Some(multiply(usual, fit(ratio, part, whole)))
    }

    /// Draws the whole picture into an area.
    pub fn draw(&self, area: Area, out: &mut Vec<DisplayItem>) {
        self.draw_as(area, None, out);
    }

    /// The same with another `preserveAspectRatio`.
    fn draw_as(&self, [x, y, width, height]: Area, ratio: Option<&str>, out: &mut Vec<DisplayItem>) {
        self.onlookers.add();
        if width <= 0.0 || height <= 0.0 {
            return;
        }
        let natural = self.natural_size();
        let size = natural.width.zip(natural.height).map_or([width, height], |(w, h)| [w, h]);
        let index = self.style(size);
        let all = self.styled.borrow();
        let styles = all[index].styles.map();
        let (rect, radii) = ([x, y, width, height], Default::default());
        out.push(DisplayItem::PushClip { rect, radii });
        let color = styles.get(&self.root).map(|style| style.background_color).filter(|c| c.a > 0);
        out.extend(color.map(|color| DisplayItem::Rect { rect, radii, color }));
        let size = [width, height];
        // Part of it is fitted instead.
        let [across, down] = if self.fragment.region.is_some() { size } else { self.own_size(size) };
        let outer = [width / across, 0.0, 0.0, height / down, x, y];
        let inner = self.fragment.transform.or_else(|| {
            let is_other = ratio.is_some() || self.fragment.region.is_some();
            is_other.then(|| self.enlarged([across, down], ratio)).flatten()
        });
        let inner = inner.unwrap_or(IDENTITY);
        let style = styles.get(&self.root);
        let filters = style.and_then(|style| Some((style.filters.as_ref()?, style.color)));
        let pushed = self.with_scene(&all[index], None, |scene| {
            let pushed = filters.map_or(0, |(filters, color)| {
                spook_svg::push_filters(scene, self.root, filters, color, (rect, false), out)
            });
            spook_svg::draw(scene, self.root, [0.0, 0.0, across, down], [outer, inner], out);
            pushed
        });
        out.extend((0..pushed).map(|_| DisplayItem::Pop));
        out.push(DisplayItem::Pop);
    }
}

fn is_data(address: &str) -> bool {
    address.trim_start().get(..5).is_some_and(|start| start.eq_ignore_ascii_case("data:"))
}

impl Around for Vector {
    fn unit(&self, node: NodeId, unit: &str, side: Side) -> f32 {
        let all = self.styled.borrow();
        let Some(styled) = all.last() else { return 0.0 };
        let document = self.document.borrow();
        let outer = document.element(self.root).and_then(view_box).map_or(styled.size, |b| [b[2], b[3]]);
        let size = styled.styles.map().get(&node).map_or(16.0, |style| style.font_size);
        match (unit, side) {
            ("%", Side::Width) => outer[0] / 100.0,
            ("%", Side::Height) => outer[1] / 100.0,
            ("%", Side::Both) => outer[0].hypot(outer[1]) / std::f32::consts::SQRT_2 / 100.0,
            ("vw", _) => styled.size[0] / 100.0,
            ("vh", _) => styled.size[1] / 100.0,
            ("ex" | "ch", _) => size / 2.0,
            _ => size,
        }
    }

    fn computed(&self, node: NodeId, property: &str, value: Option<&str>) -> Option<String> {
        let all = self.styled.borrow();
        let units = |font: &_, unit| self.fonts.fonts.unit(font, unit);
        let value = value.map(|value| (property, value));
        let document = self.document.borrow();
        all.last()?.styles.unanimated(&document, node, value, &units)?.value_text(property)
    }

    fn outline(&self, node: NodeId) -> Vec<OutlineCommand> {
        let all = self.styled.borrow();
        let Some(styled) = all.last() else { return Vec::new() };
        let area = [0.0, 0.0, styled.size[0], styled.size[1]];
        self.with_scene(styled, None, |scene| {
            scene.placed(node, area).map(|placed| scene.outline(node, placed.view)).unwrap_or_default()
        })
    }
}
