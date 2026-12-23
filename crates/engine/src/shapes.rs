//! `clip-path`: <https://drafts.fxtf.org/css-masking/#the-clip-path>
//!
//! Known gaps: `<clipPath>` elements in other documents, and boxes cut in
//! several pieces, each of which is clipped by itself.

use crate::backgrounds::Areas;
use crate::hits::Region;
use spook_css::background::BoxArea;
use spook_css::shape::{BasicShape, ClipPath, Radius, ShapeBox, path_data};
use spook_css::{Edges, LengthPercentage};
use spook_dom::Document;
use spook_graphics::{DisplayItem, Radii};
use spook_layout::Rect;
use spook_text::OutlineCommand;

/// What a box is clipped to, for painting and for the mouse. `None` if that is
/// up to something that is not supported.
pub fn clip(
    document: &Document,
    clip: &ClipPath<LengthPercentage>,
    areas: &Areas,
) -> Option<(DisplayItem, Region)> {
    let (area, area_radii) = reference(areas, clip.area);
    let Rect { x, y, width, height } = area;
    if let Some(url) = &clip.url {
        let id = url.strip_prefix('#')?;
        let (path, even_odd) = spook_svg::clip_outline(document, id, [x, y, width, height])?;
        return Some(by_path(path, [0.0; 2], even_odd));
    }
    let place = |at: &[LengthPercentage; 2]| [at[0].resolve(width), at[1].resolve(height)];
    let rounded = |rect: [f32; 4], radii: Radii| DisplayItem::PushClip { rect, radii };
    Some(match &clip.shape {
        None => {
            let rect = [x, y, width, height];
            (rounded(rect, area_radii), Region::Rect(rect))
        }
        Some(BasicShape::Inset { edges, radii }) => {
            let [mut top, mut bottom] = [&edges[0], &edges[2]].map(|edge| edge.resolve(height));
            let [mut right, mut left] = [&edges[1], &edges[3]].map(|edge| edge.resolve(width));
            // Edges that would cross each other meet instead.
            for (start, end, size) in [(&mut left, &mut right, width), (&mut top, &mut bottom, height)] {
                if *start + *end > size {
                    let share = size / (*start + *end);
                    (*start, *end) = (*start * share, *end * share);
                }
            }
            let rect = [x + left, y + top, (width - left - right).max(0.0), (height - top - bottom).max(0.0)];
            let radii = radii.each_ref().map(|radius| place(radius).map(|side| side.max(0.0)));
            (rounded(rect, radii), Region::Rect(rect))
        }
        Some(BasicShape::Ellipse { circle, radii, at }) => {
            let center = place(at);
            let [rx, ry] = ellipse(radii, *circle, center, [width, height]);
            let rect = [x + center[0] - rx, y + center[1] - ry, 2.0 * rx, 2.0 * ry];
            (rounded(rect, [[rx, ry]; 4]), Region::Ellipse(rect))
        }
        Some(BasicShape::Polygon { even_odd, points }) => {
            let points = points.iter().map(place);
            let mut path: Vec<OutlineCommand> = points.map(OutlineCommand::Line).collect();
            if let Some(OutlineCommand::Line(first)) = path.first().copied() {
                path[0] = OutlineCommand::Move(first);
            }
            path.push(OutlineCommand::Close);
            by_path(path, [x, y], *even_odd)
        }
        Some(BasicShape::Path { even_odd, data }) => by_path(spook_svg::parse_path(data), [x, y], *even_odd),
        Some(BasicShape::Shape { even_odd, commands }) => {
            let data = path_data(commands, [width, height]);
            by_path(spook_svg::parse_path(&data), [x, y], *even_odd)
        }
    })
}

fn by_path(mut path: Vec<OutlineCommand>, [x, y]: [f32; 2], even_odd: bool) -> (DisplayItem, Region) {
    let shift = |point: &mut [f32; 2]| *point = [point[0] + x, point[1] + y];
    for command in &mut path {
        match command {
            OutlineCommand::Move(to) | OutlineCommand::Line(to) => shift(to),
            OutlineCommand::Quad(a, to) => [a, to].into_iter().for_each(shift),
            OutlineCommand::Cubic(a, b, to) => [a, b, to].into_iter().for_each(shift),
            OutlineCommand::Close => {}
        }
    }
    let region = Region::Lines { lines: flatten(&path), even_odd };
    (DisplayItem::PushClipPath { path: path.into(), even_odd }, region)
}

/// How many lines stand in for a curve under the mouse.
const STEPS: u8 = 8;

/// Turns an outline into straight lines from one point to another.
fn flatten(path: &[OutlineCommand]) -> Vec<[[f32; 2]; 2]> {
    let mut lines = Vec::new();
    let (mut start, mut at) = ([0.0; 2], [0.0; 2]);
    for command in path {
        let from = at;
        let mut curve = |points: [[f32; 2]; 4]| {
            for step in 1..=STEPS {
                let t = f32::from(step) / f32::from(STEPS);
                let u = 1.0 - t;
                let weights = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
                let to = [0, 1].map(|axis| (0..4).map(|i| points[i][axis] * weights[i]).sum());
                lines.push([std::mem::replace(&mut at, to), to]);
            }
        };
        match *command {
            OutlineCommand::Quad(control, to) => {
                let near = |end: [f32; 2]| [0, 1].map(|axis| end[axis] + (control[axis] - end[axis]) / 1.5);
                curve([from, near(from), near(to), to]);
            }
            OutlineCommand::Cubic(a, b, to) => {
                curve([from, a, b, to]);
            }
            OutlineCommand::Line(to) => lines.push([std::mem::replace(&mut at, to), to]),
            OutlineCommand::Close => lines.push([std::mem::replace(&mut at, start), start]),
            OutlineCommand::Move(to) => {
                lines.push([at, start]);
                (start, at) = (to, to);
            }
        }
    }
    lines.push([at, start]);
    lines
}

/// The box that a shape is placed in, and its own corners.
fn reference(areas: &Areas, area: ShapeBox) -> (Rect, Radii) {
    let grow = |by: Edges<f32>| {
        let Rect { x, y, width, height } = areas.rect(BoxArea::Border);
        let mut radii = areas.radii(BoxArea::Border);
        let sides = [[by.left, by.top], [by.right, by.top], [by.right, by.bottom], [by.left, by.bottom]];
        for (radius, side) in radii.iter_mut().flatten().zip(sides.iter().flatten()) {
            if *radius > 0.0 {
                *radius = (*radius + side).max(0.0);
            }
        }
        let rect = Rect {
            x: x - by.left,
            y: y - by.top,
            width: (width + by.left + by.right).max(0.0),
            height: (height + by.top + by.bottom).max(0.0),
        };
        (rect, radii)
    };
    let area = match area {
        ShapeBox::Border => BoxArea::Border,
        ShapeBox::Padding => BoxArea::Padding,
        ShapeBox::Content => BoxArea::Content,
        ShapeBox::HalfBorder => return grow(areas.fragment.border.map(|width| -width / 2.0)),
        ShapeBox::Margin => {
            let basis = areas.border_box.width;
            return grow(areas.fragment.style.margin.each_ref().map(|m| m.resolve(basis).unwrap_or(0.0)));
        }
    };
    (areas.rect(area), areas.radii(area))
}

fn ellipse(radii: &[Radius<LengthPercentage>; 2], circle: bool, at: [f32; 2], size: [f32; 2]) -> [f32; 2] {
    let near = [0, 1].map(|axis| at[axis].abs().min((size[axis] - at[axis]).abs()));
    let far = [0, 1].map(|axis| at[axis].abs().max((size[axis] - at[axis]).abs()));
    if circle {
        let radius = match &radii[0] {
            Radius::ClosestSide => near[0].min(near[1]),
            Radius::FarthestSide => far[0].max(far[1]),
            Radius::ClosestCorner => near[0].hypot(near[1]),
            Radius::FarthestCorner => far[0].hypot(far[1]),
            Radius::Length(radius) => radius.resolve(size[0].hypot(size[1]) / std::f32::consts::SQRT_2),
        };
        return [radius.max(0.0); 2];
    }
    [0, 1].map(|axis| match &radii[axis] {
        Radius::ClosestSide => near[axis],
        Radius::FarthestSide => far[axis],
        Radius::ClosestCorner => near[0].hypot(near[1]),
        Radius::FarthestCorner => far[0].hypot(far[1]),
        Radius::Length(radius) => radius.resolve(size[axis]).max(0.0),
    })
}
