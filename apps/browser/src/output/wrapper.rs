//! Expose the native backdrop only under the browser's own chrome.

use spook_compositor::Area;

pub(crate) struct Wrapper {
    /// The entire inset pane, including toolbar and bookmarks, in surface pixels.
    pub pane: [f32; 4],
    pub chrome: [u8; 3],
}

impl Wrapper {
    /// The strip and sidebar render as opaque pictures. Replace their flat
    /// background with a translucent space tint on the way to the IOSurface.
    /// Never inspect page colors or change the compositor's retained pixels.
    pub fn reveal(&self, pixels: &mut [u32], stride: usize, [left, top, right, bottom]: Area) {
        let [x, y, w, h] = self.pane;
        let l = x.floor() as usize;
        let r = (x + w).ceil() as usize;
        let t = y.floor() as usize;
        let b = (y + h).ceil() as usize;
        if left >= l && right <= r && top >= t && bottom <= b {
            return;
        }
        let [red, green, blue] = self.chrome;
        let background = u32::from_be_bytes([255, red, green, blue]);
        // Premultiplied BGRA. Keep about one third of the space color.
        let tint = u32::from_be_bytes([85, red / 3, green / 3, blue / 3]);
        let brightest = red.max(green).max(blue);
        let expose = |row: &mut [u32]| {
            for pixel in row {
                if *pixel == background {
                    *pixel = tint;
                } else {
                    // A black pane shadow darkens all three channels by the
                    // same factor. Keep its coverage over the translucent tint
                    // instead of leaving a solid band along the pane edges.
                    let [_, r, g, b] = pixel.to_be_bytes();
                    let level = r.max(g).max(b);
                    if level >= brightest || u16::from(level) * 10 < u16::from(brightest) * 7 {
                        continue;
                    }
                    let ratio = f32::from(level) / f32::from(brightest);
                    let matches =
                        |value: u8, base: u8| (f32::from(value) - f32::from(base) * ratio).abs() < 1.0;
                    if matches(r, red) && matches(g, green) && matches(b, blue) {
                        let alpha = (255.0 - 170.0 * ratio).round() as u8;
                        *pixel = u32::from_be_bytes([alpha, r / 3, g / 3, b / 3]);
                    }
                }
            }
        };
        for row in top..bottom {
            let line = &mut pixels[row * stride..][..right];
            if row < t || row >= b {
                expose(&mut line[left..right]);
            } else {
                expose(&mut line[left..right.min(l).max(left)]);
                expose(&mut line[left.max(r).min(right)..right]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pane_shadow_darkens_glass_without_hiding_it() {
        let wrapper = Wrapper { pane: [4.0, 0.0, 1.0, 1.0], chrome: [200, 210, 220] };
        let mut pixels = [0xffc8d2dc, 0xffa0a8b0, 0xffa0a0b0, 0xff181818, 0xffc8d2dc];
        wrapper.reveal(&mut pixels, 5, [0, 0, 5, 1]);
        assert_eq!(pixels, [0x55424649, 0x7735383a, 0xffa0a0b0, 0xff181818, 0xffc8d2dc]);
    }

    #[test]
    fn partial_copies_keep_matching_page_pixels_controls_and_padding_opaque() {
        for x in [8.0, 73.5] {
            let wrapper = Wrapper { pane: [x, 16.5, 150.0 - x, 75.0], chrome: [30, 42, 63] };
            let mut full = vec![0xff1e2a3f; 168 * 100];
            full[7] = 0xffededf0;
            let mut parts = full.clone();
            wrapper.reveal(&mut full, 168, [0, 0, 160, 100]);
            for [left, right] in [[0, 5], [5, 88], [88, 120], [120, 160]] {
                for [top, bottom] in [[0, 12], [12, 50], [50, 100]] {
                    wrapper.reveal(&mut parts, 168, [left, top, right, bottom]);
                }
            }
            assert_eq!(parts, full);
            for (i, pixel) in full.into_iter().enumerate() {
                let (col, row) = (i % 168, i / 168);
                let pane = (x.floor() as usize..150).contains(&col) && (16..92).contains(&row);
                let expected = if i == 7 {
                    0xffededf0
                } else if pane || col >= 160 {
                    0xff1e2a3f
                } else {
                    0x550a0e15
                };
                assert_eq!(pixel, expected);
            }
        }
    }
}
