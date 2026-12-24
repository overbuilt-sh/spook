//! Transforms as text: <https://drafts.csswg.org/css-transforms-2/#serialization-of-the-computed-value>

use super::{length, number, px};
use crate::values::LengthPercentage;
use crate::values::transform::{Matrix, Transform, is_flat};

pub fn matrix(m: &Matrix) -> String {
    let all = |numbers: &[f32]| numbers.iter().map(|n| number(*n)).collect::<Vec<_>>().join(", ");
    if is_flat(m) {
        return format!("matrix({})", all(&[m[0][0], m[0][1], m[1][0], m[1][1], m[3][0], m[3][1]]));
    }
    format!("matrix3d({})", all(m.as_flattened()))
}

/// The value of `translate`, `rotate` or `scale`.
pub fn single(transform: &Transform<LengthPercentage>) -> String {
    match transform {
        Transform::Translate([x, y, z]) => {
            let mut parts = vec![length(x)];
            let has_depth = *z != LengthPercentage::ZERO;
            if has_depth || *y != LengthPercentage::ZERO {
                parts.push(length(y));
            }
            if has_depth {
                parts.push(length(z));
            }
            parts.join(" ")
        }
        Transform::Scale([x, y, z]) => {
            let mut parts = vec![number(*x)];
            if y != x || *z != 1.0 {
                parts.push(number(*y));
            }
            if *z != 1.0 {
                parts.push(number(*z));
            }
            parts.join(" ")
        }
        Transform::Rotate(axis, angle) => {
            // Degrees that were written as such stay round.
            let angle = format!("{}deg", number((angle.to_degrees() * 1e4).round() / 1e4));
            match axis {
                [0.0, 0.0, z] if *z > 0.0 => angle,
                [x, 0.0, 0.0] if *x > 0.0 => format!("x {angle}"),
                [0.0, y, 0.0] if *y > 0.0 => format!("y {angle}"),
                [x, y, z] => format!("{} {} {} {angle}", number(*x), number(*y), number(*z)),
            }
        }
        Transform::Perspective(distance) => distance.as_ref().map_or_else(|| px(0.0), length),
        // Two different axes only have a matrix between them.
        _ => String::new(),
    }
}
