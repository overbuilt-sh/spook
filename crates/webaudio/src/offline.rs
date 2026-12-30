//! Rendering into memory, as fast as possible:
//! <https://webaudio.github.io/web-audio-api/#OfflineAudioContext>

use crate::nodes::script::Samples;
use crate::shared::Shared;
use std::time::{Duration, Instant};

/// Why rendering paused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pause {
    /// It has taken a while, so the page gets to hear what happened.
    Break,
    /// The page has to answer a request of a script processor.
    Request,
    /// The frame to stop at has come.
    Stop,
    /// All that was asked for is there.
    Finished,
}

/// Some of the sound that a graph makes.
#[derive(Debug)]
pub struct Offline {
    samples: Samples,
    length: usize,
}

impl Offline {
    /// For so many samples of each channel, or nothing if there is no room.
    pub fn new(channels: usize, length: usize) -> Option<Self> {
        let mut samples = Vec::with_capacity(channels);
        for _ in 0..channels {
            let mut channel = Vec::new();
            channel.try_reserve_exact(length).ok()?;
            samples.push(channel);
        }
        Some(Self { samples, length })
    }

    pub fn is_finished(&self) -> bool {
        self.samples.iter().all(|channel| channel.len() >= self.length)
    }

    /// Goes on for about `time`, but not past the frame `stop`.
    pub fn render(&mut self, shared: &Shared, stop: Option<u64>, time: Duration) -> Pause {
        let start = Instant::now();
        loop {
            if self.is_finished() {
                return Pause::Finished;
            }
            let mut graph = shared.lock_to_render();
            if stop.is_some_and(|stop| graph.frame() >= stop) {
                return Pause::Stop;
            }
            graph.render();
            let output = graph.output();
            for (channel, samples) in self.samples.iter_mut().enumerate() {
                let count = output.frames().min(self.length - samples.len());
                if channel < output.channels() {
                    samples.extend_from_slice(&output.channel(channel)[..count]);
                } else {
                    samples.resize(samples.len() + count, 0.0);
                }
            }
            let has_request = graph.has_requests();
            drop(graph);
            if has_request {
                return Pause::Request;
            }
            if start.elapsed() >= time {
                return if self.is_finished() { Pause::Finished } else { Pause::Break };
            }
        }
    }

    /// The samples of each channel.
    pub fn into_samples(self) -> Samples {
        self.samples
    }
}
