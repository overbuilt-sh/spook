//! Puts the parts of a window together, with the graphics card or without.
//!
//! This is the only crate that knows of the card, and only the browser's own
//! process uses it. See `docs/decisions/0021-graphics-card.md`.

mod card;
mod parts;
mod screen;
mod software;

pub use card::{Card, Recording};
pub use parts::{Area, Parts, Past};
pub use screen::{Report, Screen};
pub use software::Software;

use std::borrow::Cow;
use std::ops::Range;

/// `[x, y, width, height]` in device pixels.
pub type Rect = [f32; 4];

/// How round the corners are: at the top and at the bottom.
#[derive(Clone, Copy, Debug, Default)]
pub struct Corners {
    pub top: f32,
    pub bottom: f32,
}

impl Corners {
    pub fn all(radius: f32) -> Self {
        Self { top: radius, bottom: radius }
    }
}

/// Bytes of pixels, wherever they are. Somebody else may still change them.
pub trait Pixels {
    /// How many there are.
    fn count(&self) -> usize;

    /// Copies those from one on. Returns whether they are there.
    fn read(&self, at: usize, to: &mut [u8]) -> bool;

    /// The first ones, if they are there.
    fn first(&self, count: usize) -> Option<Cow<'_, [u8]>> {
        let mut all = vec![0; count];
        self.read(0, &mut all).then_some(all.into())
    }
}

impl Pixels for Vec<u8> {
    fn count(&self) -> usize {
        self.len()
    }

    fn read(&self, at: usize, to: &mut [u8]) -> bool {
        let from = at.checked_add(to.len()).and_then(|end| self.get(at..end));
        from.map(|from| to.copy_from_slice(from)).is_some()
    }

    fn first(&self, count: usize) -> Option<Cow<'_, [u8]>> {
        self.get(..count).map(Cow::Borrowed)
    }
}

/// Pixels that somebody drew, as tightly packed RGBA without transparency.
#[derive(Clone, Copy)]
pub struct Picture<'a> {
    /// What it is, for as long as it is shown.
    pub id: u64,
    /// Another number for each time that it was drawn again.
    pub version: u64,
    pub size: (u32, u32),
    pub pixels: &'a dyn Pixels,
    /// Where it is different from a version before, as `[left, top, width,
    /// height]`, if that is known.
    pub changed: Option<(u64, &'a [[u32; 4]])>,
}

impl Picture<'_> {
    fn is_whole(&self) -> bool {
        let [width, height] = [self.size.0, self.size.1].map(|side| side as usize);
        let length = width.checked_mul(height).and_then(|count| count.checked_mul(4));
        width > 0 && height > 0 && length.is_some_and(|length| length <= self.pixels.count())
    }
}

/// Something that a window is put together on, from the back to the front.
pub trait Canvas {
    /// Starts with the part that is the same for as long as `basis` is. Returns
    /// whether that has to be drawn, which [`Self::based`] ends.
    fn begin(&mut self, basis: u64) -> bool;

    fn based(&mut self);

    /// Copies the top left part of a picture to a place, with round corners.
    fn put(&mut self, picture: Picture, at: [f32; 2], part: (u32, u32), corners: Corners);

    fn fill(&mut self, rect: Rect, color: [u8; 3]);

    /// Fills a rounded box with a border.
    fn frame(&mut self, rect: Rect, radius: f32, border: f32, line: [u8; 3], fill: [u8; 3]);

    /// Darkens what is around a box a little, as if that floated, but only in
    /// these rows of pixels.
    fn shadow(&mut self, rect: Rect, radius: f32, reach: f32, strength: f32, rows: Range<usize>);
}
