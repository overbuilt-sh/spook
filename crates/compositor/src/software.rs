//! Putting windows together without a graphics card.

use crate::{Canvas, Corners, Picture, Rect};
use std::ops::Range;

/// The pixels of a window.
#[derive(Default)]
pub struct Software {
    /// Tightly packed RGBA.
    pixels: Vec<u8>,
    width: usize,
    height: usize,
    /// What everything else is drawn on, and what that depends on.
    base: Vec<u8>,
    basis: Option<u64>,
}

impl Software {
    /// Starts over, for a window of this size.
    pub fn start(&mut self, (width, height): (u32, u32)) {
        (self.width, self.height) = (width as usize, height as usize);
        self.pixels.resize(self.width * self.height * 4, 0);
    }

    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    fn row(&mut self, y: usize) -> &mut [[u8; 4]] {
        self.pixels[y * self.width * 4..][..self.width * 4].as_chunks_mut().0
    }
}

impl Canvas for Software {
    fn begin(&mut self, basis: u64) -> bool {
        if self.basis == Some(basis) && self.base.len() == self.pixels.len() {
            self.pixels.copy_from_slice(&self.base);
            return false;
        }
        self.basis = Some(basis);
        true
    }

    fn based(&mut self) {
        self.base.clone_from(&self.pixels);
    }

    fn put(&mut self, picture: Picture, [x, y]: [f32; 2], part: (u32, u32), corners: Corners) {
        let Picture { size, pixels: from, .. } = picture;
        let (left, top) = (x.round().max(0.0) as usize, y.round().max(0.0) as usize);
        let stride = size.0 as usize;
        let (width, height) = (size.0.min(part.0) as usize, size.1.min(part.1) as usize);
        let count = width.min(self.width.saturating_sub(left));
        if count == 0 || !picture.is_whole() {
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

    fn fill(&mut self, [x, y, width, height]: Rect, color: [u8; 3]) {
        let edge = |at: f32, most: usize| (at.round().max(0.0) as usize).min(most);
        let (left, right) = (edge(x, self.width), edge(x + width, self.width));
        for y in edge(y, self.height)..edge(y + height, self.height) {
            self.row(y)[left..right].fill([color[0], color[1], color[2], 255]);
        }
    }

    fn frame(&mut self, rect: Rect, radius: f32, border: f32, line: [u8; 3], fill: [u8; 3]) {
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

    fn shadow(&mut self, rect: Rect, radius: f32, reach: f32, strength: f32, rows: Range<usize>) {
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
        let mut canvas = Software::default();
        canvas.start((8, 8));
        let picture = Picture { id: 1, version: 1, size: (6, 6), pixels: &vec![255; 6 * 6 * 4] };
        canvas.put(picture, [4.0, 4.0], (6, 6), Corners::all(3.0));
        let at = |x: usize, y: usize| canvas.pixels()[(y * 8 + x) * 4];
        assert_eq!((at(3, 3), at(7, 7)), (0, 255));
        assert!(at(4, 4) < 80);
    }
}
