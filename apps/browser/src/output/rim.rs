//! Let AppKit's glass show through the outer few points of the wrapper.
//! The canvas stays opaque. Only touch freshly copied BGRA surface pixels.

use spook_compositor::Area;

pub(super) fn reveal(
    pixels: &mut [u32],
    stride: usize,
    (width, height): (usize, usize),
    scale: f32,
    [left, top, right, bottom]: Area,
) {
    let radius = 18.0 * scale;
    let corner = radius.ceil() as usize;
    if left >= corner && top >= corner && right + corner <= width && bottom + corner <= height {
        return;
    }
    for y in top..bottom {
        let row = &mut pixels[y * stride..][..width];
        let dy = y.min(height - 1 - y) as f32 + 0.5;
        // The tab strip comes closer to the top edge than the inset page.
        let band = if y < height / 2 { 3.0 } else { 6.0 };
        let mut shade = |x: usize| {
            let dx = x.min(width - 1 - x) as f32 + 0.5;
            let depth = if dx < radius && dy < radius {
                radius - ((radius - dx).powi(2) + (radius - dy).powi(2)).sqrt()
            } else {
                dx.min(dy)
            };
            let toward_top = ((dx - dy) / radius + 0.5).clamp(0.0, 1.0);
            let span = 6.0 + (band - 6.0) * toward_top;
            let inner = (dx.min(dy) / scale - 6.0) / 2.0;
            let t = (depth / (span * scale)).max(inner).clamp(0.0, 1.0);
            if t < 1.0 {
                // Retain some of the space color even at the outer edge.
                let alpha = (50.0 + 205.0 * t * t * (3.0 - 2.0 * t)).round() as u8;
                let [_, r, g, b] = row[x].to_be_bytes();
                let premultiply = |c| ((u16::from(c) * u16::from(alpha) + 127) / 255) as u8;
                row[x] = u32::from_be_bytes([alpha, premultiply(r), premultiply(g), premultiply(b)]);
            }
        };
        if dy < band * scale {
            (left..right).for_each(shade);
        } else {
            let side = if dy < radius { corner } else { (6.0 * scale).ceil() as usize };
            (left..right.min(side)).for_each(&mut shade);
            (left.max(side).max(width.saturating_sub(side))..right).for_each(shade);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glass_stays_outside_the_page_and_respects_partial_copies() {
        for scale in [1.0, 1.5, 2.0] {
            let (w, h, stride) = (160, 100, 168);
            let original = 0xffe080ff;
            let mut full = vec![original; stride * h];
            let mut parts = full.clone();
            reveal(&mut full, stride, (w, h), scale, [0, 0, w, h]);
            for [left, right] in [[0, 7], [7, 96], [96, w]] {
                for [top, bottom] in [[0, 5], [5, 66], [66, h]] {
                    reveal(&mut parts, stride, (w, h), scale, [left, top, right, bottom]);
                }
            }
            assert_eq!(full, parts);
            assert_ne!(full[stride * 50 + 1], original);
            assert_eq!(full[(4.0 * scale) as usize * stride + 80], original);
            for (y, row) in full.chunks(stride).enumerate() {
                assert!(row[w..].iter().all(|p| *p == original));
                for (x, pixel) in row[..w].iter().enumerate() {
                    let [a, r, g, b] = pixel.to_be_bytes();
                    assert!(r <= a && g <= a && b == a);
                    let inset = x.min(w - 1 - x).min(y).min(h - 1 - y);
                    if inset as f32 >= 8.0 * scale {
                        assert_eq!(*pixel, original);
                    }
                }
            }
        }
    }
}
