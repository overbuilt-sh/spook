//! Has a script on another thread make sound, a quantum at a time:
//! <https://webaudio.github.io/web-audio-api/#AudioWorkletNode>
//!
//! The graph does not wait for it. It hands out something [`Pending`], and
//! whoever renders waits for that while others may use the graph.

use super::{Activity, Input};
use crate::block::Block;
use crate::buffer::MOST_CHANNELS;
use crate::error::{Fault, Result};
use crate::graph::NodeId;
use crate::param::{Param, Traits};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How many inputs or outputs a node can have.
const MOST_PORTS: usize = 1024;

/// The samples of some channels, one channel after the other.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lane {
    pub channels: usize,
    pub samples: Vec<f32>,
}

/// What a script gets for a quantum, and what it makes of that.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Passage {
    /// The first frame of the quantum.
    pub frame: u64,
    pub frames: usize,
    /// Those that nothing plays into have no channels.
    pub inputs: Vec<Lane>,
    /// One value for each parameter, or one for each frame.
    pub params: Vec<Vec<f32>>,
    /// These are silent until the script writes something there.
    pub outputs: Vec<Lane>,
    /// Whether the script goes on although nothing plays into it.
    pub is_source: bool,
}

/// What runs the script. It must not wait for that.
pub trait Performer: Send {
    fn perform(&mut self, passage: Passage, reply: Reply);
}

enum State {
    /// With what to do once this is over.
    Waiting(Option<Box<dyn FnOnce() + Send>>),
    /// Nothing if the script failed.
    Done(Option<Passage>),
}

struct Slot {
    state: Mutex<State>,
    changed: Condvar,
}

impl Slot {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Where the result goes. Dropping it says that there is none, so nobody waits
/// for a script that is gone.
pub struct Reply(Option<Arc<Slot>>);

impl Reply {
    pub fn send(mut self, passage: Passage) {
        self.finish(Some(passage));
    }

    fn finish(&mut self, passage: Option<Passage>) {
        let Some(slot) = self.0.take() else { return };
        let before = std::mem::replace(&mut *slot.lock(), State::Done(passage));
        slot.changed.notify_all();
        if let State::Waiting(Some(tell)) = before {
            tell();
        }
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        self.finish(None);
    }
}

/// A quantum that a script works on.
pub struct Pending {
    id: NodeId,
    slot: Arc<Slot>,
}

impl Pending {
    fn new(id: NodeId) -> (Self, Reply) {
        let slot = Arc::new(Slot { state: Mutex::new(State::Waiting(None)), changed: Condvar::new() });
        (Self { id, slot: slot.clone() }, Reply(Some(slot)))
    }

    pub fn is_done(&self) -> bool {
        matches!(*self.slot.lock(), State::Done(_))
    }

    /// Waits for some time. Returns whether the script is done.
    pub fn wait(&self, most: Duration) -> bool {
        let end = Instant::now() + most;
        let mut state = self.slot.lock();
        while matches!(*state, State::Waiting(_)) {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            state = self.slot.changed.wait_timeout(state, left).unwrap_or_else(PoisonError::into_inner).0;
        }
        true
    }

    /// Does something once the script is done, which may be right now.
    pub fn then(&self, tell: impl FnOnce() + Send + 'static) {
        let mut state = self.slot.lock();
        if let State::Waiting(known) = &mut *state {
            *known = Some(Box::new(tell));
            return;
        }
        drop(state);
        tell();
    }

    pub(crate) fn take(self) -> (NodeId, Option<Passage>) {
        let state = std::mem::replace(&mut *self.slot.lock(), State::Done(None));
        match state {
            State::Done(passage) => (self.id, passage),
            State::Waiting(_) => (self.id, None),
        }
    }
}

pub struct Worklet {
    performer: Box<dyn Performer>,
    inputs: usize,
    /// How many channels each output has.
    channels: Vec<usize>,
    /// Whether the only output has as many as the only input instead.
    follows: bool,
    params: Vec<Traits>,
    /// <https://webaudio.github.io/web-audio-api/#active-source>
    is_source: bool,
    /// Whether it failed, after which it is silent for good.
    is_over: bool,
    /// Whether something played into it in the quantum that is being made.
    is_fed: bool,
    /// The memory of the last quantum.
    spare: Option<Passage>,
    /// Whether the script is called, for those without the graph.
    is_playing: Arc<AtomicBool>,
}

impl Worklet {
    /// <https://webaudio.github.io/web-audio-api/#configuring-channels-with-audioworkletnodeoptions>
    pub fn new(
        performer: impl Performer + 'static,
        inputs: usize,
        outputs: usize,
        channels: Option<Vec<usize>>,
        params: Vec<Traits>,
    ) -> Result<Self> {
        if inputs + outputs == 0 {
            return Err(Fault::not_supported("The node has neither inputs nor outputs"));
        }
        if inputs > MOST_PORTS || outputs > MOST_PORTS {
            return Err(Fault::not_supported("The node has too many inputs or outputs"));
        }
        if let Some(channels) = &channels {
            if channels.iter().any(|count| !(1..=MOST_CHANNELS).contains(count)) {
                return Err(Fault::not_supported("The number of channels is not supported"));
            }
            if channels.len() != outputs {
                return Err(Fault::index_size("There is not one channel count for each output"));
            }
        }
        Ok(Self {
            performer: Box::new(performer),
            inputs,
            follows: channels.is_none() && inputs == 1 && outputs == 1,
            channels: channels.unwrap_or_else(|| vec![1; outputs]),
            params,
            is_source: true,
            is_over: false,
            is_fed: false,
            spare: None,
            is_playing: Arc::new(AtomicBool::new(true)),
        })
    }

    pub fn ports(&self) -> (usize, usize) {
        (self.inputs, self.channels.len())
    }

    pub fn params(&self) -> &[Traits] {
        &self.params
    }

    /// How much memory the outputs of a quantum take.
    pub(crate) fn output_bytes(&self, frames: usize) -> usize {
        self.channels.iter().sum::<usize>() * frames * size_of::<f32>()
    }

    /// Whether the script is called although nothing plays into it.
    pub fn is_source(&self) -> bool {
        self.is_source && !self.is_over
    }

    /// Whether the script may ever be called again.
    pub fn is_alive(&self) -> bool {
        !self.is_over
    }

    /// Tells whether the script is called, also while the graph is busy.
    pub fn playing(&self) -> Arc<AtomicBool> {
        self.is_playing.clone()
    }

    /// Has the script make a quantum, if it has to.
    pub(crate) fn start(
        &mut self,
        id: NodeId,
        frame: u64,
        frames: usize,
        inputs: &[Input],
        params: &[Param],
    ) -> Option<Pending> {
        self.is_fed = inputs.iter().any(|input| input.is_active);
        if self.is_over || !(self.is_source || self.is_fed) {
            self.is_playing.store(false, Ordering::Relaxed);
            return None;
        }
        self.is_playing.store(true, Ordering::Relaxed);
        let mut passage = self.spare.take().unwrap_or_default();
        (passage.frame, passage.frames, passage.is_source) = (frame, frames, false);
        passage.inputs.resize_with(inputs.len(), Lane::default);
        for (lane, input) in passage.inputs.iter_mut().zip(inputs) {
            lane.channels = if input.is_active { input.block.channels() } else { 0 };
            lane.samples.clear();
            for channel in 0..lane.channels {
                lane.samples.extend_from_slice(input.block.channel(channel));
            }
        }
        passage.params.resize_with(params.len(), Vec::new);
        for (values, param) in passage.params.iter_mut().zip(params) {
            values.clear();
            values.extend_from_slice(if param.is_constant() { &param.values()[..1] } else { param.values() });
        }
        passage.outputs.resize_with(self.channels.len(), Lane::default);
        for (lane, channels) in passage.outputs.iter_mut().zip(&self.channels) {
            lane.channels = if self.follows { inputs[0].block.channels() } else { *channels };
            lane.samples.clear();
            lane.samples.resize(lane.channels * frames, 0.0);
        }
        let (pending, reply) = Pending::new(id);
        self.performer.perform(passage, reply);
        Some(pending)
    }

    /// Takes what the script made.
    pub(crate) fn finish(&mut self, passage: Option<Passage>, outputs: &mut [Block]) -> Activity {
        let Some(passage) = passage else {
            self.is_over = true;
            self.is_playing.store(false, Ordering::Relaxed);
            return Activity::IDLE;
        };
        for (lane, output) in passage.outputs.iter().zip(outputs) {
            output.silence(lane.channels);
            for (channel, samples) in lane.samples.chunks_exact(output.frames()).enumerate() {
                output.channel_mut(channel).copy_from_slice(samples);
            }
        }
        self.is_source = passage.is_source;
        self.is_playing.store(self.is_source || self.is_fed, Ordering::Relaxed);
        self.spare = Some(passage);
        Activity { is_active: true, has_tail: self.is_source }
    }
}
