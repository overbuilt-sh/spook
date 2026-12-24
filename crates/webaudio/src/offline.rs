//! Rendering a graph as fast as it goes, with nothing going to a sound card:
//! <https://webaudio.github.io/web-audio-api/#OfflineAudioContext>

use crate::block::QUANTUM;
use crate::buffer::{AudioBuffer, MAX_BUFFER_BYTES, MAX_CHANNELS, MAX_SAMPLE_RATE, MIN_SAMPLE_RATE};
use crate::error::{Fault, Result};
use crate::graph::{Graph, NodeId};
use std::cell::RefCell;
use std::rc::Rc;

/// What one step of rendering did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Stopped before the quantum that starts at this frame, until `resume`.
    Suspended(u64),
    /// The whole length was rendered.
    Finished,
    /// `close` stopped it.
    Closed,
    /// It has not been started yet.
    Idle,
    /// The budget for this call ran out; call again to go on.
    More,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Idle,
    Running,
    Suspended,
    Closed,
    Finished,
}

/// An `OfflineAudioContext`: a graph that is rendered into an `AudioBuffer`.
#[derive(Clone, Debug)]
pub struct Offline {
    graph: Rc<RefCell<Graph>>,
    channels: usize,
    length: usize,
    state: State,
    rendered: usize,
    /// Frames (multiples of the quantum) at which rendering stops to wait for scripts.
    suspends: Vec<u64>,
    output: Option<AudioBuffer>,
}

impl Offline {
    pub fn new(channels: usize, length: usize, sample_rate: f32) -> Result<Self> {
        if channels == 0 || channels > MAX_CHANNELS {
            return Err(Fault::not_supported("The number of channels is not supported"));
        }
        if length == 0 {
            return Err(Fault::not_supported("The length must be positive"));
        }
        if !sample_rate.is_finite() || !(MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).contains(&sample_rate) {
            return Err(Fault::not_supported("The sample rate is not supported"));
        }
        let bytes = length
            .checked_mul(channels)
            .and_then(|frames| frames.checked_mul(4))
            .ok_or_else(Self::too_large)?;
        if bytes > MAX_BUFFER_BYTES {
            return Err(Self::too_large());
        }
        let graph = Graph::new_offline(channels, sample_rate)?;
        Ok(Self {
            graph: Rc::new(RefCell::new(graph)),
            channels,
            length,
            state: State::Idle,
            rendered: 0,
            suspends: Vec::new(),
            output: None,
        })
    }

    fn too_large() -> Fault {
        Fault::not_supported("The context is too large")
    }

    pub fn graph(&self) -> Rc<RefCell<Graph>> {
        self.graph.clone()
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn sample_rate(&self) -> f32 {
        self.graph.borrow().sample_rate()
    }

    pub fn length(&self) -> usize {
        self.length
    }

    pub fn current_time(&self) -> f64 {
        self.rendered.min(self.length) as f64 / f64::from(self.sample_rate())
    }

    pub fn current_frame(&self) -> u64 {
        self.rendered.min(self.length) as u64
    }

    pub fn state(&self) -> &'static str {
        match self.state {
            State::Idle | State::Suspended => "suspended",
            State::Running => "running",
            State::Closed | State::Finished => "closed",
        }
    }

    /// Schedules a stop at `suspend_time`, rounded up to a render quantum.
    /// Returns the frame at which rendering stops, §1.3.3 suspend().
    pub fn suspend(&mut self, suspend_time: f64) -> Result<u64> {
        if !suspend_time.is_finite() || suspend_time < 0.0 {
            return Err(Fault::invalid_state("The suspend time is not valid"));
        }
        let rate = f64::from(self.sample_rate());
        let quanta = (suspend_time * rate / QUANTUM as f64).ceil();
        let frame = (quanta * QUANTUM as f64) as u64;
        let now_frame = self.rendered.min(self.length) as u64;
        if frame <= now_frame || frame >= self.length as u64 {
            return Err(Fault::invalid_state("There is nothing to suspend at that time"));
        }
        if self.suspends.contains(&frame) {
            return Err(Fault::invalid_state("A suspend is already scheduled at that time"));
        }
        self.suspends.push(frame);
        self.suspends.sort_unstable();
        Ok(frame)
    }

    /// Starts rendering: `startRendering` accepted its call, §1.3.3.
    pub fn start(&mut self) -> Result<()> {
        if self.state == State::Closed {
            return Err(Fault::invalid_state("The context is closed"));
        }
        if self.state != State::Idle {
            return Err(Fault::invalid_state("Rendering has already started"));
        }
        let output = AudioBuffer::new(self.channels, self.length, self.sample_rate())?;
        self.output = Some(output);
        self.state = State::Running;
        Ok(())
    }

    /// Continues a suspended context, §1.3.3 resume().
    pub fn resume(&mut self) -> Result<()> {
        match self.state {
            State::Closed | State::Finished => {
                return Err(Fault::invalid_state("The context is closed"));
            }
            State::Idle => return Err(Fault::invalid_state("Rendering has not started")),
            State::Running | State::Suspended => self.state = State::Running,
        }
        Ok(())
    }

    /// Stops the context for good, §1.3.3 close().
    pub fn close(&mut self) -> Result<()> {
        if matches!(self.state, State::Closed | State::Finished) {
            return Err(Fault::invalid_state("The context is already closed"));
        }
        self.state = State::Closed;
        Ok(())
    }

    /// Renders quanta until the next suspend point, the end, or until it must
    /// wait for `resume`. Each call does a bounded amount of work between
    /// suspend points; scripts run in between.
    pub fn step(&mut self) -> Step {
        self.advance(usize::MAX)
    }

    /// Like [`Offline::step`], but renders at most `quanta` render quanta
    /// before returning [`Step::More`].
    pub fn advance(&mut self, mut quanta: usize) -> Step {
        loop {
            match self.state {
                State::Closed => return Step::Closed,
                State::Idle => return Step::Idle,
                State::Suspended => return Step::Suspended(self.rendered as u64),
                State::Finished => return Step::Finished,
                State::Running => {}
            }
            if self.rendered >= self.length {
                self.state = State::Finished;
                return Step::Finished;
            }
            if let Some(index) = self.suspends.iter().position(|frame| *frame == self.rendered as u64) {
                self.suspends.remove(index);
                self.state = State::Suspended;
                return Step::Suspended(self.rendered as u64);
            }
            if quanta == 0 {
                return Step::More;
            }
            quanta -= 1;
            self.render_quantum();
        }
    }

    fn render_quantum(&mut self) {
        let Some(output) = &self.output else { return };
        let mut graph = self.graph.borrow_mut();
        graph.render_quantum();
        let block = graph.destination_output();
        let remaining = self.length - self.rendered;
        let take = remaining.min(QUANTUM);
        for channel in 0..self.channels {
            let samples = block.channel(channel);
            let _ = output.copy_to_channel(&samples[..take.min(samples.len())], channel, self.rendered);
        }
        self.rendered += QUANTUM;
    }

    /// The rendered buffer, once [`Step::Finished`] was returned.
    pub fn take_result(&mut self) -> Option<AudioBuffer> {
        self.output.take()
    }

    pub fn take_ended(&self) -> Vec<NodeId> {
        self.graph.borrow_mut().take_ended()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_context_renders_its_length_and_stops_there() {
        let mut offline = Offline::new(1, 200, 8000.0).unwrap();
        assert_eq!(offline.state(), "suspended");
        assert_eq!(offline.step(), Step::Idle);
        let graph = offline.graph();
        let source = graph.borrow_mut().create_constant_source(1.0);
        let destination = graph.borrow().destination();
        graph.borrow_mut().connect(source, 0, destination, 0).unwrap();
        graph.borrow_mut().start_source(source, 0.0).unwrap();
        offline.start().unwrap();
        assert_eq!(offline.state(), "running");
        assert_eq!(offline.step(), Step::Finished);
        assert_eq!(offline.current_frame(), 200);
        assert_eq!(offline.current_time(), 0.025);
        assert_eq!(offline.state(), "closed");
        let result = offline.take_result().unwrap();
        assert_eq!(result.length(), 200);
        assert_eq!(result.sample(0, 199), 1.0);
        assert!(result.sample(0, 200) == 0.0);
    }

    #[test]
    fn suspend_stops_before_a_quantum_and_resume_goes_on() {
        let mut offline = Offline::new(1, 512, 128_000.0).unwrap();
        // 128000 Hz: one frame is 1/128000 s, so 128 frames are 0.001 s.
        let graph = offline.graph();
        let source = graph.borrow_mut().create_constant_source(0.25);
        let destination = graph.borrow().destination();
        graph.borrow_mut().connect(source, 0, destination, 0).unwrap();
        graph.borrow_mut().start_source(source, 0.0).unwrap();
        let frame = offline.suspend(0.001).unwrap();
        assert_eq!(frame, 128);
        assert_eq!(offline.suspend(0.001).unwrap_err().kind, crate::error::Kind::InvalidState);
        assert_eq!(offline.suspend(0.0).unwrap_err().kind, crate::error::Kind::InvalidState);
        assert_eq!(offline.suspend(1.0).unwrap_err().kind, crate::error::Kind::InvalidState);
        offline.start().unwrap();
        assert_eq!(offline.step(), Step::Suspended(128));
        assert_eq!(offline.current_time(), 0.001);
        assert_eq!(offline.state(), "suspended");
        // At the suspension a script changes the value.
        graph.borrow_mut().set_param_value(source, 0, 0.5).unwrap();
        offline.resume().unwrap();
        assert_eq!(offline.state(), "running");
        assert_eq!(offline.step(), Step::Finished);
        let result = offline.take_result().unwrap();
        assert!((result.sample(0, 127) - 0.25).abs() < 1e-6);
        assert!((result.sample(0, 128) - 0.5).abs() < 1e-6);
        assert!((result.sample(0, 511) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn close_stops_rendering() {
        let mut offline = Offline::new(1, 256, 44_100.0).unwrap();
        offline.start().unwrap();
        offline.close().unwrap();
        assert_eq!(offline.step(), Step::Closed);
        assert_eq!(offline.close().unwrap_err().kind, crate::error::Kind::InvalidState);
        assert_eq!(offline.resume().unwrap_err().kind, crate::error::Kind::InvalidState);
        assert_eq!(offline.start().unwrap_err().kind, crate::error::Kind::InvalidState);
    }

    #[test]
    fn lengths_that_a_page_chooses_have_limits() {
        assert!(Offline::new(1, 16, 44_100.0).is_ok());
        assert_eq!(Offline::new(0, 16, 44_100.0).unwrap_err().kind, crate::error::Kind::NotSupported);
        assert_eq!(Offline::new(1, 0, 44_100.0).unwrap_err().kind, crate::error::Kind::NotSupported);
        assert_eq!(Offline::new(1, 16, 100.0).unwrap_err().kind, crate::error::Kind::NotSupported);
        assert_eq!(
            Offline::new(1, MAX_BUFFER_BYTES / 4 + 1, 44_100.0).unwrap_err().kind,
            crate::error::Kind::NotSupported
        );
        let mut offline = Offline::new(1, 16, 44_100.0).unwrap();
        assert_eq!(offline.suspend(f64::NAN).unwrap_err().kind, crate::error::Kind::InvalidState);
        assert_eq!(offline.suspend(-1.0).unwrap_err().kind, crate::error::Kind::InvalidState);
    }
}
