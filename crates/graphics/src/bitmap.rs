use image::{ImageReader, Limits};
use std::io::Cursor;
use std::sync::{Arc, OnceLock};
use tiny_skia::{IntSize, Pixmap, PremultipliedColorU8};

const MAX_SIDE: u32 = 16_384;
const MAX_BYTES: u64 = 256 * 1024 * 1024;

/// A decoded picture.
pub struct Bitmap {
    pub(crate) full: Arc<Pixmap>,
    /// Each half the size of the one before, for drawing the picture small.
    halves: OnceLock<Vec<Pixmap>>,
}

impl Bitmap {
    /// Decodes PNG, JPEG, GIF, WebP, BMP or ICO, going by the content. Of an
    /// animation, only the first frame is kept.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
        let mut limits = Limits::default();
        limits.max_image_width = Some(MAX_SIDE);
        limits.max_image_height = Some(MAX_SIDE);
        limits.max_alloc = Some(MAX_BYTES);
        reader.limits(limits);
        let picture = reader.decode().ok()?.into_rgba8();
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
        Some(Self { full: Pixmap::from_vec(pixels, size)?.into(), halves: OnceLock::new() })
    }

    pub(crate) fn of(picture: Pixmap) -> Self {
        Self { full: picture.into(), halves: OnceLock::new() }
    }

    /// The size, and the pixels as RGBA that is not multiplied by the alpha.
    pub fn pixels(&self) -> (u32, u32, Vec<u8>) {
        let color = |p: &PremultipliedColorU8| {
            let p = p.demultiply();
            [p.red(), p.green(), p.blue(), p.alpha()]
        };
        (self.full.width(), self.full.height(), self.full.pixels().iter().flat_map(color).collect())
    }

    pub fn width(&self) -> f32 {
        self.full.width() as f32
    }

    pub fn height(&self) -> f32 {
        self.full.height() as f32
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
