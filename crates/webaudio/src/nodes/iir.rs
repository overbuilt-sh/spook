//! <https://webaudio.github.io/web-audio-api/#IIRFilterNode>

use super::{Activity, Io, flush};
use crate::error::{Fault, Result};
use std::f64::consts::PI;

const MOST_COEFFICIENTS: usize = 20;

/// The size and angle of a filter's response at an angle between 0 and pi.
pub fn response(forward: &[f64], back: &[f64], angle: f64) -> (f32, f32) {
    let sum = |parts: &[f64]| {
        parts.iter().enumerate().fold([0.0f64; 2], |[real, imaginary], (index, part)| {
            let (sin, cos) = (-angle * index as f64).sin_cos();
            [real + part * cos, imaginary + part * sin]
        })
    };
    let (above, below) = (sum(forward), sum(back));
    let size = below[0] * below[0] + below[1] * below[1];
    let real = (above[0] * below[0] + above[1] * below[1]) / size;
    let imaginary = (above[1] * below[0] - above[0] * below[1]) / size;
    (real.hypot(imaginary) as f32, imaginary.atan2(real) as f32)
}

/// The responses at some frequencies, which are not numbers for those that
/// cannot be.
pub fn responses(frequencies: &[f32], rate: f64, at: impl Fn(f64) -> (f32, f32)) -> Vec<(f32, f32)> {
    let one = |frequency: &f32| {
        let part = f64::from(*frequency) / (rate / 2.0);
        if (0.0..=1.0).contains(&part) { at(part * PI) } else { (f32::NAN, f32::NAN) }
    };
    frequencies.iter().map(one).collect()
}

pub struct Iir {
    /// Both are scaled so that the first of `back` would be 1.
    forward: Vec<f64>,
    back: Vec<f64>,
    /// What is still to be added to later samples of each channel.
    channels: Vec<Vec<f64>>,
}

impl Iir {
    pub fn new(forward: &[f64], back: &[f64]) -> Result<Self> {
        let is_long = |parts: &[f64]| !(1..=MOST_COEFFICIENTS).contains(&parts.len());
        if is_long(forward) || is_long(back) {
            return Err(Fault::not_supported("A filter needs between 1 and 20 coefficients"));
        }
        if forward.iter().all(|part| *part == 0.0) || back[0] == 0.0 {
            return Err(Fault::invalid_state("The coefficients do not make a filter"));
        }
        let scaled = |parts: &[f64]| -> Vec<f64> {
            let length = forward.len().max(back.len());
            (0..length).map(|index| parts.get(index).map_or(0.0, |part| part / back[0])).collect()
        };
        Ok(Self { forward: scaled(forward), back: scaled(back), channels: Vec::new() })
    }

    pub fn response(&self, rate: f64, frequencies: &[f32]) -> Vec<(f32, f32)> {
        responses(frequencies, rate, |angle| response(&self.forward, &self.back, angle))
    }

    pub fn process(&mut self, io: &mut Io) -> Activity {
        let input = &io.inputs[0];
        if !input.is_active && self.channels.is_empty() {
            return Activity::IDLE;
        }
        let count = if input.is_active { input.block.channels() } else { self.channels.len() };
        // There is one more place than needed, which stays zero.
        self.channels.resize(count, vec![0.0; self.forward.len()]);
        let output = &mut io.outputs[0];
        output.silence(count);
        for (channel, state) in self.channels.iter_mut().enumerate() {
            let samples = input.is_active.then(|| input.block.channel(channel));
            for (index, out) in output.channel_mut(channel).iter_mut().enumerate() {
                let x = samples.map_or(0.0, |samples| f64::from(samples[index]));
                let y = self.forward[0] * x + state[0];
                for at in 1..state.len() {
                    state[at - 1] = self.forward[at] * x - self.back[at] * y + state[at];
                }
                *out = y as f32;
            }
            state.iter_mut().for_each(|value| *value = flush(*value));
        }
        let is_quiet = |value: &f64| value.abs() < 1e-15 || !value.is_finite();
        if !input.is_active && self.channels.iter().flatten().all(is_quiet) {
            self.channels.clear();
            return Activity::ACTIVE;
        }
        Activity::TAIL
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coefficients_are_checked() {
        assert!(Iir::new(&[], &[1.0]).is_err() && Iir::new(&[1.0; 21], &[1.0]).is_err());
        assert!(Iir::new(&[0.0], &[1.0]).is_err() && Iir::new(&[1.0], &[0.0, 1.0]).is_err());
        let filter = Iir::new(&[1.0], &[2.0, -1.0]).unwrap();
        let found = filter.response(48_000.0, &[0.0, 24_000.0, -1.0, 24_001.0]);
        assert!((found[0].0 - 1.0).abs() < 1e-6 && (found[1].0 - 1.0 / 3.0).abs() < 1e-6);
        assert!(found[2].0.is_nan() && found[3].1.is_nan());
    }
}
