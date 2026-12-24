//! The outlines of basic shapes: <https://svgwg.org/svg2-draft/shapes.html>

use crate::measure::Area;
use crate::path::{ellipse, parse_path, rounded};
use crate::scene::{Scene, diagonal};
use spook_css::ComputedStyle;
use spook_css::svg::{SvgProperty as P, SvgValue, leading_number};
use spook_dom::Element;
use spook_text::OutlineCommand;

pub fn is_shape(name: &str) -> bool {
    matches!(name, "path" | "rect" | "circle" | "ellipse" | "line" | "polyline" | "polygon")
}

/// The outline of a shape in its own units. `None` if it is not one, or if
/// there is nothing to draw.
pub fn outline(
    scene: &Scene,
    element: &Element,
    style: &ComputedStyle,
    viewport: [f32; 2],
) -> Option<Vec<OutlineCommand>> {
    let [width, height] = viewport;
    let at = |property, basis| style.svg.length(property, basis).unwrap_or(0.0);
    let path = match element.name.as_str() {
        "path" => match style.svg.get(P::D) {
            Some(SvgValue::Path { data, .. }) => parse_path(data),
            _ => return None,
        },
        "rect" => {
            let (area, radii) = rectangle(style, viewport);
            if area[2] <= 0.0 || area[3] <= 0.0 {
                return None;
            }
            rounded(area, [radii; 4])
        }
        "circle" => {
            let radius = at(P::R, diagonal(viewport));
            if radius <= 0.0 {
                return None;
            }
            ellipse([at(P::Cx, width), at(P::Cy, height)], [radius; 2])
        }
        "ellipse" => {
            let radii = radii(style, viewport);
            if radii.iter().any(|radius| *radius <= 0.0) {
                return None;
            }
            ellipse([at(P::Cx, width), at(P::Cy, height)], radii)
        }
        "line" => {
            let length = |name, basis| scene.length(element, style, name, basis).unwrap_or(0.0);
            vec![
                OutlineCommand::Move([length("x1", width), length("y1", height)]),
                OutlineCommand::Line([length("x2", width), length("y2", height)]),
            ]
        }
        name @ ("polyline" | "polygon") => polygon(element.shown_attr("points")?, name == "polygon"),
        _ => return None,
    };
    (!path.is_empty()).then_some(path)
}

/// Either radius stands in for the other.
fn radii(style: &ComputedStyle, [width, height]: [f32; 2]) -> [f32; 2] {
    let (rx, ry) = (style.svg.length(P::Rx, width), style.svg.length(P::Ry, height));
    [rx.or(ry).unwrap_or(0.0), ry.or(rx).unwrap_or(0.0)]
}

fn rectangle(style: &ComputedStyle, viewport: [f32; 2]) -> (Area, [f32; 2]) {
    let area = area(style, viewport, [0.0; 2]);
    let [rx, ry] = radii(style, viewport);
    (area, [rx.min(area[2] / 2.0), ry.min(area[3] / 2.0)])
}

/// The area that the properties of an element set. `auto` is for sizes that
/// they do not.
pub fn area(style: &ComputedStyle, [width, height]: [f32; 2], auto: [f32; 2]) -> Area {
    let at = |property, basis| style.svg.length(property, basis).unwrap_or(0.0);
    let across = style.width.resolve(width).unwrap_or(auto[0]);
    let down = style.height.resolve(height).unwrap_or(auto[1]);
    [at(P::X, width), at(P::Y, height), across, down]
}

/// The box around a shape that may be too small to draw.
pub fn empty_bounds(element: &Element, style: &ComputedStyle, viewport: [f32; 2]) -> Option<Area> {
    let at = |property, basis| style.svg.length(property, basis).unwrap_or(0.0);
    let round =
        |[rx, ry]: [f32; 2]| [at(P::Cx, viewport[0]) - rx, at(P::Cy, viewport[1]) - ry, 2.0 * rx, 2.0 * ry];
    match element.name.as_str() {
        "rect" => Some(rectangle(style, viewport).0),
        "circle" => Some(round([at(P::R, diagonal(viewport)); 2])),
        "ellipse" => Some(round(radii(style, viewport))),
        _ => None,
    }
}

/// Points up to the first mistake, without one that is not complete.
fn polygon(points: &str, close: bool) -> Vec<OutlineCommand> {
    let mut path = Vec::new();
    let mut rest = points.trim_ascii_start();
    let mut first = None;
    while let Some((number, after)) = leading_number(rest) {
        rest = after.trim_ascii_start();
        rest = rest.strip_prefix(',').unwrap_or(rest).trim_ascii_start();
        match first.take() {
            None => first = Some(number),
            Some(x) if path.is_empty() => path.push(OutlineCommand::Move([x, number])),
            Some(x) => path.push(OutlineCommand::Line([x, number])),
        }
    }
    if close && !path.is_empty() {
        path.push(OutlineCommand::Close);
    }
    path
}

impl Scene<'_> {
    /// How much longer a path is than its `pathLength` says, which counts for
    /// distances along it.
    pub fn stretch_of(&self, element: &Element, length: impl Fn() -> f32) -> f32 {
        let named = element.shown_attr("pathLength").and_then(|value| value.trim().parse::<f32>().ok());
        // Nothing is as long as all of a path without a length.
        named.filter(|named| *named >= 0.0).map_or(1.0, |named| length() / named.max(1e-6))
    }
}
