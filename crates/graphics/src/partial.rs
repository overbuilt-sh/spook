//! What there is to see in a PNG or JPEG file that is cut off or damaged:
//! <https://www.w3.org/TR/png-3/#13Decoders.Errors>

use crate::profile::Profile;
use image::{ColorType as Color, DynamicImage, GrayImage, ImageDecoder, RgbImage, RgbaImage};
use png::{BitDepth, ColorType, DecodeOptions, Decoder, InterlaceInfo, Limits, Transformations};
use std::io::Cursor;

/// The rows before the end or the damage, or nothing if there are none. Rows
/// that are missing are transparent. What later passes of an interlaced picture
/// would have made finer stays coarse. The colors may have a profile.
pub fn read(bytes: &[u8], most: usize) -> Option<(RgbaImage, Option<Profile>)> {
    let mut options = DecodeOptions::default();
    options.set_ignore_checksums(true);
    let mut decoder = Decoder::new_with_options(Cursor::new(bytes), options);
    decoder.set_limits(Limits { bytes: most });
    decoder.set_transformations(Transformations::EXPAND);
    let mut reader = decoder.read_info().ok()?;
    let (width, height) = reader.info().size();
    let (color, depth) = reader.output_color_type();
    let line = reader.output_line_size(width).filter(|line| *line > 0)?;
    let size = reader.output_buffer_size().filter(|size| *size <= most)?;
    let profile = Profile::of_png(reader.info());
    let bits = color.samples() as u8 * depth as u8;
    let (mut samples, mut count) = (vec![0; size], 0);
    // An error is where it ends.
    while let Ok(Some(row)) = reader.next_interlaced_row() {
        match row.interlace() {
            InterlaceInfo::Adam7(place) => {
                png::splat_interlaced_row(&mut samples, line, row.data(), place, bits);
                // Each row of the first pass is for eight of the picture, and
                // after those all of it is there.
                count += 8;
            }
            InterlaceInfo::Null(_) => {
                samples.chunks_exact_mut(line).nth(count)?.copy_from_slice(row.data());
                count += 1;
            }
        }
    }
    if count == 0 {
        return None;
    }
    let mut pixels = rgba(samples, color, depth)?;
    pixels.chunks_exact_mut(width as usize * 4).skip(count).for_each(|row| row.fill(0));
    Some((RgbaImage::from_raw(width, height, pixels)?, profile))
}

/// The pixels of a photo before an error, or nothing if there are none. Those
/// that are missing are what the decoder leaves there.
pub fn of_jpeg(decoder: impl ImageDecoder) -> Option<DynamicImage> {
    let ((width, height), color) = (decoder.dimensions(), decoder.color_type());
    let mut pixels = vec![0; usize::try_from(decoder.total_bytes()).ok()?];
    if decoder.read_image(&mut pixels).is_err() && pixels.iter().all(|sample| *sample == 0) {
        return None;
    }
    Some(match color {
        Color::L8 => GrayImage::from_raw(width, height, pixels)?.into(),
        Color::Rgb8 => RgbImage::from_raw(width, height, pixels)?.into(),
        _ => return None,
    })
}

/// Turns rows of samples that were made whole bytes into pixels.
pub fn rgba(mut samples: Vec<u8>, color: ColorType, depth: BitDepth) -> Option<Vec<u8>> {
    if depth == BitDepth::Sixteen {
        let narrow = |sample: &[u8; 2]| ((u32::from(u16::from_be_bytes(*sample)) + 128) / 257) as u8;
        samples = samples.as_chunks::<2>().0.iter().map(narrow).collect();
    }
    Some(match color {
        ColorType::Grayscale => samples.iter().flat_map(|&gray| [gray, gray, gray, 255]).collect(),
        ColorType::GrayscaleAlpha => {
            samples.as_chunks::<2>().0.iter().flat_map(|&[gray, alpha]| [gray, gray, gray, alpha]).collect()
        }
        ColorType::Rgb => samples
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|&[red, green, blue]| [red, green, blue, 255])
            .collect(),
        ColorType::Rgba => samples,
        ColorType::Indexed => return None,
    })
}
