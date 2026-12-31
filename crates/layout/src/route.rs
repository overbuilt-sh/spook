//! Boxes along a path: <https://drafts.fxtf.org/motion-1/>
//!
//! Layout only notes the box that a path is in, at the very end. Where on the
//! path something is can change without another layout.
//!
//! Known gaps: the areas of grid items, and changes of an element whose outline
//! something else goes along.

use crate::outlines::{ellipse, of_shape, parse_path, points, rounded};
use crate::track::Track;
use crate::{Fragment, Rect};
use spook_css::route::{Ray, RaySize, Route, RouteBox, Way};
use spook_css::shape::BasicShape;
use spook_css::svg::leading_number;
use spook_css::transform::{OffsetPosition, Origins, Placed};
use spook_css::{Display, LengthPercentage, Position, Radii};
use spook_dom::{Document, Element, NodeId};
use spook_text::OutlineCommand;
use std::f32::consts::FRAC_PI_2;
use std::rc::Rc;

/// The box that a path is in.
#[derive(Clone, Debug, Default)]
pub struct Around {
    /// Its border, padding and content box, `[x, y, width, height]`, from the
    /// corner of the box that goes along the path.
    boxes: [[f32; 4]; 3],
    radii: [Radii; 3],
    /// The outline of the element that the path refers to.
    pub outline: Option<Rc<[OutlineCommand]>>,
}

impl Around {
    /// A box without a border or padding.
    pub fn plain(area: [f32; 4]) -> Self {
        Self { boxes: [area; 3], ..Self::default() }
    }

    fn of(fragment: &Fragment) -> Self {
        let Rect { width, height, .. } = fragment.rect;
        let border = fragment.border;
        let content = fragment.content_area();
        let padding = [
            border.left,
            border.top,
            (width - border.left - border.right).max(0.0),
            (height - border.top - border.bottom).max(0.0),
        ];
        let radii = fragment.corner_radii();
        let inset =
            |[x, y, across, down]: [f32; 4]| radii.inset([y, width - x - across, height - y - down, x]);
        Self {
            boxes: [[0.0, 0.0, width, height], padding, content],
            radii: [radii, inset(padding), inset(content)],
            outline: None,
        }
    }

    /// The same as something inside sees it, whose corner is at this point.
    fn seen_from(&self, [x, y]: [f32; 2]) -> Self {
        let boxes = self.boxes.map(|[left, top, width, height]| [left - x, top - y, width, height]);
        Self { boxes, ..self.clone() }
    }

    fn area(&self, area: Option<RouteBox>) -> ([f32; 4], Radii) {
        let at = match area {
            None | Some(RouteBox::Border | RouteBox::Stroke | RouteBox::View) => 0,
            Some(RouteBox::Padding) => 1,
            Some(RouteBox::Content | RouteBox::Fill) => 2,
        };
        (self.boxes[at], self.radii[at])
    }
}

/// Where a path puts a box of this size.
pub fn place(route: &Route<LengthPercentage>, own: &Origins, around: &Around, size: [f32; 2]) -> Placed {
    let (area, radii) = around.area(route.area);
    let (at, angle) = match &route.way {
        Way::Ray(ray) => along_ray(ray, own, area, size),
        Way::Outline(shape) => {
            let path = match (&shape.shape, &shape.url) {
                (_, Some(_)) => around.outline.as_deref().unwrap_or_default().to_vec(),
                (None, None) => contour(area, radii),
                // On its own, this starts at the corner of what it moves.
                (Some(shape @ BasicShape::Path { .. }), _) if route.area.is_none() => {
                    of_shape(shape, [0.0; 2]).map(|(path, _)| path).unwrap_or_default()
                }
                (Some(shape), _) => outline(shape, &own.offset, area),
            };
            along(&path, &own.distance)
        }
    };
    let angle = own.facing.angle + if own.facing.follows { angle } else { 0.0 };
    let anchor = match &own.anchor {
        OffsetPosition::At(at) => Some(at.clone()),
        _ => None,
    };
    Placed { at, angle, anchor }
}

fn along_ray(
    ray: &Ray<LengthPercentage>,
    own: &Origins,
    [x, y, width, height]: [f32; 4],
    size: [f32; 2],
) -> ([f32; 2], f32) {
    let place = |at: &[LengthPercentage; 2]| [x + at[0].resolve(width), y + at[1].resolve(height)];
    let from = match (&ray.at, &own.offset) {
        (Some(at), _) | (None, OffsetPosition::At(at)) => place(at),
        (None, OffsetPosition::Normal) => [x + width / 2.0, y + height / 2.0],
        (None, OffsetPosition::Auto) => [0.0; 2],
    };
    let (sin, cos) = ray.angle.sin_cos();
    let way = [sin, -cos];
    let ends = [[x, x + width], [y, y + height]];
    let reach = |axis: usize| ends[axis].map(|end: f32| (end - from[axis]).abs());
    let [across, down] = [reach(0), reach(1)];
    let near = [across[0].min(across[1]), down[0].min(down[1])];
    let far = [across[0].max(across[1]), down[0].max(down[1])];
    let mut length = match ray.size {
        RaySize::ClosestSide => near[0].min(near[1]),
        RaySize::FarthestSide => far[0].max(far[1]),
        RaySize::ClosestCorner => near[0].hypot(near[1]),
        RaySize::FarthestCorner => far[0].hypot(far[1]),
        RaySize::Sides => {
            let is_inside = |axis: usize| (ends[axis][0]..=ends[axis][1]).contains(&from[axis]);
            let until = |axis: usize| {
                let end = ends[axis][usize::from(way[axis] > 0.0)];
                // Almost straight up, or almost to the side.
                if way[axis].abs() < 1e-5 { f32::INFINITY } else { (end - from[axis]) / way[axis] }
            };
            if is_inside(0) && is_inside(1) { until(0).min(until(1)).max(0.0) } else { 0.0 }
        }
    };
    if ray.contain {
        length -= size[0].max(size[1]) / 2.0;
    }
    let distance = own.distance.resolve(length);
    ([from[0] + way[0] * distance, from[1] + way[1] * distance], ray.angle - FRAC_PI_2)
}

/// The outline of a shape in a box.
fn outline(
    shape: &BasicShape<LengthPercentage>,
    offset: &OffsetPosition,
    [x, y, width, height]: [f32; 4],
) -> Vec<OutlineCommand> {
    let size = [width, height];
    // The middle of circles is where the path starts, if that is somewhere.
    let mut own = shape.clone();
    if let (BasicShape::Ellipse { at: at @ None, .. }, OffsetPosition::At(place)) = (&mut own, offset) {
        *at = Some(place.clone());
    }
    if let Some(([left, top, across, down], radii)) = own.rounded(size) {
        let (left, top) = (left + x, top + y);
        return match own {
            BasicShape::Ellipse { .. } => {
                let radii = [across / 2.0, down / 2.0];
                ellipse([left + radii[0], top + radii[1]], radii)
            }
            _ => rounded([left, top, across, down], Radii::from(radii).fitted([across, down]).lengths),
        };
    }
    let mut path = of_shape(&own, size).map(|(path, _)| path).unwrap_or_default();
    let shift = |point: &mut [f32; 2]| *point = [point[0] + x, point[1] + y];
    for command in &mut path {
        match command {
            OutlineCommand::Move(to) | OutlineCommand::Line(to) => shift(to),
            OutlineCommand::Quad(a, to) => [a, to].into_iter().for_each(shift),
            OutlineCommand::Cubic(a, b, to) => [a, b, to].into_iter().for_each(shift),
            OutlineCommand::Close => {}
        }
    }
    path
}

/// The outline of a box, clockwise from the end of its top left corner:
/// <https://drafts.fxtf.org/motion/#valdef-offset-path-coord-box>
fn contour(area: [f32; 4], radii: Radii) -> Vec<OutlineCommand> {
    let [x, y, width, height] = area;
    let radii = radii.fitted([width, height]);
    if radii.shapes == [1.0; 4] && radii.is_plain([width, height]) {
        return rounded(area, radii.lengths);
    }
    let points: Vec<_> = radii.outline([width, height]).into_iter().map(|[a, b]| [x + a, y + b]).collect();
    let Some(last) = points.last() else { return Vec::new() };
    let mut path = vec![OutlineCommand::Move(*last)];
    path.extend(points.iter().map(|point| OutlineCommand::Line(*point)));
    path.push(OutlineCommand::Close);
    path
}

/// The point at some distance along a path, and which way that goes there.
fn along(path: &[OutlineCommand], distance: &LengthPercentage) -> ([f32; 2], f32) {
    let track = Track::new(path);
    let length = track.length();
    let mut distance = distance.resolve(length);
    let is_closed = matches!(path.last(), Some(OutlineCommand::Close));
    if is_closed && length > 0.0 && !(0.0..=length).contains(&distance) {
        distance = distance.rem_euclid(length);
    }
    track.at(distance).unwrap_or_default()
}

/// Notes where the paths of all boxes are that go along one.
pub(crate) fn note(root: &mut Fragment, window: [f32; 2], document: &Document) {
    if root.style.route().is_some() || root.children.summary().has_routes {
        let window = Around::plain([0.0, 0.0, window[0], window[1]]);
        walk(root, [&window; 3], document);
    }
}

/// `around` are the boxes that others in the flow, absolutely positioned and
/// fixed ones go by, as the parent sees them.
fn walk(fragment: &mut Fragment, around: [&Around; 3], document: &Document) {
    let at = [fragment.rect.x, fragment.rect.y];
    let around = around.map(|around| around.seen_from(at));
    if let Some((route, _)) = fragment.style.route() {
        let mut around = match fragment.style.position {
            Position::Fixed => &around[2],
            Position::Absolute => &around[1],
            _ => &around[0],
        }
        .clone();
        around.outline = route.url().map(|url| referred(document, fragment.node, url).into());
        fragment.scrolling.get_or_insert_default().route = Some(around.into());
    }
    if !fragment.children.summary().has_routes {
        return;
    }
    let style = &fragment.style;
    let own = Around::of(fragment);
    let is_block = fragment.node.is_some() && fragment.is_box() && style.display != Display::Inline;
    let is_own = [is_block, style.contains_absolute(), style.contains_fixed()];
    let around: [&Around; 3] = std::array::from_fn(|n| if is_own[n] { &own } else { &around[n] });
    fragment.children.edit(|children| {
        children.iter_mut().for_each(|child| walk(child, around, document));
    });
}

/// The outline of the element with an address. Nothing if it has none, which is
/// a path that stays where it starts.
fn referred(document: &Document, from: Option<NodeId>, address: &str) -> Vec<OutlineCommand> {
    let find = || {
        let (_, id) = address.trim().split_once('#').filter(|(before, _)| before.is_empty())?;
        document.element(document.element_by_id(document.root_of(from?), id)?)
    };
    find().and_then(outline_of).unwrap_or_default()
}

/// The outline that the attributes of a shape in SVG say, in its own units.
/// Known gap: those of style sheets.
pub fn outline_of(element: &Element) -> Option<Vec<OutlineCommand>> {
    let given = |name: &str| Some(leading_number(element.shown_attr(name)?.trim_ascii())?.0);
    let at = |name: &str| given(name).unwrap_or(0.0);
    let radii = || {
        let (across, down) = (given("rx"), given("ry"));
        [across.or(down).unwrap_or(0.0), down.or(across).unwrap_or(0.0)].map(|radius: f32| radius.max(0.0))
    };
    let path = match element.name.as_str() {
        "path" => parse_path(element.shown_attr("d")?),
        "rect" => {
            let [width, height] = [at("width"), at("height")];
            if width <= 0.0 || height <= 0.0 {
                return None;
            }
            let [across, down] = radii();
            let radii = [across.min(width / 2.0), down.min(height / 2.0)];
            rounded([at("x"), at("y"), width, height], [radii; 4])
        }
        "circle" => ellipse([at("cx"), at("cy")], [at("r").max(0.0); 2]),
        "ellipse" => ellipse([at("cx"), at("cy")], radii()),
        "line" => {
            vec![OutlineCommand::Move([at("x1"), at("y1")]), OutlineCommand::Line([at("x2"), at("y2")])]
        }
        name @ ("polyline" | "polygon") => points(element.shown_attr("points")?, name == "polygon"),
        _ => return None,
    };
    (!path.is_empty()).then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HALF: LengthPercentage = LengthPercentage::Percent(50.0);

    fn origins(offset: OffsetPosition, distance: LengthPercentage) -> Origins {
        Origins { offset, distance, ..Origins::default() }
    }

    fn near(found: ([f32; 2], f32), at: [f32; 2], degrees: f32) {
        let ([x, y], angle) = found;
        let turn = (angle.to_degrees() - degrees + 180.0).rem_euclid(360.0) - 180.0;
        assert!((x - at[0]).abs() < 0.01 && (y - at[1]).abs() < 0.01 && turn.abs() < 0.1, "{found:?}");
    }

    #[test]
    fn rays_reach_sides_and_corners() {
        let area = [10.0, 0.0, 200.0, 100.0];
        let start = OffsetPosition::At([LengthPercentage::Px(20.0), LengthPercentage::Px(40.0)]);
        let own = origins(start, LengthPercentage::Percent(100.0));
        let end = |size, contain| {
            let ray = Ray { angle: FRAC_PI_2, size, contain, at: None };
            along_ray(&ray, &own, area, [10.0, 30.0])
        };
        near(end(RaySize::ClosestSide, false), [50.0, 40.0], 0.0);
        near(end(RaySize::FarthestSide, false), [210.0, 40.0], 0.0);
        near(end(RaySize::Sides, false), [210.0, 40.0], 0.0);
        near(end(RaySize::Sides, true), [195.0, 40.0], 0.0);
        near(end(RaySize::ClosestCorner, false), [30.0 + 20.0f32.hypot(40.0), 40.0], 0.0);
        near(end(RaySize::FarthestCorner, false), [30.0 + 180.0f32.hypot(60.0), 40.0], 0.0);
        let middle = origins(OffsetPosition::Normal, HALF);
        let up = Ray { angle: 0.0, size: RaySize::Sides, contain: false, at: None };
        near(along_ray(&up, &middle, area, [0.0; 2]), [110.0, 25.0], -90.0);
    }

    #[test]
    fn closed_paths_go_on_and_others_end() {
        let square = parse_path("M 0 0 H 10 V 10 H 0 Z");
        near(along(&square, &LengthPercentage::Px(15.0)), [10.0, 5.0], 90.0);
        near(along(&square, &LengthPercentage::Px(45.0)), [5.0, 0.0], 0.0);
        near(along(&square, &LengthPercentage::Px(-5.0)), [0.0, 5.0], -90.0);
        let line = parse_path("M 0 0 H 10");
        near(along(&line, &LengthPercentage::Px(45.0)), [10.0, 0.0], 0.0);
        near(along(&line, &LengthPercentage::Px(-5.0)), [0.0, 0.0], 0.0);
        assert_eq!(along(&parse_path("M 3 4"), &HALF), ([3.0, 4.0], 0.0));
    }
}
