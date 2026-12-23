//! What SVG elements need from the page around them, and SVG documents that
//! are pictures.

use crate::images::Image;
use crate::paint::Pictures;
use crate::sheets;
use spook_css::{ComputedStyle, StyleEngine, StyleInput, StyleMap, Styles, Viewport};
use spook_dom::{Attribute, Document, Interaction, NodeId};
use spook_graphics::DisplayItem;
use spook_layout::{Natural, Picture, svg_size};
use spook_svg::smil::{Around, Next, Timeline};
use spook_svg::{Area, Fragment, Host, IDENTITY, Matrix, Scene, Side, fit, invert, multiply, view_box};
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
}

type Instance = (Rc<ComputedStyle>, Rc<StyleMap>);

/// More are thrown away.
const MAX_INSTANCES: usize = 10_000;

impl Instances {
    /// To be called when any style may be another one.
    pub fn clear(&self) {
        self.known.borrow_mut().clear();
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
    pub styles: &'a Styles,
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
    document: RefCell<Document>,
    root: NodeId,
    /// What moves in it, if anything does, and when it started.
    timeline: Option<(RefCell<Timeline>, Instant)>,
    /// Whether it is in the last frame.
    pub is_shown: Cell<bool>,
    engine: Rc<StyleEngine>,
    fonts: Rc<Fonts>,
    /// What its address says about how to show it.
    fragment: Fragment,
    /// By the size that media queries see.
    styled: RefCell<Vec<Styled>>,
}

struct Styled {
    size: [f32; 2],
    styles: Styles,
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
        let timeline = document.has_animations().then(|| (RefCell::new(Timeline::new(root)), Instant::now()));
        let styled = RefCell::default();
        let is_shown = Cell::new(false);
        let new =
            Self { document: document.into(), root, timeline, is_shown, engine, fonts, fragment, styled };
        new.advance();
        new
    }

    /// Moves what is animated. Returns whether that changed anything, and when
    /// to do it again.
    pub fn advance(&self) -> (bool, Next) {
        let Some((timeline, start)) = &self.timeline else { return (false, Next::Never) };
        let mut timeline = timeline.borrow_mut();
        let time = start.elapsed().as_secs_f64() + self.fragment.time;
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
        }
        (is_new, timeline.next())
    }

    /// Computes styles for a size, if they are not known. Returns their place.
    fn style(&self, size: [f32; 2]) -> usize {
        let mut all = self.styled.borrow_mut();
        all.iter().position(|styled| styled.size == size).unwrap_or_else(|| {
            let max = if self.timeline.is_some() { 1 } else { 4 };
            if all.len() >= max {
                all.remove(0);
            }
            let mut styles = Styles::default();
            self.update(&self.document.borrow(), size, &mut styles);
            all.push(Styled { size, styles, instances: Instances::default() });
            all.len() - 1
        })
    }

    fn update(&self, document: &Document, [width, height]: [f32; 2], styles: &mut Styles) {
        styles.update(&StyleInput {
            engine: &self.engine,
            document,
            root: document.root(),
            container: None,
            viewport: Viewport { width, height },
            units: &|font, unit| self.fonts.unit(font, unit),
            fonts: 0,
        });
    }

    /// Calls `run` with what is needed to draw it with some of the styles.
    fn with_scene<T>(&self, styled: &Styled, run: impl FnOnce(&Scene) -> T) -> T {
        let document = &*self.document.borrow();
        let Styled { styles, instances, .. } = styled;
        let host = Surroundings {
            document,
            styles,
            instances,
            fonts: &self.fonts,
            pictures: &|_| None::<Image>,
            foreign: Foreign::default(),
        };
        run(&Scene::new(document, styles.map(), &self.fonts, &host))
    }

    pub fn natural_size(&self) -> Natural {
        self.document.borrow().element(self.root).map(svg_size).unwrap_or_default()
    }

    /// The transform that makes part of the picture fill all of it.
    fn enlarged(&self, size: [f32; 2]) -> Option<Matrix> {
        let ([mut x, mut y, mut width, mut height], percent) = self.fragment.region?;
        let document = self.document.borrow();
        let element = document.element(self.root)?;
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
        self.is_shown.set(true);
        let natural = self.natural_size();
        let size = natural.width.zip(natural.height).map_or([width, height], |(w, h)| [w, h]);
        let index = self.style(size);
        let all = self.styled.borrow();
        let styles = all[index].styles.map();
        let (rect, radii) = ([x, y, width, height], Default::default());
        out.push(DisplayItem::PushClip { rect, radii });
        let color = styles.get(&self.root).map(|style| style.background_color).filter(|c| c.a > 0);
        out.extend(color.map(|color| DisplayItem::Rect { rect, radii, color }));
        let inner = self.fragment.transform.or_else(|| self.enlarged([width, height])).unwrap_or(IDENTITY);
        let style = styles.get(&self.root);
        let filters = style.and_then(|style| style.filters.as_ref());
        let pushed = self.with_scene(&all[index], |scene| {
            let pushed = filters.map_or(0, |filters| spook_svg::push_filters(scene, filters, rect, out));
            spook_svg::draw(scene, self.root, rect, [IDENTITY, inner], out);
            pushed
        });
        out.extend((0..pushed).map(|_| DisplayItem::Pop));
        out.push(DisplayItem::Pop);
    }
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
        let units = |font: &_, unit| self.fonts.unit(font, unit);
        let value = value.map(|value| (property, value));
        let document = self.document.borrow();
        all.last()?.styles.unanimated(&document, node, value, &units)?.value_text(property)
    }

    fn outline(&self, node: NodeId) -> Vec<OutlineCommand> {
        let all = self.styled.borrow();
        let Some(styled) = all.last() else { return Vec::new() };
        let area = [0.0, 0.0, styled.size[0], styled.size[1]];
        self.with_scene(styled, |scene| {
            scene.placed(node, area).map(|placed| scene.outline(node, placed.view)).unwrap_or_default()
        })
    }
}
