//! Points along outlines, and which way they go there.

use spook_text::OutlineCommand;
use std::f32::consts::PI;

type Point = [f32; 2];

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

/// A path as straight pieces, to go along.
#[derive(Clone, Debug, Default)]
pub struct Track {
    /// Points, and how far along they are. A jump does not add to that.
    points: Vec<(Point, f64)>,
    /// The directions at both ends of the piece before each point, in radians.
    angles: Vec<[f32; 2]>,
}

/// How many pieces a curve has.
const STEPS: u8 = 64;

impl Track {
    pub fn new(path: &[OutlineCommand]) -> Self {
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

    /// How far along each command of the path that this was made of ends.
    pub fn stops(&self, path: &[OutlineCommand]) -> Vec<f32> {
        let mut end = 0;
        let stop = |command: &OutlineCommand| {
            let is_curve = matches!(command, OutlineCommand::Quad(..) | OutlineCommand::Cubic(..));
            end += if is_curve { usize::from(STEPS) } else { 1 };
            self.points.get(end - 1).map_or(0.0, |(_, length)| *length as f32)
        };
        path.iter().map(stop).collect()
    }

    /// Whether any of it is in an area.
    pub fn crosses(&self, [x, y, width, height]: [f32; 4]) -> bool {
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
        let length = f64::from(self.length());
        // Points can be too far away for any number, and so nowhere.
        if !length.is_finite() || distance.is_nan() {
            return self.points.first().map(|(point, _)| (*point, 0.0));
        }
        let distance = f64::from(distance).clamp(0.0, length);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outlines::parse_path;

    #[test]
    fn tracks_know_points_and_directions() {
        let track = Track::new(&parse_path("M0 0 H10 M20 0 V10"));
        assert_eq!(track.length(), 20.0);
        assert_eq!(track.at(5.0), Some(([5.0, 0.0], 0.0)));
        assert_eq!(track.at(15.0), Some(([20.0, 5.0], std::f32::consts::FRAC_PI_2)));
        assert_eq!(track.at(99.0).unwrap().0, [20.0, 10.0]);
    }

    #[test]
    fn stops_are_where_shorter_paths_end() {
        let path = parse_path("M5 5 H10 Q20 5 20 20 C20 30 0 30 0 0 Z M90 90 L90 100 Z");
        let one_by_one: Vec<f32> = (1..=path.len()).map(|end| Track::new(&path[..end]).length()).collect();
        assert_eq!(Track::new(&path).stops(&path), one_by_one);
        assert!(Track::new(&[]).stops(&[]).is_empty());
    }

    #[test]
    fn paths_that_go_too_far_stay_where_they_start() {
        for path in ["M1 2h3e38h3e38h3e38", "M1 2h3e38h-3e38h-3e38", "M1 2C3e38 0-3e38 0 3e38 0"] {
            let track = Track::new(&parse_path(path));
            for distance in [0.0, 5.0, f32::INFINITY, f32::NAN, track.length()] {
                assert_eq!(track.at(distance), Some(([1.0, 2.0], 0.0)), "{path} {distance}");
            }
        }
        assert_eq!(Track::new(&parse_path("M1 2h9")).at(f32::NAN), Some(([1.0, 2.0], 0.0)));
    }
}
