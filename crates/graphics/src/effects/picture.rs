use super::Area;
use spook_css::Color;
use std::sync::OnceLock;
use tiny_skia::{ColorU8, Pixmap};

/// Red, green, blue and alpha, from 0 to 1. Colors are multiplied by alpha.
pub type Pixel = [f32; 4];

#[derive(Clone)]
pub struct Picture {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<Pixel>,
    /// Whether colors are amounts of light.
    pub linear: bool,
}

pub fn to_linear(value: f32) -> f32 {
    if value <= 0.04045 { value / 12.92 } else { ((value + 0.055) / 1.055).powf(2.4) }
}

pub fn from_linear(value: f32) -> f32 {
    if value <= 0.0031308 { value * 12.92 } else { 1.055 * value.powf(1.0 / 2.4) - 0.055 }
}

pub fn color(color: Color, linear: bool) -> Pixel {
    let alpha = f32::from(color.a) / 255.0;
    let part = |channel: u8| {
        let value = f32::from(channel) / 255.0;
        alpha * if linear { to_linear(value) } else { value }
    };
    [part(color.r), part(color.g), part(color.b), alpha]
}

/// Applies a function to the colors of a pixel as they are without alpha.
pub fn unmultiplied([r, g, b, a]: Pixel, change: impl FnOnce(Pixel) -> Pixel) -> Pixel {
    let of = |channel: f32| if a > 0.0 { channel / a } else { 0.0 };
    let [r, g, b, a] = change([of(r), of(g), of(b), a]).map(|n| n.clamp(0.0, 1.0));
    [r * a, g * a, b * a, a]
}

impl Picture {
    pub fn new(pixmap: &Pixmap) -> Self {
        let pixels = pixmap.pixels().iter().map(|pixel| {
            [pixel.red(), pixel.green(), pixel.blue(), pixel.alpha()]
                .map(|channel| f32::from(channel) / 255.0)
        });
        let (width, height) = (pixmap.width() as usize, pixmap.height() as usize);
        Self { width, height, pixels: pixels.collect(), linear: false }
    }

    pub fn filled([width, height]: [usize; 2], pixel: Pixel, linear: bool) -> Self {
        Self { width, height, pixels: vec![pixel; width * height], linear }
    }

    pub fn empty(size: [usize; 2], linear: bool) -> Self {
        Self::filled(size, [0.0; 4], linear)
    }

    pub fn alpha_only(&self) -> Self {
        self.clone().map(|[.., alpha]| [0.0, 0.0, 0.0, alpha])
    }

    pub fn pixmap(&self) -> Option<Pixmap> {
        let mut pixmap = Pixmap::new(self.width as u32, self.height as u32)?;
        for (out, pixel) in pixmap.pixels_mut().iter_mut().zip(&self.pixels) {
            let [r, g, b, a] = *pixel;
            if a <= 0.0 {
                continue;
            }
            let byte = |n: f32| (n.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            *out = ColorU8::from_rgba(byte(r / a), byte(g / a), byte(b / a), byte(a)).premultiply();
        }
        Some(pixmap)
    }

    /// Neighbors often have the same color, whose result is used again.
    pub fn map(mut self, change: impl Fn(Pixel) -> Pixel) -> Self {
        let mut last = ([0.0; 4], change([0.0; 4]));
        for pixel in &mut self.pixels {
            if *pixel != last.0 {
                last = (*pixel, change(*pixel));
            }
            *pixel = last.1;
        }
        self
    }

    /// Puts this together with what is below it.
    pub fn under(mut self, below: &Self, mix: impl Fn(Pixel, Pixel) -> Pixel) -> Self {
        for (top, below) in self.pixels.iter_mut().zip(&below.pixels) {
            *top = mix(*top, *below);
        }
        self
    }

    pub fn into_space(self, linear: bool) -> Self {
        if self.linear == linear {
            return self;
        }
        // Exact at the values that a byte can have, which most are.
        static TABLES: OnceLock<[Vec<f32>; 2]> = OnceLock::new();
        const STEPS: usize = 255 * 16;
        let tables = TABLES.get_or_init(|| {
            [from_linear, to_linear]
                .map(|convert| (0..=STEPS + 1).map(|n| convert(n as f32 / STEPS as f32)).collect())
        });
        let table = &tables[usize::from(linear)];
        let convert = |value: f32| {
            let at = value * STEPS as f32;
            // Dark light is where the curve is steepest.
            if !linear && at < 256.0 {
                return from_linear(value);
            }
            let (index, rest) = (at as usize, at.fract());
            table[index] + (table[index + 1] - table[index]) * rest
        };
        let mut picture = self.map(|pixel| {
            unmultiplied(pixel, |[r, g, b, a]| {
                [convert(r.min(1.0)), convert(g.min(1.0)), convert(b.min(1.0)), a]
            })
        });
        picture.linear = linear;
        picture
    }

    pub fn crop(&mut self, area: Area) {
        for (y, row) in self.pixels.chunks_mut(self.width.max(1)).enumerate() {
            if y < area.top || y >= area.bottom {
                row.fill([0.0; 4]);
            } else {
                let right = area.right.max(area.left);
                row[..area.left].fill([0.0; 4]);
                row[right..].fill([0.0; 4]);
            }
        }
    }

    pub fn at(&self, x: isize, y: isize) -> Pixel {
        let (Ok(x), Ok(y)) = (usize::try_from(x), usize::try_from(y)) else { return [0.0; 4] };
        if x >= self.width || y >= self.height { [0.0; 4] } else { self.pixels[y * self.width + x] }
    }
}
