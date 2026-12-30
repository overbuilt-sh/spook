//! Sound that something else makes at its own pace, such as a film:
//! <https://webaudio.github.io/web-audio-api/#MediaElementAudioSourceNode>

use super::{Activity, Io};
use std::time::Instant;

/// Where such sound comes from.
pub trait Feed: Send {
    /// Whether there is or soon may be some. If not, the graph can rest.
    fn is_on(&self) -> bool;

    /// Writes what comes next, of which the first sample is heard at `heard`.
    /// Returns how many channels it has: none, one on the left, or two.
    fn fill(&mut self, left: &mut [f32], right: &mut [f32], heard: Instant) -> usize;
}

pub fn process(feed: &mut dyn Feed, io: &mut Io) -> Activity {
    if !feed.is_on() {
        return Activity::IDLE;
    }
    let output = &mut io.outputs[0];
    output.silence(2);
    let (left, right) = output.pair_mut();
    let channels = feed.fill(left, right, io.heard);
    if channels == 1 {
        output.keep_first();
    }
    Activity { is_active: channels > 0, has_tail: true }
}
