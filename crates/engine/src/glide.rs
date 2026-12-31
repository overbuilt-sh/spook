//! Scrolling that takes a moment: <https://drafts.csswg.org/cssom-view/#smooth-scrolling>
//!
//! It moves like something on a spring that never swings past its end. Who
//! scrolls again in the meantime gives it another end, but not another speed, so
//! keys that are held down move the page evenly.

use spook_dom::NodeId;
use std::time::{Duration, Instant};

/// How often something that glides is moved, at most. The window decides how
/// often that shows.
pub const STEP: Duration = Duration::from_millis(8);
/// How stiff the spring is, for each second. Most of the way takes a quarter of
/// a second.
const STIFFNESS: f32 = 20.0;
/// It is there once it is this close, in pixels, and this slow, for each second.
const CLOSE: f32 = 0.5;
const SLOW: f32 = 20.0;
/// It leaves with at least this step. Pages take less for not having moved.
const FIRST: f32 = 1.0;

pub struct Glide {
    /// What scrolls. `None` stands for the page.
    pub node: Option<NodeId>,
    pub to: [f32; 2],
    /// The element that it brings into view, if that is what it is for.
    pub seeks: Option<NodeId>,
    /// Whether it goes to a place that a script named, which stays the same if
    /// boxes on the way there change their size:
    /// <https://drafts.csswg.org/cssom-view/#perform-a-scroll>
    pub is_fixed: bool,
    /// Along which axes nothing of that was seen when this started.
    pub was_hidden: [bool; 2],
    from: [f32; 2],
    speed: [f32; 2],
    start: Instant,
}

impl Glide {
    pub fn new(node: Option<NodeId>, from: [f32; 2], to: [f32; 2], now: Instant) -> Self {
        Self {
            node,
            to,
            seeks: None,
            is_fixed: false,
            was_hidden: [false; 2],
            from,
            speed: [0.0; 2],
            start: now,
        }
    }

    /// Goes elsewhere from where it is.
    pub fn turn(&mut self, to: [f32; 2], now: Instant) {
        let (from, speed) = self.at(now);
        (self.from, self.speed, self.to, self.start) = (from, speed, to, now);
    }

    /// Goes on somewhere else after everything moved.
    pub fn shift(&mut self, by: [f32; 2]) {
        let moved = |place: [f32; 2]| [place[0] + by[0], place[1] + by[1]];
        self.from = moved(self.from);
        if !self.is_fixed {
            self.to = moved(self.to);
        }
    }

    /// Where it is at some time, and how fast it is there.
    fn at(&self, now: Instant) -> ([f32; 2], [f32; 2]) {
        let time = now.saturating_duration_since(self.start).as_secs_f32();
        let left = (-STIFFNESS * time).exp();
        let axis = |axis: usize| {
            let away = self.from[axis] - self.to[axis];
            let pull = self.speed[axis] + STIFFNESS * away;
            let place = (away + pull * time) * left;
            (self.to[axis] + place, pull * left - STIFFNESS * place)
        };
        let (across, down) = (axis(0), axis(1));
        ([across.0, down.0], [across.1, down.1])
    }

    /// Where it is at some time, and whether that is its end. On the way there
    /// it is always on whole pixels, of which a point has `scale`.
    pub fn place(&self, now: Instant, scale: f32) -> ([f32; 2], bool) {
        let (place, speed) = self.at(now);
        let is_there =
            (0..2).all(|axis| (place[axis] - self.to[axis]).abs() < CLOSE && speed[axis].abs() < SLOW);
        if is_there {
            return (self.to, true);
        }
        // One that was turned is already moving.
        let has_left =
            self.speed != [0.0; 2] || (0..2).any(|axis| (place[axis] - self.from[axis]).abs() >= FIRST);
        let on_pixels = |length: f32| if scale > 0.0 { (length * scale).round() / scale } else { length };
        (if has_left { place.map(on_pixels) } else { self.from }, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glides_never_go_back() {
        let start = Instant::now();
        let mut glide = Glide::new(None, [0.0, 100.0], [0.0, 900.0], start);
        assert_eq!(glide.place(start, 2.0), ([0.0, 100.0], false));
        let (mut last, mut steps) = (100.0, 0);
        for step in 1..200 {
            let now = start + STEP * step;
            if step == 10 {
                // Another key does not make it jump.
                glide.turn([0.0, 1700.0], now);
                assert!((glide.place(now, 2.0).0[1] - last) < 60.0);
            }
            let (place, is_there) = glide.place(now, 2.0);
            assert_eq!(place[1] * 2.0, (place[1] * 2.0).round());
            assert!(place[1] >= last && place[1] <= 1700.0 && place[0] == 0.0, "{place:?} after {last}");
            last = place[1];
            if is_there {
                break;
            }
            steps = step;
        }
        assert_eq!(last, 1700.0);
        assert!((40..90).contains(&steps), "{steps}");
    }

    #[test]
    fn glides_to_a_place_still_end_there_after_all_moved() {
        let start = Instant::now();
        for (is_fixed, end) in [(false, 950.0), (true, 50.0)] {
            let mut glide = Glide::new(None, [0.0, 700.0], [0.0, 50.0], start);
            glide.is_fixed = is_fixed;
            glide.shift([0.0, 900.0]);
            assert_eq!(glide.place(start, 1.0).0, [0.0, 1600.0]);
            assert_eq!(glide.place(start + STEP * 1000, 1.0), ([0.0, end], true));
        }
    }

    #[test]
    fn glides_leave_with_a_whole_step() {
        let start = Instant::now();
        let glide = Glide::new(None, [0.0; 2], [0.0, 746.0], start);
        let places = (1..100).map(|step| glide.place(start + STEP * step / 8, 2.0).0[1]);
        let first = places.into_iter().find(|place| *place != 0.0);
        assert!(first.is_some_and(|place| place >= 1.0), "{first:?}");
    }
}
