//! The shape of lines: <https://svgwg.org/svg2-draft/painting.html#StrokeShape>

use crate::rasterizer::path;
use crate::trim::stroked;
use crate::{LineCap, LineJoin, StrokeShape};
use spook_text::OutlineCommand;
use tiny_skia::{Path, PathSegment, StrokeDash};

pub(crate) fn shape(shape: &StrokeShape) -> tiny_skia::Stroke {
    let dash = shape.dashes.as_ref().and_then(|(lengths, offset)| {
        let mut lengths = lengths.clone();
        if lengths.len() % 2 == 1 {
            lengths.extend_from_within(..);
        }
        // Many tiny dashes look like a solid line and take forever.
        let sum: f32 = lengths.iter().sum();
        if sum < shape.width * 1e-3 { None } else { StrokeDash::new(lengths, *offset) }
    });
    tiny_skia::Stroke {
        width: shape.width,
        line_cap: match shape.cap {
            LineCap::Butt => tiny_skia::LineCap::Butt,
            LineCap::Round => tiny_skia::LineCap::Round,
            LineCap::Square => tiny_skia::LineCap::Square,
        },
        line_join: match shape.join {
            LineJoin::Miter => tiny_skia::LineJoin::Miter,
            LineJoin::MiterClip => tiny_skia::LineJoin::MiterClip,
            LineJoin::Round => tiny_skia::LineJoin::Round,
            LineJoin::Bevel => tiny_skia::LineJoin::Bevel,
        },
        miter_limit: shape.miter_limit.max(1.0),
        dash,
    }
}

/// The outline of a line along a path. `scale` is how large it is going to be
/// drawn, which decides how exact curves have to be.
pub fn outline(commands: &[OutlineCommand], stroke: &StrokeShape, scale: f32) -> Vec<OutlineCommand> {
    let line = shape(stroke);
    let period = stroke.dashes.as_ref().map_or(0.0, |(lengths, _)| lengths.iter().sum());
    let dash = line.dash.as_ref().map(|dash| (dash, period));
    let outline = path(commands).and_then(|path| stroked(&path, &line, dash, scale));
    outline.as_ref().map(commands_of).unwrap_or_default()
}

fn commands_of(path: &Path) -> Vec<OutlineCommand> {
    let at = |point: tiny_skia::Point| [point.x, point.y];
    path.segments()
        .map(|segment| match segment {
            PathSegment::MoveTo(to) => OutlineCommand::Move(at(to)),
            PathSegment::LineTo(to) => OutlineCommand::Line(at(to)),
            PathSegment::QuadTo(a, to) => OutlineCommand::Quad(at(a), at(to)),
            PathSegment::CubicTo(a, b, to) => OutlineCommand::Cubic(at(a), at(b), at(to)),
            PathSegment::Close => OutlineCommand::Close,
        })
        .collect()
}
