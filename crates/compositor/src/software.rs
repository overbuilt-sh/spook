//! Putting windows together without a graphics card.

use crate::parts::{Area, Parts, cut, is_empty};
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
    /// What the pixels are made of, if that is known.
    last: Option<Vec<Step>>,
    /// The same for the frame that is drawn now.
    steps: Vec<Step>,
    /// What this frame changed so far.
    changed: Parts,
    way: Way,
}

/// How a frame is drawn.
#[derive(Clone, Copy, Default, PartialEq)]
enum Way {
    /// Everything.
    #[default]
    Whole,
    /// Only what is different, for as long as the steps are the same.
    Parts,
    /// That turned out not to be possible.
    Lost,
}

/// Something that was drawn, and where.
#[derive(PartialEq)]
struct Step {
    what: What,
    area: Area,
}

#[derive(PartialEq)]
enum What {
    Put { id: u64, version: u64, size: (u32, u32), at: [f32; 2], part: (u32, u32), corners: [f32; 2] },
    Fill([u8; 3]),
    Frame { rect: Rect, radius: f32, border: f32, line: [u8; 3], fill: [u8; 3] },
    Shadow { rect: Rect, radius: f32, reach: f32, strength: f32 },
}

impl Software {
    /// Starts a frame for a window of this size. What stays the same is not
    /// drawn again, unless [`Self::finish`] says that this does not work.
    pub fn start(&mut self, (width, height): (u32, u32)) {
        let size = (width as usize, height as usize);
        let is_known = self.last.is_some() && size == (self.width, self.height);
        (self.width, self.height) = size;
        self.pixels.resize(self.width * self.height * 4, 0);
        self.way = if is_known { Way::Parts } else { Way::Whole };
        self.steps.clear();
        self.changed = Parts::default();
    }

    /// Has the next frame drawn as a whole.
    pub fn forget(&mut self) {
        self.last = None;
    }

    /// Ends a frame. If this returns false, it has to be started and drawn once
    /// more, and is drawn as a whole then.
    #[must_use]
    pub fn finish(&mut self) -> bool {
        let is_shorter = self.last.as_ref().is_some_and(|last| last.len() != self.steps.len());
        if self.way == Way::Lost || self.way == Way::Parts && is_shorter {
            self.last = None;
            return false;
        }
        if self.way == Way::Whole {
            self.changed = Parts::whole([0, 0, self.width, self.height]);
        }
        self.last = Some(std::mem::take(&mut self.steps));
        true
    }

    /// What the last frame changed.
    pub fn changed(&self) -> &Parts {
        &self.changed
    }

    /// Where to draw something: everywhere, or only over what was drawn again
    /// below it. `news` is what is new about it, if anything.
    fn step(&mut self, step: Step, news: impl FnOnce(&What) -> Option<News>) -> Vec<Area> {
        let area = step.area;
        let index = self.steps.len();
        let parts = match self.way {
            Way::Lost => return Vec::new(),
            Way::Whole => vec![area],
            Way::Parts => {
                let old = self.last.as_ref().and_then(|last| last.get(index));
                let news = match old {
                    Some(old) if *old == step => Some(News::default()),
                    Some(old) if old.area == area => news(&old.what),
                    _ => None,
                };
                let Some(News { parts, mixed }) = news else {
                    self.way = Way::Lost;
                    return Vec::new();
                };
                let mut found: Vec<Area> = self.changed.within(area).collect();
                for part in parts {
                    for new in self.changed.add(cut(part, area)) {
                        // What is mixed with something needs that to be new too.
                        for place in mixed.iter().map(|mixed| cut(*mixed, new)).filter(|it| !is_empty(*it)) {
                            if self.steps.iter().any(|below| !is_empty(cut(below.area, place))) {
                                self.way = Way::Lost;
                                return Vec::new();
                            }
                            self.restore(place);
                        }
                        found.push(new);
                    }
                }
                if self.changed.is_much() {
                    self.way = Way::Lost;
                    return Vec::new();
                }
                found
            }
        };
        self.steps.push(step);
        parts.into_iter().filter(|part| !is_empty(*part)).collect()
    }

    /// Draws the base again.
    fn restore(&mut self, [left, top, right, bottom]: Area) {
        for y in top..bottom {
            let row = (y * self.width + left) * 4..(y * self.width + right) * 4;
            self.pixels[row.clone()].copy_from_slice(&self.base[row]);
        }
    }

    /// The whole pixels that something draws on.
    fn area(&self, [left, top, right, bottom]: [f32; 4]) -> Area {
        let at = |at: f32, most: usize| (at.max(0.0) as usize).min(most);
        let (left, top) = (at(left, self.width), at(top, self.height));
        [left, top, at(right.ceil(), self.width), at(bottom.ceil(), self.height)]
    }

    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    fn row(&mut self, y: usize) -> &mut [[u8; 4]] {
        self.pixels[y * self.width * 4..][..self.width * 4].as_chunks_mut().0
    }
}

/// What is new about something that was there before.
#[derive(Default)]
struct News {
    parts: Vec<Area>,
    /// Where it is mixed with what is below it.
    mixed: Vec<Area>,
}

impl Canvas for Software {
    fn begin(&mut self, basis: u64) -> bool {
        if self.basis == Some(basis) && self.base.len() == self.pixels.len() {
            if self.way == Way::Whole {
                self.pixels.copy_from_slice(&self.base);
            }
            return false;
        }
        self.basis = Some(basis);
        self.way = Way::Whole;
        true
    }

    fn based(&mut self) {
        self.base.clone_from(&self.pixels);
        self.steps.clear();
    }

    fn put(&mut self, picture: Picture, at: [f32; 2], part: (u32, u32), corners: Corners) {
        let Picture { id, version, size, pixels: from, changed } = picture;
        let (left, top) = (at[0].round().max(0.0) as usize, at[1].round().max(0.0) as usize);
        let stride = size.0 as usize;
        let (width, height) = (size.0.min(part.0) as usize, size.1.min(part.1) as usize);
        let area = cut([left, top, left + width, top + height], [0, 0, self.width, self.height]);
        if is_empty(area) || !picture.is_whole() {
            return;
        }
        let what = What::Put { id, version, size, at, part, corners: [corners.top, corners.bottom] };
        let parts = self.step(Step { what, area }, |old| {
            // Everything but the version has to be the same.
            let What::Put { version: before, .. } = *old else { return None };
            if *old
                != (What::Put { id, version: before, size, at, part, corners: [corners.top, corners.bottom] })
            {
                return None;
            }
            let moved = |[x, y, wide, high]: [u32; 4]| {
                let (x, y) = (left + x as usize, top + y as usize);
                [x, y, x + wide as usize, y + high as usize]
            };
            let known = changed.filter(|(since, _)| *since == before);
            let parts = known.map_or(vec![area], |(_, parts)| parts.iter().copied().map(moved).collect());
            let [above, below] =
                [corners.top, corners.bottom].map(|radius| (radius.ceil() as usize).min(height));
            let bottom = top + height;
            let mixed =
                vec![[left, top, left + width, top + above], [left, bottom - below, left + width, bottom]];
            Some(News { parts, mixed })
        });
        let mut line = vec![[0; 4]; width];
        for [first, above, end, below] in parts {
            for y in above..below {
                let row = y - top;
                if !from.read(row * stride * 4, line.as_flattened_mut()) {
                    return;
                }
                let to = &mut self.row(y)[first..end];
                let from_edge = (row as f32 + 0.5, (height - row) as f32 - 0.5);
                let is_round = from_edge.0 < corners.top || from_edge.1 < corners.bottom;
                if !is_round {
                    to.copy_from_slice(&line[first - left..end - left]);
                    continue;
                }
                let radius = if from_edge.0 < corners.top { corners.top } else { corners.bottom };
                let rise = radius - from_edge.0.min(from_edge.1);
                for (column, to) in (first - left..end - left).zip(to) {
                    let side = (column as f32 + 0.5).min(width as f32 - column as f32 - 0.5);
                    let out = if side < radius { (radius - side).hypot(rise) - radius } else { -1.0 };
                    blend(to, line[column], (0.5 - out).clamp(0.0, 1.0));
                }
            }
        }
    }

    fn fill(&mut self, [x, y, width, height]: Rect, color: [u8; 3]) {
        let edge = |at: f32, most: usize| (at.round().max(0.0) as usize).min(most);
        let (left, right) = (edge(x, self.width), edge(x + width, self.width));
        let area = [left, edge(y, self.height), right, edge(y + height, self.height)];
        for [left, top, right, bottom] in self.step(Step { what: What::Fill(color), area }, |_| None) {
            for y in top..bottom {
                self.row(y)[left..right].fill([color[0], color[1], color[2], 255]);
            }
        }
    }

    fn frame(&mut self, rect: Rect, radius: f32, border: f32, line: [u8; 3], fill: [u8; 3]) {
        let [x, y, width, height] = rect;
        let area = self.area([x, y, x + width, y + height]);
        let [left, _, right, _] = area;
        let what = What::Frame { rect, radius, border, line, fill };
        for [first, top, end, bottom] in self.step(Step { what, area }, |_| None) {
            for row in top..bottom {
                let py = row as f32 + 0.5;
                // Only the ends of rows through the middle are not plain.
                let is_plain = py > y + radius && py < y + height - radius;
                let ends = if is_plain { border.ceil() as usize + 1 } else { right };
                let count = right - left;
                for (column, pixel) in (first - left..end - left).zip(&mut self.row(row)[first..end]) {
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
    }

    fn shadow(&mut self, rect: Rect, radius: f32, reach: f32, strength: f32, rows: Range<usize>) {
        let [x, y, width, height] = rect;
        let below = reach * 0.15;
        let [left, top, right, bottom] =
            self.area([x - reach, y - reach, x + width + reach, y + height + reach + below]);
        let area = [left, top.max(rows.start), right, bottom.min(rows.end)];
        let what = What::Shadow { rect, radius, reach, strength };
        for [left, top, right, bottom] in self.step(Step { what, area }, |_| None) {
            for row in top..bottom {
                let py = row as f32 + 0.5;
                let is_beside = py > y + radius && py < y + height - radius;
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

    /// Numbers that look like chance, but are the same each time.
    fn chance(seed: &mut u32, most: u32) -> u32 {
        *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (*seed >> 8) % most
    }

    #[test]
    fn frames_in_parts_look_like_whole_ones() {
        let (width, height) = (90, 70);
        let mut seed = 7;
        let mut page = vec![200; 70 * 50 * 4];
        let bar = |version: u64| vec![version as u8; 90 * 12 * 4];
        let mut parts = Software::default();
        // As the window has it: only what is said to be new is copied.
        let mut window = Vec::new();
        let (mut version, mut bars, mut has_menu, mut in_parts) = (1, 1, false, 0);
        for round in 0..400 {
            let since = version;
            let mut changed: Vec<[u32; 4]> = Vec::new();
            for _ in 0..chance(&mut seed, 4) {
                let (x, y) = (chance(&mut seed, 70), chance(&mut seed, 50));
                let (wide, high) = (1 + chance(&mut seed, 70 - x), 1 + chance(&mut seed, 50 - y));
                let color = chance(&mut seed, 256) as u8;
                for row in y..y + high {
                    page[((row * 70 + x) * 4) as usize..][..wide as usize * 4].fill(color);
                }
                changed.push([x, y, wide, high]);
                version = since + 1;
            }
            bars += u64::from(chance(&mut seed, 9) == 0);
            has_menu ^= chance(&mut seed, 12) == 0;
            let knows = chance(&mut seed, 15) != 0;
            let bar = bar(bars);
            let draw = |canvas: &mut Software| {
                let shadow = [8.0, 14.0, 74.0, 54.0];
                if canvas.begin(1) {
                    canvas.fill([0.0, 0.0, 90.0, 70.0], [30, 60, 90]);
                    canvas.shadow(shadow, 8.0, 7.0, 0.5, 0..70);
                    canvas.frame(shadow, 8.0, 2.0, [9, 9, 9], [250, 250, 250]);
                    canvas.based();
                }
                let top = Picture { id: 1, version: bars, size: (90, 12), pixels: &bar, changed: None };
                canvas.put(top, [0.0; 2], (90, 12), Corners::default());
                canvas.shadow(shadow, 8.0, 7.0, 0.5, 0..14);
                let changed = knows.then_some((since, &changed[..]));
                let picture = Picture { id: 2, version, size: (70, 50), pixels: &page, changed };
                canvas.put(picture, [10.0, 16.0], (70, 50), Corners { top: 0.0, bottom: 6.0 });
                if has_menu {
                    canvas.shadow([30.0, 20.0, 30.0, 30.0], 5.0, 9.0, 0.4, 0..usize::MAX);
                    canvas.frame([30.0, 20.0, 30.0, 30.0], 5.0, 1.0, [1, 2, 3], [240, 240, 240]);
                }
            };
            parts.start((width, height));
            draw(&mut parts);
            if parts.finish() {
                in_parts += 1;
            } else {
                parts.start((width, height));
                draw(&mut parts);
                assert!(parts.finish());
            }
            let mut whole = Software::default();
            whole.start((width, height));
            draw(&mut whole);
            assert!(whole.finish());
            assert!(parts.pixels() == whole.pixels(), "in round {round}");
            window.resize(whole.pixels().len(), 0);
            for [left, top, right, bottom] in parts.changed().iter() {
                for y in top..bottom {
                    let row = (y * 90 + left) * 4..(y * 90 + right) * 4;
                    window[row.clone()].copy_from_slice(&parts.pixels()[row]);
                }
            }
            assert!(window == whole.pixels(), "the window in round {round}");
        }
        assert!(in_parts > 250, "{in_parts}");
    }

    #[test]
    fn other_sizes_and_places_start_over() {
        let mut canvas = Software::default();
        let mut draw = |size, at: f32| {
            canvas.start(size);
            if canvas.begin(1) {
                canvas.based();
            }
            canvas.fill([at, 0.0, 2.0, 2.0], [9; 3]);
            (canvas.finish(), canvas.changed().iter().collect::<Vec<_>>())
        };
        assert_eq!(draw((8, 8), 1.0), (true, vec![[0, 0, 8, 8]]));
        assert_eq!(draw((8, 8), 1.0), (true, vec![]));
        assert!(!draw((8, 8), 2.0).0);
        assert_eq!(draw((8, 8), 2.0), (true, vec![[0, 0, 8, 8]]));
        assert_eq!(draw((8, 9), 2.0), (true, vec![[0, 0, 8, 9]]));
    }

    #[test]
    fn pictures_are_cut_to_the_canvas_and_rounded() {
        let mut canvas = Software::default();
        canvas.start((8, 8));
        let picture =
            Picture { id: 1, version: 1, size: (6, 6), pixels: &vec![255; 6 * 6 * 4], changed: None };
        canvas.put(picture, [4.0, 4.0], (6, 6), Corners::all(3.0));
        let at = |x: usize, y: usize| canvas.pixels()[(y * 8 + x) * 4];
        assert_eq!((at(3, 3), at(7, 7)), (0, 255));
        assert!(at(4, 4) < 80);
    }
}
