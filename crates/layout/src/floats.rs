//! Floats: <https://drafts.csswg.org/css2/visuren.html#floats>

use crate::clamp::{Around, Clamp};
use crate::shapes::Outline;
use spook_css::Clear;
use std::cell::Cell;
use std::rc::Rc;

/// Above everything.
const NOWHERE: [f64; 2] = [f64::NEG_INFINITY; 2];

/// How many places beside a float are tried for a line.
const MAX_STEPS: f32 = 500.0;

/// How many floats are remembered around a box that is kept, and in it.
const MAX_SEEN: usize = 64;

/// What looks for a place beside floats.
#[derive(Clone, Copy, PartialEq)]
enum Seeker {
    Line,
    Float,
    /// A block that floats may not overlap.
    Block,
}

/// Exact enough that boxes come out the same wherever they are on the page.
#[derive(Clone, PartialEq)]
struct FloatBox {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
    /// Which side it sits on.
    on_left: bool,
    /// Whether it is a first letter that is several lines high.
    is_letter: bool,
    /// What lines flow around, relative to the top left corner.
    outline: Option<Rc<Outline>>,
}

impl FloatBox {
    fn moved(&self, [x, y]: [f64; 2]) -> Self {
        let (left, right) = (self.left + x, self.right + x);
        Self { left, top: self.top + y, right, bottom: self.bottom + y, ..self.clone() }
    }
}

/// The floats around a box that mattered to it, and those in it. All places are
/// relative to the box.
pub struct Seen {
    around: Vec<FloatBox>,
    last_top: f64,
    bottoms: [f64; 2],
    added: Added,
}

struct Added {
    boxes: Vec<FloatBox>,
    count: usize,
    last_top: f64,
    bottoms: [f64; 2],
}

/// The floats of one block formatting context, as seen from a box inside it.
/// Coordinates are relative to that box's content area.
pub struct Flow {
    boxes: Vec<FloatBox>,
    /// Where the content area is in the formatting context.
    origin: [f64; 2],
    /// Floats never go above earlier ones.
    last_top: f64,
    /// This many floats end above `last_top`.
    settled: usize,
    /// The lowest edges of the floats on the left and right.
    bottoms: [f64; 2],
    /// The same for just those that were placed while this is watched.
    new_bottoms: [f64; 2],
    /// How many floats were placed.
    placed: usize,
    /// The highest place that was asked about.
    asked: Cell<f64>,
    /// Set if only some of the content shows.
    pub clamp: Option<Clamp>,
    /// How wide boxes are that go across all columns, if there are any.
    pub span: Option<f32>,
}

/// What was asked and placed before some box.
pub struct Watch {
    asked: f64,
    placed: usize,
    boxes: usize,
    last_top: f64,
    bottoms: [f64; 2],
    new_bottoms: [f64; 2],
}

impl Default for Flow {
    fn default() -> Self {
        Self {
            boxes: Vec::new(),
            origin: [0.0; 2],
            last_top: f64::NEG_INFINITY,
            settled: 0,
            bottoms: NOWHERE,
            new_bottoms: NOWHERE,
            placed: 0,
            asked: Cell::new(f64::INFINITY),
            clamp: None,
            span: None,
        }
    }
}

/// The edges of what floats leave free in a content area of `width`, as an error
/// if that is less than needed.
pub fn room_beside([left, right]: [f32; 2], needed: f32, width: f32) -> Result<[f32; 2], [f32; 2]> {
    // A box may stick out of the content area if no float is there.
    let open = left <= 0.0 && right >= needed;
    let (left, right) = (left.max(0.0), right.min(width));
    if open || right - left >= needed - 0.01 { Ok([left, right]) } else { Err([left, right]) }
}

impl Flow {
    /// Moves to a content area at this offset. The result undoes that.
    pub fn enter(&mut self, x: f32, y: f32) -> [f64; 2] {
        let before = self.origin;
        self.origin = [before[0] + f64::from(x), before[1] + f64::from(y)];
        before
    }

    pub fn leave(&mut self, before: [f64; 2]) {
        self.origin = before;
    }

    /// Whether content no longer shows, as there was enough of it.
    pub fn is_done(&self) -> bool {
        self.clamp.as_ref().is_some_and(|clamp| clamp.done)
    }

    /// Tells about a box with this content area, if anyone wants to know. The
    /// limits are those of its height.
    pub fn enter_clamped(&mut self, limits: [f32; 2], inset: f32, margin: f32, trims: bool) -> bool {
        let limits = limits.map(|height| height + self.origin[1] as f32);
        let clamp = self.clamp.as_mut();
        clamp.map(|clamp| clamp.enter(Around { limits, inset, margin, trims })).is_some()
    }

    /// Takes note of a line that ends at `bottom`.
    pub fn line(&mut self, bottom: f32) {
        let bottom = bottom + self.origin[1] as f32;
        if let Some(clamp) = &mut self.clamp {
            clamp.line(bottom);
        }
    }

    /// Takes note of a block that ends at `bottom`, if there has been no line
    /// since `progress`.
    pub fn block(&mut self, bottom: f32, progress: u32) {
        let bottom = bottom + self.origin[1] as f32;
        if let Some(clamp) = self.clamp.as_mut().filter(|clamp| clamp.progress() == progress) {
            clamp.block(bottom);
        }
    }

    /// The same for a block that takes no room.
    pub fn empty(&mut self, bottom: f32) {
        let bottom = bottom + self.origin[1] as f32;
        if let Some(clamp) = &mut self.clamp {
            clamp.empty(bottom);
        }
    }

    /// Whether there are no floats at all.
    pub fn is_empty(&self) -> bool {
        self.boxes.is_empty()
    }

    fn ask(&self, y: f64) {
        self.asked.set(self.asked.get().min(y));
    }

    fn reaches(&self, y: f64) -> bool {
        self.bottoms[0].max(self.bottoms[1]).max(self.last_top) > y
    }

    /// Whether no float matters to anything from `y` on.
    pub fn is_clear(&self, y: f32) -> bool {
        let y = f64::from(y) + self.origin[1];
        self.ask(y);
        !self.reaches(y)
    }

    /// Starts to take note of the places that are asked about.
    pub fn watch(&mut self) -> Watch {
        Watch {
            asked: self.asked.replace(f64::INFINITY),
            placed: self.placed,
            boxes: self.boxes.len(),
            last_top: self.last_top,
            bottoms: self.bottoms,
            new_bottoms: std::mem::replace(&mut self.new_bottoms, NOWHERE),
        }
    }

    /// Where the highest place is that was asked about since then, and the
    /// floats that mattered or were added, if there are any. `None` if those are
    /// too many.
    pub fn finish(&mut self, before: Watch) -> Option<(f64, Option<Box<Seen>>)> {
        let asked = self.asked.get();
        self.ask(before.asked);
        let bottoms = self.new_bottoms;
        self.new_bottoms = lower(bottoms, before.new_bottoms);
        let [x, y] = self.origin;
        let count = self.placed - before.placed;
        let reached = before.bottoms[0].max(before.bottoms[1]).max(before.last_top);
        if count == 0 && reached <= asked {
            return Some((asked - y, None));
        }
        let old = &self.boxes[..before.boxes];
        let around: Vec<_> = old.iter().filter(|b| b.bottom > asked).take(MAX_SEEN + 1).collect();
        let new = &self.boxes[before.boxes..];
        if around.len().max(new.len()) > MAX_SEEN {
            return None;
        }
        let moved = |b: &FloatBox| b.moved([-x, -y]);
        let seen = Seen {
            around: around.into_iter().map(moved).collect(),
            last_top: below(before.last_top, asked) - y,
            bottoms: before.bottoms.map(|bottom| below(bottom, asked) - y),
            added: Added {
                boxes: new.iter().map(moved).collect(),
                count,
                last_top: self.last_top - y,
                bottoms: bottoms.map(|bottom| bottom - y),
            },
        };
        Some((asked - y, Some(seen.into())))
    }

    /// Whether a box would find the same floats here.
    pub fn is_same(&self, asked: f64, seen: Option<&Seen>) -> bool {
        let [x, y] = self.origin;
        let asked = asked + y;
        self.ask(asked);
        let Some(seen) = seen else { return !self.reaches(asked) };
        let around = self.boxes.iter().filter(|b| b.bottom > asked);
        below(self.last_top, asked) - y == seen.last_top
            && self.bottoms.map(|bottom| below(bottom, asked) - y) == seen.bottoms
            && around.map(|b| b.moved([-x, -y])).eq(seen.around.iter().cloned())
    }

    /// Adds the floats that are in a box.
    pub fn add(&mut self, seen: &Seen) {
        let ([x, y], added) = (self.origin, &seen.added);
        if added.count == 0 {
            return;
        }
        self.boxes.extend(added.boxes.iter().map(|b| b.moved([x, y])));
        self.placed += added.count;
        self.last_top = added.last_top + y;
        let bottoms = added.bottoms.map(|bottom| bottom + y);
        self.bottoms = lower(self.bottoms, bottoms);
        self.new_bottoms = lower(self.new_bottoms, bottoms);
        self.settle();
    }

    fn settle(&mut self) {
        while self.boxes.get(self.settled).is_some_and(|b| b.bottom <= self.last_top) {
            self.settled += 1;
        }
    }

    /// Floats that reach below `y`. Places of boxes are less exact than those of
    /// floats, so both are compared like that. What starts right where a float
    /// ends is not beside it.
    fn near(&self, y: f32) -> impl Iterator<Item = &FloatBox> {
        let dy = self.origin[1];
        let place = f64::from(y) + dy;
        self.ask(place);
        let skipped = if place >= self.last_top { self.settled } else { 0 };
        self.boxes[skipped..].iter().filter(move |b| (b.bottom - dy) as f32 > y)
    }

    /// The nearest edges of floats on the left and right between `y` and
    /// `y + height`, infinitely far if there are none. Only lines go around
    /// the outlines of floats, and blocks overlap no margin box without any width.
    fn edges(&self, y: f32, height: f32, seeker: Seeker) -> (f32, f32) {
        let [x, dy] = self.origin;
        let (mut left, mut right) = (f64::NEG_INFINITY, f64::INFINITY);
        let end = y + height.max(0.01);
        let near = self.near(y).filter(|b| ((b.top - dy) as f32) < end);
        let (y, height) = (f64::from(y) + dy, f64::from(height));
        for float in near {
            let (mut start, mut end) = (float.left, float.right);
            if seeker == Seeker::Block && end <= start {
                continue;
            }
            if let Some(outline) = float.outline.as_ref().filter(|_| seeker == Seeker::Line) {
                let band = [y - float.top, y + height - float.top].map(|y| y as f32);
                let Some([from, to]) = outline.reach(band) else { continue };
                // It cannot make the float larger.
                (start, end) = (start.max(float.left + f64::from(from)), end.min(float.left + f64::from(to)));
            }
            if float.on_left {
                left = left.max(end - x);
            } else {
                right = right.min(start - x);
            }
        }
        (left as f32, right as f32)
    }

    /// The left and right edge of what is free in a content area of `width`.
    pub fn free(&self, y: f32, height: f32, width: f32) -> (f32, f32) {
        let (left, right) = self.edges(y, height, Seeker::Line);
        (left.max(0.0), right.min(width))
    }

    /// The next place below `y` where there may be more room.
    pub fn next(&self, y: f32) -> Option<f32> {
        let dy = self.origin[1];
        self.near(y).map(|b| (b.bottom - dy) as f32).min_by(f32::total_cmp)
    }

    /// The same for lines, which may get more room beside a float too.
    fn next_line(&self, y: f32) -> Option<f32> {
        let dy = self.origin[1];
        let next = |float: &FloatBox| match (float.bottom - dy) as f32 {
            // Pixel by pixel, or faster if that would take long.
            bottom if float.outline.is_some() && (float.top - dy) as f32 <= y => {
                let step = ((float.bottom - float.top) as f32 / MAX_STEPS).max(1.0);
                (y + step).min(bottom)
            }
            bottom => bottom,
        };
        self.near(y).map(next).min_by(f32::total_cmp)
    }

    /// The highest place at or below `y` with room for a block of this size that
    /// floats may not overlap. Also returns the edges of that room, or `None` if
    /// there is no float beside it.
    pub fn fit(&self, y: f32, size: [f32; 2], width: f32) -> (f32, Option<[f32; 2]>) {
        let (y, left, right) = self.find(y, size, width, Seeker::Block);
        let edges = self.edges(y, size[1], Seeker::Block);
        let is_beside = edges != (f32::NEG_INFINITY, f32::INFINITY);
        (y, is_beside.then_some([left, right]))
    }

    /// The same for a line.
    pub fn fit_line(&self, y: f32, size: [f32; 2], width: f32) -> (f32, f32, f32) {
        self.find(y, size, width, Seeker::Line)
    }

    fn find(&self, mut y: f32, [needed, height]: [f32; 2], width: f32, seeker: Seeker) -> (f32, f32, f32) {
        loop {
            let (left, right) = self.edges(y, height, seeker);
            let (left, right) = match room_beside([left, right], needed, width) {
                Ok([left, right]) => return (y, left, right),
                Err([left, right]) => (left, right),
            };
            let next = if seeker == Seeker::Line { self.next_line(y) } else { self.next(y) };
            match next {
                Some(next) if next > y => y = next,
                _ => return (y, left, right),
            }
        }
    }

    /// Finds a place for a new float at or below `y`, and returns the top left
    /// corner of its margin box. `width` is that of the content area.
    pub fn place(
        &mut self,
        y: f32,
        size: [f32; 2],
        width: f32,
        on_left: bool,
        outline: Option<Rc<Outline>>,
    ) -> [f32; 2] {
        let dy = self.origin[1];
        // Nothing is beside a letter on the same side but text.
        let y = self.below_letters(y, Some(on_left)).max((self.last_top - dy) as f32);
        self.place_at(y, (size, 0.0), width, on_left, outline)
    }

    /// The same for a first letter that is several lines high, which stays on its
    /// line, next to all of the floats before it:
    /// <https://drafts.csswg.org/css-inline-3/#initial-letter-floats>
    pub fn place_letter(&mut self, y: f32, size: [f32; 2], width: f32, on_left: bool) -> [f32; 2] {
        let last_top = self.last_top;
        let place = self.place_at(y, (size, size[1]), width, on_left, None);
        self.last_top = self.last_top.max(last_top);
        if let Some(last) = self.boxes.last_mut().filter(|_| size[1] > 0.0) {
            last.is_letter = true;
        }
        place
    }

    /// There has to be room for the width, and as far down as `tall`.
    fn place_at(
        &mut self,
        y: f32,
        (size, tall): ([f32; 2], f32),
        width: f32,
        on_left: bool,
        outline: Option<Rc<Outline>>,
    ) -> [f32; 2] {
        let [dx, dy] = self.origin;
        self.ask(f64::from(y) + dy);
        let (y, left, right) = self.find(y, [size[0], tall], width, Seeker::Float);
        let x = if on_left { left } else { right - size[0] };
        let (left, top) = (f64::from(x) + dx, f64::from(y) + dy);
        let (right, bottom) = (left + f64::from(size[0]), top + f64::from(size[1]));
        self.last_top = top;
        self.placed += 1;
        for bottoms in [&mut self.bottoms, &mut self.new_bottoms] {
            let lowest = &mut bottoms[usize::from(!on_left)];
            *lowest = lowest.max(bottom);
        }
        // One without any height is in nobody's way.
        if size[1] > 0.0 {
            self.boxes.push(FloatBox { left, top, right, bottom, on_left, is_letter: false, outline });
        }
        self.settle();
        [x, y]
    }

    /// The first place from `y` on that is not beside such a letter, on one side or
    /// on both:
    /// <https://drafts.csswg.org/css-inline-3/#short-para-initial-letter>
    pub fn below_letters(&self, y: f32, on_left: Option<bool>) -> f32 {
        let dy = self.origin[1];
        let is_there =
            |float: &&FloatBox| float.is_letter && on_left.is_none_or(|left| left == float.on_left);
        self.near(y).filter(is_there).map(|float| (float.bottom - dy) as f32).fold(y, f32::max)
    }

    /// How far the floats on the left and right reach below `y`. Negative
    /// infinity if none does.
    pub fn ends(&self, y: f32) -> [f32; 2] {
        let dy = self.origin[1];
        self.ask(f64::from(y) + dy);
        let from = |bottom: f32| if bottom > y { bottom - y } else { f32::NEG_INFINITY };
        self.bottoms.map(|bottom| from((bottom - dy) as f32))
    }

    /// Where the floats that a box at `y` has to clear end, if that is below.
    pub fn end(&self, clear: Clear, y: f32) -> Option<f32> {
        let [left, right] = self.bottoms;
        let bottom = match (clear.left, clear.right) {
            (true, true) => left.max(right),
            (true, false) => left,
            (false, true) => right,
            (false, false) => return None,
        };
        self.ask(f64::from(y) + self.origin[1]);
        let bottom = (bottom - self.origin[1]) as f32;
        (bottom > y).then_some(bottom)
    }
}

/// A place, if it is below another one.
fn below(place: f64, y: f64) -> f64 {
    if place > y { place } else { f64::NEG_INFINITY }
}

fn lower(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [a[0].max(b[0]), a[1].max(b[1])]
}
