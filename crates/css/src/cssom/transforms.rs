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

/// Transforms as the functions with these names, as far as those do. `None` if
/// they depend on the size of the box in a way that no function can say.
pub fn functions(list: &[Transform<LengthPercentage>], names: &[String]) -> Option<String> {
    let texts = list.iter().enumerate().map(|(at, one)| function(one, names.get(at).map_or("", |name| name)));
    Some(texts.collect::<Option<Vec<_>>>()?.join(" "))
}

fn function(transform: &Transform<LengthPercentage>, name: &str) -> Option<String> {
    const ZERO: LengthPercentage = LengthPercentage::ZERO;
    let own = name.to_ascii_lowercase();
    let degrees = |angle: f32| format!("{}deg", number((angle.to_degrees() * 1e4).round() / 1e4));
    let (usual, arguments) = match transform {
        Transform::Translate([x, y, z]) => match own.as_str() {
            "translatex" => ("", vec![length(x)]),
            "translatey" => ("", vec![length(y)]),
            "translatez" => ("", vec![length(z)]),
            "translate" if *y == ZERO => ("", vec![length(x)]),
            "translate3d" => ("", vec![length(x), length(y), length(z)]),
            _ if *z == ZERO => ("translate", vec![length(x), length(y)]),
            _ => ("translate3d", vec![length(x), length(y), length(z)]),
        },
        Transform::Scale([x, y, z]) => match own.as_str() {
            "scalex" => ("", vec![number(*x)]),
            "scaley" => ("", vec![number(*y)]),
            "scalez" => ("", vec![number(*z)]),
            "scale" if x == y => ("", vec![number(*x)]),
            "scale3d" => ("", vec![number(*x), number(*y), number(*z)]),
            _ if *z == 1.0 => ("scale", vec![number(*x), number(*y)]),
            _ => ("scale3d", vec![number(*x), number(*y), number(*z)]),
        },
        Transform::Rotate([x, y, z], angle) => match own.as_str() {
            "rotate" | "rotatex" | "rotatey" | "rotatez" => ("", vec![degrees(*angle)]),
            _ => ("rotate3d", vec![number(*x), number(*y), number(*z), degrees(*angle)]),
        },
        Transform::Skew([x, y]) => match own.as_str() {
            "skewx" => ("", vec![degrees(*x)]),
            "skewy" => ("", vec![degrees(*y)]),
            _ => ("skew", vec![degrees(*x), degrees(*y)]),
        },
        Transform::Perspective(distance) => {
            ("perspective", vec![distance.as_ref().map_or_else(|| "none".to_owned(), length)])
        }
        Transform::Matrix(all) => return Some(matrix(all)),
        Transform::Mixed(_) => return None,
    };
    let name = if usual.is_empty() { name } else { usual };
    Some(format!("{name}({})", arguments.join(", ")))
}
