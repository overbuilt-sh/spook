//! Repeating waves:
//! <https://webaudio.github.io/web-audio-api/#OscillatorNode>,
//! <https://webaudio.github.io/web-audio-api/#PeriodicWave>

use super::schedule::Schedule;
use super::{Activity, Io};
use crate::error::{Fault, Result};
use crate::fft::{Complex, Fft};
use std::f64::consts::{PI, TAU};
use std::sync::{Arc, OnceLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Sine,
    Square,
    Sawtooth,
    Triangle,
    Custom,
}

impl Shape {
    pub const ALL: [Self; 5] = [Self::Sine, Self::Square, Self::Sawtooth, Self::Triangle, Self::Custom];

    pub fn name(self) -> &'static str {
        match self {
            Self::Sine => "sine",
            Self::Square => "square",
            Self::Sawtooth => "sawtooth",
            Self::Triangle => "triangle",
            Self::Custom => "custom",
        }
    }

    /// The wave of a shape that has one.
    fn wave(self) -> Option<&'static Wave> {
        static WAVES: [OnceLock<Wave>; 3] = [const { OnceLock::new() }; 3];
        /// <https://webaudio.github.io/web-audio-api/#oscillator-coefficients>
        fn coefficient(shape: Shape, n: usize) -> f64 {
            let angle = n as f64 * PI;
            match shape {
                Shape::Square if n % 2 == 1 => 4.0 / angle,
                Shape::Sawtooth if n % 2 == 1 => 2.0 / angle,
                Shape::Sawtooth if n > 0 => -2.0 / angle,
                Shape::Triangle if n % 4 == 1 => 8.0 / (angle * angle),
                Shape::Triangle if n % 4 == 3 => -8.0 / (angle * angle),
                _ => 0.0,
            }
        }
        let place = match self {
            Self::Square => 0,
            Self::Sawtooth => 1,
            Self::Triangle => 2,
            Self::Sine | Self::Custom => return None,
        };
        Some(WAVES[place].get_or_init(|| {
            let sines: Vec<f64> = (0..=MOST_PARTIALS).map(|n| coefficient(self, n)).collect();
            Wave::from_parts(&vec![0.0; sines.len()], &sines, true)
        }))
    }
}

/// How many partials of a wave are used.
const MOST_PARTIALS: usize = 8192;
/// How many samples of a table there are for each period of its last partial.
const DENSITY: usize = 8;

/// One period of a wave with some of its partials.
#[derive(Debug)]
struct Table {
    partials: usize,
    /// A power of two of samples, and three more to read across the end.
    samples: Vec<f32>,
}

/// A wave as tables with fewer and fewer partials, so that there is one for
/// each pitch without any that are too high.
#[derive(Debug)]
pub struct Wave {
    tables: Vec<Table>,
}

impl Wave {
    /// Makes a wave of cosine and sine parts, of which the first are ignored.
    pub fn new(cosines: &[f32], sines: &[f32], is_normalized: bool) -> Result<Self> {
        if cosines.len() != sines.len() || cosines.len() < 2 {
            return Err(Fault::index_size("The parts of a wave need the same length, at least 2"));
        }
        let wide = |parts: &[f32]| -> Vec<f64> { parts.iter().map(|part| f64::from(*part)).collect() };
        Ok(Self::from_parts(&wide(cosines), &wide(sines), is_normalized))
    }

    fn from_parts(cosines: &[f64], sines: &[f64], is_normalized: bool) -> Self {
        let is_there = |n: &usize| cosines[*n] != 0.0 || sines[*n] != 0.0;
        let last = (1..cosines.len().min(MOST_PARTIALS + 1)).rev().find(is_there).unwrap_or(1);
        let mut tables: Vec<Table> = Vec::new();
        let mut scale = 1.0;
        let mut level = 0;
        loop {
            // Three tables for each octave.
            let partials = (last as f64 * (-f64::from(level) / 3.0).exp2()).round() as usize;
            level += 1;
            if partials == 0 {
                break;
            }
            if tables.last().is_some_and(|table| table.partials == partials) {
                continue;
            }
            let size = (partials * DENSITY).next_power_of_two().max(1024);
            let mut fft = Fft::new(size);
            let mut spectrum: Vec<Complex> = vec![[0.0; 2]; fft.bins()];
            for (n, bin) in spectrum.iter_mut().enumerate().take(partials + 1).skip(1) {
                *bin = [cosines[n] * size as f64 / 2.0, -sines[n] * size as f64 / 2.0];
            }
            let mut samples = vec![0.0; size];
            fft.inverse(&spectrum, &mut samples);
            if tables.is_empty() && is_normalized {
                let most = samples.iter().fold(0.0, |most: f64, sample| most.max(sample.abs()));
                scale = if most > 0.0 && most.is_finite() { 1.0 / most } else { 1.0 };
            }
            let mut samples: Vec<f32> = samples.iter().map(|sample| (sample * scale) as f32).collect();
            samples.extend_from_within(..3);
            tables.push(Table { partials, samples });
        }
        Self { tables }
    }

    pub fn byte_len(&self) -> usize {
        self.tables.iter().map(|table| table.samples.len() * size_of::<f32>()).sum()
    }

    /// The table with the most partials that are allowed.
    fn table(&self, allowed: f64) -> Option<&Table> {
        self.tables.iter().find(|table| table.partials as f64 <= allowed)
    }
}

impl Table {
    /// The wave at a part of its period, from the four samples around it.
    fn at(&self, phase: f64) -> f32 {
        let size = self.samples.len() - 3;
        let place = phase * size as f64;
        let index = place as usize;
        let part = place - index as f64;
        // The first of the four is the one before.
        let first = (index + size - 1) % size;
        let [a, b, c, d] = [0, 1, 2, 3].map(|n| f64::from(self.samples[first + n]));
        let (up, down) = (part + 1.0, part - 1.0);
        let value = -a * part * down * (part - 2.0) / 6.0 + b * up * down * (part - 2.0) / 2.0
            - c * up * part * (part - 2.0) / 2.0
            + d * up * part * down / 6.0;
        value as f32
    }
}

pub struct Oscillator {
    pub schedule: Schedule,
    shape: Shape,
    custom: Option<Arc<Wave>>,
    /// The part of the period that comes next.
    phase: f64,
    has_begun: bool,
}

impl Default for Oscillator {
    fn default() -> Self {
        let schedule = Schedule::default();
        Self { schedule, shape: Shape::Sine, custom: None, phase: 0.0, has_begun: false }
    }
}

impl Oscillator {
    pub fn shape(&self) -> Shape {
        self.shape
    }

    pub fn set_shape(&mut self, shape: Shape) -> Result<()> {
        match shape {
            Shape::Custom if self.shape != shape => {
                Err(Fault::invalid_state("Only a periodic wave makes the type custom"))
            }
            _ => {
                self.shape = shape;
                Ok(())
            }
        }
    }

    pub fn set_wave(&mut self, wave: Arc<Wave>) {
        (self.shape, self.custom) = (Shape::Custom, Some(wave));
    }

    pub fn process(&mut self, io: &mut Io) -> Activity {
        // Making the tables takes a moment, so this does not wait for the start.
        let wave = match self.shape {
            Shape::Custom => self.custom.as_deref(),
            shape => shape.wave(),
        };
        let Some(window) = self.schedule.window(io.frame, io.frames, io.rate) else { return Activity::IDLE };
        let (frequency, detune) = (&io.params[0], &io.params[1]);
        let output = &mut io.outputs[0];
        output.silence(1);
        let output = &mut output.channel_mut(0)[window.first..window.end];
        let highest = io.rate / 2.0;
        let is_steady = frequency.is_constant() && detune.is_constant();
        let pitch = |index: usize| {
            let detune = f64::from(detune.values()[index]);
            let pitch = f64::from(frequency.values()[index]);
            if detune == 0.0 { pitch } else { pitch * (detune / 1200.0).exp2() }
        };
        let mut current = pitch(window.first);
        let table_for = |pitch: f64| wave.and_then(|wave| wave.table((highest / pitch.abs()).ceil() - 1.0));
        let mut table = table_for(current);
        let mut phase = self.phase;
        for (index, sample) in output.iter_mut().enumerate() {
            if !is_steady && index > 0 {
                let next = pitch(window.first + index);
                if next != current {
                    current = next;
                    table = table_for(current);
                }
            }
            if current.is_nan() || current.abs() >= highest {
                self.has_begun = true;
                continue;
            }
            if !std::mem::replace(&mut self.has_begun, true) {
                phase = (window.late * current / io.rate).rem_euclid(1.0);
            }
            *sample = match table {
                Some(table) => table.at(phase),
                None if self.shape == Shape::Sine => (phase * TAU).sin() as f32,
                None => 0.0,
            };
            phase = (phase + current / io.rate).rem_euclid(1.0);
            // A tiny step back from zero can round up to a whole period.
            if phase >= 1.0 {
                phase = 0.0;
            }
        }
        self.phase = phase;
        Activity::ACTIVE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waves_have_the_partials_they_should() {
        let wave = Wave::new(&[9.0, 0.5, 0.0, 0.25], &[9.0, 1.0, 0.0, 0.0], false).unwrap();
        let table = wave.table(3.0).unwrap();
        for step in 0..1000 {
            let phase = f64::from(step) / 1000.0;
            let angle = phase * TAU;
            let expected = 0.5 * angle.cos() + angle.sin() + 0.25 * (3.0 * angle).cos();
            assert!((f64::from(table.at(phase)) - expected).abs() < 3e-7, "{step}");
        }
        assert_eq!(wave.table(2.0).unwrap().partials, 2);
        assert!(wave.table(0.0).is_none());
        assert!(Wave::new(&[0.0], &[0.0], false).is_err() && Wave::new(&[0.0; 3], &[0.0; 2], false).is_err());
    }

    #[test]
    fn normal_waves_reach_one() {
        let wave = Wave::new(&[0.0, 3.0], &[0.0, 4.0], true).unwrap();
        let most = wave.tables[0].samples.iter().fold(0.0f32, |most, sample| most.max(sample.abs()));
        assert_eq!(most, 1.0);
        let square = Shape::Square.wave().unwrap();
        assert_eq!(square.tables[0].partials, 8191);
        assert!((square.tables[0].at(0.25) - 0.85).abs() < 0.02);
    }
}
