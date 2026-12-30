//! Makes loud sounds quieter:
//! <https://webaudio.github.io/web-audio-api/#DynamicsCompressorNode>

use super::{Activity, Io};

/// How much later the sound is than what measures it, in seconds.
const AHEAD: f64 = 0.006;

pub struct Compressor {
    /// The delayed samples of each channel, going around.
    past: Vec<Vec<f32>>,
    at: usize,
    /// How long the past is still heard, in samples.
    left: usize,
    average: f64,
    volume: f64,
    /// In decibels, for scripts.
    reduction: f32,
}

impl Default for Compressor {
    fn default() -> Self {
        Self { past: Vec::new(), at: 0, left: 0, average: 0.0, volume: 1.0, reduction: 0.0 }
    }
}

fn to_linear(decibels: f64) -> f64 {
    10.0f64.powf(decibels / 20.0)
}

/// How loud something gets, in decibels. The slope goes from 1 at the threshold
/// to that of the ratio at the end of the knee.
fn curve(decibels: f64, threshold: f64, knee: f64, ratio: f64) -> f64 {
    let over = decibels - threshold;
    let change = 1.0 / ratio - 1.0;
    if over <= 0.0 {
        decibels
    } else if over < knee {
        decibels + change * over * over / (2.0 * knee)
    } else {
        decibels + change * (over - knee / 2.0)
    }
}

impl Compressor {
    pub fn reduction(&self) -> f32 {
        self.reduction
    }

    /// <https://webaudio.github.io/web-audio-api/#DynamicsCompressorOptions-processing>
    pub fn process(&mut self, io: &mut Io) -> Activity {
        let input = &io.inputs[0];
        let delay = ((AHEAD * io.rate).round() as usize).max(1);
        if input.is_active {
            self.left = delay;
        } else if self.left == 0 {
            self.past.clear();
            (self.average, self.volume, self.reduction) = (0.0, 1.0, 0.0);
            return Activity::IDLE;
        } else {
            self.left = self.left.saturating_sub(io.frames);
        }
        // Without an input the layout stays until all has been heard.
        let count = if input.is_active { input.block.channels() } else { self.past.len() };
        if self.past.is_empty() {
            self.at = 0;
        }
        if self.past.len() == 1 && count == 2 {
            self.past.push(self.past[0].clone());
        }
        self.past.resize(count, vec![0.0; delay]);

        let [threshold, knee, ratio, attack, release] =
            [0, 1, 2, 3, 4].map(|index: usize| f64::from(io.params[index].first()));
        let makeup = to_linear(-0.6 * curve(0.0, threshold, knee, ratio));
        // The part of the way to a lower volume in one sample.
        let attack = 1.0 - (-1.0 / (attack * io.rate).max(1e-3)).exp();
        let release = (release * io.rate).max(1.0);
        // Peaks count at once, but are forgotten only after a few milliseconds.
        let detector = 1.0 - (-1.0 / (0.0025 * io.rate)).exp();
        let output = &mut io.outputs[0];
        output.silence(count);
        for index in 0..io.frames {
            let most = (0..count).fold(0.0f32, |most, channel| {
                let source = channel.min(input.block.channels() - 1);
                most.max(input.block.channel(source)[index].abs())
            });
            let attenuation = if most < 0.0001 || !most.is_finite() {
                1.0
            } else {
                let decibels = 20.0 * f64::from(most).log10();
                to_linear(curve(decibels, threshold, knee, ratio) - decibels)
            };
            let speed = if attenuation > self.average { detector } else { 1.0 };
            self.average = (self.average + (attenuation - self.average) * speed).min(1.0);
            if attenuation > self.volume {
                // More is given back faster: at least 10 decibels in the time of
                // the release, and another 10 for each 10 that are missing.
                let missing = -20.0 * self.volume.log10();
                let steps = (10.0 + missing) / release;
                self.volume = (self.volume * to_linear(steps)).min(1.0);
            } else {
                self.volume += (self.average.min(self.volume) - self.volume) * attack;
            }
            let volume = (self.volume * makeup) as f32;
            for (channel, past) in self.past.iter_mut().enumerate() {
                let source = channel.min(input.block.channels() - 1);
                let sample = std::mem::replace(&mut past[self.at], input.block.channel(source)[index]);
                output.channel_mut(channel)[index] = sample * volume;
            }
            self.at = (self.at + 1) % delay;
        }
        self.reduction = (20.0 * self.volume.log10()) as f32;
        Activity::TAIL
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_curve_bends_only_at_the_knee() {
        let at = |decibels| curve(decibels, -24.0, 30.0, 12.0);
        assert_eq!((at(-50.0), at(-24.0)), (-50.0, -24.0));
        assert!((at(6.0 - 1e-9) - at(6.0)).abs() < 1e-6);
        assert!((at(18.0) - at(6.0) - 1.0).abs() < 1e-9);
        assert!((1..60).all(|step| at(f64::from(step) - 40.0) > at(f64::from(step) - 41.0)));
        assert_eq!(curve(0.0, -20.0, 0.0, 20.0), -19.0);
    }
}
