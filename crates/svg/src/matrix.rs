pub use spook_css::svg::multiply;
use spook_text::OutlineCommand;

/// `[a, b, c, d, e, f]`, mapping (x, y) to (ax + cy + e, bx + dy + f).
pub type Matrix = [f32; 6];

pub const IDENTITY: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

pub fn translation(x: f32, y: f32) -> Matrix {
    [1.0, 0.0, 0.0, 1.0, x, y]
}

pub fn scaling(x: f32, y: f32) -> Matrix {
    [x, 0.0, 0.0, y, 0.0, 0.0]
}

/// `angle` is in radians.
pub fn rotation(angle: f32) -> Matrix {
    let (sin, cos) = angle.sin_cos();
    [cos, sin, -sin, cos, 0.0, 0.0]
}

/// The way back, unless a transform leaves nothing.
pub fn invert([a, b, c, d, e, f]: Matrix) -> Option<Matrix> {
    let det = a * d - b * c;
    let inverse = [d, -b, -c, a, c * f - d * e, b * e - a * f].map(|n| n / det);
    (det != 0.0 && inverse.iter().all(|n| n.is_finite())).then_some(inverse)
}

pub fn place([a, b, c, d, e, f]: Matrix, [x, y]: [f32; 2]) -> [f32; 2] {
    [a * x + c * y + e, b * x + d * y + f]
}

/// How much larger a transform makes things, on average.
pub fn scale_of([a, b, c, d, ..]: Matrix) -> f32 {
    (a * d - b * c).abs().sqrt()
}

pub fn transform_path(matrix: Matrix, path: &[OutlineCommand]) -> Vec<OutlineCommand> {
    let at = |point: [f32; 2]| place(matrix, point);
    path.iter()
        .map(|command| match *command {
            OutlineCommand::Move(to) => OutlineCommand::Move(at(to)),
            OutlineCommand::Line(to) => OutlineCommand::Line(at(to)),
            OutlineCommand::Quad(a, to) => OutlineCommand::Quad(at(a), at(to)),
            OutlineCommand::Cubic(a, b, to) => OutlineCommand::Cubic(at(a), at(b), at(to)),
            OutlineCommand::Close => OutlineCommand::Close,
        })
        .collect()
}
