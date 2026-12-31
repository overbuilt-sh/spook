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
    /// Right there in the window.
    Window(Rect),
}

struct Walk<'a> {
    document: &'a Document,
    styles: &'a StyleMap,
    laid: &'a Laid,
    scroll: [f32; 2],
    is_known: &'a dyn Fn(NodeId, u64) -> bool,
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
            if own.map_or(style.opacity, |own| own.opacity) <= 0.0 || is_cut_away(style) {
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

impl View {
    /// Whether a picture shows that is a drawing. In what is painted, those look
    /// like the shapes of boxes.
    pub(super) fn shows_drawing(&self) -> bool {
        let is_there = |content: &ShownContent| content.rect.width > 0.0 && content.rect.height > 0.0;
        // This leaves out texts.
        self.find_pictures(&|_, key| key == 0, is_drawing).iter().any(is_there)
    }

    /// The texts and pictures that `is_known` is false for and that are at least
    /// partly where the window is.
    pub(super) fn find_content(&self, is_known: &dyn Fn(NodeId, u64) -> bool) -> Vec<ShownContent> {
        self.find_pictures(is_known, |_| true)
    }

    /// The same with only those pictures that `counts` is true for.
    fn find_pictures(
        &self,
        is_known: &dyn Fn(NodeId, u64) -> bool,
        counts: fn(&Image) -> bool,
    ) -> Vec<ShownContent> {
        let laid = self.laid();
        let Some(root) = &laid.tree.root else { return Vec::new() };
        let scroll = self.scroll.get();
        let document = &*self.document.borrow();
        let (texts, mut pictures, drawings) = {
            let styles = self.styles.borrow();
            let mut walk = Walk {
                document,
                styles: styles.map(),
                laid: &laid,
                scroll,
                is_known,
                texts: HashMap::new(),
                pictures: Vec::new(),
                drawings: Vec::new(),
            };
            walk.walk(root, Around::default(), None);
            (walk.texts, walk.pictures, walk.drawings)
        };
        for node in drawings.iter().flat_map(|svg| document.descendants(*svg)) {
            let Some(element) = document.element(node).filter(|element| element.name == "image") else {
                continue;
            };
            let Some(address) = images::source(element) else { continue };
            let key = key_of(address);
            if pictures.len() >= MAX_NEW {
                break;
            }
            let is_visible = self.styles.borrow().map().get(&node).is_some_and(|style| style.visible);
            if is_visible
                && !is_known(node, key)
                && let Some(rect) = self.boxes(node).first()
            {
                pictures.push(Found { node, key, address: None, place: Place::Window(*rect) });
            }
        }
        let placed = self.with_scene(document, |_, find| {
            let find = |picture: Picture| find(picture).filter(counts);
            let placed = pictures.into_iter().filter_map(|found| {
                let (rect, scale) = match &found.place {
                    Place::Window(rect) => {
                        let natural = size_of(&find(Picture::Element(found.node))?)?;
                        (*rect, scale_of(&natural, rect.width * rect.height))
                    }
                    Place::Area { area, matrix, link, style, is_background } => {
                        let picture = match &found.address {
                            Some(address) => Picture::of_style(address, style.turns_pictures()),
                            None => Picture::Element(found.node),
                        };
                        let natural = size_of(&find(picture)?)?;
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
                        (rect, scale_of(&natural, drawn.width * drawn.height))
                    }
                };
                Some((found, rect, scale))
            });
            placed.collect::<Vec<_>>()
        });
        let [width, height] = self.viewport();
        let is_near = |rect: &Rect| {
            rect.x < width && rect.y < height && rect.x + rect.width > 0.0 && rect.y + rect.height > 0.0
        };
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
        let texts = texts.into_iter().filter(|(_, rect)| is_near(rect));
        let mut all: Vec<ShownContent> =
            texts.map(|(node, rect)| ShownContent { node, key: 0, url: None, rect, scale: 1.0 }).collect();
        for (found, rect, scale) in placed.into_iter().filter(|(_, rect, _)| is_near(rect)) {
            let url = Some(address_of(&found).map(String::from).unwrap_or_default());
            all.push(ShownContent { node: found.node, key: found.key, url, rect, scale });
        }
        // The first of several that are as large counts.
        all.sort_by_key(|content| (content.node, content.key));
        all
    }
}
