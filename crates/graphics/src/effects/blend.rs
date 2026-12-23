//! <https://drafts.fxtf.org/compositing/>

use super::Operator;
use super::picture::Pixel;
use spook_css::filter::BlendMode;

pub fn composite(operator: Operator, top: Pixel, below: Pixel) -> Pixel {
    let (a, b) = (top[3], below[3]);
    let (own, other) = match operator {
        Operator::Over => (1.0, 1.0 - a),
        Operator::In => (b, 0.0),
        Operator::Out => (1.0 - b, 0.0),
        Operator::Atop => (b, 1.0 - a),
        Operator::Xor => (1.0 - b, 1.0 - a),
        Operator::Lighter => (1.0, 1.0),
        Operator::Arithmetic([k1, k2, k3, k4]) => {
            let mix = |i: usize| (k1 * top[i] * below[i] + k2 * top[i] + k3 * below[i] + k4).clamp(0.0, 1.0);
            let alpha = mix(3);
            return [mix(0).min(alpha), mix(1).min(alpha), mix(2).min(alpha), alpha];
        }
    };
    std::array::from_fn(|i| (top[i] * own + below[i] * other).min(1.0))
}

pub fn blend(mode: BlendMode, top: Pixel, below: Pixel) -> Pixel {
    let (a, b) = (top[3], below[3]);
    if mode == BlendMode::PlusLighter {
        return composite(Operator::Lighter, top, below);
    }
    let plain = |pixel: Pixel, alpha: f32| {
        let of = |channel: f32| if alpha > 0.0 { channel / alpha } else { 0.0 };
        [of(pixel[0]), of(pixel[1]), of(pixel[2])]
    };
    let mixed = mix(mode, plain(top, a), plain(below, b));
    let mut out = [0.0, 0.0, 0.0, a + b - a * b];
    for i in 0..3 {
        out[i] = top[i] * (1.0 - b) + below[i] * (1.0 - a) + a * b * mixed[i];
    }
    out
}

type Color = [f32; 3];

fn mix(mode: BlendMode, s: Color, b: Color) -> Color {
    match mode {
        BlendMode::Hue => with_brightness(with_saturation(s, saturation(b)), brightness(b)),
        BlendMode::Saturation => with_brightness(with_saturation(b, saturation(s)), brightness(b)),
        BlendMode::Color => with_brightness(s, brightness(b)),
        BlendMode::Luminosity => with_brightness(b, brightness(s)),
        _ => std::array::from_fn(|i| channel(mode, s[i], b[i])),
    }
}

/// `s` is on top of `b`.
fn channel(mode: BlendMode, s: f32, b: f32) -> f32 {
    let screen = |s: f32, b: f32| s + b - s * b;
    let hard = |s: f32, b: f32| if s <= 0.5 { b * 2.0 * s } else { screen(b, 2.0 * s - 1.0) };
    match mode {
        BlendMode::Multiply => s * b,
        BlendMode::Screen => screen(s, b),
        BlendMode::Overlay => hard(b, s),
        BlendMode::HardLight => hard(s, b),
        BlendMode::Darken => s.min(b),
        BlendMode::Lighten => s.max(b),
        BlendMode::ColorDodge if b <= 0.0 => 0.0,
        BlendMode::ColorDodge if s >= 1.0 => 1.0,
        BlendMode::ColorDodge => (b / (1.0 - s)).min(1.0),
        BlendMode::ColorBurn if b >= 1.0 => 1.0,
        BlendMode::ColorBurn if s <= 0.0 => 0.0,
        BlendMode::ColorBurn => 1.0 - ((1.0 - b) / s).min(1.0),
        BlendMode::SoftLight if s <= 0.5 => b - (1.0 - 2.0 * s) * b * (1.0 - b),
        BlendMode::SoftLight => {
            let d = if b <= 0.25 { ((16.0 * b - 12.0) * b + 4.0) * b } else { b.sqrt() };
            b + (2.0 * s - 1.0) * (d - b)
        }
        BlendMode::Difference => (s - b).abs(),
        BlendMode::Exclusion => s + b - 2.0 * s * b,
        _ => s,
    }
}

fn brightness([r, g, b]: Color) -> f32 {
    0.3 * r + 0.59 * g + 0.11 * b
}

fn saturation([r, g, b]: Color) -> f32 {
    r.max(g).max(b) - r.min(g).min(b)
}

fn with_brightness(color: Color, value: f32) -> Color {
    let change = value - brightness(color);
    let color = color.map(|channel| channel + change);
    let [r, g, b] = color;
    let (low, high) = (r.min(g).min(b), r.max(g).max(b));
    color.map(|channel| {
        let mut channel = channel;
        if low < 0.0 {
            channel = value + (channel - value) * value / (value - low);
        }
        if high > 1.0 {
            channel = value + (channel - value) * (1.0 - value) / (high - value);
        }
        channel
    })
}

fn with_saturation(color: Color, value: f32) -> Color {
    let low = color[0].min(color[1]).min(color[2]);
    let range = saturation(color);
    color.map(|channel| if range > 0.0 { (channel - low) * value / range } else { 0.0 })
}
