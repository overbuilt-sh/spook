//! Pictures as decoders make them: how bright each pixel is, and its color at
//! half the size. They only become red, green and blue where they are shown.

use std::ops::Range;

/// One of the three parts of a picture.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plane {
    pub data: Vec<u8>,
    /// How many bytes a row has.
    pub stride: usize,
}

/// How brightness and color become red, green and blue:
/// <https://www.itu.int/rec/T-REC-H.273>
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Colors {
    /// Those of old films.
    #[default]
    Bt601,
    Bt709,
    Bt2020,
    /// The parts are green, blue and red.
    Rgb,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Picture {
    pub width: usize,
    pub height: usize,
    pub planes: [Plane; 3],
    /// Whether the color has half the size, across and down.
    pub halved: [bool; 2],
    pub colors: Colors,
    /// Whether black is 0 and white is 255, and not 16 and 235.
    pub is_full: bool,
}

/// Bits after the point.
const SHARE: u32 = 8;
const ONE: usize = 1 << SHARE;

/// Where a row or column of the result comes from: two neighbors, and how much
/// of the second one.
#[derive(Clone, Copy)]
struct Mix {
    at: usize,
    next: usize,
    share: u16,
}

/// Where pixels come from if `length` of them are shown as `shown`.
fn mixes(length: usize, shown: usize, wanted: Range<usize>) -> Vec<Mix> {
    let last = length.saturating_sub(1);
    let step = length as f64 / shown.max(1) as f64;
    wanted
        .map(|at| {
            let place = ((at as f64 + 0.5) * step - 0.5).clamp(0.0, last as f64);
            let share = (place.fract() * ONE as f64) as u16;
            let at = place as usize;
            Mix { at, next: (at + 1).min(last), share }
        })
        .collect()
}

/// Scales rows of one plane.
struct Scaler<'a> {
    plane: &'a Plane,
    width: usize,
    columns: Vec<Mix>,
    rows: Vec<Mix>,
    is_exact: bool,
    mixed: Vec<u8>,
    out: Vec<u8>,
}

fn blend(a: u8, b: u8, share: u16) -> u8 {
    ((u16::from(a) * (ONE as u16 - share) + u16::from(b) * share) >> SHARE) as u8
}

impl Scaler<'_> {
    fn row(&mut self, at: usize) -> &[u8] {
        let Mix { at, next, share } = self.rows[at];
        let row = |at: usize| {
            let start = at * self.plane.stride;
            self.plane.data.get(start..start + self.width).unwrap_or(&[])
        };
        let (first, second) = (row(at), row(next));
        let mixed = if share == 0 {
            first
        } else {
            self.mixed.clear();
            self.mixed.extend(first.iter().zip(second).map(|(a, b)| blend(*a, *b, share)));
            &self.mixed
        };
        self.out.clear();
        if self.is_exact {
            self.out.extend_from_slice(mixed);
        } else {
            let get = |at: usize| mixed.get(at).copied().unwrap_or(0);
            self.out.extend(self.columns.iter().map(|mix| blend(get(mix.at), get(mix.next), mix.share)));
        }
        &self.out
    }
}

/// What brightness and color are multiplied with, with 13 bits after the point.
struct Factors {
    black: i32,
    light: i32,
    red_v: i32,
    green_u: i32,
    green_v: i32,
    blue_u: i32,
}

impl Factors {
    fn of(picture: &Picture) -> Self {
        let (red, blue) = match picture.colors {
            Colors::Bt709 => (0.2126, 0.0722),
            Colors::Bt2020 => (0.2627, 0.0593),
            Colors::Bt601 | Colors::Rgb => (0.299, 0.114),
        };
        let green = 1.0 - red - blue;
        let (black, light, color) =
            if picture.is_full { (0, 1.0, 1.0) } else { (16, 255.0 / 219.0, 255.0 / 224.0) };
        let fixed = |value: f64| (value * 8192.0).round() as i32;
        Self {
            black,
            light: fixed(light),
            red_v: fixed(2.0 * (1.0 - red) * color),
            green_u: fixed(-2.0 * (1.0 - blue) * blue / green * color),
            green_v: fixed(-2.0 * (1.0 - red) * red / green * color),
            blue_u: fixed(2.0 * (1.0 - blue) * color),
        }
    }
}

impl Picture {
    /// All of it black.
    pub fn black(width: usize, height: usize) -> Self {
        let plane =
            |value, width: usize, height: usize| Plane { data: vec![value; width * height], stride: width };
        let (across, down) = (width.div_ceil(2), height.div_ceil(2));
        let planes = [plane(16, width, height), plane(128, across, down), plane(128, across, down)];
        Self { width, height, planes, halved: [true; 2], ..Self::default() }
    }

    /// From four bytes for each pixel, of which the last one does not count.
    pub fn from_rgba(width: usize, height: usize, bytes: &[u8]) -> Self {
        let mut made = Self::black(width, height);
        let [light, blue, red] = &mut made.planes;
        let (pixels, _) = bytes.as_chunks::<4>();
        // See <https://www.itu.int/rec/R-REC-BT.601>, with 16 bits after the point.
        for (light, [r, g, b, _]) in light.data.iter_mut().zip(pixels) {
            let sum = 16_829 * u32::from(*r) + 33_039 * u32::from(*g) + 6_416 * u32::from(*b);
            *light = (((sum + 32_768) >> 16) + 16) as u8;
        }
        let pairs = pixels
            .chunks(width.max(1) * 2)
            .zip(blue.data.chunks_mut(blue.stride.max(1)).zip(red.data.chunks_mut(red.stride.max(1))));
        for (rows, (blue, red)) in pairs {
            let (upper, lower) = rows.split_at(width);
            // The last row may be alone.
            let lower = if lower.len() == width { lower } else { upper };
            let squares = upper.chunks(2).zip(lower.chunks(2));
            for ((upper, lower), (blue, red)) in squares.zip(blue.iter_mut().zip(red)) {
                let four = [upper.first(), upper.last(), lower.first(), lower.last()];
                let sum = |at: usize| four.iter().flatten().map(|it| i32::from(it[at])).sum::<i32>();
                let [r, g, b] = [sum(0), sum(1), sum(2)];
                let part = |sum: i32| (((sum + (1 << 17)) >> 18) + 128).clamp(16, 240) as u8;
                *blue = part(-9_714 * r - 19_071 * g + 28_784 * b);
                *red = part(28_784 * r - 24_103 * g - 4_681 * b);
            }
        }
        made
    }

    /// How much memory it takes.
    pub fn bytes(&self) -> usize {
        self.planes.iter().map(|plane| plane.data.len()).sum()
    }

    /// The same with another size.
    pub fn scaled(&self, size: [usize; 2]) -> Self {
        let part = |index: usize| {
            let halved = self.halved.map(|halved| halved && index > 0);
            let length = |length: usize, halved: bool| if halved { length.div_ceil(2) } else { length };
            let (from, to) = ([self.width, self.height], [0, 1].map(|at| length(size[at], halved[at])));
            let [width, height] = [0, 1].map(|at| length(from[at], halved[at]));
            let mut scaler = Scaler {
                plane: &self.planes[index],
                width,
                columns: mixes(width, to[0], 0..to[0]),
                rows: mixes(height, to[1], 0..to[1]),
                is_exact: width == to[0],
                mixed: Vec::new(),
                out: Vec::with_capacity(to[0]),
            };
            let mut data = Vec::with_capacity(to[0] * to[1]);
            (0..to[1]).for_each(|at| data.extend_from_slice(scaler.row(at)));
            Plane { data, stride: to[0] }
        };
        let planes = [part(0), part(1), part(2)];
        Self { width: size[0], height: size[1], planes, ..*self }
    }

    /// Writes a part of it, as it is if it is shown with some size. Each pixel is
    /// red, green, blue and 255.
    pub fn draw(&self, shown: [usize; 2], [across, down]: [Range<usize>; 2], out: &mut [u8]) {
        let width = across.len();
        if width == 0 || self.width == 0 || self.height == 0 {
            return;
        }
        let scaler = |index: usize| {
            let halved = self.halved.map(|halved| halved && index > 0);
            let size = |length: usize, halved: bool| if halved { length.div_ceil(2) } else { length };
            let (columns, rows) = (size(self.width, halved[0]), size(self.height, halved[1]));
            Scaler {
                plane: &self.planes[index],
                width: columns,
                columns: mixes(columns, shown[0], across.clone()),
                rows: mixes(rows, shown[1], down.clone()),
                is_exact: columns == shown[0] && across == (0..columns),
                mixed: Vec::new(),
                out: Vec::with_capacity(width),
            }
        };
        let [mut first, mut second, mut third] = [scaler(0), scaler(1), scaler(2)];
        let factors = Factors::of(self);
        for (at, out) in out.chunks_exact_mut(width * 4).take(down.len()).enumerate() {
            let rows = first.row(at).iter().zip(second.row(at)).zip(third.row(at));
            let pixels = out.as_chunks_mut::<4>().0.iter_mut().zip(rows);
            if self.colors == Colors::Rgb {
                pixels.for_each(|(out, ((g, b), r))| *out = [*r, *g, *b, 255]);
                continue;
            }
            for (out, ((y, u), v)) in pixels {
                let light = (i32::from(*y) - factors.black) * factors.light + 4096;
                let (u, v) = (i32::from(*u) - 128, i32::from(*v) - 128);
                let red = (light + v * factors.red_v) >> 13;
                let green = (light + u * factors.green_u + v * factors.green_v) >> 13;
                let blue = (light + u * factors.blue_u) >> 13;
                *out = [red.clamp(0, 255) as u8, green.clamp(0, 255) as u8, blue.clamp(0, 255) as u8, 255];
            }
        }
    }

    /// All of it at its own size.
    pub fn rgba(&self) -> Vec<u8> {
        let mut out = vec![0; self.width * self.height * 4];
        self.draw([self.width, self.height], [0..self.width, 0..self.height], &mut out);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain([y, u, v]: [u8; 3], colors: Colors, is_full: bool) -> Picture {
        let plane = |value, size: usize| Plane { data: vec![value; size * size], stride: size };
        let planes = [plane(y, 5), plane(u, 3), plane(v, 3)];
        Picture { width: 5, height: 5, planes, halved: [true; 2], colors, is_full }
    }

    #[test]
    fn colors_come_out_right() {
        let near = |picture: Picture, color: [u8; 3]| {
            let shown = picture.rgba();
            assert_eq!(shown.len(), 100);
            for pixel in shown.as_chunks::<4>().0 {
                assert!((0..3).all(|at| pixel[at].abs_diff(color[at]) <= 2), "{pixel:?} is not {color:?}");
            }
        };
        near(plain([16, 128, 128], Colors::Bt709, false), [0, 0, 0]);
        near(plain([235, 128, 128], Colors::Bt601, false), [255, 255, 255]);
        near(plain([81, 90, 240], Colors::Bt601, false), [255, 0, 0]);
        near(plain([63, 102, 240], Colors::Bt709, false), [255, 0, 0]);
        near(plain([76, 85, 255], Colors::Bt601, true), [255, 0, 0]);
        near(plain([10, 20, 30], Colors::Rgb, true), [30, 10, 20]);
    }

    #[test]
    fn pixels_become_a_picture_and_come_back() {
        for (width, height) in [(6, 4), (5, 3), (1, 1)] {
            for color in [[0, 0, 0], [255, 255, 255], [255, 0, 0], [0, 255, 0], [0, 0, 255], [90, 140, 30]] {
                let bytes = [color[0], color[1], color[2], 255].repeat(width * height);
                let picture = Picture::from_rgba(width, height, &bytes);
                let shown = picture.rgba();
                assert_eq!(shown.len(), bytes.len());
                assert!(shown.iter().zip(&bytes).all(|(a, b)| a.abs_diff(*b) <= 3), "{shown:?} {color:?}");
            }
        }
        // Each color stays where it is.
        let bytes: Vec<_> = (0..16).flat_map(|at| [if at % 4 < 2 { 255 } else { 0 }, 0, 0, 255]).collect();
        let shown = Picture::from_rgba(4, 4, &bytes).rgba();
        assert!(shown[0] > 240 && shown[12] < 15);
        assert_eq!(Picture::from_rgba(0, 0, &[]).rgba(), []);
    }

    #[test]
    fn parts_are_the_same_as_the_whole() {
        let mut picture = plain([0, 128, 128], Colors::Bt601, true);
        picture.planes[0].data = (0..25).map(|at| at * 10).collect();
        let mut whole = vec![0; 11 * 7 * 4];
        picture.draw([11, 7], [0..11, 0..7], &mut whole);
        let mut part = vec![0; 4 * 3 * 4];
        picture.draw([11, 7], [5..9, 2..5], &mut part);
        for row in 0..3 {
            let start = ((row + 2) * 11 + 5) * 4;
            assert_eq!(part[row * 16..][..16], whole[start..][..16]);
        }
        assert_eq!((whole[0], whole[(11 * 7 - 1) * 4]), (0, 240));
    }
}
