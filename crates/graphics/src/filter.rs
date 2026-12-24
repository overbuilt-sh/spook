//! Changing a finished picture: <https://drafts.fxtf.org/filter-effects/>

use crate::shadow::{average_all, box_radii};
use spook_css::Color;
use spook_css::filter::{ColorMatrix, Filter};
use tiny_skia::{ColorU8, Pixmap, PremultipliedColorU8, Transform};

/// The most that pictures are blurred, in device pixels.
const MAX_DEVIATION: f32 = 250.0;
/// How many lines are blurred at once.
const LINES: usize = 8;
/// What is behind something is made smaller until it is blurred by about this
/// many pixels.
const FINEST: f32 = 5.0;

/// What lies outside of a picture.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Nothing,
    /// The same picture, as if seen in a mirror.
    Mirror,
}

/// How far around a pixel filters look, in device pixels.
pub fn reach(filters: &[Filter<f32>], scale: f32) -> f32 {
    let one = |filter: &Filter<f32>| match filter {
        Filter::Blur(deviation) => 3.0 * device(*deviation, scale) + 1.0,
        Filter::Shadow { offset: [x, y], deviation, .. } => {
            3.0 * device(*deviation, scale) + x.hypot(*y) * scale + 1.0
        }
        Filter::Color(..) | Filter::Reference(_) => 0.0,
    };
    filters.iter().map(one).sum()
}

pub fn device(deviation: f32, scale: f32) -> f32 {
    (deviation * scale).clamp(0.0, MAX_DEVIATION)
}

/// `transform` is from CSS pixels to device pixels.
pub fn apply(mut picture: Pixmap, filters: &[Filter<f32>], transform: Transform, edge: Edge) -> Pixmap {
    let scale = transform.sx.hypot(transform.ky);
    for filter in filters {
        match filter {
            Filter::Color(matrix, _) => recolor(&mut picture, matrix),
            Filter::Blur(deviation) => blur(&mut picture, device(*deviation, scale), edge),
            Filter::Shadow { offset: [x, y], deviation, color } => {
                let offset = [transform.sx * x + transform.kx * y, transform.ky * x + transform.sy * y];
                let color = color.unwrap_or(Color::BLACK);
                shadow(&mut picture, offset, device(*deviation, scale), color, edge);
            }
            Filter::Reference(_) => {}
        }
    }
    picture
}

fn recolor(picture: &mut Pixmap, matrix: &ColorMatrix) {
    // Neighbors often have the same color.
    let mut last = (PremultipliedColorU8::TRANSPARENT, convert(PremultipliedColorU8::TRANSPARENT, matrix));
    for pixel in picture.pixels_mut() {
        if *pixel != last.0 {
            last = (*pixel, convert(*pixel, matrix));
        }
        *pixel = last.1;
    }
}

fn convert(pixel: PremultipliedColorU8, matrix: &ColorMatrix) -> PremultipliedColorU8 {
    let color = pixel.demultiply();
    let channels = [color.red(), color.green(), color.blue(), color.alpha()].map(|c| f32::from(c) / 255.0);
    let [r, g, b, a] = matrix.map(|row| {
        let sum: f32 = row.iter().zip(channels).map(|(share, channel)| share * channel).sum();
        ((sum + row[4]).clamp(0.0, 1.0) * 255.0).round() as u8
    });
    ColorU8::from_rgba(r, g, b, a).premultiply()
}

fn shadow(picture: &mut Pixmap, [x, y]: [f32; 2], deviation: f32, color: Color, edge: Edge) {
    let mut below = picture.clone();
    let alpha = |cover: u8| (u16::from(cover) * u16::from(color.a) + 127) / 255;
    for pixel in below.pixels_mut() {
        *pixel = ColorU8::from_rgba(color.r, color.g, color.b, alpha(pixel.alpha()) as u8).premultiply();
    }
    blur(&mut below, deviation, edge);
    let Some(mut out) = Pixmap::new(picture.width(), picture.height()) else { return };
    let mut place = |picture: &Pixmap, x: f32, y: f32| {
        out.draw_pixmap(
            x as i32,
            y as i32,
            picture.as_ref(),
            &Default::default(),
            Transform::identity(),
            None,
        );
    };
    place(&below, x.round(), y.round());
    place(picture, 0.0, 0.0);
    *picture = out;
}

/// Blurs all channels, first along rows and then along columns.
pub fn blur(picture: &mut Pixmap, deviation: f32, edge: Edge) {
    if deviation < 0.05 {
        return;
    }
    let (width, height) = (picture.width() as usize, picture.height() as usize);
    let step = (deviation / FINEST).floor();
    if edge == Edge::Mirror && step >= 2.0 {
        return blur_small(picture, deviation, step);
    }
    let radii = box_radii(deviation);
    let data = picture.data_mut();
    let round = |value: f32| (value + 0.5) as u8;
    blur_lines(data, (width, 4), (height, 4 * width), radii, edge, round);
    blur_lines(data, (height, 4 * width), (width, 4), radii, edge, round);
}

/// Blurs a smaller copy instead, as nothing fine is left afterwards. About
/// `step` pixels become one. Edges stay edges, so that they mirror the same.
fn blur_small(picture: &mut Pixmap, deviation: f32, step: f32) {
    let sizes = [picture.width() as usize, picture.height() as usize];
    let [width, height] = sizes;
    let [across, down] = sizes.map(|size| (size as f32 / step).round().max(1.0) as usize);
    let data = picture.data_mut();

    // Rows go together first, since these are next to each other in memory.
    let mut small = vec![0.0; across * down * 4];
    let mut sums = vec![0.0; width * 4];
    let columns = shares(width, across);
    for (row, out) in shares(height, down).iter().zip(small.chunks_exact_mut(across * 4)) {
        sums.fill(0.0);
        for (y, share) in row {
            for (sum, byte) in sums.iter_mut().zip(&data[y * width * 4..]) {
                *sum += f32::from(*byte) * share;
            }
        }
        let sums = sums.as_chunks::<4>().0;
        for (out, column) in out.as_chunks_mut::<4>().0.iter_mut().zip(&columns) {
            for (x, share) in column {
                (0..4).for_each(|channel| out[channel] += sums[*x][channel] * share);
            }
        }
    }

    // Making it smaller and larger again blurs it a bit as well.
    let left = |size: usize, count: usize| {
        let step = size as f32 / count as f32;
        box_radii((deviation * deviation / (step * step) - 0.25).max(0.0).sqrt())
    };
    let (along, up) = ((across, 4), (down, 4 * across));
    blur_lines(&mut small, along, up, left(width, across), Edge::Mirror, |value| value);
    blur_lines(&mut small, up, along, left(height, down), Edge::Mirror, |value| value);

    let mut rows = vec![0.0; width * down * 4];
    let columns = between(width, across);
    for (out, row) in rows.chunks_exact_mut(width * 4).zip(small.chunks_exact(across * 4)) {
        let row = row.as_chunks::<4>().0;
        for (out, (first, second, share)) in out.as_chunks_mut::<4>().0.iter_mut().zip(&columns) {
            let (first, second) = (row[*first], row[*second]);
            *out = std::array::from_fn(|channel| first[channel] + (second[channel] - first[channel]) * share);
        }
    }
    let rows: Vec<&[f32]> = rows.chunks_exact(width * 4).collect();
    for (out, (first, second, share)) in data.chunks_exact_mut(width * 4).zip(between(height, down)) {
        for ((out, first), second) in out.iter_mut().zip(rows[first]).zip(rows[second]) {
            *out = (first + (second - first) * share + 0.5) as u8;
        }
    }
}

/// Fills a picture with one whose pixels are `step` times as large. The corner is
/// a place in the small one.
pub fn enlarge(small: &Pixmap, large: &mut Pixmap, corner: [f32; 2], step: f32) {
    let (across, down) = (small.width() as usize, small.height() as usize);
    let between = |index: usize, corner: f32, last: usize| {
        let at = (corner + (index as f32 + 0.5) / step - 0.5).max(0.0);
        ((at as usize).min(last), (at as usize + 1).min(last), at.fract())
    };
    let width = large.width() as usize;
    let columns: Vec<_> = (0..width).map(|x| between(x, corner[0], across - 1)).collect();
    let mut line = vec![[0.0; 4]; across];
    let small = small.data().as_chunks::<4>().0;
    for (y, out) in large.data_mut().chunks_exact_mut(width * 4).enumerate() {
        let (upper, lower, share) = between(y, corner[1], down - 1);
        let rows = small[upper * across..][..across].iter().zip(&small[lower * across..][..across]);
        for (value, (upper, lower)) in line.iter_mut().zip(rows) {
            *value = std::array::from_fn(|channel| {
                let (upper, lower) = (f32::from(upper[channel]), f32::from(lower[channel]));
                upper + (lower - upper) * share
            });
        }
        for (out, (first, second, share)) in out.as_chunks_mut::<4>().0.iter_mut().zip(&columns) {
            let (first, second) = (line[*first], line[*second]);
            *out = std::array::from_fn(|channel| {
                (first[channel] + (second[channel] - first[channel]) * share + 0.5) as u8
            });
        }
    }
}

/// How much each of `size` pixels counts for each of `count` larger ones.
fn shares(size: usize, count: usize) -> Vec<Vec<(usize, f32)>> {
    let step = size as f64 / count as f64;
    let one = |index: usize| {
        let (start, end) = (index as f64 * step, ((index + 1) as f64 * step).min(size as f64));
        let pixels = start as usize..(end.ceil() as usize).min(size);
        let share = |at: usize| (end.min((at + 1) as f64) - start.max(at as f64)) / step;
        pixels.map(|at| (at, share(at) as f32)).collect()
    };
    (0..count).map(one).collect()
}

/// Between which two of `count` larger pixels each of `size` is, and how close
/// to the second.
fn between(size: usize, count: usize) -> Vec<(usize, usize, f32)> {
    let one = |index: usize| {
        let at = ((index as f32 + 0.5) * count as f32 / size as f32 - 0.5).clamp(0.0, (count - 1) as f32);
        (at as usize, (at as usize + 1).min(count - 1), at.fract())
    };
    (0..size).map(one).collect()
}

/// Lines and what they are made of are both given as a count and a distance in
/// `data`. Lines that are next to each other go together, as processors can work
/// on several values at once and read memory in order.
fn blur_lines<T: Copy + Into<f32>>(
    data: &mut [T],
    (length, step): (usize, usize),
    (count, stride): (usize, usize),
    radii: [usize; 3],
    edge: Edge,
    round: impl Fn(f32) -> T,
) {
    let margin = match edge {
        Edge::Nothing => 0,
        Edge::Mirror => radii.iter().sum(),
    };
    // Which pixel is at a place, going back and forth.
    let source = |at: usize| {
        let period = 2 * length;
        let at = (at + period * margin.div_ceil(period) - margin) % period;
        if at < length { at } else { period - 1 - at }
    };
    let sources: Vec<usize> = (0..length + 2 * margin).map(|at| source(at) * step).collect();
    let mut lines = vec![[0.0; 4 * LINES]; sources.len()];
    let mut copy = lines.clone();
    for first in (0..count).step_by(LINES) {
        let starts = (first..count.min(first + LINES)).map(|index| index * stride);
        // All of these stay empty if there are fewer lines left.
        lines.fill([0.0; 4 * LINES]);
        let mut any = false;
        for (values, from) in lines.iter_mut().zip(&sources) {
            for (values, start) in values.as_chunks_mut::<4>().0.iter_mut().zip(starts.clone()) {
                for (value, byte) in values.iter_mut().zip(&data[start + from..][..4]) {
                    *value = (*byte).into();
                    any |= *value != 0.0;
                }
            }
        }
        if !any {
            continue;
        }
        for radius in radii {
            average_all(&mut lines, &mut copy, radius);
        }
        for (at, values) in lines[margin..margin + length].iter().enumerate() {
            for (values, start) in values.as_chunks::<4>().0.iter().zip(starts.clone()) {
                for (byte, value) in data[start + at * step..][..4].iter_mut().zip(values) {
                    *byte = round(*value);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shadow::average;

    fn dot() -> Pixmap {
        let mut picture = Pixmap::new(41, 41).unwrap();
        picture.pixels_mut()[20 * 41 + 20] = PremultipliedColorU8::from_rgba(255, 0, 0, 255).unwrap();
        picture
    }

    /// What this has to be the same as.
    fn blur_line_by_line(
        data: &mut [u8],
        (length, step): (usize, usize),
        (count, stride): (usize, usize),
        radii: [usize; 3],
        edge: Edge,
    ) {
        let margin = match edge {
            Edge::Nothing => 0,
            Edge::Mirror => radii.iter().sum(),
        };
        let mut line = vec![0.0; length + 2 * margin];
        let mut copy = line.clone();
        // Which pixel is at a place, going back and forth.
        let source = |at: usize| {
            let period = 2 * length;
            let at = (at + period * margin.div_ceil(period) - margin) % period;
            if at < length { at } else { period - 1 - at }
        };
        for index in 0..count {
            for channel in 0..4 {
                let start = index * stride + channel;
                let mut empty = true;
                for (at, value) in line.iter_mut().enumerate() {
                    let from = if margin == 0 { at } else { source(at) };
                    let byte = data[start + from * step];
                    empty &= byte == 0;
                    *value = f32::from(byte);
                }
                if empty {
                    continue;
                }
                for radius in radii {
                    average(&mut line, &mut copy, radius);
                }
                for at in 0..length {
                    data[start + at * step] = (line[at + margin] + 0.5) as u8;
                }
            }
        }
    }

    #[test]
    fn lines_can_be_blurred_together() {
        let mut state = 7u32;
        for (width, height) in [(1, 1), (3, 40), (41, 9), (16, 8), (30, 23)] {
            // Some of it is empty.
            let data: Vec<u8> = (0..width * height * 4)
                .map(|at| {
                    state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
                    if at / 4 % width < width / 3 { 0 } else { (state >> 16) as u8 }
                })
                .collect();
            for (radii, edge) in [
                ([1, 1, 2], Edge::Mirror),
                ([0, 0, 1], Edge::Nothing),
                ([9, 9, 10], Edge::Nothing),
                ([50, 50, 51], Edge::Mirror),
            ] {
                for (along, across) in [((width, 4), (height, 4 * width)), ((height, 4 * width), (width, 4))]
                {
                    let (mut one, mut other) = (data.clone(), data.clone());
                    blur_lines(&mut one, along, across, radii, edge, |value| (value + 0.5) as u8);
                    blur_line_by_line(&mut other, along, across, radii, edge);
                    assert!(one == other, "{width} by {height} with {radii:?}");
                }
            }
        }
    }

    #[test]
    fn blurs_spread_evenly() {
        let blurred = apply(dot(), &[Filter::Blur(1.0)], Transform::identity(), Edge::Nothing);
        let at = |x: u32, y: u32| blurred.pixel(x, y).unwrap().alpha();
        assert!(at(20, 20) > 25 && at(20, 20) < 60);
        assert_eq!([at(19, 20), at(20, 19), at(20, 21)], [at(21, 20); 3]);
        assert_eq!(at(30, 20), 0);
    }

    #[test]
    fn small_copies_blur_the_same() {
        let mut worst = Vec::new();
        for deviation in [8.0, 12.5, 24.0, 40.0, 96.0] {
            for (width, height) in [(300, 113), (301, 40), (90, 200), (7, 5)] {
                let mut picture = Pixmap::new(width, height).unwrap();
                for (at, pixel) in picture.pixels_mut().iter_mut().enumerate() {
                    // Lines of text, a bar, and plain areas.
                    let (x, y) = (at as u32 % width, at as u32 / width);
                    let ink = (y % 20 < 9 && x * 7919 % 13 < 5 && x < 200) || (60..75).contains(&x);
                    let color = if ink { [20, 0, 90, 255] } else { [250, 240, 230, 255] };
                    let clear = y > 90 && x > 220;
                    let [r, g, b, a] = if clear { [0; 4] } else { color };
                    *pixel = PremultipliedColorU8::from_rgba(r, g, b, a).unwrap();
                }
                let (mut one, mut other) = (picture.clone(), picture);
                blur_small(&mut one, deviation, (deviation / FINEST).floor());
                let radii = box_radii(deviation);
                let (along, down) = ((width as usize, 4), (height as usize, 4 * width as usize));
                blur_line_by_line(other.data_mut(), along, down, radii, Edge::Mirror);
                blur_line_by_line(other.data_mut(), down, along, radii, Edge::Mirror);
                let most = one.data().iter().zip(other.data()).map(|(a, b)| a.abs_diff(*b)).max();
                worst.push((deviation, width, height, most.unwrap()));
            }
        }
        assert!(worst.iter().all(|(.., most)| *most <= 3), "{worst:?}");
    }

    #[test]
    fn plain_areas_stay_plain_with_mirrored_edges() {
        let mut picture = Pixmap::new(5, 3).unwrap();
        picture.fill(tiny_skia::Color::from_rgba8(10, 200, 30, 255));
        let blurred = apply(picture.clone(), &[Filter::Blur(50.0)], Transform::identity(), Edge::Mirror);
        for (a, b) in blurred.pixels().iter().zip(picture.pixels()) {
            assert!(a.green().abs_diff(b.green()) <= 1 && a.alpha() >= 254);
        }
    }

    #[test]
    fn shadows_go_below() {
        let filter = Filter::Shadow { offset: [3.0, -2.0], deviation: 0.0, color: Some(Color::BLACK) };
        let out = apply(dot(), &[filter], Transform::identity(), Edge::Nothing);
        assert_eq!(out.pixel(20, 20).unwrap().red(), 255);
        assert_eq!(out.pixel(23, 18).unwrap().alpha(), 255);
        assert_eq!(out.pixel(23, 18).unwrap().red(), 0);
    }
}
