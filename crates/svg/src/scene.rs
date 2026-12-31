//! What drawing and measuring need to know about a document.

use crate::fragment::{Fragment, percent_decode};
use crate::matrix::{IDENTITY, Matrix, invert, multiply, scaling, translation};
use crate::measure::{Area, transform_area};
use spook_css::background::Layer;
use spook_css::link;
use spook_css::svg::{SvgProperty, leading_number, numbers};
use spook_css::{Color, ComputedStyle, Display, LineHeight, StyleMap};
use spook_dom::{Attribute, Document, Element, Namespace, NodeId};
use spook_graphics::DisplayItem;
use spook_text::{FontUnit, Fonts, TextShaper};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;

#[derive(Debug)]
pub struct Highlight {
    pub ranges: Vec<Range<u32>>,
    pub background: Color,
    pub ink: Option<Color>,
    pub selection: bool,
}

/// Highlight layers in paint order, with sorted, disjoint UTF-16 ranges
/// per text node. The user's selection comes after the named highlights.
pub type Highlights = HashMap<NodeId, Vec<Highlight>>;

/// What only the page around it knows.
pub trait Host {
    /// The styles of an element and those in it if they were children of the
    /// `<use>` element `user`.
    fn instance(&self, user: NodeId, target: NodeId, parent: &Rc<ComputedStyle>) -> Rc<StyleMap>;

    /// The size of the picture that an `<image>` shows, once it has loaded.
    fn picture_size(&self, node: NodeId) -> Option<[f32; 2]>;

    /// In which directions the picture has no size of its own and no shape that
    /// would give it one, so that it fills its area.
    fn picture_fills(&self, node: NodeId) -> [bool; 2];

    fn draw_picture(&self, node: NodeId, area: Area, is_sharp: bool, out: &mut Vec<DisplayItem>);

    /// Draws one layer of a mask, which is placed in `origin` and fills `clip`.
    /// Returns whether its picture is there.
    fn draw_layer(&self, layer: &Layer, origin: Area, clip: Area, out: &mut Vec<DisplayItem>) -> bool;

    /// Whether the boxes in a `<foreignObject>` with these styles come later, in
    /// place of a [`DisplayItem::Embedded`].
    fn adds_boxes(&self, styles: &StyleMap) -> bool;

    /// Draws the boxes in a `<foreignObject>` of a scene, whose corner is where
    /// coordinates start.
    fn draw_boxes(&self, scene: &Scene, node: NodeId, size: [f32; 2], out: &mut Vec<DisplayItem>);

    /// The size that units like `vw` are parts of.
    fn window(&self) -> [f32; 2];

    /// What is behind selected text.
    fn highlights(&self) -> Option<&Highlights> {
        None
    }

    /// Whether an address without its fragment is that of the document itself.
    fn is_own(&self, _address: &str) -> bool {
        false
    }

    /// What the address of the document says about how to show this `<svg>`.
    fn asked_view(&self, _svg: NodeId) -> Option<Fragment> {
        None
    }

    /// Calls `run` with an element of another document, once that has loaded.
    /// Without a fragment in the address, it is the root element. Addresses in
    /// attributes and in styles can mean something else.
    /// Returns whether that looks the same until something else has loaded.
    fn external(&self, address: &str, is_attribute: bool, run: &mut dyn FnMut(&Scene, NodeId)) -> bool;

    /// Whether the picture of an `<image>` may look different some time later.
    fn picture_changes(&self, node: NodeId) -> bool;
}

/// What the drawing of an `<svg>` depends on, apart from what is in it, the
/// styles of that, the window and the address of the document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// The element with this id as seen from another one, if there is any.
    Id(NodeId, Box<str>, Option<NodeId>),
    /// Which pictures and other documents have loaded.
    Loaded,
    /// The fonts, and that nothing marks any text.
    Text,
}

#[derive(Default)]
struct Reached {
    sources: Vec<Source>,
    /// Whether there is anything else.
    others: bool,
}

impl Reached {
    /// It is easier to draw again than to look at more of them.
    const MOST: usize = 64;

    fn add(&mut self, source: Source) {
        if !self.others && !self.sources.contains(&source) {
            self.sources.push(source);
            self.others = self.sources.len() > Self::MOST;
        }
    }
}

/// Elements by their ids.
type Ids = HashMap<Box<str>, Option<NodeId>>;

pub struct Scene<'a> {
    pub document: &'a Document,
    pub styles: &'a StyleMap,
    pub fonts: &'a Fonts,
    host: &'a dyn Host,
    /// By the root of the tree.
    ids: RefCell<HashMap<NodeId, Ids>>,
    /// See [`Self::sources`].
    reached: RefCell<Reached>,
    /// All elements that something referred to by their id.
    referred: RefCell<HashSet<NodeId>>,
}

/// Where an element is drawn.
#[derive(Clone, Copy)]
pub struct View<'s> {
    /// From the units around an element to pixels.
    pub matrix: Matrix,
    /// What percentages refer to.
    pub viewport: [f32; 2],
    pub styles: &'s StyleMap,
}

impl View<'_> {
    pub fn then(self, inner: Matrix) -> Self {
        Self { matrix: multiply(self.matrix, inner), ..self }
    }
}

/// The square root of the mean of the squares, which lengths without a
/// direction are relative to.
pub fn diagonal([width, height]: [f32; 2]) -> f32 {
    ((width * width + height * height) / 2.0).sqrt()
}

/// What lengths are relative to if they are percentages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Width,
    Height,
    Both,
}

/// Where an element that has a viewport of its own puts its content.
pub struct Viewport {
    pub matrix: Matrix,
    pub size: [f32; 2],
    /// The visible area in the units of the content.
    pub area: Area,
}

impl<'a> Scene<'a> {
    pub fn new(document: &'a Document, styles: &'a StyleMap, fonts: &'a Fonts, host: &'a dyn Host) -> Self {
        Self {
            document,
            styles,
            fonts,
            host,
            ids: RefCell::default(),
            reached: RefCell::default(),
            referred: RefCell::default(),
        }
    }

    /// The page around the elements, for more than the size of its window.
    pub(crate) fn host(&self) -> &'a dyn Host {
        self.reached.borrow_mut().others = true;
        self.host
    }

    /// The same for the picture of an `<image>`.
    pub(crate) fn picture_host(&self, node: NodeId) -> &'a dyn Host {
        match self.host.picture_changes(node) {
            true => self.host(),
            false => {
                self.reached.borrow_mut().add(Source::Loaded);
                self.host
            }
        }
    }

    /// The styles of what a `<use>` element shows. They only depend on that, on
    /// the style of the element, and on what all styles do.
    pub(crate) fn styles_in(&self, user: NodeId, target: NodeId, style: &Rc<ComputedStyle>) -> Rc<StyleMap> {
        self.host.instance(user, target, style)
    }

    pub(crate) fn highlights(&self) -> Option<&'a Highlights> {
        let found = self.host.highlights();
        match found {
            Some(_) => self.reached.borrow_mut().others = true,
            None => self.reached.borrow_mut().add(Source::Text),
        }
        found
    }

    /// Whether any text is marked.
    pub fn has_highlights(&self) -> bool {
        self.host.highlights().is_some()
    }

    /// The elements that something drawn since this was last asked referred to.
    pub fn referred(&self) -> HashSet<NodeId> {
        self.referred.take()
    }

    /// What was drawn since this was last asked depends on, or `None` if nobody can
    /// tell when that is different.
    pub fn sources(&self) -> Option<Vec<Source>> {
        let Reached { sources, others } = self.reached.take();
        (!others).then_some(sources)
    }

    /// The element with an ID in the tree that `from` is in, or else in one
    /// around that, which it can have the reference from.
    fn by_id(&self, from: NodeId, id: &str) -> Option<NodeId> {
        let found = self.look_up(from, id);
        self.reached.borrow_mut().add(Source::Id(from, id.into(), found));
        self.referred.borrow_mut().extend(found);
        found
    }

    /// The same for someone who only wants to compare.
    pub fn look_up(&self, from: NodeId, id: &str) -> Option<NodeId> {
        let mut trees = self.ids.borrow_mut();
        let mut root = self.document.root_of(from);
        loop {
            let ids = trees.entry(root).or_default();
            let known = match ids.get(id) {
                Some(known) => *known,
                // The document knows where they are, so nobody has to go through it.
                None => *ids.entry(id.into()).or_insert(self.document.element_by_id(root, id)),
            };
            if known.is_some() {
                return known;
            }
            root = self.document.root_of(self.document.host(root)?);
        }
    }

    /// The part of an address that says what it refers to in this document.
    fn fragment<'s>(&self, address: &'s str) -> Option<&'s str> {
        let (before, id) = address.trim().split_once('#')?;
        (before.is_empty() || self.host.is_own(before)).then_some(id)
    }

    /// The element that an address refers to, if that is in the document of
    /// `from`, where it is used.
    pub fn target(&self, from: NodeId, address: &str) -> Option<NodeId> {
        let id = self.fragment(address)?;
        self.by_id(from, id).or_else(|| self.by_id(from, &percent_decode(id)))
    }

    /// The element of this name that an address in the document refers to.
    pub fn refer(&self, from: NodeId, address: &str, name: &str) -> Option<(NodeId, &'a Element)> {
        let node = self.target(from, address)?;
        Some((node, self.svg(node).filter(|element| element.name == name)?))
    }

    /// Whether an address is that of a mask that does not apply:
    /// <https://github.com/w3c/fxtf-drafts/issues/245>
    pub fn is_mask_off(&self, from: NodeId, address: &str) -> bool {
        let mask = self.refer(from, address, "mask").and_then(|(mask, _)| self.styles.get(&mask));
        mask.is_some_and(|style| style.display == Display::None)
    }

    /// Calls `run` with the element that an address refers to, which can be in
    /// another document. With a name, only elements that have it count.
    pub fn with<T>(
        &self,
        from: NodeId,
        address: &str,
        name: Option<&str>,
        run: impl FnOnce(&Scene, NodeId, &Element) -> T,
    ) -> Option<T> {
        self.with_address(from, (address, false), name, run)
    }

    /// The same, and says whether the address is from an attribute.
    pub fn with_address<T>(
        &self,
        from: NodeId,
        (address, is_attribute): (&str, bool),
        name: Option<&str>,
        run: impl FnOnce(&Scene, NodeId, &Element) -> T,
    ) -> Option<T> {
        // Elements have nothing to be passed.
        let (address, ..) = link::split(address);
        let mut run = Some(run);
        let mut result = None;
        let mut found = |scene: &Scene, node: NodeId| {
            if let Some(element) = scene.svg(node).filter(|e| name.is_none_or(|name| e.name == name))
                && let Some(run) = run.take()
            {
                result = Some(run(scene, node, element));
            }
        };
        match self.fragment(address).is_some() {
            true => found(self, self.target(from, address)?),
            false => match self.host.external(address, is_attribute, &mut found) {
                true => self.reached.borrow_mut().add(Source::Loaded),
                false => self.reached.borrow_mut().others = true,
            },
        }
        result
    }

    /// An element, if it is from SVG.
    pub fn svg(&self, node: NodeId) -> Option<&'a Element> {
        self.document.element(node).filter(|element| element.namespace == Namespace::Svg)
    }

    /// A length from an attribute that is not a property.
    pub fn length(&self, element: &Element, style: &ComputedStyle, name: &str, basis: f32) -> Option<f32> {
        self.parse_length(element.shown_attr(name)?, style, basis)
    }

    pub fn parse_length(&self, text: &str, style: &ComputedStyle, basis: f32) -> Option<f32> {
        let (number, unit) = leading_number(text.trim_ascii())?;
        let factor = match unit.to_ascii_lowercase().as_str() {
            "" | "px" => 1.0,
            "%" => basis / 100.0,
            "in" => 96.0,
            "cm" => 96.0 / 2.54,
            "mm" => 96.0 / 25.4,
            "q" => 96.0 / 101.6,
            "pt" => 96.0 / 72.0,
            "pc" => 16.0,
            "em" => style.font_size,
            "ex" => self.fonts.unit(&style.font(), FontUnit::X),
            "ch" => self.fonts.unit(&style.font(), FontUnit::Zero),
            "cap" => self.fonts.unit(&style.font(), FontUnit::Capital),
            "ic" => self.fonts.unit(&style.font(), FontUnit::Ideograph),
            "lh" => match style.line_height {
                LineHeight::Normal => self.fonts.unit(&style.font(), FontUnit::Line),
                LineHeight::Number(times) => times * style.font_size,
                LineHeight::Px(height) => height,
            },
            "vw" | "vi" => self.host.window()[0] / 100.0,
            "vh" | "vb" => self.host.window()[1] / 100.0,
            "vmin" => self.host.window().into_iter().fold(f32::INFINITY, f32::min) / 100.0,
            "vmax" => self.host.window().into_iter().fold(0.0, f32::max) / 100.0,
            // Those of the root element.
            "rem" | "rex" | "rch" | "rcap" | "ric" | "rlh" => {
                self.reached.borrow_mut().others = true;
                let root = self.document.descendants(self.document.root()).find_map(|n| self.styles.get(&n));
                let usual = ComputedStyle::default();
                let root = root.map_or(&usual, |root| root);
                self.parse_length(&format!("1{}", &unit[1..]), root, basis)? / root.scale
            }
            _ => return None,
        };
        Some(number * factor)
    }

    /// The place of a nested `<svg>`, or of a `<symbol>`. `size` is what a
    /// `<use>` element says about its size.
    pub fn viewport(
        &self,
        element: &Element,
        style: &ComputedStyle,
        around: [f32; 2],
        size: [Option<f32>; 2],
    ) -> Option<Viewport> {
        let side = |axis: usize, name: &str| {
            // On elements in others these are no properties, and styles do not
            // change them: https://github.com/w3c/svgwg/pull/1059
            let given = || self.parse_length(element.shown_attr(name)?, style, around[axis]);
            size[axis].or_else(|| given().filter(|n| *n >= 0.0)).unwrap_or(around[axis])
        };
        let width = side(0, "width");
        let height = side(1, "height");
        let at = |property, basis| style.svg.length(property, basis).unwrap_or(0.0);
        let corner = [at(SvgProperty::X, around[0]), at(SvgProperty::Y, around[1])];
        self.fitted(element, [corner[0], corner[1], width, height])
    }

    /// How much larger than their own pixels say what is in an element is drawn.
    pub fn zoom(&self, node: NodeId) -> f32 {
        self.styles.get(&node).map_or(1.0, |style| style.scale)
    }

    /// The place of what is in an outermost `<svg>`, which is in `area`.
    pub fn outer_viewport(&self, svg: NodeId, element: &Element, area: Area) -> Option<Viewport> {
        // What `currentScale` and `currentTranslate` of it say.
        if let Some([scale, dx, dy]) = element.extra.as_ref().and_then(|extra| extra.zoom)
            && self.is_whole(svg)
        {
            let mut viewport = self.zoomed(svg, element, area)?;
            let [x, y, ..] = area;
            let own = multiply([scale, 0.0, 0.0, scale, x + dx, y + dy], translation(-x, -y));
            let back = invert(multiply(invert(viewport.matrix)?, multiply(own, viewport.matrix)))?;
            viewport.area = transform_area(back, viewport.area);
            viewport.matrix = multiply(own, viewport.matrix);
            return Some(viewport);
        }
        self.zoomed(svg, element, area)
    }

    /// Whether an `<svg>` is a document by itself.
    pub fn is_whole(&self, svg: NodeId) -> bool {
        self.document.parent(svg) == Some(self.document.owner(svg))
    }

    fn zoomed(&self, svg: NodeId, element: &Element, area: Area) -> Option<Viewport> {
        let zoom = self.zoom(svg);
        if zoom == 1.0 {
            return self.shown(svg, element, area);
        }
        let [x, y, width, height] = area;
        let mut viewport = self.shown(svg, element, [0.0, 0.0, width / zoom, height / zoom])?;
        viewport.matrix = multiply(zoomed_at([x, y], zoom), viewport.matrix);
        Some(viewport)
    }

    /// Fits an outermost `<svg>` into an area, as the address asks for it.
    fn shown(&self, svg: NodeId, element: &Element, area: Area) -> Option<Viewport> {
        let Some(asked) = self.host.asked_view(svg) else { return self.fitted(element, area) };
        let given = asked.view_box.as_deref().and_then(numbers).and_then(|n| Area::try_from(n).ok());
        let all = given.or_else(|| view_box(element));
        let is_fixed = |name: &str| element.attr(name).is_some_and(|size| !size.trim_end().ends_with('%'));
        let natural = (is_fixed("width") && is_fixed("height")).then_some([area[2], area[3]]);
        let ratio = asked.ratio.as_deref().or_else(|| element.shown_attr("preserveAspectRatio"));
        let mut viewport = fitted(asked.part(all, natural).or(all), ratio.unwrap_or(""), area)?;
        if let Some((transform, back)) = asked.transform.and_then(|own| Some((own, invert(own)?))) {
            viewport.matrix = multiply(viewport.matrix, transform);
            viewport.area = transform_area(back, viewport.area);
        }
        Some(viewport)
    }

    /// Fits the `viewBox` of an element into an area. `None` if nothing shows.
    pub fn fitted(&self, element: &Element, area: Area) -> Option<Viewport> {
        fitted(view_box(element), element.shown_attr("preserveAspectRatio").unwrap_or(""), area)
    }
}

fn fitted(view_box: Option<Area>, ratio: &str, [x, y, width, height]: Area) -> Option<Viewport> {
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    let Some([left, top, across, down]) = view_box else {
        let size = [width, height];
        return Some(Viewport { matrix: translation(x, y), size, area: [0.0, 0.0, width, height] });
    };
    if across == 0.0 || down == 0.0 {
        return None;
    }
    let fit = fit(ratio, [left, top, across, down], [x, y, width, height]);
    let [sx, _, _, sy, dx, dy] = fit;
    let area = [(x - dx) / sx, (y - dy) / sy, width / sx, height / sy];
    Some(Viewport { matrix: fit, size: [across, down], area })
}

/// `None` if it is missing or wrong.
pub fn view_box(element: &Element) -> Option<Area> {
    let numbers: Area = numbers(element.shown_attr("viewBox")?)?.try_into().ok()?;
    (numbers[2] >= 0.0 && numbers[3] >= 0.0).then_some(numbers)
}

/// The transform that puts one area into another as `preserveAspectRatio` says:
/// <https://svgwg.org/svg2-draft/coords.html#PreserveAspectRatioAttribute>
pub fn fit(ratio: &str, from: Area, to: Area) -> Matrix {
    let mut words = ratio.split_ascii_whitespace();
    let align = words.next().unwrap_or("xMidYMid");
    let (mut sx, mut sy) = (to[2] / from[2], to[3] / from[3]);
    let part = |name: &str| match align.split_once(name).and_then(|(_, rest)| rest.get(..3)) {
        Some("Min") => 0.0,
        Some("Max") => 1.0,
        _ => 0.5,
    };
    if align != "none" {
        let even = if words.next() == Some("slice") { sx.max(sy) } else { sx.min(sy) };
        (sx, sy) = (even, even);
    }
    let dx = (to[2] - from[2] * sx) * part("x");
    let dy = (to[3] - from[3] * sy) * part("Y");
    let moved = translation(to[0] + dx, to[1] + dy);
    multiply(multiply(moved, scaling(sx, sy)), translation(-from[0], -from[1]))
}

/// Moves something to a corner, and makes it larger.
pub fn zoomed_at([x, y]: [f32; 2], zoom: f32) -> Matrix {
    [zoom, 0.0, 0.0, zoom, x, y]
}

/// The transform of coordinates that are parts of a box.
pub fn of_box([x, y, width, height]: Area) -> Matrix {
    [width, 0.0, 0.0, height, x, y]
}

/// Whether the units that an attribute names are those of a box.
pub fn by_box(element: &Element, name: &str, default: bool) -> bool {
    match element.shown_attr(name).map(str::trim) {
        Some("objectBoundingBox") => true,
        Some("userSpaceOnUse") => false,
        _ => default,
    }
}

pub fn href(element: &Element) -> Option<&str> {
    let is_animated = |(name, _): &&(String, String)| name == "href";
    if let Some(animated) = element.animated()
        && let Some((_, address)) = animated.attributes.iter().find(is_animated)
    {
        return Some(address);
    }
    let own = |space: Option<&str>| {
        let is_it = |a: &&Attribute| a.namespace.as_deref() == space && a.local_name() == "href";
        element.attributes.iter().find(is_it).map(|attribute| attribute.value.as_str())
    };
    own(None).or_else(|| own(Some("http://www.w3.org/1999/xlink")))
}

/// Whether the conditions of an element are met:
/// <https://svgwg.org/svg2-draft/struct.html#ConditionalProcessing>
pub fn is_wanted(element: &Element) -> bool {
    let extensions = element.shown_attr("requiredExtensions").is_none_or(|list| {
        let known = ["http://www.w3.org/1999/xhtml", "http://www.w3.org/1998/Math/MathML"];
        !list.trim().is_empty() && list.split_ascii_whitespace().all(|one| known.contains(&one))
    });
    let speaks = |tag: &str| {
        let tag = tag.trim().to_ascii_lowercase();
        tag == "en" || tag.starts_with("en-us") || "en-us".starts_with(&format!("{tag}-"))
    };
    extensions && element.shown_attr("systemLanguage").is_none_or(|list| list.split(',').any(speaks))
}

impl Default for Viewport {
    fn default() -> Self {
        Self { matrix: IDENTITY, size: [0.0; 2], area: [0.0; 4] }
    }
}
