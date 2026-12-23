//! Lists of CSS transform functions, with lengths that do not depend on
//! anything: <https://drafts.csswg.org/geometry-1/#parse-a-string-into-an-abstract-matrix>
//!
//! Known gap: `calc()`.

use super::matrix::{IDENTITY, Matrix, from_flat, multiply, rotation};

/// Text without comments, or `None` if one does not end.
fn without_comments(text: &str) -> Option<String> {
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once("/*") {
        out += before;
        rest = after.split_once("*/")?.1;
    }
    Some(out + rest)
}

/// The matrix of a list of functions, and whether all of them are flat.
pub fn parse(text: &str) -> Option<(Matrix, bool)> {
    if text.is_empty() {
        return Some((IDENTITY, true));
    }
    let text = without_comments(text)?.to_ascii_lowercase();
    let mut rest = text.trim_ascii();
    let (mut cells, mut is_2d) = (IDENTITY, true);
    if rest == "none" {
        return Some((cells, true));
    }
    // Only nothing at all is like 'none', but not white space.
    if rest.is_empty() {
        return None;
    }
    while !rest.is_empty() {
        let (name, after) = rest.split_once('(')?;
        let (arguments, after) = after.split_once(')')?;
        let arguments: Vec<&str> = arguments.split(',').map(str::trim_ascii).collect();
        let (inner, is_flat) = function(name, &arguments)?;
        cells = multiply(&cells, &inner);
        is_2d &= is_flat;
        rest = after.trim_ascii_start();
    }
    Some((cells, is_2d))
}

/// A number and its unit.
fn dimension(text: &str) -> Option<(f64, &str)> {
    let digits = |at: usize| text.as_bytes().get(at).is_some_and(u8::is_ascii_digit);
    let mut end = usize::from(text.starts_with(['+', '-']));
    while digits(end) || (text.as_bytes().get(end) == Some(&b'.') && digits(end + 1)) {
        end += 1;
    }
    if text.as_bytes().get(end) == Some(&b'e') {
        let sign = usize::from(text.get(end + 1..).is_some_and(|rest| rest.starts_with(['+', '-'])));
        if digits(end + 1 + sign) {
            end += 1 + sign;
            while digits(end) {
                end += 1;
            }
        }
    }
    Some((text.get(..end)?.parse().ok()?, text.get(end..)?))
}

fn number(text: &str) -> Option<f64> {
    dimension(text).filter(|(_, unit)| unit.is_empty()).map(|(number, _)| number)
}

fn share(text: &str) -> Option<f64> {
    let (number, unit) = dimension(text)?;
    match unit {
        "" => Some(number),
        "%" => Some(number / 100.0),
        _ => None,
    }
}

/// In pixels.
fn length(text: &str) -> Option<f64> {
    let (number, unit) = dimension(text)?;
    let size = match unit {
        "" if number == 0.0 => 1.0,
        "px" => 1.0,
        "in" => 96.0,
        "cm" => 96.0 / 2.54,
        "mm" => 96.0 / 25.4,
        "q" => 96.0 / 101.6,
        "pt" => 96.0 / 72.0,
        "pc" => 16.0,
        _ => return None,
    };
    Some(number * size)
}

/// In degrees.
fn angle(text: &str) -> Option<f64> {
    let (number, unit) = dimension(text)?;
    match unit {
        "" if number == 0.0 => Some(0.0),
        "deg" => Some(number),
        "grad" => Some(number * 0.9),
        "rad" => Some(number.to_degrees()),
        "turn" => Some(number * 360.0),
        _ => None,
    }
}

/// The matrix of one function, and whether it stays in the plane.
fn function(name: &str, arguments: &[&str]) -> Option<(Matrix, bool)> {
    let moved = |[x, y, z]: [f64; 3]| {
        let mut cells = IDENTITY;
        (cells[12], cells[13], cells[14]) = (x, y, z);
        cells
    };
    let scaled = |[x, y, z]: [f64; 3]| {
        let mut cells = IDENTITY;
        (cells[0], cells[5], cells[10]) = (x, y, z);
        cells
    };
    let skewed = |x: f64, y: f64| {
        let [x, y] = [x, y].map(|degrees| degrees.to_radians().tan());
        from_flat([1.0, y, x, 1.0, 0.0, 0.0])
    };
    let flat = match (name, arguments) {
        ("translate", [x]) | ("translatex", [x]) => moved([length(x)?, 0.0, 0.0]),
        ("translate", [x, y]) => moved([length(x)?, length(y)?, 0.0]),
        ("translatey", [y]) => moved([0.0, length(y)?, 0.0]),
        ("scale", [both]) => scaled([share(both)?, share(both)?, 1.0]),
        ("scale", [x, y]) => scaled([share(x)?, share(y)?, 1.0]),
        ("scalex", [x]) => scaled([share(x)?, 1.0, 1.0]),
        ("scaley", [y]) => scaled([1.0, share(y)?, 1.0]),
        ("rotate", [by]) => rotation([0.0, 0.0, 1.0], angle(by)?),
        ("skew", [x]) | ("skewx", [x]) => skewed(angle(x)?, 0.0),
        ("skew", [x, y]) => skewed(angle(x)?, angle(y)?),
        ("skewy", [y]) => skewed(0.0, angle(y)?),
        ("matrix", _) => {
            let numbers: Option<Vec<f64>> = arguments.iter().map(|text| number(text)).collect();
            from_flat(numbers?.try_into().ok()?)
        }
        _ => return deep(name, arguments, moved, scaled).map(|cells| (cells, false)),
    };
    Some((flat, true))
}

fn deep(
    name: &str,
    arguments: &[&str],
    moved: impl Fn([f64; 3]) -> Matrix,
    scaled: impl Fn([f64; 3]) -> Matrix,
) -> Option<Matrix> {
    Some(match (name, arguments) {
        ("translate3d", [x, y, z]) => moved([length(x)?, length(y)?, length(z)?]),
        ("translatez", [z]) => moved([0.0, 0.0, length(z)?]),
        ("scale3d", [x, y, z]) => scaled([share(x)?, share(y)?, share(z)?]),
        ("scalez", [z]) => scaled([1.0, 1.0, share(z)?]),
        ("rotate3d", [x, y, z, by]) => rotation([number(x)?, number(y)?, number(z)?], angle(by)?),
        ("rotatex", [by]) => rotation([1.0, 0.0, 0.0], angle(by)?),
        ("rotatey", [by]) => rotation([0.0, 1.0, 0.0], angle(by)?),
        ("rotatez", [by]) => rotation([0.0, 0.0, 1.0], angle(by)?),
        ("perspective", ["none"]) => IDENTITY,
        ("perspective", [distance]) => {
            let distance = length(distance).filter(|distance| *distance >= 0.0)?;
            let mut cells = IDENTITY;
            cells[11] = -1.0 / distance.max(1.0);
            cells
        }
        ("matrix3d", _) => {
            let numbers: Option<Vec<f64>> = arguments.iter().map(|text| number(text)).collect();
            numbers?.try_into().ok()?
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_become_matrices() {
        let scaled = from_flat([2.0, 0.0, 0.0, 2.0, 10.0, 10.0]);
        assert_eq!(parse(" scale(2)translateX(5px) /**/ translatey( 5PX )"), Some((scaled, true)));
        assert_eq!(parse("translate3d(1in, 0, -1e1px)").map(|(cells, _)| cells[14]), Some(-10.0));
        assert_eq!(parse("none"), Some((IDENTITY, true)));
        for wrong in ["scale(2 2)", "translate (1px)", "translate(1em)", "scale(1), scale(2)", "none none"] {
            assert_eq!(parse(wrong), None, "{wrong}");
        }
    }
}
