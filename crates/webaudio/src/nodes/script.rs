//! Lets the page make sound, a buffer at a time:
//! <https://webaudio.github.io/web-audio-api/#ScriptProcessorNode>

use super::{Activity, Io};
use crate::error::{Fault, Result};
use std::collections::VecDeque;

/// Samples of some channels.
pub type Samples = Vec<Vec<f32>>;

/// What a page is asked to do.
#[derive(Debug)]
pub struct Request {
    pub input: Samples,
    /// When the answer will be heard, in seconds.
    pub time: f64,
}

pub struct Script {
    pub size: usize,
    pub inputs: usize,
    pub outputs: usize,
    filled: Samples,
    request: Option<Request>,
    /// How many requests the page has not answered.
    waiting: usize,
    answers: VecDeque<Samples>,
    /// How much of the first answer has been heard.
    heard: usize,
}

/// How many requests may wait for a page that is busy.
const PATIENCE: usize = 4;

impl Script {
    pub fn new(size: usize, inputs: usize, outputs: usize) -> Result<Self> {
        let size = if size == 0 { 1024 } else { size };
        if !(256..=16_384).contains(&size) || !size.is_power_of_two() {
            return Err(Fault::index_size("The buffer size is not a power of two from 256 to 16384"));
        }
        let most = crate::buffer::MOST_CHANNELS;
        if inputs > most || outputs > most || inputs + outputs == 0 {
            return Err(Fault::index_size("The numbers of channels are not supported"));
        }
        Ok(Self {
            size,
            inputs,
            outputs,
            filled: vec![Vec::with_capacity(size); inputs.max(1)],
            request: None,
            waiting: 0,
            answers: VecDeque::new(),
            heard: 0,
        })
    }

    pub fn has_request(&self) -> bool {
        self.request.is_some()
    }

    pub fn take_request(&mut self) -> Option<Request> {
        self.request.take()
    }

    pub fn answer(&mut self, samples: Samples) {
        self.waiting = self.waiting.saturating_sub(1);
        self.answers.push_back(samples);
        // What comes late is not worth waiting for even longer.
        while self.answers.len() > 2 {
            self.answers.pop_front();
            self.heard = 0;
        }
    }

    pub fn process(&mut self, io: &mut Io) -> Activity {
        let input = &io.inputs[0];
        let mut done = 0;
        let output = &mut io.outputs[0];
        output.silence(self.outputs.max(1));
        while done < io.frames {
            let count = (self.size - self.filled[0].len()).min(io.frames - done);
            for (channel, filled) in self.filled.iter_mut().enumerate() {
                if channel < input.block.channels() {
                    filled.extend_from_slice(&input.block.channel(channel)[done..done + count]);
                } else {
                    filled.resize(filled.len() + count, 0.0);
                }
            }
            if let Some(answer) = self.answers.front() {
                for (channel, samples) in answer.iter().enumerate().take(self.outputs) {
                    if let Some(samples) = samples.get(self.heard..self.heard + count) {
                        output.channel_mut(channel)[done..done + count].copy_from_slice(samples);
                    }
                }
                self.heard += count;
                if self.heard >= self.size {
                    self.heard = 0;
                    self.answers.pop_front();
                }
            }
            done += count;
            if self.filled[0].len() == self.size {
                let empty = vec![Vec::with_capacity(self.size); self.filled.len()];
                let mut input = std::mem::replace(&mut self.filled, empty);
                input.truncate(self.inputs);
                if self.waiting < PATIENCE && self.request.is_none() {
                    self.waiting += 1;
                    let time = (io.frame + (done + self.size) as u64) as f64 / io.rate;
                    self.request = Some(Request { input, time });
                }
            }
        }
        Activity { is_active: self.outputs > 0, has_tail: false }
    }
}
