//! What text flows around: <https://drafts.csswg.org/css-shapes/>

use crate::fragment::{Fragment, FragmentContent};
use crate::outlines::{flatten, of_shape};
use crate::turn::{turn, turn_size};
use crate::{Drawing, FlowPicture, Rect};
use spook_css::shape::{BasicShape, ShapeBox};
use spook_css::{Edges, WritingMode};
use std::f32::consts::FRAC_PI_2;

/// The outline of a shape, relative to the top left corner of the margin box.
#[derive(PartialEq)]
pub struct Outline {
    edges: Edging,
    /// How far text stays away.
    margin: f32,
    /// Whether this is only known to about a pixel, as with pictures and the
    /// lines that stand in for curves. Its reach is in whole pixels then.
    is_rough: bool,
}

#[derive(PartialEq)]
enum Edging {
    /// As straight lines.
    Lines(Vec<[[f32; 2]; 2]>),
    /// Where each row of pixels starts and ends.
    Rows(Vec<Option<[f32; 2]>>),
}

/// How many lines stand in for a quarter of an ellipse.
const STEPS: u8 = 64;

/// Pictures that would take more pixels than this are not flowed around.
const MAX_PIXELS: f32 = 1.6e7;

impl Outline {
    /// `None` if this is only the margin box. `margin` is that of the box,
    /// `width` that of its containing block, and `writing` how all of these are
    /// seen.
    pub fn new(
        draw: Drawing,
        writing: WritingMode,
        fragment: &Fragment,
        margin: Edges<f32>,
        width: f32,
    ) -> Option<Self> {
        let style = &fragment.style;
        let flow = style.shape.as_deref()?;
        if flow.shape.is_none() && flow.picture.is_none() {
            return None;
        }
        let padding = style.padding.each_ref().map(|padding| padding.resolve(width));
        // Everything from here on is as it is on the page.
        let page = WritingMode::HorizontalTb;
        let seen = |sides: Edges<f32>| turn(sides, writing, page);
        let (border, padding, margin) = (seen(fragment.border), seen(padding), seen(margin));
        let [own_width, own_height] = turn_size([fragment.rect.width, fragment.rect.height], writing, page);
        let whole = [margin.left + own_width + margin.right, margin.top + own_height + margin.bottom];
        // And this is back to how it was.
        let point = |[x, y]: [f32; 2]| {
            let rect = Rect { x, y, width: 0.0, height: 0.0 }.turned(whole, page, writing);
            [rect.x, rect.y]
        };
        let away = flow.margin.resolve(width).max(0.0);
        let content = Edges {
            top: border.top + padding.top,
            right: border.right + padding.right,
            bottom: border.bottom + padding.bottom,
            left: border.left + padding.left,
        };
        if let Some(image) = &flow.picture {
            let place = match &fragment.content {
                FragmentContent::Replaced { area, .. } => {
                    let own = [fragment.rect.width, fragment.rect.height];
                    area.turned(own, writing, page).translate(margin.left, margin.top)
                }
                _ => Rect {
                    x: margin.left + content.left,
                    y: margin.top + content.top,
                    width: (own_width - content.left - content.right).max(0.0),
                    height: (own_height - content.top - content.bottom).max(0.0),
                },
            };
            if whole[0] * whole[1] > MAX_PIXELS {
                return None;
            }
            let fills = fragment.is_replaced();
            let drawn = draw(&FlowPicture { image, size: whole, place, fills })?;
            let height = turn_size(whole, page, writing)[1];
            let mut rows: Vec<Option<[f32; 2]>> = vec![None; height.ceil().max(0.0) as usize];
            for (y, line) in drawn.alphas.chunks_exact(drawn.width.max(1)).enumerate() {
                for (x, alpha) in line.iter().enumerate() {
                    if f32::from(*alpha) <= flow.threshold * 255.0 {
                        continue;
                    }
                    let [x, y] = point([x as f32 + 0.5, y as f32 + 0.5]);
                    if let Some(row) = rows.get_mut(y.max(0.0) as usize) {
                        let [from, to] = row.unwrap_or([x, x]);
                        *row = Some([from.min(x - 0.5), to.max(x + 0.5)]);
                    }
                }
            }
            return Some(Self { edges: Edging::Rows(rows), margin: away, is_rough: true });
        }
        let shape = flow.shape.as_ref()?;
        let mut radii = match writing {
            WritingMode::HorizontalTb => fragment.corner_radii(),
            _ => style.corner_radii(own_width, own_height),
        };
        // From the border box inwards.
        let inset = match shape.area {
            ShapeBox::Margin => margin.map(|margin| -margin),
            ShapeBox::Padding => border,
            ShapeBox::Content => content,
            ShapeBox::HalfBorder => border.map(|border| border / 2.0),
            ShapeBox::Border | ShapeBox::View => Edges::default(),
        };
        let sides = [
            [inset.left, inset.top],
            [inset.right, inset.top],
            [inset.right, inset.bottom],
            [inset.left, inset.bottom],
        ];
        for (radius, side) in radii.iter_mut().flatten().zip(sides.into_iter().flatten()) {
            *radius = follow(*radius, side);
        }
        let origin = [margin.left + inset.left, margin.top + inset.top];
        let size = [
            (own_width - inset.left - inset.right).max(0.0),
            (own_height - inset.top - inset.bottom).max(0.0),
        ];
        let shift = |at: &mut [f32; 2]| *at = point([at[0] + origin[0], at[1] + origin[1]]);
        let mut points = match &shape.shape {
            None => corners([0.0, 0.0, size[0], size[1]], radii),
            Some(shape) => match shape.rounded(size) {
                Some((rect, radii)) => corners(rect, radii),
                None => {
                    let mut lines = flatten(&of_shape(shape, size)?.0);
                    lines.iter_mut().flatten().for_each(shift);
                    lines.retain(|[from, to]| from != to);
                    let is_rough = away > 0.0 || !matches!(shape, BasicShape::Polygon { .. });
                    return Some(Self { edges: Edging::Lines(lines), margin: away, is_rough });
                }
            },
        };
        points.iter_mut().for_each(shift);
        let ends = points.iter().skip(1).chain(points.first());
        let mut lines: Vec<_> = points.iter().zip(ends).map(|(start, end)| [*start, *end]).collect();
        // Nothing has to go around what has no area.
        if (0..2).any(|axis| points.iter().all(|point| point[axis] == points[0][axis])) {
            lines.clear();
        }
        Some(Self { edges: Edging::Lines(lines), margin: away, is_rough: away > 0.0 })
    }

    /// How far left and right this reaches between two heights, if it does.
    pub fn reach(&self, [top, bottom]: [f32; 2]) -> Option<[f32; 2]> {
        let mut found: Option<[f32; 2]> = None;
        let mut include = |left: f32, right: f32| {
            let [start, end] = found.unwrap_or([f32::INFINITY, f32::NEG_INFINITY]);
            found = Some([start.min(left), end.max(right)]);
        };
        // Being next to each other is not enough.
        let (top, bottom) = (top + 0.01, bottom.max(top + 0.03) - 0.01);
        let lines = match &self.edges {
            Edging::Lines(lines) => lines,
            Edging::Rows(rows) => {
                let first = (top - self.margin).max(0.0) as usize;
                let last = ((bottom + self.margin).max(0.0) as usize + 1).min(rows.len());
                for (index, row) in rows.iter().enumerate().take(last).skip(first) {
                    let Some([from, to]) = *row else { continue };
                    let y = index as f32;
                    let distance = (top - y - 1.0).max(y - bottom).max(0.0);
                    let reach = (self.margin * self.margin - distance * distance).max(0.0).sqrt();
                    if distance <= self.margin {
                        include(from - reach, to + reach);
                    }
                }
                return self.settled(found);
            }
        };
        let mut line = |[from, to]: [[f32; 2]; 2]| {
            let (low, high) = if from[1] <= to[1] { (from, to) } else { (to, from) };
            if high[1] < top || low[1] > bottom {
                return;
            }
            let at = |y: f32| match high[1] - low[1] {
                height if height > 0.0 => low[0] + (high[0] - low[0]) * (y - low[1]) / height,
                _ => low[0],
            };
            let ends = match high[1] > low[1] {
                true => [at(top.max(low[1])), at(bottom.min(high[1]))],
                false => [low[0], high[0]],
            };
            include(ends[0].min(ends[1]), ends[0].max(ends[1]));
        };
        for [from, to] in lines {
            line([*from, *to]);
            let away = [to[0] - from[0], to[1] - from[1]];
            let length = away[0].hypot(away[1]);
            if self.margin > 0.0 && length > 0.0 {
                // The same line at the distance, on either side.
                let [x, y] = [-away[1] / length * self.margin, away[0] / length * self.margin];
                for (x, y) in [(x, y), (-x, -y)] {
                    line([[from[0] + x, from[1] + y], [to[0] + x, to[1] + y]]);
                }
            }
        }
        if self.margin > 0.0 {
            // And circles around the ends.
            for [[x, y], _] in lines {
                let distance = (top - y).max(y - bottom).max(0.0);
                if distance < self.margin {
                    let reach = (self.margin * self.margin - distance * distance).sqrt();
                    include(x - reach, x + reach);
                }
            }
        }
        self.settled(found)
    }

    fn settled(&self, found: Option<[f32; 2]>) -> Option<[f32; 2]> {
        found.map(|ends| if self.is_rough { ends.map(f32::round) } else { ends })
    }
}

/// The radius of a corner that is this much further in, or out if negative:
/// <https://drafts.csswg.org/css-shapes/#valdef-shape-box-margin-box>
fn follow(radius: f32, inset: f32) -> f32 {
    let share = radius / -inset;
    match inset < 0.0 && share < 1.0 {
        true => radius - inset * (1.0 + (share - 1.0).powi(3)),
        false => (radius - inset).max(0.0),
    }
}

/// The points of a rectangle with round corners, clockwise from the top left.
fn corners([x, y, width, height]: [f32; 4], mut radii: [[f32; 2]; 4]) -> Vec<[f32; 2]> {
    // Corners that would overlap get smaller together.
    let [a, b, c, d] = radii;
    let sums = [(a[0] + b[0], width), (d[0] + c[0], width), (a[1] + d[1], height), (b[1] + c[1], height)];
    let scale = sums.iter().filter(|(sum, _)| *sum > 0.0).map(|(sum, side)| side / sum).fold(1.0, f32::min);
    radii.iter_mut().flatten().for_each(|radius| *radius *= scale);
    let places = [[x, y], [x + width, y], [x + width, y + height], [x, y + height]];
    let inwards = [[1.0, 1.0], [-1.0, 1.0], [-1.0, -1.0], [1.0, -1.0]];
    let mut points = Vec::new();
    for (index, ((corner, [across, down]), [rx, ry])) in
        places.into_iter().zip(inwards).zip(radii).enumerate()
    {
        if rx <= 0.0 || ry <= 0.0 {
            points.push(corner);
            continue;
        }
        let center = [corner[0] + across * rx, corner[1] + down * ry];
        for step in 0..=STEPS {
            // Every other corner starts at its vertical end.
            let step = if index % 2 == 0 { step } else { STEPS - step };
            let (sin, cos) = (f32::from(step) / f32::from(STEPS) * FRAC_PI_2).sin_cos();
            points.push([center[0] - across * rx * cos, center[1] - down * ry * sin]);
        }
    }
    points
}
