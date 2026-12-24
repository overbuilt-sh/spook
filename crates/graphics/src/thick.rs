//! Letters as thick as macOS draws them.
//!
//! Core Text moves the edges of letters outwards unless a program asks it not
//! to, by an amount that depends on their size and on how bright they are. The
//! numbers here were measured, by drawing with it and counting what it covers.

use spook_css::Color;
use spook_text::OutlineCommand;

/// The most that letters grow, in pixels.
const MOST: f32 = 0.6;
/// How much they grow in ems, up to each brightness.
const STEPS: [(f32, f32); 5] =
    [(0.375, 0.0117), (0.625, 0.0168), (0.825, 0.0216), (0.925, 0.0266), (f32::INFINITY, 0.0302)];
/// The most that sharp corners move, for each unit that edges do.
const SHARPEST: f32 = 2.0;

/// How much wider and higher letters are, in ems. `pixels` is how many of the
/// screen's there are in an em.
pub fn growth(color: Color, pixels: f32) -> f32 {
    let light = |part: u8, weight: f32| weight * (f32::from(part) / 255.0).powf(2.2);
    let light = light(color.r, 0.2126) + light(color.g, 0.7152) + light(color.b, 0.0722);
    let brightness = light.powf(1.0 / 2.2);
    let step = STEPS.iter().find(|(limit, _)| brightness < *limit).map_or(0.0, |(_, growth)| *growth);
    if pixels > 0.0 { step.min(MOST / pixels) } else { 0.0 }
}

/// Moves the edges of a shape outwards, half as far as it grows in total. The
/// lowest edges stay on their line, so that all of the growth is upwards.
pub fn grown(mut outline: Vec<OutlineCommand>, growth: f32) -> Vec<OutlineCommand> {
    if growth <= 0.0 {
        return outline;
    }
    let mut points: Vec<[f32; 2]> = Vec::new();
    let mut contours = vec![0];
    for command in &outline {
        match *command {
            OutlineCommand::Move(to) => {
                if contours.last() != Some(&points.len()) {
                    contours.push(points.len());
                }
                points.push(to);
            }
            OutlineCommand::Line(to) => points.push(to),
            OutlineCommand::Quad(a, to) => points.extend([a, to]),
            OutlineCommand::Cubic(a, b, to) => points.extend([a, b, to]),
            OutlineCommand::Close => {}
        }
    }
    contours.push(points.len());
    // Holes go around the other way, so this tells where the outside is.
    let area: f32 = contours.windows(2).map(|ends| area(&points[ends[0]..ends[1]])).sum();
    let by = if area < 0.0 { -growth / 2.0 } else { growth / 2.0 };
    let mut moved = Vec::with_capacity(points.len());
    for ends in contours.windows(2) {
        let contour = &points[ends[0]..ends[1]];
        moved.extend((0..contour.len()).map(|index| {
            let [x, y] = contour[index];
            let [dx, dy] = corner(contour, index);
            [x + dx * by, y + dy * by - growth / 2.0]
        }));
    }
    let mut moved = moved.into_iter();
    let mut next = |point: &mut [f32; 2]| *point = moved.next().unwrap_or(*point);
    for command in &mut outline {
        match command {
            OutlineCommand::Move(to) | OutlineCommand::Line(to) => next(to),
            OutlineCommand::Quad(a, to) => [a, to].into_iter().for_each(&mut next),
            OutlineCommand::Cubic(a, b, to) => [a, b, to].into_iter().for_each(&mut next),
            OutlineCommand::Close => {}
        }
    }
    outline
}

fn area(contour: &[[f32; 2]]) -> f32 {
    let next = contour.iter().cycle().skip(1);
    contour.iter().zip(next).map(|(a, b)| a[0] * b[1] - a[1] * b[0]).sum::<f32>() / 2.0
}

/// Where a point goes when the edges on both sides of it move by one, to the
/// right of where they lead if y goes up, and to the left if it goes down.
fn corner(contour: &[[f32; 2]], index: usize) -> [f32; 2] {
    let count = contour.len();
    let point = contour[index];
    let way = |to: [f32; 2], sign: f32| {
        let [x, y] = [(to[0] - point[0]) * sign, (to[1] - point[1]) * sign];
        let length = x.hypot(y);
        (length > 1e-6).then_some([x / length, y / length])
    };
    // Points can be on top of each other.
    let before = (1..count).find_map(|back| way(contour[(index + count - back) % count], -1.0));
    let after = (1..count).find_map(|on| way(contour[(index + on) % count], 1.0));
    let (Some(a), Some(b)) = (before, after) else { return [0.0; 2] };
    let sum = [a[1] + b[1], -a[0] - b[0]];
    let shared = 1.0 + a[0] * b[0] + a[1] * b[1];
    let scale = 1.0 / shared.max(1e-3);
    let length = sum[0].hypot(sum[1]) * scale;
    let scale = if length > SHARPEST { scale * SHARPEST / length } else { scale };
    sum.map(|part| part * scale)
}

#[cfg(test)]
mod tests {
    use super::*;
    use OutlineCommand::{Close, Line, Move};

    fn bounds(outline: &[OutlineCommand]) -> [f32; 4] {
        let points = outline.iter().filter_map(|command| match command {
            Move(to) | Line(to) => Some(*to),
            _ => None,
        });
        points.fold([f32::MAX, f32::MAX, f32::MIN, f32::MIN], |[l, t, r, b], [x, y]| {
            [l.min(x), t.min(y), r.max(x), b.max(y)]
        })
    }

    fn close(a: [f32; 4], b: [f32; 4]) {
        assert!(a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-5), "{a:?} {b:?}");
    }

    #[test]
    fn strokes_grow_and_holes_shrink() {
        let outer = [Move([0.0, 0.0]), Line([1.0, 0.0]), Line([1.0, -1.0]), Line([0.0, -1.0]), Close];
        let hole = [Move([0.2, -0.2]), Line([0.2, -0.8]), Line([0.8, -0.8]), Line([0.8, -0.2]), Close];
        let mut both = outer.to_vec();
        both.extend(hole);
        let grown_both = grown(both.clone(), 0.1);
        // The lower edge stays, and the upper one moves twice as far.
        close(bounds(&grown_both[..5]), [-0.05, -1.1, 1.05, 0.0]);
        close(bounds(&grown_both[5..]), [0.25, -0.8, 0.75, -0.3]);
        // It does not matter which way around they go.
        let turned: Vec<_> = both
            .iter()
            .map(|command| match *command {
                Move([x, y]) => Move([1.0 - x, y]),
                Line([x, y]) => Line([1.0 - x, y]),
                other => other,
            })
            .collect();
        close(bounds(&grown(turned, 0.1)[..5]), [-0.05, -1.1, 1.05, 0.0]);
        assert_eq!(grown(both.clone(), 0.0), both);
    }

    #[test]
    fn bright_letters_grow_more() {
        let grey = |n| Color { r: n, g: n, b: n, a: 255 };
        let at = |color, pixels| (growth(color, pixels) * pixels * 100.0).round();
        assert_eq!(at(Color::BLACK, 32.0), 37.0);
        assert_eq!(at(grey(120), 26.0), 44.0);
        assert_eq!(at(grey(255), 16.0), 48.0);
        assert_eq!(at(grey(255), 32.0), 60.0);
        assert_eq!(at(Color::BLACK, 72.0), 60.0);
        assert!(growth(Color { r: 0, g: 25, b: 255, a: 255 }, 20.0) < 0.012);
    }
}
