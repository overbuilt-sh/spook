//! How a parameter's value moves over time: §1.6 AudioParam, §1.6.3 Computation of Value.

use crate::error::{Fault, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutomationRate {
    ARate,
    KRate,
}

impl AutomationRate {
    pub fn name(self) -> &'static str {
        match self {
            Self::ARate => "a-rate",
            Self::KRate => "k-rate",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "a-rate" => Some(Self::ARate),
            "k-rate" => Some(Self::KRate),
            _ => None,
        }
    }
}

/// One scheduled change of a parameter, §1.6.2.
#[derive(Clone, Debug, PartialEq)]
enum Event {
    SetValue {
        time: f64,
        value: f32,
    },
    Linear {
        time: f64,
        value: f32,
    },
    Exponential {
        time: f64,
        value: f32,
    },
    SetTarget {
        time: f64,
        target: f32,
        tau: f32,
    },
    /// `cutoff` is set by `cancelAndHoldAtTime`: the curve is sampled as the
    /// original one and held at the value it has at `cutoff`.
    Curve {
        time: f64,
        duration: f64,
        values: Vec<f32>,
        cutoff: Option<f64>,
    },
}

impl Event {
    fn time(&self) -> f64 {
        match self {
            Self::SetValue { time, .. }
            | Self::Linear { time, .. }
            | Self::Exponential { time, .. }
            | Self::SetTarget { time, .. }
            | Self::Curve { time, .. } => *time,
        }
    }

    /// The end of a ramp, and whether it is exponential.
    fn ramp(&self) -> Option<(f32, bool)> {
        match self {
            Self::Linear { value, .. } => Some((*value, false)),
            Self::Exponential { value, .. } => Some((*value, true)),
            _ => None,
        }
    }
}

/// One `AudioParam`: its nominal range, its current value, and its schedule.
#[derive(Clone, Debug)]
pub struct Param {
    default_value: f32,
    min_value: f32,
    max_value: f32,
    rate: AutomationRate,
    /// Whether this parameter is always k-rate, §1.6.1 AutomationRate.
    only_k_rate: bool,
    /// The `value` attribute and the value when no event has happened yet.
    current: f32,
    events: Vec<Event>,
    /// The values computed for the current render quantum.
    values: Vec<f32>,
}

fn valid_time(time: f64) -> Result<f64> {
    if !time.is_finite() || time < 0.0 {
        return Err(Fault::range("The time must be finite and not negative"));
    }
    Ok(time)
}

impl Param {
    pub fn new(default_value: f32, min_value: f32, max_value: f32, rate: AutomationRate) -> Self {
        Self {
            default_value,
            min_value,
            max_value,
            rate,
            only_k_rate: false,
            current: default_value,
            events: Vec::new(),
            values: vec![default_value; crate::block::QUANTUM],
        }
    }

    /// A parameter whose automation rate cannot be changed to a-rate.
    pub fn k_rate_only(default_value: f32, min_value: f32, max_value: f32) -> Self {
        let mut param = Self::new(default_value, min_value, max_value, AutomationRate::KRate);
        param.only_k_rate = true;
        param
    }

    pub fn default_value(&self) -> f32 {
        self.default_value
    }

    pub fn min_value(&self) -> f32 {
        self.min_value
    }

    pub fn max_value(&self) -> f32 {
        self.max_value
    }

    pub fn rate(&self) -> AutomationRate {
        self.rate
    }

    /// The `automationRate` attribute, §1.6.1.
    pub fn set_rate(&mut self, rate: AutomationRate) -> Result<()> {
        if rate == AutomationRate::ARate && self.only_k_rate {
            return Err(Fault::invalid_state("This parameter can only be k-rate"));
        }
        self.rate = rate;
        Ok(())
    }

    /// The `value` attribute as it was last seen.
    pub fn value(&self) -> f32 {
        self.current
    }

    /// Setting `value` assigns the current value and schedules a SetValue event
    /// at the context's current time, §1.6.1 value.
    pub fn set_value(&mut self, value: f32, now: f64) -> Result<()> {
        self.current = value;
        self.set_value_at_time(value, now, now)
    }

    /// Whether another event may be scheduled at `time` without falling into a
    /// running value curve, §1.6.2.
    fn check_clear_of_curves(&self, time: f64) -> Result<()> {
        for event in &self.events {
            if let Event::Curve { time: start, duration, .. } = event
                && time >= *start
                && time < start + duration
            {
                return Err(Fault::not_supported("The time is inside a value curve"));
            }
        }
        Ok(())
    }

    /// Inserts an event after all events at the same time, keeping time order.
    fn insert(&mut self, event: Event) {
        let time = event.time();
        let at = self.events.iter().position(|known| known.time() > time).unwrap_or(self.events.len());
        self.events.insert(at, event);
    }

    /// The place where an event at `time` goes.
    fn position(&self, time: f64) -> usize {
        self.events.iter().position(|known| known.time() > time).unwrap_or(self.events.len())
    }

    pub fn set_value_at_time(&mut self, value: f32, start_time: f64, now: f64) -> Result<()> {
        let start = valid_time(start_time)?.max(now);
        self.check_clear_of_curves(start)?;
        self.insert(Event::SetValue { time: start, value });
        Ok(())
    }

    /// Makes a ramp follow a SetTarget that has already started, §1.6.2
    /// linearRampToValueAtTime / exponentialRampToValueAtTime.
    fn settle_target_before_ramp(&mut self, time: f64, now: f64) {
        let at = self.position(time);
        let Some(Event::SetTarget { time: start, .. }) = at.checked_sub(1).and_then(|i| self.events.get(i))
        else {
            return;
        };
        if *start >= now {
            return;
        }
        let value = self.intrinsic(now);
        self.insert(Event::SetValue { time: now, value });
    }

    /// The event that a ramp with no predecessor starts from, §1.6.2: it
    /// behaves as if setValueAtTime(value, currentTime) were called.
    fn ensure_ramp_start(&mut self, time: f64, now: f64) {
        if self.position(time) == 0 && self.events.iter().all(|event| event.time() > time) {
            let value = self.intrinsic(now);
            self.insert(Event::SetValue { time: now, value });
        }
    }

    pub fn linear_ramp_to_value_at_time(&mut self, value: f32, end_time: f64, now: f64) -> Result<()> {
        let time = valid_time(end_time)?.max(now);
        self.check_clear_of_curves(time)?;
        self.settle_target_before_ramp(time, now);
        self.ensure_ramp_start(time, now);
        self.insert(Event::Linear { time, value });
        Ok(())
    }

    pub fn exponential_ramp_to_value_at_time(&mut self, value: f32, end_time: f64, now: f64) -> Result<()> {
        let time = valid_time(end_time)?.max(now);
        if value == 0.0 {
            return Err(Fault::range("An exponential ramp cannot reach zero"));
        }
        self.check_clear_of_curves(time)?;
        self.settle_target_before_ramp(time, now);
        self.ensure_ramp_start(time, now);
        self.insert(Event::Exponential { time, value });
        Ok(())
    }

    pub fn set_target_at_time(&mut self, target: f32, start_time: f64, tau: f32, now: f64) -> Result<()> {
        let start = valid_time(start_time)?.max(now);
        if !tau.is_finite() || tau < 0.0 {
            return Err(Fault::range("The time constant must not be negative"));
        }
        self.check_clear_of_curves(start)?;
        self.insert(Event::SetTarget { time: start, target, tau });
        Ok(())
    }

    pub fn set_value_curve_at_time(
        &mut self,
        values: Vec<f32>,
        start_time: f64,
        duration: f64,
        now: f64,
    ) -> Result<()> {
        let start = valid_time(start_time)?.max(now);
        if !duration.is_finite() || duration <= 0.0 {
            return Err(Fault::range("The duration must be positive"));
        }
        if values.len() < 2 {
            return Err(Fault::invalid_state("A value curve needs at least two values"));
        }
        self.check_clear_of_curves(start)?;
        let end = start + duration;
        if self.events.iter().any(|event| event.time() > start && event.time() < end) {
            return Err(Fault::not_supported("Another event is inside the value curve"));
        }
        self.insert(Event::Curve { time: start, duration, values, cutoff: None });
        Ok(())
    }

    pub fn cancel_scheduled_values(&mut self, cancel_time: f64, now: f64) -> Result<()> {
        let time = valid_time(cancel_time)?.max(now);
        self.events.retain(|event| match event {
            Event::Curve { time: start, duration, .. } if *start < time && time <= start + duration => false,
            event => event.time() < time,
        });
        Ok(())
    }

    pub fn cancel_and_hold_at_time(&mut self, cancel_time: f64, now: f64) -> Result<()> {
        let time = valid_time(cancel_time)?.max(now);
        let e1 = self.events.iter().rposition(|event| event.time() <= time);
        let e2 = self.events.iter().position(|event| event.time() > time);
        if let Some(index) = e2
            && self.events[index].ramp().is_some()
        {
            let value = self.intrinsic(time);
            if let Some(Event::Linear { time: at, value: v } | Event::Exponential { time: at, value: v }) =
                self.events.get_mut(index)
            {
                *at = time;
                *v = value;
            }
            self.events.truncate(index + 1);
            return Ok(());
        }
        if let Some(index) = e1 {
            let first = self.events[index].clone();
            match first {
                Event::SetTarget { .. } => {
                    let value = self.intrinsic(time);
                    self.events.retain(|event| event.time() <= time);
                    self.insert(Event::SetValue { time, value });
                }
                Event::Curve { time: start, duration, cutoff, .. } => {
                    let end = cutoff.map_or(start + duration, |c| c.min(start + duration));
                    if time <= start + duration
                        && time < end
                        && let Some(Event::Curve { cutoff: slot, .. }) = self.events.get_mut(index)
                    {
                        *slot = Some(time);
                    }
                }
                _ => {}
            }
        }
        self.events.retain(|event| event.time() <= time);
        Ok(())
    }

    /// The value that the parameter's own schedule gives at `time`, ignoring
    /// signals connected to it, §1.6.3 paramIntrinsicValue.
    pub fn intrinsic(&self, time: f64) -> f32 {
        enum Segment<'a> {
            Hold,
            Target { start: f64, from: f32, target: f32, tau: f32 },
            Curve { start: f64, duration: f64, values: &'a [f32], cutoff: Option<f64> },
        }

        let curve_at = |start: f64, duration: f64, values: &[f32], cutoff: Option<f64>, t: f64| -> f32 {
            let end = start + duration;
            let limit = cutoff.map_or(end, |cutoff| cutoff.min(end));
            let t = t.min(limit);
            if t >= end {
                return values.last().copied().unwrap_or(0.0);
            }
            if t <= start || values.len() < 2 {
                return values.first().copied().unwrap_or(0.0);
            }
            let position = (values.len() - 1) as f64 * ((t - start) / duration);
            let index = (position.floor() as usize).min(values.len() - 2);
            let fraction = (position - index as f64) as f32;
            let (a, b) = (values[index], values[index + 1]);
            a + (b - a) * fraction
        };

        if self.events.is_empty() {
            return self.current;
        }
        let mut hold = self.current;
        let mut segment = Segment::Hold;
        let mut anchor_time = 0.0;
        let mut anchor_value = self.current;
        for event in &self.events {
            let at = event.time();
            if at > time {
                if let Some((end_value, exponential)) = event.ramp() {
                    if let Segment::Curve { start, duration, values, cutoff } = &segment {
                        let end = start + duration;
                        let limit = cutoff.map_or(end, |cutoff| cutoff.min(end));
                        if time < limit {
                            return curve_at(*start, *duration, values, *cutoff, time);
                        }
                    }
                    if time <= anchor_time {
                        return anchor_value;
                    }
                    return ramp(anchor_time, anchor_value, at, end_value, exponential, time);
                }
                return match &segment {
                    Segment::Hold => hold,
                    Segment::Target { start, from, target, tau } => {
                        target_at(*start, *from, *target, *tau, time)
                    }
                    Segment::Curve { start, duration, values, cutoff } => {
                        curve_at(*start, *duration, values, *cutoff, time)
                    }
                };
            }
            let value_at_event = match &segment {
                Segment::Hold => hold,
                Segment::Target { start, from, target, tau } => target_at(*start, *from, *target, *tau, at),
                Segment::Curve { start, duration, values, cutoff } => {
                    curve_at(*start, *duration, values, *cutoff, at)
                }
            };
            match event {
                Event::SetValue { value, .. }
                | Event::Linear { value, .. }
                | Event::Exponential { value, .. } => {
                    hold = *value;
                    segment = Segment::Hold;
                    anchor_time = at;
                    anchor_value = *value;
                }
                Event::SetTarget { target, tau, .. } => {
                    if *tau <= 0.0 {
                        hold = *target;
                        segment = Segment::Hold;
                        anchor_time = at;
                        anchor_value = *target;
                    } else {
                        segment =
                            Segment::Target { start: at, from: value_at_event, target: *target, tau: *tau };
                        anchor_time = at;
                        anchor_value = value_at_event;
                    }
                }
                Event::Curve { values, duration, cutoff, .. } => {
                    let end = cutoff.map_or(at + duration, |cutoff| cutoff.min(at + duration));
                    segment = Segment::Curve { start: at, duration: *duration, values, cutoff: *cutoff };
                    anchor_time = end;
                    anchor_value = curve_at(at, *duration, values, *cutoff, end);
                }
            }
        }
        match &segment {
            Segment::Hold => hold,
            Segment::Target { start, from, target, tau } => target_at(*start, *from, *target, *tau, time),
            Segment::Curve { start, duration, values, cutoff } => {
                curve_at(*start, *duration, values, *cutoff, time)
            }
        }
    }

    /// Computes the values of this parameter for a render quantum that starts
    /// at frame `frame`, with the summed signal that is connected to it in `input`.
    /// `frame` is the first sample of the quantum in the context's time.
    pub fn compute(&mut self, frame: u64, sample_rate: f32, input: &[f32]) {
        let first_time = frame as f64 / f64::from(sample_rate);
        let intrinsic = self.intrinsic(first_time);
        self.current = intrinsic;
        let mut values = std::mem::take(&mut self.values);
        let quantum = values.len();
        let clean = |value: f32, default: f32| -> f32 { if value.is_nan() { default } else { value } };
        let clamp = |value: f32, min: f32, max: f32| value.clamp(min, max);
        match self.rate {
            AutomationRate::KRate => {
                let added = input.first().copied().unwrap_or(0.0);
                let value =
                    clamp(clean(intrinsic + added, self.default_value), self.min_value, self.max_value);
                values.fill(value);
            }
            AutomationRate::ARate => {
                for (index, slot) in values.iter_mut().enumerate().take(quantum) {
                    let time = (frame + index as u64) as f64 / f64::from(sample_rate);
                    let intrinsic = if index == 0 { intrinsic } else { self.intrinsic(time) };
                    let added = input.get(index).copied().unwrap_or(0.0);
                    let value =
                        clamp(clean(intrinsic + added, self.default_value), self.min_value, self.max_value);
                    *slot = value;
                }
            }
        }
        self.values = values;
    }

    /// The values that [`Param::compute`] left for the current quantum.
    pub fn values(&self) -> &[f32] {
        &self.values
    }

    pub fn value_at(&self, index: usize) -> f32 {
        self.values.get(index).copied().unwrap_or(0.0)
    }
}

fn target_at(start: f64, from: f32, target: f32, tau: f32, time: f64) -> f32 {
    if tau <= 0.0 {
        return target;
    }
    let elapsed = (time - start).max(0.0);
    let value = f64::from(target) + f64::from(from - target) * (-elapsed / f64::from(tau)).exp();
    value as f32
}

fn ramp(
    start_time: f64,
    start_value: f32,
    end_time: f64,
    end_value: f32,
    exponential: bool,
    time: f64,
) -> f32 {
    if end_time <= start_time {
        return end_value;
    }
    let t = ((time - start_time) / (end_time - start_time)).clamp(0.0, 1.0);
    if !exponential {
        return (f64::from(start_value) + f64::from(end_value - start_value) * t) as f32;
    }
    if start_value == 0.0
        || end_value == 0.0
        || start_value.is_nan()
        || end_value.is_nan()
        || (start_value < 0.0) != (end_value < 0.0)
    {
        return start_value;
    }
    (f64::from(start_value) * (f64::from(end_value) / f64::from(start_value)).powf(t)) as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Kind;

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-5
    }

    #[test]
    fn a_set_value_holds_until_the_next_event() {
        let mut p = Param::new(1.0, -10.0, 10.0, AutomationRate::ARate);
        assert_eq!(p.intrinsic(0.0), 1.0);
        p.set_value_at_time(2.0, 1.0, 0.0).unwrap();
        assert_eq!(p.intrinsic(0.5), 1.0);
        assert_eq!(p.intrinsic(1.0), 2.0);
        assert_eq!(p.intrinsic(5.0), 2.0);
        p.set_value_at_time(-3.0, 2.0, 0.0).unwrap();
        assert_eq!(p.intrinsic(1.9), 2.0);
        assert_eq!(p.intrinsic(2.0), -3.0);
    }

    #[test]
    fn a_linear_ramp_runs_from_the_previous_event() {
        let mut p = Param::new(0.0, -100.0, 100.0, AutomationRate::ARate);
        p.set_value_at_time(1.0, 0.0, 0.0).unwrap();
        p.linear_ramp_to_value_at_time(5.0, 2.0, 0.0).unwrap();
        assert!(near(p.intrinsic(0.0), 1.0));
        assert!(near(p.intrinsic(1.0), 3.0));
        assert!(near(p.intrinsic(2.0), 5.0));
        assert!(near(p.intrinsic(4.0), 5.0));
    }

    #[test]
    fn a_ramp_without_a_previous_event_starts_now() {
        let mut p = Param::new(1.0, -100.0, 100.0, AutomationRate::ARate);
        p.linear_ramp_to_value_at_time(3.0, 1.0, 0.0).unwrap();
        assert!(near(p.intrinsic(0.0), 1.0));
        assert!(near(p.intrinsic(0.5), 2.0));
        assert!(near(p.intrinsic(1.0), 3.0));
    }

    #[test]
    fn an_exponential_ramp_cannot_cross_zero() {
        let mut p = Param::new(1.0, -100.0, 100.0, AutomationRate::ARate);
        assert_eq!(p.exponential_ramp_to_value_at_time(0.0, 1.0, 0.0).unwrap_err().kind, Kind::Range);
        p.set_value_at_time(1.0, 0.0, 0.0).unwrap();
        p.exponential_ramp_to_value_at_time(4.0, 2.0, 0.0).unwrap();
        assert!(near(p.intrinsic(1.0), 2.0));
        let mut q = Param::new(1.0, -100.0, 100.0, AutomationRate::ARate);
        q.set_value_at_time(1.0, 0.0, 0.0).unwrap();
        q.exponential_ramp_to_value_at_time(-4.0, 2.0, 0.0).unwrap();
        assert!(near(q.intrinsic(1.0), 1.0));
    }

    #[test]
    fn set_target_approaches_its_target() {
        let mut p = Param::new(1.0, -100.0, 100.0, AutomationRate::ARate);
        p.set_target_at_time(0.0, 1.0, 1.0, 0.0).unwrap();
        assert_eq!(p.intrinsic(0.5), 1.0);
        assert!(near(p.intrinsic(1.0), 1.0));
        assert!(near(p.intrinsic(1.5), (-0.5f64).exp() as f32));
        assert!(p.intrinsic(20.0).abs() < 1e-6);
        let mut q = Param::new(1.0, -100.0, 100.0, AutomationRate::ARate);
        q.set_target_at_time(5.0, 0.0, 0.0, 0.0).unwrap();
        assert_eq!(q.intrinsic(0.0), 5.0);
        assert_eq!(q.set_target_at_time(0.0, 0.0, -1.0, 0.0).unwrap_err().kind, Kind::Range);
    }

    #[test]
    fn a_ramp_after_a_started_set_target_starts_at_now() {
        let mut p = Param::new(0.0, -100.0, 100.0, AutomationRate::ARate);
        p.set_target_at_time(10.0, 0.0, 1.0, 0.0).unwrap();
        // At now = 1 the target is at 10 * (1 - e^-1).
        let at_one = p.intrinsic(1.0);
        p.linear_ramp_to_value_at_time(0.0, 2.0, 1.0).unwrap();
        assert!(near(p.intrinsic(1.0), at_one));
        assert!(near(p.intrinsic(1.5), at_one / 2.0));
        assert!(near(p.intrinsic(2.0), 0.0));
    }

    #[test]
    fn a_value_curve_is_interpolated_and_held() {
        let mut p = Param::new(0.0, -100.0, 100.0, AutomationRate::ARate);
        p.set_value_curve_at_time(vec![0.0, 1.0, 0.5], 1.0, 2.0, 0.0).unwrap();
        assert_eq!(p.intrinsic(0.5), 0.0);
        assert!(near(p.intrinsic(1.0), 0.0));
        assert!(near(p.intrinsic(2.0), 1.0));
        assert!(near(p.intrinsic(2.5), 0.75));
        assert!(near(p.intrinsic(3.0), 0.5));
        assert!(near(p.intrinsic(9.0), 0.5));
        assert_eq!(p.intrinsic(0.0), 0.0);
    }

    #[test]
    fn events_cannot_land_inside_a_running_curve() {
        let mut p = Param::new(0.0, -100.0, 100.0, AutomationRate::ARate);
        p.set_value_curve_at_time(vec![0.0, 1.0], 1.0, 2.0, 0.0).unwrap();
        assert_eq!(p.set_value_at_time(1.0, 1.5, 0.0).unwrap_err().kind, Kind::NotSupported);
        assert_eq!(p.set_value_at_time(1.0, 3.0, 0.0).unwrap(), ());
        assert_eq!(
            p.set_value_curve_at_time(vec![0.0, 1.0], 2.5, 0.1, 0.0).unwrap_err().kind,
            Kind::NotSupported
        );
        let mut q = Param::new(0.0, -100.0, 100.0, AutomationRate::ARate);
        q.set_value_at_time(1.0, 2.0, 0.0).unwrap();
        assert_eq!(
            q.set_value_curve_at_time(vec![0.0, 1.0], 1.0, 2.0, 0.0).unwrap_err().kind,
            Kind::NotSupported
        );
        assert_eq!(q.set_value_curve_at_time(vec![0.0], 1.0, 2.0, 0.0).unwrap_err().kind, Kind::InvalidState);
        assert_eq!(q.set_value_curve_at_time(vec![0.0, 1.0], 1.0, 0.0, 0.0).unwrap_err().kind, Kind::Range);
    }

    #[test]
    fn events_are_clamped_to_now_and_negatives_fail() {
        let mut p = Param::new(0.0, -100.0, 100.0, AutomationRate::ARate);
        assert_eq!(p.set_value_at_time(1.0, -1.0, 0.0).unwrap_err().kind, Kind::Range);
        assert_eq!(p.linear_ramp_to_value_at_time(1.0, f64::NAN, 0.0).unwrap_err().kind, Kind::Range);
        p.set_value_at_time(1.0, 0.5, 2.0).unwrap();
        assert_eq!(p.intrinsic(1.0), 0.0);
        assert_eq!(p.intrinsic(2.0), 1.0);
        assert_eq!(p.cancel_scheduled_values(-1.0, 0.0).unwrap_err().kind, Kind::Range);
    }

    #[test]
    fn cancelling_removes_later_events() {
        let mut p = Param::new(0.0, -100.0, 100.0, AutomationRate::ARate);
        p.set_value_at_time(1.0, 0.0, 0.0).unwrap();
        p.set_value_at_time(2.0, 1.0, 0.0).unwrap();
        p.cancel_scheduled_values(0.5, 0.0).unwrap();
        assert_eq!(p.intrinsic(0.4), 1.0);
        assert_eq!(p.intrinsic(2.0), 1.0);

        let mut q = Param::new(0.0, -100.0, 100.0, AutomationRate::ARate);
        q.set_value_curve_at_time(vec![0.0, 1.0], 1.0, 2.0, 0.0).unwrap();
        q.cancel_scheduled_values(2.0, 0.0).unwrap();
        assert_eq!(q.intrinsic(2.0), 0.0);
    }

    #[test]
    fn cancel_and_hold_keeps_the_value_of_that_moment() {
        let mut p = Param::new(0.0, -100.0, 100.0, AutomationRate::ARate);
        p.set_value_at_time(1.0, 0.0, 0.0).unwrap();
        p.linear_ramp_to_value_at_time(5.0, 2.0, 0.0).unwrap();
        p.set_value_at_time(9.0, 3.0, 0.0).unwrap();
        p.cancel_and_hold_at_time(1.0, 0.0).unwrap();
        assert!(near(p.intrinsic(1.0), 3.0));
        assert!(near(p.intrinsic(1.5), 3.0));
        assert!(near(p.intrinsic(4.0), 3.0));

        let mut q = Param::new(0.0, -100.0, 100.0, AutomationRate::ARate);
        q.set_target_at_time(10.0, 0.0, 1.0, 0.0).unwrap();
        let held = q.intrinsic(1.0);
        q.cancel_and_hold_at_time(1.0, 0.0).unwrap();
        assert!(near(q.intrinsic(1.0), held));
        assert!(near(q.intrinsic(5.0), held));

        let mut c = Param::new(0.0, -100.0, 100.0, AutomationRate::ARate);
        c.set_value_curve_at_time(vec![0.0, 1.0, 0.0], 1.0, 2.0, 0.0).unwrap();
        let held = c.intrinsic(2.0);
        c.cancel_and_hold_at_time(2.0, 0.0).unwrap();
        assert!(near(c.intrinsic(2.0), held));
        assert!(near(c.intrinsic(9.0), held));
    }

    #[test]
    fn the_slot_follows_the_schedule_and_clamps_when_applied() {
        let mut p = Param::new(0.0, 0.0, 1.0, AutomationRate::ARate);
        p.set_value_at_time(0.5, 0.0, 0.0).unwrap();
        p.linear_ramp_to_value_at_time(4.0, 1.0, 0.0).unwrap();
        p.linear_ramp_to_value_at_time(0.0, 2.0, 0.0).unwrap();
        let input = vec![0.0; 128];
        p.compute(0, 1000.0, &input);
        assert!(near(p.value(), 0.5));
        assert!(near(p.values()[0], 0.5));
        assert!(near(p.values()[50], 0.675));
        assert!(near(p.values()[100], 0.85));
        p.compute(2048, 1000.0, &input);
        assert!(near(p.value(), 0.0));
    }

    #[test]
    fn k_rate_fills_the_quantum_with_one_value() {
        let mut p = Param::k_rate_only(1.0, -100.0, 100.0);
        assert_eq!(p.set_rate(AutomationRate::ARate).unwrap_err().kind, Kind::InvalidState);
        p.set_value_at_time(0.0, 0.0, 0.0).unwrap();
        p.linear_ramp_to_value_at_time(1.0, 1.0, 0.0).unwrap();
        let mut input = vec![0.0; 128];
        input[0] = 0.25;
        input[1] = 10.0;
        p.compute(0, 1000.0, &input);
        assert!(p.values().iter().all(|v| near(*v, 0.25)));
    }

    #[test]
    fn nan_becomes_the_default() {
        let mut p = Param::new(2.0, -100.0, 100.0, AutomationRate::ARate);
        let input = vec![f32::NAN; 128];
        p.compute(0, 1000.0, &input);
        assert_eq!(p.values()[0], 2.0);
    }
}
