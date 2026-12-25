//! Matrices taken apart, so that what is between them turns and stretches
//! evenly: <https://drafts.csswg.org/css-transforms-2/#matrix-interpolation>

use super::{IDENTITY, Matrix, multiply, rotation, scaling, translation};
use crate::values::mix::How;

/// A matrix that stays flat.
struct Flat {
    translate: [f32; 2],
    scale: [f32; 2],
    /// In radians.
    angle: f32,
    /// What is left, by column.
    rest: [[f32; 2]; 2],
}

struct Deep {
    translate: [f32; 3],
    scale: [f32; 3],
    /// Between x and y, x and z, and y and z.
    skew: [f32; 3],
    perspective: [f32; 4],
    quaternion: [f32; 4],
}

pub fn is_flat(m: &Matrix) -> bool {
    m[2] == IDENTITY[2]
        && [m[0], m[1], m[3]].iter().all(|column| column[2] == 0.0)
        && [m[0][3], m[1][3], m[3][3]] == [0.0, 0.0, 1.0]
}

/// Whether there is anything between this and other matrices.
pub fn can_mix(m: &Matrix) -> bool {
    if is_flat(m) { flat(m).is_some() } else { deep(m).is_some() }
}

pub fn mix(a: &Matrix, b: &Matrix, how: How) -> Matrix {
    let mixed = if is_flat(a) && is_flat(b) {
        flat(a).zip(flat(b)).map(|(a, b)| a.mix(b, how))
    } else {
        deep(a).zip(deep(b)).map(|(a, b)| a.mix(&b, how))
    };
    mixed.filter(|m| m.iter().flatten().all(|n| n.is_finite())).unwrap_or(how.either(*a, *b))
}

fn flat(m: &Matrix) -> Option<Flat> {
    let [mut first, mut second] = [[m[0][0], m[0][1]], [m[1][0], m[1][1]]];
    let determinant = first[0] * second[1] - first[1] * second[0];
    if determinant == 0.0 || !determinant.is_finite() {
        return None;
    }
    let mut scale = [first[0].hypot(first[1]), second[0].hypot(second[1])];
    if determinant < 0.0 {
        // One axis is flipped, for which the shorter one is taken.
        let side = usize::from(first[0] >= second[1]);
        scale[side] = -scale[side];
    }
    first = first.map(|n| n / scale[0]);
    second = second.map(|n| n / scale[1]);
    let angle = first[1].atan2(first[0]);
    let (sin, cos) = (-first[1], first[0]);
    let turn = |[x, y]: [f32; 2]| [cos * x - sin * y, sin * x + cos * y];
    Some(Flat { translate: [m[3][0], m[3][1]], scale, angle, rest: [turn(first), turn(second)] })
}

impl Flat {
    fn mix(mut self, mut other: Self, how: How) -> Matrix {
        use std::f32::consts::{PI, TAU};
        let is_flipped = |a: &Self, b: &Self| a.scale[0] < 0.0 && b.scale[1] < 0.0;
        if is_flipped(&self, &other) || is_flipped(&other, &self) {
            self.scale = self.scale.map(|n| -n);
            self.angle += if self.angle < 0.0 { PI } else { -PI };
        }
        // The short way around.
        if matches!(how, How::Between(_)) && (self.angle - other.angle).abs() > PI {
            let larger = if self.angle > other.angle { &mut self.angle } else { &mut other.angle };
            *larger -= TAU;
        }
        let [x, y] = how.pair(self.translate, other.translate);
        let scale: [f32; 2] = std::array::from_fn(|at| how.numbers(self.scale[at], other.scale[at], 1.0));
        let rest = |column: usize, row: usize| {
            how.numbers(self.rest[column][row], other.rest[column][row], IDENTITY[column][row])
        };
        let mut matrix = IDENTITY;
        for (column, row) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
            matrix[column][row] = rest(column, row);
        }
        let turned =
            multiply(&translation([x, y, 0.0]), &rotation(super::Z, how.number(self.angle, other.angle)));
        multiply(&multiply(&turned, &matrix), &scaling([scale[0], scale[1], 1.0]))
    }
}

/// Solves `m` · `x` = `right`, where `m` is in columns.
fn solve(m: &Matrix, right: [f32; 4]) -> Option<[f32; 4]> {
    let mut rows: [[f64; 5]; 4] = std::array::from_fn(|row| {
        std::array::from_fn(|at| f64::from(if at < 4 { m[at][row] } else { right[row] }))
    });
    for column in 0..4 {
        let best = (column..4).max_by(|a, b| rows[*a][column].abs().total_cmp(&rows[*b][column].abs()))?;
        rows.swap(column, best);
        let pivot = rows[column];
        if pivot[column] == 0.0 {
            return None;
        }
        for (_, row) in rows.iter_mut().enumerate().filter(|(at, _)| *at != column) {
            let factor = row[column] / pivot[column];
            row.iter_mut().zip(pivot).for_each(|(value, other)| *value -= factor * other);
        }
    }
    Some(std::array::from_fn(|at| (rows[at][4] / rows[at][at]) as f32))
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn deep(m: &Matrix) -> Option<Deep> {
    if m[3][3] == 0.0 {
        return None;
    }
    let m = m.map(|column| column.map(|n| n / m[3][3]));
    let mut rows = [0, 1, 2].map(|at| [m[at][0], m[at][1], m[at][2]]);
    if dot(rows[0], cross(rows[1], rows[2])) == 0.0 {
        return None;
    }
    // The last row of a matrix is that of the perspective times the rest.
    let mut plain = m;
    plain[..3].iter_mut().for_each(|column| column[3] = 0.0);
    plain[3][3] = 1.0;
    let transposed: Matrix = std::array::from_fn(|column| std::array::from_fn(|row| plain[row][column]));
    let perspective = solve(&transposed, [m[0][3], m[1][3], m[2][3], m[3][3]])?;

    let (mut scale, mut skew) = ([0.0; 3], [0.0; 3]);
    let normal = |row: &mut [f32; 3]| {
        let length = dot(*row, *row).sqrt();
        *row = row.map(|n| n / length);
        length
    };
    let less = |row: [f32; 3], other: [f32; 3], by: f32| std::array::from_fn(|at| row[at] - other[at] * by);
    scale[0] = normal(&mut rows[0]);
    skew[0] = dot(rows[0], rows[1]);
    rows[1] = less(rows[1], rows[0], skew[0]);
    scale[1] = normal(&mut rows[1]);
    skew[0] /= scale[1];
    skew[1] = dot(rows[0], rows[2]);
    rows[2] = less(rows[2], rows[0], skew[1]);
    skew[2] = dot(rows[1], rows[2]);
    rows[2] = less(rows[2], rows[1], skew[2]);
    scale[2] = normal(&mut rows[2]);
    skew[1] /= scale[2];
    skew[2] /= scale[2];
    if dot(rows[0], cross(rows[1], rows[2])) < 0.0 {
        scale = scale.map(|n| -n);
        rows = rows.map(|row| row.map(|n| -n));
    }
    let half = |x: f32, y: f32, z: f32| {
        let sum = 1.0 + x * rows[0][0] + y * rows[1][1] + z * rows[2][2];
        0.5 * sum.max(0.0).sqrt()
    };
    let signed = |n: f32, positive: f32, negative: f32| if positive < negative { -n } else { n };
    let quaternion = [
        signed(half(1.0, -1.0, -1.0), rows[1][2], rows[2][1]),
        signed(half(-1.0, 1.0, -1.0), rows[2][0], rows[0][2]),
        signed(half(-1.0, -1.0, 1.0), rows[0][1], rows[1][0]),
        half(1.0, 1.0, 1.0),
    ];
    Some(Deep { translate: [m[3][0], m[3][1], m[3][2]], scale, skew, perspective, quaternion })
}

impl Deep {
    fn mix(&self, other: &Self, how: How) -> Matrix {
        let three = |a: [f32; 3], b: [f32; 3], neutral: f32| -> [f32; 3] {
            std::array::from_fn(|at| how.numbers(a[at], b[at], neutral))
        };
        let mut matrix = IDENTITY;
        for (at, column) in matrix.iter_mut().enumerate() {
            column[3] = how.numbers(self.perspective[at], other.perspective[at], IDENTITY[at][3]);
        }
        matrix = multiply(&matrix, &translation(three(self.translate, other.translate, 0.0)));
        let [x, y, z, w] = turn(self.quaternion, other.quaternion, how);
        matrix = multiply(&matrix, &rotation([x, y, z], 2.0 * w.clamp(-1.0, 1.0).acos()));
        let skew = three(self.skew, other.skew, 0.0);
        for (column, row, by) in [(2, 1, skew[2]), (2, 0, skew[1]), (1, 0, skew[0])] {
            let mut one = IDENTITY;
            one[column][row] = by;
            matrix = multiply(&matrix, &one);
        }
        multiply(&matrix, &scaling(three(self.scale, other.scale, 1.0)))
    }
}

/// The turn between two others, each an axis and an angle.
pub fn turn_around(both: [([f32; 3], f32); 2], how: How) -> ([f32; 3], f32) {
    let [a, b] = both.map(|(axis, angle)| {
        let (sin, cos) = (angle / 2.0).sin_cos();
        let length = dot(axis, axis).sqrt();
        let [x, y, z] = if length > 0.0 { axis.map(|n| n / length * sin) } else { [0.0; 3] };
        // Whole turns are nothing, whichever axis they are around.
        let is_whole = length == 0.0 || sin.abs() < 1e-6;
        [x, y, z, if is_whole { 1.0 } else { cos }]
    });
    let [x, y, z, w] = turn(a, b, how);
    let length = dot([x, y, z], [x, y, z]).sqrt();
    if length < 1e-6 {
        return (super::Z, 0.0);
    }
    ([x, y, z].map(|n| n / length), 2.0 * length.atan2(w))
}

/// The turn between two others.
fn turn(a: [f32; 4], b: [f32; 4], how: How) -> [f32; 4] {
    let How::Between(at) = how else {
        // One after the other.
        let ([ax, ay, az, aw], [bx, by, bz, bw]) = (a, b);
        return [
            aw * bx + ax * bw + ay * bz - az * by,
            aw * by - ax * bz + ay * bw + az * bx,
            aw * bz + ax * by - ay * bx + az * bw,
            aw * bw - ax * bx - ay * by - az * bz,
        ];
    };
    let along = a.iter().zip(b).map(|(a, b)| a * b).sum::<f32>().clamp(-1.0, 1.0);
    if along.abs() > 0.999_999 {
        return a;
    }
    let angle = along.acos();
    let share = (at * angle).sin() / (1.0 - along * along).sqrt();
    let own = (at * angle).cos() - along * share;
    std::array::from_fn(|at| a[at] * own + b[at] * share)
}
