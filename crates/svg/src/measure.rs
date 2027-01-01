//! Sizes and lengths of outlines.

use crate::matrix::{Matrix, place};
pub use spook_layout::track::{Track, cubic, raise};
use spook_text::OutlineCommand;

/// `[x, y, width, height]`.
pub type Area = [f32; 4];
type Point = [f32; 2];

/// The smallest area around both.
pub fn union(a: Option<Area>, b: Option<Area>) -> Option<Area> {
    let (Some(a), Some(b)) = (a, b) else { return a.or(b) };
    let (x, y) = (a[0].min(b[0]), a[1].min(b[1]));
    Some([x, y, (a[0] + a[2]).max(b[0] + b[2]) - x, (a[1] + a[3]).max(b[1] + b[3]) - y])
}

/// The area around a transformed one.
pub fn transform_area(matrix: Matrix, [x, y, width, height]: Area) -> Area {
    around([[x, y], [x + width, y], [x, y + height], [x + width, y + height]].map(|p| place(matrix, p)))
        .unwrap_or_default()
}

/// The box around some points.
pub fn bounds_of(points: [Point; 4]) -> Area {
    around(points).unwrap_or_default()
}

fn around(points: impl IntoIterator<Item = Point>) -> Option<Area> {
    let mut extents = Extents::default();
    for point in points {
        extents.add(point);
    }
    extents.area()
}

/// Keep the extreme coordinates until the last point, then compute the size.
#[derive(Default)]
struct Extents {
    corners: Option<[Point; 2]>,
}

impl Extents {
    fn add(&mut self, point: Point) {
        let Some([min, max]) = &mut self.corners else {
            self.corners = Some([point; 2]);
            return;
        };
        for axis in 0..2 {
            min[axis] = min[axis].min(point[axis]);
            max[axis] = max[axis].max(point[axis]);
        }
    }

    fn curve(&mut self, curve: [Point; 4]) {
        self.add(curve[3]);
        for axis in 0..2 {
            for t in turns(curve.map(|p| p[axis])).into_iter().flatten() {
                self.add(cubic(curve, t));
            }
        }
    }

    fn area(self) -> Option<Area> {
        let [min, max] = self.corners?;
        Some([min[0], min[1], max[0] - min[0], max[1] - min[1]])
    }
}

/// The exact area that an outline covers.
pub fn bounds(path: &[OutlineCommand]) -> Option<Area> {
    let mut extents = Extents::default();
    let (mut at, mut start) = ([0.0; 2], [0.0; 2]);
    // Points that nothing is drawn from do not count, unless they are alone.
    let mut lonely = None;
    for command in path {
        if !matches!(command, OutlineCommand::Move(_) | OutlineCommand::Close) && lonely.take().is_some() {
            extents.add(at);
        }
        match *command {
            OutlineCommand::Move(to) => {
                (at, start) = (to, to);
                lonely = Some(to);
            }
            OutlineCommand::Line(to) => {
                extents.add(to);
                at = to;
            }
            OutlineCommand::Quad(control, to) => {
                extents.curve(raise(at, control, to));
                at = to;
            }
            OutlineCommand::Cubic(a, b, to) => {
                extents.curve([at, a, b, to]);
                at = to;
            }
            OutlineCommand::Close => {
                extents.add(start);
                at = start;
                lonely = None;
            }
        }
    }
    extents.area().or_else(|| around(lonely))
}

/// Where a curve changes direction along one axis.
fn turns([p0, p1, p2, p3]: [f32; 4]) -> [Option<f32>; 2] {
    let a = -p0 + 3.0 * p1 - 3.0 * p2 + p3;
    let b = 2.0 * (p0 - 2.0 * p1 + p2);
    let c = p1 - p0;
    let inside = |t: f32| (t > 0.0 && t < 1.0).then_some(t);
    if a.abs() < 1e-6 * (b.abs() + c.abs()) {
        return [inside(-c / b), None];
    }
    let root = (b * b - 4.0 * a * c).sqrt();
    [inside((-b + root) / (2.0 * a)), inside((-b - root) / (2.0 * a))]
}

/// Whether a point is inside of an outline.
pub fn contains(path: &[OutlineCommand], even_odd: bool, [x, y]: Point) -> bool {
    let mut turns = 0;
    let (mut at, mut start) = ([0.0; 2], [0.0; 2]);
    let mut line = |from: Point, to: Point| {
        if (from[1] <= y) != (to[1] <= y) {
            let share = (y - from[1]) / (to[1] - from[1]);
            if from[0] + share * (to[0] - from[0]) > x {
                turns += if to[1] > from[1] { 1 } else { -1 };
            }
        }
    };
    for command in path {
        let from = at;
        let mut curve = |points: [Point; 4]| {
            const STEPS: u8 = 32;
            for step in 1..=STEPS {
                let to = cubic(points, f32::from(step) / f32::from(STEPS));
                line(std::mem::replace(&mut at, to), to);
            }
        };
        match *command {
            OutlineCommand::Quad(control, to) => curve(raise(from, control, to)),
            OutlineCommand::Cubic(a, b, to) => curve([from, a, b, to]),
            OutlineCommand::Line(to) => line(std::mem::replace(&mut at, to), to),
            OutlineCommand::Close => line(std::mem::replace(&mut at, start), start),
            OutlineCommand::Move(to) => {
                line(at, start);
                (start, at) = (to, to);
            }
        }
    }
    line(at, start);
    if even_odd { turns % 2 != 0 } else { turns != 0 }
}

/// The same, or whether it is on the outline itself.
pub fn touches(path: &[OutlineCommand], even_odd: bool, point: Point) -> bool {
    // Far from the origin, there are fewer digits left.
    let near = point.map(|n| (n.abs() * 2e-7).max(5e-4));
    let edge = [point[0] - near[0], point[1] - near[1], 2.0 * near[0], 2.0 * near[1]];
    let corners = path.iter().flat_map(|command| match *command {
        OutlineCommand::Move(a) | OutlineCommand::Line(a) => [a, a, a],
        OutlineCommand::Quad(a, b) => [a, b, b],
        OutlineCommand::Cubic(a, b, c) => [a, b, c],
        OutlineCommand::Close => [[f32::NAN; 2]; 3],
    });
    let (mut min, mut max) = ([f32::INFINITY; 2], [f32::NEG_INFINITY; 2]);
    for corner in corners {
        for axis in 0..2 {
            (min[axis], max[axis]) = (min[axis].min(corner[axis]), max[axis].max(corner[axis]));
        }
    }
    (0..2).all(|axis| edge[axis] <= max[axis] && edge[axis] + 2.0 * near[axis] >= min[axis])
        && (contains(path, even_odd, point) || Track::new(path).crosses(edge))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_path;

    #[test]
    fn curves_do_not_reach_their_control_points() {
        let area = bounds(&parse_path("M0 0 C0 100 100 100 100 0")).unwrap();
        assert_eq!(area[0..3], [0.0, 0.0, 100.0]);
        assert!((area[3] - 75.0).abs() < 1e-3);
        assert_eq!(bounds(&parse_path("M0 0 Q12 6 0 12")), Some([0.0, 0.0, 6.0, 12.0]));
    }

    #[test]
    fn bounds_of_isolated_moves_and_closed_subpaths() {
        assert_eq!(bounds(&[]), None);
        assert_eq!(bounds(&parse_path("M7 8 M3 4")), Some([3.0, 4.0, 0.0, 0.0]));
        assert_eq!(bounds(&parse_path("M2 4Z M9 9")), Some([2.0, 4.0, 0.0, 0.0]));
        assert_eq!(bounds(&parse_path("M5 5 M0 0 L1 2")), Some([0.0, 0.0, 1.0, 2.0]));
    }

    #[test]
    fn bounds_follow_changes_to_a_long_polyline() {
        let mut path = vec![OutlineCommand::Move([0.0, 0.0])];
        path.extend((1..=4096).map(|x| OutlineCommand::Line([x as f32, 1.0])));
        path[2048] = OutlineCommand::Line([2048.0, -5.0]);
        assert_eq!(bounds(&path), Some([0.0, -5.0, 4096.0, 6.0]));
        path[2048] = OutlineCommand::Line([2048.0, 7.0]);
        assert_eq!(bounds(&path), Some([0.0, 0.0, 4096.0, 7.0]));
    }

    #[test]
    fn points_are_inside_or_not() {
        let ring = parse_path("M0 0H9V9H0Z M3 3H6V6H3Z");
        assert!(contains(&ring, false, [4.0, 4.0]) && !contains(&ring, true, [4.0, 4.0]));
        assert!(contains(&ring, true, [1.0, 1.0]) && !contains(&ring, false, [10.0, 1.0]));
    }
}
