//! What the kinds of nodes do with a render quantum.

pub mod analyser;
pub mod biquad;
pub mod compressor;
pub mod convolver;
pub mod delay;
pub mod feed;
pub mod iir;
pub mod oscillator;
pub mod panner;
pub mod player;
pub mod routing;
pub mod schedule;
pub mod script;
pub mod shaper;
pub mod worklet;

use crate::block::{Block, Interpretation};
use crate::param::{Param, Traits};
use std::time::Instant;

/// The sum of all that is connected to an input.
#[derive(Debug)]
pub struct Input {
    pub block: Block,
    /// Whether anything connected is processing:
    /// <https://webaudio.github.io/web-audio-api/#actively-processing>
    pub is_active: bool,
}

/// What a node works with.
pub struct Io<'a> {
    /// The first frame of the quantum.
    pub frame: u64,
    pub rate: f64,
    pub frames: usize,
    /// When the first sample is heard, for what has a time of its own.
    pub heard: Instant,
    pub inputs: &'a [Input],
    pub params: &'a [Param],
    /// The parameters of the `AudioListener`.
    pub listener: &'a [Param],
    pub outputs: &'a mut [Block],
    pub interpretation: Interpretation,
}

/// What a node says about itself after a quantum.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Activity {
    /// Whether the outputs count. If not, they become one silent channel.
    pub is_active: bool,
    /// Whether there may be sound later even without any input.
    pub has_tail: bool,
}

impl Activity {
    pub const IDLE: Self = Self { is_active: false, has_tail: false };
    pub const ACTIVE: Self = Self { is_active: true, has_tail: false };
    pub const TAIL: Self = Self { is_active: true, has_tail: true };
}

/// Numbers too small to matter, which are slow to work with.
fn flush(value: f64) -> f64 {
    if value.abs() < 1e-30 { 0.0 } else { value }
}

/// What makes one kind of node different from another, with all that it has to
/// remember.
pub enum Processor {
    /// What the context plays, with so many channels at most.
    Destination(usize),
    /// Holds the parameters of the `AudioListener`.
    Listener,
    Gain,
    /// <https://webaudio.github.io/web-audio-api/#ConstantSourceNode>
    Constant(schedule::Schedule),
    Player(player::Player),
    Oscillator(oscillator::Oscillator),
    /// Has so many outputs.
    Splitter(usize),
    /// Has so many inputs.
    Merger(usize),
    /// With the longest delay in seconds.
    Delay(Box<delay::Delay>, f32),
    Biquad(biquad::Biquad),
    Iir(iir::Iir),
    Shaper(shaper::Shaper),
    StereoPanner,
    Analyser(Box<analyser::Analyser>),
    /// Without an impulse response it is silent.
    Convolver(Option<Box<convolver::Convolver>>),
    Compressor(Box<compressor::Compressor>),
    Panner(Box<panner::Panner>),
    Script(Box<script::Script>),
    Feed(Box<dyn feed::Feed>),
    Drain(Box<dyn feed::Drain>),
    Worklet(Box<worklet::Worklet>),
}

/// The limits of `detune`, beyond which the factor would be infinite.
const DETUNE: f32 = 153_600.0;

impl Processor {
    /// The numbers of inputs and outputs.
    pub fn ports(&self) -> (usize, usize) {
        match self {
            Self::Listener => (0, 0),
            Self::Constant(_) | Self::Player(_) | Self::Oscillator(_) | Self::Feed(_) => (0, 1),
            Self::Splitter(outputs) => (1, *outputs),
            Self::Merger(inputs) => (*inputs, 1),
            Self::Drain(_) => (1, 0),
            Self::Worklet(worklet) => worklet.ports(),
            _ => (1, 1),
        }
    }

    /// The parameters, in the order in which this uses them.
    pub fn params(&self, rate: f32) -> Vec<Traits> {
        let highest = rate / 2.0;
        let detune = Traits::new(0.0, -DETUNE, DETUNE);
        match self {
            Self::Gain | Self::Constant(_) => vec![Traits::any(1.0)],
            Self::Player(_) => vec![Traits::any(1.0).control(), Traits::any(0.0).control()],
            Self::Oscillator(_) => vec![Traits::new(440.0, -highest, highest), detune],
            Self::Delay(_, most) => vec![Traits::new(0.0, 0.0, *most)],
            Self::Biquad(_) => {
                let loudest = 40.0 * f32::MAX.log10();
                let gain = Traits::new(0.0, f32::MIN, loudest);
                vec![Traits::new(350.0_f32.min(highest), 0.0, highest), detune, Traits::any(1.0), gain]
            }
            Self::StereoPanner => vec![Traits::new(0.0, -1.0, 1.0)],
            Self::Compressor(_) => [
                Traits::new(-24.0, -100.0, 0.0),
                Traits::new(30.0, 0.0, 40.0),
                Traits::new(12.0, 1.0, 20.0),
                Traits::new(0.003, 0.0, 1.0),
                Traits::new(0.25, 0.0, 1.0),
            ]
            .map(Traits::control)
            .into(),
            Self::Panner(_) => [0.0, 0.0, 0.0, 1.0, 0.0, 0.0].map(Traits::any).into(),
            Self::Listener => [0.0, 0.0, 0.0, 0.0, 0.0, -1.0, 0.0, 1.0, 0.0].map(Traits::any).into(),
            Self::Worklet(worklet) => worklet.params().to_vec(),
            _ => Vec::new(),
        }
    }

    /// When a source plays.
    pub fn schedule(&self) -> Option<&schedule::Schedule> {
        match self {
            Self::Constant(schedule) => Some(schedule),
            Self::Player(player) => Some(&player.schedule),
            Self::Oscillator(oscillator) => Some(&oscillator.schedule),
            _ => None,
        }
    }

    pub fn schedule_mut(&mut self) -> Option<&mut schedule::Schedule> {
        match self {
            Self::Constant(schedule) => Some(schedule),
            Self::Player(player) => Some(&mut player.schedule),
            Self::Oscillator(oscillator) => Some(&mut oscillator.schedule),
            _ => None,
        }
    }

    pub fn process(&mut self, io: &mut Io) -> Activity {
        match self {
            Self::Destination(_) => {
                let input = &io.inputs[0];
                io.outputs[0].copy_from(&input.block);
                Activity { is_active: input.is_active, has_tail: false }
            }
            Self::Listener => Activity::IDLE,
            Self::Gain => routing::gain(io),
            Self::Constant(schedule) => {
                let Some(window) = schedule.window(io.frame, io.frames, io.rate) else {
                    return Activity::IDLE;
                };
                let part = window.first..window.end;
                let output = &mut io.outputs[0];
                output.silence(1);
                output.channel_mut(0)[part.clone()].copy_from_slice(&io.params[0].values()[part]);
                Activity::ACTIVE
            }
            Self::Player(player) => player.process(io),
            Self::Oscillator(oscillator) => oscillator.process(io),
            Self::Splitter(_) => routing::split(io),
            Self::Merger(_) => routing::merge(io),
            Self::Delay(delay, _) => {
                if !delay.is_in_cycle {
                    delay.write(io);
                }
                delay.read(io)
            }
            Self::Biquad(filter) => filter.process(io),
            Self::Iir(filter) => filter.process(io),
            Self::Shaper(shaper) => shaper.process(io),
            Self::StereoPanner => routing::stereo_pan(io),
            Self::Analyser(analyser) => analyser.process(io),
            Self::Convolver(convolver) => convolver.as_mut().map_or(Activity::IDLE, |c| c.process(io)),
            Self::Compressor(compressor) => compressor.process(io),
            Self::Panner(panner) => panner.process(io),
            Self::Script(script) => script.process(io),
            Self::Feed(feed) => feed::process(feed.as_mut(), io),
            Self::Drain(drain) => feed::drain(drain.as_mut(), io),
            // The graph sees to these itself, unless there is nothing to do.
            Self::Worklet(_) => Activity::IDLE,
        }
    }
}
