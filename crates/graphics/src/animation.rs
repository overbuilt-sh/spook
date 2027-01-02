//! Animated PNG, GIF and WebP files, frame by frame:
//! <https://www.w3.org/TR/png-3/#apng-frame-based-animation>

use crate::frames::{self, Gif, Outline, enough};
use crate::profile::Profile;
use crate::{Bitmap, bitmap, gamut, icon, partial};
use gif::{DisposalMethod, Repeat};
use image_webp::{LoopCount, WebPDecoder};
use png::{BlendOp, DecodeOptions, Decoder, DisposeOp, FrameControl, Limits, Reader, Transformations};
use spook_css::color_space::Space;
use std::io::Cursor;
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;
use tiny_skia::Pixmap;

/// Larger pictures do not move, as each frame has as many pixels.
const MAX_BYTES: usize = 64 * 1024 * 1024;

type File = Cursor<Arc<[u8]>>;

/// Decodes the frames of a picture one after the other, so that no more of
/// them are in memory than are needed.
pub struct Animation {
    file: Arc<[u8]>,
    source: Source,
    frames: u32,
    /// How many of them are still to come this time.
    left: u32,
    /// How often it still plays after this time, if that has an end.
    plays: Option<u32>,
    size: [u32; 2],
    /// How long it plays each time.
    length: Duration,
    /// When the frame that was drawn last is over, from the first on.
    at: Duration,
    /// What was drawn so far, from the first frame on.
    canvas: Option<Pixmap>,
    /// What to do before the next frame.
    disposal: Disposal,
}

/// What there is in a picture, as far as the start of its file tells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Contents {
    pub frames: u32,
    /// How often it plays after the first time, if that has an end.
    pub repeats: Option<u32>,
    pub is_animated: bool,
}

impl Contents {
    /// `None` if more of the file is needed to know, or if it is damaged.
    pub fn of(file: &[u8]) -> Option<Self> {
        /// The header of an icon file, and what it says about the first one.
        const ICON: usize = 6 + 16;
        if let Some(Animation { frames, plays, .. }) = Animation::read(file) {
            let repeats = plays.map(|plays| plays.saturating_sub(1));
            return Some(Self { frames, repeats, is_animated: true });
        }
        let is_there = if frames::is_gif(file) {
            Outline::of(file)?.frames > 0
        } else if icon::is_icon(file) {
            file.len() >= ICON
        } else if file.starts_with(b"\x89PNG") {
            Bitmap::png_size(file).is_some()
        } else {
            let reader = image::ImageReader::new(Cursor::new(file)).with_guessed_format().ok()?;
            reader.into_dimensions().is_ok()
        };
        is_there.then_some(Self { frames: 1, repeats: Some(0), is_animated: false })
    }
}

/// Where it is in the file. There is nothing before each time that it plays.
enum Source {
    Png(Box<Png>),
    Gif(Option<Box<Gif<File>>>, [u32; 2]),
    WebP(Option<Box<WebPDecoder<File>>>, Option<Box<Profile>>),
}

struct Png {
    reader: Option<Reader<File>>,
    samples: Vec<u8>,
    /// What the colors of all frames mean, if that is not sRGB.
    profile: Option<Profile>,
    /// The space that the file names instead of a profile, or sRGB.
    space: Space,
}

/// What a frame changes.
struct Layer {
    /// As x, y, width and height, inside of the picture.
    area: [usize; 4],
    /// As RGBA, multiplied by the alpha.
    pixels: Vec<u8>,
    disposal: DisposeOp,
    blend: BlendOp,
    delay: Duration,
}

/// An area as x, y, width and height, and what is to be in it.
enum Disposal {
    Keep,
    Clear([usize; 4]),
    Restore([usize; 4], Vec<u8>),
}

/// Its profile stays compressed unless that is asked for.
fn open(file: Arc<[u8]>, has_profile: bool) -> Option<Reader<File>> {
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
        if frames::is_gif(file) {
            Self::read_gif(&frames::with_colors(file))
        } else if frames::is_webp(file) {
            Self::read_webp(file)
        } else {
            Self::read_png(file)
        }
    }

    fn new(
        file: Arc<[u8]>,
        source: Source,
        size: [u32; 2],
        (frames, length): (u32, Duration),
        plays: u32,
    ) -> Option<Self> {
        Some(Self {
            length,
            at: Duration::ZERO,
            file,
            source,
            frames,
            left: 0,
            plays: (plays > 0).then_some(plays),
            size,
            canvas: None,
            disposal: Disposal::Keep,
        })
    }

    fn read_png(file: &[u8]) -> Option<Self> {
        let size = Bitmap::png_size(file).filter(can_move)?;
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
        let space = space.unwrap_or(Space::Srgb);
        let source = Source::Png(Png { reader: None, samples: Vec::new(), profile, space }.into());
        let times = (control.num_frames, png_length(&file, control.num_frames));
        Self::new(file, source, size, times, plays)
    }

    fn read_gif(file: &[u8]) -> Option<Self> {
        // A last frame that is cut off is left out.
        let Outline { size, frames, length } = Outline::of(file)?;
        if frames < 2 || !can_move(&size) {
            return None;
        }
        let file: Arc<[u8]> = file.into();
        let gif = Gif::open(Cursor::new(file.clone()), size)?;
        let plays = match gif.decoder.repeat() {
            Repeat::Infinite => 0,
            // That is how often it plays again.
            Repeat::Finite(count) => u32::from(count) + 1,
        };
        Self::new(file, Source::Gif(None, size), size, (frames, length), plays)
    }

    fn read_webp(file: &[u8]) -> Option<Self> {
        let times = frames::webp_times(file);
        if times.0 < 2 {
            return None;
        }
        let file: Arc<[u8]> = (*frames::mended_webp(file)).into();
        let mut decoder = WebPDecoder::new(Cursor::new(file.clone())).ok()?;
        let size: [u32; 2] = decoder.dimensions().into();
        if !decoder.is_animated() || !can_move(&size) {
            return None;
        }
        let plays = match decoder.loop_count() {
            LoopCount::Forever => 0,
            LoopCount::Times(count) => count.get().into(),
        };
        let profile = decoder.icc_profile().ok().flatten().and_then(|profile| Profile::read(&profile));
        Self::new(file, Source::WebP(None, profile.map(Box::new)), size, times, plays)
    }

    /// How large the file is.
    pub fn file_bytes(&self) -> usize {
        self.file.len()
    }

    /// How large each frame is in memory.
    pub fn frame_bytes(&self) -> usize {
        self.size[0] as usize * self.size[1] as usize * 4
    }

    /// The next frame, and how long it is shown.
    #[cfg(test)]
    fn advance(&mut self) -> Option<(Bitmap, Duration)> {
        let Range { start, end } = self.step()?;
        Some((self.picture()?, end - start))
    }

    /// What was drawn last.
    pub fn picture(&self) -> Option<Bitmap> {
        self.canvas.clone().map(Bitmap::ready)
    }

    /// Leaves out all the times that it would have played by now, with how long ago
    /// the last one began, or would have. Returns how far into one it should be then.
    /// No frame that goes before that has to be drawn twice.
    pub fn aim(&mut self, mut passed: Duration) -> Duration {
        passed = passed.saturating_sub(self.finish());
        let length = self.length.as_nanos().max(1);
        let times = u32::try_from(passed.as_nanos() / length).unwrap_or(u32::MAX);
        if times > 0 {
            self.rewind();
            if let Some(plays) = &mut self.plays {
                *plays = plays.saturating_sub(times);
            }
        }
        // That is less than the length.
        Duration::from_nanos((passed.as_nanos() % length) as u64)
    }

    /// Whether the next frame is the first, if there is one.
    pub fn is_between(&self) -> bool {
        self.left == 0
    }

    /// How long after the last first frame the next one shows, if that is the first
    /// again. Afterwards, times count from that one.
    pub fn finish(&mut self) -> Duration {
        if self.is_between() { std::mem::take(&mut self.at) } else { Duration::ZERO }
    }

    /// Whether it does not play again.
    pub fn is_over(&self) -> bool {
        self.left == 0 && self.plays == Some(0)
    }

    /// Lets go of what is in memory besides the file. Unless it is over, the next
    /// frame is the first again. Returns the same as [`Self::finish`].
    pub fn rewind(&mut self) -> Duration {
        let after = self.finish();
        self.at = Duration::ZERO;
        // That was not all of this time.
        if std::mem::take(&mut self.left) > 0
            && let Some(plays) = &mut self.plays
        {
            *plays += 1;
        }
        self.source.close();
        (self.canvas, self.disposal) = (None, Disposal::Keep);
        after
    }

    /// The same, and does not play it again.
    pub fn end(&mut self) {
        self.rewind();
        self.plays = Some(0);
    }

    /// Makes the last frame once more, or the last that is not damaged.
    pub fn last(&mut self) -> Option<Bitmap> {
        self.rewind();
        self.plays = Some(1);
        let count = std::iter::from_fn(|| self.step()).count();
        let last = self.canvas.take().filter(|_| count > 0);
        self.end();
        last.map(Bitmap::ready)
    }

    /// Draws the next frame. Returns when it shows, from the first on. There is none
    /// after the last, which stays, or if the file is damaged.
    pub fn step(&mut self) -> Option<Range<Duration>> {
        let is_first = self.left == 0;
        if is_first {
            if let Some(plays) = &mut self.plays {
                *plays = plays.checked_sub(1)?;
            }
            self.source.start(&self.file)?;
            self.left = self.frames;
            self.at = Duration::ZERO;
            match &mut self.canvas {
                Some(canvas) => canvas.data_mut().fill(0),
                canvas => *canvas = Some(Pixmap::new(self.size[0], self.size[1])?),
            }
            self.disposal = Disposal::Keep;
        }
        let layer = self.source.next(is_first)?;
        self.left -= 1;
        self.draw(&layer, is_first);
        let start = self.at;
        self.at += layer.delay;
        Some(start..self.at)
    }

    fn draw(&mut self, layer: &Layer, is_first: bool) {
        let Some(canvas) = &mut self.canvas else { return };
        match std::mem::replace(&mut self.disposal, Disposal::Keep) {
            Disposal::Keep => {}
            Disposal::Clear(area) => rows(canvas, area).for_each(|row| row.fill(0)),
            Disposal::Restore(area, old) => {
                let old = old.chunks_exact((area[2] * 4).max(1));
                rows(canvas, area).zip(old).for_each(|(row, old)| row.copy_from_slice(old));
            }
        }
        let area = layer.area;
        self.disposal = match layer.disposal {
            DisposeOp::None => Disposal::Keep,
            // There is nothing before the first one.
            DisposeOp::Previous if !is_first => {
                let old = rows(canvas, area).flat_map(|row| row.iter().copied()).collect();
                Disposal::Restore(area, old)
            }
            DisposeOp::Background | DisposeOp::Previous => Disposal::Clear(area),
        };
        for (row, new) in rows(canvas, area).zip(layer.pixels.chunks_exact((area[2] * 4).max(1))) {
            if layer.blend == BlendOp::Source {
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

impl Source {
    /// Goes to the first frame.
    fn start(&mut self, file: &Arc<[u8]>) -> Option<()> {
        match self {
            Self::Png(png) => png.reader = Some(open(file.clone(), false)?),
            Self::Gif(gif, size) => *gif = Some(Gif::open(Cursor::new(file.clone()), *size)?.into()),
            Self::WebP(Some(decoder), _) => decoder.reset_animation(),
            Self::WebP(decoder, _) => {
                *decoder = Some(WebPDecoder::new(Cursor::new(file.clone())).ok()?.into())
            }
        }
        Some(())
    }

    fn close(&mut self) {
        match self {
            Self::Png(png) => (png.reader, png.samples) = (None, Vec::new()),
            Self::Gif(gif, _) => *gif = None,
            Self::WebP(decoder, _) => *decoder = None,
        }
    }

    fn next(&mut self, is_first: bool) -> Option<Layer> {
        match self {
            Self::Png(png) => png.next(is_first),
            Self::Gif(gif, _) => {
                let mut frame = gif.as_mut()?.advance()?;
                bitmap::premultiply(&mut frame.pixels);
                Some(Layer {
                    area: frame.area,
                    pixels: frame.pixels,
                    disposal: match frame.disposal {
                        DisposalMethod::Any | DisposalMethod::Keep => DisposeOp::None,
                        DisposalMethod::Background => DisposeOp::Background,
                        DisposalMethod::Previous => DisposeOp::Previous,
                    },
                    blend: BlendOp::Over,
                    delay: enough(frame.delay),
                })
            }
            Self::WebP(decoder, profile) => {
                let decoder = decoder.as_mut()?;
                let mut pixels = vec![0; decoder.output_buffer_size()?];
                let delay = decoder.read_frame(&mut pixels).ok()?;
                if !decoder.has_alpha() {
                    let colors = pixels.as_chunks::<3>().0.iter();
                    pixels = colors.flat_map(|&[red, green, blue]| [red, green, blue, 255]).collect();
                }
                if let Some(profile) = profile {
                    profile.convert(&mut pixels);
                }
                bitmap::premultiply(&mut pixels);
                let (width, height) = decoder.dimensions();
                // This decoder already puts them on top of each other.
                Some(Layer {
                    area: [0, 0, width as usize, height as usize],
                    pixels,
                    disposal: DisposeOp::None,
                    blend: BlendOp::Source,
                    delay: enough(Duration::from_millis(delay.into())),
                })
            }
        }
    }
}

impl Png {
    fn next(&mut self, is_first: bool) -> Option<Layer> {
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
            true => reader.output_line_size(reader.info().width)?,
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
        let area = [control.x_offset, control.y_offset, control.width, control.height];
        Some(Layer {
            area: area.map(|side| side as usize),
            pixels,
            disposal: control.dispose_op,
            blend: control.blend_op,
            delay: delay(&control),
        })
    }
}

/// Whether a picture is small enough to move.
fn can_move(size: &[u32; 2]) -> bool {
    size[0] as usize * size[1] as usize * 4 <= MAX_BYTES
}

/// The rows of an area, which has to be inside of the picture.
fn rows(canvas: &mut Pixmap, [x, y, width, height]: [usize; 4]) -> impl Iterator<Item = &mut [u8]> {
    let line = canvas.width() as usize * 4;
    let rows = canvas.data_mut().chunks_exact_mut(line).skip(y).take(height);
    rows.map(move |row| &mut row[x * 4..(x + width) * 4])
}

/// How long to show a frame of a PNG file.
fn delay(control: &FrameControl) -> Duration {
    let whole = if control.delay_den == 0 { 100 } else { u32::from(control.delay_den) };
    enough(Duration::from_secs(control.delay_num.into()) / whole)
}

/// How long so many frames of a PNG file show.
fn png_length(file: &[u8], frames: u32) -> Duration {
    /// The signature of the file.
    const START: usize = 8;
    /// Where a frame says that, after its number, size and place.
    const DELAY: usize = 20;
    let mut at = START;
    let parts = std::iter::from_fn(|| {
        let (length, rest) = file.get(at..)?.split_first_chunk::<4>()?;
        let content = rest.get(4..)?;
        // There is a checksum at the end.
        at += 12 + u32::from_be_bytes(*length) as usize;
        Some((rest.starts_with(b"fcTL"), content))
    });
    let controls = parts.filter(|(is_control, _)| *is_control).take(frames as usize);
    let delays = controls.filter_map(|(_, content)| content.get(DELAY..)?.first_chunk::<4>());
    let delays = delays.map(|&[a, b, c, d]| FrameControl {
        delay_num: u16::from_be_bytes([a, b]),
        delay_den: u16::from_be_bytes([c, d]),
        ..FrameControl::default()
    });
    delays.map(|control| delay(&control)).sum()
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

    /// All that an animation shows, and for how long.
    fn show(file: &[u8], most: usize) -> Vec<(Vec<u8>, u128)> {
        let mut animation = Animation::read(file).unwrap();
        let frames = std::iter::from_fn(|| animation.advance()).take(most);
        frames.map(|(bitmap, delay)| (bitmap.full.data().to_vec(), delay.as_millis())).collect()
    }

    #[test]
    fn gifs_move() {
        use crate::frames::tests::{LIME, NONE, RED, file, frame, pixels};
        use gif::{DisposalMethod, Frame, Repeat};

        let first = Frame { delay: 7, ..frame(&[RED, RED, RED], 3) };
        for (dispose, left) in [
            (DisposalMethod::Any, LIME),
            (DisposalMethod::Keep, LIME),
            (DisposalMethod::Background, NONE),
            (DisposalMethod::Previous, RED),
        ] {
            let second = Frame { left: 1, dispose, delay: 2, ..frame(&[LIME, NONE], 2) };
            // It asks for no time, and part of it is outside.
            let third = Frame { left: 2, ..frame(&[LIME, LIME], 2) };
            let last = Frame { left: 1, ..frame(&[NONE], 1) };
            let frames = show(&file([3, 1], &[first.clone(), second, last, third], None), 9);
            let gone = if dispose == DisposalMethod::Background { NONE } else { RED };
            let expected = [
                ([RED, RED, RED], 70),
                ([RED, LIME, RED], 20),
                ([RED, left, gone], 100),
                ([RED, left, LIME], 100),
            ];
            assert_eq!(frames, expected.map(|(colors, delay)| (pixels(&colors), delay)), "{dispose:?}");
        }
        let two = [first.clone(), frame(&[LIME, LIME, LIME], 3)];
        for (repeat, count) in [(None, 2), (Some(Repeat::Finite(1)), 4), (Some(Repeat::Infinite), 9)] {
            assert_eq!(show(&file([3, 1], &two, repeat), 9).len(), count);
        }
        assert!(
            Animation::read(&file([3, 1], std::slice::from_ref(&first), Some(Repeat::Infinite))).is_none()
        );
        // What is cut off is left out, and the rest goes on.
        let mut cut = file([3, 1], &[first.clone(), first.clone(), first], Some(Repeat::Infinite));
        cut.truncate(cut.len() - 3);
        assert_eq!(show(&cut, 9).len(), 9);
    }

    #[test]
    fn frames_are_made_again_from_the_file() {
        use crate::frames::tests::{self as gifs, webp};
        let frames = [RED, LIME].map(|color| (0, 3, color, DisposeOp::None, BlendOp::Source));
        let gif = [gifs::RED, gifs::LIME].map(|color| gifs::frame(&[color; 3], 3));
        let gif = gifs::file([3, 1], &gif, None);
        for file in [file(&frames, 2, false), gif, webp(&[(RED, 0), (LIME, 40)], 2)] {
            let mut animation = Animation::read(&file).unwrap();
            let all = show(&file, 9);
            let next = |animation: &mut Animation| {
                animation.advance().map(|(bitmap, delay)| (bitmap.full.data().to_vec(), delay.as_millis()))
            };
            // Its first frame comes again, and it plays as often as before.
            assert_eq!(next(&mut animation).as_ref(), all.first());
            animation.rewind();
            assert!(animation.canvas.is_none() && !animation.is_over());
            assert_eq!(std::iter::from_fn(|| next(&mut animation)).collect::<Vec<_>>(), all);
            assert!(animation.is_over());
            animation.rewind();
            assert!(animation.is_over());
            let last = animation.last().unwrap();
            assert_eq!(Some(last.full.data()), all.last().map(|(pixels, _)| &**pixels));
            assert!(animation.canvas.is_none() && animation.is_over() && next(&mut animation).is_none());
        }
    }

    #[test]
    fn frames_are_found_by_their_time() {
        use crate::frames::tests::{self as gifs, webp};
        let ms = Duration::from_millis;
        let colors = [RED, LIME, BLUE];
        let frames = colors.map(|color| (0, 3, color, DisposeOp::None, BlendOp::Source));
        let gif = [(gifs::RED, 7), (gifs::LIME, 0), (gifs::RED, 5)]
            .map(|(color, delay)| gif::Frame { delay, ..gifs::frame(&[color; 3], 3) });
        let gif = gifs::file([3, 1], &gif, Some(Repeat::Finite(2)));
        let webp = webp(&[(RED, 0), (LIME, 40), (BLUE, 70)], 3);
        for file in [file(&frames, 3, false), file(&frames, 3, true), gif, webp] {
            let all = show(&file, 3);
            let ends = all.iter().scan(0, |end, (_, delay)| {
                *end += *delay as u64;
                Some(*end)
            });
            let ends: Vec<u64> = ends.collect();
            let length = ends[2];
            assert_eq!(Animation::read(&file).unwrap().length, ms(length));
            // It plays three times. `drawn` frames were drawn when it is asked.
            for drawn in 0..5 {
                for index in 0..9 {
                    let mut animation = Animation::read(&file).unwrap();
                    assert_eq!((0..drawn).filter_map(|_| animation.step()).count(), drawn);
                    // Nobody asks for one from before.
                    let first = drawn.saturating_sub(1) / 3 * 3;
                    if index + first < drawn || index + first >= 9 {
                        continue;
                    }
                    let start = if index % 3 == 0 { 0 } else { ends[index % 3 - 1] };
                    let passed = length * (index / 3) as u64 + start + 1;
                    let target = animation.aim(ms(passed));
                    assert_eq!(target, ms(start + 1));
                    let mut count = 1;
                    while animation.step().unwrap().end <= target {
                        count += 1;
                    }
                    assert!(count <= 3);
                    let picture = animation.picture().unwrap();
                    assert_eq!(picture.full.data(), all[index % 3].0, "{drawn} {index}");
                    let left = std::iter::from_fn(|| animation.step()).count();
                    assert_eq!(left, 8 - first - index);
                }
            }
            let mut animation = Animation::read(&file).unwrap();
            animation.aim(ms(3 * length));
            assert!(animation.is_over());
        }
    }

    #[test]
    fn webp_files_move() {
        let file = crate::frames::tests::webp(&[(RED, 0), (LIME, 40)], 2);
        let frames = show(&file, 9);
        let expected = [(RED.repeat(2), 100), (LIME.repeat(2), 40)];
        assert_eq!(frames, [expected.clone(), expected].concat());
        assert_eq!(Bitmap::decode(&file).unwrap().full.data(), RED.repeat(2));
        assert!(Animation::read(&crate::frames::tests::webp(&[(RED, 0)], 0)).is_none());
    }
}
