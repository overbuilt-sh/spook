use crate::Tiling;
use crate::canvas::align;
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageReader, Limits};
use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};
use tiny_skia::{
    FilterQuality, IntSize, Paint, Pattern, Pixmap, PremultipliedColorU8, Rect, SpreadMode, Transform,
};

const MAX_SIDE: u32 = 16_384;
const MAX_BYTES: u64 = 256 * 1024 * 1024;
/// The most pixels of a scaled copy that is kept.
const MAX_SCALED: u64 = 4 * 1024 * 1024;

/// How much all decoded pictures may take before those go that were not drawn
/// for the longest time.
const BUDGET: usize = 128 << 20;
/// How long the original of a picture stays that is drawn smaller.
const SHORT: Duration = Duration::from_secs(2);
/// How long pictures stay that nothing shows.
const LONG: Duration = Duration::from_secs(60);

/// A decoded picture. It can forget its pixels, and decode them again.
pub struct Bitmap {
    size: [u32; 2],
    stored: Arc<Stored>,
}

struct Stored {
    /// What it was read from. Those without it never forget.
    source: Option<Box<[u8]>>,
    pixels: Mutex<Pixels>,
}

struct Pixels {
    full: Option<Arc<Pixmap>>,
    /// Each half the size of the one before, for drawing the picture small.
    halves: Vec<Arc<Pixmap>>,
    scaled: Scaled,
    /// When anything of it was drawn last, and when its original was.
    used: Instant,
    full_used: Instant,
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

/// All pictures that can forget their pixels.
static KNOWN: Mutex<Vec<Weak<Stored>>> = Mutex::new(Vec::new());

/// Whether there are some that [`forget_pictures`] has not seen.
static IS_NEW: AtomicBool = AtomicBool::new(false);

/// Whether pictures were decoded since this was last asked.
pub fn has_new_pictures() -> bool {
    IS_NEW.swap(false, Ordering::Relaxed)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn decode(bytes: &[u8]) -> Option<Pixmap> {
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
    Pixmap::from_vec(pixels, size)
}

/// What drawing a picture takes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Need {
    Original,
    /// A copy of this size.
    Copy([u32; 2]),
}

impl Need {
    /// For a picture that is not in view yet.
    pub fn new(bitmap: &Bitmap, tiling: &Tiling, transform: Transform) -> Self {
        let Some([left, top, right, bottom]) = align(transform, tiling.tile) else { return Self::Original };
        let size = [right - left, bottom - top];
        let is_kept = size.iter().all(|side| *side >= 1.0) && size[0] * size[1] <= MAX_SCALED as f32;
        let size = size.map(|side| side as u32);
        if is_kept && size != bitmap.size && tiling.gap == [0.0; 2] {
            Self::Copy(size)
        } else {
            Self::Original
        }
    }
}

impl Bitmap {
    /// Decodes PNG, JPEG, GIF, WebP, BMP or ICO, going by the content. Of an
    /// animation, only the first frame is kept. Photos are turned the way that
    /// the camera says.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let bitmap = Self::new(decode(bytes)?, Some(bytes.into()));
        lock(&KNOWN).push(Arc::downgrade(&bitmap.stored));
        IS_NEW.store(true, Ordering::Relaxed);
        Some(bitmap)
    }

    pub(crate) fn of(picture: Pixmap) -> Self {
        Self::new(picture, None)
    }

    fn new(picture: Pixmap, source: Option<Box<[u8]>>) -> Self {
        let now = Instant::now();
        let size = [picture.width(), picture.height()];
        let (full, halves) = (Some(picture.into()), Vec::new());
        let pixels = Pixels { full, halves, scaled: Scaled::default(), used: now, full_used: now };
        Self { size, stored: Arc::new(Stored { source, pixels: pixels.into() }) }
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

    pub fn width(&self) -> f32 {
        self.size[0] as f32
    }

    pub fn height(&self) -> f32 {
        self.size[1] as f32
    }

    /// Makes what drawing this takes, so that it does not have to wait for it.
    pub(crate) fn prepare(&self, need: Need) {
        let Some(source) = &self.stored.source else { return };
        let mut pixels = lock(&self.stored.pixels);
        if let Need::Copy(size) = need {
            if pixels.scaled.size == size && pixels.scaled.copy.is_some() {
                return;
            }
            // Where it is drawn in several sizes, the last one counts.
            if pixels.scaled.copy.is_none() && pixels.scaled.size != size {
                pixels.scaled = Scaled { size, frame: 0, copy: None };
            }
        }
        if pixels.full.is_none() {
            // Others can draw what there is in the meantime.
            drop(pixels);
            let Some(full) = decode(source) else { return };
            pixels = lock(&self.stored.pixels);
            pixels.full.get_or_insert_with(|| full.into());
            (pixels.used, pixels.full_used) = (Instant::now(), Instant::now());
        }
        match need {
            Need::Copy(size) if pixels.scaled.size == size => _ = self.stored.copy(&mut pixels),
            Need::Copy(_) | Need::Original => {}
        }
    }

    pub(crate) fn full(&self) -> Arc<Pixmap> {
        self.stored.full(&mut lock(&self.stored.pixels))
    }

    /// The picture in exactly this size, if an earlier frame had it
    /// like that.
    pub(crate) fn scaled(&self, size: [u32; 2], frame: u64) -> Option<Arc<Pixmap>> {
        let [width, height] = size;
        if size == self.size {
            return Some(self.full());
        }
        if u64::from(width) * u64::from(height) > MAX_SCALED {
            return None;
        }
        let mut pixels = lock(&self.stored.pixels);
        if pixels.scaled.size != size {
            pixels.scaled = Scaled { size, frame, copy: None };
        }
        if pixels.scaled.frame == frame {
            return None;
        }
        pixels.used = Instant::now();
        self.stored.copy(&mut pixels)
    }

    /// The smallest version that still has a pixel for each one drawn, when
    /// drawing at `scale` times the full size.
    pub(crate) fn level(&self, scale: f32) -> Arc<Pixmap> {
        self.stored.level(&mut lock(&self.stored.pixels), scale)
    }
}

impl Stored {
    fn full(&self, pixels: &mut Pixels) -> Arc<Pixmap> {
        (pixels.used, pixels.full_used) = (Instant::now(), Instant::now());
        if let Some(full) = &pixels.full {
            return full.clone();
        }
        // It could be decoded before, so it can be again.
        let again = self.source.as_ref().and_then(|source| decode(source));
        let full = Arc::new(again.or_else(|| Pixmap::new(1, 1)).expect("one pixel is not too large"));
        pixels.full = Some(full.clone());
        full
    }

    fn level(&self, pixels: &mut Pixels, scale: f32) -> Arc<Pixmap> {
        let full = self.full(pixels);
        if scale > 0.5 {
            return full;
        }
        if pixels.halves.is_empty() {
            let mut last = full.clone();
            while let Some(next) = half(&last) {
                last = next.into();
                pixels.halves.push(last.clone());
            }
        }
        let wanted = (1.0 / scale.max(1e-4)).log2() as usize;
        pixels.halves.get(wanted.min(pixels.halves.len()).wrapping_sub(1)).cloned().unwrap_or(full)
    }

    /// The picture in the size that it was drawn at last.
    fn copy(&self, pixels: &mut Pixels) -> Option<Arc<Pixmap>> {
        if pixels.scaled.copy.is_none() {
            let [width, height] = pixels.scaled.size;
            let mut picture = Pixmap::new(width, height)?;
            let full = self.full(pixels);
            let [across, down] = [width as f32 / full.width() as f32, height as f32 / full.height() as f32];
            let from = self.level(pixels, across.max(down));
            let place = Transform::from_scale(
                width as f32 / from.width() as f32,
                height as f32 / from.height() as f32,
            );
            let shader = Pattern::new((*from).as_ref(), SpreadMode::Pad, FilterQuality::Bilinear, 1.0, place);
            let paint = Paint { shader, anti_alias: false, ..Paint::default() };
            let whole = Rect::from_xywh(0.0, 0.0, width as f32, height as f32)?;
            picture.fill_rect(whole, &paint, Transform::identity(), None);
            pixels.scaled.copy = Some(picture.into());
        }
        pixels.scaled.copy.clone()
    }
}

impl Pixels {
    fn bytes(&self) -> usize {
        let all = self.full.iter().chain(&self.halves).chain(&self.scaled.copy);
        all.map(|picture| picture.data().len()).sum()
    }

    fn forget_original(&mut self) {
        (self.full, self.halves) = (None, Vec::new());
    }

    fn forget(&mut self) {
        self.forget_original();
        self.scaled.copy = None;
    }
}

/// Forgets pixels that nothing needs at the moment, going by which pictures are
/// shown somewhere, and what those need that are near. Returns whether there will
/// be more to do later, even if nothing happens.
pub fn forget_pictures(shown: &[Arc<Bitmap>], near: &[(Arc<Bitmap>, Need)]) -> bool {
    let known: Vec<Arc<Stored>> = {
        let mut known = lock(&KNOWN);
        known.retain(|stored| stored.strong_count() > 0);
        known.iter().filter_map(Weak::upgrade).collect()
    };
    forget(&known, shown, near, Instant::now(), BUDGET)
}

fn forget(
    known: &[Arc<Stored>],
    shown: &[Arc<Bitmap>],
    near: &[(Arc<Bitmap>, Need)],
    now: Instant,
    budget: usize,
) -> bool {
    let shown: HashSet<_> = shown.iter().map(|bitmap| Arc::as_ptr(&bitmap.stored)).collect();
    let mut needs = HashMap::<_, Vec<Need>>::new();
    for (bitmap, need) in near {
        needs.entry(Arc::as_ptr(&bitmap.stored)).or_default().push(*need);
    }
    let (mut total, mut goes_on) = (0, false);
    let mut left = Vec::new();
    for stored in known {
        // Whoever draws it now needs it.
        let Ok(mut pixels) = stored.pixels.try_lock() else {
            goes_on = true;
            continue;
        };
        if pixels.bytes() == 0 {
            continue;
        }
        let idle = now.saturating_duration_since(pixels.used);
        let is_shown = shown.contains(&Arc::as_ptr(stored));
        if idle >= LONG && !is_shown {
            pixels.forget();
            continue;
        }
        let needs = needs.get(&Arc::as_ptr(stored));
        let copy = Need::Copy(pixels.scaled.size);
        let is_enough = needs.is_none_or(|needs| needs.iter().all(|need| *need == copy));
        if pixels.scaled.size != [0; 2] && pixels.full.is_some() && is_enough {
            if now.saturating_duration_since(pixels.full_used) < SHORT {
                goes_on = true;
            } else if stored.copy(&mut pixels).is_some() {
                pixels.forget_original();
            }
        }
        goes_on |= !is_shown;
        total += pixels.bytes();
        if needs.is_none() {
            left.push((pixels.used, pixels.bytes(), stored));
        }
    }
    left.sort_by_key(|(used, ..)| *used);
    for (used, bytes, stored) in left {
        if total <= budget || now.saturating_duration_since(used) < SHORT {
            goes_on |= total > budget;
            break;
        }
        lock(&stored.pixels).forget();
        total -= bytes;
    }
    goes_on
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
pub mod tests {
    use super::*;
    use image::{ExtendedColorType, codecs::jpeg::JpegEncoder};

    /// A picture of this size as a file.
    pub fn picture(side: u32) -> Bitmap {
        let mut file = Cursor::new(Vec::new());
        let pixels = image::RgbaImage::from_fn(side, side, |x, y| {
            image::Rgba([(x * 7) as u8, (y * 5) as u8, 90, 255])
        });
        pixels.write_to(&mut file, image::ImageFormat::Png).unwrap();
        let file = file.into_inner();
        Bitmap::new(decode(&file).unwrap(), Some(file.into()))
    }

    fn bytes(bitmap: &Bitmap) -> usize {
        lock(&bitmap.stored.pixels).bytes()
    }

    fn forget_after(
        known: &[&Arc<Bitmap>],
        shown: &[&Arc<Bitmap>],
        near: &[(&Arc<Bitmap>, Need)],
        time: Duration,
        budget: usize,
    ) -> bool {
        let known: Vec<_> = known.iter().map(|bitmap| bitmap.stored.clone()).collect();
        let shown: Vec<_> = shown.iter().map(|bitmap| (*bitmap).clone()).collect();
        let near: Vec<_> = near.iter().map(|(bitmap, need)| ((*bitmap).clone(), *need)).collect();
        forget(&known, &shown, &near, Instant::now() + time, budget)
    }

    const FULL: usize = 64 * 64 * 4;
    const SMALL: usize = 16 * 16 * 4;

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
    fn forgotten_pictures_come_back_the_same() {
        let bitmap = Arc::new(picture(64));
        let before = bitmap.pixels();
        forget_after(&[&bitmap], &[], &[], LONG, BUDGET);
        assert_eq!(bytes(&bitmap), 0);
        assert_eq!((bitmap.width(), bitmap.height()), (64.0, 64.0));
        assert_eq!(bitmap.pixels(), before);
    }

    #[test]
    fn shown_pictures_stay() {
        let bitmap = Arc::new(picture(64));
        assert!(!forget_after(&[&bitmap], &[&bitmap], &[], LONG, BUDGET));
        assert_eq!(bytes(&bitmap), FULL);
        forget_after(&[&bitmap], &[], &[], LONG, BUDGET);
        assert_eq!(bytes(&bitmap), 0);
    }

    #[test]
    fn small_copies_replace_large_originals() {
        let bitmap = Arc::new(picture(64));
        assert!(bitmap.scaled([16, 16], 1).is_none());
        let before = bitmap.scaled([16, 16], 2).unwrap();
        let shown = [&bitmap];
        assert!(forget_after(&shown, &shown, &[], Duration::ZERO, BUDGET), "the original is still new");
        assert!(bytes(&bitmap) > FULL);
        // Something near shows it in another size.
        let other = [(&bitmap, Need::Copy([16, 16])), (&bitmap, Need::Original)];
        forget_after(&shown, &shown, &other, SHORT * 2, BUDGET);
        assert!(bytes(&bitmap) > FULL);
        assert!(!forget_after(&shown, &shown, &other[..1], SHORT * 2, BUDGET));
        assert_eq!(bytes(&bitmap), SMALL);
        let after = bitmap.scaled([16, 16], 3).unwrap();
        assert_eq!(before.data(), after.data());
    }

    #[test]
    fn those_drawn_longest_ago_go_first() {
        let [near, old, new] = [0; 3].map(|_| Arc::new(picture(64)));
        new.full();
        let all = [&new, &old, &near];
        forget_after(&all, &all, &[(&near, Need::Original)], SHORT * 2, FULL * 2);
        assert_eq!([&near, &old, &new].map(|it| bytes(it)), [FULL, 0, FULL]);
        // What is near stays even if that is too much.
        forget_after(&all, &all, &[(&near, Need::Original)], SHORT * 2, 0);
        assert_eq!([&near, &old, &new].map(|it| bytes(it)), [FULL, 0, 0]);
    }

    #[test]
    fn pictures_are_ready_before_they_are_drawn() {
        let bitmap = Arc::new(picture(64));
        let forget = || forget_after(&[&bitmap], &[], &[], LONG, BUDGET);
        forget();
        bitmap.prepare(Need::Original);
        assert_eq!(bytes(&bitmap), FULL);
        forget();
        bitmap.prepare(Need::Copy([16, 16]));
        let ready = lock(&bitmap.stored.pixels).scaled.copy.clone().unwrap();
        // The first frame has it already, and it looks like one made later.
        assert!(Arc::ptr_eq(&bitmap.scaled([16, 16], 1).unwrap(), &ready));
        let other = picture(64);
        other.scaled([16, 16], 1);
        assert_eq!(other.scaled([16, 16], 2).unwrap().data(), ready.data());
        // One that is being drawn stays the same for all of the frame.
        let late = picture(64);
        assert!(late.scaled([16, 16], 5).is_none());
        late.prepare(Need::Copy([16, 16]));
        assert!(late.scaled([16, 16], 5).is_none() && late.scaled([16, 16], 6).is_some());
    }

    #[test]
    fn pictures_without_a_file_never_go() {
        let bitmap = Bitmap::of(Pixmap::new(8, 8).unwrap());
        assert!(bitmap.stored.source.is_none());
        assert!(!lock(&KNOWN).iter().any(|known| known.as_ptr() == Arc::as_ptr(&bitmap.stored)));
    }
}
