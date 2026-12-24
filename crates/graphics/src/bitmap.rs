use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageReader, Limits, RgbaImage};
use std::io::Cursor;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tiny_skia::{
    FilterQuality, IntSize, Paint, Pattern, Pixmap, PremultipliedColorU8, Rect, SpreadMode, Transform,
};

/// Some pages show an animation as one very wide picture of all its frames.
const MAX_SIDE: u32 = 65_535;
const MAX_BYTES: u64 = 256 * 1024 * 1024;
/// The most pixels of a scaled copy that is kept.
const MAX_SCALED: u64 = 4 * 1024 * 1024;

/// A picture. If its file is known, the pixels can be let go while nobody looks
/// at it, see [`Self::forget`].
pub struct Bitmap {
    size: [u32; 2],
    file: Option<Vec<u8>>,
    pixels: Mutex<Pixels>,
    /// What turns it back to how the camera took it.
    back: Orientation,
}

#[derive(Default)]
struct Pixels {
    full: Option<Arc<Pixmap>>,
    /// Each half the size of the one before, for drawing the picture small.
    halves: Option<Vec<Arc<Pixmap>>>,
    scaled: Scaled,
    unturned: Option<Arc<Bitmap>>,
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

impl Bitmap {
    /// Decodes PNG, JPEG, GIF, WebP, BMP or ICO, going by the content. Of an
    /// animation, only the first frame is kept. Photos are turned the way that
    /// the camera says.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let (picture, back) = decode(bytes)?;
        Some(Self { back, ..Self::of(picture) })
    }

    /// The same, but keeps the file to decode it again later.
    pub fn from_file(file: Vec<u8>) -> Option<Self> {
        let bitmap = Self::decode(&file)?;
        Some(Self { file: Some(file), ..bitmap })
    }

    pub(crate) fn of(picture: Pixmap) -> Self {
        Self {
            size: [picture.width(), picture.height()],
            file: None,
            pixels: Mutex::new(Pixels { full: Some(picture.into()), ..Pixels::default() }),
            back: Orientation::NoTransforms,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Pixels> {
        self.pixels.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Lets go of the pixels until something needs them again. What the last
    /// frame showed can stay, as decoding takes longer than drawing.
    pub fn forget(&self, keeps_drawn: bool) {
        if self.file.is_none() {
            return;
        }
        let mut pixels = self.lock();
        (pixels.halves, pixels.unturned) = (None, None);
        if !keeps_drawn {
            pixels.scaled = Scaled::default();
        }
        if pixels.scaled.size != self.size {
            pixels.full = None;
        }
    }

    pub(crate) fn full(&self) -> Arc<Pixmap> {
        self.full_of(&mut self.lock())
    }

    fn full_of(&self, pixels: &mut Pixels) -> Arc<Pixmap> {
        let again = || {
            let known = self.file.as_ref().and_then(|file| decode(file)).map(|(picture, _)| picture);
            let [width, height] = self.size;
            // It could be decoded before.
            known.or_else(|| Pixmap::new(width, height)).expect("this size was fine before").into()
        };
        pixels.full.get_or_insert_with(again).clone()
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
        let mut pixels = self.lock();
        if let Some(known) = &pixels.unturned {
            return known.clone();
        }
        let full = self.full_of(&mut pixels);
        let turned = || {
            let mut picture: DynamicImage =
                RgbaImage::from_raw(full.width(), full.height(), full.data().to_vec())?.into();
            picture.apply_orientation(self.back);
            let size = IntSize::from_wh(picture.width(), picture.height())?;
            Some(Self::of(Pixmap::from_vec(picture.into_rgba8().into_raw(), size)?).into())
        };
        let turned: Option<Arc<Self>> = turned();
        pixels.unturned.clone_from(&turned);
        turned.unwrap_or_else(|| self.clone())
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

    /// How much memory it takes now, with its file and its smaller copies.
    pub fn bytes(&self) -> usize {
        let pixels = self.lock();
        let halves = pixels.halves.iter().flatten();
        let all = halves.chain(&pixels.full).chain(&pixels.scaled.copy).map(|picture| picture.data().len());
        let unturned = pixels.unturned.as_ref().map_or(0, |other| other.bytes());
        all.sum::<usize>() + unturned + self.file.as_ref().map_or(0, Vec::len)
    }

    pub fn width(&self) -> f32 {
        self.size[0] as f32
    }

    pub fn height(&self) -> f32 {
        self.size[1] as f32
    }

    /// The picture in exactly this size, if an earlier frame had it
    /// like that.
    pub(crate) fn scaled(&self, size: [u32; 2], frame: u64) -> Option<Arc<Pixmap>> {
        let [width, height] = size;
        let mut pixels = self.lock();
        if size != self.size && u64::from(width) * u64::from(height) > MAX_SCALED {
            return None;
        }
        if pixels.scaled.size != size {
            pixels.scaled = Scaled { size, frame, copy: None };
        }
        if size == self.size {
            return Some(self.full_of(&mut pixels));
        }
        if pixels.scaled.frame == frame {
            return None;
        }
        if pixels.scaled.copy.is_none() {
            let [across, down] = [width as f32 / self.width(), height as f32 / self.height()];
            let from = self.level_of(&mut pixels, across.max(down));
            let place = Transform::from_scale(
                width as f32 / from.width() as f32,
                height as f32 / from.height() as f32,
            );
            let shader = Pattern::new((*from).as_ref(), SpreadMode::Pad, FilterQuality::Bilinear, 1.0, place);
            let paint = Paint { shader, anti_alias: false, ..Paint::default() };
            let mut picture = Pixmap::new(width, height)?;
            let whole = Rect::from_xywh(0.0, 0.0, width as f32, height as f32)?;
            picture.fill_rect(whole, &paint, Transform::identity(), None);
            pixels.scaled.copy = Some(picture.into());
        }
        pixels.scaled.copy.clone()
    }

    /// The smallest version that still has a pixel for each one drawn, when
    /// drawing at `scale` times the full size.
    pub(crate) fn level(&self, scale: f32) -> Arc<Pixmap> {
        self.level_of(&mut self.lock(), scale)
    }

    fn level_of(&self, pixels: &mut Pixels, scale: f32) -> Arc<Pixmap> {
        if scale > 0.5 {
            return self.full_of(pixels);
        }
        if pixels.halves.is_none() {
            let full = self.full_of(pixels);
            let mut levels: Vec<Arc<Pixmap>> = Vec::new();
            while let Some(next) = half(levels.last().unwrap_or(&full)) {
                levels.push(next.into());
            }
            pixels.halves = Some(levels);
        }
        let halves = pixels.halves.as_deref().unwrap_or_default();
        let wanted = (1.0 / scale.max(1e-4)).log2() as usize;
        let found = halves.get(wanted.min(halves.len()).wrapping_sub(1)).cloned();
        found.unwrap_or_else(|| self.full_of(pixels))
    }
}

/// The pixels, and what turns them back to how the camera took them.
fn decode(bytes: &[u8]) -> Option<(Pixmap, Orientation)> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_BYTES);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut picture = DynamicImage::from_decoder(decoder).ok()?;
    picture.apply_orientation(orientation);
    let picture = picture.into_rgba8();
    let size = IntSize::from_wh(picture.width(), picture.height())?;
    let mut pixels = picture.into_raw();
    for pixel in pixels.as_chunks_mut::<4>().0 {
        let alpha = u16::from(pixel[3]);
        if alpha < 255 {
            for channel in &mut pixel[..3] {
                *channel = ((u16::from(*channel) * alpha + 127) / 255) as u8;
            }
        }
    }
    let back = match orientation {
        Orientation::Rotate90 => Orientation::Rotate270,
        Orientation::Rotate270 => Orientation::Rotate90,
        // The others undo themselves.
        other => other,
    };
    Some((Pixmap::from_vec(pixels, size)?, back))
}

fn half(picture: &Pixmap) -> Option<Pixmap> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ExtendedColorType, codecs::jpeg::JpegEncoder};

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
    fn pixels_come_back_from_the_file() {
        let mut picture = Pixmap::new(64, 32).unwrap();
        picture.fill(tiny_skia::Color::from_rgba8(200, 100, 50, 255));
        let file = picture.encode_png().unwrap();
        let bitmap = Bitmap::from_file(file.clone()).unwrap();
        let before = bitmap.pixels();
        bitmap.level(0.1);
        for frame in 0..2 {
            bitmap.scaled([16, 8], frame);
        }
        let all = bitmap.bytes();
        bitmap.forget(true);
        assert_eq!(bitmap.bytes(), file.len() + 16 * 8 * 4);
        // What was drawn last needs no decoding.
        assert!(bitmap.scaled([16, 8], 3).is_some());
        assert_eq!(bitmap.bytes(), file.len() + 16 * 8 * 4);
        bitmap.forget(false);
        assert_eq!((bitmap.bytes(), bitmap.width(), bitmap.height()), (file.len(), 64.0, 32.0));
        assert_eq!(bitmap.pixels(), before);
        assert!(bitmap.bytes() < all);
        // Others cannot come back, so they stay.
        let bitmap = Bitmap::of(picture);
        bitmap.forget(false);
        assert_eq!(bitmap.pixels(), before);
    }
}
