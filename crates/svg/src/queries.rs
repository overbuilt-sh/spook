//! What scripts ask about elements:
//! <https://svgwg.org/svg2-draft/types.html#InterfaceSVGGraphicsElement>

use crate::clip;
use crate::hits;
use crate::matrix::{IDENTITY, Matrix, multiply, place, scaling, transform_path, translation};
use crate::measure::{Area, Track, contains, touches};
use crate::paint::{is_drawn, stroke_shape};
use crate::scene::{Scene, View, Viewport, is_wanted, view_box};
use crate::shapes;
use spook_css::svg::SvgProperty as P;
use spook_css::{Display, PointerEvents};
use spook_dom::{Document, Namespace, NodeId};
use spook_text::OutlineCommand;

/// Where an element is in the SVG elements around it.
pub struct Placed<'s> {
    /// The outermost `<svg>`, or the topmost element if there is none.
    pub outermost: NodeId,
    /// From around the element to around the outermost one.
    pub view: View<'s>,
    /// From in the element to around the outermost one.
    pub inner: Matrix,
    /// From in the element to around the `<svg>` that it is in.
    pub nearest: Matrix,
    /// What percentages in the element refer to.
    pub viewport: [f32; 2],
}

impl<'s> Placed<'s> {
    /// The view for what is in the element.
    pub fn content(&self, scene: &'s Scene) -> View<'s> {
        View { matrix: self.inner, viewport: self.viewport, styles: scene.styles }
    }
}

/// Where a letter is. All in the units of the text.
pub struct Letter {
    pub start: [f32; 2],
    pub end: [f32; 2],
    pub area: Area,
    /// The corners of the same as it is turned.
    pub corners: [[f32; 2]; 4],
    /// In radians.
    pub angle: f32,
    /// How far the next one is. Zero for a part of the letter before it.
    pub advance: f32,
    /// The text node that it is from, and its place there in UTF-16 units.
    pub origin: (NodeId, usize),
}

/// The outermost `<svg>` that an element is in, or the topmost element.
pub fn outermost(document: &Document, node: NodeId) -> NodeId {
    chain(document, node).last().copied().unwrap_or(node)
}

/// An element and the ones around it.
fn chain(document: &Document, node: NodeId) -> Vec<NodeId> {
    let mut chain = vec![node];
    let around = document.ancestors(node).filter(|other| *other != node);
    chain.extend(around.take_while(|node| {
        // What is in a `<foreignObject>` starts anew.
        let element = document.element(*node).filter(|e| e.namespace == Namespace::Svg);
        element.is_some_and(|element| element.name != "foreignObject")
    }));
    chain
}

/// How much larger lines are when their outlines are made, for more detail.
const FINE: f32 = 20.0;

impl Scene<'_> {
    /// Whether an element is drawn at all, by itself and not by a `<use>`.
    pub fn is_rendered(&self, node: NodeId) -> bool {
        let is_inner = |name: &str| matches!(name, "tspan" | "textPath");
        chain(self.document, node).into_iter().all(|node| {
            let Some((element, style)) = self.svg(node).zip(self.styles.get(&node)) else { return false };
            let around = self
                .document
                .parent(node)
                .filter(|parent| self.svg(*parent).is_some_and(|element| element.name == "switch"));
            (is_drawn(&element.name) || is_inner(&element.name))
                && style.display != Display::None
                && is_wanted(element)
                && around.is_none_or(|parent| self.chosen(parent) == Some(node))
        })
    }

    /// Finds the place of an element, given the area of the outermost `<svg>`.
    pub fn placed(&self, target: NodeId, area: Area) -> Option<Placed<'_>> {
        let mut chain = chain(self.document, target);
        let outermost = chain.pop()?;
        let around = View { matrix: IDENTITY, viewport: [area[2], area[3]], styles: self.styles };
        let element = self.svg(outermost)?;
        let mut placed =
            Placed { outermost, view: around, inner: IDENTITY, nearest: IDENTITY, viewport: around.viewport };
        // Around what comes next.
        let mut view = around;
        if element.name == "svg" {
            let viewport = self.outer_viewport(outermost, element, area);
            let viewport = viewport.unwrap_or_else(|| empty(element, area));
            view = View { viewport: viewport.size, ..view.then(viewport.matrix) };
        } else if let Some(own) = self.styles.get(&outermost).and_then(|s| self.transform(outermost, s, view))
        {
            view = view.then(own);
        }
        // The element itself does not know that it is drawn larger.
        let own = scaling(1.0 / self.zoom(outermost), 1.0 / self.zoom(outermost));
        (placed.inner, placed.nearest, placed.viewport) =
            (view.matrix, multiply(own, view.matrix), view.viewport);
        for node in chain.into_iter().rev() {
            let (element, style) = (self.svg(node)?, self.styles.get(&node)?);
            placed.view = view;
            let mut own = self.transform(node, style, view).unwrap_or(IDENTITY);
            if element.name == "svg" {
                let viewport = self.viewport(element, style, view.viewport, [None; 2]);
                let viewport =
                    viewport.unwrap_or_else(|| empty(element, shapes::area(style, view.viewport, [0.0; 2])));
                own = multiply(own, viewport.matrix);
                view.viewport = viewport.size;
            }
            view = view.then(own);
            (placed.inner, placed.viewport) = (view.matrix, view.viewport);
            // An `<svg>` counts as being in the one around it.
            let starts = element.name == "svg" && node != target;
            placed.nearest = if starts { own } else { multiply(placed.nearest, own) };
        }
        Some(placed)
    }

    /// The size of a `<foreignObject>`, and the way from its corner to that of
    /// the outermost `<svg>`, whose size is given.
    pub fn foreign(&self, node: NodeId, [width, height]: [f32; 2]) -> Option<([f32; 2], Matrix)> {
        if !self.is_rendered(node) {
            return None;
        }
        let placed = self.placed(node, [0.0, 0.0, width, height])?;
        let [x, y, width, height] = shapes::area(self.styles.get(&node)?, placed.view.viewport, [0.0; 2]);
        let matrix = multiply(placed.inner, translation(x, y));
        (width > 0.0 && height > 0.0).then_some(([width, height], matrix))
    }

    /// The box around an element as scripts see it, which is empty for what
    /// has no size.
    pub fn script_bounds(&self, node: NodeId, view: View, strokes: bool) -> Area {
        let Some(element) = self.svg(node) else { return Area::default() };
        let is_empty = match element.name.as_str() {
            "symbol" => true,
            name if shapes::is_shape(name) => self.outline(node, view).is_empty(),
            _ => false,
        };
        if is_empty {
            return Area::default();
        }
        let area = self.bounds(node, view, strokes).unwrap_or_default();
        let is_flat =
            matches!(element.name.as_str(), "image" | "foreignObject") && area[2].min(area[3]) <= 0.0;
        if is_flat { Area::default() } else { area }
    }

    /// The outline of a shape. Empty if there is nothing to draw.
    pub fn outline(&self, node: NodeId, view: View) -> Vec<OutlineCommand> {
        let parts = self.svg(node).zip(self.styles.get(&node));
        parts
            .and_then(|(element, style)| shapes::outline(self, element, style, view.viewport))
            .unwrap_or_default()
    }

    /// Whether a point is in a shape, or on its line.
    pub fn contains(&self, node: NodeId, placed: &Placed, point: [f32; 2], on_line: bool) -> bool {
        let (view, matrix) = (placed.view, placed.inner);
        let Some((element, style)) = self.svg(node).zip(self.styles.get(&node)) else { return false };
        let path = self.outline(node, view);
        if !on_line {
            return touches(&path, style.svg.word(P::FillRule) == "evenodd", point);
        }
        let length = || Track::new(&path).length();
        let shape = stroke_shape(self, element, style, view.viewport, length);
        let scaled = style.svg.word(P::VectorEffect) == "non-scaling-stroke";
        shape.is_some_and(|shape| {
            let (path, point) = match scaled {
                true => (transform_path(matrix, &path), place(matrix, point)),
                false => (path.clone(), point),
            };
            contains(&spook_graphics::stroke_outline(&path, &shape, FINE), false, point)
        })
    }

    /// The letters of a `<text>` or an element in it, by UTF-16 unit. Those
    /// that are not drawn are `None`.
    pub fn letters(&self, node: NodeId, view: View) -> Vec<Option<Letter>> {
        let Some(layout) = self.text_layout(node, view) else { return Vec::new() };
        let Some(range) = layout.letters(node) else { return Vec::new() };
        let mut found = Vec::new();
        for index in range {
            let piece = layout.pieces.iter().find(|piece| piece.letters.contains(&index));
            let letter = |is_first: bool| {
                let piece = piece?;
                let cell = piece.cells[index - piece.letters.start];
                let (from, to, angle) = piece.letter(index);
                let is_first = is_first && cell.first == index;
                Some(Letter {
                    start: from,
                    end: to,
                    area: piece.area(index..index + 1)?,
                    corners: piece.corners(index),
                    angle,
                    origin: layout.origins[index],
                    advance: if is_first { (cell.right - cell.left) * piece.stretch() } else { 0.0 },
                })
            };
            let units = layout.units[index + 1] - layout.units[index];
            found.extend((0..units).map(|unit| letter(unit == 0)));
        }
        found
    }

    /// The elements in an `<svg>` that an area touches, or that are all in it
    /// if `enclosed`. The area is in the units of the content of the `<svg>`.
    pub fn touching(&self, svg: NodeId, view: View, area: Area, enclosed: bool) -> Vec<NodeId> {
        let mut search = Search { scene: self, area, enclosed, found: Vec::new() };
        let view = View { matrix: IDENTITY, ..view };
        for child in self.document.children(svg) {
            search.element(child, view, None, 0);
        }
        search.found
    }
}

/// The viewport of an `<svg>` that has no size.
fn empty(element: &spook_dom::Element, [x, y, width, height]: Area) -> Viewport {
    let size = view_box(element).map_or([width.max(0.0), height.max(0.0)], |b| [b[2], b[3]]);
    Viewport { matrix: translation(x, y), size, area: [0.0; 4] }
}

fn overlap(a: Area, b: Area) -> bool {
    a[0] < b[0] + b[2] && a[1] < b[1] + b[3] && b[0] < a[0] + a[2] && b[1] < a[1] + a[3]
}

struct Search<'a, 's> {
    scene: &'s Scene<'a>,
    area: Area,
    enclosed: bool,
    found: Vec<NodeId>,
}

impl Search<'_, '_> {
    /// `used` is for what a `<use>` element shows: the element that is found
    /// instead, and its size.
    fn element(
        &mut self,
        node: NodeId,
        mut view: View,
        used: Option<(NodeId, [Option<f32>; 2])>,
        depth: usize,
    ) {
        let Some((element, style)) = self.scene.svg(node).zip(view.styles.get(&node)) else { return };
        let is_symbol = element.name == "symbol" && used.is_some();
        if depth > 64
            || !(is_drawn(&element.name) || is_symbol)
            || !is_wanted(element)
            || style.display == Display::None
        {
            return;
        }
        if let Some(own) = self.scene.transform(node, style, view) {
            view = view.then(own);
        }
        // An area that a clip hides cannot be touched.
        if !self.enclosed
            && let Some(clip) = &style.clip_path
            && let Some(clip) = clip::of_shape(self.scene, clip, node, view)
            && !clip
                .bounds()
                .is_some_and(|b| overlap(crate::measure::transform_area(view.matrix, b), self.area))
        {
            return;
        }
        let user = used.map(|(user, _)| (user, [None; 2]));
        let is_found = match element.name.as_str() {
            "g" | "a" => {
                for child in self.scene.document.children(node) {
                    self.element(child, view, user, depth + 1);
                }
                return;
            }
            "switch" => {
                if let Some(child) = self.scene.chosen(node) {
                    self.element(child, view, user, depth + 1);
                }
                return;
            }
            "svg" | "symbol" => {
                let size = used.map(|(_, size)| size).unwrap_or_default();
                let Some(viewport) = self.scene.viewport(element, style, view.viewport, size) else { return };
                let view = View { viewport: viewport.size, ..view.then(viewport.matrix) };
                for child in self.scene.document.children(node) {
                    self.element(child, view, user, depth + 1);
                }
                return;
            }
            "use" => {
                let user = used.map_or(node, |(user, _)| user);
                let own = self.scene;
                own.instance(node, element, style, view.viewport, |scene, shown| {
                    // Known gap: what is from other documents.
                    if std::ptr::eq(scene.document, own.document) {
                        let view = View { styles: &shown.styles, ..view.then(shown.matrix) };
                        self.element(shown.node, view, Some((user, shown.size)), depth + 1);
                    }
                });
                return;
            }
            _ if style.pointer_events == PointerEvents::None => false,
            "text" | "image" | "foreignObject" => {
                let bounds = self.scene.bounds(node, view, false);
                bounds
                    .is_some_and(|b| self.takes(&crate::path::rounded(b, [[0.0; 2]; 4]), false, view.matrix))
            }
            _ => shapes::outline(self.scene, element, style, view.viewport).is_some_and(|path| {
                let filled = hits::is_filled(style) && {
                    let even_odd = style.svg.word(P::FillRule) == "evenodd";
                    self.takes(&path, even_odd, view.matrix)
                };
                let line = || {
                    let length = || Track::new(&path).length();
                    let shape = stroke_shape(self.scene, element, style, view.viewport, length)?;
                    Some(spook_graphics::stroke_outline(&path, &shape, 1.0))
                };
                let lined = hits::is_lined(style).then(line).flatten();
                match (self.enclosed, lined) {
                    (true, Some(line)) => self.takes(&line, false, view.matrix),
                    (_, line) => filled || line.is_some_and(|line| self.takes(&line, false, view.matrix)),
                }
            }),
        };
        let node = used.map_or(node, |(user, _)| user);
        if is_found && !self.found.contains(&node) {
            self.found.push(node);
        }
    }

    /// Whether an outline is in the area, or touches it.
    fn takes(&self, path: &[OutlineCommand], even_odd: bool, matrix: Matrix) -> bool {
        let path = transform_path(matrix, path);
        let Some([x, y, width, height]) = crate::bounds(&path) else { return false };
        let [left, top, across, down] = self.area;
        if self.enclosed {
            return x >= left && y >= top && x + width <= left + across && y + height <= top + down;
        }
        if !overlap([x, y, width, height], self.area) {
            return false;
        }
        contains(&path, even_odd, [left, top]) || Track::new(&path).crosses(self.area)
    }
}
