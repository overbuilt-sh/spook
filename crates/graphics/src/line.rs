//! Lines on text: <https://drafts.csswg.org/css-text-decor-4/>

use crate::canvas::Canvas;
use spook_css::Color;
use spook_css::decoration::LineStyle;
use tiny_skia::{LineCap, Path, PathBuilder, PathSegment, Point, Stroke, StrokeDash, Transform};

/// Curves are followed in this many steps.
const STEPS: usize = 8;
/// The most waves that are drawn on one line.
const MAX_WAVES: f32 = 10_000.0;

/// What is left of a line around gaps, which are in no order.
pub fn parts([x, y, width, height]: [f32; 4], gaps: &[[f32; 2]]) -> Vec<[f32; 4]> {
    let mut gaps = gaps.to_vec();
    gaps.sort_by(|a, b| a[0].total_cmp(&b[0]));
    let (mut start, end) = (x, x + width);
    let mut parts = Vec::new();
    for [from, to] in gaps.into_iter().chain([[end, end]]) {
        let from = from.min(end);
        if from > start {
            parts.push([start, y, from - start, height]);
        }
        start = start.max(to);
    }
    parts
}

/// The part of a line across a glyph that its outline is on, if any.
pub fn crossing(outline: &Path, [top, bottom]: [f32; 2]) -> Option<[f32; 2]> {
    let bounds = outline.bounds();
    if bounds.bottom() <= top || bounds.top() >= bottom {
        return None;
    }
    let mut found: Option<[f32; 2]> = None;
    let mut edge = |a: Point, b: Point| {
        let (above, below) = if a.y <= b.y { (a, b) } else { (b, a) };
        if below.y <= top || above.y >= bottom {
            return;
        }
        let at = |y: f32| above.x + (below.x - above.x) * ((y - above.y) / (below.y - above.y));
        let ends = match above.y == below.y {
            true => [above.x, below.x],
            false => [at(above.y.max(top)), at(below.y.min(bottom))],
        };
        for x in ends {
            let [start, end] = found.get_or_insert([x, x]);
            (*start, *end) = (start.min(x), end.max(x));
        }
    };
    let mut start = Point::zero();
    let mut last = Point::zero();
    for segment in outline.segments() {
        let from = last;
        let mut curve = |at: &dyn Fn(f32) -> Point| {
            for step in 1..=STEPS {
                let next = at(step as f32 / STEPS as f32);
                edge(last, next);
                last = next;
            }
        };
        match segment {
            PathSegment::MoveTo(to) => (start, last) = (to, to),
            PathSegment::LineTo(to) => {
                edge(from, to);
                last = to;
            }
            PathSegment::QuadTo(a, to) => curve(&|t| mix(mix(from, a, t), mix(a, to, t), t)),
            PathSegment::CubicTo(a, b, to) => curve(&|t| {
                let (first, second, third) = (mix(from, a, t), mix(a, b, t), mix(b, to, t));
                mix(mix(first, second, t), mix(second, third, t), t)
            }),
            PathSegment::Close => {
                edge(from, start);
                last = start;
            }
        }
    }
    found
}

fn mix(a: Point, b: Point, t: f32) -> Point {
    Point::from_xy(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t)
}

/// Draws part of a line that is not solid. The pattern goes by the place on the
/// page, so that parts next to each other fit together.
pub fn draw(canvas: &mut Canvas, [x, y, width, thickness]: [f32; 4], style: LineStyle, color: Color) {
    let middle = y + thickness / 2.0;
    let unit = thickness.max(2.0);
    let period = match style {
        LineStyle::Dotted => 2.0 * thickness,
        LineStyle::Dashed => 5.0 * thickness,
        _ => 4.0 * unit,
    };
    let start = (x / period).floor() * period;
    let count = ((x + width - start) / period).ceil().min(MAX_WAVES);
    let mut stroke = Stroke { width: thickness, ..Stroke::default() };
    let mut builder = PathBuilder::new();
    match style {
        LineStyle::Wavy => {
            builder.move_to(start - period, middle);
            for wave in 0..count as usize + 2 {
                let left = start + (wave as f32 - 1.0) * period;
                let (half, reach) = (left + period / 2.0, 3.0 * unit);
                builder.cubic_to(half, middle + reach, half, middle - reach, left + period, middle);
            }
        }
        _ => {
            // Dots have round ends, which make up all of their length.
            let (from, dash) = match style {
                LineStyle::Dotted if thickness >= 2.0 => {
                    stroke.line_cap = LineCap::Round;
                    (start + thickness / 2.0, [0.01, period - 0.01])
                }
                LineStyle::Dotted => (start, [thickness; 2]),
                _ => (start, [3.0 * thickness, 2.0 * thickness]),
            };
            if count < MAX_WAVES {
                stroke.dash = StrokeDash::new(dash.to_vec(), 0.0);
            }
            builder.move_to(from, middle);
            builder.line_to(start + count * period, middle);
        }
    }
    let Some(path) = builder.finish() else { return };
    let reach = 2.0 * unit + thickness;
    canvas.push_clip([x, y - reach, width, thickness + 2.0 * reach], Default::default());
    let paint = canvas.paint(color, true);
    let transform: Transform = canvas.transform;
    canvas.stroke_path(&path, &paint, &stroke, transform);
    canvas.pop();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_go_around_gaps() {
        let line = [10.0, 0.0, 100.0, 1.0];
        assert_eq!(parts(line, &[]), [line]);
        let gaps = [[50.0, 60.0], [0.0, 20.0], [55.0, 70.0], [105.0, 200.0]];
        assert_eq!(parts(line, &gaps), [[20.0, 0.0, 30.0, 1.0], [70.0, 0.0, 35.0, 1.0]]);
        assert_eq!(parts(line, &[[0.0, 200.0]]), <[[f32; 4]; 0]>::default());
    }

    #[test]
    fn gaps_are_where_an_outline_is() {
        let mut builder = PathBuilder::new();
        builder.move_to(0.0, 0.0);
        builder.line_to(10.0, 10.0);
        builder.line_to(0.0, 10.0);
        builder.close();
        let path = builder.finish().unwrap();
        assert_eq!(crossing(&path, [2.0, 4.0]), Some([0.0, 4.0]));
        assert_eq!(crossing(&path, [10.5, 12.0]), None);
    }
}
