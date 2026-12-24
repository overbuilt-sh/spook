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

pub struct Glide {
    /// What scrolls. `None` stands for the page.
    pub node: Option<NodeId>,
    pub to: [f32; 2],
    from: [f32; 2],
    speed: [f32; 2],
    start: Instant,
}

impl Glide {
    pub fn new(node: Option<NodeId>, from: [f32; 2], to: [f32; 2], now: Instant) -> Self {
        Self { node, to, from, speed: [0.0; 2], start: now }
    }

    /// Goes elsewhere from where it is.
    pub fn turn(&mut self, to: [f32; 2], now: Instant) {
        let (from, speed) = self.at(now);
        (self.from, self.speed, self.to, self.start) = (from, speed, to, now);
    }

    /// Goes on somewhere else after everything moved.
    pub fn shift(&mut self, by: [f32; 2]) {
        for place in [&mut self.from, &mut self.to] {
            *place = [place[0] + by[0], place[1] + by[1]];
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

    /// Where it is at some time, and whether that is its end.
    pub fn place(&self, now: Instant) -> ([f32; 2], bool) {
        let (place, speed) = self.at(now);
        let is_there =
            (0..2).all(|axis| (place[axis] - self.to[axis]).abs() < CLOSE && speed[axis].abs() < SLOW);
        (if is_there { self.to } else { place }, is_there)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glides_never_go_back() {
        let start = Instant::now();
        let mut glide = Glide::new(None, [0.0, 100.0], [0.0, 900.0], start);
        assert_eq!(glide.place(start), ([0.0, 100.0], false));
        let (mut last, mut steps) = (100.0, 0);
        for step in 1..200 {
            let now = start + STEP * step;
            if step == 10 {
                // Another key does not make it jump.
                glide.turn([0.0, 1700.0], now);
                assert!((glide.place(now).0[1] - last) < 60.0);
            }
            let (place, is_there) = glide.place(now);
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
}
