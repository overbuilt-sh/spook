//! Soft shadows: <https://drafts.csswg.org/css-backgrounds/#shadow-blur>
//!
//! A Gaussian blur looks the same as three averages in a row, whose cost does
//! not depend on their size.

use tiny_skia::{FillRule, Mask, Path, Transform};

/// Blurs larger than this, in pixels, work on a smaller picture.
const MAX_DEVIATION: f32 = 6.0;

/// Draws paths, given in device pixels, and blurs them. The result covers
/// `[left, top, width, height]`.
pub fn blurred(
    paths: &[(Path, Transform)],
    deviation: f32,
    [left, top, width, height]: [u32; 4],
) -> Option<Mask> {
    let mut out = Mask::new(width, height)?;
    let scale = (MAX_DEVIATION / deviation).min(1.0);
    let deviation = deviation * scale;
    // What is just outside bleeds in.
    let margin = (deviation * 3.0).ceil() + 1.0;
    let side = |length: u32| (length as f32 * scale + 2.0 * margin).ceil() as u32;
    let mut small = Mask::new(side(width), side(height))?;
    let place = Transform::from_translate(-(left as f32), -(top as f32))
        .post_scale(scale, scale)
        .post_translate(margin, margin);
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
        let (x, y) = ((x + 0.5) * scale + margin - 0.5, (y + 0.5) * scale + margin - 0.5);
        let (column, row) = (x as usize, y as usize);
        let (dx, dy) = (x.fract(), y.fract());
        let upper = at(column, row) * (1.0 - dx) + at(column + 1, row) * dx;
        let lower = at(column, row + 1) * (1.0 - dx) + at(column + 1, row + 1) * dx;
        *out = (upper * (1.0 - dy) + lower * dy + 0.5) as u8;
    }
    Some(out)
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
