//! What time means for an effect:
//! <https://drafts.csswg.org/web-animations/#core-animation-effect-calculations>

use spook_css::easing::Easing;
use spook_css::motion::{Direction, Fill};

/// When an effect does what. All times are in milliseconds.
#[derive(Clone, Debug, PartialEq)]
pub struct Timing {
    pub delay: f64,
    pub end_delay: f64,
    pub fill: Fill,
    pub iteration_start: f64,
    pub iterations: f64,
    pub duration: f64,
    pub direction: Direction,
    pub easing: Easing,
    /// Whether `duration` is only there for want of another one.
    pub is_auto: bool,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            delay: 0.0,
            end_delay: 0.0,
            fill: Fill::None,
            iteration_start: 0.0,
            iterations: 1.0,
            duration: 0.0,
            direction: Direction::Normal,
            easing: Easing::Linear,
            is_auto: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Before,
    Active,
    After,
}

/// Where an effect is at some time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Moment {
    pub phase: Phase,
    /// How much of the iteration is over, once it is eased. `None` if the
    /// effect does nothing.
    pub progress: Option<f64>,
    pub iteration: Option<f64>,
    /// Whether steps that are only just reached do not count yet.
    pub is_before: bool,
}

impl Timing {
    pub fn active_duration(&self) -> f64 {
        // Nothing forever is nothing.
        if self.duration == 0.0 || self.iterations == 0.0 { 0.0 } else { self.duration * self.iterations }
    }

    pub fn end(&self) -> f64 {
        (self.delay + self.active_duration() + self.end_delay).max(0.0)
    }

    /// When the first iteration starts and the last one ends.
    pub fn bounds(&self) -> [f64; 2] {
        let end = self.end();
        [self.delay.min(end).max(0.0), (self.delay + self.active_duration()).min(end).max(0.0)]
    }

    /// The same for something that has only so much room, whatever that is
    /// counted in:
    /// <https://drafts.csswg.org/web-animations-2/#normalize-specified-timing>
    pub fn fit(&self, room: f64) -> Self {
        let whole = self.end();
        let mut own = self.clone();
        if self.is_auto || whole.is_infinite() {
            let has_iterations = self.iterations > 0.0 && self.iterations.is_finite();
            (own.delay, own.end_delay) = (0.0, 0.0);
            own.duration = if has_iterations { room / self.iterations } else { 0.0 };
        } else {
            let scale = if whole > 0.0 { room / whole } else { 0.0 };
            (own.delay, own.end_delay) = (self.delay * scale, self.end_delay * scale);
            own.duration *= scale;
        }
        own
    }

    /// `time` is that of the animation, which may run backwards.
    pub fn at(&self, time: Option<f64>, is_backwards: bool) -> Moment {
        self.at_edge(time, is_backwards, false)
    }

    /// The same if there may be no time beyond this one, so that the last moment
    /// `is_included`.
    pub fn at_edge(&self, time: Option<f64>, is_backwards: bool, is_included: bool) -> Moment {
        let nothing = |phase| Moment { phase, progress: None, iteration: None, is_before: false };
        let Some(time) = time else { return nothing(Phase::Idle) };
        let [start, end] = self.bounds();
        let phase = if time < start || is_backwards && time == start && !is_included {
            Phase::Before
        } else if time > end || !is_backwards && time == end && !is_included {
            Phase::After
        } else {
            Phase::Active
        };
        let whole = self.active_duration();
        let own = time - self.delay;
        let active = match phase {
            Phase::Before if matches!(self.fill, Fill::Backwards | Fill::Both) => own.max(0.0),
            Phase::Active => own,
            Phase::After if matches!(self.fill, Fill::Forwards | Fill::Both) => own.min(whole).max(0.0),
            _ => return nothing(phase),
        };
        let overall = self.iteration_start
            + if self.duration == 0.0 {
                if phase == Phase::Before { 0.0 } else { self.iterations }
            } else {
                active / self.duration
            };
        let mut simple = if overall.is_infinite() { self.iteration_start % 1.0 } else { overall % 1.0 };
        // The end of an iteration is not the start of one that never comes.
        if simple == 0.0
            && matches!(phase, Phase::Active | Phase::After)
            && active == whole
            && self.iterations != 0.0
        {
            simple = 1.0;
        }
        let iteration = if phase == Phase::After && self.iterations.is_infinite() {
            f64::INFINITY
        } else if simple == 1.0 {
            overall.floor() - 1.0
        } else {
            overall.floor()
        };
        let is_odd = iteration.is_finite() && iteration % 2.0 == 1.0;
        let is_reversed = match self.direction {
            Direction::Normal => false,
            Direction::Reverse => true,
            Direction::Alternate => is_odd,
            Direction::AlternateReverse => !is_odd,
        };
        let directed = if is_reversed { 1.0 - simple } else { simple };
        let is_before = if is_reversed { phase == Phase::After } else { phase == Phase::Before };
        let progress = self.easing.ease(directed, is_before);
        Moment { phase, progress: Some(progress), iteration: Some(iteration), is_before }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_becomes_progress() {
        let timing = Timing { delay: 100.0, duration: 200.0, iterations: 2.5, ..Timing::default() };
        let at = |timing: &Timing, time| timing.at(Some(time), false);
        assert_eq!(at(&timing, 50.0).phase, Phase::Before);
        assert_eq!(at(&timing, 50.0).progress, None);
        assert_eq!((at(&timing, 150.0).progress, at(&timing, 150.0).iteration), (Some(0.25), Some(0.0)));
        assert_eq!((at(&timing, 300.0).progress, at(&timing, 300.0).iteration), (Some(0.0), Some(1.0)));
        assert_eq!(at(&timing, 600.0).phase, Phase::After);
        let timing = Timing { fill: Fill::Both, direction: Direction::Alternate, ..timing };
        assert_eq!((at(&timing, 0.0).progress, at(&timing, 350.0).progress), (Some(0.0), Some(0.75)));
        assert_eq!((at(&timing, 900.0).progress, at(&timing, 900.0).iteration), (Some(0.5), Some(2.0)));
        let timing = Timing { iterations: 2.0, direction: Direction::Normal, ..timing };
        assert_eq!((at(&timing, 900.0).progress, at(&timing, 900.0).iteration), (Some(1.0), Some(1.0)));
        assert_eq!(timing.at(Some(500.0), true).phase, Phase::Active);
        let endless = Timing { iterations: f64::INFINITY, ..Timing::default() };
        assert_eq!((endless.active_duration(), at(&endless, 0.0).phase), (0.0, Phase::After));
    }
}
