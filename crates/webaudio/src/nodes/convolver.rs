//! Convolution with an impulse response, such as the echoes of a room:
//! <https://webaudio.github.io/web-audio-api/#ConvolverNode>
//!
//! The start of the response is short blocks, so that nothing comes late, and
//! the rest is longer and longer ones, which are much less work.

use super::{Activity, Io};
use crate::block::Interpretation;
use crate::buffer::Sound;
use crate::error::{Fault, Result};
use crate::fft::{Complex, Fft};
use crate::ledger::{Ledger, Reserved};

/// How much longer the blocks of the next part are.
const GROWTH: usize = 8;
const PARTS: usize = 4;

/// Spectra of blocks of one channel of the response.
type Kernel = Vec<Vec<Complex>>;

/// A stretch of the response that has blocks of the same length.
struct Part {
    /// The length of the blocks, and where the first of them starts.
    block: usize,
    start: usize,
    fft: Fft,
    kernels: Vec<Kernel>,
}

/// One input convolved with some channels of the response.
#[derive(Clone)]
struct Line {
    /// The channel of the response, and the output that it goes to.
    ways: Vec<(usize, usize)>,
    parts: Vec<Progress>,
}

#[derive(Clone, Default)]
struct Progress {
    /// The samples of a block that is not full yet.
    samples: Vec<f64>,
    /// The spectra of the last blocks, going around.
    past: Vec<Vec<Complex>>,
    at: usize,
}

pub struct Convolver {
    parts: Vec<Part>,
    /// The channels and the length of the response.
    channels: usize,
    frames: usize,
    lines: Vec<Line>,
    /// What is still to come of each output, going around.
    outputs: Vec<Vec<f64>>,
    at: usize,
    /// The frame at which the last input ended.
    last: Option<u64>,
    /// The same for the last with two channels.
    last_stereo: Option<u64>,
    _reserved: Reserved,
}

/// <https://webaudio.github.io/web-audio-api/#dom-convolvernode-normalize>
fn volume(sound: &Sound) -> f64 {
    const LEAST: f64 = 0.000_125;
    let square = |sample: &f32| f64::from(*sample) * f64::from(*sample);
    let power: f64 = sound.channels.iter().flat_map(|channel| channel.iter().map(square)).sum();
    let power = (power / (sound.channels.len() * sound.frames()) as f64).sqrt();
    let power = if power.is_finite() { power.max(LEAST) } else { LEAST };
    let volume = 0.00125 / power * 44_100.0 / f64::from(sound.rate);
    if sound.channels.len() == 4 { volume * 0.5 } else { volume }
}

impl Convolver {
    pub fn new(sound: &Sound, is_normalized: bool, quantum: usize, ledger: &Ledger) -> Result<Self> {
        let (channels, frames) = (sound.channels.len(), sound.frames());
        if !matches!(channels, 1 | 2 | 4) {
            return Err(Fault::not_supported("The impulse response needs 1, 2 or 4 channels"));
        }
        let scale = if is_normalized { volume(sound) } else { 1.0 };
        let mut plan = Vec::new();
        let (mut start, mut block) = (0, quantum);
        while start < frames {
            let left = frames - start;
            let most = if plan.len() + 1 == PARTS { usize::MAX } else { GROWTH - plan.len().min(1) };
            let count = left.div_ceil(block).min(most);
            plan.push((start, block, count));
            start = start.saturating_add(count.saturating_mul(block));
            block *= GROWTH;
        }
        // Two inputs keep as many spectra as there are blocks.
        let size = |block: usize| (2 * block).next_power_of_two().max(4);
        let bytes: usize = plan
            .iter()
            .map(|(_, block, count)| (size(*block) / 2 + 1) * count * size_of::<Complex>() * (channels + 2))
            .sum();
        let reserved = ledger.take(bytes)?;
        let kernel = |fft: &mut Fft, samples: &[f32], start: usize, block: usize, count: usize| -> Kernel {
            let spectrum = |index: usize| {
                let from = (start + index * block).min(frames);
                let to = (from + block).min(frames);
                let part: Vec<f64> =
                    samples[from..to].iter().map(|sample| f64::from(*sample) * scale).collect();
                let mut spectrum = vec![[0.0; 2]; fft.bins()];
                fft.forward(&part, &mut spectrum);
                spectrum
            };
            (0..count).map(spectrum).collect()
        };
        let parts: Vec<Part> = plan
            .iter()
            .map(|&(start, block, count)| {
                let mut fft = Fft::new(size(block));
                let kernels =
                    sound.channels.iter().map(|channel| kernel(&mut fft, channel, start, block, count));
                let kernels = kernels.collect();
                Part { block, start, fft, kernels }
            })
            .collect();
        // The end of the last part's result is this far ahead.
        let ahead = parts.iter().map(|part| part.start + part.fft.size() + part.block).max().unwrap_or(0);
        Ok(Self {
            parts,
            channels,
            frames,
            lines: Vec::new(),
            outputs: vec![vec![0.0; ahead.next_multiple_of(quantum)]; 2],
            at: 0,
            last: None,
            last_stereo: None,
            _reserved: reserved,
        })
    }

    fn line(&self, ways: &[(usize, usize)]) -> Line {
        let progress = |part: &Part| Progress {
            samples: Vec::with_capacity(part.block),
            past: vec![Vec::new(); part.kernels[0].len()],
            at: 0,
        };
        Line { ways: ways.to_vec(), parts: self.parts.iter().map(progress).collect() }
    }

    /// Sets up what goes where:
    /// <https://webaudio.github.io/web-audio-api/#Convolution-channel-configurations>
    fn set_inputs(&mut self, count: usize, interpretation: Interpretation) {
        let ways: [&[(usize, usize)]; 2] = match (count, self.channels) {
            (1, 1) => [&[(0, 0)], &[]],
            (1, 2) => [&[(0, 0), (1, 1)], &[]],
            (1, _) => [&[(0, 0), (1, 1), (2, 0), (3, 1)], &[]],
            (_, 1) => [&[(0, 0)], &[(0, 1)]],
            (_, 2) => [&[(0, 0)], &[(1, 1)]],
            _ => [&[(0, 0), (1, 1)], &[(2, 0), (3, 1)]],
        };
        if self.lines.is_empty() {
            self.lines = ways[..count].iter().map(|ways| self.line(ways)).collect();
            return;
        }
        if self.lines.len() < count {
            // Both sides had the same sound so far, or the right one had none.
            let mut line = self.lines[0].clone();
            let is_same = interpretation == Interpretation::Speakers;
            if !is_same {
                for progress in &mut line.parts {
                    progress.samples.fill(0.0);
                    progress.past.iter_mut().for_each(Vec::clear);
                }
            }
            self.lines.push(line);
            if self.channels == 1 && is_same {
                let (left, right) = self.outputs.split_at_mut(1);
                right[0].copy_from_slice(&left[0]);
            }
        }
        self.lines.truncate(count);
        for (line, ways) in self.lines.iter_mut().zip(ways) {
            line.ways = ways.to_vec();
        }
    }

    pub fn process(&mut self, io: &mut Io) -> Activity {
        // Scripts can take the samples out of a buffer before this gets them.
        if self.parts.is_empty() {
            return Activity::IDLE;
        }
        let input = &io.inputs[0];
        let end = io.frame + io.frames as u64;
        let is_heard = |last: Option<u64>| last.is_some_and(|last| last + self.frames as u64 > io.frame);
        if input.is_active {
            self.last = Some(end);
            if input.block.channels() > 1 {
                self.last_stereo = Some(end);
            }
        } else if !is_heard(self.last) {
            if self.last.take().is_some() {
                self.lines.clear();
                self.outputs.iter_mut().for_each(|output| output.fill(0.0));
            }
            return Activity::IDLE;
        }
        // Two inputs are only needed for as long as they can be heard.
        let count = if is_heard(self.last_stereo) { 2 } else { 1 };
        if self.lines.len() != count {
            self.set_inputs(count, io.interpretation);
        }
        for (index, line) in self.lines.iter_mut().enumerate() {
            let channel = index.min(input.block.channels() - 1);
            let samples = input.block.channel(channel);
            for (part, progress) in self.parts.iter_mut().zip(&mut line.parts) {
                progress.samples.extend(samples.iter().map(|sample| f64::from(*sample)));
                if progress.samples.len() < part.block {
                    continue;
                }
                let mut spectrum = vec![[0.0; 2]; part.fft.bins()];
                if progress.samples.iter().any(|sample| *sample != 0.0) {
                    part.fft.forward(&progress.samples, &mut spectrum);
                } else {
                    // Nothing makes nothing.
                    spectrum = Vec::new();
                }
                progress.samples.clear();
                progress.at = (progress.at + 1) % progress.past.len();
                progress.past[progress.at] = spectrum;
                let mut made = vec![0.0; part.fft.size()];
                // This block started that long ago.
                let start = self.at + part.start + io.frames;
                for &(channel, output) in &line.ways {
                    let mut sum: Vec<Complex> = vec![[0.0; 2]; part.fft.bins()];
                    let mut is_empty = true;
                    for (age, kernel) in part.kernels[channel].iter().enumerate() {
                        let count = progress.past.len();
                        let past = &progress.past[(progress.at + count - age) % count];
                        is_empty &= past.is_empty();
                        for (sum, (a, b)) in sum.iter_mut().zip(past.iter().zip(kernel)) {
                            sum[0] += a[0] * b[0] - a[1] * b[1];
                            sum[1] += a[0] * b[1] + a[1] * b[0];
                        }
                    }
                    if is_empty {
                        continue;
                    }
                    part.fft.inverse(&sum, &mut made);
                    let output = &mut self.outputs[output];
                    let length = output.len();
                    let from = (start + length - part.block) % length;
                    let made = &made[..(2 * part.block).min(made.len())];
                    let (first, rest) = made.split_at((length - from).min(made.len()));
                    output[from..].iter_mut().zip(first).for_each(|(out, sample)| *out += sample);
                    output.iter_mut().zip(rest).for_each(|(out, sample)| *out += sample);
                }
            }
        }
        let made = if count == 1 && self.channels == 1 { 1 } else { 2 };
        let output = &mut io.outputs[0];
        output.silence(made);
        for (channel, ready) in self.outputs.iter_mut().enumerate() {
            let ready = &mut ready[self.at..self.at + io.frames];
            if channel < made {
                let samples = output.channel_mut(channel).iter_mut().zip(ready.iter());
                samples.for_each(|(out, sample)| *out = *sample as f32);
            }
            ready.fill(0.0);
        }
        self.at = (self.at + io.frames) % self.outputs[0].len();
        Activity::TAIL
    }
}

/// Fails if a convolver cannot use a sound with so many channels.
pub fn check(channels: usize, rate: f32, of_context: f32) -> Result<()> {
    if !matches!(channels, 1 | 2 | 4) {
        return Err(Fault::not_supported("The impulse response needs 1, 2 or 4 channels"));
    }
    if rate != of_context {
        return Err(Fault::not_supported("The impulse response has another sample rate than the context"));
    }
    Ok(())
}

/// A sound with these channels, for tests.
#[cfg(test)]
pub fn sound(channels: &[&[f32]], rate: f32) -> std::sync::Arc<Sound> {
    std::sync::Arc::new(Sound { channels: channels.iter().map(|samples| (*samples).into()).collect(), rate })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::Block;
    use crate::nodes::Input;
    use crate::param::Param;

    fn noise(count: usize, seed: u32) -> Vec<f32> {
        let mut state = seed;
        let mut next = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 16) as f32 / 65_536.0 - 0.5
        };
        (0..count).map(|_| next()).collect()
    }

    #[test]
    fn a_response_without_samples_makes_no_sound() {
        for channels in [&[&[][..]][..], &[&[], &[]]] {
            let mut convolver =
                Convolver::new(&sound(channels, 48_000.0), true, 128, &Ledger::default()).unwrap();
            assert!(run(&mut convolver, &[noise(256, 1)], 128).iter().all(Vec::is_empty));
        }
    }

    /// What comes out for some input channels, until it is over.
    fn run(convolver: &mut Convolver, input: &[Vec<f32>], quantum: usize) -> Vec<Vec<f32>> {
        let mut made = vec![Vec::new(); 2];
        let mut outputs = [Block::new(1, quantum)];
        for frame in (0..).step_by(quantum) {
            let is_active = frame < input[0].len();
            let mut block = Block::new(if is_active { input.len() } else { 1 }, quantum);
            if is_active {
                for (channel, samples) in input.iter().enumerate() {
                    block.channel_mut(channel).copy_from_slice(&samples[frame..frame + quantum]);
                }
            }
            let inputs = [Input { block, is_active }];
            let none: [Param; 0] = [];
            let mut io = Io {
                frame: frame as u64,
                rate: 48_000.0,
                frames: quantum,
                heard: std::time::Instant::now(),
                inputs: &inputs,
                params: &none,
                listener: &none,
                outputs: &mut outputs,
                interpretation: Interpretation::Speakers,
            };
            if convolver.process(&mut io) == Activity::IDLE {
                break;
            }
            for (channel, made) in made.iter_mut().enumerate().take(io.outputs[0].channels()) {
                made.extend_from_slice(io.outputs[0].channel(channel));
            }
        }
        made
    }

    fn slowly(input: &[f32], response: &[f32], at: usize) -> f64 {
        let first = (at + 1).saturating_sub(input.len());
        let last = at.min(response.len() - 1);
        (first..=last).map(|index| f64::from(response[index]) * f64::from(input[at - index])).sum()
    }

    #[test]
    fn long_responses_are_exact() {
        for (quantum, frames) in [(128, 1), (128, 128), (128, 1500), (4, 3000), (3, 700), (1, 300)] {
            let response = noise(frames, 1);
            let sound = sound(&[&response], 48_000.0);
            let mut convolver = Convolver::new(&sound, false, quantum, &Ledger::default()).unwrap();
            let input = noise(quantum * 20, 2);
            let made = run(&mut convolver, std::slice::from_ref(&input), quantum);
            assert!(made[1].is_empty() && made[0].len() >= input.len() + frames - 1);
            for (at, sample) in made[0].iter().enumerate().step_by(7) {
                let expected = slowly(&input, &response, at);
                assert!((f64::from(*sample) - expected).abs() < 1e-5, "{quantum} {frames} {at}");
            }
            // It starts over once it is quiet.
            assert_eq!(run(&mut convolver, &[input], quantum), made);
        }
    }

    #[test]
    fn four_channels_are_true_stereo() {
        let responses: Vec<Vec<f32>> = (0..4).map(|seed| noise(300, seed)).collect();
        let channels: Vec<&[f32]> = responses.iter().map(Vec::as_slice).collect();
        let mut convolver =
            Convolver::new(&sound(&channels, 48_000.0), false, 128, &Ledger::default()).unwrap();
        let input = [noise(512, 7), noise(512, 8)];
        let made = run(&mut convolver, &input, 128);
        for at in [0, 100, 500, 700] {
            let part = |side: usize, response: usize| slowly(&input[side], &responses[response], at);
            assert!((f64::from(made[0][at]) - part(0, 0) - part(1, 2)).abs() < 1e-5);
            assert!((f64::from(made[1][at]) - part(0, 1) - part(1, 3)).abs() < 1e-5);
        }
        let three: [&[f32]; 3] = [&[0.0]; 3];
        assert!(Convolver::new(&sound(&three, 48_000.0), false, 128, &Ledger::default()).is_err());
    }
}
