//! Clips and masks: <https://drafts.fxtf.org/css-masking/>

use crate::matrix::{IDENTITY, Matrix, invert, multiply, place, transform_path, translation};
use crate::measure::{Area, contains};
use crate::paint::Painter;
use crate::path::{ellipse, rounded};
use crate::scene::{Scene, View, by_box, of_box, zoomed_at};
use crate::shapes;
use spook_css::shape::{BasicShape, ClipPath, ShapeBox};
use spook_css::svg::SvgProperty as P;
use spook_css::{Color, ComputedStyle, Display, LengthPercentage};
use spook_dom::{Element, NodeId};
use spook_graphics::{Brush, DisplayItem, MaskLayer};
use spook_text::OutlineCommand;
use std::sync::Arc;

/// What is left of something: all that is inside of any of the parts, and of
/// the clip around them.
#[derive(Clone, Default)]
pub struct Clip {
    parts: Vec<Part>,
    around: Option<Box<Clip>>,
}

#[derive(Clone)]
struct Part {
    path: Arc<[OutlineCommand]>,
    even_odd: bool,
    clip: Option<Clip>,
}

impl Clip {
    fn single(path: Vec<OutlineCommand>, even_odd: bool) -> Self {
        Self { parts: vec![Part { path: path.into(), even_odd, clip: None }], around: None }
    }

    /// Clips what follows. The coordinates are those around `matrix`. Returns
    /// how many items have to be taken back.
    pub fn push(&self, matrix: Matrix, out: &mut Vec<DisplayItem>) -> usize {
        let count = self.around.as_ref().map_or(0, |around| around.push(matrix, out));
        if let [Part { path, even_odd, clip: None }] = self.parts.as_slice() {
            let path = if matrix == IDENTITY { path.clone() } else { transform_path(matrix, path).into() };
            out.push(DisplayItem::PushClipPath { path, even_odd: *even_odd });
            return count + 1;
        }
        if self.parts.is_empty() {
            out.push(DisplayItem::PushClipPath { path: Arc::from([]), even_odd: false });
            return count + 1;
        }
        let mut items = Vec::new();
        for Part { path, even_odd, clip } in &self.parts {
            let pushed = clip.as_ref().map_or(0, |clip| clip.push(matrix, &mut items));
            items.push(DisplayItem::Path {
                path: path.clone(),
                transform: matrix,
                fill: Some(Brush::Color(Color::BLACK)),
                even_odd: *even_odd,
                stroke: None,
            });
            items.extend((0..pushed).map(|_| DisplayItem::Pop));
        }
        let composite = spook_css::background::Composite::Add;
        out.push(DisplayItem::PushMask([MaskLayer { items, luminance: false, composite }].into()));
        count + 1
    }

    /// The area that is left, at most.
    pub fn bounds(&self) -> Option<Area> {
        let parts = self.parts.iter().filter_map(|part| crate::bounds(&part.path));
        parts.fold(None, |a, b| crate::union(a, Some(b)))
    }

    pub fn contains(&self, point: [f32; 2]) -> bool {
        self.around.as_ref().is_none_or(|around| around.contains(point))
            && self.parts.iter().any(|part| {
                contains(&part.path, part.even_odd, point)
                    && part.clip.as_ref().is_none_or(|clip| clip.contains(point))
            })
    }
}

/// The outline of a shape in an area, and whether it goes by the even-odd
/// rule. `corners` are the radii of the area itself.
pub fn shape_outline(
    shape: Option<&BasicShape<LengthPercentage>>,
    [x, y, width, height]: Area,
    corners: [[f32; 2]; 4],
) -> (Vec<OutlineCommand>, bool) {
    let moved = |path: &[OutlineCommand]| transform_path(translation(x, y), path);
    let Some(shape) = shape else { return (rounded([x, y, width, height], corners), false) };
    if let Some(([left, top, across, down], radii)) = shape.rounded([width, height]) {
        let path = match shape {
            BasicShape::Ellipse { .. } => {
                let radii = [across / 2.0, down / 2.0];
                ellipse([left + radii[0], top + radii[1]], radii)
            }
            _ => rounded([left, top, across, down], radii),
        };
        return (moved(&path), false);
    }
    let (path, even_odd) = spook_layout::outlines::of_shape(shape, [width, height]).unwrap_or_default();
    (moved(&path), even_odd)
}

/// What `clip-path` leaves of an element, in the element's units. `None` if it
/// has no effect.
pub fn of_shape(scene: &Scene, clip: &ClipPath<LengthPercentage>, node: NodeId, view: View) -> Option<Clip> {
    if let Some(address) = &clip.url {
        let area = || scene.bounds(node, view, false).unwrap_or_default();
        return scene.with(node, address, Some("clipPath"), |scene, clip, element| {
            of_element(scene, clip, element, &area, view.viewport, &mut Vec::new())
        })?;
    }
    let area = match clip.area {
        ShapeBox::Content | ShapeBox::Padding => scene.bounds(node, view, false),
        ShapeBox::View => Some([0.0, 0.0, view.viewport[0], view.viewport[1]]),
        _ => scene.bounds(node, view, true),
    };
    let (path, even_odd) = shape_outline(clip.shape.as_ref(), area.unwrap_or_default(), Default::default());
    Some(Clip::single(path, even_odd))
}

/// The clip that a `<clipPath>` element is for something that is not from SVG,
/// around whose box coordinates start. `None` if there is no such element.
pub fn clip_element(scene: &Scene, from: NodeId, address: &str, [x, y, width, height]: Area) -> Option<Clip> {
    let zoom = scene.zoom(from);
    let size = [width / zoom, height / zoom];
    let area = || [0.0, 0.0, size[0], size[1]];
    let mut clip = scene.with(from, address, Some("clipPath"), |scene, node, element| {
        of_element(scene, node, element, &area, size, &mut Vec::new())
    })??;
    clip.transform(zoomed_at([x, y], zoom));
    Some(clip)
}

/// `None` for one that is in itself, which counts as if it was not there.
fn of_element(
    scene: &Scene,
    node: NodeId,
    element: &Element,
    area: &dyn Fn() -> Area,
    viewport: [f32; 2],
    open: &mut Vec<NodeId>,
) -> Option<Clip> {
    if open.contains(&node) || open.len() > 16 {
        return None;
    }
    let Some(style) = scene.styles.get(&node) else { return Some(Clip::default()) };
    open.push(node);
    let around = style.clip_path.as_ref().and_then(|own| {
        let (node, element) = scene.refer(node, own.url.as_deref()?, "clipPath")?;
        of_element(scene, node, element, area, viewport, open).map(Box::new)
    });
    let boxed = by_box(element, "clipPathUnits", false);
    let view = View { matrix: IDENTITY, viewport, styles: scene.styles };
    // Its transform is in the units around it, whatever those of its content are.
    let mut matrix = scene.transform(node, style, view).unwrap_or(IDENTITY);
    if boxed {
        matrix = multiply(matrix, of_box(area()));
    }
    let mut clip = Clip { parts: Vec::new(), around };
    for child in scene.document.children(node) {
        add(scene, child, view.then(matrix), None, open, &mut clip.parts);
    }
    open.pop();
    Some(clip)
}

/// Adds the outline of an element that is in a clip.
fn add(
    scene: &Scene,
    node: NodeId,
    view: View,
    around: Option<&Clip>,
    open: &mut Vec<NodeId>,
    parts: &mut Vec<Part>,
) {
    let Some(element) = scene.svg(node).filter(|element| crate::scene::is_wanted(element)) else { return };
    let Some(style) = view.styles.get(&node).filter(|style| style.display != Display::None) else { return };
    let own = scene.transform(node, style, view);
    let view = own.map_or(view, |own| view.then(own));
    let mut clip = own_clip(scene, node, style, view, open);
    if let Some(around) = around {
        clip = Some(match clip {
            Some(clip) => Clip { around: Some(Box::new(around.clone())), ..clip },
            None => around.clone(),
        });
    }
    let even_odd = style.svg.word(P::ClipRule) == "evenodd";
    let mut push = |path: Vec<OutlineCommand>| {
        let path = transform_path(view.matrix, &path).into();
        parts.push(Part { path, even_odd, clip: clip.clone() });
    };
    match element.name.as_str() {
        "use" => {
            scene.instance(node, element, style, view.viewport, |scene, shown| {
                // Only shapes and text count, and not groups of them.
                let name = scene.svg(shown.node).map(|element| element.name.as_str());
                if name.is_some_and(|name| name == "text" || shapes::is_shape(name)) {
                    let view = View { styles: &shown.styles, ..view.then(shown.matrix) };
                    add(scene, shown.node, view, clip.as_ref(), open, parts);
                }
            });
        }
        _ if !style.visible => {}
        "text" => {
            let Some(layout) = scene.text_layout(node, view) else { return };
            layout.pieces.iter().for_each(|piece| push(piece.outline(scene)));
        }
        _ => {
            if let Some(path) = shapes::outline(scene, element, style, view.viewport) {
                push(path);
            }
        }
    }
}

/// The clip of an element inside of a clip, in the units of what is clipped.
fn own_clip(
    scene: &Scene,
    node: NodeId,
    style: &ComputedStyle,
    view: View,
    open: &mut Vec<NodeId>,
) -> Option<Clip> {
    let own = style.clip_path.as_ref()?;
    let mut clip = match &own.url {
        Some(address) => {
            let area = || scene.bounds(node, view, false).unwrap_or_default();
            scene.with(node, address, Some("clipPath"), |scene, clip, element| {
                of_element(scene, clip, element, &area, view.viewport, open)
            })??
        }
        None => of_shape(scene, own, node, view)?,
    };
    clip.transform(view.matrix);
    Some(clip)
}

impl Clip {
    fn transform(&mut self, matrix: Matrix) {
        for part in &mut self.parts {
            part.path = transform_path(matrix, &part.path).into();
            if let Some(clip) = &mut part.clip {
                clip.transform(matrix);
            }
        }
        if let Some(around) = &mut self.around {
            around.transform(matrix);
        }
    }
}

/// Draws a `<mask>` element for something that is not from SVG, around whose
/// box coordinates start. Returns whether its brightness counts, and `None` if
/// there is no such element.
pub fn mask_element(
    scene: &Scene,
    from: NodeId,
    address: &str,
    [x, y, width, height]: Area,
    out: &mut Vec<DisplayItem>,
) -> Option<bool> {
    let zoom = scene.zoom(from);
    let matrix = zoomed_at([x, y], zoom);
    let [width, height] = [width / zoom, height / zoom];
    scene
        .with(from, address, Some("mask"), |scene, node, _| {
            Painter::new(scene).mask_layer(node, [0.0, 0.0, width, height], [width, height], matrix)
        })?
        .map(|(mut items, brightness)| {
            out.append(&mut items);
            brightness
        })
}

impl Painter<'_, '_> {
    /// What a `<mask>` element looks like for something in `area`, and whether
    /// its brightness counts. `None` if it would be part of itself.
    pub fn mask_layer(
        &mut self,
        node: NodeId,
        area: Area,
        viewport: [f32; 2],
        matrix: Matrix,
    ) -> Option<(Vec<DisplayItem>, bool)> {
        self.within(node, |painter| {
            let mut brightness = false;
            let items = painter.apart(|painter| brightness = painter.mask(node, area, viewport, matrix));
            (items, brightness)
        })
    }

    /// Draws a `<mask>` element for something in `area`, and returns whether
    /// its brightness counts.
    fn mask(&mut self, node: NodeId, area: Area, viewport: [f32; 2], matrix: Matrix) -> bool {
        let scene = self.scene;
        let (Some(element), Some(style)) = (scene.svg(node), scene.styles.get(&node)) else { return false };
        let boxed = by_box(element, "maskUnits", true);
        let basis = if boxed { [1.0; 2] } else { viewport };
        let side = |name: &str, default: f32, basis: f32| {
            scene.length(element, style, name, basis).unwrap_or(default * basis)
        };
        let mut region = [
            side("x", -0.1, basis[0]),
            side("y", -0.1, basis[1]),
            side("width", 1.2, basis[0]).max(0.0),
            side("height", 1.2, basis[1]).max(0.0),
        ];
        if boxed {
            let [x, y, width, height] = area;
            region = [x + region[0] * width, y + region[1] * height, region[2] * width, region[3] * height];
        }
        let brightness = style.svg.word(P::MaskType) != "alpha";
        if region[2] <= 0.0 || region[3] <= 0.0 {
            return brightness;
        }
        let view = View { matrix, viewport, styles: scene.styles };
        let mut pushed = 1;
        if let Some(clip) = &style.clip_path
            && let Some(address) = &clip.url
            && let Some((clip, element)) = scene.refer(node, address, "clipPath")
        {
            let clip = of_element(scene, clip, element, &|| area, viewport, &mut Vec::new());
            pushed += clip.map_or(0, |clip| clip.push(matrix, &mut self.out));
        }
        self.push_area(matrix, region);
        let view = match by_box(element, "maskContentUnits", false) {
            true => view.then(of_box(area)),
            false => view,
        };
        self.children(node, view, None);
        self.out.extend((0..pushed).map(|_| DisplayItem::Pop));
        brightness
    }
}

/// Moves a point from the units around a transform into those inside of it.
pub fn into(matrix: Matrix, point: [f32; 2]) -> Option<[f32; 2]> {
    Some(place(invert(matrix)?, point))
}
