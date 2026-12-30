//! Soft shadows: <https://drafts.csswg.org/css-backgrounds/#shadow-blur>
//!
//! A Gaussian blur looks the same as three averages in a row, whose cost does
//! not depend on their size.

use tiny_skia::{FillRule, Mask, Path, Transform};

/// Blurs larger than this, in pixels, work on a smaller picture.
const MAX_DEVIATION: f32 = 6.0;
/// How many lines are blurred at once.
const LINES: usize = 32;

/// Draws paths, given in device pixels, and blurs them. The result covers
/// `[left, top, width, height]`. Where `hidden` is solid, it can be anything.
pub fn blurred(
    paths: &[(Path, Transform)],
    deviation: f32,
    [left, top, width, height]: [u32; 4],
    hidden: Option<&Mask>,
) -> Option<Mask> {
    let mut out = Mask::new(width, height)?;
    let scale = (MAX_DEVIATION / deviation).min(1.0);
    let deviation = deviation * scale;
    // What is just outside bleeds in.
    let margin = (deviation * 3.0).ceil() + 1.0;
    let side = |length: u32| (length as f32 * scale + 2.0 * margin).ceil() as u32 + u32::from(scale < 1.0);
    // The larger pixels are at the same places for every part, so that these fit.
    let corner = [left, top].map(|at| at as f32 * scale);
    let [from_x, from_y] = corner.map(f32::floor);
    let mut small = Mask::new(side(width), side(height))?;
    let place = Transform::from_scale(scale, scale).post_translate(margin - from_x, margin - from_y);
    for (path, transform) in paths {
        small.fill_path(path, FillRule::Winding, true, transform.post_concat(place));
    }
    let (across, down) = (small.width() as usize, small.height() as usize);
    let mut values: Vec<f32> = small.data().iter().map(|v| f32::from(*v)).collect();
    let radii = box_radii(deviation);
    blur_lines(&mut values, (across, 1), (down, across), radii);
    blur_lines(&mut values, (down, across), (across, 1), radii);
    if scale == 1.0 {
        let rows = values.chunks_exact(across).skip(margin as usize);
        for (out, row) in out.data_mut().chunks_exact_mut(width as usize).zip(rows) {
            for (out, value) in out.iter_mut().zip(&row[margin as usize..]) {
                *out = (value + 0.5) as u8;
            }
        }
        return Some(out);
    }
    // Back to full size, in between the nearest four values.
    let between = |index: usize, start: f32, last: usize| {
        let at = (index as f32 + 0.5) * scale + start + margin - 0.5;
        ((at as usize).min(last), (at as usize + 1).min(last), at.fract())
    };
    let columns: Vec<_> = (0..width as usize).map(|x| between(x, corner[0] - from_x, across - 1)).collect();
    let mut line = vec![0.0; across];
    for (y, out) in out.data_mut().chunks_exact_mut(width as usize).enumerate() {
        let hidden = hidden.map(|mask| &mask.data()[y * width as usize..][..width as usize]);
        if hidden.is_some_and(|hidden| hidden.iter().all(|cover| *cover == 255)) {
            continue;
        }
        let (upper, lower, dy) = between(y, corner[1] - from_y, down - 1);
        let (upper, lower) = (&values[upper * across..][..across], &values[lower * across..][..across]);
        for ((value, upper), lower) in line.iter_mut().zip(upper).zip(lower) {
            *value = upper * (1.0 - dy) + lower * dy;
        }
        for (x, (out, (first, second, dx))) in out.iter_mut().zip(&columns).enumerate() {
            if hidden.is_none_or(|hidden| hidden[x] != 255) {
                *out = (line[*first] * (1.0 - dx) + line[*second] * dx + 0.5) as u8;
            }
        }
    }
    Some(out)
}

/// Blurs what is already drawn. What would come from outside of the mask is missing at its edges.
pub fn soften(mask: &mut Mask, deviation: f32) {
    let (across, down) = (mask.width() as usize, mask.height() as usize);
    let mut values: Vec<f32> = mask.data().iter().map(|v| f32::from(*v)).collect();
    let radii = box_radii(deviation);
    blur_lines(&mut values, (across, 1), (down, across), radii);
    blur_lines(&mut values, (down, across), (across, 1), radii);
    for (out, value) in mask.data_mut().iter_mut().zip(values) {
        *out = (value + 0.5) as u8;
    }
}

/// The radii of three averages that come closest to a Gaussian.
pub fn box_radii(deviation: f32) -> [usize; 3] {
    let ideal = (12.0 * deviation * deviation / 3.0 + 1.0).sqrt();
    let mut low = ideal.floor() as usize;
    low -= usize::from(low.is_multiple_of(2));
    let l = low as f32;
    let count = ((12.0 * deviation * deviation - 3.0 * l * l - 12.0 * l - 9.0) / (-4.0 * l - 4.0)).round();
    std::array::from_fn(|index| if (index as f32) < count { low / 2 } else { low / 2 + 1 })
}

/// Blurs several lines at once, which processors are good at. Lines and what they
/// are made of are both given as a count and a distance.
fn blur_lines(
    data: &mut [f32],
    (length, step): (usize, usize),
    (count, stride): (usize, usize),
    radii: [usize; 3],
) {
    let mut lines = vec![[0.0; LINES]; length];
    let mut copy = lines.clone();
    for first in (0..count).step_by(LINES) {
        let starts = (first..count.min(first + LINES)).map(|index| index * stride);
        for (at, values) in lines.iter_mut().enumerate() {
            for (value, start) in values.iter_mut().zip(starts.clone()) {
                *value = data[start + at * step];
            }
        }
        for radius in radii {
            average_all(&mut lines, &mut copy, radius);
        }
        for (at, values) in lines.iter().enumerate() {
            for (value, start) in values.iter().zip(starts.clone()) {
                data[start + at * step] = *value;
            }
        }
    }
}

/// The same as [`average`] for many lines at once.
pub fn average_all<const N: usize>(values: &mut [[f32; N]], copy: &mut [[f32; N]], radius: usize) {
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

/// Replaces each value by the average of those up to `radius` away.
pub fn average(values: &mut [f32], copy: &mut [f32], radius: usize) {
    if radius == 0 {
        return;
    }
    copy.copy_from_slice(values);
    let share = 1.0 / (2 * radius + 1) as f32;
    let mut sum: f32 = copy.iter().take(radius).sum();
    for index in 0..values.len() {
        sum += copy.get(index + radius).copied().unwrap_or(0.0);
        if index > radius {
            sum -= copy[index - radius - 1];
        }
        values[index] = sum * share;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tiny_skia::PathBuilder;

    /// What this has to be the same as.
    fn blurred_line_by_line(
        paths: &[(Path, Transform)],
        deviation: f32,
        [left, top, width, height]: [u32; 4],
    ) -> Option<Mask> {
        let mut out = Mask::new(width, height)?;
        let scale = (MAX_DEVIATION / deviation).min(1.0);
        let deviation = deviation * scale;
        // What is just outside bleeds in.
        let margin = (deviation * 3.0).ceil() + 1.0;
        let side =
            |length: u32| (length as f32 * scale + 2.0 * margin).ceil() as u32 + u32::from(scale < 1.0);
        // The larger pixels are at the same places for every part, so that these fit.
        let corner = [left, top].map(|at| at as f32 * scale);
        let [from_x, from_y] = corner.map(f32::floor);
        let mut small = Mask::new(side(width), side(height))?;
        let place = Transform::from_scale(scale, scale).post_translate(margin - from_x, margin - from_y);
        for (path, transform) in paths {
            small.fill_path(path, FillRule::Winding, true, transform.post_concat(place));
        }
        let (across, down) = (small.width() as usize, small.height() as usize);
        let mut values: Vec<f32> = small.data().iter().map(|v| f32::from(*v)).collect();
        let radii = box_radii(deviation);
        let mut line = vec![0.0; across.max(down)];
        for row in values.chunks_mut(across) {
            for radius in radii {
                average(row, &mut line[..across], radius);
            }
        }
        let mut column = vec![0.0; down];
        for x in 0..across {
            for y in 0..down {
                column[y] = values[y * across + x];
            }
            for radius in radii {
                average(&mut column, &mut line[..down], radius);
            }
            for y in 0..down {
                values[y * across + x] = column[y];
            }
        }
        // Back to full size, in between the nearest four values.
        let at = |x: usize, y: usize| values[y.min(down - 1) * across + x.min(across - 1)];
        for (index, out) in out.data_mut().iter_mut().enumerate() {
            let (x, y) = ((index % width as usize) as f32, (index / width as usize) as f32);
            let (x, y) = ((x + 0.5) * scale + corner[0] - from_x, (y + 0.5) * scale + corner[1] - from_y);
            let (x, y) = (x + margin - 0.5, y + margin - 0.5);
            let (column, row) = (x as usize, y as usize);
            let (dx, dy) = (x.fract(), y.fract());
            let upper = at(column, row) * (1.0 - dx) + at(column + 1, row) * dx;
            let lower = at(column, row + 1) * (1.0 - dx) + at(column + 1, row + 1) * dx;
            *out = (upper * (1.0 - dy) + lower * dy + 0.5) as u8;
        }
        Some(out)
    }

    #[test]
    fn shadows_can_be_blurred_several_lines_at_once() {
        for deviation in [0.4, 3.0, 5.9, 6.0, 17.0, 60.0] {
            for region in [[0, 0, 70, 45], [13, 9, 33, 100], [30, 20, 1, 2]] {
                let mut path = PathBuilder::new();
                path.push_circle(40.0, 30.0, 22.5);
                path.push_rect(tiny_skia::Rect::from_xywh(5.0, 40.0, 50.0, 30.0).unwrap());
                let paths = [(path.finish().unwrap(), Transform::identity())];
                let one = blurred(&paths, deviation, region, None).unwrap();
                let other = blurred_line_by_line(&paths, deviation, region).unwrap();
                let most = one.data().iter().zip(other.data()).map(|(a, b)| a.abs_diff(*b)).max();
                assert!(most <= Some(1), "{region:?} by {deviation}");
            }
        }
    }
}
