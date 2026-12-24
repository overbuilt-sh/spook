//! Changing a finished picture: <https://drafts.fxtf.org/filter-effects/>

use crate::shadow::box_radii;
use spook_css::Color;
use spook_css::filter::{ColorMatrix, Filter};
use tiny_skia::{ColorU8, Pixmap, PremultipliedColorU8, Transform};

/// The most that pictures are blurred, in device pixels.
const MAX_DEVIATION: f32 = 250.0;
/// How many lines are blurred at once.
const LINES: usize = 8;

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

fn device(deviation: f32, scale: f32) -> f32 {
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
fn blur(picture: &mut Pixmap, deviation: f32, edge: Edge) {
    if deviation < 0.05 {
        return;
    }
    let (width, height) = (picture.width() as usize, picture.height() as usize);
    let radii = box_radii(deviation);
    let data = picture.data_mut();
    blur_lines(data, (width, 4), (height, 4 * width), radii, edge);
    blur_lines(data, (height, 4 * width), (width, 4), radii, edge);
}

/// Lines and what they are made of are both given as a count and a distance in
/// bytes. Lines that are next to each other go together, as processors can work
/// on several values at once and read memory in order.
fn blur_lines(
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
        let mut any = 0;
        for (values, from) in lines.iter_mut().zip(&sources) {
            for (values, start) in values.as_chunks_mut::<4>().0.iter_mut().zip(starts.clone()) {
                for (value, byte) in values.iter_mut().zip(&data[start + from..][..4]) {
                    any |= byte;
                    *value = f32::from(*byte);
                }
            }
        }
        if any == 0 {
            continue;
        }
        for radius in radii {
            average_all(&mut lines, &mut copy, radius);
        }
        for (at, values) in lines[margin..margin + length].iter().enumerate() {
            for (values, start) in values.as_chunks::<4>().0.iter().zip(starts.clone()) {
                for (byte, value) in data[start + at * step..][..4].iter_mut().zip(values) {
                    *byte = (value + 0.5) as u8;
                }
            }
        }
    }
}

/// The same as [`average`](crate::shadow::average) for many lines at once.
fn average_all<const N: usize>(values: &mut [[f32; N]], copy: &mut [[f32; N]], radius: usize) {
    if radius == 0 {
        return;
    }
    copy.copy_from_slice(values);
    let share = 1.0 / (2 * radius + 1) as f32;
    let mut sums = [0.0; N];
    for next in copy.iter().take(radius) {
        (0..N).for_each(|lane| sums[lane] += next[lane]);
    }
    for (index, values) in values.iter_mut().enumerate() {
        if let Some(next) = copy.get(index + radius) {
            (0..N).for_each(|lane| sums[lane] += next[lane]);
        }
        if index > radius {
            let last = &copy[index - radius - 1];
            (0..N).for_each(|lane| sums[lane] -= last[lane]);
        }
        (0..N).for_each(|lane| values[lane] = sums[lane] * share);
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
                    blur_lines(&mut one, along, across, radii, edge);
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
