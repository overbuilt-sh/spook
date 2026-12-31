//! Rendering into memory, as fast as possible:
//! <https://webaudio.github.io/web-audio-api/#OfflineAudioContext>

use crate::nodes::script::Samples;
use crate::nodes::worklet::Pending;
use crate::shared::Shared;
use std::time::{Duration, Instant};

/// Why rendering paused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pause {
    /// It has taken a while, so the page gets to hear what happened, or the graph
    /// is over.
    Break,
    /// The page has to answer a request of a script processor.
    Request,
    /// The script of a worklet takes its time.
    Script,
    /// The frame to stop at has come.
    Stop,
    /// All that was asked for is there.
    Finished,
}

/// Some of the sound that a graph makes.
pub struct Offline {
    samples: Samples,
    length: usize,
    /// What a script still has to do for the quantum that is being made.
    pending: Option<Pending>,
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
        Some(Self { samples, length, pending: None })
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
            let mut waiting = self.pending.take();
            let graph = loop {
                // The page may have the graph while a script works.
                if let Some(pending) = &waiting
                    && !pending.wait(time.saturating_sub(start.elapsed()))
                {
                    self.pending = waiting;
                    return Pause::Script;
                }
                let mut graph = shared.lock_to_render();
                if shared.is_over() {
                    return Pause::Break;
                }
                match waiting {
                    Some(pending) => graph.resume(pending),
                    None if stop.is_some_and(|stop| graph.frame() >= stop) => return Pause::Stop,
                    None => {}
                }
                waiting = graph.advance();
                if waiting.is_none() {
                    break graph;
                }
            };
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

    /// Does something once the script that this waits for is done, which may be
    /// right now.
    pub fn when_ready(&self, tell: impl FnOnce() + Send + 'static) {
        match &self.pending {
            Some(pending) => pending.then(tell),
            None => tell(),
        }
    }

    /// The samples of each channel.
    pub fn into_samples(self) -> Samples {
        self.samples
    }
}
