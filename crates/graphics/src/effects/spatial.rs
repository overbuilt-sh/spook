//! Effects that look at the pixels around one.

use super::picture::{Picture, Pixel, unmultiplied};
use super::{Area, Edges};
use crate::shadow::{average, box_radii};

/// The most that pictures are blurred, in pixels.
const MAX_DEVIATION: f32 = 500.0;

pub fn blur(mut picture: Picture, [across, down]: [f32; 2], edges: Edges, area: Area) -> Picture {
    let (width, height) = (picture.width, picture.height);
    let pixels = &mut picture.pixels;
    let area = if edges == Edges::Nothing {
        [0, width, 0, height]
    } else {
        [area.left, area.right, area.top, area.bottom]
    };
    let [left, right, top, bottom] = area;
    if right > left && bottom > top {
        lines(pixels, across, edges, (bottom - top, width), (right - left, 1), top * width + left);
        lines(pixels, down, edges, (right - left, 1), (bottom - top, width), top * width + left);
    }
    picture
}

/// Blurs lines, which are given as a count and a distance, like the pixels in
/// them.
fn lines(
    pixels: &mut [Pixel],
    deviation: f32,
    edges: Edges,
    (count, stride): (usize, usize),
    (length, step): (usize, usize),
    start: usize,
) {
    let deviation = deviation.min(MAX_DEVIATION);
    if deviation < 0.05 {
        return;
    }
    let radii = box_radii(deviation);
    let margin = if edges == Edges::Nothing { 0 } else { radii.iter().sum() };
    let mut line = vec![0.0; length + 2 * margin];
    let mut copy = line.clone();
    for index in 0..count {
        let first = start + index * stride;
        for channel in 0..4 {
            let mut empty = true;
            for (at, value) in line.iter_mut().enumerate() {
                let from = outside(at as isize - margin as isize, length, edges).unwrap_or(0);
                *value = pixels[first + from * step][channel];
                empty &= *value == 0.0;
            }
            if empty {
                continue;
            }
            radii.iter().for_each(|radius| average(&mut line, &mut copy, *radius));
            for at in 0..length {
                pixels[first + at * step][channel] = line[at + margin];
            }
        }
    }
}

/// Which pixel of a line stands in for one that can be outside.
fn outside(at: isize, length: usize, edges: Edges) -> Option<usize> {
    let length = length as isize;
    let at = match edges {
        Edges::Nothing if at < 0 || at >= length => return None,
        Edges::Nothing => at,
        Edges::Duplicate => at.clamp(0, length - 1),
        Edges::Wrap => at.rem_euclid(length),
    };
    Some(at as usize)
}

pub fn offset(picture: &Picture, [x, y]: [f32; 2]) -> Picture {
    let (x, y) = (x.round() as isize, y.round() as isize);
    let mut out = Picture::empty([picture.width, picture.height], picture.linear);
    for (index, pixel) in out.pixels.iter_mut().enumerate() {
        *pixel = picture.at((index % picture.width) as isize - x, (index / picture.width) as isize - y);
    }
    out
}

/// Repeats a part of a picture, given as where it starts and ends along each
/// axis. Nothing is in what is outside of the picture.
pub fn tile(picture: &Picture, [across, down]: [[isize; 2]; 2]) -> Picture {
    let mut out = Picture::empty([picture.width, picture.height], picture.linear);
    if across[1] <= across[0] || down[1] <= down[0] {
        return out;
    }
    let source = |at: usize, [start, end]: [isize; 2], limit: usize| {
        let at = start + (at as isize - start).rem_euclid(end - start);
        usize::try_from(at).ok().filter(|at| *at < limit)
    };
    for (index, pixel) in out.pixels.iter_mut().enumerate() {
        let x = source(index % picture.width, across, picture.width);
        let y = source(index / picture.width, down, picture.height);
        if let (Some(x), Some(y)) = (x, y) {
            *pixel = picture.pixels[y * picture.width + x];
        }
    }
    out
}

/// Each pixel becomes the largest or the smallest around it. A row at a time,
/// and then a column.
pub fn morph(picture: &Picture, grows: bool, radii: [f32; 2]) -> Picture {
    let size = [picture.width, picture.height];
    let [across, down] = radii.map(|radius| radius.round().max(0.0) as usize);
    if radii.iter().any(|radius| *radius < 0.0) || across + down == 0 {
        return picture.clone();
    }
    let mut out = picture.clone();
    let mut line: Vec<Pixel> = Vec::new();
    let mut run =
        |out: &mut Picture, radius: usize, count: usize, stride: usize, length: usize, step: usize| {
            for index in 0..count {
                line.clear();
                line.extend((0..length).map(|at| out.pixels[index * stride + at * step]));
                let ends = (0..length).map(|at| extreme(&line, at, radius, grows));
                for (at, pixel) in ends.collect::<Vec<_>>().into_iter().enumerate() {
                    out.pixels[index * stride + at * step] = pixel;
                }
            }
        };
    if across > 0 {
        run(&mut out, across.min(size[0]), size[1], size[0], size[0], 1);
    }
    if down > 0 {
        run(&mut out, down.min(size[1]), size[0], 1, size[1], size[0]);
    }
    out
}

fn extreme(line: &[Pixel], at: usize, radius: usize, grows: bool) -> Pixel {
    // Outside is nothing, which is as small as it gets.
    if !grows && (at < radius || at + radius >= line.len()) {
        return [0.0; 4];
    }
    let around = &line[at.saturating_sub(radius)..(at + radius + 1).min(line.len())];
    let pick = |a: f32, b: f32| if grows { a.max(b) } else { a.min(b) };
    around.iter().skip(1).fold(around[0], |best, pixel| std::array::from_fn(|i| pick(best[i], pixel[i])))
}

pub fn displace(picture: &Picture, map: &Picture, scale: [f32; 2], channels: [usize; 2]) -> Picture {
    let mut out = Picture::empty([picture.width, picture.height], picture.linear);
    for (index, pixel) in out.pixels.iter_mut().enumerate() {
        let [r, g, b, a] = map.pixels[index];
        let of = |channel: f32| if a > 0.0 { channel / a } else { 0.0 };
        let values = [of(r), of(g), of(b), a];
        let shift = |axis: usize| scale[axis] * (values[channels[axis]] - 0.5);
        let x = (index % picture.width) as f32 + shift(0);
        let y = (index / picture.width) as f32 + shift(1);
        *pixel = picture.at(x.round() as isize, y.round() as isize);
    }
    out
}

/// <https://drafts.fxtf.org/filter-effects/#feConvolveMatrixElement>
#[derive(Debug)]
pub struct Convolution {
    pub size: [usize; 2],
    pub kernel: Vec<f32>,
    pub divisor: f32,
    pub bias: f32,
    pub target: [usize; 2],
    pub edges: Edges,
    pub keeps_alpha: bool,
}

impl Convolution {
    pub(super) fn apply(&self, picture: &Picture, area: Area) -> Picture {
        let mut out = Picture::empty([picture.width, picture.height], picture.linear);
        let [across, down] = self.size;
        let plain = |[r, g, b, a]: Pixel| {
            let of = |channel: f32| if a > 0.0 { channel / a } else { 0.0 };
            [of(r), of(g), of(b), a]
        };
        for y in area.top..area.bottom {
            for x in area.left..area.right {
                let mut sum = [0.0; 4];
                for (index, share) in self.kernel.iter().rev().enumerate() {
                    let left = x as isize - self.target[0] as isize + (index % across) as isize;
                    let top = y as isize - self.target[1] as isize + (index / across) as isize;
                    debug_assert!(index / across < down);
                    let left = outside(left - area.left as isize, area.right - area.left, self.edges);
                    let top = outside(top - area.top as isize, area.bottom - area.top, self.edges);
                    let (Some(left), Some(top)) = (left, top) else { continue };
                    let pixel = picture.pixels[(top + area.top) * picture.width + left + area.left];
                    let pixel = if self.keeps_alpha { plain(pixel) } else { pixel };
                    (0..4).for_each(|i| sum[i] += pixel[i] * share);
                }
                let own = picture.pixels[y * picture.width + x][3];
                let value = |i: usize| sum[i] / self.divisor;
                out.pixels[y * picture.width + x] = if self.keeps_alpha {
                    let colors = [0, 1, 2].map(|i| value(i) + self.bias);
                    unmultiplied([0.0; 4], |_| [colors[0], colors[1], colors[2], own])
                } else {
                    let alpha = (value(3) + self.bias).clamp(0.0, 1.0);
                    let part = |i: usize| (value(i) + self.bias).clamp(0.0, alpha);
                    [part(0), part(1), part(2), alpha]
                };
            }
        }
        out
    }
}
