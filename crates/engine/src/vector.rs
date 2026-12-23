//! What SVG elements need from the page around them, and SVG documents that
//! are pictures.

use crate::images::Image;
use crate::paint::Pictures;
use crate::sheets;
use spook_css::{ComputedStyle, StyleEngine, StyleMap, Viewport};
use spook_dom::{Attribute, Document, Interaction, NodeId};
use spook_graphics::DisplayItem;
use spook_layout::{Natural, Picture, svg_size};
use spook_svg::{Area, Fragment, Host, IDENTITY, Matrix, Scene, fit, invert, multiply, view_box};
use spook_text::{Fonts, TextShaper};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// The styles of what `<use>` elements show. Each is as if it was a child of
/// the element.
pub struct Instances {
    engine: Rc<StyleEngine>,
    viewport: Viewport,
    /// By the `<use>` element, what it refers to and the address of its style,
    /// which has to exist for as long.
    known: RefCell<HashMap<(NodeId, NodeId, *const ComputedStyle), Instance>>,
}

type Instance = (Rc<ComputedStyle>, Rc<StyleMap>);

/// More are thrown away.
const MAX_INSTANCES: usize = 10_000;

impl Instances {
    pub fn new(engine: Rc<StyleEngine>, viewport: Viewport) -> Self {
        Self { engine, viewport, known: RefCell::default() }
    }

    /// The styles of an element that is not in the page, and of those in it.
    pub fn detached(&self, document: &Document, top: NodeId, fonts: &Fonts) -> StyleMap {
        let units = |font: &_, unit| fonts.unit(font, unit);
        self.engine.style_instance(document, top, &Rc::default(), None, self.viewport, &units)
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
        let top = document.descendants(document.root()).find_map(|node| scene.styles.get(&node)).cloned();
        let units = |font: &_, unit| scene.fonts.unit(font, unit);
        let styles = self.engine.style_instance(document, target, parent, top, self.viewport, &units);
        let styles = Rc::new(styles);
        let mut known = self.known.borrow_mut();
        if known.len() >= MAX_INSTANCES {
            known.clear();
        }
        known.insert(key, (parent.clone(), styles.clone()));
        styles
    }
}

/// Drawings by the element that they are of.
pub type Foreign = RefCell<HashMap<NodeId, Vec<DisplayItem>>>;

/// The page around SVG elements.
pub struct Surroundings<'a> {
    pub document: &'a Document,
    pub styles: &'a StyleMap,
    pub instances: &'a Instances,
    pub fonts: &'a Fonts,
    pub pictures: Pictures<'a>,
    /// What is in `<foreignObject>` elements.
    pub foreign: Foreign,
}

impl Host for Surroundings<'_> {
    fn instance(&self, user: NodeId, target: NodeId, parent: &Rc<ComputedStyle>) -> Rc<StyleMap> {
        self.instances.get(self, user, target, parent)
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

    fn draw_picture(&self, node: NodeId, area: Area, out: &mut Vec<DisplayItem>) {
        if let Some(image) = (self.pictures)(Picture::Element(node)) {
            image.draw(area, out);
        }
    }

    fn draw_foreign(&self, node: NodeId, out: &mut Vec<DisplayItem>) {
        out.extend(self.foreign.borrow().get(&node).into_iter().flatten().cloned());
    }
}

/// An SVG document that is shown as a picture. It has no scripts, and nothing
/// is loaded for it.
pub struct Vector {
    document: Document,
    root: NodeId,
    engine: Rc<StyleEngine>,
    fonts: Rc<Fonts>,
    /// What its address says about how to show it.
    fragment: Fragment,
    /// By the size that media queries see.
    styled: RefCell<Vec<Styled>>,
}

struct Styled {
    size: [f32; 2],
    styles: StyleMap,
    instances: Instances,
}

impl Vector {
    pub fn new(mut document: Document, root: NodeId, fragment: &str, fonts: Rc<Fonts>) -> Self {
        let fragment = Fragment::parse(fragment, &document);
        document.set_interaction(Interaction { target: fragment.target, ..document.interaction() });
        let natural = document.element(root).map(svg_size).unwrap_or_default();
        if let Some(element) = document.element_mut(root) {
            let own = view_box(element);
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
            } else if let (None, Some(width), Some(height)) = (own, natural.width, natural.height) {
                // One that has a size gets larger or smaller as a whole.
                set("viewBox", format!("0 0 {width} {height}"));
            }
        }
        let engine = Rc::new(StyleEngine::new(&sheets::inline(&document)));
        Self { document, root, engine, fonts, fragment, styled: RefCell::default() }
    }

    pub fn natural_size(&self) -> Natural {
        self.document.element(self.root).map(svg_size).unwrap_or_default()
    }

    /// The transform that makes part of the picture fill all of it.
    fn enlarged(&self, size: [f32; 2]) -> Option<Matrix> {
        let ([mut x, mut y, mut width, mut height], percent) = self.fragment.region?;
        let element = self.document.element(self.root)?;
        let all = view_box(element).unwrap_or([0.0, 0.0, size[0], size[1]]);
        let natural = self.natural_size();
        let own = natural.width.zip(natural.height).map_or([all[2], all[3]], |(w, h)| [w, h]);
        if percent {
            [x, width] = [x, width].map(|n| n * own[0] / 100.0);
            [y, height] = [y, height].map(|n| n * own[1] / 100.0);
        }
        if x >= own[0] || y >= own[1] {
            return None;
        }
        (width, height) = (width.min(own[0] - x), height.min(own[1] - y));
        let units = [all[2] / own[0], all[3] / own[1]];
        let part = [all[0] + x * units[0], all[1] + y * units[1], width * units[0], height * units[1]];
        let ratio = element.attr("preserveAspectRatio").unwrap_or("");
        let whole = [0.0, 0.0, size[0], size[1]];
        let usual = invert(fit(ratio, all, whole))?;
        Some(multiply(usual, fit(ratio, part, whole)))
    }

    /// Draws the whole picture into an area.
    pub fn draw(&self, [x, y, width, height]: Area, out: &mut Vec<DisplayItem>) {
        let mut all = self.styled.borrow_mut();
        let natural = self.natural_size();
        let size = natural.width.zip(natural.height).map_or([width, height], |(w, h)| [w, h]);
        let index = all.iter().position(|styled| styled.size == size).unwrap_or_else(|| {
            if all.len() >= 4 {
                all.remove(0);
            }
            let viewport = Viewport { width: size[0], height: size[1] };
            let root = (self.document.root(), None);
            let units = |font: &_, unit| self.fonts.unit(font, unit);
            let styles = self.engine.style(&self.document, root, viewport, &units);
            all.push(Styled { size, styles, instances: Instances::new(self.engine.clone(), viewport) });
            all.len() - 1
        });
        let Styled { styles, instances, .. } = &all[index];
        let host = Surroundings {
            document: &self.document,
            styles,
            instances,
            fonts: &self.fonts,
            pictures: &|_| None::<Image>,
            foreign: Foreign::default(),
        };
        let scene = Scene::new(&self.document, styles, &self.fonts, &host);
        let (rect, radii) = ([x, y, width, height], Default::default());
        out.push(DisplayItem::PushClip { rect, radii });
        let color = styles.get(&self.root).map(|style| style.background_color).filter(|c| c.a > 0);
        out.extend(color.map(|color| DisplayItem::Rect { rect, radii, color }));
        let inner = self.fragment.transform.or_else(|| self.enlarged([width, height])).unwrap_or(IDENTITY);
        let style = styles.get(&self.root);
        let filters = style.and_then(|style| style.filters.as_ref());
        let pushed = filters.map_or(0, |filters| spook_svg::push_filters(&scene, filters, rect, out));
        spook_svg::draw(&scene, self.root, rect, [IDENTITY, inner], out);
        out.extend((0..pushed).map(|_| DisplayItem::Pop));
        out.push(DisplayItem::Pop);
    }
}
