//! <https://drafts.csswg.org/css-transforms/#svg-syntax>

/// `[a, b, c, d, e, f]`, mapping (x, y) to (ax + cy + e, bx + dy + f).
pub type Matrix = [f32; 6];

pub const IDENTITY: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

/// The transform that applies `inner` and then `outer`.
pub fn multiply(outer: Matrix, inner: Matrix) -> Matrix {
    let [a, b, c, d, e, f] = outer;
    let [g, h, i, j, k, l] = inner;
    [a * g + c * h, b * g + d * h, a * i + c * j, b * i + d * j, a * k + c * l + e, b * k + d * l + f]
}

pub fn parse(text: &str) -> Option<Matrix> {
    let mut matrix = IDENTITY;
    let mut rest = text.trim();
    while !rest.is_empty() {
        let (name, after) = rest.split_once('(')?;
        let (arguments, after) = after.split_once(')')?;
        let numbers = crate::path::numbers(arguments);
        let n = |index: usize| numbers.get(index).copied();
        let next = match (name.trim(), numbers.len()) {
            ("matrix", 6) => numbers.clone().try_into().ok()?,
            ("translate", 1 | 2) => [1.0, 0.0, 0.0, 1.0, n(0)?, n(1).unwrap_or(0.0)],
            ("scale", 1 | 2) => [n(0)?, 0.0, 0.0, n(1).or(n(0))?, 0.0, 0.0],
            ("rotate", 1 | 3) => {
                let (sin, cos) = n(0)?.to_radians().sin_cos();
                let (x, y) = (n(1).unwrap_or(0.0), n(2).unwrap_or(0.0));
                let turn = multiply([cos, sin, -sin, cos, 0.0, 0.0], [1.0, 0.0, 0.0, 1.0, -x, -y]);
                multiply([1.0, 0.0, 0.0, 1.0, x, y], turn)
            }
            ("skewX", 1) => [1.0, 0.0, n(0)?.to_radians().tan(), 1.0, 0.0, 0.0],
            ("skewY", 1) => [1.0, n(0)?.to_radians().tan(), 0.0, 1.0, 0.0, 0.0],
            _ => return None,
        };
        matrix = multiply(matrix, next);
        rest = after.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == ',');
    }
    Some(matrix)
}
