//! <https://webaudio.github.io/web-audio-api/#WaveShaperNode>

use super::{Activity, Io};
use std::f64::consts::PI;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Oversample {
    None,
    Twice,
    Fourfold,
}

impl Oversample {
    pub const ALL: [Self; 3] = [Self::None, Self::Twice, Self::Fourfold];

    pub fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Twice => "2x",
            Self::Fourfold => "4x",
        }
    }

    fn factor(self) -> usize {
        match self {
            Self::None => 1,
            Self::Twice => 2,
            Self::Fourfold => 4,
        }
    }
}

/// How many samples of the input a filter looks at.
const REACH: usize = 32;

pub struct Shaper {
    curve: Option<Arc<[f32]>>,
    oversample: Oversample,
    /// A low-pass filter for the higher rate.
    filter: Vec<f32>,
    channels: Vec<Past>,
}

/// What the filters of a channel still need.
#[derive(Clone, Default)]
struct Past {
    before: Vec<f32>,
    shaped: Vec<f32>,
}

impl Default for Shaper {
    fn default() -> Self {
        Self { curve: None, oversample: Oversample::None, filter: Vec::new(), channels: Vec::new() }
    }
}

fn shape(curve: &[f32], sample: f32) -> f32 {
    let last = curve.len() - 1;
    let place = last as f64 / 2.0 * (f64::from(sample) + 1.0);
    if place >= last as f64 {
        return curve[last];
    }
    // This is also where what is not a number ends up.
    if place.is_nan() || place < 0.0 {
        return curve[0];
    }
    let index = place as usize;
    let part = place - index as f64;
    ((1.0 - part) * f64::from(curve[index]) + part * f64::from(curve[index + 1])) as f32
}

impl Shaper {
    /// A curve has at least two values.
    pub fn set_curve(&mut self, curve: Option<Arc<[f32]>>) {
        self.curve = curve.filter(|curve| curve.len() >= 2);
        self.channels.clear();
    }

    pub fn oversample(&self) -> Oversample {
        self.oversample
    }

    pub fn set_oversample(&mut self, oversample: Oversample) {
        if self.oversample == oversample {
            return;
        }
        self.oversample = oversample;
        self.channels.clear();
        let factor = oversample.factor();
        let count = REACH * factor;
        let weight = |index: usize| {
            let from_middle = index as f64 - count as f64 / 2.0;
            let at = PI * from_middle / factor as f64 * 0.95;
            let wave = if at == 0.0 { 1.0 } else { at.sin() / at };
            let window = 0.42
                + 0.5 * (2.0 * PI * from_middle / count as f64).cos()
                + 0.08 * (4.0 * PI * from_middle / count as f64).cos();
            wave * window
        };
        let weights: Vec<f64> = (0..count).map(weight).collect();
        // Each phase on its own has to keep a constant as it is.
        let sum = |phase: usize| -> f64 { weights.iter().skip(phase).step_by(factor).sum() };
        let sums: Vec<f64> = (0..factor).map(sum).collect();
        self.filter = weights.iter().enumerate().map(|(at, w)| (w / sums[at % factor]) as f32).collect();
    }

    pub fn process(&mut self, io: &mut Io) -> Activity {
        let (input, output) = (&io.inputs[0], &mut io.outputs[0]);
        let Some(curve) = &self.curve else {
            if !input.is_active {
                return Activity::IDLE;
            }
            output.copy_from(&input.block);
            return Activity::ACTIVE;
        };
        // Some curves make a sound out of nothing.
        let rest = shape(curve, 0.0);
        // One that is as good as silent does not keep anything going.
        let is_loud = rest.abs() > 1e-5;
        if !input.is_active && !is_loud && self.channels.is_empty() {
            return Activity::IDLE;
        }
        let factor = self.oversample.factor();
        let has_past = !input.is_active && !self.channels.is_empty();
        let count = if has_past { self.channels.len() } else { input.block.channels() };
        output.silence(count);
        if factor == 1 {
            if input.block.is_silent() {
                (0..count).for_each(|channel| output.channel_mut(channel).fill(rest));
            } else {
                for channel in 0..count {
                    let samples = output.channel_mut(channel).iter_mut().zip(input.block.channel(channel));
                    samples.for_each(|(out, sample)| *out = shape(curve, *sample));
                }
            }
            return Activity { is_active: true, has_tail: is_loud };
        }
        let fresh = Past { before: vec![0.0; REACH - 1], shaped: vec![rest; (REACH - 1) * factor] };
        self.channels.resize(count, fresh);
        let mut is_quiet = !input.is_active;
        for (channel, past) in self.channels.iter_mut().enumerate() {
            if has_past {
                past.before.resize(REACH - 1 + io.frames, 0.0);
            } else {
                past.before.extend_from_slice(input.block.channel(channel));
            }
            for at in 0..io.frames {
                let near = &past.before[at..at + REACH];
                for phase in 0..factor {
                    let weights = self.filter.iter().skip(phase).step_by(factor);
                    let sample: f32 = near.iter().rev().zip(weights).map(|(sample, w)| sample * w).sum();
                    past.shaped.push(shape(curve, sample));
                }
            }
            for (at, out) in output.channel_mut(channel).iter_mut().enumerate() {
                let near = &past.shaped[at * factor..(at + REACH) * factor];
                let sum: f32 = near.iter().rev().zip(&self.filter).map(|(sample, w)| sample * w).sum();
                *out = sum / factor as f32;
            }
            past.before.drain(..io.frames);
            past.shaped.drain(..io.frames * factor);
            is_quiet &= past.before.iter().all(|sample| *sample == 0.0)
                && past.shaped.iter().all(|sample| *sample == rest);
        }
        if is_quiet {
            self.channels.clear();
        }
        Activity { is_active: true, has_tail: !is_quiet || is_loud }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curves_are_read_between_their_points() {
        let curve = [2.0, -3.0, 4.0];
        let samples = [-1.5, -1.0, -0.5, 0.0, 0.75, 1.0, 9.0];
        let found = samples.map(|sample| shape(&curve, sample));
        assert_eq!(found, [2.0, 2.0, -0.5, -3.0, 2.25, 4.0, 4.0]);
        assert_eq!(shape(&curve, f32::NAN), 2.0);
    }

    #[test]
    fn filters_keep_a_constant() {
        let mut shaper = Shaper::default();
        shaper.set_oversample(Oversample::Fourfold);
        for phase in 0..4 {
            let sum: f32 = shaper.filter.iter().skip(phase).step_by(4).sum();
            assert!((sum - 1.0).abs() < 1e-5);
        }
    }
}
