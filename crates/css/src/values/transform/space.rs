//! What elements in one 3D space look like from the front:
//! <https://drafts.csswg.org/css-transforms-2/#3d-rendering-contexts>

use super::{IDENTITY, Matrix, translation};

pub fn multiply(outer: &Matrix, inner: &Matrix) -> Matrix {
    let mut out = [[0.0; 4]; 4];
    for (column, from) in out.iter_mut().zip(inner) {
        for (row, value) in column.iter_mut().enumerate() {
            *value = (0..4).map(|k| outer[k][row] * from[k]).sum();
        }
    }
    out
}

pub fn moved([x, y]: [f32; 2]) -> Matrix {
    translation([x, y, 0.0])
}

/// How a viewer sees things who is this far away from a point.
pub fn viewed(distance: f32, [x, y]: [f32; 2]) -> Matrix {
    let mut matrix = IDENTITY;
    matrix[2][3] = -1.0 / distance.max(1.0);
    multiply(&multiply(&moved([x, y]), &matrix), &moved([-x, -y]))
}

/// Where a point of a box ends up, before the division by the last number.
fn put(m: &Matrix, [x, y]: [f32; 2]) -> [f32; 4] {
    std::array::from_fn(|row| m[0][row] * x + m[1][row] * y + m[3][row])
}

fn determinant(m: &[[f64; 3]; 3]) -> f64 {
    m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
        + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
}

/// The determinant of what is left without a column and a row.
fn without(m: &Matrix, column: usize, row: usize) -> f64 {
    let skip = |at: usize, without: usize| if at < without { at } else { at + 1 };
    determinant(&std::array::from_fn(|c| {
        std::array::from_fn(|r| f64::from(m[skip(c, column)][skip(r, row)]))
    }))
}

fn whole(m: &Matrix) -> f64 {
    let part = |row: usize| f64::from(m[0][row]) * without(m, 0, row);
    part(0) - part(1) + part(2) - part(3)
}

/// Whether nothing shows because all depth is gone. Boxes without a width or
/// height still have a place.
pub(super) fn is_lost(m: &Matrix) -> bool {
    m[0][0] * m[1][1] != m[0][1] * m[1][0] && whole(m) == 0.0
}

/// The flat transform that comes closest to this around a point, which is the
/// same if the box is parallel to the window. `None` if nothing shows, as that
/// is behind the viewer or everything is in one plane.
pub fn flattened(m: &Matrix, at: [f32; 2]) -> Option<[f32; 6]> {
    let [across, down, _, w] = put(m, at);
    if w <= 1e-4 || is_lost(m) {
        return None;
    }
    let [x, y] = [across / w, down / w];
    let [a, b] = [m[0][0] - x * m[0][3], m[0][1] - y * m[0][3]].map(|n| n / w);
    let [c, d] = [m[1][0] - x * m[1][3], m[1][1] - y * m[1][3]].map(|n| n / w);
    let flat = [a, b, c, d, x - a * at[0] - c * at[1], y - b * at[0] - d * at[1]];
    flat.iter().all(|n| n.is_finite()).then_some(flat)
}

/// Whether the back of a box is what shows.
pub fn is_from_behind(m: &Matrix) -> bool {
    // This has the sign of that number in the inverse.
    without(m, 2, 2) * whole(m) < 0.0
}

/// How close to the viewer a point of a box is.
pub fn depth(m: &Matrix, at: [f32; 2]) -> f32 {
    let [_, _, z, w] = put(m, at);
    if w > 0.0 { z / w } else { f32::INFINITY }
}

#[cfg(test)]
mod tests {
    use super::super::{rotation, scaling, translation};
    use super::*;
    use std::f32::consts::PI;

    #[test]
    fn close_things_are_larger() {
        let seen = multiply(&viewed(100.0, [50.0, 50.0]), &translation([0.0, 0.0, 50.0]));
        assert_eq!(flattened(&seen, [50.0, 50.0]), Some([2.0, 0.0, 0.0, 2.0, -50.0, -50.0]));
        // Any point has the same answer, as the box is parallel to the window.
        assert_eq!(flattened(&seen, [0.0, 0.0]), Some([2.0, 0.0, 0.0, 2.0, -50.0, -50.0]));
        let behind = multiply(&viewed(100.0, [0.0; 2]), &translation([0.0, 0.0, 100.0]));
        assert_eq!(flattened(&behind, [0.0; 2]), None);
        assert_eq!(flattened(&scaling([2.0, 2.0, 0.0]), [0.0; 2]), None);
    }

    #[test]
    fn a_mirror_is_no_back() {
        let half = rotation([0.0, 1.0, 0.0], PI);
        assert!(is_from_behind(&half));
        assert!(!is_from_behind(&multiply(&half, &half)));
        assert!(!is_from_behind(&scaling([-1.0, 1.0, 1.0])));
        assert!(!is_from_behind(&IDENTITY));
        assert!(depth(&multiply(&half, &translation([0.0, 0.0, 10.0])), [0.0; 2]) < 0.0);
    }
}
