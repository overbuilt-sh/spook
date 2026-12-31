//! Transforms as text: <https://drafts.csswg.org/css-transforms-2/#serialization-of-the-computed-value>

use super::parts::words;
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
            let turn =
                |way: f32| format!("{}deg", number((angle.to_degrees() * way.signum() * 1e4).round() / 1e4));
            match *axis {
                [0.0, 0.0, z] if z != 0.0 => turn(z),
                [x, 0.0, 0.0] if x != 0.0 => format!("x {}", turn(x)),
                [0.0, y, 0.0] if y != 0.0 => format!("y {}", turn(y)),
                [x, y, z] => format!("{} {} {} {}", number(x), number(y), number(z), turn(1.0)),
            }
        }
        Transform::Perspective(distance) => distance.as_ref().map_or_else(|| px(0.0), length),
        // Two different axes only have a matrix between them.
        _ => String::new(),
    }
}

/// The same as it was written, or `transform-origin`, with nothing in it that
/// goes without saying.
pub fn specified(name: &str, text: &str) -> String {
    let mut parts: Vec<String> = words(text).into_iter().map(str::to_owned).collect();
    match name {
        "rotate" => return turned(&parts).unwrap_or_else(|| text.to_owned()),
        "scale" => {
            for part in &mut parts {
                let percent = part.strip_suffix('%').and_then(|number| number.parse::<f32>().ok());
                if let Some(percent) = percent {
                    *part = number(percent / 100.0);
                }
            }
            if parts.len() == 3 && parts[2] == "1" {
                parts.pop();
            }
            if parts.len() == 2 && parts[0] == parts[1] {
                parts.pop();
            }
        }
        _ => {
            for part in parts.iter_mut().filter(|part| *part == "0") {
                *part = "0px".to_owned();
            }
        }
    }
    if name == "translate" {
        for count in [3, 2] {
            if parts.len() == count && parts[count - 1] == "0px" {
                parts.pop();
            }
        }
    }
    if name == "transform-origin" {
        let is_down = |part: &String| matches!(part.as_str(), "top" | "bottom");
        let is_across = |part: &String| matches!(part.as_str(), "left" | "right");
        if parts.len() == 1 {
            parts.push("center".to_owned());
        }
        if is_down(&parts[0]) || is_across(&parts[1]) {
            parts.swap(0, 1);
        }
    }
    parts.join(" ")
}

/// A value of `rotate` with the axis first, by its name if it has one. `None`
/// if it cannot be told which part is the angle.
fn turned(parts: &[String]) -> Option<String> {
    let (axis, angle) = match parts {
        [axis @ .., angle]
            if angle.ends_with(|c: char| c.is_ascii_alphabetic() || c == ')')
                && axis.iter().all(|part| is_axis(part)) =>
        {
            (axis, angle)
        }
        [angle, axis @ ..] if axis.iter().all(|part| is_axis(part)) => (axis, angle),
        _ => return None,
    };
    let named = |name: &str, is_back: bool| {
        let angle = match angle.strip_prefix('-') {
            _ if !is_back => angle.clone(),
            // This has no other way to be written.
            _ if angle.ends_with(')') => return None,
            Some(forth) => forth.to_owned(),
            None => format!("-{}", angle.trim_start_matches('+')),
        };
        Some(format!("{name}{angle}"))
    };
    let short = match axis {
        [] => named("", false),
        [name] if name == "z" => named("", false),
        [name] => named(&format!("{name} "), false),
        axis => {
            let numbers: Vec<f32> = axis.iter().filter_map(|part| part.parse().ok()).collect();
            match numbers[..] {
                [x, 0.0, 0.0] if x != 0.0 => named("x ", x < 0.0),
                [0.0, y, 0.0] if y != 0.0 => named("y ", y < 0.0),
                [0.0, 0.0, z] if z != 0.0 => named("", z < 0.0),
                _ => None,
            }
        }
    };
    Some(short.unwrap_or_else(|| format!("{} {angle}", axis.join(" "))))
}

/// Whether this names an axis or is one of the numbers of one.
fn is_axis(part: &str) -> bool {
    matches!(part, "x" | "y" | "z") || part.parse::<f32>().is_ok()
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

#[cfg(test)]
mod tests {
    use crate::value_text;

    #[test]
    fn parts_that_say_nothing_are_left_out() {
        for (name, value, text) in [
            ("rotate", "none", "none"),
            ("rotate", "400grad 100 200 300", "100 200 300 400grad"),
            ("rotate", "0 0 0 400grad", "0 0 0 400grad"),
            ("rotate", "400grad X", "x 400grad"),
            ("rotate", "0.5 0 0 400grad", "x 400grad"),
            ("rotate", "0 -1 0 400grad", "y -400grad"),
            ("rotate", "0 0 -1 -40deg", "40deg"),
            ("rotate", "40deg z", "40deg"),
            ("rotate", "inherit", "inherit"),
            ("scale", "1%", "0.01"),
            ("scale", "100% 100% 1", "1"),
            ("scale", "100 100 2", "100 100 2"),
            ("scale", "-100 200 1", "-100 200"),
            ("scale", "calc(200%) 3", "calc(200%) 3"),
            ("translate", "0", "0px"),
            ("translate", "100px 0px 0", "100px"),
            ("translate", "100px 0%", "100px 0%"),
            ("translate", "1px 0 3px", "1px 0px 3px"),
            ("transform-origin", "left", "left center"),
            ("transform-origin", "top", "center top"),
            ("transform-origin", "center left 6px", "left center 6px"),
            ("transform-origin", "bottom right", "right bottom"),
            ("transform-origin", "0 0", "0px 0px"),
            ("transform-origin", "unset", "unset"),
            ("scroll-padding", "0 0 0 0", "0px"),
            ("scroll-margin", "-1px 2px 3px 0", "-1px 2px 3px 0px"),
            ("scroll-snap-align", "start start", "start"),
            ("scroll-snap-align", "start end", "start end"),
            ("scroll-snap-type", "x proximity", "x"),
            ("scroll-snap-type", "both mandatory", "both mandatory"),
        ] {
            assert_eq!(value_text(name, value).as_deref(), Some(text), "{name}: {value}");
        }
        assert_eq!(value_text("translate", "1px 2px calc(3px + 3%)"), None);
    }
}
