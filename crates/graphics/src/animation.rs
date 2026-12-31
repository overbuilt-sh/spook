//! Animated PNG files, frame by frame:
//! <https://www.w3.org/TR/png-3/#apng-frame-based-animation>

use crate::profile::Profile;
use crate::{Bitmap, bitmap, gamut, partial};
use png::{BlendOp, DecodeOptions, Decoder, DisposeOp, FrameControl, Limits, Reader, Transformations};
use spook_css::color_space::Space;
use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;
use tiny_skia::Pixmap;

/// Larger pictures do not move, as each frame has as many pixels.
const MAX_BYTES: usize = 64 * 1024 * 1024;

/// Decodes the frames of a picture one after the other, so that no more of
/// them are in memory than are needed.
pub struct Animation {
    file: Arc<[u8]>,
    /// Where it is in the file. There is none before each time that it plays.
    reader: Option<Reader<Cursor<Arc<[u8]>>>>,
    frames: u32,
    /// How many of them are still to come this time.
    left: u32,
    /// How often it still plays after this time, if that has an end.
    plays: Option<u32>,
    canvas: Pixmap,
    /// What to do before the next frame.
    disposal: Disposal,
    samples: Vec<u8>,
    /// What the colors of all frames mean, if that is not sRGB.
    profile: Option<Profile>,
    /// The space that the file names instead of a profile, or sRGB.
    space: Space,
}

/// An area as x, y, width and height, and what is to be in it.
enum Disposal {
    Keep,
    Clear([usize; 4]),
    Restore([usize; 4], Vec<u8>),
}

/// Its profile stays compressed unless that is asked for.
fn open(file: Arc<[u8]>, has_profile: bool) -> Option<Reader<Cursor<Arc<[u8]>>>> {
    let mut options = DecodeOptions::default();
    options.set_ignore_iccp_chunk(!has_profile);
    let mut decoder = Decoder::new_with_options(Cursor::new(file), options);
    decoder.set_limits(Limits { bytes: MAX_BYTES });
    decoder.set_transformations(Transformations::EXPAND);
    decoder.read_info().ok()
}

impl Animation {
    /// What moves in a file, if anything does.
    pub fn read(file: &[u8]) -> Option<Self> {
        let [width, height] = Bitmap::png_size(file)?;
        if width as usize * height as usize * 4 > MAX_BYTES {
            return None;
        }
        // Most files have no animation, and need no copy.
        let end = file.windows(4).position(|name| name == b"IDAT")?;
        if !file[..end].windows(4).any(|name| name == b"acTL") {
            return None;
        }
        let file: Arc<[u8]> = file.into();
        // Another way to say what the colors are goes before a profile.
        let space = gamut::png_space(&file);
        let reader = open(file.clone(), space.is_none())?;
        let control = *reader.info().animation_control()?;
        // The picture itself can be one of the frames.
        if control.num_frames == 1 && reader.info().frame_control().is_some() {
            return None;
        }
        // One frame alone looks the same each time.
        let plays = if control.num_frames == 1 { 1 } else { control.num_plays };
        let profile = Profile::of_png(reader.info());
        Some(Self {
            file,
            reader: None,
            frames: control.num_frames,
            left: 0,
            plays: (plays > 0).then_some(plays),
            canvas: Pixmap::new(width, height)?,
            disposal: Disposal::Keep,
            samples: Vec::new(),
            profile,
            space: space.unwrap_or(Space::Srgb),
        })
    }

    /// The next frame, and how long it is shown. There is none after the last,
    /// which stays, or if the file is damaged.
    pub fn advance(&mut self) -> Option<(Bitmap, Duration)> {
        let is_first = self.left == 0;
        if is_first {
            if let Some(plays) = &mut self.plays {
                *plays = plays.checked_sub(1)?;
            }
            self.reader = Some(open(self.file.clone(), false)?);
            self.left = self.frames;
            self.canvas.data_mut().fill(0);
            self.disposal = Disposal::Keep;
        }
        let reader = self.reader.as_mut()?;
        // A picture that is not part of the animation comes before it.
        if !is_first || reader.info().frame_control().is_none() {
            reader.next_frame_info().ok()?;
        }
        let control = *reader.info().frame_control()?;
        self.samples.resize(reader.output_buffer_size()?, 0);
        let output = reader.next_frame(&mut self.samples).ok()?;
        // Those that are interlaced have rows as long as those of the picture.
        let stride = match reader.info().interlaced {
            true => reader.output_line_size(self.canvas.width())?,
            false => output.line_size,
        };
        let rows = self.samples.chunks_exact(stride.max(1)).take(control.height as usize);
        let samples = rows.flat_map(|row| &row[..output.line_size]).copied().collect();
        let mut pixels = partial::rgba(samples, output.color_type, output.bit_depth)?;
        if let Some(profile) = &self.profile {
            profile.convert(&mut pixels);
        }
        gamut::recolor(&mut pixels, self.space, Space::Srgb);
        bitmap::premultiply(&mut pixels);
        self.left -= 1;
        self.draw(&control, &pixels, is_first);
        Some((Bitmap::ready(self.canvas.clone()), delay(&control)))
    }

    fn draw(&mut self, control: &FrameControl, pixels: &[u8], is_first: bool) {
        match std::mem::replace(&mut self.disposal, Disposal::Keep) {
            Disposal::Keep => {}
            Disposal::Clear(area) => rows(&mut self.canvas, area).for_each(|row| row.fill(0)),
            Disposal::Restore(area, old) => {
                let old = old.chunks_exact(area[2] * 4);
                rows(&mut self.canvas, area).zip(old).for_each(|(row, old)| row.copy_from_slice(old));
            }
        }
        let area =
            [control.x_offset, control.y_offset, control.width, control.height].map(|side| side as usize);
        self.disposal = match control.dispose_op {
            DisposeOp::None => Disposal::Keep,
            // There is nothing before the first one.
            DisposeOp::Previous if !is_first => {
                let old = rows(&mut self.canvas, area).flat_map(|row| row.iter().copied()).collect();
                Disposal::Restore(area, old)
            }
            DisposeOp::Background | DisposeOp::Previous => Disposal::Clear(area),
        };
        for (row, new) in rows(&mut self.canvas, area).zip(pixels.chunks_exact(area[2] * 4)) {
            if control.blend_op == BlendOp::Source {
                row.copy_from_slice(new);
                continue;
            }
            for (below, above) in row.as_chunks_mut::<4>().0.iter_mut().zip(new.as_chunks::<4>().0) {
                let rest = 255 - u16::from(above[3]);
                for (below, above) in below.iter_mut().zip(above) {
                    // Neither is larger than its alpha, so that this fits.
                    *below = above + ((u16::from(*below) * rest + 127) / 255) as u8;
                }
            }
        }
    }
}

/// The rows of an area, which has to be inside of the picture.
fn rows(canvas: &mut Pixmap, [x, y, width, height]: [usize; 4]) -> impl Iterator<Item = &mut [u8]> {
    let line = canvas.width() as usize * 4;
    let rows = canvas.data_mut().chunks_exact_mut(line).skip(y).take(height);
    rows.map(move |row| &mut row[x * 4..(x + width) * 4])
}

/// How long to show a frame. As in other browsers, one that asks for hardly any
/// time has more.
fn delay(control: &FrameControl) -> Duration {
    let whole = if control.delay_den == 0 { 100 } else { u32::from(control.delay_den) };
    let delay = Duration::from_secs(control.delay_num.into()) / whole;
    if delay <= Duration::from_millis(10) { Duration::from_millis(100) } else { delay }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::tests::{display_p3, is_close};
    use png::{BitDepth, ColorType, Encoder, Info};

    const RED: [u8; 4] = [255, 0, 0, 255];
    const LIME: [u8; 4] = [0, 255, 0, 255];
    const BLUE: [u8; 4] = [0, 0, 255, 255];
    const NONE: [u8; 4] = [0; 4];

    /// Where a frame starts, how wide it is, its color, and what comes after.
    type Frame = (u32, u32, [u8; 4], DisposeOp, BlendOp);

    /// A picture of three pixels in a row.
    fn file(frames: &[Frame], plays: u32, has_other: bool) -> Vec<u8> {
        file_with(None, frames, plays, has_other)
    }

    fn file_with(profile: Option<Vec<u8>>, frames: &[Frame], plays: u32, has_other: bool) -> Vec<u8> {
        let mut file = Vec::new();
        let mut info = Info::with_size(3, 1);
        (info.color_type, info.bit_depth) = (ColorType::Rgba, BitDepth::Eight);
        info.icc_profile = profile.map(Into::into);
        let mut encoder = Encoder::with_info(&mut file, info).unwrap();
        encoder.set_animated(frames.len() as u32, plays).unwrap();
        encoder.set_sep_def_img(has_other).unwrap();
        encoder.set_frame_delay(1, 20).unwrap();
        let mut writer = encoder.write_header().unwrap();
        if has_other {
            writer.write_image_data(&BLUE.repeat(3)).unwrap();
        }
        for (x, width, color, disposal, blend) in frames {
            writer.reset_frame_position().unwrap();
            writer.set_frame_dimension(*width, 1).unwrap();
            writer.set_frame_position(*x, 0).unwrap();
            writer.set_dispose_op(*disposal).unwrap();
            writer.set_blend_op(*blend).unwrap();
            writer.write_image_data(&color.repeat(*width as usize)).unwrap();
        }
        writer.finish().unwrap();
        file
    }

    fn play(file: &[u8], most: usize) -> Vec<Vec<u8>> {
        let mut animation = Animation::read(file).unwrap();
        let frames = std::iter::from_fn(|| animation.advance());
        frames
            .take(most)
            .map(|(bitmap, delay)| {
                assert_eq!(delay, Duration::from_millis(50));
                bitmap.full.data().to_vec()
            })
            .collect()
    }

    #[test]
    fn frames_go_on_top_of_what_the_last_one_leaves() {
        use BlendOp::{Over, Source};
        use DisposeOp::{Background, None, Previous};
        let first = (0, 3, RED, None, Source);
        let last = (0, 1, BLUE, None, Source);
        for (disposal, left) in [(None, LIME), (Background, NONE), (Previous, RED)] {
            let frames = play(&file(&[first, (1, 1, LIME, disposal, Source), last], 1, false), 9);
            let expected = [[RED, RED, RED], [RED, LIME, RED], [BLUE, left, RED]];
            assert_eq!(frames, expected.map(|frame| frame.concat()), "{disposal:?}");
        }
        // Nothing is before the first one.
        let frames = play(&file(&[(0, 3, RED, Previous, Source), last], 1, false), 9);
        assert_eq!(frames[1], [BLUE, NONE, NONE].concat());
        // What lets something through shows it only if it is to be blended.
        for (blend, expected) in [(Source, [0, 0, 128, 128]), (Over, [127, 0, 128, 255])] {
            let frames = play(&file(&[first, (2, 1, [0, 0, 255, 128], None, blend)], 1, false), 9);
            assert_eq!(frames[1], [RED, RED, expected].concat());
        }
    }

    #[test]
    fn animations_play_as_often_as_they_say() {
        let frames = [RED, LIME].map(|color| (0, 3, color, DisposeOp::None, BlendOp::Source));
        for (plays, count) in [(1, 2), (2, 4), (0, 9)] {
            let shown = play(&file(&frames, plays, false), 9);
            let colors = [RED, LIME].into_iter().cycle().take(count);
            assert_eq!(shown, colors.map(|color| color.repeat(3)).collect::<Vec<_>>());
        }
        // The picture for others is not one of the frames.
        let one = file(&frames[..1], 0, true);
        assert_eq!(Bitmap::decode(&one).unwrap().full.data(), BLUE.repeat(3));
        assert_eq!(play(&one, 9), [RED.repeat(3)]);
        assert!(Animation::read(&file(&frames[..1], 0, false)).is_none());
        // It stops where the file is damaged.
        let mut cut = file(&frames, 0, false);
        cut.truncate(cut.len() - 30);
        assert_eq!(play(&cut, 9), [RED.repeat(3)]);
    }

    #[test]
    fn profiles_count_for_every_frame() {
        let color = [187, 0, 0, 255];
        let frames = [color, LIME, color].map(|color| (0, 3, color, DisposeOp::None, BlendOp::Source));
        let file = file_with(Some(display_p3()), &frames, 2, false);
        let still = Bitmap::decode(&file).unwrap();
        let shown = play(&file, 9);
        assert_eq!(shown.len(), 6);
        // Also when it plays again.
        for index in [0, 2, 3, 5] {
            assert_eq!(shown[index], still.full.data(), "{index}");
            assert!(is_close(&shown[index], &[205, 0, 0, 255].repeat(3), 3), "{:?}", shown[index]);
        }
    }

    #[test]
    fn spaces_count_for_every_frame() {
        let color = [187, 0, 0, 255];
        let frames = [color, LIME, color].map(|color| (0, 3, color, DisposeOp::None, BlendOp::Source));
        for (space, red) in [(Space::DisplayP3, 205), (Space::SrgbLinear, 222)] {
            // A profile does not matter then.
            for profile in [None, Some(display_p3())] {
                let mut file = file_with(profile, &frames, 2, false);
                file.splice(33..33, gamut::png_tag(space).unwrap());
                let shown = play(&file, 9);
                assert_eq!(shown.len(), 6);
                for index in [0, 2, 3, 5] {
                    assert_eq!(shown[index], Bitmap::decode(&file).unwrap().full.data(), "{space:?} {index}");
                    assert!(is_close(&shown[index], &[red, 0, 0, 255].repeat(3), 1), "{:?}", shown[index]);
                }
            }
        }
    }

    #[test]
    fn frames_that_ask_for_no_time_have_some() {
        let after =
            |delay_num, delay_den| delay(&FrameControl { delay_num, delay_den, ..Default::default() });
        assert_eq!(after(0, 0).as_millis(), 100);
        assert_eq!(after(1, 100).as_millis(), 100);
        assert_eq!(after(11, 1000).as_millis(), 11);
        assert_eq!(after(50, 0).as_millis(), 500);
        assert_eq!(after(65535, 1).as_secs(), 65535);
    }
}
