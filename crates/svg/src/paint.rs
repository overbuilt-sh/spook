//! Drawing elements in order: <https://svgwg.org/svg2-draft/render.html>

use crate::clip;
use crate::matrix::{IDENTITY, Matrix, invert, multiply, scale_of, scaling, transform_path, translation};
use crate::measure::{Area, Track};
use crate::path::rounded;
use crate::scene::{Scene, View, Viewport, diagonal, fit, href, is_wanted};
use crate::shapes;
use spook_css::background::MaskMode;
use spook_css::filter::BlendMode;
use spook_css::image::Image;
use spook_css::svg::{SvgColor, SvgProperty as P, SvgValue};
use spook_css::{Color, ComputedStyle, Display, Overflow, StyleMap};
use spook_dom::{Element, NodeId};
use spook_graphics::{Brush, DisplayItem, LineCap, LineJoin, MaskLayer, Stroke, StrokeShape};
use spook_text::OutlineCommand;
use std::rc::Rc;
use std::sync::Arc;

/// How many elements are drawn at most, as those that refer to each other can
/// stand for any number.
pub const MAX_ELEMENTS: u32 = 200_000;
/// How deeply elements can refer to each other.
const MAX_OPEN: usize = 32;

/// What `context-fill` and `context-stroke` stand for, in the units of the
/// element that uses them.
#[derive(Clone)]
pub struct Paints {
    pub fill: Option<Brush>,
    pub stroke: Option<Brush>,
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
    let Some(viewport) = scene.fitted(element, area) else { return };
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
    pub fn instance(
        &self,
        node: NodeId,
        element: &Element,
        style: &Rc<ComputedStyle>,
        viewport: [f32; 2],
    ) -> Option<Instance> {
        let target = self.target(href(element)?)?;
        self.svg(target)?;
        let [x, y, ..] = shapes::area(style, viewport, [0.0; 2]);
        let size = [style.width.resolve(viewport[0]), style.height.resolve(viewport[1])];
        let styles = self.host.instance(node, target, style);
        Some(Instance { node: target, styles, matrix: translation(x, y), size })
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
        let transform = style.transform.as_ref().filter(|transform| !transform.is_none())?;
        let [width, height] = view.viewport;
        let area = match style.svg.word(P::TransformBox) {
            "fill-box" | "content-box" => self.bounds(node, view, false).unwrap_or_default(),
            "stroke-box" | "border-box" => self.bounds(node, view, true).unwrap_or_default(),
            _ => [0.0, 0.0, width, height],
        };
        Some(transform.shape_matrix(area))
    }

    /// The child of a `<switch>` that shows.
    pub fn chosen(&self, node: NodeId) -> Option<NodeId> {
        self.document.children(node).find(|child| self.svg(*child).is_some_and(is_wanted))
    }
}

pub fn is_drawn(name: &str) -> bool {
    matches!(name, "svg" | "g" | "a" | "switch" | "use" | "text" | "image" | "foreignObject")
        || shapes::is_shape(name)
}

impl<'a, 's> Painter<'a, 's> {
    pub fn new(scene: &'s Scene<'a>) -> Self {
        Self { scene, out: Vec::new(), open: Vec::new(), left: MAX_ELEMENTS }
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
        for child in self.scene.document.children(node) {
            self.element(child, view, paints, None);
        }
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
            || style.filters.is_some();
        let pushed = match has_effects {
            true => self.effects(node, style, &mut view),
            false => Some(0),
        };
        let Some(pushed) = pushed else {
            self.out.truncate(start);
            return;
        };
        self.content(node, element, style, view, paints, used);
        if pushed == 1 && self.fold(start) {
            return;
        }
        self.out.extend((0..pushed).map(|_| DisplayItem::Pop));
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
            for (index, image) in mask.images.iter().enumerate() {
                let Image::Url(address) = image else { continue };
                let Some((mask_node, _)) = self.scene.refer(address, "mask") else { continue };
                let area = self.scene.bounds(node, *view, false)?;
                let mode = mask.modes[index % mask.modes.len()];
                let composite = mask.composites[index % mask.composites.len()];
                let drawn = self.within(mask_node, |painter| {
                    let mut brightness = false;
                    let items = painter.apart(|painter| {
                        brightness = painter.mask(mask_node, area, view.viewport, view.matrix);
                    });
                    (items, brightness)
                });
                let Some((items, brightness)) = drawn else { continue };
                let luminance = mode == MaskMode::Luminance || brightness && mode == MaskMode::MatchSource;
                layers.push(MaskLayer { items, luminance, composite });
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
            self.filters(filters, area, *view);
        }
        Some(pushes(self))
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
                let Some(shown) = self.scene.instance(node, element, style, view.viewport) else { return };
                self.within(shown.node, |painter| {
                    let view = View { styles: &shown.styles, ..view.then(shown.matrix) };
                    painter.element(shown.node, view, paints, Some(shown.size));
                });
            }
            "image" if style.visible => self.image(node, element, style, view),
            "foreignObject" => {
                let area = shapes::area(style, view.viewport, [0.0; 2]);
                if area[2] <= 0.0 || area[3] <= 0.0 {
                    return;
                }
                let matrix = multiply(view.matrix, translation(area[0], area[1]));
                self.out.push(DisplayItem::PushTransform(matrix));
                let clips = style.overflow_x != Overflow::Visible;
                if clips {
                    let rect = [0.0, 0.0, area[2], area[3]];
                    self.out.push(DisplayItem::PushClip { rect, radii: Default::default() });
                }
                self.scene.host.draw_foreign(node, &mut self.out);
                self.out.extend((0..1 + usize::from(clips)).map(|_| DisplayItem::Pop));
            }
            "text" => self.text(node, view, paints),
            _ => self.shape(element, style, view, paints),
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
        let Some(natural) = self.scene.host.picture_size(node) else { return };
        let area = self.scene.picture_area(style, view.viewport, natural);
        if area[2] <= 0.0 || area[3] <= 0.0 || natural[0] <= 0.0 || natural[1] <= 0.0 {
            return;
        }
        let ratio = element.shown_attr("preserveAspectRatio").unwrap_or("");
        let [sx, _, _, sy, x, y] = fit(ratio, [0.0, 0.0, natural[0], natural[1]], area);
        let placed = [x, y, natural[0] * sx, natural[1] * sy];
        let stretches = (sx - sy).abs() > 1e-3 * sx;
        let covers = placed[2] > area[2] + 1e-3 || placed[3] > area[3] + 1e-3;
        let clips = covers && style.overflow_x != Overflow::Visible;
        self.out.push(DisplayItem::PushTransform(view.matrix));
        if clips {
            self.out.push(DisplayItem::PushClip { rect: area, radii: Default::default() });
        }
        if stretches {
            self.out.push(DisplayItem::PushTransform([sx, 0.0, 0.0, sy, x, y]));
            self.scene.host.draw_picture(node, [0.0, 0.0, natural[0], natural[1]], &mut self.out);
        } else {
            self.scene.host.draw_picture(node, placed, &mut self.out);
        }
        let pushed = 1 + usize::from(clips) + usize::from(stretches);
        self.out.extend((0..pushed).map(|_| DisplayItem::Pop));
    }

    fn shape(&mut self, element: &Element, style: &ComputedStyle, view: View, paints: Option<&Paints>) {
        let Some(path) = shapes::outline(self.scene, element, style, view.viewport) else { return };
        let path: Arc<[OutlineCommand]> = path.into();
        let area = || crate::bounds(&path);
        let track = || Track::new(&path).length();
        let mut brush = |property| {
            style.visible.then(|| self.brush(style, property, &area, view.viewport, paints)).flatten()
        };
        let (fill, stroke) = (brush(P::Fill), brush(P::Stroke));
        let stroke = stroke.zip(stroke_shape(self.scene, element, style, view.viewport, track));
        let even_odd = style.svg.word(P::FillRule) == "evenodd";
        let has_markers = P::MARKERS.iter().any(|marker| style.svg.url(*marker).is_some());
        let own = Paints { fill, stroke: stroke.as_ref().map(|(brush, _)| brush.clone()) };
        for part in order(style) {
            match part {
                Part::Fill => self.fill(&path, even_odd, own.fill.clone(), view.matrix),
                Part::Stroke => {
                    if let Some((brush, shape)) = stroke.clone() {
                        self.stroke(style, &path, brush, shape, view.matrix);
                    }
                }
                Part::Markers if has_markers && style.visible => {
                    self.markers(element, style, &path, view, &own);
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
            // As wide as it would be without any transform.
            let stroke = Some(Stroke { brush: moved(brush, matrix), shape });
            let (path, transform) = (transform_path(matrix, path).into(), IDENTITY);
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
        style: &ComputedStyle,
        property: P,
        area: &dyn Fn() -> Option<Area>,
        viewport: [f32; 2],
        paints: Option<&Paints>,
    ) -> Option<Brush> {
        let opacity = if property == P::Fill { P::FillOpacity } else { P::StrokeOpacity };
        let opacity = style.svg.number(opacity).unwrap_or(1.0);
        let plain = |color: &SvgColor| match color {
            SvgColor::ContextFill => paints?.fill.clone(),
            SvgColor::ContextStroke => paints?.stroke.clone(),
            color => color.resolve(style.color).map(Brush::Color),
        };
        let brush = match style.svg.get(property) {
            None if property == P::Fill => Brush::Color(Color::BLACK),
            None => return None,
            Some(SvgValue::Color(color)) => plain(color)?,
            Some(SvgValue::Server(address, other)) => {
                if let Some(brush) = self.server(address, area, viewport) {
                    brush?
                } else {
                    plain(other.as_ref()?)?
                }
            }
            Some(_) => return None,
        };
        (opacity > 0.0).then(|| faded(brush, opacity))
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
            pattern.opacity *= opacity;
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
    pub fn picture_area(&self, style: &ComputedStyle, viewport: [f32; 2], natural: [f32; 2]) -> Area {
        let [width, height] = natural;
        let own = [style.width.resolve(viewport[0]), style.height.resolve(viewport[1])];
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
        if depth > 256 {
            return None;
        }
        let of_child = |child: NodeId, view: View, used: Option<[Option<f32>; 2]>| {
            let style = view.styles.get(&child)?;
            let name = &self.svg(child)?.name;
            if !is_drawn(name) && !(name == "symbol" && used.is_some()) {
                return None;
            }
            let area = self.bounds_of(child, view, strokes, used, depth + 1)?;
            // Those that are not drawn do not count.
            let is_flat = area[2] <= 0.0 || area[3] <= 0.0;
            if is_flat && matches!(name.as_str(), "rect" | "circle" | "ellipse" | "image" | "foreignObject") {
                return None;
            }
            Some(match self.transform(child, style, view) {
                Some(own) => crate::measure::transform_area(own, area),
                None => area,
            })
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
                let shown = self.instance(node, element, style, view.viewport)?;
                let inner = View { styles: &shown.styles, ..view };
                let area = of_child(shown.node, inner, Some(shown.size))?;
                Some(crate::measure::transform_area(shown.matrix, area))
            }
            "image" => {
                let natural = self.host.picture_size(node).unwrap_or_default();
                Some(self.picture_area(style, view.viewport, natural))
            }
            "foreignObject" => Some(shapes::area(style, view.viewport, [0.0; 2])),
            "text" | "tspan" | "textPath" => {
                let area = self.text_layout(node, view)?.bounds(node)?;
                let grow = match strokes && style.svg.get(P::Stroke).is_some() {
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
                let has_line =
                    !matches!(style.svg.get(P::Stroke), None | Some(SvgValue::Color(SvgColor::None)));
                if !strokes || !has_line {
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
