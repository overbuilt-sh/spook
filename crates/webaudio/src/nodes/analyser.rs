//! <https://webaudio.github.io/web-audio-api/#AnalyserNode>

use super::{Activity, Io};
use crate::block::mix_to_mono;
use crate::error::{Fault, Result};
use crate::fft::{Complex, Fft};
use std::f64::consts::TAU;

/// The longest transform.
const MOST: usize = 32_768;

pub struct Analyser {
    size: usize,
    smoothing: f64,
    /// In decibels.
    least: f64,
    most: f64,
    /// The last samples, going around. There is room only once there was sound.
    past: Vec<f32>,
    /// Where the next sample goes.
    at: usize,
    /// How many samples since the last sound.
    quiet: usize,
    smoothed: Vec<f64>,
    /// The frame that `smoothed` is for.
    seen: Option<u64>,
}

impl Default for Analyser {
    fn default() -> Self {
        Self {
            size: 2048,
            smoothing: 0.8,
            least: -100.0,
            most: -30.0,
            past: Vec::new(),
            at: 0,
            quiet: MOST,
            smoothed: Vec::new(),
            seen: None,
        }
    }
}

impl Analyser {
    pub fn size(&self) -> usize {
        self.size
    }

    pub fn set_size(&mut self, size: usize) -> Result<()> {
        if !size.is_power_of_two() || !(32..=MOST).contains(&size) {
            return Err(Fault::index_size("The size has to be a power of two from 32 to 32768"));
        }
        if self.size != size {
            self.size = size;
            self.smoothed = Vec::new();
            self.seen = None;
        }
        Ok(())
    }

    pub fn range(&self) -> (f64, f64) {
        (self.least, self.most)
    }

    pub fn set_range(&mut self, least: f64, most: f64) -> Result<()> {
        if least >= most {
            return Err(Fault::index_size("The least decibels have to be below the most"));
        }
        (self.least, self.most) = (least, most);
        Ok(())
    }

    pub fn smoothing(&self) -> f64 {
        self.smoothing
    }

    pub fn set_smoothing(&mut self, smoothing: f64) -> Result<()> {
        if !(0.0..=1.0).contains(&smoothing) {
            return Err(Fault::index_size("The smoothing has to be from 0 to 1"));
        }
        self.smoothing = smoothing;
        Ok(())
    }

    pub fn process(&mut self, io: &mut Io) -> Activity {
        let input = &io.inputs[0];
        let is_quiet = !input.is_active || input.block.is_silent();
        self.quiet = if is_quiet { (self.quiet + io.frames).min(MOST) } else { 0 };
        if self.quiet < MOST {
            self.past.resize(MOST, 0.0);
            let mut mono = vec![0.0; io.frames];
            mix_to_mono(&mut mono, &input.block);
            for sample in mono {
                self.past[self.at] = sample;
                self.at = (self.at + 1) % MOST;
            }
        } else if !self.past.is_empty() {
            self.past = Vec::new();
        }
        if !input.is_active {
            return Activity::IDLE;
        }
        io.outputs[0].copy_from(&input.block);
        Activity::ACTIVE
    }

    /// The last samples, as many as the size.
    pub fn samples(&self) -> Vec<f32> {
        if self.past.is_empty() {
            return vec![0.0; self.size];
        }
        let first = self.at + MOST - self.size;
        (first..first + self.size).map(|index| self.past[index % MOST]).collect()
    }

    /// How loud each frequency is, in decibels. `frame` tells whether anything
    /// has changed since the last time.
    pub fn frequencies(&mut self, frame: u64) -> Vec<f32> {
        if self.seen != Some(frame) || self.smoothed.is_empty() {
            self.seen = Some(frame);
            let size = self.size as f64;
            let window = |index: usize| {
                let angle = TAU * index as f64 / size;
                0.42 - 0.5 * angle.cos() + 0.08 * (2.0 * angle).cos()
            };
            let samples: Vec<f64> = self.samples().iter().map(|sample| f64::from(*sample)).collect();
            let samples: Vec<f64> =
                samples.iter().enumerate().map(|(index, sample)| sample * window(index)).collect();
            let mut fft = Fft::new(self.size);
            let mut spectrum: Vec<Complex> = vec![[0.0; 2]; fft.bins()];
            fft.forward(&samples, &mut spectrum);
            self.smoothed.resize(self.size / 2, 0.0);
            for (smoothed, [real, imaginary]) in self.smoothed.iter_mut().zip(&spectrum) {
                let found = real.hypot(*imaginary) / size;
                let value = self.smoothing * *smoothed + (1.0 - self.smoothing) * found;
                *smoothed = if value.is_finite() { value } else { 0.0 };
            }
        }
        self.smoothed.iter().map(|value| (20.0 * value.log10()) as f32).collect()
    }

    /// The same as bytes in the range of decibels.
    pub fn frequency_bytes(&mut self, frame: u64) -> Vec<u8> {
        let (least, scale) = (self.least, 255.0 / (self.most - self.least));
        let byte = |decibels: &f32| (scale * (f64::from(*decibels) - least)).floor() as u8;
        self.frequencies(frame).iter().map(byte).collect()
    }

    pub fn sample_bytes(&self) -> Vec<u8> {
        self.samples().iter().map(|sample| (128.0 * (1.0 + f64::from(*sample))).floor() as u8).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tone_has_one_peak() {
        let mut analyser = Analyser { smoothing: 0.0, ..Analyser::default() };
        analyser.set_size(64).unwrap();
        assert!(analyser.frequencies(0).iter().all(|value| *value == f32::NEG_INFINITY));
        analyser.past = (0..MOST).map(|index| (TAU * index as f64 / 8.0).sin() as f32).collect();
        // Nothing has been rendered since.
        assert!(analyser.frequencies(0)[8] == f32::NEG_INFINITY);
        let found = analyser.frequencies(64);
        assert!((found[8] - (20.0 * 0.21f32.log10())).abs() < 1e-3 && found[16] < -100.0);
        assert_eq!((analyser.frequency_bytes(64)[8], analyser.sample_bytes()[2]), (255, 255));
        assert!(analyser.set_size(33).is_err() && analyser.set_range(-30.0, -30.0).is_err());
    }
}
