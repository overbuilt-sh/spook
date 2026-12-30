//! When sources play:
//! <https://webaudio.github.io/web-audio-api/#AudioScheduledSourceNode>

use crate::error::{Fault, Result};

/// Times are products of a number of samples and a rate more often than not, so
/// what is this close to a sample is meant to be at it.
pub fn snap(frames: f64) -> f64 {
    let near = frames.round();
    if (frames - near).abs() < 1e-5 { near } else { frames }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Schedule {
    /// The time in seconds.
    start: Option<f64>,
    stop: f64,
    is_over: bool,
}

impl Default for Schedule {
    fn default() -> Self {
        Self { start: None, stop: f64::INFINITY, is_over: false }
    }
}

/// The part of a quantum in which a source plays.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Window {
    pub first: usize,
    pub end: usize,
    /// How many samples ago the sound started at `first`, if that is where it does.
    pub late: f64,
}

pub fn check_time(time: f64) -> Result<()> {
    if time >= 0.0 { Ok(()) } else { Err(Fault::range("The time must not be negative")) }
}

impl Schedule {
    pub fn start(&mut self, when: f64, now: f64) -> Result<()> {
        if self.start.is_some() {
            return Err(Fault::invalid_state("The source has been started before"));
        }
        check_time(when)?;
        self.start = Some(when.max(now));
        Ok(())
    }

    pub fn stop(&mut self, when: f64, now: f64) -> Result<()> {
        if self.start.is_none() {
            return Err(Fault::invalid_state("The source has not been started"));
        }
        check_time(when)?;
        if !self.is_over {
            self.stop = when.max(now);
        }
        Ok(())
    }

    pub fn start_time(&self) -> Option<f64> {
        self.start
    }

    /// Whether this plays now or will.
    pub fn is_pending(&self) -> bool {
        self.start.is_some() && !self.is_over
    }

    pub fn is_over(&self) -> bool {
        self.is_over
    }

    pub fn finish(&mut self) {
        self.is_over = true;
    }

    /// Finds when this plays in a quantum, and ends if the stop time is in it.
    pub fn window(&mut self, frame: u64, frames: usize, rate: f64) -> Option<Window> {
        let start = self.start.filter(|_| !self.is_over)?;
        let begin = frame as f64;
        let (start, stop) = (snap(start * rate), snap(self.stop * rate));
        let place = |time: f64| (time.ceil() - begin).clamp(0.0, frames as f64) as usize;
        let (first, end) = (place(start), place(stop));
        if stop <= begin + frames as f64 {
            self.is_over = true;
        }
        (first < end).then(|| Window { first, end, late: (begin + first as f64 - start).max(0.0) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_start_at_the_next_sample() {
        let mut schedule = Schedule::default();
        assert!(schedule.stop(1.0, 0.0).is_err() && schedule.start(-1.0, 0.0).is_err());
        schedule.start(130.25, 0.0).unwrap();
        assert!(schedule.start(1.0, 0.0).is_err());
        schedule.stop(300.0, 0.0).unwrap();
        assert_eq!(schedule.window(0, 128, 1.0), None);
        assert_eq!(schedule.window(128, 128, 1.0), Some(Window { first: 3, end: 128, late: 0.75 }));
        assert!(schedule.is_pending());
        assert_eq!(schedule.window(256, 128, 1.0).map(|window| window.end), Some(44));
        assert!(schedule.is_over() && schedule.window(384, 128, 1.0).is_none());
    }

    #[test]
    fn what_stops_before_it_starts_is_not_heard() {
        let mut schedule = Schedule::default();
        schedule.start(200.0, 0.0).unwrap();
        schedule.stop(100.0, 0.0).unwrap();
        assert_eq!(schedule.window(0, 128, 1.0), None);
        assert!(schedule.is_over());
    }
}
