//! The color profiles in pictures, as far as they say what red, green and blue are and how light the values
//! of each are: <https://www.color.org/specification/ICC.1-2022-05.pdf>. Nearly all photos that are not sRGB
//! have one of these. Tables for whole colors, as printers have, are not for the web.

use crate::gamut;
use image::{ImageDecoder, ImageFormat};
use spook_css::color_space::{AnyColor, Space};

/// Those with just curves have far less. The files come from anyone.
const MAX_BYTES: usize = 256 * 1024;
const MAX_TAGS: usize = 256;
/// What all colors together are in a profile, which is the white of paper: X, Y and Z.
const WHITE: [f64; 3] = [0.9642, 1.0, 0.8249];

/// How the colors of a picture become those of sRGB.
pub(crate) struct Profile {
    /// How much light each value of red, green and blue is.
    light: [[f32; 256]; 3],
    matrix: [[f32; 3]; 3],
}

impl Profile {
    /// `None` if the colors can stay as they are: for a profile of sRGB, and for all that is damaged or of
    /// another kind.
    pub fn read(bytes: &[u8]) -> Option<Self> {
        if bytes.len() > MAX_BYTES {
            return None;
        }
        // Whatever is after its end does not belong to it.
        let bytes = bytes.get(..number(bytes, 0)? as usize)?;
        let is_kind = matches!(bytes.get(12..16)?, b"mntr" | b"scnr" | b"prtr" | b"spac");
        if !is_kind || bytes.get(16..24)? != b"RGB XYZ " || bytes.get(36..40)? != b"acsp" {
            return None;
        }
        let count = number(bytes, 128)? as usize;
        if count > MAX_TAGS {
            return None;
        }
        let tags = bytes.get(132..)?.get(..count * 12)?.as_chunks::<12>().0;
        let tag = |name: &[u8; 4]| {
            let tag = tags.iter().find(|tag| tag.starts_with(name))?;
            bytes.get(number(tag, 4)? as usize..)?.get(..number(tag, 8)? as usize)
        };
        // These would be more exact than the rest, or are all that counts.
        if [b"A2B0", b"A2B1", b"D2B0", b"D2B1"].into_iter().any(|name| tag(name).is_some()) {
            return None;
        }
        let parts = [color(tag(b"rXYZ")?)?, color(tag(b"gXYZ")?)?, color(tag(b"bXYZ")?)?];
        let is_white = |(index, white): (usize, &f64)| {
            let sum: f64 = parts.iter().map(|part| part[index]).sum();
            (sum - white).abs() < 0.05
        };
        if !WHITE.iter().enumerate().all(is_white) {
            return None;
        }
        // What only red, only green and only blue become.
        let parts = parts.map(|values| {
            let color = AnyColor { space: Space::XyzD50, values, alpha: 1.0, legacy: false };
            color.convert(Space::SrgbLinear).values
        });
        let matrix = [0, 1, 2].map(|row| parts.map(|part| part[row] as f32));
        let light = [curve(tag(b"rTRC")?)?, curve(tag(b"gTRC")?)?, curve(tag(b"bTRC")?)?];
        let new = Self { light, matrix };
        (!new.is_srgb()).then_some(new)
    }

    /// The one in a PNG file.
    pub fn of_png(info: &png::Info<'_>) -> Option<Self> {
        let is_gray = matches!(info.color_type, png::ColorType::Grayscale | png::ColorType::GrayscaleAlpha);
        info.icc_profile.as_deref().filter(|_| !is_gray).and_then(Self::read)
    }

    /// Whether this is what sRGB is, but for how exactly that is written down.
    fn is_srgb(&self) -> bool {
        let is_same = |(row, values): (usize, &[f32; 3])| {
            values
                .iter()
                .enumerate()
                .all(|(column, n)| (n - f32::from(u8::from(row == column))).abs() < 0.015)
        };
        let usual = gamut::light();
        self.matrix.iter().enumerate().all(is_same)
            && self.light.iter().flat_map(|light| light.iter().zip(usual)).all(|(a, b)| (a - b).abs() < 0.004)
    }

    /// Converts pixels whose colors are not multiplied with their alpha.
    pub fn convert(&self, bytes: &mut [u8]) {
        let mut last = ([0; 3], self.color([0; 3]));
        for [r, g, b, _] in bytes.as_chunks_mut::<4>().0 {
            let color = [*r, *g, *b];
            if color != last.0 {
                last = (color, self.color(color));
            }
            [*r, *g, *b] = last.1;
        }
    }

    fn color(&self, [r, g, b]: [u8; 3]) -> [u8; 3] {
        let [red, green, blue] = &self.light;
        let light = [red[usize::from(r)], green[usize::from(g)], blue[usize::from(b)]];
        self.matrix.map(|row| gamut::byte(row[0] * light[0] + row[1] * light[1] + row[2] * light[2]))
    }
}

/// The profile in a picture that is about to be decoded, if it can matter. Pictures without one are not
/// looked at any closer than this takes.
pub(crate) fn find(file: &[u8], format: ImageFormat, decoder: &mut impl ImageDecoder) -> Option<Profile> {
    let may_have = match format {
        // This decoder would start over to find that there is none.
        ImageFormat::Jpeg => has_jpeg_profile(file),
        ImageFormat::Png | ImageFormat::WebP => true,
        _ => false,
    };
    if !may_have || !decoder.color_type().has_color() {
        return None;
    }
    Profile::read(&decoder.icc_profile().ok()??)
}

/// Whether some part of a JPEG file before its pixels is one of a profile.
fn has_jpeg_profile(file: &[u8]) -> bool {
    let mut rest = file.get(2..).unwrap_or_default();
    while let [0xff, kind, after @ ..] = rest {
        rest = match kind {
            // More of the first byte can be there to fill up.
            0xff => &rest[1..],
            // These have nothing in them.
            0x01 | 0xd0..=0xd8 => after,
            // The pixels, or the end.
            0xd9 | 0xda => return false,
            _ => {
                let Some(length) = after.first_chunk().map(|length| usize::from(u16::from_be_bytes(*length)))
                else {
                    return false;
                };
                if *kind == 0xe2 && after.get(2..).is_some_and(|data| data.starts_with(b"ICC_PROFILE\0")) {
                    return true;
                }
                // The length counts itself.
                after.get(length.max(2)..).unwrap_or_default()
            }
        };
    }
    false
}

fn number(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(*bytes.get(at..)?.first_chunk()?))
}

/// A number with 16 bits after the point.
fn fraction(bytes: &[u8], at: usize) -> Option<f64> {
    Some(f64::from(number(bytes, at)? as i32) / 65536.0)
}

fn color(tag: &[u8]) -> Option<[f64; 3]> {
    if !tag.starts_with(b"XYZ ") {
        return None;
    }
    Some([fraction(tag, 8)?, fraction(tag, 12)?, fraction(tag, 16)?])
}

/// How much light each of the values is, from 0 to 1.
fn curve(tag: &[u8]) -> Option<[f32; 256]> {
    let of = |light: &dyn Fn(f64) -> f64| {
        let light: [f64; 256] = std::array::from_fn(|byte| light(byte as f64 / 255.0));
        // More light has to be more, or it is no curve that anything can have.
        let is_good = light.iter().all(|n| n.is_finite()) && light[255] > light[0];
        is_good.then(|| light.map(|n| n.clamp(0.0, 1.0) as f32))
    };
    match tag.first_chunk::<4>()? {
        b"curv" => {
            let count = number(tag, 8)? as usize;
            let values = tag.get(12..)?.get(..count.checked_mul(2)?)?.as_chunks::<2>().0;
            let value = |index: usize| f64::from(u16::from_be_bytes(values[index]));
            match count {
                0 => of(&|n| n),
                1 => of(&|n| n.powf(value(0) / 256.0)),
                _ => of(&|n| {
                    let place = n * (count - 1) as f64;
                    let before = (place as usize).min(count - 2);
                    let part = place - before as f64;
                    (value(before) * (1.0 - part) + value(before + 1) * part) / 65535.0
                }),
            }
        }
        b"para" => {
            let kind = u16::from_be_bytes(*tag.get(8..)?.first_chunk()?);
            let count = *[1, 3, 4, 5, 7].get(usize::from(kind))?;
            let mut values = [0.0; 7];
            for (index, value) in values[..count].iter_mut().enumerate() {
                *value = fraction(tag, 12 + index * 4)?;
            }
            let [gamma, a, b, c, d, e, f] = values;
            // What is below zero has no such power.
            let power = |n: f64| (a * n + b).max(0.0).powf(gamma);
            match kind {
                0 => of(&|n| n.powf(gamma)),
                1 => of(&|n| if a * n + b >= 0.0 { power(n) } else { 0.0 }),
                2 => of(&|n| if a * n + b >= 0.0 { power(n) + c } else { c }),
                3 => of(&|n| if n >= d { power(n) } else { c * n }),
                _ => of(&|n| if n >= d { power(n) + e } else { c * n + f }),
            }
        }
        _ => None,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::Bitmap;
    use image::codecs::{jpeg::JpegEncoder, png::PngEncoder, webp::WebPEncoder};
    use image::{ExtendedColorType, ImageEncoder};

    type Colors = [[f64; 3]; 3];
    const SRGB: Colors =
        [[0.43607, 0.22249, 0.01392], [0.38515, 0.71687, 0.09708], [0.14307, 0.06061, 0.7141]];
    const P3: Colors = [[0.51512, 0.2412, -0.00105], [0.29198, 0.69225, 0.04189], [0.1571, 0.06657, 0.78407]];
    const ADOBE: Colors =
        [[0.60974, 0.31111, 0.01947], [0.20528, 0.62567, 0.06087], [0.14919, 0.06322, 0.74457]];

    fn fixed(n: f64) -> [u8; 4] {
        ((n * 65536.0).round() as i32).to_be_bytes()
    }

    /// The curve of sRGB and Display P3.
    fn usual() -> Vec<u8> {
        let values = [2.4, 1.0 / 1.055, 0.055 / 1.055, 1.0 / 12.92, 0.04045].map(fixed).concat();
        [&b"para\0\0\0\0\0\x03\0\0"[..], &values].concat()
    }

    fn table(values: &[u16]) -> Vec<u8> {
        let count = (values.len() as u32).to_be_bytes();
        let values = values.iter().flat_map(|n| n.to_be_bytes()).collect::<Vec<u8>>();
        [&b"curv\0\0\0\0"[..], &count, &values].concat()
    }

    /// 563 / 256, which is what Adobe RGB has.
    fn adobe() -> Vec<u8> {
        table(&[563])
    }

    fn profile(colors: Colors, curve: &[u8], more: &[&[u8; 4]]) -> Vec<u8> {
        let mut tags: Vec<(&[u8; 4], Vec<u8>)> = Vec::new();
        for (name, color) in [b"rXYZ", b"gXYZ", b"bXYZ"].into_iter().zip(colors) {
            tags.push((name, [&b"XYZ \0\0\0\0"[..], &color.map(fixed).concat()].concat()));
        }
        tags.extend([b"rTRC", b"gTRC", b"bTRC"].map(|name| (name, curve.to_vec())));
        tags.extend(more.iter().map(|name| (*name, b"mft2".to_vec())));
        let mut head = vec![0; 128];
        head[12..24].copy_from_slice(b"mntrRGB XYZ ");
        head[36..40].copy_from_slice(b"acsp");
        head.extend((tags.len() as u32).to_be_bytes());
        let mut data = Vec::new();
        let start = head.len() + tags.len() * 12;
        for (name, tag) in tags {
            head.extend(name);
            head.extend(((start + data.len()) as u32).to_be_bytes());
            head.extend((tag.len() as u32).to_be_bytes());
            data.extend(tag);
        }
        head.extend(data);
        let size = (head.len() as u32).to_be_bytes();
        head[..4].copy_from_slice(&size);
        head
    }

    /// That of Display P3, as cameras of phones have it.
    pub(crate) fn display_p3() -> Vec<u8> {
        profile(P3, &usual(), &[])
    }

    pub(crate) fn is_close(a: &[u8], b: &[u8], most: u8) -> bool {
        a.iter().zip(b).all(|(a, b)| a.abs_diff(*b) <= most)
    }

    #[test]
    fn colors_become_those_of_srgb() {
        for (colors, curve, space) in [(P3, usual(), Space::DisplayP3), (ADOBE, adobe(), Space::A98)] {
            let profile = Profile::read(&profile(colors, &curve, &[])).unwrap();
            for color in [[187, 0, 0], [204, 51, 204], [40, 90, 200], [200, 180, 160], [0; 3], [255; 3]] {
                let mut pixels = [color[0], color[1], color[2], 77];
                profile.convert(&mut pixels);
                let values = color.map(|byte: u8| f64::from(byte) / 255.0);
                let exact = AnyColor { space, values, alpha: 1.0, legacy: false }.shown_in(Space::Srgb);
                assert!(
                    is_close(&pixels, &[exact.r, exact.g, exact.b, 77], 2),
                    "{color:?} {pixels:?} {exact:?}"
                );
            }
        }
    }

    #[test]
    fn curves_can_be_tables_and_functions() {
        let light = |tag: &[u8]| curve(tag).map(|light| [light[0], light[51], light[255]]);
        let is = |tag: &[u8], expected: [f32; 3]| {
            let light = light(tag).unwrap();
            assert!(light.iter().zip(expected).all(|(a, b)| (a - b).abs() < 1e-3), "{light:?} {expected:?}");
        };
        is(&table(&[]), [0.0, 0.2, 1.0]);
        is(&table(&[512]), [0.0, 0.04, 1.0]);
        is(&table(&[0, 32768, 65535]), [0.0, 0.2, 1.0]);
        is(&table(&[0, 0, 65535]), [0.0, 0.0, 1.0]);
        let function = |kind: u8, values: &[f64]| {
            let values: Vec<u8> = values.iter().flat_map(|n| fixed(*n)).collect();
            [&b"para\0\0\0\0\0"[..], &[kind, 0, 0], &values].concat()
        };
        is(&function(0, &[2.0]), [0.0, 0.04, 1.0]);
        is(&function(1, &[2.0, 2.0, -1.0]), [0.0, 0.0, 1.0]);
        is(&function(2, &[2.0, 0.5, 0.0, 0.25]), [0.25, 0.26, 0.5]);
        is(&function(3, &[2.0, 1.0, 0.0, 0.5, 0.5]), [0.0, 0.1, 1.0]);
        is(&function(4, &[2.0, 1.0, 0.0, 0.5, 0.5, 0.0, 0.1]), [0.1, 0.2, 1.0]);
        for tag in [
            &function(5, &[1.0; 7])[..],
            &function(3, &[2.0; 4]),
            &function(0, &[0.0]),
            &function(0, &[-2.0]),
            &table(&[0]),
            &table(&[9, 9]),
            &table(&[9, 0]),
            &table(&[1, 2, 3])[..17],
            b"curv\0\0\0\0\xff\xff\xff\xff\0\0",
            b"sf32\0\0\0\0\0\0\0\0",
            b"cu",
            b"",
        ] {
            assert!(light(tag).is_none(), "{tag:?}");
        }
    }

    #[test]
    fn other_profiles_change_nothing() {
        assert!(Profile::read(&profile(SRGB, &usual(), &[])).is_none());
        let good = profile(P3, &usual(), &[]);
        assert!(Profile::read(&good).is_some());
        // More after the end does not matter.
        assert!(Profile::read(&[&good[..], b"more"].concat()).is_some());
        assert!(Profile::read(&profile(P3, &usual(), &[b"A2B0"])).is_none());
        // This is the light of day, not that of paper.
        let day = [[0.4124, 0.2126, 0.0193], [0.3576, 0.7152, 0.1192], [0.1805, 0.0722, 0.9505]];
        assert!(Profile::read(&profile(day, &usual(), &[])).is_none());
        for (at, value) in [(12, b"link"), (16, b"CMYK"), (16, b"GRAY"), (20, b"Lab "), (36, b"xxxx")] {
            let mut other = good.clone();
            other[at..at + 4].copy_from_slice(value);
            assert!(Profile::read(&other).is_none(), "{at}");
        }
        let mut large = good.clone();
        large.resize(MAX_BYTES + 1, 0);
        assert!(Profile::read(&large).is_none());
    }

    #[test]
    fn damaged_profiles_do_no_harm() {
        let good = profile(P3, &usual(), &[]);
        for end in 0..good.len() {
            assert!(Profile::read(&good[..end]).is_none(), "{end}");
            // The same with a size that is right.
            let mut short = good[..end].to_vec();
            if let Some(size) = short.first_chunk_mut() {
                *size = (end as u32).to_be_bytes();
            }
            assert!(Profile::read(&short).is_none(), "{end}");
        }
        // Anything can be anywhere. Whatever comes out has to be usable.
        for at in 0..good.len() {
            for value in [0, 1, 0x7f, 0x80, 0xff] {
                let mut other = good.clone();
                other[at] = value;
                if let Some(profile) = Profile::read(&other) {
                    profile.convert(&mut [1, 128, 255, 0].repeat(2));
                }
            }
            let mut other = good.clone();
            other[at..].iter_mut().take(4).for_each(|byte| *byte = 0xff);
            _ = Profile::read(&other);
        }
    }

    #[test]
    fn pictures_with_profiles_are_shown_as_srgb() {
        let color = [187, 0, 0];
        let encode = |format: ImageFormat, profile: Option<&[u8]>| {
            fn write(mut encoder: impl ImageEncoder, profile: Option<&[u8]>, pixels: &[u8]) {
                if let Some(profile) = profile {
                    encoder.set_icc_profile(profile.to_vec()).unwrap();
                }
                encoder.write_image(pixels, 16, 16, ExtendedColorType::Rgb8).unwrap();
            }
            let (mut file, pixels) = (Vec::new(), color.repeat(256));
            match format {
                ImageFormat::Jpeg => write(JpegEncoder::new_with_quality(&mut file, 100), profile, &pixels),
                ImageFormat::Png => write(PngEncoder::new(&mut file), profile, &pixels),
                _ => write(WebPEncoder::new_lossless(&mut file), profile, &pixels),
            }
            file
        };
        let first = |file: &[u8]| -> [u8; 4] {
            let bitmap = Bitmap::decode(file).unwrap();
            assert!(bitmap.wide.is_none());
            *bitmap.pixels().2.first_chunk().unwrap()
        };
        let (p3, srgb) = (profile(P3, &usual(), &[]), profile(SRGB, &usual(), &[]));
        for format in [ImageFormat::Jpeg, ImageFormat::Png, ImageFormat::WebP] {
            let plain = encode(format, None);
            assert!(is_close(&first(&plain), &[187, 0, 0, 255], 2), "{format:?}");
            assert_eq!(first(&encode(format, Some(&srgb))), first(&plain), "{format:?}");
            assert_eq!(first(&encode(format, Some(&p3[..200]))), first(&plain), "{format:?}");
            let shown = first(&encode(format, Some(&p3)));
            assert!(is_close(&shown, &[205, 0, 0, 255], 3), "{format:?} {shown:?}");
        }
        assert!(has_jpeg_profile(&encode(ImageFormat::Jpeg, Some(&p3))));
        assert!(!has_jpeg_profile(&encode(ImageFormat::Jpeg, None)));
        let file = encode(ImageFormat::Jpeg, Some(&p3));
        for end in 0..60 {
            has_jpeg_profile(&file[..end]);
        }
        // A PNG file that says it in the newer way as well means that.
        let mut file = encode(ImageFormat::Png, Some(&p3));
        let chunk = [&b"cICP"[..], &[1, 13, 0, 1]].concat();
        let sum = crc32fast::hash(&chunk).to_be_bytes();
        let chunk = [&4u32.to_be_bytes()[..], &chunk, &sum].concat();
        file.splice(33..33, chunk);
        assert_eq!(first(&file), [187, 0, 0, 255]);
        // One that is damaged later is shown in the same colors as far as it goes.
        let mut file = encode(ImageFormat::Png, Some(&p3));
        let end = file.len() - 12;
        file[end - 1] ^= 1;
        assert!(Bitmap::decode(&file).is_none());
        let shown = Bitmap::decode_partial(&file).unwrap().pixels().2;
        assert!(is_close(&shown, &[205, 0, 0, 255], 2), "{:?}", &shown[..4]);
    }
}
