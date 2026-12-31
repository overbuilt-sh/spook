//! What is under a point:
//! <https://svgwg.org/svg2-draft/interact.html#PointerEventsProp>

use crate::clip;
use crate::matrix::{Matrix, place, scale_of, transform_path};
use crate::measure::{Area, touches};
use crate::paint::{is_drawn, stroke_shape, without_transforms};
use crate::scene::{Scene, View, is_wanted};
use crate::shapes;
use spook_css::svg::{SvgColor, SvgProperty as P, SvgValue};
use spook_css::{ComputedStyle, Display, Overflow, PointerEvents};
use spook_dom::NodeId;

type Take<'a> = &'a dyn Fn(NodeId) -> bool;

/// The topmost element at a point that is drawn as [`crate::draw`] does.
///
/// `take` says whether to stop at an element, and not to look below it.
pub fn hit(
    scene: &Scene,
    svg: NodeId,
    area: Area,
    matrix: Matrix,
    point: [f32; 2],
    take: Take,
) -> Option<NodeId> {
    let viewport = scene.outer_viewport(svg, scene.svg(svg)?, area)?;
    let around = View { matrix, viewport: viewport.size, styles: scene.styles };
    let view = around.then(viewport.matrix);
    let point = clip::into(viewport.matrix, clip::into(matrix, point)?)?;
    children(scene, svg, view, point, 0, take)
}

fn children(
    scene: &Scene,
    node: NodeId,
    view: View,
    point: [f32; 2],
    depth: usize,
    take: Take,
) -> Option<NodeId> {
    let children: Vec<NodeId> = scene.document.children(node).collect();
    children.into_iter().rev().find_map(|child| element(scene, child, view, point, None, depth + 1, take))
}

/// Whether an element that is hit by its bounding box is hit by that.
fn in_box(scene: &Scene, node: NodeId, view: View, style: &ComputedStyle, [x, y]: [f32; 2]) -> bool {
    style.pointer_events == PointerEvents::BoundingBox
        && scene.bounds(node, view, false).is_some_and(|area| {
            x >= area[0] && y >= area[1] && x <= area[0] + area[2] && y <= area[1] + area[3]
        })
}

fn inside([x, y, width, height]: Area, point: [f32; 2]) -> bool {
    point[0] >= x && point[1] >= y && point[0] < x + width && point[1] < y + height
}

/// `point` is in the units around the element.
fn element(
    scene: &Scene,
    node: NodeId,
    mut view: View,
    mut point: [f32; 2],
    used: Option<[Option<f32>; 2]>,
    depth: usize,
    take: Take,
) -> Option<NodeId> {
    let element = scene.svg(node)?;
    let style = view.styles.get(&node).filter(|style| style.display != Display::None)?;
    let is_symbol = element.name == "symbol" && used.is_some();
    if depth > 64 || !(is_drawn(&element.name) || is_symbol) || !is_wanted(element) {
        return None;
    }
    if let Some(own) = scene.transform(node, style, view) {
        point = clip::into(own, point)?;
        view = view.then(own);
    }
    if let Some(clip) = &style.clip_path
        && clip::of_shape(scene, clip, node, view).is_some_and(|clip| !clip.contains(point))
    {
        return None;
    }
    let found = |is_hit: bool| (is_hit && take(node)).then_some(node);
    let boxed = || found(in_box(scene, node, view, style, point));
    match element.name.as_str() {
        "g" | "a" => children(scene, node, view, point, depth, take).or_else(boxed),
        "switch" => self::element(scene, scene.chosen(node)?, view, point, None, depth + 1, take),
        "svg" | "symbol" => {
            let viewport = scene.viewport(element, style, view.viewport, used.unwrap_or_default())?;
            let point = clip::into(viewport.matrix, point)?;
            if style.overflow_x != Overflow::Visible && !inside(viewport.area, point) {
                return None;
            }
            let view = View { viewport: viewport.size, ..view.then(viewport.matrix) };
            children(scene, node, view, point, depth, take)
        }
        "use" => {
            scene.instance(node, element, style, view.viewport, |scene, shown| {
                let point = clip::into(shown.matrix, point)?;
                let view = View { styles: &shown.styles, ..view.then(shown.matrix) };
                // What it stands for is not part of the document.
                let size = Some(shown.size);
                let hit = self::element(scene, shown.node, view, point, size, depth + 1, &|_| true);
                found(hit.is_some())
            })?
        }
        "text" => {
            let layout = scene.text_layout(node, view)?;
            let Some(piece) = layout.at(point) else { return boxed() };
            (wants(&piece.style, || true, || true) && take(piece.node)).then_some(piece.node)
        }
        "image" => {
            let area = scene.bounds(node, view, false)?;
            if style.pointer_events == PointerEvents::BoundingBox {
                return boxed();
            }
            found(wants(style, || inside(area, point), || false))
        }
        // The boxes in it are found like all others.
        "foreignObject" => None,
        _ => {
            let path = shapes::outline(scene, element, style, view.viewport)?;
            if style.pointer_events == PointerEvents::BoundingBox {
                return boxed();
            }
            let filled = || touches(&path, style.svg.word(P::FillRule) == "evenodd", point);
            let lined = || {
                let track = || crate::Track::new(&path).length();
                let shape = stroke_shape(scene, element, style, view.viewport, track);
                let (path, point) = match style.svg.word(P::VectorEffect) == "non-scaling-stroke" {
                    true => {
                        let [_, inner] = without_transforms(style, view.matrix);
                        (&transform_path(inner, &path), place(inner, point))
                    }
                    false => (&path, point),
                };
                let scale = scale_of(view.matrix).max(1.0);
                shape.is_some_and(|shape| {
                    touches(&spook_graphics::stroke_outline(path, &shape, scale), false, point)
                })
            };
            found(wants(style, filled, lined))
        }
    }
}

/// Whether an element is hit, by whether the point is in what it fills and on
/// its line.
fn wants(style: &ComputedStyle, filled: impl Fn() -> bool, lined: impl Fn() -> bool) -> bool {
    let (has_fill, has_stroke) = (is_filled(style), is_lined(style));
    let shown = style.visible;
    let (fill, stroke) = match style.pointer_events {
        PointerEvents::None => (false, false),
        PointerEvents::Auto | PointerEvents::VisiblePainted => (shown && has_fill, shown && has_stroke),
        PointerEvents::VisibleFill => (shown, false),
        PointerEvents::VisibleStroke => (false, shown),
        PointerEvents::Visible => (shown, shown),
        PointerEvents::Painted => (has_fill, has_stroke),
        PointerEvents::Fill | PointerEvents::BoundingBox => (true, false),
        PointerEvents::Stroke => (false, true),
        PointerEvents::All => (true, true),
    };
    fill && filled() || stroke && lined()
}

fn is_none(value: &SvgValue<spook_css::LengthPercentage>) -> bool {
    matches!(value, SvgValue::Color(SvgColor::None))
}

pub fn is_filled(style: &ComputedStyle) -> bool {
    !style.svg.get(P::Fill).is_some_and(is_none)
}

pub fn is_lined(style: &ComputedStyle) -> bool {
    style.svg.get(P::Stroke).is_some_and(|stroke| !is_none(stroke))
}
