//! Pixels in the color spaces that a canvas can have: that of sRGB, that of Display P3, and both with linear
//! light. Any other is taken for sRGB.

use spook_css::color_space::{AnyColor, Space};
use std::sync::LazyLock;
use tiny_skia::{ColorU8, Pixmap};

/// How finely light is told apart. Enough for every byte to come back as it was.
const STEPS: usize = 1 << 14;

/// The curve of sRGB, which Display P3 has too.
struct Curve {
    light: [f32; 256],
    bytes: Vec<u8>,
}

static CURVE: LazyLock<Curve> = LazyLock::new(|| {
    let light = |byte: f64| {
        let gray = AnyColor { space: Space::Srgb, values: [byte / 255.0; 3], alpha: 1.0, legacy: false };
        gray.convert(Space::SrgbLinear).values[0]
    };
    let mut bytes = Vec::with_capacity(STEPS + 1);
    // Where the next byte starts.
    let (mut byte, mut next) = (0u8, light(0.5));
    for step in 0..=STEPS {
        while byte < 255 && step as f64 / STEPS as f64 >= next {
            byte += 1;
            next = light(f64::from(byte) + 0.5);
        }
        bytes.push(byte);
    }
    Curve { light: std::array::from_fn(|byte| light(byte as f64) as f32), bytes }
});

/// How much light each value of sRGB is.
pub(crate) fn light() -> &'static [f32; 256] {
    &CURVE.light
}

/// The value of sRGB for that much light. What it does not have becomes the nearest that it has.
pub(crate) fn byte(light: f32) -> u8 {
    CURVE.bytes[(light.clamp(0.0, 1.0) * STEPS as f32 + 0.5) as usize]
}

/// How colors get from one space to another.
struct Way {
    is_from_linear: bool,
    is_to_linear: bool,
    /// Nothing if both have the same red, green and blue.
    matrix: Option<[[f32; 3]; 3]>,
}

impl Way {
    /// `None` if there is nothing to do.
    fn new(from: Space, to: Space) -> Option<Self> {
        let linear = |space| match space {
            Space::DisplayP3 | Space::DisplayP3Linear => Space::DisplayP3Linear,
            _ => Space::SrgbLinear,
        };
        let is_linear = |space| matches!(space, Space::SrgbLinear | Space::DisplayP3Linear);
        let (start, end) = (linear(from), linear(to));
        let matrix = (start != end).then(|| {
            // What only red, only green and only blue become.
            let parts = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]].map(|values| {
                AnyColor { space: start, values, alpha: 1.0, legacy: false }.convert(end).values
            });
            [0, 1, 2].map(|row| parts.map(|part| part[row] as f32))
        });
        (from != to).then_some(Self { is_from_linear: is_linear(from), is_to_linear: is_linear(to), matrix })
    }

    fn color(&self, color: [u8; 3]) -> [u8; 3] {
        let curve = &*CURVE;
        let light = color.map(|byte| {
            if self.is_from_linear { f32::from(byte) / 255.0 } else { curve.light[usize::from(byte)] }
        });
        let light = self.matrix.map_or(light, |matrix| {
            matrix.map(|row| row[0] * light[0] + row[1] * light[1] + row[2] * light[2])
        });
        light.map(|n| {
            // What the other space does not have becomes the nearest that it has.
            let n = n.clamp(0.0, 1.0);
            if self.is_to_linear {
                (n * 255.0 + 0.5) as u8
            } else {
                curve.bytes[(n * STEPS as f32 + 0.5) as usize]
            }
        })
    }

    /// The same for one color after the other. Pictures often have the same one many times.
    fn colors(&self) -> impl FnMut([u8; 3]) -> [u8; 3] {
        let mut last = ([0; 3], self.color([0; 3]));
        move |color| {
            if color != last.0 {
                last = (color, self.color(color));
            }
            last.1
        }
    }
}

/// How PNG files name a space: <https://www.w3.org/TR/png-3/#cICP-chunk>
const CODES: [(Space, [u8; 4]); 4] = [
    (Space::Srgb, [1, 13, 0, 1]),
    (Space::SrgbLinear, [1, 8, 0, 1]),
    (Space::DisplayP3, [12, 13, 0, 1]),
    (Space::DisplayP3Linear, [12, 8, 0, 1]),
];

/// What tells the space of a PNG file, to put after its header. Files without this are sRGB.
pub(crate) fn png_tag(space: Space) -> Option<Vec<u8>> {
    let (_, code) = CODES.iter().find(|(known, _)| *known == space && space != Space::Srgb)?;
    let chunk = [&b"cICP"[..], code].concat();
    let sum = crc32fast::hash(&chunk);
    Some([&4u32.to_be_bytes()[..], &chunk, &sum.to_be_bytes()].concat())
}

/// The space that a PNG file names in this way, if it is one of these.
pub(crate) fn png_space(file: &[u8]) -> Option<Space> {
    let mut rest = file.strip_prefix(b"\x89PNG\r\n\x1a\n").unwrap_or_default();
    while let Some(([a, b, c, d, name @ ..], after)) = rest.split_first_chunk::<8>() {
        match name {
            b"cICP" => {
                let code = after.get(..4).unwrap_or_default();
                let known = CODES.iter().find(|(_, known)| known.as_slice() == code);
                return known.map(|(space, _)| *space);
            }
            // It has to come before these.
            b"PLTE" | b"IDAT" => break,
            _ => {}
        }
        // There is a checksum after the data.
        let length = u32::from_be_bytes([*a, *b, *c, *d]) as usize;
        rest = length.checked_add(4).and_then(|length| after.get(length..)).unwrap_or_default();
    }
    None
}

/// Converts pixels whose colors are not multiplied with their alpha.
pub fn recolor(bytes: &mut [u8], from: Space, to: Space) {
    let Some(way) = Way::new(from, to) else { return };
    let mut convert = way.colors();
    for [r, g, b, _] in bytes.as_chunks_mut::<4>().0 {
        [*r, *g, *b] = convert([*r, *g, *b]);
    }
}

/// A picture in another space, but only what is between `[left, top, right, bottom]` of it. The rest is
/// transparent.
pub(crate) fn recolored(
    picture: &Pixmap,
    [left, top, right, bottom]: [u32; 4],
    from: Space,
    to: Space,
) -> Option<Pixmap> {
    let Some(way) = Way::new(from, to) else { return Some(picture.clone()) };
    let mut convert = way.colors();
    let mut out = Pixmap::new(picture.width(), picture.height())?;
    let across = picture.width() as usize;
    let (left, right) = (left as usize, (right as usize).min(across));
    let (top, bottom) = (top as usize, bottom.min(picture.height()) as usize);
    if left >= right || top >= bottom {
        return Some(out);
    }
    let rows = picture.pixels().chunks_exact(across).zip(out.pixels_mut().chunks_exact_mut(across));
    for (from, to) in rows.take(bottom).skip(top) {
        for (from, to) in from[left..right].iter().zip(&mut to[left..right]) {
            if from.alpha() > 0 {
                let color = from.demultiply();
                let [r, g, b] = convert([color.red(), color.green(), color.blue()]);
                *to = ColorU8::from_rgba(r, g, b, color.alpha()).premultiply();
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPACES: [Space; 4] = [Space::Srgb, Space::SrgbLinear, Space::DisplayP3, Space::DisplayP3Linear];

    #[test]
    fn colors_go_from_space_to_space() {
        let convert = |color: [u8; 3], from, to| {
            let mut bytes = [color[0], color[1], color[2], 77];
            recolor(&mut bytes, from, to);
            assert_eq!(bytes[3], 77);
            [bytes[0], bytes[1], bytes[2]]
        };
        let (srgb, p3) = (Space::Srgb, Space::DisplayP3);
        assert_eq!(convert([255, 0, 0], srgb, p3), [234, 51, 35]);
        assert_eq!(convert([187, 0, 0], p3, srgb), [205, 0, 0]);
        // Only as colorful as the space can be.
        assert_eq!(convert([255, 0, 0], p3, srgb), [255, 0, 0]);
        assert_eq!(convert([204, 51, 204], srgb, Space::SrgbLinear), [154, 8, 154]);
        // Exactly what the slow way says, give or take one.
        for from in SPACES {
            for to in SPACES {
                for color in [[5, 250, 128], [204, 51, 204], [1, 2, 3], [40, 90, 200]] {
                    let values = color.map(|byte| f64::from(byte) / 255.0);
                    let exact = AnyColor { space: from, values, alpha: 1.0, legacy: false }.shown_in(to);
                    let quick = convert(color, from, to);
                    for (a, b) in quick.into_iter().zip([exact.r, exact.g, exact.b]) {
                        assert!(a.abs_diff(b) <= 1, "{color:?} from {from:?} to {to:?}: {quick:?} {exact:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn grays_stay_as_they_are() {
        for gray in 0..=255u8 {
            for (from, to) in [(Space::Srgb, Space::DisplayP3), (Space::DisplayP3, Space::Srgb)] {
                let mut bytes = [gray, gray, gray, 255];
                recolor(&mut bytes, from, to);
                assert_eq!(bytes, [gray, gray, gray, 255]);
            }
        }
    }
}
