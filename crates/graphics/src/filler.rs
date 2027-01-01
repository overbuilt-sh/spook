//! Fills paths with one color, which is most of what charts and text on a
//! `<canvas>` are. Each pixel has four rows of four points. How many of them are
//! in the path is how much of the color the pixel gets.

use std::cell::RefCell;
use tiny_skia::{Mask, Path, PathSegment, Pixmap, Point};

/// How many points a pixel has each way.
const FINE: usize = 4;
/// What one of them adds, out of 255 for all.
const ONE: i32 = 16;
/// How far lines may be from the curve that they stand for, in pixels.
const TOLERANCE: f32 = 0.03;
const MAX_LINES: f32 = 256.0;
/// Places across have this many bits behind the point.
const BITS: u32 = 16;

/// A line that goes down, along the rows of points that it crosses.
#[derive(Clone, Copy)]
struct Edge {
    first: usize,
    /// The row after the last one.
    end: usize,
    /// Where it crosses the row that comes next.
    x: i64,
    step: i64,
    /// 1 if the path goes down here, and -1 if it goes up.
    turn: i32,
}

impl Edge {
    /// How many points of a row are left of it.
    fn column(&self, limit: i64) -> usize {
        ((self.x + (1 << (BITS - 1)) - 1) >> BITS).clamp(0, limit) as usize
    }
}

/// Pixels in a row that get the same.
#[derive(Clone, Copy)]
struct Run {
    from: usize,
    to: usize,
    cover: u32,
}

/// What a fill needs, kept for the next one.
#[derive(Default)]
struct Filler {
    edges: Vec<Edge>,
    /// Those that cross the row at hand, from left to right.
    open: Vec<Edge>,
    /// How much more each pixel of a row gets than the one before.
    changes: Vec<i32>,
    runs: Vec<Run>,
}

thread_local! {
    static FILLER: RefCell<Filler> = RefCell::default();
}

/// Fills a path in pixels, on top of what is there. The color has its alpha
/// multiplied in.
pub fn fill(pixels: &mut Pixmap, path: &Path, even_odd: bool, color: [u8; 4], clip: Option<&Mask>) {
    let size = [pixels.width() as usize, pixels.height() as usize];
    let clip = clip.map(Mask::data);
    let rows = pixels.data_mut();
    FILLER.with_borrow_mut(|filler| {
        filler.take_in(path, size);
        filler.sweep(even_odd, size, |row, runs| {
            let part = row * size[0]..(row + 1) * size[0];
            let pixels = &mut rows[part.start * 4..part.end * 4];
            put(pixels.as_chunks_mut::<4>().0, runs, color, clip.map(|clip| &clip[part]));
        });
    });
}

impl Filler {
    /// Makes edges of a path, with all of its parts closed.
    fn take_in(&mut self, path: &Path, size: [usize; 2]) {
        self.edges.clear();
        let (mut start, mut from) = (Point::zero(), Point::zero());
        for segment in path.segments() {
            match segment {
                PathSegment::MoveTo(to) => {
                    self.line(from, start, size);
                    (start, from) = (to, to);
                }
                PathSegment::LineTo(to) => {
                    self.line(from, to, size);
                    from = to;
                }
                PathSegment::QuadTo(a, to) => {
                    let count = lines(bend(from, a, to) / 4.0);
                    self.curve(from, to, count, size, |t| {
                        let s = 1.0 - t;
                        mix([(s * s, from), (2.0 * s * t, a), (t * t, to)])
                    });
                    from = to;
                }
                PathSegment::CubicTo(a, b, to) => {
                    let count = lines(bend(from, a, b).max(bend(a, b, to)) * 0.75);
                    self.curve(from, to, count, size, |t| {
                        let s = 1.0 - t;
                        let (near, far) = (3.0 * s * s * t, 3.0 * s * t * t);
                        mix([(s * s * s, from), (near, a), (far, b), (t * t * t, to)])
                    });
                    from = to;
                }
                PathSegment::Close => {
                    self.line(from, start, size);
                    from = start;
                }
            }
        }
        self.line(from, start, size);
        self.edges.sort_unstable_by_key(|edge| edge.first);
    }

    fn curve(&mut self, from: Point, to: Point, count: usize, size: [usize; 2], at: impl Fn(f32) -> Point) {
        let mut last = from;
        for index in 1..count {
            let next = at(index as f32 / count as f32);
            self.line(last, next, size);
            last = next;
        }
        self.line(last, to, size);
    }

    fn line(&mut self, from: Point, to: Point, [_, height]: [usize; 2]) {
        let (high, low, turn) = if from.y < to.y { (from, to, 1) } else { (to, from, -1) };
        let fine = |length: f32| f64::from(length) * FINE as f64;
        let (top, bottom) = (fine(high.y), fine(low.y));
        // The points are in the middle of their rows.
        let limit = (height * FINE) as f64;
        let row = |y: f64| (y - 0.5).ceil().clamp(0.0, limit) as usize;
        let (first, end) = (row(top), row(bottom));
        if first >= end {
            return;
        }
        let step = (fine(low.x) - fine(high.x)) / (bottom - top);
        let x = fine(high.x) + (first as f64 + 0.5 - top) * step;
        let fixed = |length: f64| (length * f64::from(1_u32 << BITS)).round() as i64;
        self.edges.push(Edge { first, end, x: fixed(x), step: fixed(step), turn });
    }

    /// Hands out each row of pixels that the path is on.
    fn sweep(&mut self, even_odd: bool, [width, height]: [usize; 2], mut put: impl FnMut(usize, &[Run])) {
        let Self { edges, open, changes, runs } = self;
        let limit = (width * FINE) as i64;
        open.clear();
        changes.clear();
        changes.resize(width + 2, 0);
        let mut waiting = edges.iter().copied().peekable();
        let Some(first) = waiting.peek() else { return };
        let mut row = first.first / FINE;
        while row < height {
            if open.is_empty() {
                match waiting.peek() {
                    Some(next) => row = row.max(next.first / FINE),
                    None => return,
                }
            }
            // As long as all lines go straight down, rows are the same.
            let mut is_same = true;
            let (mut left, mut right) = (width, 0);
            for line in row * FINE..(row + 1) * FINE {
                let before = open.len();
                open.retain(|edge| edge.end > line);
                is_same &= open.len() == before || line == row * FINE;
                while let Some(edge) = waiting.next_if(|edge| edge.first == line) {
                    is_same &= line == row * FINE;
                    open.push(edge);
                }
                // They are nearly in order from the row before.
                for index in 1..open.len() {
                    let edge = open[index];
                    let mut at = index;
                    while at > 0 && open[at - 1].x > edge.x {
                        open[at] = open[at - 1];
                        at -= 1;
                    }
                    open[at] = edge;
                }
                // All points together are 255 and not 256.
                let whole = ONE * FINE as i32 - i32::from(line % FINE == FINE - 1);
                let (mut winding, mut start) = (0, 0);
                for edge in open.iter_mut() {
                    let was_in = is_in(winding, even_odd);
                    winding += edge.turn;
                    if was_in != is_in(winding, even_odd) {
                        let column = edge.column(limit);
                        if !was_in {
                            start = column;
                        } else if start < column {
                            let mut change = |column: usize, sign: i32| {
                                let (pixel, part) = (column / FINE, (column % FINE) as i32);
                                let own = if part == 0 { whole } else { ONE * (FINE as i32 - part) };
                                changes[pixel] += sign * own;
                                changes[pixel + 1] += sign * (whole - own);
                            };
                            change(start, 1);
                            change(column, -1);
                            (left, right) = (left.min(start / FINE), right.max(column / FINE + 1));
                        }
                    }
                    is_same &= edge.step == 0;
                    edge.x += edge.step;
                }
            }
            let last = if is_same {
                let end = open.iter().map(|edge| edge.end).min().unwrap_or(0);
                let end = waiting.peek().map_or(end, |next| end.min(next.first));
                (end / FINE).clamp(row + 1, height)
            } else {
                row + 1
            };
            if left < right {
                runs.clear();
                let (mut cover, mut from) = (0, left);
                for (index, change) in changes.iter_mut().enumerate().take(right + 1).skip(left) {
                    if *change != 0 {
                        if cover > 0 {
                            runs.push(Run { from, to: index.min(width), cover: cover as u32 });
                        }
                        (from, cover) = (index, cover + std::mem::take(change));
                    }
                }
                (row..last).for_each(|row| put(row, runs));
            }
            row = last;
        }
    }
}

fn is_in(winding: i32, even_odd: bool) -> bool {
    if even_odd { winding % 2 != 0 } else { winding != 0 }
}

/// How far the middle point is from where it would be on a straight line, twice.
fn bend(a: Point, b: Point, c: Point) -> f32 {
    (a.x - 2.0 * b.x + c.x).hypot(a.y - 2.0 * b.y + c.y)
}

/// How many lines a curve takes that is this far from a single one.
fn lines(distance: f32) -> usize {
    (distance / TOLERANCE).sqrt().ceil().clamp(1.0, MAX_LINES) as usize
}

fn mix<const N: usize>(parts: [(f32, Point); N]) -> Point {
    let sum = |of: fn(&Point) -> f32| parts.iter().map(|(share, point)| share * of(point)).sum();
    Point::from_xy(sum(|point| point.x), sum(|point| point.y))
}

/// Two channels at once, each of them times a number up to 255, over 255.
fn times(pair: u32, by: u32) -> u32 {
    const LOW: u32 = 0x00ff_00ff;
    ((pair * by + LOW) >> 8) & LOW
}

/// The same for all four.
fn scaled(pixel: u32, by: u32) -> u32 {
    times(pixel & 0x00ff_00ff, by) | times((pixel >> 8) & 0x00ff_00ff, by) << 8
}

fn put(pixels: &mut [[u8; 4]], runs: &[Run], color: [u8; 4], clip: Option<&[u8]>) {
    let color = u32::from_le_bytes(color);
    for Run { from, to, cover } in runs.iter().copied() {
        let pixels = &mut pixels[from..to];
        let Some(clip) = clip else {
            over(pixels, if cover == 255 { color } else { scaled(color, cover) });
            continue;
        };
        // Most clips are rectangles, with long parts that are the same.
        let mut left = pixels;
        for part in clip[from..to].chunk_by(|a, b| a == b) {
            let (now, later) = left.split_at_mut(part.len());
            left = later;
            if part[0] > 0 {
                over(now, scaled(scaled(color, part[0].into()), cover));
            }
        }
    }
}

/// Puts a color on top of pixels.
fn over(pixels: &mut [[u8; 4]], color: u32) {
    let rest = 255 - (color >> 24);
    if rest == 0 {
        pixels.fill(color.to_le_bytes());
    } else if color > 0 {
        for pixel in pixels {
            *pixel = (color + scaled(u32::from_le_bytes(*pixel), rest)).to_le_bytes();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tiny_skia::{Color, FillRule, Paint, PathBuilder, Transform};

    /// Numbers that look random, and are the same each time.
    fn numbers(mut seed: u32) -> impl FnMut(f32) -> f32 {
        move |limit| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1 << 24) as f32 * limit
        }
    }

    /// The most that a channel of a pixel differs from what another rasterizer
    /// makes of it, and how many differ by more than a little.
    fn difference(path: &Path, even_odd: bool, color: [u8; 4], clip: Option<&Mask>) -> (u8, usize) {
        let [r, g, b, a] = color;
        let mut theirs = Pixmap::new(50, 40).unwrap();
        theirs.fill(Color::from_rgba8(90, 140, 20, 190));
        let mut mine = theirs.clone();
        let mut paint = Paint { anti_alias: true, ..Paint::default() };
        paint.set_color_rgba8(r, g, b, a);
        let rule = if even_odd { FillRule::EvenOdd } else { FillRule::Winding };
        theirs.fill_path(path, &paint, rule, Transform::identity(), clip);
        let ink = Color::from_rgba8(r, g, b, a).premultiply().to_color_u8();
        fill(&mut mine, path, even_odd, [ink.red(), ink.green(), ink.blue(), ink.alpha()], clip);
        let all = mine.data().iter().zip(theirs.data()).map(|(a, b)| a.abs_diff(*b));
        (all.clone().max().unwrap(), all.filter(|by| *by > 3).count())
    }

    #[test]
    fn shapes_of_lines_look_as_from_another_rasterizer() {
        let mut next = numbers(7);
        let mut clip = Mask::new(50, 40).unwrap();
        let part = PathBuilder::from_rect(tiny_skia::Rect::from_ltrb(5.5, 3.25, 44.0, 33.5).unwrap());
        clip.fill_path(&part, FillRule::Winding, true, Transform::identity());
        let mut off = 0;
        for round in 0..600 {
            let mut path = PathBuilder::new();
            for _ in 0..=round % 3 {
                path.move_to(next(70.0) - 10.0, next(60.0) - 10.0);
                (0..2 + round % 5).for_each(|_| path.line_to(next(70.0) - 10.0, next(60.0) - 10.0));
            }
            let path = path.finish().unwrap();
            let color = [next(256.0) as u8, next(256.0) as u8, next(256.0) as u8, next(256.0) as u8];
            off += difference(&path, round % 2 == 0, color, (round % 4 > 1).then_some(&clip)).1;
        }
        // Points that are right on a line can be on either side of it.
        assert!(off < 600 * 20, "{off} channels are not as they should be");
    }

    #[test]
    fn rectangles_are_exactly_as_from_another_rasterizer() {
        let mut next = numbers(3);
        for round in 0..400 {
            // On whole points, and then not.
            let mut at = |limit: f32| {
                let at = next(limit);
                if round % 2 == 0 { (at * 4.0).round() / 4.0 } else { at }
            };
            let (x, y) = (at(50.0), at(40.0));
            let Some(rect) = tiny_skia::Rect::from_ltrb(x, y, x + at(30.0), y + at(30.0)) else { continue };
            let most = difference(&PathBuilder::from_rect(rect), false, [200, 20, 90, 255], None);
            assert!(most.0 <= 1, "{rect:?} is off by {}", most.0);
        }
    }

    #[test]
    fn circles_have_the_right_area() {
        for radius in [1.5_f32, 3.0, 11.0, 19.0] {
            let mut pixels = Pixmap::new(40, 40).unwrap();
            fill(&mut pixels, &PathBuilder::from_circle(20.0, 20.0, radius).unwrap(), false, [255; 4], None);
            let area: f32 = pixels.pixels().iter().map(|pixel| f32::from(pixel.alpha()) / 255.0).sum();
            let right = std::f32::consts::PI * radius * radius;
            assert!((area - right).abs() < 0.02 * right + 0.3, "{radius}: {area} is not {right}");
        }
    }

    #[test]
    fn what_is_outside_of_the_pixels_does_no_harm() {
        let mut pixels = Pixmap::new(8, 8).unwrap();
        let rect = tiny_skia::Rect::from_ltrb(-900.0, -900.0, 900.0, 900.0).unwrap();
        fill(&mut pixels, &PathBuilder::from_rect(rect), false, [0, 0, 255, 255], None);
        assert!(pixels.pixels().iter().all(|pixel| pixel.blue() == 255 && pixel.alpha() == 255));
        let before = pixels.clone();
        for [x, y] in [[20.0, 0.0], [-20.0, 0.0], [0.0, 20.0], [0.0, -20.0]] {
            let rect = tiny_skia::Rect::from_xywh(x, y, 8.0, 8.0).unwrap();
            fill(&mut pixels, &PathBuilder::from_rect(rect), false, [255; 4], None);
        }
        assert!(pixels == before);
    }
}
