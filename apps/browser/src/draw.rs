//! Putting the parts of the window together as pixels.

/// Tightly packed RGBA.
pub struct Canvas<'a> {
    pub pixels: &'a mut [u8],
    pub width: usize,
    pub height: usize,
}

/// `[x, y, width, height]` in device pixels.
pub type Rect = [f32; 4];

/// Rows of RGBA, wherever they are.
pub trait Pixels {
    /// Copies those from a byte on. Returns whether they are there.
    fn read(&self, at: usize, to: &mut [u8]) -> bool;
}

impl Pixels for Vec<u8> {
    fn read(&self, at: usize, to: &mut [u8]) -> bool {
        let from = self.get(at..at + to.len());
        from.map(|from| to.copy_from_slice(from)).is_some()
    }
}

impl Pixels for spook_ipc::Memory {
    fn read(&self, at: usize, to: &mut [u8]) -> bool {
        self.read(at, to).is_ok()
    }
}

/// How round the corners are: at the top and at the bottom.
#[derive(Clone, Copy, Default)]
pub struct Corners {
    pub top: f32,
    pub bottom: f32,
}

impl Corners {
    pub fn all(radius: f32) -> Self {
        Self { top: radius, bottom: radius }
    }
}

impl Canvas<'_> {
    fn row(&mut self, y: usize) -> &mut [[u8; 4]] {
        self.pixels[y * self.width * 4..][..self.width * 4].as_chunks_mut().0
    }

    /// Copies the top left part of a picture of `size` to a place, with round
    /// corners.
    pub fn put(
        &mut self,
        from: &impl Pixels,
        size: (u32, u32),
        [x, y]: [f32; 2],
        part: (u32, u32),
        corners: Corners,
    ) {
        let (left, top) = (x.round().max(0.0) as usize, y.round().max(0.0) as usize);
        let stride = size.0 as usize;
        let (width, height) = (size.0.min(part.0) as usize, size.1.min(part.1) as usize);
        let count = width.min(self.width.saturating_sub(left));
        if count == 0 {
            return;
        }
        let mut line = vec![[0; 4]; width];
        for row in 0..height.min(self.height.saturating_sub(top)) {
            let to = &mut self.row(top + row)[left..left + count];
            let from_edge = (row as f32 + 0.5, (height - row) as f32 - 0.5);
            let is_round = from_edge.0 < corners.top || from_edge.1 < corners.bottom;
            if !is_round {
                from.read(row * stride * 4, to.as_flattened_mut());
                continue;
            }
            if !from.read(row * stride * 4, line.as_flattened_mut()) {
                return;
            }
            let radius = if from_edge.0 < corners.top { corners.top } else { corners.bottom };
            let rise = radius - from_edge.0.min(from_edge.1);
            for (column, (to, from)) in to.iter_mut().zip(&line).enumerate() {
                let side = (column as f32 + 0.5).min(width as f32 - column as f32 - 0.5);
                let out = if side < radius { (radius - side).hypot(rise) - radius } else { -1.0 };
                blend(to, *from, (0.5 - out).clamp(0.0, 1.0));
            }
        }
    }

    pub fn fill(&mut self, [x, y, width, height]: Rect, color: [u8; 3]) {
        let edge = |at: f32, most: usize| (at.round().max(0.0) as usize).min(most);
        let (left, right) = (edge(x, self.width), edge(x + width, self.width));
        for y in edge(y, self.height)..edge(y + height, self.height) {
            self.row(y)[left..right].fill([color[0], color[1], color[2], 255]);
        }
    }

    /// Fills a rounded box with a border.
    pub fn frame(&mut self, rect: Rect, radius: f32, border: f32, line: [u8; 3], fill: [u8; 3]) {
        let [x, y, width, height] = rect;
        for row in y.max(0.0) as usize..((y + height).ceil() as usize).min(self.height) {
            let py = row as f32 + 0.5;
            // Only the ends of rows through the middle are not plain.
            let is_plain = py > y + radius && py < y + height - radius;
            let (left, right) = (x.max(0.0) as usize, ((x + width).ceil() as usize).min(self.width));
            let ends = if is_plain { border.ceil() as usize + 1 } else { right };
            let pixels = &mut self.row(row)[left..right];
            let count = pixels.len();
            for (column, pixel) in pixels.iter_mut().enumerate() {
                if column >= ends && column + ends < count {
                    *pixel = [fill[0], fill[1], fill[2], 255];
                    continue;
                }
                let out = distance([(left + column) as f32 + 0.5, py], rect, radius);
                let inside = (0.5 - (out + border)).clamp(0.0, 1.0);
                let mut color = [line[0], line[1], line[2], 255];
                blend(&mut color, [fill[0], fill[1], fill[2], 255], inside);
                blend(pixel, color, (0.5 - out).clamp(0.0, 1.0));
            }
        }
    }

    /// Darkens what is around a box a little, as if that floated.
    pub fn shadow(
        &mut self,
        rect: Rect,
        radius: f32,
        reach: f32,
        strength: f32,
        rows: std::ops::Range<usize>,
    ) {
        let [x, y, width, height] = rect;
        let below = reach * 0.15;
        let first = (y - reach).max(0.0) as usize;
        let last = ((y + height + reach + below).ceil() as usize).min(self.height);
        for row in first.max(rows.start)..last.min(rows.end) {
            let py = row as f32 + 0.5;
            let is_beside = py > y + radius && py < y + height - radius;
            let (left, right) =
                ((x - reach).max(0.0) as usize, ((x + width + reach).ceil() as usize).min(self.width));
            // Rows through the middle only have shadow at the sides.
            let skip = if is_beside { x.ceil() as usize..(x + width).floor() as usize } else { 0..0 };
            for column in (left..right).filter(|column| !skip.contains(column)) {
                let px = column as f32 + 0.5;
                let away = distance([px, py - below], rect, radius);
                let cover = (distance([px, py], rect, radius) + 0.5).clamp(0.0, 1.0);
                if away < reach && cover > 0.0 {
                    let fade = 1.0 - away.max(0.0) / reach;
                    let amount = strength * fade * fade * cover;
                    blend(&mut self.row(row)[column], [0, 0, 0, 255], amount);
                }
            }
        }
    }
}

/// How far a point is outside a rounded box; negative inside.
fn distance([px, py]: [f32; 2], [x, y, width, height]: Rect, radius: f32) -> f32 {
    let dx = (px - x - width / 2.0).abs() - width / 2.0 + radius;
    let dy = (py - y - height / 2.0).abs() - height / 2.0 + radius;
    dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - radius
}

fn blend(to: &mut [u8; 4], from: [u8; 4], amount: f32) {
    if amount >= 1.0 {
        *to = from;
        return;
    }
    for (to, from) in to.iter_mut().zip(from) {
        *to = (f32::from(from) * amount + f32::from(*to) * (1.0 - amount)).round() as u8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_are_cut_to_the_canvas_and_rounded() {
        let mut pixels = vec![0; 8 * 8 * 4];
        let mut canvas = Canvas { pixels: &mut pixels, width: 8, height: 8 };
        canvas.put(&vec![255; 6 * 6 * 4], (6, 6), [4.0, 4.0], (6, 6), Corners::all(3.0));
        let at = |x: usize, y: usize| pixels[(y * 8 + x) * 4];
        assert_eq!((at(3, 3), at(7, 7)), (0, 255));
        assert!(at(4, 4) < 80);
    }
}
