//! Sizes and lengths of outlines.

use crate::matrix::{Matrix, place};
use spook_text::OutlineCommand;
use std::f32::consts::PI;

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
    let mut points = points.into_iter();
    let first = points.next()?;
    let (min, max) = points.fold((first, first), |(min, max), p| {
        ([min[0].min(p[0]), min[1].min(p[1])], [max[0].max(p[0]), max[1].max(p[1])])
    });
    Some([min[0], min[1], max[0] - min[0], max[1] - min[1]])
}

fn mix(from: Point, to: Point, t: f32) -> Point {
    [from[0] + (to[0] - from[0]) * t, from[1] + (to[1] - from[1]) * t]
}

/// A point of a curve.
pub fn cubic([a, b, c, d]: [Point; 4], t: f32) -> Point {
    let (ab, bc, cd) = (mix(a, b, t), mix(b, c, t), mix(c, d, t));
    mix(mix(ab, bc, t), mix(bc, cd, t), t)
}

/// Which way a curve goes at one of its points.
fn slope([a, b, c, d]: [Point; 4], t: f32) -> Point {
    let (ab, bc, cd) = (mix(a, b, t), mix(b, c, t), mix(c, d, t));
    let (from, to) = (mix(ab, bc, t), mix(bc, cd, t));
    [to[0] - from[0], to[1] - from[1]]
}

/// The same curve with another control point.
pub fn raise(from: Point, control: Point, to: Point) -> [Point; 4] {
    [from, mix(from, control, 2.0 / 3.0), mix(to, control, 2.0 / 3.0), to]
}

/// The exact area that an outline covers.
pub fn bounds(path: &[OutlineCommand]) -> Option<Area> {
    let mut points = Vec::with_capacity(path.len());
    let (mut at, mut start) = ([0.0; 2], [0.0; 2]);
    // Points that nothing is drawn from do not count, unless they are alone.
    let mut lonely = None;
    for command in path {
        let curve = |points: &mut Vec<Point>, curve: [Point; 4]| {
            points.push(curve[3]);
            for axis in 0..2 {
                let turns = turns(curve.map(|p| p[axis]));
                points.extend(turns.into_iter().flatten().map(|t| cubic(curve, t)));
            }
        };
        if !matches!(command, OutlineCommand::Move(_) | OutlineCommand::Close) && lonely.take().is_some() {
            points.push(at);
        }
        match *command {
            OutlineCommand::Move(to) => {
                (at, start) = (to, to);
                lonely = Some(to);
            }
            OutlineCommand::Line(to) => {
                points.push(to);
                at = to;
            }
            OutlineCommand::Quad(control, to) => {
                curve(&mut points, raise(at, control, to));
                at = to;
            }
            OutlineCommand::Cubic(a, b, to) => {
                curve(&mut points, [at, a, b, to]);
                at = to;
            }
            OutlineCommand::Close => {
                points.push(start);
                at = start;
                lonely = None;
            }
        }
    }
    if points.is_empty() {
        points.extend(lonely);
    }
    around(points)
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

/// A path as straight pieces, to go along.
#[derive(Clone, Debug, Default)]
pub struct Track {
    /// Points, and how far along they are. A jump does not add to that.
    points: Vec<(Point, f64)>,
    /// The directions at both ends of the piece before each point, in radians.
    angles: Vec<[f32; 2]>,
}

impl Track {
    pub fn new(path: &[OutlineCommand]) -> Self {
        const STEPS: u8 = 64;
        let mut points: Vec<(Point, f64)> = Vec::new();
        let mut angles: Vec<[f32; 2]> = Vec::new();
        let (mut at, mut start, mut length) = ([0.0; 2], [0.0; 2], 0.0);
        let mut go = |at: &mut Point, to: Point, curve: Option<([Point; 4], u8)>| {
            length += f64::from(to[0] - at[0]).hypot(f64::from(to[1] - at[1]));
            points.push((to, length));
            let straight = (to[1] - at[1]).atan2(to[0] - at[0]);
            let angle = |curve: [Point; 4], step: u8| {
                let [x, y] = slope(curve, f32::from(step) / f32::from(STEPS));
                if x == 0.0 && y == 0.0 { straight } else { y.atan2(x) }
            };
            angles.push(curve.map_or([straight; 2], |(curve, n)| [angle(curve, n - 1), angle(curve, n)]));
            *at = to;
        };
        for command in path {
            let (curve, to) = match *command {
                OutlineCommand::Move(to) => {
                    (at, start) = (to, to);
                    (None, to)
                }
                OutlineCommand::Line(to) => (None, to),
                OutlineCommand::Quad(control, to) => (Some(raise(at, control, to)), to),
                OutlineCommand::Cubic(a, b, to) => (Some([at, a, b, to]), to),
                OutlineCommand::Close => (None, start),
            };
            match curve {
                Some(curve) => (1..=STEPS).for_each(|n| {
                    go(&mut at, cubic(curve, f32::from(n) / f32::from(STEPS)), Some((curve, n)));
                }),
                None => go(&mut at, to, None),
            }
        }
        Self { points, angles }
    }

    pub fn length(&self) -> f32 {
        self.points.last().map_or(0.0, |(_, length)| *length as f32)
    }

    /// Whether any of it is in an area.
    pub fn crosses(&self, [x, y, width, height]: Area) -> bool {
        self.points.windows(2).any(|pair| {
            let ((from, start), (to, end)) = (pair[0], pair[1]);
            if start == end {
                return false;
            }
            // The part of the line that is between both pairs of sides.
            let (mut first, mut last) = (0.0_f32, 1.0_f32);
            for (from, to, min, max) in [(from[0], to[0], x, x + width), (from[1], to[1], y, y + height)] {
                if from == to {
                    if from <= min || from >= max {
                        return false;
                    }
                    continue;
                }
                let (a, b) = ((min - from) / (to - from), (max - from) / (to - from));
                (first, last) = (first.max(a.min(b)), last.min(a.max(b)));
            }
            first < last
        })
    }

    /// The point at a distance from the start, and the direction there in
    /// radians.
    pub fn at(&self, distance: f32) -> Option<(Point, f32)> {
        let distance = f64::from(distance).clamp(0.0, f64::from(self.length()));
        let next = self.points.partition_point(|(_, length)| *length < distance);
        // The first piece after the point that is one.
        let end = (next.max(1)..self.points.len()).find(|n| self.points[*n].1 > self.points[n - 1].1);
        let end = end.or_else(|| (1..self.points.len()).rfind(|n| self.points[*n].1 > self.points[n - 1].1));
        let Some(end) = end else { return self.points.first().map(|(point, _)| (*point, 0.0)) };
        let ((from, start), (to, stop)) = (self.points[end - 1], self.points[end]);
        let share = ((distance - start) / (stop - start)).clamp(0.0, 1.0) as f32;
        let [first, last] = self.angles[end];
        // The shorter way around.
        let turn = (last - first + PI).rem_euclid(2.0 * PI) - PI;
        Some((mix(from, to, share), first + turn * share))
    }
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
        assert_eq!(bounds(&parse_path("M5 5 M0 0 L1 2")), Some([0.0, 0.0, 1.0, 2.0]));
    }

    #[test]
    fn tracks_know_points_and_directions() {
        let track = Track::new(&parse_path("M0 0 H10 M20 0 V10"));
        assert_eq!(track.length(), 20.0);
        assert_eq!(track.at(5.0), Some(([5.0, 0.0], 0.0)));
        assert_eq!(track.at(15.0), Some(([20.0, 5.0], std::f32::consts::FRAC_PI_2)));
        assert_eq!(track.at(99.0).unwrap().0, [20.0, 10.0]);
    }

    #[test]
    fn points_are_inside_or_not() {
        let ring = parse_path("M0 0H9V9H0Z M3 3H6V6H3Z");
        assert!(contains(&ring, false, [4.0, 4.0]) && !contains(&ring, true, [4.0, 4.0]));
        assert!(contains(&ring, true, [1.0, 1.0]) && !contains(&ring, false, [10.0, 1.0]));
    }
}
