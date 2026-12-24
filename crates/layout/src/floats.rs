//! Floats: <https://drafts.csswg.org/css2/visuren.html#floats>

use crate::clamp::{Around, Clamp};
use crate::shapes::Outline;
use spook_css::Clear;
use std::cell::Cell;
use std::rc::Rc;

/// How many places beside a float are tried for a line.
const MAX_STEPS: f32 = 500.0;

struct FloatBox {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
    /// Which side it sits on.
    on_left: bool,
    /// What lines flow around, relative to the top left corner.
    outline: Option<Rc<Outline>>,
}

/// The floats of one block formatting context, as seen from a box inside it.
/// Coordinates are relative to that box's content area.
pub struct Flow {
    boxes: Vec<FloatBox>,
    /// Where the content area is in the formatting context.
    origin: [f32; 2],
    /// Floats never go above earlier ones.
    last_top: f32,
    /// This many floats end above `last_top`.
    settled: usize,
    /// The lowest edges of the floats on the left and right.
    bottoms: [f32; 2],
    /// How many floats were placed.
    placed: usize,
    /// The highest place that was asked about.
    asked: Cell<f32>,
    /// Set if only some of the content shows.
    pub clamp: Option<Clamp>,
    /// How wide boxes are that go across all columns, if there are any.
    pub span: Option<f32>,
}

/// What was asked and placed before some box.
pub struct Watch {
    asked: f32,
    placed: usize,
}

impl Default for Flow {
    fn default() -> Self {
        Self {
            boxes: Vec::new(),
            origin: [0.0; 2],
            last_top: f32::NEG_INFINITY,
            settled: 0,
            bottoms: [f32::NEG_INFINITY; 2],
            placed: 0,
            asked: Cell::new(f32::INFINITY),
            clamp: None,
            span: None,
        }
    }
}

impl Flow {
    /// Moves to a content area at this offset. The result undoes that.
    pub fn enter(&mut self, x: f32, y: f32) -> [f32; 2] {
        let before = self.origin;
        self.origin = [before[0] + x, before[1] + y];
        before
    }

    pub fn leave(&mut self, before: [f32; 2]) {
        self.origin = before;
    }

    /// Whether content no longer shows, as there was enough of it.
    pub fn is_done(&self) -> bool {
        self.clamp.as_ref().is_some_and(|clamp| clamp.done)
    }

    /// Tells about a box with this content area, if anyone wants to know. The
    /// limits are those of its height.
    pub fn enter_clamped(&mut self, limits: [f32; 2], inset: f32, margin: f32) -> bool {
        let limits = limits.map(|height| height + self.origin[1]);
        let clamp = self.clamp.as_mut();
        clamp.map(|clamp| clamp.enter(Around { limits, inset, margin })).is_some()
    }

    /// Takes note of a line that ends at `bottom`.
    pub fn line(&mut self, bottom: f32) {
        let bottom = bottom + self.origin[1];
        if let Some(clamp) = &mut self.clamp {
            clamp.line(bottom);
        }
    }

    /// Takes note of a block that ends at `bottom`, if there has been no line
    /// since `progress`.
    pub fn block(&mut self, bottom: f32, progress: u32) {
        let bottom = bottom + self.origin[1];
        if let Some(clamp) = self.clamp.as_mut().filter(|clamp| clamp.progress() == progress) {
            clamp.block(bottom);
        }
    }

    /// Whether there are no floats at all.
    pub fn is_empty(&self) -> bool {
        self.boxes.is_empty()
    }

    fn ask(&self, y: f32) {
        self.asked.set(self.asked.get().min(y));
    }

    fn reaches(&self, y: f32) -> bool {
        self.bottoms[0].max(self.bottoms[1]).max(self.last_top) > y
    }

    /// Whether no float matters to anything from `y` on.
    pub fn is_clear(&self, y: f32) -> bool {
        let y = y + self.origin[1];
        self.ask(y);
        !self.reaches(y)
    }

    /// Starts to take note of the places that are asked about.
    pub fn watch(&self) -> Watch {
        Watch { asked: self.asked.replace(f32::INFINITY), placed: self.placed }
    }

    /// Where the highest place is that was asked about since then, if no float
    /// mattered and none was added.
    pub fn found_none(&self, Watch { asked: before, placed }: Watch) -> Option<f32> {
        let asked = self.asked.get();
        self.ask(before);
        (self.placed == placed && !self.reaches(asked)).then_some(asked - self.origin[1])
    }

    /// Floats that may reach below `y`, in the coordinates of the context.
    fn near(&self, y: f32) -> impl Iterator<Item = &FloatBox> {
        self.ask(y);
        let skipped = if y >= self.last_top { self.settled } else { 0 };
        self.boxes[skipped..].iter().filter(move |b| b.bottom > y)
    }

    /// The nearest edges of floats on the left and right between `y` and
    /// `y + height`, infinitely far if there are none. Only lines go around
    /// the outlines of floats.
    fn edges(&self, y: f32, height: f32, line: bool) -> (f32, f32) {
        let [x, dy] = self.origin;
        let (mut left, mut right) = (f32::NEG_INFINITY, f32::INFINITY);
        let y = y + dy;
        for float in self.near(y).filter(|b| b.top < y + height.max(0.01)) {
            let (mut start, mut end) = (float.left, float.right);
            if let Some(outline) = float.outline.as_ref().filter(|_| line) {
                let band = [y - float.top, y + height - float.top];
                let Some([from, to]) = outline.reach(band) else { continue };
                // It cannot make the float larger.
                (start, end) = (start.max(float.left + from), end.min(float.left + to));
            }
            if float.on_left {
                left = left.max(end - x);
            } else {
                right = right.min(start - x);
            }
        }
        (left, right)
    }

    /// The left and right edge of what is free in a content area of `width`.
    pub fn free(&self, y: f32, height: f32, width: f32) -> (f32, f32) {
        let (left, right) = self.edges(y, height, true);
        (left.max(0.0), right.min(width))
    }

    /// The next place below `y` where there may be more room.
    pub fn next(&self, y: f32) -> Option<f32> {
        let dy = self.origin[1];
        self.near(y + dy).map(|b| b.bottom - dy).min_by(f32::total_cmp)
    }

    /// The same for lines, which may get more room beside a float too.
    fn next_line(&self, y: f32) -> Option<f32> {
        let dy = self.origin[1];
        let next = |float: &FloatBox| match &float.outline {
            // Pixel by pixel, or faster if that would take long.
            Some(_) if float.top - dy <= y => {
                let step = ((float.bottom - float.top) / MAX_STEPS).max(1.0);
                (y + step).min(float.bottom - dy)
            }
            _ => float.bottom - dy,
        };
        self.near(y + dy).map(next).min_by(f32::total_cmp)
    }

    /// The highest place at or below `y` with room for a box of `needed`.
    pub fn fit(&self, y: f32, size: [f32; 2], width: f32) -> (f32, f32, f32) {
        self.find(y, size, width, false)
    }

    /// The same for a line.
    pub fn fit_line(&self, y: f32, size: [f32; 2], width: f32) -> (f32, f32, f32) {
        self.find(y, size, width, true)
    }

    fn find(&self, mut y: f32, [needed, height]: [f32; 2], width: f32, line: bool) -> (f32, f32, f32) {
        loop {
            let (left, right) = self.edges(y, height, line);
            // A box may stick out of the content area if no float is there.
            let open = left <= 0.0 && right >= needed;
            let (left, right) = (left.max(0.0), right.min(width));
            if open || right - left >= needed - 0.01 {
                return (y, left, right);
            }
            let next = if line { self.next_line(y) } else { self.next(y) };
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
        let [dx, dy] = self.origin;
        let y = y.max(self.last_top - dy);
        let (y, left, right) = self.fit(y, [size[0], 0.0], width);
        let x = if on_left { left } else { right - size[0] };
        self.last_top = y + dy;
        self.placed += 1;
        let bottom = &mut self.bottoms[usize::from(!on_left)];
        *bottom = bottom.max(y + dy + size[1]);
        // One without any height is in nobody's way.
        if size[1] > 0.0 {
            let (left, top) = (x + dx, y + dy);
            let (right, bottom) = (left + size[0], top + size[1]);
            self.boxes.push(FloatBox { left, top, right, bottom, on_left, outline });
        }
        while self.boxes.get(self.settled).is_some_and(|b| b.bottom <= self.last_top) {
            self.settled += 1;
        }
        [x, y]
    }

    /// How far the floats on the left and right reach below `y`. Negative
    /// infinity if none does.
    pub fn ends(&self, y: f32) -> [f32; 2] {
        let y = y + self.origin[1];
        self.ask(y);
        self.bottoms.map(|bottom| if bottom > y { bottom - y } else { f32::NEG_INFINITY })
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
        self.ask(y + self.origin[1]);
        let bottom = bottom - self.origin[1];
        (bottom > y).then_some(bottom)
    }
}
