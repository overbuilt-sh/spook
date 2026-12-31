//! Drawing elements in order: <https://svgwg.org/svg2-draft/render.html>

use crate::clip;
use crate::filter::push_filters;
use crate::matrix::{IDENTITY, Matrix, invert, multiply, scale_of, scaling, transform_path, translation};
use crate::measure::{Area, Track};
use crate::path::rounded;
use crate::scene::{Scene, View, Viewport, diagonal, fit, href, is_wanted, zoomed_at};
use crate::shapes;
use spook_css::background::{BoxArea, Layer, MaskMode};
use spook_css::filter::{BlendMode, Filter, colored};
use spook_css::image::Image;
use spook_css::svg::{SvgColor, SvgProperty as P, SvgValue};
use spook_css::{BorderStyle, Color, ComputedStyle, Display, Outline, Overflow, StyleMap};
use spook_dom::{Element, NodeId};
use spook_graphics::{Brush, DisplayItem, LineCap, LineJoin, MaskLayer, Stroke, StrokeShape};
use spook_layout::route::{self, Around, outline_of};
use spook_text::OutlineCommand;
use std::cell::OnceCell;
use std::rc::Rc;
use std::sync::Arc;

/// How many elements are drawn at most, as those that refer to each other can
/// stand for any number.
pub const MAX_ELEMENTS: u32 = 200_000;
/// How deeply elements can refer to each other.
const MAX_OPEN: usize = 32;
/// How deeply they can be nested, as each level needs some of the stack.
pub const MAX_DEPTH: usize = 256;

/// The element that `context-fill` and `context-stroke` take their paints from:
/// the shape that a marker is on, or the `<use>` element.
pub struct Paints<'p> {
    pub node: NodeId,
    pub style: &'p ComputedStyle,
    pub view: View<'p>,
    /// Its box, for paints that go by it.
    pub area: &'p dyn Fn() -> Option<Area>,
    pub outer: Option<&'p Paints<'p>>,
    /// Those that were needed so far, in the units of the element.
    pub found: [OnceCell<Option<Brush>>; 2],
}

/// Splits a matrix into the part that lines grow with even if they do not scale,
/// and the rest.
pub fn without_transforms(style: &ComputedStyle, matrix: Matrix) -> [Matrix; 2] {
    let zoom = style.outer_scale;
    if zoom == 1.0 { [IDENTITY, matrix] } else { [zoomed_at([0.0; 2], zoom), matrix.map(|n| n / zoom)] }
}

/// Draws what is in an `<svg>` element into `area`, which is in the units
/// around `matrix`. `inner` moves all of it in its own units.
pub fn draw(
    scene: &Scene,
    svg: NodeId,
    area: Area,
    [matrix, inner]: [Matrix; 2],
    out: &mut Vec<DisplayItem>,
) {
    let Some(element) = scene.svg(svg) else { return };
    let Some(viewport) = scene.outer_viewport(svg, element, area) else { return };
    let view =
        View { matrix, viewport: viewport.size, styles: scene.styles }.then(viewport.matrix).then(inner);
    let mut painter = Painter::new(scene);
    painter.children(svg, view, None);
    out.append(&mut painter.out);
}

pub struct Painter<'a, 's> {
    pub scene: &'s Scene<'a>,
    pub out: Vec<DisplayItem>,
    /// Elements that others refer to and that are being drawn.
    pub open: Vec<NodeId>,
    /// How many elements are around the next one.
    depth: usize,
    left: u32,
}

/// What a `<use>` element shows.
pub struct Instance {
    pub node: NodeId,
    pub styles: Rc<StyleMap>,
    /// Where it goes, and the size that the element says it has.
    pub matrix: Matrix,
    pub size: [Option<f32>; 2],
}

impl<'a> Scene<'a> {
    /// Calls `run` with what a `<use>` element shows, and the document that it
    /// is from.
    pub fn instance<T>(
        &self,
        node: NodeId,
        element: &Element,
        style: &Rc<ComputedStyle>,
        viewport: [f32; 2],
        run: impl FnOnce(&Scene, Instance) -> T,
    ) -> Option<T> {
        let address = href(element)?;
        // <https://svgwg.org/svg2-draft/struct.html#UseElementHrefAttribute>
        if address.trim_ascii_start().get(..5).is_some_and(|start| start.eq_ignore_ascii_case("data:")) {
            return None;
        }
        self.with_address(node, (address, true), None, |scene, target, _| {
            let [x, y, ..] = shapes::area(style, viewport, [0.0; 2]);
            // As on nested `<svg>` elements, styles do not count.
            let side = |name, basis| self.length(element, style, name, basis).filter(|n| *n >= 0.0);
            let size = [side("width", viewport[0]), side("height", viewport[1])];
            let styles = scene.styles_in(node, target, style);
            run(scene, Instance { node: target, styles, matrix: translation(x, y), size })
        })
    }

    /// The transform of an element. `None` if there is none.
    pub fn transform(&self, node: NodeId, style: &ComputedStyle, view: View) -> Option<Matrix> {
        let motion = self.document.element(node).and_then(|element| element.animated()?.motion);
        let own = self.own_transform(node, style, view);
        match (motion, own) {
            (Some(motion), Some(own)) => Some(multiply(motion, own)),
            (motion, own) => motion.or(own),
        }
    }

    fn own_transform(&self, node: NodeId, style: &ComputedStyle, view: View) -> Option<Matrix> {
        let transform = style.transform.as_ref().filter(|_| style.is_transformed())?;
        let [width, height] = view.viewport;
        let area = match style.svg.word(P::TransformBox) {
            "fill-box" | "content-box" => self.bounds(node, view, false).unwrap_or_default(),
            // Strokes that go by the page would depend on the transform.
            "stroke-box" | "border-box" => {
                let mut inside = std::iter::once(node).chain(self.document.descendants(node));
                let is_scaled = !inside.any(|node| {
                    let word = self.styles.get(&node).map(|style| style.svg.word(P::VectorEffect));
                    word == Some("non-scaling-stroke")
                });
                self.bounds(node, view, is_scaled).unwrap_or_default()
            }
            _ => [0.0, 0.0, width, height],
        };
        // Known gap: the boxes of the element itself, which some paths are in.
        let placed = style.route().map(|(route, origins)| {
            let mut around = Around::plain([0.0, 0.0, width, height]);
            around.outline = route.url().and_then(|url| {
                let path = self.with(node, url, None, |_, _, element| outline_of(element))?;
                path.map(Into::into)
            });
            route::place(route, origins, &around, [area[2], area[3]])
        });
        Some(transform.shape_matrix(area, placed.as_ref()))
    }

    /// The child of a `<switch>` that shows.
    pub fn chosen(&self, node: NodeId) -> Option<NodeId> {
        self.document
            .children(node)
            .find(|child| self.svg(*child).is_some_and(|e| is_drawn(&e.name) && is_wanted(e)))
    }
}

/// Whether an element with this name can have a transform.
pub fn is_transformable(name: &str) -> bool {
    is_drawn(name) || matches!(name, "clipPath" | "linearGradient" | "radialGradient" | "pattern")
}

pub fn is_drawn(name: &str) -> bool {
    matches!(name, "svg" | "g" | "a" | "switch" | "use" | "text" | "image" | "foreignObject")
        || shapes::is_shape(name)
}

impl<'a, 's> Painter<'a, 's> {
    pub fn new(scene: &'s Scene<'a>) -> Self {
        Self { scene, out: Vec::new(), open: Vec::new(), depth: 0, left: MAX_ELEMENTS }
    }

    /// Runs `draw` while an element is marked as being drawn. Those that would
    /// be part of themselves do not show.
    pub fn within<T>(&mut self, node: NodeId, draw: impl FnOnce(&mut Self) -> T) -> Option<T> {
        if self.open.contains(&node) || self.open.len() >= MAX_OPEN {
            return None;
        }
        self.open.push(node);
        let result = draw(self);
        self.open.pop();
        Some(result)
    }

    /// What `draw` draws, on its own.
    pub fn apart(&mut self, draw: impl FnOnce(&mut Self)) -> Vec<DisplayItem> {
        let around = std::mem::take(&mut self.out);
        draw(self);
        std::mem::replace(&mut self.out, around)
    }

    pub fn children(&mut self, node: NodeId, view: View, paints: Option<&Paints>) {
        if self.depth >= MAX_DEPTH {
            return;
        }
        self.depth += 1;
        for child in self.scene.document.children(node) {
            self.element(child, view, paints, None);
        }
        self.depth -= 1;
    }

    /// `used` is the size from a `<use>` element that shows this one.
    pub fn element(
        &mut self,
        node: NodeId,
        view: View,
        paints: Option<&Paints>,
        used: Option<[Option<f32>; 2]>,
    ) {
        let Some(element) = self.scene.svg(node) else { return };
        let is_symbol = element.name == "symbol" && used.is_some();
        let Some(style) = view.styles.get(&node) else { return };
        if self.left == 0 || !(is_drawn(&element.name) || is_symbol) || !is_wanted(element) {
            return;
        }
        if style.display == Display::None {
            return;
        }
        self.left -= 1;
        let mut view = view;
        if let Some(own) = self.scene.transform(node, style, view) {
            if invert(own).is_none() {
                return;
            }
            view = view.then(own);
        }
        let start = self.out.len();
        let has_effects = style.opacity < 1.0
            || style.blend_mode != BlendMode::Normal
            || style.isolated
            || style.will_change.isolates
            || style.clip_path.is_some()
            || style.mask.is_some()
            || style.filters.is_some()
            || style.backdrop_filters.is_some();
        let pushed = match has_effects {
            true => self.effects(node, style, &mut view),
            false => Some(0),
        };
        let Some(pushed) = pushed else {
            self.out.truncate(start);
            return;
        };
        self.content(node, element, style, view, paints, used);
        if let Some(outline) = style.outline.as_deref()
            && style.visible
        {
            self.outline(node, style, outline, view);
        }
        if pushed == 1 && self.fold(start) {
            return;
        }
        self.out.extend((0..pushed).map(|_| DisplayItem::Pop));
    }

    /// Draws a line around the box of an element.
    fn outline(&mut self, node: NodeId, style: &ComputedStyle, outline: &Outline, view: View) {
        let Some([x, y, width, height]) = self.scene.bounds(node, view, true) else { return };
        if outline.width <= 0.0 || outline.style == BorderStyle::None {
            return;
        }
        // Not further in than the middle.
        let reach = (outline.width + outline.offset).max(outline.width - width.min(height) / 2.0);
        self.out.extend([
            DisplayItem::PushTransform(view.matrix),
            DisplayItem::Border {
                rect: [x - reach, y - reach, width + 2.0 * reach, height + 2.0 * reach],
                radii: Default::default(),
                widths: [outline.width; 4],
                colors: [outline.color.unwrap_or(style.color); 4],
                styles: [outline.style; 4],
            },
            DisplayItem::Pop,
        ]);
    }

    /// Turns the opacity of a group into that of the only thing in it.
    fn fold(&mut self, start: usize) -> bool {
        let [DisplayItem::PushOpacity(opacity), item] = &mut self.out[start..] else { return false };
        let opacity = *opacity;
        match item {
            DisplayItem::Path { fill: Some(brush), stroke: None, .. }
            | DisplayItem::Path { fill: None, stroke: Some(Stroke { brush, .. }), .. } => {
                *brush = faded(brush.clone(), opacity);
            }
            _ => return false,
        }
        self.out.remove(start);
        true
    }

    /// Starts groups for what happens to an element as a whole. Returns how
    /// many there are, or `None` if nothing is left of it.
    fn effects(&mut self, node: NodeId, style: &ComputedStyle, view: &mut View) -> Option<usize> {
        let start = self.out.len();
        let pushes = |painter: &Self| painter.out[start..].iter().filter(|item| item.is_push()).count();
        if style.blend_mode != BlendMode::Normal || style.isolated || style.will_change.isolates {
            self.out.push(DisplayItem::PushBlend(style.blend_mode));
        }
        if style.opacity <= 0.0 {
            return None;
        }
        if style.opacity < 1.0 {
            self.out.push(DisplayItem::PushOpacity(style.opacity));
        }
        if let Some(mask) = style.mask.as_ref().filter(|mask| mask.is_visible()) {
            let mut layers = Vec::new();
            for layer in (0..mask.images.len()).filter_map(|index| mask.layer(index)) {
                let address = match layer.image {
                    Image::None => continue,
                    Image::Url(address) if address.contains('#') => Some(address),
                    _ => None,
                };
                let area = self.scene.bounds(node, *view, false)?;
                let mut luminance = layer.mode == MaskMode::Luminance;
                if address.is_some_and(|address| self.scene.is_mask_off(node, address)) {
                    continue;
                }
                let own = address.and_then(|address| self.scene.refer(node, address, "mask"));
                let element = match (own, address) {
                    (Some((mask, _)), _) => match self.mask_layer(mask, area, view.viewport, view.matrix) {
                        Some(element) => Some(element),
                        None => continue,
                    },
                    (None, Some(address)) if address.starts_with('#') => continue,
                    (None, Some(address)) => {
                        let (viewport, matrix) = (view.viewport, view.matrix);
                        let drawn = self.scene.with(node, address, Some("mask"), |scene, mask, _| {
                            Painter::new(scene).mask_layer(mask, area, viewport, matrix)
                        });
                        drawn.flatten()
                    }
                    (None, None) => None,
                };
                let items = match element {
                    Some((items, brightness)) => {
                        luminance |= brightness && layer.mode == MaskMode::MatchSource;
                        items
                    }
                    None => match self.picture_layer(&layer, node, *view) {
                        // Nothing would be left without the only one.
                        (_, false) if mask.images.len() == 1 => continue,
                        (items, _) => items,
                    },
                };
                layers.push(MaskLayer { items, luminance, composite: layer.composite });
            }
            if !layers.is_empty() {
                self.out.push(DisplayItem::PushMask(layers.into()));
            }
        }
        if let Some(clip) = &style.clip_path
            && let Some(clip) = clip::of_shape(self.scene, clip, node, *view)
        {
            clip.push(view.matrix, &mut self.out);
        }
        let own = pushes(self);
        if let Some(filters) = &style.filters {
            let area = self.scene.bounds(node, *view, false);
            let name = self.scene.svg(node).map_or("", |element| &element.name);
            let is_empty = area.is_none_or(|[_, _, width, height]| match name {
                "rect" | "circle" | "ellipse" | "image" => width <= 0.0 || height <= 0.0,
                _ => width <= 0.0 && height <= 0.0,
            });
            if is_empty && (shapes::is_shape(name) || name == "image") {
                return None;
            }
            self.filters(node, filters, style.color, (area, false), *view);
        }
        let pushed = pushes(self);
        if let Some(filters) = style.backdrop_filters.as_ref().filter(|_| style.visible) {
            self.backdrop(node, filters, style.color, own, *view);
        }
        Some(pushed)
    }

    /// Filters what is behind an element with `own` groups for itself.
    fn backdrop(&mut self, node: NodeId, filters: &Arc<[Filter<f32>]>, color: Color, own: usize, view: View) {
        // The boxes in a `<foreignObject>` do this themselves.
        let is_box = self.scene.svg(node).is_some_and(|element| element.name == "foreignObject");
        let Some(rect) = self.scene.bounds(node, view, false).filter(|_| !is_box) else { return };
        let mut groups = Vec::new();
        if filters.iter().any(|filter| matches!(filter, Filter::Reference(_))) {
            // Those made of elements need more than a list.
            push_filters(self.scene, node, filters, color, (rect, false), &mut groups);
            if groups.is_empty() {
                return;
            }
        }
        let (radii, filters, groups) = (Default::default(), colored(filters, color), groups.into());
        self.out.extend([
            DisplayItem::PushTransform(view.matrix),
            DisplayItem::Backdrop { rect, radii, filters, groups, own: own + 1 },
            DisplayItem::Pop,
        ]);
    }

    /// A layer of a mask that is a picture.
    fn picture_layer(&self, layer: &Layer, node: NodeId, view: View) -> (Vec<DisplayItem>, bool) {
        let bounds = |strokes: bool| self.scene.bounds(node, view, strokes).unwrap_or_default();
        let area = |area: BoxArea| match area {
            BoxArea::Border | BoxArea::Stroke | BoxArea::BorderArea | BoxArea::BorderAreaText => bounds(true),
            BoxArea::Padding | BoxArea::Content | BoxArea::Fill => bounds(false),
            BoxArea::View => [0.0, 0.0, view.viewport[0], view.viewport[1]],
            // Larger than anything that shows.
            BoxArea::All | BoxArea::Text => [-1e5, -1e5, 2e5, 2e5],
        };
        let mut items = vec![DisplayItem::PushTransform(view.matrix)];
        let is_there = self.scene.host().draw_layer(layer, area(layer.origin), area(layer.clip), &mut items);
        items.push(DisplayItem::Pop);
        (items, is_there)
    }

    fn content(
        &mut self,
        node: NodeId,
        element: &Element,
        style: &Rc<ComputedStyle>,
        view: View,
        paints: Option<&Paints>,
        used: Option<[Option<f32>; 2]>,
    ) {
        match element.name.as_str() {
            "g" | "a" => self.children(node, view, paints),
            "switch" => {
                if let Some(child) = self.scene.chosen(node) {
                    self.element(child, view, paints, None);
                }
            }
            "svg" | "symbol" => {
                let size = used.unwrap_or_default();
                let Some(viewport) = self.scene.viewport(element, style, view.viewport, size) else { return };
                self.within_viewport(style, view, &viewport, |painter, view| {
                    painter.children(node, view, paints);
                });
            }
            "use" => {
                let own = self.scene;
                own.instance(node, element, style, view.viewport, |scene, shown| {
                    let area = || own.bounds(node, view, false);
                    let paints =
                        Paints { node, style, view, area: &area, outer: paints, found: Default::default() };
                    let view = View { styles: &shown.styles, ..view.then(shown.matrix) };
                    if std::ptr::eq(scene.document, own.document) {
                        self.within(shown.node, |painter| {
                            painter.element(shown.node, view, Some(&paints), Some(shown.size));
                        });
                        return;
                    }
                    // Addresses in them are from this document.
                    paints.found.iter().zip([P::Fill, P::Stroke]).for_each(|(found, property)| {
                        _ = found.set(self.paint(node, style, property, &area, paints.view, paints.outer));
                    });
                    let mut painter = Painter { left: self.left, depth: self.depth, ..Painter::new(scene) };
                    painter.element(shown.node, view, Some(&paints), Some(shown.size));
                    self.left = painter.left;
                    self.out.append(&mut painter.out);
                });
            }
            "image" if style.visible => self.image(node, element, style, view),
            "foreignObject" => {
                let area = shapes::area(style, view.viewport, [0.0; 2]);
                if area[2] <= 0.0 || area[3] <= 0.0 {
                    return;
                }
                if self.scene.host().adds_boxes(view.styles) {
                    self.out.push(DisplayItem::Embedded(node.to_bits(), area));
                    return;
                }
                let [x, y, width, height] = area;
                self.out.push(DisplayItem::PushTransform(multiply(view.matrix, translation(x, y))));
                if style.clips_overflow() {
                    let (rect, radii) = ([0.0, 0.0, width, height], Default::default());
                    self.out.push(DisplayItem::PushClip { rect, radii });
                }
                let scene = Scene::new(self.scene.document, view.styles, self.scene.fonts, self.scene.host());
                self.scene.host().draw_boxes(&scene, node, [width, height], &mut self.out);
                self.out.extend((0..1 + usize::from(style.clips_overflow())).map(|_| DisplayItem::Pop));
            }
            "text" => self.text(node, view, paints),
            _ => self.shape(node, element, style, view, paints),
        }
    }

    /// Draws into a viewport, and hides what is outside of it.
    pub fn within_viewport(
        &mut self,
        style: &ComputedStyle,
        view: View,
        viewport: &Viewport,
        draw: impl FnOnce(&mut Self, View),
    ) {
        let inner = View { viewport: viewport.size, ..view.then(viewport.matrix) };
        let clips = style.overflow_x != Overflow::Visible;
        if clips {
            self.push_area(inner.matrix, viewport.area);
        }
        let start = self.out.len();
        draw(self, inner);
        if clips && self.out.len() == start {
            self.out.pop();
        } else if clips {
            self.out.push(DisplayItem::Pop);
        }
    }

    /// Clips to a rectangle that can be turned.
    pub fn push_area(&mut self, matrix: Matrix, area: Area) {
        let path = transform_path(matrix, &rounded(area, [[0.0; 2]; 4]));
        self.out.push(match (matrix, path.as_slice()) {
            ([sx, 0.0, 0.0, sy, dx, dy], _) if sx > 0.0 && sy > 0.0 => {
                let [x, y, width, height] = area;
                let rect = [x * sx + dx, y * sy + dy, width * sx, height * sy];
                DisplayItem::PushClip { rect, radii: Default::default() }
            }
            _ => DisplayItem::PushClipPath { path: path.into(), even_odd: false },
        });
    }

    fn image(&mut self, node: NodeId, element: &Element, style: &ComputedStyle, view: View) {
        let Some(mut natural) = self.scene.picture_host(node).picture_size(node) else { return };
        let area = self.scene.picture_area(node, style, view.viewport);
        for (axis, fills) in self.scene.picture_host(node).picture_fills(node).into_iter().enumerate() {
            if fills {
                natural[axis] = area[axis + 2];
            }
        }
        if area[2] <= 0.0 || area[3] <= 0.0 || natural[0] <= 0.0 || natural[1] <= 0.0 {
            return;
        }
        let ratio = element.shown_attr("preserveAspectRatio").unwrap_or("");
        let [sx, _, _, sy, x, y] = fit(ratio, [0.0, 0.0, natural[0], natural[1]], area);
        let placed = [x, y, natural[0] * sx, natural[1] * sy];
        let covers = placed[2] > area[2] + 1e-3 || placed[3] > area[3] + 1e-3;
        let clips = covers && style.overflow_x != Overflow::Visible;
        self.out.push(DisplayItem::PushTransform(view.matrix));
        if clips {
            self.out.push(DisplayItem::PushClip { rect: area, radii: Default::default() });
        }
        let is_sharp = style.has_sharp_pictures();
        self.scene.picture_host(node).draw_picture(node, placed, is_sharp, &mut self.out);
        let pushed = 1 + usize::from(clips);
        self.out.extend((0..pushed).map(|_| DisplayItem::Pop));
    }

    fn shape(
        &mut self,
        node: NodeId,
        element: &Element,
        style: &ComputedStyle,
        view: View,
        paints: Option<&Paints>,
    ) {
        let Some(path) = shapes::outline(self.scene, element, style, view.viewport) else { return };
        let path: Arc<[OutlineCommand]> = path.into();
        let area = || crate::bounds(&path);
        let track = || Track::new(&path).length();
        let mut brush = |property| {
            style.visible.then(|| self.brush(node, style, property, &area, view, paints)).flatten()
        };
        let (fill, stroke) = (brush(P::Fill), brush(P::Stroke));
        let stroke = stroke.zip(stroke_shape(self.scene, element, style, view.viewport, track));
        let even_odd = style.svg.word(P::FillRule) == "evenodd";
        let has_markers = P::MARKERS.iter().any(|marker| style.svg.url(*marker).is_some());
        for part in order(style) {
            match part {
                Part::Fill => self.fill(&path, even_odd, fill.clone(), view.matrix),
                Part::Stroke => {
                    if let Some((brush, shape)) = stroke.clone() {
                        self.stroke(style, &path, brush, shape, view.matrix);
                    }
                }
                Part::Markers if has_markers && style.visible => {
                    let found = Default::default();
                    let own = Paints { node, style, view, area: &area, outer: paints, found };
                    self.markers(element, &path, &own);
                }
                Part::Markers => {}
            }
        }
    }

    pub fn fill(
        &mut self,
        path: &Arc<[OutlineCommand]>,
        even_odd: bool,
        fill: Option<Brush>,
        matrix: Matrix,
    ) {
        if fill.is_some() {
            let path = path.clone();
            self.out.push(DisplayItem::Path { path, transform: matrix, fill, even_odd, stroke: None });
        }
    }

    pub fn stroke(
        &mut self,
        style: &ComputedStyle,
        path: &Arc<[OutlineCommand]>,
        brush: Brush,
        shape: StrokeShape,
        matrix: Matrix,
    ) {
        if style.svg.word(P::VectorEffect) == "non-scaling-stroke" {
            // As wide as it would be without any transform, but `zoom` is none.
            let [transform, inner] = without_transforms(style, matrix);
            let stroke = Some(Stroke { brush: moved(brush, inner), shape });
            let path = transform_path(inner, path).into();
            self.out.push(DisplayItem::Path { path, transform, fill: None, even_odd: false, stroke });
            return;
        }
        let stroke = Some(Stroke { brush, shape });
        // What was just filled can take its line along.
        if let Some(DisplayItem::Path { path: last, transform, stroke: none @ None, .. }) =
            self.out.last_mut()
            && Arc::ptr_eq(last, path)
            && *transform == matrix
        {
            *none = stroke;
            return;
        }
        let path = path.clone();
        self.out.push(DisplayItem::Path { path, transform: matrix, fill: None, even_odd: false, stroke });
    }

    /// What an element is filled with, or its line. `area` is the box around it.
    pub fn brush(
        &mut self,
        node: NodeId,
        style: &ComputedStyle,
        property: P,
        area: &dyn Fn() -> Option<Area>,
        view: View,
        paints: Option<&Paints>,
    ) -> Option<Brush> {
        let opacity = if property == P::Fill { P::FillOpacity } else { P::StrokeOpacity };
        let opacity = style.svg.number(opacity).unwrap_or(1.0);
        let brush = self.paint(node, style, property, area, view, paints)?;
        (opacity > 0.0).then(|| faded(brush, opacity))
    }

    /// The same without `fill-opacity` or `stroke-opacity`.
    pub fn paint(
        &mut self,
        node: NodeId,
        style: &ComputedStyle,
        property: P,
        area: &dyn Fn() -> Option<Area>,
        view: View,
        paints: Option<&Paints>,
    ) -> Option<Brush> {
        let plain = |painter: &mut Self, color: &SvgColor| match color {
            SvgColor::ContextFill => painter.context(paints?, P::Fill, view.matrix, style.text_paint()),
            SvgColor::ContextStroke => painter.context(paints?, P::Stroke, view.matrix, style.text_paint()),
            color => style.svg_paint(color).map(Brush::Color),
        };
        match style.svg.get(property) {
            None if property == P::Fill => plain(self, &SvgColor::Color(Color::BLACK)),
            None => None,
            Some(SvgValue::Color(color)) => plain(self, color),
            Some(SvgValue::Server(address, other)) => match self.server(node, address, area, view.viewport) {
                Some(brush) => brush,
                None => plain(self, other.as_ref()?),
            },
            Some(_) => None,
        }
    }

    /// A paint of the element around, in the units of `matrix`. `current` is
    /// what `currentcolor` is here.
    fn context(&mut self, paints: &Paints, property: P, matrix: Matrix, current: Color) -> Option<Brush> {
        let Paints { node, style, view, area, outer, found } = paints;
        if let Some(SvgValue::Color(SvgColor::Current)) = style.svg.get(property) {
            return Some(Brush::Color(current));
        }
        let found = &found[usize::from(property == P::Stroke)];
        if found.get().is_none() {
            _ = found.set(self.paint(*node, style, property, area, *view, *outer));
        }
        Some(match found.get()?.clone()? {
            Brush::Color(color) => Brush::Color(color),
            brush => moved(brush, multiply(invert(matrix)?, view.matrix)),
        })
    }
}

/// The parts of a shape, in the order that they are painted.
#[derive(Clone, Copy, PartialEq)]
pub enum Part {
    Fill,
    Stroke,
    Markers,
}

pub fn order(style: &ComputedStyle) -> [Part; 3] {
    let mut order = [Part::Fill, Part::Stroke, Part::Markers];
    let word = style.svg.word(P::PaintOrder);
    let part = |word: &str| match word {
        "stroke" => Part::Stroke,
        "markers" => Part::Markers,
        _ => Part::Fill,
    };
    for (index, word) in word.split(' ').enumerate().filter(|(_, word)| *word != "normal") {
        let at = order.iter().position(|p| *p == part(word)).unwrap_or(index);
        order[index..=at].rotate_right(1);
    }
    order
}

pub fn faded(brush: Brush, opacity: f32) -> Brush {
    if opacity >= 1.0 {
        return brush;
    }
    match brush {
        Brush::Color(color) => {
            Brush::Color(Color { a: (f32::from(color.a) * opacity.max(0.0)).round() as u8, ..color })
        }
        Brush::Gradient(gradient) => {
            let mut gradient = Arc::unwrap_or_clone(gradient);
            gradient.opacity *= opacity;
            Brush::Gradient(gradient.into())
        }
        Brush::Pattern(pattern) => {
            let mut pattern = Arc::unwrap_or_clone(pattern);
            // In steps like those of colors.
            pattern.opacity = (pattern.opacity * opacity * 255.0).round() / 255.0;
            Brush::Pattern(pattern.into())
        }
    }
}

/// The same brush for a path in the units around `matrix`.
pub fn moved(brush: Brush, matrix: Matrix) -> Brush {
    match brush {
        Brush::Color(color) => Brush::Color(color),
        Brush::Gradient(gradient) => {
            let mut gradient = Arc::unwrap_or_clone(gradient);
            gradient.transform = multiply(matrix, gradient.transform);
            Brush::Gradient(gradient.into())
        }
        Brush::Pattern(pattern) => {
            let mut pattern = Arc::unwrap_or_clone(pattern);
            pattern.transform = multiply(matrix, pattern.transform);
            Brush::Pattern(pattern.into())
        }
    }
}

fn is_zero(number: &str) -> bool {
    number.trim().parse() == Ok(0.0_f32)
}

/// The line of an element, if it has one. `length` is that of its path.
pub fn stroke_shape(
    scene: &Scene,
    element: &Element,
    style: &ComputedStyle,
    viewport: [f32; 2],
    length: impl Fn() -> f32,
) -> Option<StrokeShape> {
    let basis = diagonal(viewport);
    let width = style.svg.length(P::StrokeWidth, basis).unwrap_or(1.0);
    if width <= 0.0 {
        return None;
    }
    let dashes = match style.svg.get(P::StrokeDasharray) {
        // Every dash is as long as all of it then.
        Some(SvgValue::Lengths(_)) if element.shown_attr("pathLength").is_some_and(is_zero) => None,
        Some(SvgValue::Lengths(lengths)) => {
            let stretch = scene.stretch_of(element, length);
            let lengths: Vec<f32> = lengths.iter().map(|n| n.resolve(basis) * stretch).collect();
            let offset = style.svg.length(P::StrokeDashoffset, basis).unwrap_or(0.0) * stretch;
            lengths.iter().any(|n| *n > 0.0).then_some((lengths, offset))
        }
        _ => None,
    };
    Some(StrokeShape {
        width,
        cap: match style.svg.word(P::StrokeLinecap) {
            "round" => LineCap::Round,
            "square" => LineCap::Square,
            _ => LineCap::Butt,
        },
        join: match style.svg.word(P::StrokeLinejoin) {
            "round" => LineJoin::Round,
            "bevel" => LineJoin::Bevel,
            "miter-clip" => LineJoin::MiterClip,
            _ => LineJoin::Miter,
        },
        miter_limit: style.svg.number(P::StrokeMiterlimit).unwrap_or(4.0),
        dashes,
    })
}

impl Scene<'_> {
    /// The area of an `<image>`: <https://svgwg.org/svg2-draft/geometry.html#Sizing>
    pub fn picture_area(&self, node: NodeId, style: &ComputedStyle, viewport: [f32; 2]) -> Area {
        let natural = self.picture_host(node).picture_size(node).unwrap_or_default();
        let [width, height] = natural;
        let own = [style.width.resolve(viewport[0]), style.height.resolve(viewport[1])];
        if self.picture_host(node).picture_fills(node) != [false; 2] {
            return shapes::area(style, viewport, natural);
        }
        let auto = match own {
            [Some(across), None] if width > 0.0 => [across, across * height / width],
            [None, Some(down)] if height > 0.0 => [down * width / height, down],
            _ => natural,
        };
        shapes::area(style, viewport, auto)
    }

    /// The box around an element in its own units, with the lines around
    /// shapes if `strokes`: <https://svgwg.org/svg2-draft/coords.html#BoundingBoxes>
    pub fn bounds(&self, node: NodeId, view: View, strokes: bool) -> Option<Area> {
        self.bounds_of(node, view, strokes, None, 0)
    }

    /// The same for an element inside of one that is this deep, in the units
    /// of that one.
    fn child_bounds(
        &self,
        node: NodeId,
        view: View,
        strokes: bool,
        used: Option<[Option<f32>; 2]>,
        depth: usize,
    ) -> Option<Area> {
        let style = view.styles.get(&node)?;
        let name = &self.svg(node)?.name;
        if !is_drawn(name) && !(name == "symbol" && used.is_some()) {
            return None;
        }
        let area = self.bounds_of(node, view, strokes, used, depth + 1)?;
        // Those that are not drawn do not count.
        let is_flat = area[2] <= 0.0 || area[3] <= 0.0;
        if is_flat && matches!(name.as_str(), "rect" | "circle" | "ellipse" | "image" | "foreignObject") {
            return None;
        }
        Some(match self.transform(node, style, view) {
            Some(own) => crate::measure::transform_area(own, area),
            None => area,
        })
    }

    fn bounds_of(
        &self,
        node: NodeId,
        view: View,
        strokes: bool,
        used: Option<[Option<f32>; 2]>,
        depth: usize,
    ) -> Option<Area> {
        let element = self.svg(node)?;
        let style = view.styles.get(&node).filter(|style| style.display != Display::None)?;
        if depth > MAX_DEPTH {
            return None;
        }
        let of_child = |child: NodeId, view: View, used: Option<[Option<f32>; 2]>| {
            self.child_bounds(child, view, strokes, used, depth)
        };
        let of_children = |view: View| {
            let children = self.document.children(node);
            children
                .filter_map(|child| of_child(child, view, None))
                .fold(None, |a, b| crate::union(a, Some(b)))
        };
        match element.name.as_str() {
            "g" | "a" | "clipPath" | "mask" | "pattern" | "marker" | "defs" => of_children(view),
            "switch" => of_child(self.chosen(node)?, view, None),
            "svg" | "symbol" => {
                let viewport = self.viewport(element, style, view.viewport, used.unwrap_or_default())?;
                let inside = of_children(View { viewport: viewport.size, ..view })?;
                Some(crate::measure::transform_area(viewport.matrix, inside))
            }
            "use" => {
                if depth > MAX_OPEN {
                    return None;
                }
                self.instance(node, element, style, view.viewport, |scene, shown| {
                    let inner = View { styles: &shown.styles, ..view };
                    let area = scene.child_bounds(shown.node, inner, strokes, Some(shown.size), depth)?;
                    Some(crate::measure::transform_area(shown.matrix, area))
                })?
            }
            "image" => Some(self.picture_area(node, style, view.viewport)),
            "foreignObject" => Some(shapes::area(style, view.viewport, [0.0; 2])),
            "text" | "tspan" | "textPath" => {
                let area = self.text_layout(node, view)?.bounds(node)?;
                let grow = match strokes && crate::hits::is_lined(style) {
                    true => style.svg.length(P::StrokeWidth, diagonal(view.viewport)).unwrap_or(1.0) / 2.0,
                    false => 0.0,
                };
                Some([area[0] - grow, area[1] - grow, area[2] + 2.0 * grow, area[3] + 2.0 * grow])
            }
            _ => {
                let Some(path) = shapes::outline(self, element, style, view.viewport) else {
                    return shapes::empty_bounds(element, style, view.viewport);
                };
                let area = crate::bounds(&path);
                if !strokes || !crate::hits::is_lined(style) {
                    return area;
                }
                let shape = stroke_shape(self, element, style, view.viewport, || 0.0);
                let Some(shape) = shape.map(|shape| StrokeShape { dashes: None, ..shape }) else {
                    return area;
                };
                let line = spook_graphics::stroke_outline(&path, &shape, scale_of(view.matrix).max(1.0));
                crate::union(area, crate::bounds(&line))
            }
        }
    }
}

/// A scale that makes a unit as large as `size`.
pub fn unit(size: f32) -> Matrix {
    scaling(size, size)
}
