//! Paths as the DOM shows them: <https://svgwg.org/specs/paths/#InterfaceSVGPathData>

use spook_css::path::{Segment, segments};
pub use spook_layout::outlines::{ellipse, outline, parse_path, points, rounded};
use spook_text::OutlineCommand;

/// The same path with nothing but lines, cubic curves and ends.
pub fn normalized(data: &str) -> Vec<Segment> {
    let mut out = Vec::new();
    let mut add = |command, numbers: &[f32]| out.extend(Segment::new(command, numbers));
    let mut from = [0.0; 2];
    for command in parse_path(data) {
        match command {
            OutlineCommand::Move(to) => {
                add(b'M', &to);
                from = to;
            }
            OutlineCommand::Line(to) => {
                add(b'L', &to);
                from = to;
            }
            OutlineCommand::Quad(control, to) => {
                let [_, a, b, _] = crate::measure::raise(from, control, to);
                add(b'C', &[a[0], a[1], b[0], b[1], to[0], to[1]]);
                from = to;
            }
            OutlineCommand::Cubic(a, b, to) => {
                add(b'C', &[a[0], a[1], b[0], b[1], to[0], to[1]]);
                from = to;
            }
            // What follows starts with a point of its own, or where this does.
            OutlineCommand::Close => add(b'Z', &[]),
        }
    }
    out
}

/// The command that a path is at after a distance.
pub fn segment_at(data: &str, distance: f32) -> Option<Segment> {
    let all: Vec<Segment> = segments(data).collect();
    let (mut path, mut ends) = (Vec::new(), Vec::new());
    outline(all.iter().copied(), &mut path, |end| ends.push(end));
    let is_there = |end: &usize| crate::Track::new(&path[..*end]).length() >= distance;
    let index = ends.iter().position(is_there).unwrap_or(all.len().checked_sub(1)?);
    all.get(index).copied()
}
