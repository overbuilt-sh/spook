//! Which texts and pictures show, for pages that want to know when most of them
//! was there: <https://w3c.github.io/largest-contentful-paint/>

use super::View;
use crate::backgrounds;
use crate::geometry::{Around, bounds};
use crate::images::{self, Image};
use crate::laid::Laid;
use crate::loader;
use crate::responsive;
use crate::scroll::Link;
use spook_bindings::{Embedder, Rect, ShownContent};
use spook_css::image::Image as StyleImage;
use spook_css::svg::SvgProperty;
use spook_css::{ComputedStyle, Display, StyleMap, link};
use spook_dom::{Document, NodeId};
use spook_layout::{self as layout, Fragment, FragmentContent, Painted, Picture};
use std::collections::HashMap;
use std::rc::Rc;

/// How many new pictures one frame can have. The next one goes on.
const MAX_NEW: usize = 1000;

/// Where a picture was found.
struct Found {
    node: NodeId,
    key: u64,
    /// The address in a style sheet, unless it is the element's own.
    address: Option<Rc<str>>,
    place: Place,
}

enum Place {
    /// An area in a box that goes through a transform and is moved.
    Area { area: layout::Rect, matrix: [f32; 6], link: Link, style: Rc<ComputedStyle>, is_background: bool },
    /// In a drawing that is part of the document.
    Drawing,
}

impl Found {
    fn picture(&self) -> Picture<'_> {
        match (&self.address, &self.place) {
            (Some(address), Place::Area { style, .. }) => Picture::of_style(address, style.turns_pictures()),
            _ => Picture::Element(self.node),
        }
    }
}

/// The pictures that are drawings of a page that has not shown any yet.
#[derive(Default)]
pub(super) struct Unshown {
    /// The numbers of the layout and pictures that these were found in.
    state: Option<[u64; 3]>,
    drawings: Vec<Found>,
}

struct Walk<'a> {
    document: &'a Document,
    styles: &'a StyleMap,
    laid: &'a Laid,
    scroll: [f32; 2],
    is_known: &'a dyn Fn(NodeId, u64) -> bool,
    /// Whether to look into elements without any opacity.
    with_clear: bool,
    texts: HashMap<NodeId, Rect>,
    pictures: Vec<Found>,
    drawings: Vec<NodeId>,
}

/// Tells addresses apart. Those that are whole pictures are not read to the end.
fn key_of(address: &str) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    const ENDS: usize = 256;
    let bytes = address.as_bytes();
    let mut hasher = DefaultHasher::new();
    bytes.len().hash(&mut hasher);
    bytes[..bytes.len().min(ENDS)].hash(&mut hasher);
    bytes[bytes.len().saturating_sub(ENDS)..].hash(&mut hasher);
    // 0 is for text.
    hasher.finish() | 1
}

/// Whether the old way to hide text from all but screen readers applies.
fn is_cut_away(style: &ComputedStyle) -> bool {
    let sides = style.clip.as_deref().filter(|_| style.position.leaves_flow());
    matches!(sides, Some([Some(top), Some(right), Some(bottom), Some(left)])
        if bottom - top <= 1.0 || right - left <= 1.0)
}

/// Whether anything of the letters shows.
fn has_ink(style: &ComputedStyle) -> bool {
    style.svg.color(SvgProperty::TextFillColor, style.text_paint()).a > 0
        || style
            .text_shadows
            .iter()
            .flat_map(|list| list.iter())
            .any(|shadow| shadow.color.unwrap_or(style.color).a > 0)
        || style.svg.length(SvgProperty::TextStrokeWidth, 0.0).is_some_and(|width| width > 0.0)
            && style.svg.color(SvgProperty::TextStrokeColor, style.color).a > 0
}

fn joined(a: Rect, b: Rect) -> Rect {
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    let (right, bottom) = ((a.x + a.width).max(b.x + b.width), (a.y + a.height).max(b.y + b.height));
    Rect { x, y, width: right - x, height: bottom - y }
}

impl Walk<'_> {
    fn walk(&mut self, fragment: &Fragment, mut around: Around, mut block: Option<NodeId>) {
        let link = around.enter(&self.laid.movers, fragment);
        let style = &fragment.style;
        if fragment.painted() == Painted::Layer {
            // This can change without another layout.
            let own = fragment.node.filter(|_| !style.is_part).and_then(|node| self.styles.get(&node));
            let is_clear = own.map_or(style.opacity, |own| own.opacity) <= 0.0;
            if is_clear && !self.with_clear || is_cut_away(style) {
                return;
            }
        }
        if let FragmentContent::Text { text, .. } = &fragment.content {
            if let Some(block) = block
                && style.visible
                && has_ink(style)
                && !text.trim().is_empty()
                && !(self.is_known)(block, 0)
            {
                let is_vertical = style.writing.is_vertical();
                let length = if is_vertical { fragment.rect.height } else { fragment.rect.width };
                let place = around.place(fragment, [0.0, length], link);
                let rect = self.laid.on_window(&place, self.scroll);
                self.texts.entry(block).and_modify(|all| *all = joined(*all, rect)).or_insert(rect);
            }
            return;
        }
        if let Some(node) = fragment.node {
            // The parts of a formula are laid out like blocks.
            if style.display != Display::Inline || style.is_item {
                block = Some(node);
            }
            if style.visible {
                self.note_pictures(fragment, node, around.matrix(), link);
            }
        }
        if style.skips_content() || fragment.is_replaced() {
            return;
        }
        let inside = around.inside(&self.laid.movers, fragment, link);
        for child in fragment.children.iter() {
            self.walk(child, inside(child), block);
        }
    }

    fn note_pictures(&mut self, fragment: &Fragment, node: NodeId, matrix: [f32; 6], link: Link) {
        let (document, style) = (self.document, &fragment.style);
        let Some(element) = document.element(node) else { return };
        let mut note = |key, address, area, is_background| {
            if self.pictures.len() < MAX_NEW && !(self.is_known)(node, key) {
                let place = Place::Area { area, matrix, link, style: style.clone(), is_background };
                self.pictures.push(Found { node, key, address, place });
            }
        };
        // What is behind the whole page is none of its content.
        if !element.is_html("html") && !element.is_html("body") {
            let layout::Rect { width, height, .. } = fragment.rect;
            let area = layout::Rect { x: 0.0, y: 0.0, width, height };
            for image in &style.background.images {
                let shown = match image {
                    StyleImage::Set(set) => &set.shown,
                    image => image,
                };
                if let StyleImage::Url(address) = shown {
                    note(key_of(address), Some(address.clone()), area, true);
                }
            }
        }
        let FragmentContent::Replaced { area, address } = &fragment.content else { return };
        if style.skips_content() {
            return;
        }
        if let Some(address) = address {
            note(key_of(address), Some(address.clone()), *area, false);
        } else if element.name == "svg" {
            self.drawings.push(node);
        } else if let Some(address) = images::source(element) {
            note(key_of(address), None, *area, false);
        } else if responsive::has_choice(document, node, element) {
            note(key_of(""), None, *area, false);
        }
    }
}

fn is_drawing(image: &Image) -> bool {
    match image {
        Image::Dense(inner, _) => is_drawing(inner),
        image => matches!(image, Image::Vector(_)),
    }
}

/// The size of a picture that has one and is not a film, a canvas or still on
/// its way.
fn size_of(image: &Image) -> Option<layout::Natural> {
    let inner = match image {
        Image::Dense(inner, _) => inner.as_ref(),
        image => image,
    };
    matches!(inner, Image::Bitmap(_) | Image::Reel(_) | Image::Vector(_)).then(|| image.natural_size())
}

/// How much an area counts that a picture was drawn in.
fn scale_of(natural: &layout::Natural, drawn: f64) -> f64 {
    match (natural.width, natural.height) {
        (Some(width), Some(height)) if drawn > 0.0 => (f64::from(width) * f64::from(height) / drawn).min(1.0),
        // Others look as good at any size.
        _ => 1.0,
    }
}

fn is_near(rect: &Rect, [width, height]: [f64; 2]) -> bool {
    rect.x < width && rect.y < height && rect.x + rect.width > 0.0 && rect.y + rect.height > 0.0
}

impl View {
    /// Whether a picture shows that is a drawing. In what is painted, those look
    /// like the shapes of boxes. Pages can stay without content for long, so this
    /// only goes through all boxes when they or the pictures changed.
    /// It takes the layout that was painted, and never makes another one, works
    /// out styles or loads anything.
    pub(super) fn shows_drawing(&self, laid: &Rc<Laid>) -> bool {
        let state = [laid.number, self.images.borrow().generation, self.shown_images.get()];
        let document = &*self.document.borrow();
        let known = self.unshown.take();
        let drawings = if known.state == Some(state) {
            known.drawings
        } else {
            #[cfg(test)]
            super::tests::WALKED.set(super::tests::WALKED.get() + 1);
            // This leaves out texts.
            let (_, mut found) = self.walk(document, laid, &|_, key| key == 0, true);
            if !found.is_empty() {
                self.with_pictures(document, None, false, |_, find| {
                    found.retain(|found| find(found.picture()).is_some_and(|image| is_drawing(&image)));
                });
            }
            found
        };
        let is_seen = |found: &&Found| !self.is_transparent(document, found.node);
        let seen: Vec<&Found> = drawings.iter().filter(is_seen).collect();
        let window = self.window.get().unwrap_or_else(|| {
            let viewport = self.styled_viewport();
            [viewport.width, viewport.height]
        });
        let shows = !seen.is_empty()
            && self.placed(document, laid, &seen, false).iter().any(|(_, rect, _)| {
                rect.width > 0.0 && rect.height > 0.0 && is_near(rect, window.map(f64::from))
            });
        self.unshown.replace(Unshown { state: Some(state), drawings });
        shows
    }

    /// Whether an element or one around it lets everything behind it show.
    fn is_transparent(&self, document: &Document, node: NodeId) -> bool {
        let styles = self.styles.borrow();
        let is_clear = |style: &Rc<ComputedStyle>| style.opacity <= 0.0 && style.display != Display::Contents;
        document.flat_ancestors(node).any(|node| styles.map().get(&node).is_some_and(is_clear))
    }

    /// Goes through all boxes for the texts and pictures that `is_known` is false
    /// for. Those in elements without any opacity only count if `with_clear`.
    fn walk(
        &self,
        document: &Document,
        laid: &Laid,
        is_known: &dyn Fn(NodeId, u64) -> bool,
        with_clear: bool,
    ) -> (HashMap<NodeId, Rect>, Vec<Found>) {
        let Some(root) = &laid.tree.root else { return Default::default() };
        let styles = self.styles.borrow();
        let mut walk = Walk {
            document,
            styles: styles.map(),
            laid,
            scroll: self.scroll.get(),
            is_known,
            with_clear,
            texts: HashMap::new(),
            pictures: Vec::new(),
            drawings: Vec::new(),
        };
        walk.walk(root, Around::default(), None);
        let (texts, mut pictures, drawings) = (walk.texts, walk.pictures, walk.drawings);
        for node in drawings.iter().flat_map(|svg| document.descendants(*svg)) {
            let Some(element) = document.element(node).filter(|element| element.name == "image") else {
                continue;
            };
            let Some(address) = images::source(element) else { continue };
            let key = key_of(address);
            if pictures.len() >= MAX_NEW {
                break;
            }
            if styles.map().get(&node).is_some_and(|style| style.visible) && !is_known(node, key) {
                pictures.push(Found { node, key, address: None, place: Place::Drawing });
            }
        }
        (texts, pictures)
    }

    /// Those pictures that are there, with where that is and how much their area
    /// counts. This only looks at what is known already, unless it `may_load`.
    fn placed<'a>(
        &self,
        document: &Document,
        laid: &Rc<Laid>,
        all: &[&'a Found],
        may_load: bool,
    ) -> Vec<(&'a Found, Rect, f64)> {
        let scroll = self.scroll.get();
        let own = |found: &Found| match found.place {
            Place::Drawing => self.svg_box_in(laid, found.node, may_load),
            Place::Area { .. } => None,
        };
        let boxes: Vec<Option<Rect>> = all.iter().map(|found| own(found)).collect();
        self.with_pictures(document, None, may_load, |_, find| {
            let placed = all.iter().zip(boxes).filter_map(|(found, own)| {
                let natural = size_of(&find(found.picture())?)?;
                let Place::Area { area, matrix, link, style, is_background } = &found.place else {
                    let rect = own?;
                    return Some((*found, rect, scale_of(&natural, rect.width * rect.height)));
                };
                let object = match is_background {
                    true => *area,
                    false => backgrounds::object_area(style, natural.zoomed(style.scale), *area),
                };
                let on_page = |x: f32, y: f32, width: f32, height: f32| {
                    let [a, b, c, d, e, f] = *matrix;
                    bounds([a, b, c, d, a * x + c * y + e, b * x + d * y + f], width, height)
                };
                let drawn = on_page(object.x, object.y, object.width, object.height);
                let (x, y) = (object.x.max(area.x), object.y.max(area.y));
                let right = (object.x + object.width).min(area.x + area.width);
                let bottom = (object.y + object.height).min(area.y + area.height);
                let rect = on_page(x, y, (right - x).max(0.0), (bottom - y).max(0.0));
                let [dx, dy] = laid.movers.on_window(*link, scroll).map(f64::from);
                let rect = Rect { x: rect.x + dx, y: rect.y + dy, ..rect };
                Some((*found, rect, scale_of(&natural, drawn.width * drawn.height)))
            });
            placed.collect()
        })
    }

    /// The texts and pictures that `is_known` is false for and that are at least
    /// partly where the window is.
    pub(super) fn find_content(&self, is_known: &dyn Fn(NodeId, u64) -> bool) -> Vec<ShownContent> {
        let laid = self.laid();
        let document = &*self.document.borrow();
        let (texts, pictures) = self.walk(document, &laid, is_known, false);
        let pictures: Vec<&Found> = pictures.iter().collect();
        let window = self.viewport();
        let mut placed = self.placed(document, &laid, &pictures, true);
        placed.retain(|(_, rect, _)| is_near(rect, window));
        let base = loader::base(document, self.root, self.url.borrow().as_ref(), self.encoding.get());
        let address_of = |found: &Found| {
            if let Some(address) = &found.address {
                return loader::resolve(base.as_ref(), link::split(address).0);
            }
            let element = document.element(found.node)?;
            let own = loader::picture_base(element);
            let base = own.as_ref().or(base.as_ref());
            let resolve =
                |address: &str| loader::resolve_in(self.encoding.get(), base, link::split(address).0);
            match responsive::has_choice(document, found.node, element) {
                true => resolve(&self.picture_choice(found.node)?.address),
                false => resolve(images::source(element)?),
            }
        };
        let texts = texts.into_iter().filter(|(_, rect)| is_near(rect, window));
        let mut all: Vec<ShownContent> =
            texts.map(|(node, rect)| ShownContent { node, key: 0, url: None, rect, scale: 1.0 }).collect();
        for (found, rect, scale) in placed {
            let url = Some(address_of(found).map(String::from).unwrap_or_default());
            all.push(ShownContent { node: found.node, key: found.key, url, rect, scale });
        }
        // The first of several that are as large counts.
        all.sort_by_key(|content| (content.node, content.key));
        all
    }
}
