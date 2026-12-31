use crate::profile::{self, Profile};
use crate::surface::Picture;
use crate::{density, frames, gamut, icon, partial};
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageReader, Limits, RgbaImage};
use spook_css::color_space::Space;
use spook_dom::Alive;
use std::borrow::Cow;
use std::io::Cursor;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use tiny_skia::{
    FilterQuality, IntSize, Paint, Pattern, Pixmap, PremultipliedColorU8, Rect, SpreadMode, Transform,
};

/// Some pages show an animation as one very wide picture of all its frames.
const MAX_SIDE: u32 = 65_535;
const MAX_BYTES: u64 = 256 * 1024 * 1024;
/// The most pixels of a scaled copy that is kept.
const MAX_SCALED: u64 = 4 * 1024 * 1024;

/// Pictures with more pixels than this are nearly always shown smaller.
const LARGE: u64 = 1024 * 1024;

/// How many pieces of a picture to keep. A border has nine.
const MAX_PIECES: usize = 18;

/// How many decoded pictures there are, for tools. Nothing may depend on it.
pub static PICTURES: AtomicUsize = AtomicUsize::new(0);

/// A decoded picture.
pub struct Bitmap {
    /// No other one has this, even after it is gone.
    pub(crate) id: u64,
    pub(crate) full: Arc<Pixmap>,
    /// The picture as it was in the file, if that is not sRGB. Canvases can have more colors than are shown.
    pub(crate) wide: Option<Picture>,
    /// Each half the size of the one before, for drawing the picture small.
    halves: OnceLock<Vec<Pixmap>>,
    scaled: Mutex<Scaled>,
    /// What turns it back to how the camera took it, and that picture.
    back: Orientation,
    /// How large it is where nothing else is said. Mostly that is as many pixels
    /// as it has.
    natural: [f32; 2],
    unturned: OnceLock<Arc<Self>>,
    /// Pieces that were cut out of it, as x, y, width and height.
    pieces: Mutex<Vec<([u32; 4], Arc<Self>)>>,
    _alive: Alive,
}

/// The size that a picture was drawn at last, and a copy of that size if a later
/// frame needed it as well. Scaling takes much longer than copying.
#[derive(Default)]
struct Scaled {
    size: [u32; 2],
    /// The first frame with this size. All of that frame is drawn alike.
    frame: u64,
    copy: Option<Arc<Pixmap>>,
}

/// Whether the width becomes the height.
fn swaps_sides(orientation: Orientation) -> bool {
    use Orientation::{Rotate90, Rotate90FlipH, Rotate270, Rotate270FlipH};
    matches!(orientation, Rotate90 | Rotate270 | Rotate90FlipH | Rotate270FlipH)
}

/// Has the alpha of each pixel in its colors.
pub fn premultiply(pixels: &mut [u8]) {
    for pixel in pixels.as_chunks_mut::<4>().0 {
        let alpha = u16::from(pixel[3]);
        if alpha < 255 {
            for channel in &mut pixel[..3] {
                *channel = ((u16::from(*channel) * alpha + 127) / 255) as u8;
            }
        }
    }
}

impl Bitmap {
    /// Whether a file starts as one of a kind that is common on the web.
    pub fn is_known(bytes: &[u8]) -> bool {
        let starts: [&[u8]; 2] = [b"\x89PNG\r\n\x1a\n", b"\xff\xd8\xff"];
        frames::is_gif(bytes) || frames::is_webp(bytes) || starts.iter().any(|start| bytes.starts_with(start))
    }

    /// Wait for the complete first chunk only for a PNG signature.
    pub fn header_ready(bytes: &[u8]) -> bool {
        bytes.len() >= 13 && (!bytes.starts_with(b"\x89PNG\r\n\x1a\n") || bytes.len() >= 33)
    }

    /// Validate the fixed-size IHDR without trusting chunk lengths or allocating pixels.
    pub fn png_size(bytes: &[u8]) -> Option<[u32; 2]> {
        let header = bytes.get(..33)?;
        if !header.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR")
            || crc32fast::hash(&header[12..29]).to_be_bytes() != header[29..33]
        {
            return None;
        }
        let depth = header[24];
        let valid = match header[25] {
            0 => matches!(depth, 1 | 2 | 4 | 8 | 16),
            2 | 4 | 6 => matches!(depth, 8 | 16),
            3 => matches!(depth, 1 | 2 | 4 | 8),
            _ => false,
        };
        if !valid || header[26] != 0 || header[27] != 0 || header[28] > 1 {
            return None;
        }
        let width = u32::from_be_bytes(header[16..20].try_into().ok()?);
        let height = u32::from_be_bytes(header[20..24].try_into().ok()?);
        // Allow for transparency and 16-bit samples before conversion to RGBA8.
        Self::bounded_size(width, height, if depth == 16 { 8 } else { 4 })
    }

    /// The GIF logical screen, without allocating pixels or reading a frame.
    pub fn gif_size(bytes: &[u8]) -> Option<[u32; 2]> {
        let header = bytes.get(..13)?;
        if !matches!(&header[..6], b"GIF87a" | b"GIF89a") {
            return None;
        }
        let [width, height] = [6, 8].map(|i| u32::from(u16::from_le_bytes([header[i], header[i + 1]])));
        Self::bounded_size(width, height, 4)
    }

    pub(crate) fn bounded_size(width: u32, height: u32, pixel_bytes: u64) -> Option<[u32; 2]> {
        ((1..=MAX_SIDE).contains(&width)
            && (1..=MAX_SIDE).contains(&height)
            && u64::from(width) * u64::from(height) * pixel_bytes <= MAX_BYTES)
            .then_some([width, height])
    }

    /// Decodes PNG, JPEG, GIF, WebP, BMP or ICO, going by the content. Of an
    /// animation, only the first frame is kept. Photos are turned the way that
    /// the camera says, and have the colors that their profile says.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if icon::is_icon(bytes) { icon::read(bytes) } else { Self::decode_as_is(bytes) }
    }

    /// The same, but this takes what icon files say about what is in them as it
    /// is.
    pub(crate) fn decode_as_is(bytes: &[u8]) -> Option<Self> {
        if frames::is_gif(bytes) {
            let picture = frames::still(&frames::with_colors(bytes), false)?;
            return Self::finish(picture.into(), Orientation::NoTransforms, None, None);
        }
        Self::read(bytes, false)
    }

    /// Decodes all but GIF and icon files. `is_partial` says whether pixels
    /// count that came before an error.
    fn read(bytes: &[u8], is_partial: bool) -> Option<Self> {
        let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
        let mut limits = Limits::default();
        limits.max_image_width = Some(MAX_SIDE);
        limits.max_image_height = Some(MAX_SIDE);
        limits.max_alloc = Some(MAX_BYTES);
        reader.limits(limits);
        let format = reader.format()?;
        let mut decoder = reader.into_decoder().ok()?;
        let metadata = decoder.exif_metadata().ok().flatten();
        let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
        let natural = metadata.and_then(|metadata| density::size(&metadata, decoder.dimensions().into()));
        let space = gamut::png_space(bytes);
        let profile = if space.is_none() { profile::find(bytes, format, &mut decoder) } else { None };
        let picture =
            if is_partial { partial::of_jpeg(decoder)? } else { DynamicImage::from_decoder(decoder).ok()? };
        let mut bitmap = Self::finish(picture, orientation, space, profile)?;
        if let Some([width, height]) = natural {
            // That is from before it was turned.
            bitmap.natural = if swaps_sides(orientation) { [height, width] } else { [width, height] };
        }
        Some(bitmap)
    }

    /// The same, but of a PNG, GIF, WebP or JPEG file that is cut off or damaged
    /// this has what comes before that, as pages show it.
    pub fn decode_partial(bytes: &[u8]) -> Option<Self> {
        Self::decode(bytes).or_else(|| {
            if frames::is_gif(bytes) {
                let picture = frames::still(&frames::with_colors(bytes), true)?;
                return Self::finish(picture.into(), Orientation::NoTransforms, None, None);
            }
            if frames::is_webp(bytes) {
                return match frames::mended_webp(bytes) {
                    Cow::Borrowed(_) => None,
                    Cow::Owned(mended) => Self::decode(&mended),
                };
            }
            if bytes.starts_with(b"\xff\xd8") {
                return Self::read(bytes, true);
            }
            Self::png_size(bytes)?;
            let (picture, profile) = partial::read(bytes, MAX_BYTES as usize)?;
            let space = gamut::png_space(bytes);
            let profile = profile.filter(|_| space.is_none());
            Self::finish(picture.into(), Orientation::NoTransforms, space, profile)
        })
    }

    /// Canvases can show what is in one of these spaces as it is. With a profile
    /// the colors only are what is shown.
    fn finish(
        mut picture: DynamicImage,
        orientation: Orientation,
        space: Option<Space>,
        profile: Option<Profile>,
    ) -> Option<Self> {
        picture.apply_orientation(orientation);
        let picture = picture.into_rgba8();
        let size = IntSize::from_wh(picture.width(), picture.height())?;
        let mut pixels = picture.into_raw();
        if let Some(profile) = profile {
            profile.convert(&mut pixels);
        }
        premultiply(&mut pixels);
        let back = match orientation {
            Orientation::Rotate90 => Orientation::Rotate270,
            Orientation::Rotate270 => Orientation::Rotate90,
            // The others undo themselves.
            other => other,
        };
        let mut bitmap = Self { back, ..Self::of(Pixmap::from_vec(pixels, size)?) };
        if let Some(space) = space.filter(|space| *space != Space::Srgb) {
            let wide = Picture::of(&bitmap).meant_in(space);
            bitmap.full = wide.in_space(Space::Srgb).pixels;
            bitmap.wide = Some(wide);
        }
        // Smaller copies come from the converted pixels.
        Some(bitmap.prepared())
    }

    /// The same as [`Self::of`], but it can be shown without any more work.
    pub(crate) fn ready(picture: Pixmap) -> Self {
        Self::of(picture).prepared()
    }

    fn prepared(self) -> Self {
        if u64::from(self.full.width()) * u64::from(self.full.height()) > LARGE {
            // The first frame that shows it would have to wait for this.
            self.level(0.5);
        }
        self
    }

    /// The reverse of [`Bitmap::pixels`]. There is nothing if the size is wrong.
    pub fn from_pixels(width: u32, height: u32, pixels: &[u8]) -> Option<Self> {
        let size = IntSize::from_wh(width, height).filter(|_| width.max(height) <= MAX_SIDE)?;
        let mut pixels = pixels.to_vec();
        premultiply(&mut pixels);
        Some(Self::ready(Pixmap::from_vec(pixels, size)?))
    }

    /// Whether another one looks the same.
    pub fn is_same(&self, other: &Self) -> bool {
        self.full.width() == other.full.width() && self.full.data() == other.full.data()
    }

    pub(crate) fn of(picture: Pixmap) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self {
            natural: [picture.width() as f32, picture.height() as f32],
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            full: picture.into(),
            wide: None,
            halves: OnceLock::new(),
            scaled: Mutex::default(),
            back: Orientation::NoTransforms,
            unturned: OnceLock::new(),
            pieces: Mutex::default(),
            _alive: Alive::new(&PICTURES),
        }
    }

    /// The picture as a PNG file, with nothing else in it.
    pub fn to_png(&self) -> Option<Vec<u8>> {
        self.full.encode_png().ok()
    }

    /// Whether that is another one.
    pub fn is_turned(&self) -> bool {
        self.back != Orientation::NoTransforms
    }

    /// The picture as the camera took it, without turning it the way that it
    /// says.
    pub fn unturned(self: &Arc<Self>) -> Arc<Self> {
        if !self.is_turned() {
            return self.clone();
        }
        let turned = || {
            let pixels = self.full.data().to_vec();
            let mut picture: DynamicImage =
                RgbaImage::from_raw(self.full.width(), self.full.height(), pixels)?.into();
            picture.apply_orientation(self.back);
            let size = IntSize::from_wh(picture.width(), picture.height())?;
            let mut unturned = Self::of(Pixmap::from_vec(picture.into_rgba8().into_raw(), size)?);
            let [width, height] = self.natural;
            unturned.natural = if swaps_sides(self.back) { [height, width] } else { [width, height] };
            Some(unturned.into())
        };
        self.unturned.get_or_init(|| turned().unwrap_or_else(|| self.clone())).clone()
    }

    /// The size, and the pixels as RGBA that is not multiplied by the alpha.
    pub fn pixels(&self) -> (u32, u32, Vec<u8>) {
        self.pixels_for(1.0)
    }

    /// The same, but with fewer pixels if that is enough to show the picture at
    /// this scale.
    pub fn pixels_for(&self, scale: f32) -> (u32, u32, Vec<u8>) {
        let color = |p: &PremultipliedColorU8| {
            let p = p.demultiply();
            [p.red(), p.green(), p.blue(), p.alpha()]
        };
        let level = self.level(scale);
        (level.width(), level.height(), level.pixels().iter().flat_map(color).collect())
    }

    /// How much memory it takes, with its smaller copies.
    pub fn bytes(&self) -> usize {
        let halves = self.halves.get().into_iter().flatten().map(|half| half.data().len());
        let scaled = self.scaled.lock().unwrap_or_else(PoisonError::into_inner);
        let scaled = scaled.copy.as_ref().map_or(0, |copy| copy.data().len());
        let unturned = self.unturned.get().filter(|other| !std::ptr::eq(&***other, self));
        let pieces = self.pieces.lock().unwrap_or_else(PoisonError::into_inner);
        let pieces: usize = pieces.iter().map(|(_, piece)| piece.bytes()).sum();
        let unturned = unturned.map_or(0, |other| other.bytes());
        let wide = self.wide.as_ref().map_or(0, |wide| wide.bytes().len());
        self.full.data().len() + wide + halves.sum::<usize>() + scaled + pieces + unturned
    }

    /// A piece of it, which does not blend with what is around that when it is
    /// drawn larger.
    pub fn piece(&self, area: [u32; 4]) -> Option<Arc<Self>> {
        let [x, y, width, height] = area;
        let is_inside =
            x.checked_add(width)? <= self.full.width() && y.checked_add(height)? <= self.full.height();
        if !is_inside {
            return None;
        }
        let mut pieces = self.pieces.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, piece)) = pieces.iter().find(|(known, _)| *known == area) {
            return Some(piece.clone());
        }
        let mut cut = Pixmap::new(width, height)?;
        let rows = self.full.pixels().chunks_exact(self.full.width() as usize).skip(y as usize);
        for (to, from) in cut.pixels_mut().chunks_exact_mut(width as usize).zip(rows) {
            to.copy_from_slice(&from[x as usize..(x + width) as usize]);
        }
        let piece = Arc::new(Self::of(cut));
        if pieces.len() >= MAX_PIECES {
            pieces.clear();
        }
        pieces.push((area, piece.clone()));
        Some(piece)
    }

    /// How large it is where nothing else is said, which the metadata of a photo
    /// can make another size than it has pixels.
    pub fn natural_size(&self) -> [f32; 2] {
        self.natural
    }

    pub fn width(&self) -> f32 {
        self.full.width() as f32
    }

    pub fn height(&self) -> f32 {
        self.full.height() as f32
    }

    /// The picture in exactly this size, if an earlier frame had it
    /// like that.
    pub(crate) fn scaled(&self, size: [u32; 2], frame: u64) -> Option<Arc<Pixmap>> {
        let [width, height] = size;
        if size == [self.full.width(), self.full.height()] {
            return Some(self.full.clone());
        }
        if u64::from(width) * u64::from(height) > MAX_SCALED {
            return None;
        }
        let mut scaled = self.scaled.lock().unwrap_or_else(PoisonError::into_inner);
        if scaled.size != size {
            *scaled = Scaled { size, frame, copy: None };
        }
        if scaled.frame == frame {
            return None;
        }
        if scaled.copy.is_none() {
            let [across, down] = [width as f32 / self.width(), height as f32 / self.height()];
            let from = self.level(across.max(down));
            let place = Transform::from_scale(
                width as f32 / from.width() as f32,
                height as f32 / from.height() as f32,
            );
            let shader = Pattern::new(from.as_ref(), SpreadMode::Pad, FilterQuality::Bilinear, 1.0, place);
            let paint = Paint { shader, anti_alias: false, ..Paint::default() };
            let mut picture = Pixmap::new(width, height)?;
            let whole = Rect::from_xywh(0.0, 0.0, width as f32, height as f32)?;
            picture.fill_rect(whole, &paint, Transform::identity(), None);
            scaled.copy = Some(picture.into());
        }
        scaled.copy.clone()
    }

    /// The smallest version that still has a pixel for each one drawn, when
    /// drawing at `scale` times the full size.
    pub(crate) fn level(&self, scale: f32) -> &Pixmap {
        if scale > 0.5 {
            return &self.full;
        }
        let halves = self.halves.get_or_init(|| {
            let mut levels = Vec::new();
            while let Some(next) = half(levels.last().unwrap_or(&self.full)) {
                levels.push(next);
            }
            levels
        });
        let wanted = (1.0 / scale.max(1e-4)).log2() as usize;
        halves.get(wanted.min(halves.len()).wrapping_sub(1)).unwrap_or(&self.full)
    }
}

fn half(picture: &Pixmap) -> Option<Pixmap> {
    let (width, height) = (picture.width(), picture.height());
    if width < 2 || height < 2 {
        return None;
    }
    let mut out = Pixmap::new(width / 2, height / 2)?;
    let (row, own) = (width as usize * 4, width as usize / 2 * 4);
    let pairs = picture.data().chunks_exact(row * 2);
    for (out, pair) in out.data_mut().chunks_exact_mut(own).zip(pairs) {
        let (upper, lower) = pair.split_at(row);
        let blocks = upper.as_chunks::<8>().0.iter().zip(lower.as_chunks::<8>().0);
        for (out, (upper, lower)) in out.as_chunks_mut::<4>().0.iter_mut().zip(blocks) {
            // Colors are never more than their alpha, and neither are their means.
            *out = std::array::from_fn(|channel| {
                let sum = [upper[channel], upper[channel + 4], lower[channel], lower[channel + 4]];
                (sum.into_iter().map(u16::from).sum::<u16>() / 4) as u8
            });
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::density::tests::metadata;

    #[test]
    fn png_dimensions_require_the_whole_valid_ihdr() {
        let mut header = [0u8; 33];
        header[..16].copy_from_slice(b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR");
        header[16..20].copy_from_slice(&40u32.to_be_bytes());
        header[20..24].copy_from_slice(&20u32.to_be_bytes());
        header[24..26].copy_from_slice(&[8, 6]);
        let seal = |bytes: &mut [u8; 33]| {
            let crc = crc32fast::hash(&bytes[12..29]);
            bytes[29..].copy_from_slice(&crc.to_be_bytes());
        };
        seal(&mut header);
        for n in 0..33 {
            assert!(!Bitmap::header_ready(&header[..n]));
            assert_eq!(Bitmap::png_size(&header[..n]), None);
        }
        assert!(Bitmap::header_ready(&header));
        assert_eq!(Bitmap::png_size(&header), Some([40, 20]));
        let mut corrupt = header;
        corrupt[32] ^= 1;
        assert_eq!(Bitmap::png_size(&corrupt), None);
        for (index, value) in
            [(0, 0), (11, 14), (12, b'X'), (19, 0), (23, 0), (24, 4), (25, 1), (26, 1), (27, 1), (28, 2)]
        {
            let mut invalid = header;
            invalid[index] = value;
            seal(&mut invalid);
            assert_eq!(Bitmap::png_size(&invalid), None, "byte {index}");
        }
        for (width, height, depth) in
            [(MAX_SIDE + 1, 1u32, 8), (u32::MAX, u32::MAX, 16), (8192, 8193, 8), (8192, 4097, 16)]
        {
            header[16..20].copy_from_slice(&width.to_be_bytes());
            header[20..24].copy_from_slice(&height.to_be_bytes());
            header[24] = depth;
            seal(&mut header);
            assert_eq!(Bitmap::png_size(&header), None);
        }
    }

    #[test]
    fn gif_logical_screen_is_bounded_before_decode() {
        let mut header = *b"GIF89a\x28\0\x14\0\0\0\0";
        assert_eq!(Bitmap::gif_size(&header[..12]), None);
        assert_eq!(Bitmap::gif_size(&header), Some([40, 20]));
        header[6] = 0;
        assert_eq!(Bitmap::gif_size(&header), None);
        header[6..10].fill(255);
        assert_eq!(Bitmap::gif_size(&header), None);
        header[6..10].copy_from_slice(&[0, 32, 0, 32]);
        assert_eq!(Bitmap::gif_size(&header), Some([8192, 8192]));
        header[0] = b'X';
        assert_eq!(Bitmap::gif_size(&header), None);
    }

    /// How it was done one pixel after the other.
    fn slow_half(picture: &Pixmap) -> Option<Pixmap> {
        let (width, height) = (picture.width(), picture.height());
        if width < 2 || height < 2 {
            return None;
        }
        let mut out = Pixmap::new(width / 2, height / 2)?;
        let row = out.width() as usize;
        for (index, pixel) in out.pixels_mut().iter_mut().enumerate() {
            let (x, y) = ((index % row) as u32 * 2, (index / row) as u32 * 2);
            let block = [(x, y), (x + 1, y), (x, y + 1), (x + 1, y + 1)].map(|(x, y)| picture.pixel(x, y));
            let mean = |channel: fn(PremultipliedColorU8) -> u8| {
                (block.iter().flatten().map(|p| u16::from(channel(*p))).sum::<u16>() / 4) as u8
            };
            let alpha = mean(PremultipliedColorU8::alpha);
            let color = [PremultipliedColorU8::red, PremultipliedColorU8::green, PremultipliedColorU8::blue];
            let [red, green, blue] = color.map(mean);
            *pixel = PremultipliedColorU8::from_rgba(red, green, blue, alpha).unwrap_or(*pixel);
        }
        Some(out)
    }

    #[test]
    fn halves_have_the_mean_of_four_pixels() {
        for (width, height) in [(2, 2), (3, 5), (64, 7), (201, 90)] {
            let mut picture = Pixmap::new(width, height).unwrap();
            for (index, pixel) in picture.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let noise = (index as u32).wrapping_mul(2_654_435_761);
                let alpha = (noise >> 24) as u8;
                *pixel = [noise as u8, (noise >> 8) as u8, (noise >> 16) as u8, 255].map(|c| c.min(alpha));
            }
            assert_eq!(half(&picture).unwrap().data(), slow_half(&picture).unwrap().data());
        }
        let picture = Pixmap::new(3000, 2000).unwrap();
        let time = |half: fn(&Pixmap) -> Option<Pixmap>| {
            let start = std::time::Instant::now();
            assert!(half(&picture).is_some());
            start.elapsed()
        };
        println!("{:?} instead of {:?}", time(half), time(slow_half));
    }
    use image::{ExtendedColorType, codecs::jpeg::JpegEncoder};

    /// A PNG file with samples of 8 bits that ends after these bytes of rows,
    /// each of which starts with a zero.
    fn cut_off(size: [u32; 2], color: u8, is_interlaced: bool, rows: &[u8]) -> Vec<u8> {
        let mut head = b"IHDR".to_vec();
        size.iter().for_each(|side| head.extend(side.to_be_bytes()));
        head.extend([8, color, 0, 0, u8::from(is_interlaced)]);
        let sum = crc32fast::hash(&head);
        // All of it would be longer than what is here.
        let data = [&b"IDAT\x78\x01\x01\xe8\x03\x17\xfc"[..], rows].concat();
        let start = b"\x89PNG\r\n\x1a\n\0\0\0\x0d";
        [&start[..], &head, &sum.to_be_bytes(), &1007u32.to_be_bytes(), &data].concat()
    }

    #[test]
    fn png_files_show_the_rows_before_they_end() {
        let pixels = |file: &[u8]| {
            assert!(Bitmap::decode(file).is_none());
            Bitmap::decode_partial(file).map(|bitmap| bitmap.pixels().2)
        };
        let gray = |value| [value, value, value, 255];
        // The third row is not complete.
        let file = cut_off([2, 4], 0, false, &[0, 10, 20, 0, 30, 40, 0, 50]);
        let expected = [gray(10), gray(20), gray(30), gray(40), [0; 4], [0; 4], [0; 4], [0; 4]].concat();
        assert_eq!(pixels(&file), Some(expected));
        assert_eq!(pixels(&cut_off([2, 4], 0, false, &[0, 10])), None);
        assert_eq!(pixels(&cut_off([2, 4], 0, false, &[])), None);
        // After two passes of an interlaced one, one color is for four columns.
        let row = [[gray(100); 4], [gray(200); 4]].concat().concat();
        assert_eq!(pixels(&cut_off([8, 8], 0, true, &[0, 100, 0, 200])), Some(row.repeat(8)));
        // Its first pass has a row for every eight.
        let both = [[9, 9, 9, 255].repeat(8), vec![0; 32]].concat();
        assert_eq!(pixels(&cut_off([1, 16], 2, true, &[0, 9, 9, 9])), Some(both));
    }

    #[test]
    fn png_files_show_what_has_a_wrong_checksum() {
        let mut picture = Pixmap::new(5, 3).unwrap();
        picture.fill(tiny_skia::Color::from_rgba8(1, 2, 3, 255));
        let mut file = picture.encode_png().unwrap();
        let end = file.len() - 12;
        file[end - 1] ^= 1;
        assert!(Bitmap::decode(&file).is_none());
        assert_eq!(Bitmap::decode_partial(&file).unwrap().full.data(), picture.data());
        // That of the size has to be right.
        file[29] ^= 1;
        assert!(Bitmap::decode_partial(&file).is_none());
    }

    #[test]
    fn png_files_can_say_their_color_space() {
        use crate::Surface;
        use spook_css::Color;

        let mut surface = Surface::new(2, 1);
        surface.fill_pixels([0, 0, 2, 1], Color { r: 187, g: 0, b: 0, a: 255 });
        // Files of sRGB have nothing more in them.
        let plain = surface.to_png().unwrap();
        assert_eq!(plain, surface.picture().unwrap().pixels.encode_png().unwrap());
        let bitmap = Bitmap::decode(&plain).unwrap();
        assert!(bitmap.wide.is_none());
        assert_eq!(bitmap.pixels().2[..4], [187, 0, 0, 255]);
        for space in [Space::SrgbLinear, Space::DisplayP3, Space::DisplayP3Linear] {
            surface.set_space(space);
            let file = surface.to_png().unwrap();
            let bitmap = Bitmap::decode(&file).unwrap();
            // It is shown as sRGB, but canvases get what was in the file.
            let shown = surface.pixels().unwrap();
            assert_eq!(bitmap.full.data(), shown.data(), "{space:?}");
            let picture = Picture::of(&bitmap);
            assert_eq!((picture.space(), picture.bytes()), (space, &[187, 0, 0, 255, 187, 0, 0, 255][..]));
        }
        surface.set_space(Space::DisplayP3);
        let mut file = surface.to_png().unwrap();
        let red = Bitmap::decode(&file).unwrap().pixels().2[0];
        assert!(red.abs_diff(205) <= 1, "{red}");
        // Files that end early, and a space that nobody knows.
        assert_eq!(gamut::png_space(&file[..45]), Some(Space::DisplayP3));
        for end in 0..45 {
            assert_eq!(gamut::png_space(&file[..end]), None);
        }
        file[33 + 8] = 200;
        assert_eq!(gamut::png_space(&file), None);
    }

    #[test]
    fn large_pictures_come_with_their_halves() {
        for (side, is_ready) in [(1000, false), (1100, true)] {
            let bitmap = Bitmap::decode(&Pixmap::new(side, side).unwrap().encode_png().unwrap()).unwrap();
            assert_eq!(bitmap.halves.get().is_some(), is_ready);
        }
    }

    #[test]
    fn photos_are_turned_the_way_the_camera_says() {
        let mut file = Vec::new();
        let mut encoder = JpegEncoder::new_with_quality(&mut file, 100);
        encoder.encode(&[200; 32 * 16], 32, 16, ExtendedColorType::L8).unwrap();
        let sizes = |bytes: &[u8]| Bitmap::decode(bytes).map(|bitmap| (bitmap.width(), bitmap.height()));
        assert_eq!(sizes(&file), Some((32.0, 16.0)));
        // A list with one entry: the orientation, as one short number.
        let list = b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
        let head = [&[0xff, 0xe1, 0, list.len() as u8 + 2], &list[..]].concat();
        file.splice(2..2, head);
        assert_eq!(sizes(&file), Some((16.0, 32.0)));
    }

    #[test]
    fn photos_that_end_early_show_what_there_is() {
        let mut file = Vec::new();
        let mut encoder = JpegEncoder::new_with_quality(&mut file, 100);
        let pixels: Vec<u8> = (0..64u32 * 256).map(|n| 100 + (n * n / 7 % 90) as u8).collect();
        encoder.encode(&pixels, 64, 256, ExtendedColorType::L8).unwrap();
        let all = Bitmap::decode_partial(&file).unwrap().pixels();
        let some = Bitmap::decode_partial(&file[..file.len() / 2]).unwrap().pixels();
        assert_eq!((some.0, some.1), (64, 256));
        assert_eq!(some.2[..64 * 4 * 64], all.2[..64 * 4 * 64]);
        // Without any pixels there is nothing to show.
        assert!(Bitmap::decode_partial(&file[..40]).is_none());
    }

    #[test]
    fn photos_are_as_large_as_their_resolution_says() {
        let mut file = Vec::new();
        let mut encoder = JpegEncoder::new_with_quality(&mut file, 100);
        encoder.encode(&[200; 32 * 16], 32, 16, ExtendedColorType::L8).unwrap();
        let photo = |turned: u8, size: [u16; 2]| {
            let resolution = [[144, 1], [36, 1]];
            let list = [b"Exif\0\0".to_vec(), metadata(resolution, 2, size, turned)].concat();
            let mut file = file.clone();
            file.splice(2..2, [&[0xff, 0xe1, 0, list.len() as u8 + 2], &list[..]].concat());
            Arc::new(Bitmap::decode(&file).unwrap())
        };
        let sizes = |photo: Arc<Bitmap>| ([photo.width(), photo.height()], photo.natural_size());
        assert_eq!(sizes(photo(1, [16, 32])), ([32.0, 16.0], [16.0, 32.0]));
        assert_eq!(sizes(photo(6, [16, 32])), ([16.0, 32.0], [32.0, 16.0]));
        assert_eq!(sizes(photo(6, [16, 32]).unturned()), ([32.0, 16.0], [16.0, 32.0]));
        // This is of another size.
        assert_eq!(sizes(photo(1, [16, 30])), ([32.0, 16.0], [32.0, 16.0]));
    }
}
