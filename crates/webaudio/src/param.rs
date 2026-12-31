//! How the value of a parameter changes over time:
//! <https://webaudio.github.io/web-audio-api/#AudioParam>

use crate::error::{Fault, Result};
use crate::ledger::{Ledger, Reserved};
use std::collections::VecDeque;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rate {
    /// A value for each sample.
    Audio,
    /// One value for a whole render quantum.
    Control,
}

impl Rate {
    pub const ALL: [Self; 2] = [Self::Audio, Self::Control];

    pub fn name(self) -> &'static str {
        match self {
            Self::Audio => "a-rate",
            Self::Control => "k-rate",
        }
    }
}

/// What a kind of node says about one of its parameters.
#[derive(Clone, Copy, Debug)]
pub struct Traits {
    pub default: f32,
    pub least: f32,
    pub most: f32,
    pub rate: Rate,
    /// Whether scripts cannot change the rate.
    pub is_rate_fixed: bool,
}

impl Traits {
    pub const fn new(default: f32, least: f32, most: f32) -> Self {
        Self { default, least, most, rate: Rate::Audio, is_rate_fixed: false }
    }

    /// Any finite value.
    pub const fn any(default: f32) -> Self {
        Self::new(default, f32::MIN, f32::MAX)
    }

    pub const fn control(self) -> Self {
        Self { rate: Rate::Control, is_rate_fixed: true, ..self }
    }
}

#[derive(Clone, Debug)]
enum Change {
    Set(f64),
    /// The value is reached at the time of the event. `from` is where the ramp
    /// starts if that is not at the event before it.
    Ramp {
        value: f64,
        is_exponential: bool,
        from: Option<(f64, f64)>,
    },
    Target {
        value: f64,
        constant: f64,
    },
    /// `until` is before the end if something held the value there.
    Curve {
        values: Arc<[f32]>,
        duration: f64,
        until: f64,
    },
}

#[derive(Clone, Debug)]
struct Event {
    time: f64,
    change: Change,
}

/// The place in the events that a time is at.
#[derive(Clone, Copy)]
struct Cursor {
    /// How many events have begun.
    begun: usize,
    /// The value just before the last of those.
    before: f64,
}

/// The number of events that one parameter can have ahead of it.
const MOST_EVENTS: usize = 1 << 16;

pub struct Param {
    traits: Traits,
    rate: Rate,
    /// The value before the first event.
    base: f64,
    /// What scripts see.
    current: f64,
    /// In the order of their times. Only one of them is over.
    events: VecDeque<Event>,
    reserved: Reserved,
    /// What the node uses in this quantum.
    values: Vec<f32>,
    is_constant: bool,
}

fn check_time(time: f64, now: f64) -> Result<f64> {
    if time.is_finite() && time >= 0.0 {
        Ok(time.max(now))
    } else {
        Err(Fault::range("The time must be finite and not negative"))
    }
}

impl Param {
    pub fn new(traits: Traits, value: f32, quantum: usize, ledger: &Ledger) -> Result<Self> {
        Ok(Self {
            traits,
            rate: traits.rate,
            base: f64::from(value),
            current: f64::from(value),
            events: VecDeque::new(),
            reserved: ledger.take(quantum * size_of::<f32>())?,
            values: vec![value.clamp(traits.least, traits.most); quantum],
            is_constant: true,
        })
    }

    pub fn traits(&self) -> &Traits {
        &self.traits
    }

    pub fn rate(&self) -> Rate {
        self.rate
    }

    pub fn set_rate(&mut self, rate: Rate) -> Result<()> {
        if self.traits.is_rate_fixed && rate != self.rate {
            return Err(Fault::invalid_state("The rate of this parameter cannot change"));
        }
        self.rate = rate;
        Ok(())
    }

    /// Whether anything may still change the value.
    pub fn is_scheduled(&self, now: f64) -> bool {
        self.events.back().is_some_and(|event| match &event.change {
            Change::Set(_) | Change::Ramp { .. } => event.time > now,
            // This gets closer for ever, but not so that one can tell.
            Change::Target { constant, .. } => event.time + 40.0 * constant > now,
            Change::Curve { until, .. } => *until > now,
        })
    }

    pub fn value(&self) -> f32 {
        (self.current as f32).clamp(self.traits.least, self.traits.most)
    }

    pub fn set_value(&mut self, value: f32, now: f64) -> Result<()> {
        self.set_value_at(value, now, now)?;
        self.current = f64::from(value);
        Ok(())
    }

    /// The value of the last event that has begun, before the next one matters.
    fn during(&self, cursor: Cursor, time: f64) -> f64 {
        let Some(event) = cursor.begun.checked_sub(1).and_then(|last| self.events.get(last)) else {
            return self.base;
        };
        match &event.change {
            Change::Set(value) | Change::Ramp { value, .. } => *value,
            Change::Target { value, constant } if *constant <= 0.0 => *value,
            Change::Target { value, constant } => {
                value + (cursor.before - value) * (-(time - event.time) / constant).exp()
            }
            Change::Curve { values, duration, until } => {
                let place = (time.min(*until) - event.time) / duration * (values.len() - 1) as f64;
                let index = place.max(0.0) as usize;
                let sample = |at: usize| values.get(at).or(values.last()).map_or(0.0, |v| f64::from(*v));
                let (this, next) = (sample(index), sample(index + 1));
                this + (next - this) * (place - index as f64).clamp(0.0, 1.0)
            }
        }
    }

    /// Where a ramp starts that follows the last event that has begun.
    fn anchor(&self, cursor: Cursor) -> Option<(f64, f64)> {
        let event = self.events.get(cursor.begun.checked_sub(1)?)?;
        Some(match &event.change {
            Change::Target { .. } => (event.time, cursor.before),
            Change::Curve { until, .. } => (*until, self.during(cursor, *until)),
            Change::Set(value) | Change::Ramp { value, .. } => (event.time, *value),
        })
    }

    /// The value at a time that is not after the next event.
    fn at(&self, cursor: Cursor, time: f64) -> f64 {
        let Some(Event { time: end, change: Change::Ramp { value, is_exponential, from } }) =
            self.events.get(cursor.begun)
        else {
            return self.during(cursor, time);
        };
        let anchor = self.anchor(cursor);
        let anchor = match (anchor, *from) {
            (Some(anchor), Some(from)) if from.0 > anchor.0 => Some(from),
            (None, from) => from,
            (anchor, _) => anchor,
        };
        match anchor {
            Some(anchor) if time >= anchor.0 => ramp(anchor, (*end, *value), *is_exponential, time),
            _ => self.during(cursor, time),
        }
    }

    /// Moves on to the events that have begun by a time.
    fn step(&self, cursor: &mut Cursor, time: f64) {
        while let Some(next) = self.events.get(cursor.begun)
            && next.time <= time
        {
            cursor.before = self.at(*cursor, next.time);
            cursor.begun += 1;
        }
    }

    fn start(&self) -> Cursor {
        Cursor { begun: 0, before: self.base }
    }

    /// The value that the events give at a time, without what is connected.
    fn intrinsic(&self, time: f64) -> f64 {
        let mut cursor = self.start();
        self.step(&mut cursor, time);
        self.at(cursor, time)
    }

    /// Where an event at a time goes, which is after all others at that time.
    fn position(&self, time: f64) -> usize {
        self.events.partition_point(|event| event.time <= time)
    }

    /// Fails if a time is within a curve.
    fn check_curves(&self, time: f64) -> Result<()> {
        // Nothing begins during a curve, so it would be the last event so far.
        match self.position(time).checked_sub(1).and_then(|last| self.events.get(last)) {
            Some(Event { change: Change::Curve { until, .. }, .. }) if time < *until => {
                Err(Fault::not_supported("There is a value curve at that time"))
            }
            _ => Ok(()),
        }
    }

    fn insert(&mut self, time: f64, change: Change) -> Result<()> {
        let at = self.position(time);
        if let Change::Set(value) = change
            && at > 0
            && let Some(Event { time: known, change: Change::Set(last) }) = self.events.get_mut(at - 1)
            && *known == time
        {
            *last = value;
            return Ok(());
        }
        if self.events.len() >= MOST_EVENTS {
            return Err(Fault::not_supported("The parameter has too many events"));
        }
        let samples = |change: &Change| match change {
            Change::Curve { values, .. } => values.len() * size_of::<f32>(),
            _ => 0,
        };
        // Few events are not worth counting each time.
        if self.events.len().is_multiple_of(64) || samples(&change) > 0 {
            let curves: usize = self.events.iter().map(|event| samples(&event.change)).sum();
            let events = (self.events.len() + 1).next_multiple_of(64) * size_of::<Event>();
            let values = self.values.len() * size_of::<f32>();
            self.reserved.set(values + events + curves + samples(&change))?;
        }
        self.events.insert(at, Event { time, change });
        Ok(())
    }

    pub fn set_value_at(&mut self, value: f32, time: f64, now: f64) -> Result<()> {
        let time = check_time(time, now)?;
        self.check_curves(time)?;
        self.insert(time, Change::Set(f64::from(value)))
    }

    pub fn ramp_to(&mut self, value: f32, is_exponential: bool, time: f64, now: f64) -> Result<()> {
        if is_exponential && value == 0.0 {
            return Err(Fault::range("An exponential ramp cannot reach zero"));
        }
        let time = check_time(time, now)?;
        self.check_curves(time)?;
        let starts_now = match self.position(time).checked_sub(1).and_then(|last| self.events.get(last)) {
            None => true,
            Some(Event { time, change }) => matches!(change, Change::Target { .. }) && *time < now,
        };
        let from = starts_now.then(|| (now, self.intrinsic(now)));
        self.insert(time, Change::Ramp { value: f64::from(value), is_exponential, from })
    }

    pub fn set_target_at(&mut self, value: f32, time: f64, constant: f32, now: f64) -> Result<()> {
        let time = check_time(time, now)?;
        if constant < 0.0 {
            return Err(Fault::range("The time constant must not be negative"));
        }
        self.check_curves(time)?;
        self.insert(time, Change::Target { value: f64::from(value), constant: f64::from(constant) })
    }

    pub fn set_curve_at(&mut self, values: Vec<f32>, time: f64, duration: f64, now: f64) -> Result<()> {
        if values.len() < 2 {
            return Err(Fault::invalid_state("A value curve needs at least two values"));
        }
        let time = check_time(time, now)?;
        if !duration.is_finite() || duration <= 0.0 {
            return Err(Fault::range("The duration must be positive"));
        }
        self.check_curves(time)?;
        let until = time + duration;
        if self.events.get(self.position(time)).is_some_and(|next| next.time < until) {
            return Err(Fault::not_supported("There is another event during the value curve"));
        }
        self.insert(time, Change::Curve { values: values.into(), duration, until })
    }

    pub fn cancel(&mut self, time: f64, now: f64) -> Result<()> {
        let time = check_time(time, now)?;
        self.events.retain(|event| match &event.change {
            Change::Curve { until, .. } => event.time < time && time > *until,
            _ => event.time < time,
        });
        Ok(())
    }

    pub fn cancel_and_hold(&mut self, time: f64, now: f64) -> Result<()> {
        let time = check_time(time, now)?;
        let held = self.intrinsic(time);
        let next = self.position(time);
        if let Some(Event { time: end, change: Change::Ramp { value, .. } }) = self.events.get_mut(next) {
            (*end, *value) = (time, held);
            self.events.truncate(next + 1);
            return Ok(());
        }
        self.events.truncate(next);
        let Some(Event { time: start, change }) = self.events.back_mut() else { return Ok(()) };
        match change {
            // It has not changed anything yet.
            Change::Curve { .. } if *start == time => _ = self.events.pop_back(),
            Change::Curve { until, .. } => *until = until.min(time),
            Change::Target { .. } => self.insert(time, Change::Set(held))?,
            _ => {}
        }
        Ok(())
    }

    /// Forgets what makes no difference any more. Returns what is left to follow.
    fn forget(&mut self, now: f64) -> Cursor {
        let mut cursor = self.start();
        self.step(&mut cursor, now);
        if cursor.begun > 1 {
            self.events.drain(..cursor.begun - 1);
            self.base = cursor.before;
            cursor.begun = 1;
        }
        cursor
    }

    /// Finds the value that scripts see at a time that is not rendered.
    pub fn catch_up(&mut self, now: f64) {
        let cursor = self.forget(now);
        self.current = self.at(cursor, now);
    }

    /// Finds the values for the quantum that starts at `frame`. `input` is the
    /// sum of what is connected.
    pub fn compute(&mut self, frame: u64, rate: f64, input: Option<&[f32]>) {
        let now = frame as f64 / rate;
        let mut cursor = self.forget(now);
        let first = self.at(cursor, now);
        self.current = first;
        let Traits { default, least, most, .. } = self.traits;
        let clean = |value: f64| {
            let value = value as f32;
            if value.is_nan() { default } else { value.clamp(least, most) }
        };
        let mut values = std::mem::take(&mut self.values);
        let last = (frame + values.len() as u64) as f64 / rate;
        let holds = match self.events.get(cursor.begun) {
            Some(Event { time, change }) => *time >= last && !matches!(change, Change::Ramp { .. }),
            None => true,
        } && match cursor.begun.checked_sub(1).and_then(|at| self.events.get(at)) {
            Some(Event { change: Change::Target { value, .. }, .. }) => first == *value,
            Some(Event { change: Change::Curve { until, .. }, .. }) => *until <= now,
            _ => true,
        };
        self.is_constant = self.rate == Rate::Control || (holds && input.is_none());
        if self.is_constant {
            let added = input.and_then(<[f32]>::first).map_or(0.0, |sample| f64::from(*sample));
            values.fill(clean(first + added));
        } else {
            for (index, value) in values.iter_mut().enumerate() {
                let intrinsic = if holds {
                    first
                } else {
                    let time = (frame + index as u64) as f64 / rate;
                    self.step(&mut cursor, time);
                    self.at(cursor, time)
                };
                *value = clean(intrinsic + input.map_or(0.0, |input| f64::from(input[index])));
            }
        }
        self.values = values;
    }

    /// The values for each sample of the quantum.
    pub fn values(&self) -> &[f32] {
        &self.values
    }

    pub fn first(&self) -> f32 {
        self.values[0]
    }

    /// Whether all values of the quantum are the same.
    pub fn is_constant(&self) -> bool {
        self.is_constant
    }
}

fn ramp(from: (f64, f64), to: (f64, f64), is_exponential: bool, time: f64) -> f64 {
    let ((start, first), (end, last)) = (from, to);
    if time >= end {
        return last;
    }
    let part = (time - start) / (end - start);
    if !is_exponential {
        // Rounding here makes a ramp the same as one that is added to a value.
        let added = (last - first) * (time - start) / (end - start);
        first + f64::from(added as f32)
    } else if first == 0.0 || (first < 0.0) != (last < 0.0) {
        first
    } else {
        first * (last / first).powf(part)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Kind;

    fn param(value: f32) -> Param {
        Param::new(Traits::any(1.0), value, 128, &Ledger::default()).unwrap()
    }

    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn values_hold_until_the_next_event() {
        let mut p = param(1.0);
        p.set_value_at(2.0, 1.0, 0.0).unwrap();
        p.set_value_at(-3.0, 2.0, 0.0).unwrap();
        assert_eq!([0.5, 1.0, 1.9, 2.0].map(|t| p.intrinsic(t)), [1.0, 2.0, 2.0, -3.0]);
    }

    #[test]
    fn ramps_start_at_the_event_before() {
        let mut p = param(0.0);
        p.set_value_at(1.0, 0.0, 0.0).unwrap();
        p.ramp_to(5.0, false, 2.0, 0.0).unwrap();
        p.ramp_to(20.0, true, 4.0, 0.0).unwrap();
        assert_eq!([0.0, 1.0, 2.0].map(|t| p.intrinsic(t)), [1.0, 3.0, 5.0]);
        assert!(near(p.intrinsic(3.0), 10.0) && p.intrinsic(9.0) == 20.0);
    }

    #[test]
    fn ramps_without_an_event_start_now() {
        let mut p = param(1.0);
        p.ramp_to(3.0, false, 3.0, 1.0).unwrap();
        assert_eq!([0.5, 1.0, 2.0, 3.0].map(|t| p.intrinsic(t)), [1.0, 1.0, 2.0, 3.0]);
        // One in between takes over.
        p.set_value_at(0.0, 2.0, 1.0).unwrap();
        assert_eq!([1.5, 2.0, 2.5].map(|t| p.intrinsic(t)), [1.0, 0.0, 1.5]);
    }

    #[test]
    fn exponential_ramps_do_not_cross_zero() {
        let mut p = param(2.0);
        assert_eq!(p.ramp_to(0.0, true, 1.0, 0.0).unwrap_err().kind, Kind::Range);
        p.set_value_at(2.0, 0.0, 0.0).unwrap();
        p.ramp_to(-3.0, true, 1.0, 0.0).unwrap();
        assert_eq!([0.5, 1.0].map(|t| p.intrinsic(t)), [2.0, -3.0]);
    }

    #[test]
    fn targets_come_closer() {
        let mut p = param(1.0);
        p.set_target_at(0.0, 1.0, 1.0, 0.0).unwrap();
        assert!(p.intrinsic(0.5) == 1.0 && near(p.intrinsic(2.0), (-1.0f64).exp()));
        // A ramp that comes later starts from where it is by then.
        let half = p.intrinsic(1.5);
        p.ramp_to(0.0, false, 2.5, 1.5).unwrap();
        assert!(near(p.intrinsic(1.5), half) && near(p.intrinsic(2.0), half / 2.0));
        let mut p = param(1.0);
        p.set_target_at(5.0, 0.0, 0.0, 0.0).unwrap();
        assert_eq!(p.intrinsic(0.0), 5.0);
    }

    #[test]
    fn curves_do_not_share_their_time() {
        let mut p = param(0.0);
        p.set_curve_at(vec![0.0, 1.0, 0.5], 1.0, 2.0, 0.0).unwrap();
        assert_eq!([0.5, 1.0, 2.0, 2.5, 9.0].map(|t| p.intrinsic(t)), [0.0, 0.0, 1.0, 0.75, 0.5]);
        assert_eq!(p.set_value_at(1.0, 1.5, 0.0).unwrap_err().kind, Kind::NotSupported);
        p.set_value_at(1.0, 3.0, 0.0).unwrap();
        assert_eq!(p.set_curve_at(vec![0.0; 2], 0.5, 1.0, 0.0).unwrap_err().kind, Kind::NotSupported);
        assert_eq!(p.set_curve_at(vec![0.0], 5.0, 1.0, 0.0).unwrap_err().kind, Kind::InvalidState);
        assert_eq!(p.set_curve_at(vec![0.0; 2], 5.0, 0.0, 0.0).unwrap_err().kind, Kind::Range);
        p.set_curve_at(vec![0.0; 2], 0.5, 0.5, 0.0).unwrap();
    }

    #[test]
    fn cancelling_restores_what_was_before() {
        let mut p = param(1.0);
        p.set_value_at(2.0, 1.0, 0.0).unwrap();
        p.ramp_to(4.0, false, 2.0, 0.0).unwrap();
        p.cancel(1.5, 0.0).unwrap();
        assert_eq!(p.intrinsic(1.75), 2.0);
        p.set_curve_at(vec![7.0; 2], 2.0, 1.0, 0.0).unwrap();
        p.cancel(3.0, 0.0).unwrap();
        assert_eq!(p.intrinsic(2.5), 2.0);
    }

    #[test]
    fn holding_keeps_the_value_of_a_moment() {
        let mut p = param(0.0);
        p.set_value_at(1.0, 0.0, 0.0).unwrap();
        p.ramp_to(5.0, false, 2.0, 0.0).unwrap();
        p.set_value_at(9.0, 3.0, 0.0).unwrap();
        p.cancel_and_hold(1.0, 0.0).unwrap();
        assert_eq!([0.5, 1.0, 4.0].map(|t| p.intrinsic(t)), [2.0, 3.0, 3.0]);

        let mut p = param(1.0);
        p.set_target_at(0.0, 0.0, 1.0, 0.0).unwrap();
        p.cancel_and_hold(1.0, 0.0).unwrap();
        assert!(near(p.intrinsic(5.0), (-1.0f64).exp()));

        let mut p = param(0.5);
        p.set_curve_at(vec![-1.0, 1.0], 1.0, 1.0, 0.0).unwrap();
        p.cancel_and_hold(1.75, 0.0).unwrap();
        assert_eq!(p.intrinsic(5.0), 0.5);
        p.cancel_and_hold(1.0, 0.0).unwrap();
        assert_eq!((p.events.len(), p.intrinsic(5.0)), (0, 0.5));
    }

    #[test]
    fn quanta_follow_the_events_and_forget_them() {
        let mut p = param(0.0);
        for index in 0..100 {
            p.set_value_at(index as f32, f64::from(index) / 1000.0, 0.0).unwrap();
        }
        p.compute(0, 1000.0, None);
        assert!(!p.is_constant() && p.values()[50] == 50.0 && p.values()[127] == 99.0);
        p.compute(128, 1000.0, None);
        assert_eq!((p.events.len(), p.is_constant(), p.value()), (1, true, 99.0));
        p.compute(256, 1000.0, Some(&[1.0; 128]));
        assert_eq!((p.first(), p.value()), (100.0, 99.0));
        p.compute(384, 1000.0, Some(&[f32::NAN; 128]));
        assert_eq!(p.first(), 1.0);
        // Setting the value over and over needs no more room.
        (0..10).for_each(|value| p.set_value(value as f32, 1.0).unwrap());
        assert_eq!((p.events.len(), p.value()), (2, 9.0));
    }

    #[test]
    fn a_target_goes_on_after_its_past_is_forgotten() {
        let mut p = param(1.0);
        p.set_value_at(3.0, 0.0, 0.0).unwrap();
        p.set_target_at(0.0, 0.01, 0.1, 0.0).unwrap();
        let expected = p.intrinsic(0.3);
        p.compute(128, 1000.0, None);
        p.compute(256, 1000.0, None);
        assert!(near(p.intrinsic(0.3), expected) && near(f64::from(p.values()[44]), expected));
    }

    #[test]
    fn control_rate_is_the_same_all_quantum() {
        let traits = Traits::new(1.0, 0.0, 10.0).control();
        let mut p = Param::new(traits, 1.0, 128, &Ledger::default()).unwrap();
        assert_eq!(p.set_rate(Rate::Audio).unwrap_err().kind, Kind::InvalidState);
        p.set_value_at(0.0, 0.0, 0.0).unwrap();
        p.ramp_to(1.0, false, 0.256, 0.0).unwrap();
        p.compute(128, 1000.0, None);
        assert!(p.is_constant() && p.values()[127] == 0.5);
    }

    #[test]
    fn values_stay_in_range() {
        let mut p = Param::new(Traits::new(0.0, -1.0, 1.0), 5.0, 4, &Ledger::default()).unwrap();
        assert_eq!((p.value(), p.first()), (1.0, 1.0));
        p.set_value(-7.0, 0.0).unwrap();
        assert_eq!(p.value(), -1.0);
    }

    #[test]
    fn events_have_a_limit() {
        let mut p = param(0.0);
        (0..MOST_EVENTS).for_each(|at| p.set_value_at(0.0, at as f64, 0.0).unwrap());
        assert_eq!(p.set_value_at(0.0, 1e9, 0.0).unwrap_err().kind, Kind::NotSupported);
    }
}
