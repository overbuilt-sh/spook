//! `clip-path`: <https://drafts.fxtf.org/css-masking/#the-clip-path>

use crate::backgrounds::Areas;
use crate::hits::Region;
use spook_css::background::BoxArea;
use spook_css::shape::{BasicShape, ClipPath, ShapeBox};
use spook_css::{Edges, LengthPercentage};
use spook_dom::NodeId;
use spook_graphics::{DisplayItem, Radii};
use spook_layout::Rect;
use spook_layout::outlines::{flatten, of_shape};
use spook_svg::Scene;
use spook_text::OutlineCommand;

/// What a box is clipped to, for painting and for the mouse. `None` if that is
/// up to something that is not supported.
pub fn clip(
    scene: &Scene,
    node: NodeId,
    clip: &ClipPath<LengthPercentage>,
    areas: &Areas,
) -> Option<(Vec<DisplayItem>, Region)> {
    let (area, area_radii) = reference(areas, clip.area);
    let Rect { x, y, width, height } = area;
    if let Some(url) = &clip.url {
        let clip = spook_svg::clip_element(scene, node, url, [x, y, width, height])?;
        let mut items = Vec::new();
        clip.push(spook_svg::IDENTITY, &mut items);
        return Some((items, Region::Element(clip)));
    }
    let rounded = |rect: [f32; 4], radii: Radii| DisplayItem::PushClip { rect, radii };
    let (item, region) = match &clip.shape {
        None => {
            let rect = [x, y, width, height];
            (rounded(rect, area_radii), Region::Rect(rect))
        }
        Some(shape @ (BasicShape::Inset { .. } | BasicShape::Ellipse { .. })) => {
            let ([left, top, across, down], radii) = shape.rounded([width, height])?;
            let rect = [x + left, y + top, across, down];
            let is_ellipse = matches!(shape, BasicShape::Ellipse { .. });
            (rounded(rect, radii), if is_ellipse { Region::Ellipse(rect) } else { Region::Rect(rect) })
        }
        Some(shape) => {
            let (path, even_odd) = of_shape(shape, [width, height])?;
            if is_whole(&path, [width, height]) {
                // Its edges are where those of the box are drawn.
                let rect = [x, y, width, height];
                return Some((vec![rounded(rect, Radii::default())], Region::Rect(rect)));
            }
            by_path(path, [x, y], even_odd)
        }
    };
    Some((vec![item], region))
}

/// Whether a path is the same as the box of this size.
fn is_whole(path: &[OutlineCommand], [width, height]: [f32; 2]) -> bool {
    let near = |a: f32, b: f32| (a - b).abs() < 1e-3;
    let mut corners = [false; 4];
    let mut last: Option<[f32; 2]> = None;
    path.iter().all(|command| match command {
        OutlineCommand::Close => true,
        OutlineCommand::Move(to) if last.is_some() => last == Some(*to),
        OutlineCommand::Move(to) | OutlineCommand::Line(to) => {
            let [x, y] = *to;
            let on_edges = (near(x, 0.0) || near(x, width)) && (near(y, 0.0) || near(y, height));
            let is_straight = last.is_none_or(|last| near(last[0], x) || near(last[1], y));
            corners[usize::from(!near(x, 0.0)) + 2 * usize::from(!near(y, 0.0))] = true;
            last = Some(*to);
            on_edges && is_straight
        }
        _ => false,
    }) && corners == [true; 4]
        && path.len() <= 6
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

/// The box that a shape is placed in, and its own corners.
fn reference(areas: &Areas, area: ShapeBox) -> (Rect, Radii) {
    let grow = |by: Edges<f32>| {
        let Rect { x, y, width, height } = areas.rect(BoxArea::Border);
        let mut radii = areas.radii(BoxArea::Border);
        let sides = [[by.left, by.top], [by.right, by.top], [by.right, by.bottom], [by.left, by.bottom]];
        for (radius, side) in radii.iter_mut().flatten().zip(sides.iter().flatten()) {
            // Corners that are nearly sharp stay so further out:
            // <https://drafts.csswg.org/css-shapes/#valdef-shape-box-margin-box>
            let share = if *side > 0.0 { (*radius / side).min(1.0) } else { 1.0 };
            if *radius > 0.0 {
                *radius = (*radius + side * (1.0 + (share - 1.0).powi(3))).max(0.0);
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
        ShapeBox::Border | ShapeBox::View => BoxArea::Border,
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
