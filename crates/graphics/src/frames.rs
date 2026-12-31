//! Reads GIF files frame by frame, also those with less in them than there
//! should be: <https://www.w3.org/Graphics/GIF/spec-gif89a.txt>. It also knows
//! what the parts of WebP files are.

use crate::Bitmap;
use gif::{ColorOutput, DecodeOptions, Decoder, DisposalMethod};
use image::RgbaImage;
use std::borrow::Cow;
use std::io::Read;
use std::time::Duration;

/// The start of a file, up to its colors.
const HEADER: usize = 13;
const HAS_COLORS: u8 = 0x80;

pub fn is_gif(file: &[u8]) -> bool {
    file.starts_with(b"GIF87a") || file.starts_with(b"GIF89a")
}

/// A GIF can leave out its colors, as many of the empty pictures do that pages
/// use as placeholders. The standard lets the decoder choose them then, and
/// browsers show such pictures, but the decoder here refuses them. They are
/// black here, and pixels that are to be transparent still are.
pub fn with_colors(file: &[u8]) -> Cow<'_, [u8]> {
    const ALL_COLORS: u8 = 7;
    let flags = file.get(..HEADER).filter(|header| is_gif(header)).map(|header| header[10]);
    if flags.is_none_or(|flags| flags & HAS_COLORS != 0) {
        return file.into();
    }
    let mut all = file[..HEADER].to_vec();
    all[10] |= HAS_COLORS | ALL_COLORS;
    all.resize(HEADER + colors(all[10]), 0);
    all.extend_from_slice(&file[HEADER..]);
    all.into()
}

/// The unit of time in a GIF.
const HUNDREDTH: Duration = Duration::from_millis(10);

/// As in other browsers, a frame that asks for hardly any time has more.
pub fn enough(delay: Duration) -> Duration {
    if delay <= Duration::from_millis(10) { Duration::from_millis(100) } else { delay }
}

/// How many bytes the colors after these flags take.
fn colors(flags: u8) -> usize {
    if flags & HAS_COLORS == 0 { 0 } else { 3 << ((flags & 7) + 1) }
}

/// What there is in a file, as far as that shows without decoding it.
pub struct Outline {
    /// That of the screen, unless the first frame needs more.
    pub size: [u32; 2],
    /// How many frames are there to their end.
    pub frames: u32,
    /// How long all of these show.
    pub length: Duration,
}

impl Outline {
    /// `None` if there is not even the start of a frame, or if that is too large.
    pub fn of(file: &[u8]) -> Option<Self> {
        const FRAME: u8 = 0x2c;
        const EXTENSION: u8 = 0x21;
        const CONTROL: u8 = 0xf9;
        let side = |at: usize| Some(u32::from(u16::from_le_bytes([*file.get(at)?, *file.get(at + 1)?])));
        if !is_gif(file) {
            return None;
        }
        let mut size = None;
        let (mut frames, mut length) = (0, Duration::ZERO);
        let mut delay = 0;
        let mut at = HEADER + colors(*file.get(10)?);
        while let Some(kind @ (&FRAME | &EXTENSION)) = file.get(at) {
            if *kind == FRAME {
                let Some(flags) = file.get(at + 9) else { break };
                if size.is_none() {
                    let sides = [side(6)?.max(side(at + 5)?), side(8)?.max(side(at + 7)?)];
                    size = Some(Bitmap::bounded_size(sides[0], sides[1], 4)?);
                }
                // The size of the codes is before the data.
                at += 11 + colors(*flags);
            } else {
                // Of the frame that comes next.
                if file.get(at + 1) == Some(&CONTROL) {
                    delay = side(at + 4).unwrap_or(0);
                }
                at += 2;
            }
            // The data is in blocks, of which the last is empty.
            while let Some(count) = file.get(at).filter(|count| **count > 0) {
                at += 1 + usize::from(*count);
            }
            if file.get(at).is_none() {
                break;
            }
            at += 1;
            if *kind == FRAME {
                frames += 1;
                length += enough(HUNDREDTH * std::mem::take(&mut delay));
            }
        }
        Some(Self { size: size?, frames, length })
    }
}

pub fn is_webp(file: &[u8]) -> bool {
    file.starts_with(b"RIFF") && file.get(8..12).is_some_and(|name| name == b"WEBP")
}

/// The parts of a WebP file: their names, where their content starts, and how
/// long that says it is.
/// <https://developers.google.com/speed/webp/docs/riff_container>
fn parts(file: &[u8]) -> impl Iterator<Item = ([u8; 4], usize, usize)> + '_ {
    let mut at = 12;
    std::iter::from_fn(move || {
        let (name, rest) = file.get(at..)?.split_first_chunk::<4>()?;
        let (start, length) = (at + 8, u32::from_le_bytes(*rest.first_chunk()?) as usize);
        // They start at even places.
        at = start + length + length % 2;
        Some((*name, start, length))
    })
}

/// A WebP file that says no more than what is in it. What is missing at its end
/// becomes zeros, which mostly go on with the last colors, and the start does not
/// promise parts that are not there. The decoder shows nothing otherwise.
pub fn mended_webp(file: &[u8]) -> Cow<'_, [u8]> {
    /// What the start promises, by the bits of its flags.
    const PROMISES: [(u8, &[&[u8; 4]]); 3] =
        [(0x04, &[b"XMP "]), (0x08, &[b"EXIF"]), (0x10, &[b"ALPH", b"VP8L", b"ANMF"])];
    const MOST_MISSING: usize = 1 << 24;
    let has = |names: &[&[u8; 4]]| parts(file).any(|(name, ..)| names.contains(&&name));
    let end = parts(file).last().map_or(0, |(_, start, length)| start + length + length % 2);
    let flags = file.get(20).filter(|_| file.get(12..16) == Some(&b"VP8X"[..]));
    let wrong = PROMISES.iter().filter(|(_, names)| !has(names)).fold(0, |bits, (bit, _)| bits | bit);
    let is_wrong = flags.is_some_and(|flags| flags & wrong != 0);
    let missing = end.saturating_sub(file.len());
    if !is_wrong && missing == 0 || missing > MOST_MISSING {
        return file.into();
    }
    let mut all = file.to_vec();
    all.resize(file.len() + missing, 0);
    if is_wrong {
        all[20] &= !wrong;
    }
    all.into()
}

/// How many frames of an animated WebP file are there to their end, and how long
/// they show.
pub fn webp_times(file: &[u8]) -> (u32, Duration) {
    /// Where it says that, after the place and the size of the frame.
    const DELAY: usize = 12;
    let is_whole =
        |(name, start, length): &([u8; 4], usize, usize)| name == b"ANMF" && start + length <= file.len();
    parts(file).filter(is_whole).fold((0, Duration::ZERO), |(count, length), (_, start, _)| {
        let delay = file.get(start + DELAY..).and_then(|rest| rest.first_chunk::<3>());
        let delay = delay.map_or(0, |&[low, middle, high]| u32::from_le_bytes([low, middle, high, 0]));
        (count + 1, length + enough(Duration::from_millis(delay.into())))
    })
}

/// One frame, as far as it is inside of the picture.
pub struct Frame {
    /// As x, y, width and height.
    pub area: [usize; 4],
    /// As RGBA, and transparent where the file has nothing.
    pub pixels: Vec<u8>,
    pub disposal: DisposalMethod,
    /// How long it asks to be shown.
    pub delay: Duration,
    is_whole: bool,
}

pub struct Gif<R: Read> {
    pub decoder: Decoder<R>,
    size: [u32; 2],
}

impl<R: Read> Gif<R> {
    /// `size` is that of the outline.
    pub fn open(file: R, size: [u32; 2]) -> Option<Self> {
        let mut options = DecodeOptions::new();
        options.set_color_output(ColorOutput::RGBA);
        options.allow_unknown_blocks(true);
        Some(Self { decoder: options.read_info(file).ok()?, size })
    }

    pub fn advance(&mut self) -> Option<Frame> {
        let frame = self.decoder.next_frame_info().ok()??;
        let [left, top, width, height] = [frame.left, frame.top, frame.width, frame.height].map(usize::from);
        let (disposal, is_interlaced) = (frame.dispose, frame.interlaced);
        let delay = HUNDREDTH * u32::from(frame.delay);
        if width == 0 || Bitmap::bounded_size(width as u32, height.max(1) as u32, 4).is_none() {
            return None;
        }
        let line = width * 4;
        let mut pixels = vec![0; line * height];
        let mut count = 0;
        // Where the data ends or is damaged, there is no more.
        while count < height {
            let row = if is_interlaced { interlaced(count, height) } else { count };
            let Ok(true) = self.decoder.fill_buffer(&mut pixels[row * line..][..line]) else { break };
            count += 1;
        }
        let [most_width, most_height] = self.size.map(|side| side as usize);
        let area = [
            left.min(most_width),
            top.min(most_height),
            width.min(most_width.saturating_sub(left)),
            height.min(most_height.saturating_sub(top)),
        ];
        if area != [left, top, width, height] {
            let rows = pixels.chunks_exact(line).take(area[3]);
            pixels = rows.flat_map(|row| &row[..area[2] * 4]).copied().collect();
        }
        Some(Frame { area, pixels, disposal, delay, is_whole: count == height })
    }
}

/// The row of a picture that comes at this place in an interlaced file: first
/// every eighth, then those in the middle between them, and so on.
fn interlaced(mut index: usize, height: usize) -> usize {
    for (start, step) in [(0, 8), (4, 8), (2, 4)] {
        let count = height.saturating_sub(start).div_ceil(step);
        if index < count {
            return start + index * step;
        }
        index -= count;
    }
    1 + index * 2
}

/// The first frame. If the file ends early or is damaged, `is_partial` says
/// whether to have what there is. That can be nothing but its size: a well-known
/// placeholder ends where its pixels would begin.
pub fn still(file: &[u8], is_partial: bool) -> Option<RgbaImage> {
    let Outline { size, .. } = Outline::of(file)?;
    let frame = Gif::open(file, size).and_then(|mut gif| gif.advance());
    let frame = frame.filter(|frame| is_partial || frame.is_whole);
    if frame.is_none() && !is_partial {
        return None;
    }
    let mut picture = RgbaImage::new(size[0], size[1]);
    if let Some(Frame { area: [x, y, width, _], pixels, .. }) = frame {
        let rows = picture.chunks_exact_mut(size[0] as usize * 4).skip(y);
        for (row, new) in rows.zip(pixels.chunks_exact((width * 4).max(1))) {
            row[x * 4..][..width * 4].copy_from_slice(new);
        }
    }
    Some(picture)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use gif::{Encoder, Frame, Repeat};

    pub const RED: u8 = 0;
    pub const LIME: u8 = 1;
    pub const NONE: u8 = 2;
    const COLORS: [[u8; 4]; 3] = [[255, 0, 0, 255], [0, 255, 0, 255], [0; 4]];

    /// A frame with these colors in rows as long as this.
    pub fn frame(colors: &[u8], width: u16) -> Frame<'static> {
        Frame {
            width,
            height: colors.len() as u16 / width,
            transparent: Some(NONE),
            buffer: colors.to_vec().into(),
            ..Frame::default()
        }
    }

    pub fn file(size: [u16; 2], frames: &[Frame<'_>], repeat: Option<Repeat>) -> Vec<u8> {
        let mut file = Vec::new();
        let palette = COLORS.map(|[red, green, blue, _]| [red, green, blue]).concat();
        let mut encoder = Encoder::new(&mut file, size[0], size[1], &palette).unwrap();
        repeat.into_iter().for_each(|repeat| encoder.set_repeat(repeat).unwrap());
        frames.iter().for_each(|frame| encoder.write_frame(frame).unwrap());
        drop(encoder);
        file
    }

    pub fn pixels(colors: &[u8]) -> Vec<u8> {
        colors.iter().flat_map(|color| COLORS[usize::from(*color)]).collect()
    }

    #[test]
    fn gifs_can_leave_out_their_colors() {
        // The one pixel has the second color, which is the transparent one.
        let mut gif =
            *b"GIF89a\x01\0\x01\0\0\0\0!\xf9\x04\x01\x0a\0\x01\0,\0\0\0\0\x01\0\x01\0\0\x02\x02\x4c\x01\0;";
        assert_eq!(Bitmap::decode(&gif).unwrap().pixels(), (1, 1, vec![0, 0, 0, 0]));
        // Now no color is transparent.
        gif[16] = 0;
        assert_eq!(Bitmap::decode(&gif).unwrap().pixels(), (1, 1, vec![0, 0, 0, 255]));
        // A frame may still have its own colors.
        let own = b"GIF89a\x01\0\x01\0\0\0\0,\0\0\0\0\x01\0\x01\0\x80\0\0\0\xff\xff\xff\x02\x02\x4c\x01\0;";
        assert_eq!(Bitmap::decode(own).unwrap().pixels(), (1, 1, vec![255, 255, 255, 255]));
    }

    #[test]
    fn placeholders_without_pixels_are_transparent() {
        let start = b"GIF89a\x01\0\x01\0\0\0\0,\0\0\0\0\x01\0\x01\0\0";
        for rest in [&b"\0\0"[..], b"\x02\0;", b"\x02", b""] {
            let gif = [&start[..], rest].concat();
            assert_eq!(Bitmap::decode_partial(&gif).unwrap().pixels(), (1, 1, vec![0; 4]), "{rest:?}");
        }
        // This has no frame.
        assert!(Bitmap::decode_partial(&start[..start.len() - 1]).is_none());
        assert!(Bitmap::decode_partial(b"GIF89a\x01\0\x01\0\0\0\0;").is_none());
    }

    #[test]
    fn gifs_show_the_rows_before_they_end() {
        // Colors that do not repeat need many bytes.
        let colors: Vec<u8> = (0..64u32 * 64).map(|n| u8::from(n * n / 7 % 5 < 2)).collect();
        for interlaced in [false, true] {
            let file = file([64, 64], &[Frame { interlaced, ..frame(&colors, 64) }], None);
            let all = Bitmap::decode(&file).unwrap().pixels().2;
            for (index, colors) in colors.as_chunks::<64>().0.iter().enumerate() {
                let row = if interlaced { super::interlaced(index, 64) } else { index };
                assert_eq!(all[row * 256..][..256], pixels(colors));
            }
            let cut = &file[..file.len() / 2];
            assert!(Bitmap::decode(cut).is_none());
            let some = Bitmap::decode_partial(cut).unwrap().pixels().2;
            let row = |pixels: &[u8], row: usize| pixels[row * 256..][..256].to_vec();
            assert_eq!(row(&some, 0), row(&all, 0));
            assert_eq!(row(&some, 63), vec![0; 256]);
            assert_eq!(row(&some, 8), row(&all, 8));
        }
    }

    #[test]
    fn the_first_frame_can_be_larger_than_its_screen() {
        let colors = [RED, LIME, LIME, RED];
        for screen in [[0, 0], [1, 2], [2, 1]] {
            let file = file(screen, &[frame(&colors, 2)], None);
            assert_eq!(Bitmap::decode(&file).unwrap().pixels(), (2, 2, pixels(&colors)), "{screen:?}");
        }
        // What is outside of the screen otherwise does not show.
        let file = file([2, 2], &[Frame { left: 1, top: 1, ..frame(&colors, 2) }], None);
        let shown = pixels(&[NONE, NONE, NONE, RED]);
        assert_eq!(Bitmap::decode(&file).unwrap().pixels(), (2, 2, shown));
    }

    #[test]
    fn rows_of_interlaced_files_come_in_four_rounds() {
        let rows = |height| (0..height).map(|index| interlaced(index, height)).collect::<Vec<_>>();
        assert_eq!(rows(1), [0]);
        assert_eq!(rows(5), [0, 4, 2, 1, 3]);
        assert_eq!(rows(11), [0, 8, 4, 2, 6, 10, 1, 3, 5, 7, 9]);
    }

    /// A WebP file of two pixels in a row, with the colors of its frames and
    /// their milliseconds, that plays this often.
    pub fn webp(frames: &[([u8; 4], u32)], plays: u16) -> Vec<u8> {
        let part = |name: &[u8; 4], content: &[u8]| {
            let length = (content.len() as u32).to_le_bytes();
            [&name[..], &length, content, &[0][..content.len() % 2]].concat()
        };
        // An animation with alpha, and the sides less one.
        let mut parts = part(b"VP8X", &[0x12, 0, 0, 0, 1, 0, 0, 0, 0, 0]);
        parts.extend(part(b"ANIM", &[&[0; 4][..], &plays.to_le_bytes()].concat()));
        for (color, delay) in frames {
            let mut still = Vec::new();
            let encoder = image_webp::WebPEncoder::new(&mut still);
            encoder.encode(&color.repeat(2), 2, 1, image_webp::ColorType::Rgba8).unwrap();
            let start = [&[0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0][..], &delay.to_le_bytes()[..3], &[2]].concat();
            parts.extend(part(b"ANMF", &[&start[..], &still[12..]].concat()));
        }
        part(b"RIFF", &[&b"WEBP"[..], &parts].concat())
    }

    #[test]
    fn webp_files_show_what_there_is_of_them() {
        // Rows of a color each, so that those at the end are more bytes.
        let colors: Vec<u8> = (0..64u32).flat_map(|row| [row as u8 * 3, 200, 9, 255].repeat(64)).collect();
        let mut file = Vec::new();
        let encoder = image_webp::WebPEncoder::new(&mut file);
        encoder.encode(&colors, 64, 64, image_webp::ColorType::Rgba8).unwrap();
        assert!(matches!(mended_webp(&file), Cow::Borrowed(_)));
        let cut = &file[..file.len() - 1];
        let mended = mended_webp(cut);
        assert_eq!((mended.len(), &mended[..cut.len()]), (file.len(), cut));
        assert_eq!(mended[cut.len()..], [0]);
        // The start says that there is metadata, which is not so.
        let part = [&b"VP8X\x0a\0\0\0\x1c\0\0\0\x3f\0\0\x3f\0\0"[..], &file[12..]].concat();
        let length = (part.len() as u32 + 4).to_le_bytes();
        let promising = [&b"RIFF"[..], &length, b"WEBP", &part].concat();
        assert!(Bitmap::decode(&promising).is_none());
        assert_eq!(mended_webp(&promising)[20], 0x10);
        assert_eq!(Bitmap::decode_partial(&promising).unwrap().pixels(), (64, 64, colors));
    }
}
