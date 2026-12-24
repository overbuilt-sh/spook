//! What will become of an element if nobody interferes, so that it can be
//! worked out ahead.

use crate::Animations;
use crate::animation::{Animation, Content, Target};
use crate::timing::Phase;
use spook_css::motion::Direction;
use spook_css::{Effect, Longhand};
use std::rc::Rc;

/// What never repeats is only known this far ahead, in milliseconds.
const WINDOW: f64 = 2000.0;
/// Nothing that repeats less often is known as a whole.
const LONGEST: f64 = 10_000.0;
/// What repeats more often than this is known for several times.
const SHORTEST: f64 = 500.0;

/// All animations of an element or pseudo-element as they are now.
pub struct Course(Vec<Animation>);

/// How long a course can be followed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Span {
    /// In milliseconds.
    pub length: f64,
    /// Whether it starts over after that, forever.
    pub repeats: bool,
}

/// Whether two animations always do the same.
fn is_same(one: &Animation, other: &Animation) -> bool {
    let is_same_content = match (&one.content, &other.content) {
        (Content::None, Content::None) => true,
        (
            Content::Keyframes { frames, easing, composite, accumulates },
            Content::Keyframes { frames: others, easing: eased, composite: composed, accumulates: adds },
        ) => Rc::ptr_eq(frames, others) && (easing, composite, accumulates) == (eased, composed, adds),
        (
            Content::Transition { property, from, to },
            Content::Transition { property: other, from: start, to: end },
        ) => property == other && Rc::ptr_eq(from, start) && Rc::ptr_eq(to, end),
        _ => false,
    };
    is_same_content && one.id == other.id && one.goes_like(other)
}

/// Whether this can change without another layout or display list.
fn is_look(property: Longhand) -> bool {
    use Longhand::{Filter, Opacity, Rotate, Scale, Transform, Translate};
    matches!(property, Transform | Translate | Rotate | Scale | Opacity | Filter)
}

impl Animations {
    /// How the look of something goes on. `None` if its animations change more
    /// than that, or are about to start.
    pub fn course(&self, target: Target) -> Option<Course> {
        let mut all = Vec::new();
        for animation in self.of(target.0) {
            let animation = animation.borrow();
            // Those of the element can matter to its pseudo-elements.
            if animation.is_scroll()
                || animation.is_pending()
                || !animation.properties().into_iter().all(is_look)
            {
                return None;
            }
            if animation.target == Some(target) {
                all.push(animation.clone());
            }
        }
        Some(Course(all))
    }

    /// What is on the way now.
    pub fn moving(&self) -> Vec<Target> {
        let mut found: Vec<Target> = Vec::new();
        for animation in self.all() {
            let animation = animation.borrow();
            if let Some(target) = animation.target
                && animation.next_change(self.now()) == Some(self.now())
                && !found.contains(&target)
            {
                found.push(target);
            }
        }
        found
    }
}

impl Course {
    pub fn is_same(&self, other: &Self) -> bool {
        self.0.len() == other.0.len() && self.0.iter().zip(&other.0).all(|(one, other)| is_same(one, other))
    }

    /// Whether an animation is one of these, and still goes on like that.
    pub fn has(&self, animation: &Animation) -> bool {
        self.0.iter().any(|own| is_same(own, animation))
    }

    /// The effects at some time, the strongest last.
    pub fn effects(&self, time: f64) -> Vec<Effect> {
        self.0.iter().filter_map(|animation| animation.effect(time)).collect()
    }

    /// `None` if nothing moves.
    pub fn span(&self, now: f64) -> Option<Span> {
        // When all is over, and when something new begins.
        let (mut end, mut next) = (now, f64::INFINITY);
        let mut periods = Vec::new();
        for animation in self.0.iter().filter(|animation| animation.goes()) {
            let [first, last] = animation.timing.bounds();
            let rate = animation.rate();
            let when = |own: f64| animation.time_of(own).unwrap_or(f64::INFINITY);
            match animation.moment(now).phase {
                Phase::Active => {
                    let accumulates =
                        matches!(animation.content, Content::Keyframes { accumulates: true, .. });
                    let is_endless = animation.timing.iterations.is_infinite() && rate > 0.0;
                    end = end.max(when(if rate > 0.0 { last } else { first }));
                    if is_endless && !accumulates {
                        let is_there_and_back = matches!(
                            animation.timing.direction,
                            Direction::Alternate | Direction::AlternateReverse
                        );
                        let times = if is_there_and_back { 2.0 } else { 1.0 };
                        periods.push(times * animation.timing.duration / rate);
                    } else {
                        // It never starts over as a whole.
                        periods.push(f64::INFINITY);
                    }
                }
                Phase::Before if rate > 0.0 => next = next.min(when(first)),
                Phase::After if rate < 0.0 => next = next.min(when(last)),
                _ => {}
            }
        }
        if periods.is_empty() {
            return None;
        }
        if next.is_infinite()
            && let Some(length) = common(&periods)
        {
            return Some(Span { length, repeats: true });
        }
        Some(Span { length: WINDOW.min(end - now).min(next - now).max(0.0), repeats: false })
    }
}

/// How long it takes until all of these start over at once.
fn common(periods: &[f64]) -> Option<f64> {
    let longest = periods.iter().copied().fold(0.0, f64::max);
    if longest <= 0.0 || longest > LONGEST {
        return None;
    }
    let fits = |length: &f64| {
        periods.iter().all(|period| {
            let times = length / period;
            (times - times.round()).abs() < 1e-6
        })
    };
    let length = (1..=8).map(|times| longest * f64::from(times)).find(fits)?;
    let length = length * (SHORTEST / length).ceil().max(1.0);
    (length <= LONGEST).then_some(length)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Source, Timing};
    use spook_css::easing::Easing;

    fn course(timings: &[(f64, f64, f64, Direction)]) -> Course {
        let make = |(duration, iterations, delay, direction): &(f64, f64, f64, Direction)| {
            let timing = Timing {
                duration: *duration,
                iterations: *iterations,
                delay: *delay,
                direction: *direction,
                easing: Easing::Linear,
                ..Timing::default()
            };
            let content = Content::Keyframes {
                frames: Rc::new([]),
                easing: Easing::Linear,
                composite: Default::default(),
                accumulates: false,
            };
            let target = spook_dom::Document::new().root();
            let mut animation = Animation::new(1, Some((target, None)), timing, content, Source::Script);
            animation.play(true, 0.0).unwrap();
            animation.settle(0.0);
            animation
        };
        Course(timings.iter().map(make).collect())
    }

    #[test]
    fn courses_know_when_they_start_over() {
        const NORMAL: Direction = Direction::Normal;
        let endless = f64::INFINITY;
        let span = |timings: &[_], now| course(timings).span(now).map(|span| (span.length, span.repeats));
        assert_eq!(span(&[(4000.0, endless, 0.0, NORMAL)], 10.0), Some((4000.0, true)));
        assert_eq!(span(&[(1000.0, endless, 0.0, Direction::Alternate)], 0.0), Some((2000.0, true)));
        let two = [(1000.0, endless, 0.0, NORMAL), (1500.0, endless, 0.0, NORMAL)];
        assert_eq!(span(&two, 0.0), Some((3000.0, true)));
        assert_eq!(span(&[(200.0, endless, 0.0, NORMAL)], 0.0), Some((600.0, true)));
        assert_eq!(span(&[(60_000.0, endless, 0.0, NORMAL)], 0.0), Some((WINDOW, false)));
        assert_eq!(span(&[(300.0, 1.0, 0.0, NORMAL)], 100.0), Some((200.0, false)));
        assert_eq!(span(&[(300.0, 1.0, 0.0, NORMAL)], 300.0), None);
        // Another one joins in.
        let two = [(1000.0, endless, 0.0, NORMAL), (1000.0, endless, 700.0, NORMAL)];
        assert_eq!(span(&two, 100.0), Some((600.0, false)));
        assert_eq!(span(&two, 800.0), Some((1000.0, true)));
        assert_eq!(span(&[(1000.0, endless, 700.0, NORMAL)], 0.0), None);
    }
}
