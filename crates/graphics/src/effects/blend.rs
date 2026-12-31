//! <https://drafts.fxtf.org/compositing/>

use super::Operator;
use super::picture::Pixel;
use spook_css::filter::BlendMode;
use tiny_skia::{Mask, Pixmap, PixmapMut, PixmapPaint, Transform};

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

/// The modes that work on all channels of a color together.
pub fn joint(mode: tiny_skia::BlendMode) -> Option<BlendMode> {
    use tiny_skia::BlendMode as Skia;
    Some(match mode {
        Skia::Hue => BlendMode::Hue,
        Skia::Saturation => BlendMode::Saturation,
        Skia::Color => BlendMode::Color,
        Skia::Luminosity => BlendMode::Luminosity,
        _ => return None,
    })
}

/// Draws a picture whose top left corner is at a pixel of the target. The mask is as large as the target.
///
/// The joint modes are done here, as tiny-skia 0.12 does not bring channels below zero back into range.
pub fn draw(
    target: &mut PixmapMut,
    picture: &Pixmap,
    [x, y]: [i32; 2],
    paint: &PixmapPaint,
    mask: Option<&Mask>,
) {
    let Some(mode) = joint(paint.blend_mode) else {
        return target.draw_pixmap(x, y, picture.as_ref(), paint, Transform::identity(), mask);
    };
    let [across, down] = [target.width(), target.height()].map(i64::from);
    let (x, y) = (i64::from(x), i64::from(y));
    let (left, right) = (x.max(0), (x + i64::from(picture.width())).min(across));
    let (top, bottom) = (y.max(0), (y + i64::from(picture.height())).min(down));
    let pixels = target.data_mut().as_chunks_mut::<4>().0;
    let from = picture.data().as_chunks::<4>().0;
    for row in top..bottom {
        for column in left..right {
            let top = from[((row - y) * i64::from(picture.width()) + column - x) as usize];
            let at = (row * across + column) as usize;
            let cover = mask.map_or(255, |mask| mask.data()[at]);
            if top[3] == 0 || cover == 0 {
                continue;
            }
            let share = paint.opacity * f32::from(cover) / 255.0;
            let top = top.map(|channel| f32::from(channel) / 255.0 * share);
            let mixed = blend(mode, top, pixels[at].map(|channel| f32::from(channel) / 255.0));
            let [r, g, b, a] = mixed.map(|channel| (channel * 255.0 + 0.5) as u8);
            pixels[at] = [r.min(a), g.min(a), b.min(a), a];
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joint_modes_keep_colors_in_range() {
        // Half of (52, 255, 52) on four fifths of (0, 102, 240), worked out with the formulas of the standard.
        let mut top = Pixmap::new(1, 1).unwrap();
        top.data_mut().copy_from_slice(&[26, 128, 26, 128]);
        for (mode, expected) in [
            (tiny_skia::BlendMode::Hue, [5, 125, 101, 230]),
            (tiny_skia::BlendMode::Saturation, [11, 106, 188, 230]),
            (tiny_skia::BlendMode::Color, [5, 125, 101, 230]),
            (tiny_skia::BlendMode::Luminosity, [55, 138, 203, 230]),
        ] {
            let mut below = Pixmap::new(2, 1).unwrap();
            below.data_mut().copy_from_slice(&[0, 82, 192, 204, 0, 82, 192, 204]);
            let paint = PixmapPaint { blend_mode: mode, ..PixmapPaint::default() };
            draw(&mut below.as_mut(), &top, [1, 0], &paint, None);
            assert_eq!(below.data()[..4], [0, 82, 192, 204], "{mode:?}");
            for (is, should) in below.data()[4..].iter().zip(expected) {
                assert!(is.abs_diff(should) <= 2, "{mode:?}: {:?}", &below.data()[4..]);
            }
        }
    }
}
