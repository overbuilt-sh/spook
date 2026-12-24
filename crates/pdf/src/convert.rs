//! From our types to those of the library that writes the file.

use krilla::blend::BlendMode as Blend;
use krilla::color::rgb;
use krilla::geom::{Path, PathBuilder, Transform};
use krilla::num::NormalizedF32;
use krilla::paint::{
    Fill, FillRule, LineCap, LineJoin, LinearGradient, Paint, RadialGradient, SpreadMethod, Stop, Stroke,
    StrokeDash,
};
use spook_css::Color;
use spook_css::filter::BlendMode;
use spook_graphics::{Gradient, GradientLine, GradientShape, ShapeGradient, Spread};
use tiny_skia::PathSegment;

/// Where a color is in a gradient.
type Step = (f32, Color);

/// In how many steps colors change that also change how opaque they are.
const STEPS: usize = 16;

pub fn part(value: f32) -> NormalizedF32 {
    NormalizedF32::new(value.clamp(0.0, 1.0)).unwrap_or(NormalizedF32::ONE)
}

pub fn transform(t: tiny_skia::Transform) -> Transform {
    Transform::from_row(t.sx, t.ky, t.kx, t.sy, t.tx, t.ty)
}

pub fn path(path: &tiny_skia::Path) -> Option<Path> {
    let mut builder = PathBuilder::new();
    for segment in path.segments() {
        match segment {
            PathSegment::MoveTo(p) => builder.move_to(p.x, p.y),
            PathSegment::LineTo(p) => builder.line_to(p.x, p.y),
            PathSegment::QuadTo(a, p) => builder.quad_to(a.x, a.y, p.x, p.y),
            PathSegment::CubicTo(a, b, p) => builder.cubic_to(a.x, a.y, b.x, b.y, p.x, p.y),
            PathSegment::Close => builder.close(),
        }
    }
    builder.finish()
}

pub fn rule(rule: tiny_skia::FillRule) -> FillRule {
    match rule {
        tiny_skia::FillRule::Winding => FillRule::NonZero,
        tiny_skia::FillRule::EvenOdd => FillRule::EvenOdd,
    }
}

/// A paint, and how opaque it is.
pub type Coat = (Paint, NormalizedF32);

pub fn coat(color: Color) -> Coat {
    (rgb::Color::new(color.r, color.g, color.b).into(), part(f32::from(color.a) / 255.0))
}

pub fn fill((paint, opacity): Coat, rule: FillRule) -> Fill {
    Fill { paint, opacity, rule }
}

pub fn stroke((paint, opacity): Coat, stroke: &tiny_skia::Stroke) -> Stroke {
    Stroke {
        paint,
        opacity,
        width: stroke.width,
        miter_limit: stroke.miter_limit.max(1.0),
        line_cap: match stroke.line_cap {
            tiny_skia::LineCap::Butt => LineCap::Butt,
            tiny_skia::LineCap::Round => LineCap::Round,
            tiny_skia::LineCap::Square => LineCap::Square,
        },
        line_join: match stroke.line_join {
            tiny_skia::LineJoin::Round => LineJoin::Round,
            tiny_skia::LineJoin::Bevel => LineJoin::Bevel,
            _ => LineJoin::Miter,
        },
        dash: None,
    }
}

/// `array` has a length for each dash and each gap.
pub fn dashes(array: &[f32], offset: f32) -> Option<StrokeDash> {
    let is_valid = array.iter().all(|n| n.is_finite() && *n >= 0.0) && array.iter().sum::<f32>() > 0.0;
    is_valid.then(|| StrokeDash { array: array.to_vec(), offset })
}

pub fn blend(mode: BlendMode) -> Blend {
    match mode {
        BlendMode::Normal => Blend::Normal,
        BlendMode::Multiply => Blend::Multiply,
        // Known gap: PDF has nothing that just adds light.
        BlendMode::Screen | BlendMode::PlusLighter => Blend::Screen,
        BlendMode::Overlay => Blend::Overlay,
        BlendMode::Darken => Blend::Darken,
        BlendMode::Lighten => Blend::Lighten,
        BlendMode::ColorDodge => Blend::ColorDodge,
        BlendMode::ColorBurn => Blend::ColorBurn,
        BlendMode::HardLight => Blend::HardLight,
        BlendMode::SoftLight => Blend::SoftLight,
        BlendMode::Difference => Blend::Difference,
        BlendMode::Exclusion => Blend::Exclusion,
        BlendMode::Hue => Blend::Hue,
        BlendMode::Saturation => Blend::Saturation,
        BlendMode::Color => Blend::Color,
        BlendMode::Luminosity => Blend::Luminosity,
    }
}

/// Where stops start and end, and the stops in between from 0 to 1. `None` if
/// they are all at the same place.
fn stretch(stops: &[Step]) -> Option<([f32; 2], Vec<Step>)> {
    let (first, last) = (stops.first()?.0, stops.last()?.0);
    let length = last - first;
    if !(length > 1e-5 && length.is_finite()) {
        return None;
    }
    let stops = stops.iter().map(|(at, color)| ((at - first) / length, *color)).collect();
    Some(([first, last], stops))
}

/// CSS mixes colors with their alpha multiplied in and PDF does not, which makes
/// a difference if both change.
fn mixed(stops: &[Step]) -> Vec<Step> {
    let mut out: Vec<Step> = Vec::new();
    for pair in stops.windows(2) {
        let [(from, mut a), (to, mut b)] = [pair[0], pair[1]];
        // What does not show at all has no color of its own.
        match (a.a, b.a) {
            (0, _) => a = Color { a: 0, ..b },
            (_, 0) => b = Color { a: 0, ..a },
            _ => {}
        }
        if out.last() != Some(&(from, a)) {
            out.push((from, a));
        }
        if a.a != b.a && (a.r, a.g, a.b) != (b.r, b.g, b.b) {
            for step in 1..STEPS {
                let t = step as f32 / STEPS as f32;
                let mix = |a: f32, b: f32| a + (b - a) * t;
                let alpha = mix(a.a.into(), b.a.into());
                let channel = |x: u8, y: u8| {
                    let sum = mix(f32::from(x) * f32::from(a.a), f32::from(y) * f32::from(b.a));
                    (sum / alpha.max(1e-3)).round().min(255.0) as u8
                };
                let color = Color {
                    r: channel(a.r, b.r),
                    g: channel(a.g, b.g),
                    b: channel(a.b, b.b),
                    a: alpha.round() as u8,
                };
                out.push((from + (to - from) * t, color));
            }
        }
        out.push((to, b));
    }
    out
}

fn stops(stops: &[Step], opacity: f32) -> Vec<Stop> {
    let stop = |(at, color): &Step| Stop {
        offset: part(*at),
        color: rgb::Color::new(color.r, color.g, color.b).into(),
        opacity: part(f32::from(color.a) / 255.0 * opacity),
    };
    stops.iter().map(stop).collect()
}

fn between([ax, ay]: [f32; 2], [bx, by]: [f32; 2], t: f32) -> [f32; 2] {
    [ax + (bx - ax) * t, ay + (by - ay) * t]
}

/// `None` if PDF cannot say it. `place` is from its units to those of the page.
pub fn gradient(gradient: &Gradient, place: tiny_skia::Transform) -> Option<Paint> {
    let ([first, last], known) = stretch(&gradient.stops)?;
    let stops = stops(&mixed(&known), 1.0);
    match gradient.line {
        GradientLine::Linear(from, to) => {
            let ([x1, y1], [x2, y2]) = (between(from, to, first), between(from, to, last));
            let is_line = [x1, y1] != [x2, y2] && [x1, y1, x2, y2].iter().all(|n| n.is_finite());
            let spread_method = if gradient.repeating { SpreadMethod::Repeat } else { SpreadMethod::Pad };
            let transform = transform(place);
            let paint = LinearGradient { x1, y1, x2, y2, transform, spread_method, stops, anti_alias: false };
            is_line.then(|| paint.into())
        }
        GradientLine::Radial { center, radii: [across, down] } => {
            let is_round = across > 0.0 && down > 0.0 && across.is_finite() && down.is_finite();
            if gradient.repeating || first < 0.0 || !is_round {
                return None;
            }
            let transform = transform(place.pre_translate(center[0], center[1]).pre_scale(across, down));
            let paint = RadialGradient {
                fx: 0.0,
                fy: 0.0,
                fr: first,
                cx: 0.0,
                cy: 0.0,
                cr: last,
                transform,
                spread_method: SpreadMethod::Pad,
                stops,
                anti_alias: false,
            };
            Some(paint.into())
        }
        GradientLine::Conic { .. } => None,
    }
}

/// The same for the gradient of a shape. One that has no direction has only its
/// last color.
pub fn shape_gradient(gradient: &ShapeGradient, place: tiny_skia::Transform) -> Option<Coat> {
    let last = gradient.stops.last()?.1;
    let solid = || {
        let (paint, opacity) = coat(last);
        Some((paint, part(opacity.get() * gradient.opacity)))
    };
    let own = {
        let [a, b, c, d, e, f] = gradient.transform;
        transform(place.pre_concat(tiny_skia::Transform::from_row(a, b, c, d, e, f)))
    };
    let spread_method = match gradient.spread {
        Spread::Pad => SpreadMethod::Pad,
        Spread::Reflect => SpreadMethod::Reflect,
        Spread::Repeat => SpreadMethod::Repeat,
    };
    if gradient.stops.len() < 2 {
        return solid();
    }
    let stops = stops(&gradient.stops, gradient.opacity);
    let paint: Paint = match gradient.shape {
        GradientShape::Linear(from, to) if from == to => return solid(),
        GradientShape::Radial(_, _, _, 0.0) => return solid(),
        GradientShape::Linear([x1, y1], [x2, y2]) => {
            let transform = own;
            LinearGradient { x1, y1, x2, y2, transform, spread_method, stops, anti_alias: false }.into()
        }
        GradientShape::Radial([fx, fy], fr, [cx, cy], cr) => {
            if gradient.spread != Spread::Pad {
                return None;
            }
            let transform = own;
            RadialGradient { fx, fy, fr, cx, cy, cr, transform, spread_method, stops, anti_alias: false }
                .into()
        }
    };
    Some((paint, NormalizedF32::ONE))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_mix_as_in_css() {
        let red = Color { r: 255, g: 0, b: 0, a: 255 };
        let clear = Color { r: 0, g: 0, b: 0, a: 0 };
        let mixed = super::mixed(&[(0.0, red), (1.0, clear)]);
        assert_eq!(mixed, [(0.0, red), (1.0, Color { a: 0, ..red })]);
        // Half of the light is that of the first color, although it is only
        // a third of what shows.
        let faint = Color { r: 0, g: 0, b: 255, a: 85 };
        let mixed = super::mixed(&[(0.0, red), (1.0, faint)]);
        assert_eq!(mixed.len(), STEPS + 1);
        assert_eq!(mixed[STEPS / 2], (0.5, Color { r: 191, g: 0, b: 64, a: 170 }));
    }
}
