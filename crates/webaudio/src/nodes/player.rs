//! Plays samples from memory:
//! <https://webaudio.github.io/web-audio-api/#AudioBufferSourceNode>

use super::schedule::{Schedule, check_time, snap};
use super::{Activity, Io};
use crate::block::Block;
use crate::buffer::Sound;
use crate::error::Result;
use std::sync::Arc;

/// How long a source that has started waits for its buffer, in samples.
const PATIENCE: u64 = 1024;

#[derive(Default)]
pub struct Player {
    pub schedule: Schedule,
    sound: Option<Arc<Sound>>,
    pub is_looping: bool,
    /// In seconds of the buffer.
    pub loop_start: f64,
    pub loop_end: f64,
    offset: f64,
    duration: f64,
    /// The frame at which this started without a buffer.
    waiting_since: Option<u64>,
    /// Where this is once it plays, in samples of the buffer.
    place: Option<Place>,
}

#[derive(Clone, Copy)]
struct Place {
    offset: f64,
    at: f64,
    played: f64,
    is_in_loop: bool,
}

/// The part of a buffer that repeats, in samples.
#[derive(Clone, Copy)]
struct Range {
    start: f64,
    end: f64,
}

impl Player {
    pub fn set_sound(&mut self, sound: Option<Arc<Sound>>) {
        self.sound = sound;
    }

    pub fn start(&mut self, when: f64, offset: f64, duration: Option<f64>, now: f64) -> Result<()> {
        check_time(offset)?;
        check_time(duration.unwrap_or(0.0))?;
        self.schedule.start(when, now)?;
        (self.offset, self.duration) = (offset, duration.unwrap_or(f64::INFINITY));
        Ok(())
    }

    fn range(&self, sound: &Sound) -> Option<Range> {
        let (rate, frames) = (f64::from(sound.rate), sound.frames() as f64);
        if !self.is_looping {
            return None;
        }
        let (start, end) = (snap(self.loop_start * rate), snap(self.loop_end * rate).min(frames));
        // Points beyond the end would leave nothing to repeat.
        let is_valid = start >= 0.0 && self.loop_end > 0.0 && self.loop_start < self.loop_end && start < end;
        Some(if is_valid { Range { start, end } } else { Range { start: 0.0, end: frames } })
    }

    pub fn process(&mut self, io: &mut Io) -> Activity {
        let Some(sound) = self.sound.clone().filter(|sound| sound.frames() > 0) else {
            // Without a buffer this ends at once, but one that is set right
            // after the start still counts.
            if self.schedule.is_pending() {
                let since = *self.waiting_since.get_or_insert(io.frame);
                if io.frame + io.frames as u64 - since > PATIENCE {
                    self.schedule.finish();
                }
            }
            return Activity::IDLE;
        };
        let Some(window) = self.schedule.window(io.frame, io.frames, io.rate) else { return Activity::IDLE };
        let rate = f64::from(sound.rate);
        let (speed, detune) = (f64::from(io.params[0].first()), f64::from(io.params[1].first()));
        let step = speed * (detune / 1200.0).exp2() * rate / io.rate;
        let step = if step.is_finite() { step } else { 0.0 };
        let range = self.range(&sound);
        let frames = sound.frames() as f64;
        let mut place = self.place.unwrap_or_else(|| {
            let offset = snap(self.offset * rate).clamp(0.0, frames);
            let offset = match range {
                Some(range) if step >= 0.0 => offset.min(range.end),
                Some(range) => offset.max(range.start),
                None => offset,
            };
            let late = window.late * step;
            let is_in_loop = range.is_some_and(|range| step >= 0.0 && offset >= range.end);
            Place { offset, at: offset + late, played: late.abs(), is_in_loop }
        });
        let output = &mut io.outputs[0];
        output.silence(sound.channels.len());
        let is_done = render(&sound, range, step, snap(self.duration * rate), &mut place, output, window);
        self.place = Some(place);
        if is_done {
            self.schedule.finish();
        }
        Activity::ACTIVE
    }
}

/// How close to the end of something a place is taken to be there.
const CLOSE: f64 = 1e-6;

/// Returns whether nothing follows.
fn render(
    sound: &Sound,
    range: Option<Range>,
    step: f64,
    duration: f64,
    place: &mut Place,
    output: &mut Block,
    window: super::schedule::Window,
) -> bool {
    let frames = sound.frames();
    if range.is_none() {
        place.is_in_loop = false;
    }
    let mut index = window.first;
    while index < window.end {
        if place.played >= duration - CLOSE {
            return true;
        }
        if let Some(range) = range {
            // What starts before a loop enters it at its start, and what plays
            // backwards from behind it at its end.
            place.is_in_loop |= if place.offset < range.end {
                place.at >= range.start
            } else {
                place.at < range.end
            };
            if place.is_in_loop && !(range.start..range.end - CLOSE).contains(&place.at) {
                let length = range.end - range.start;
                let into = (place.at - range.start).rem_euclid(length);
                place.at = range.start + if length - into <= CLOSE { 0.0 } else { into };
            }
        } else if (step > 0.0 && place.at >= frames as f64 - CLOSE) || (step < 0.0 && place.at < -CLOSE) {
            return true;
        }
        let end = match range {
            Some(range) if place.is_in_loop || place.at < range.end => range.end,
            _ => frames as f64,
        };
        // Most sounds are played as they are.
        if step == 1.0 && place.at >= 0.0 && place.at.fract() == 0.0 && end.fract() == 0.0 && place.at < end {
            let left = ((duration - place.played - CLOSE).ceil()).min(end - place.at);
            let count = (left as usize).clamp(1, window.end - index);
            let from = place.at as usize;
            for (channel, samples) in sound.channels.iter().enumerate() {
                let out = &mut output.channel_mut(channel)[index..index + count];
                out.copy_from_slice(&samples[from..from + count]);
            }
            index += count;
            place.at += count as f64;
            place.played += count as f64;
            continue;
        }
        if place.at > -CLOSE && place.at < frames as f64 - CLOSE {
            let at = place.at.max(0.0);
            let this = at as usize;
            let part = at - this as f64;
            let next = match range {
                Some(range) if place.is_in_loop && (this + 1) as f64 >= range.end => range.start as usize,
                _ => this + 1,
            };
            for (channel, samples) in sound.channels.iter().enumerate() {
                let first = f64::from(samples[this]);
                let change = match samples.get(next) {
                    Some(next) => f64::from(*next) - first,
                    // The sound goes on the way it was going.
                    None if this > 0 => first - f64::from(samples[this - 1]),
                    None => 0.0,
                };
                output.channel_mut(channel)[index] = (first + change * part) as f32;
            }
        }
        index += 1;
        place.at += step;
        place.played += step.abs();
    }
    // Knowing now that this was the last sample ends the source in time.
    let is_past_end = range.is_none() && step > 0.0 && place.at >= frames as f64 - CLOSE;
    is_past_end || place.played >= duration - CLOSE
}
