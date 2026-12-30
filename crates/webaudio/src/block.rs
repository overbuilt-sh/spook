//! A render quantum of sound, and the rules for putting streams of different
//! channel counts together:
//! <https://webaudio.github.io/web-audio-api/#channel-up-mixing-and-down-mixing>

/// How the channels of an input are counted:
/// <https://webaudio.github.io/web-audio-api/#enumdef-channelcountmode>
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CountMode {
    Max,
    ClampedMax,
    Explicit,
}

impl CountMode {
    pub const ALL: [Self; 3] = [Self::Max, Self::ClampedMax, Self::Explicit];

    pub fn name(self) -> &'static str {
        match self {
            Self::Max => "max",
            Self::ClampedMax => "clamped-max",
            Self::Explicit => "explicit",
        }
    }
}

/// What the channels mean when their numbers do not match:
/// <https://webaudio.github.io/web-audio-api/#enumdef-channelinterpretation>
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interpretation {
    Speakers,
    Discrete,
}

impl Interpretation {
    pub const ALL: [Self; 2] = [Self::Speakers, Self::Discrete];

    pub fn name(self) -> &'static str {
        match self {
            Self::Speakers => "speakers",
            Self::Discrete => "discrete",
        }
    }
}

/// The samples of a number of channels, one channel after the other.
#[derive(Clone, Debug)]
pub struct Block {
    channels: usize,
    frames: usize,
    data: Vec<f32>,
    /// Whether this is known to be nothing but zeros.
    is_silent: bool,
}

impl Block {
    pub fn new(channels: usize, frames: usize) -> Self {
        let channels = channels.max(1);
        Self { channels, frames, data: vec![0.0; channels * frames], is_silent: true }
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn frames(&self) -> usize {
        self.frames
    }

    pub fn is_silent(&self) -> bool {
        self.is_silent
    }

    /// Makes this silence with so many channels.
    pub fn silence(&mut self, channels: usize) {
        let channels = channels.max(1);
        if self.channels != channels {
            self.channels = channels;
            self.data.clear();
            self.data.resize(channels * self.frames, 0.0);
            if self.data.capacity() > 4 * self.data.len() {
                self.data.shrink_to_fit();
            }
        } else if !self.is_silent {
            self.data.fill(0.0);
        }
        self.is_silent = true;
    }

    pub fn copy_from(&mut self, other: &Self) {
        self.channels = other.channels;
        self.frames = other.frames;
        self.data.clear();
        self.data.extend_from_slice(&other.data);
        self.is_silent = other.is_silent;
    }

    pub fn channel(&self, channel: usize) -> &[f32] {
        &self.data[channel * self.frames..(channel + 1) * self.frames]
    }

    pub fn channel_mut(&mut self, channel: usize) -> &mut [f32] {
        self.is_silent = false;
        &mut self.data[channel * self.frames..(channel + 1) * self.frames]
    }

    /// Leaves out all channels but the first.
    pub fn keep_first(&mut self) {
        self.channels = 1;
        self.data.truncate(self.frames);
    }

    /// The first two channels at once.
    pub fn pair_mut(&mut self) -> (&mut [f32], &mut [f32]) {
        self.is_silent = false;
        let (left, right) = self.data.split_at_mut(self.frames);
        (left, &mut right[..self.frames])
    }

    /// Adds a channel of another block to one of this.
    fn add(&mut self, to: usize, from: &Self, source: usize, scale: f32) {
        add_scaled(self.channel_mut(to), from.channel(source), scale);
    }

    /// Adds another block, whose channels are mixed to the number this has.
    pub fn mix(&mut self, from: &Self, interpretation: Interpretation) {
        if from.is_silent {
            return;
        }
        let known = match interpretation {
            Interpretation::Speakers => speakers(from.channels, self.channels),
            Interpretation::Discrete => None,
        };
        match known {
            Some(ways) => ways.iter().for_each(|&(to, source, scale)| self.add(to, from, source, scale)),
            None => {
                let shared = self.channels.min(from.channels);
                (0..shared).for_each(|channel| self.add(channel, from, channel, 1.0));
            }
        }
    }
}

/// Adds a block to a single channel, as parameters do with what is connected.
pub fn mix_to_mono(out: &mut [f32], from: &Block) {
    if from.is_silent {
        return;
    }
    match speakers(from.channels, 1) {
        Some(ways) => {
            ways.iter().for_each(|&(_, source, scale)| add_scaled(out, from.channel(source), scale));
        }
        None => add_scaled(out, from.channel(0), 1.0),
    }
}

fn add_scaled(out: &mut [f32], from: &[f32], scale: f32) {
    if scale == 1.0 {
        out.iter_mut().zip(from).for_each(|(out, sample)| *out += sample);
    } else {
        out.iter_mut().zip(from).for_each(|(out, sample)| *out += sample * scale);
    }
}

const HALF: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// The target, source and volume of each channel to add, for the layouts that
/// have names: <https://webaudio.github.io/web-audio-api/#UpMix-sub>
fn speakers(from: usize, to: usize) -> Option<&'static [(usize, usize, f32)]> {
    Some(match (from, to) {
        (1, 2 | 4) => &[(0, 0, 1.0), (1, 0, 1.0)],
        (1, 6) => &[(2, 0, 1.0)],
        (2, 4 | 6) => &[(0, 0, 1.0), (1, 1, 1.0)],
        (4, 6) => &[(0, 0, 1.0), (1, 1, 1.0), (4, 2, 1.0), (5, 3, 1.0)],
        (2, 1) => &[(0, 0, 0.5), (0, 1, 0.5)],
        (4, 1) => &[(0, 0, 0.25), (0, 1, 0.25), (0, 2, 0.25), (0, 3, 0.25)],
        (6, 1) => &[(0, 0, HALF), (0, 1, HALF), (0, 2, 1.0), (0, 4, 0.5), (0, 5, 0.5)],
        (4, 2) => &[(0, 0, 0.5), (0, 2, 0.5), (1, 1, 0.5), (1, 3, 0.5)],
        (6, 2) => {
            &[(0, 0, 1.0), (0, 2, HALF), (0, 4, HALF), (1, 1, 1.0), (1, 2, HALF), (1, 5, HALF)]
        }
        (6, 4) => &[(0, 0, 1.0), (0, 2, HALF), (1, 1, 1.0), (1, 2, HALF), (2, 4, 1.0), (3, 5, 1.0)],
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn constant(values: &[f32]) -> Block {
        let mut block = Block::new(values.len(), 4);
        for (channel, value) in values.iter().enumerate() {
            block.channel_mut(channel).fill(*value);
        }
        block
    }

    fn mixed(values: &[f32], channels: usize, interpretation: Interpretation) -> Vec<f32> {
        let mut out = Block::new(channels, 4);
        out.mix(&constant(values), interpretation);
        (0..channels).map(|channel| out.channel(channel)[3]).collect()
    }

    #[test]
    fn speakers_have_layouts() {
        let mix = |values: &[f32], channels| mixed(values, channels, Interpretation::Speakers);
        assert_eq!(mix(&[1.0], 2), [1.0, 1.0]);
        assert_eq!(mix(&[1.0], 6), [0.0, 0.0, 1.0, 0.0, 0.0, 0.0]);
        assert_eq!(mix(&[1.0, 3.0], 1), [2.0]);
        assert_eq!(mix(&[1.0, 2.0, 3.0, 4.0], 2), [2.0, 3.0]);
        assert_eq!(mix(&[1.0, 2.0, 3.0, 4.0], 6), [1.0, 2.0, 0.0, 0.0, 3.0, 4.0]);
        // Other numbers are discrete.
        assert_eq!(mix(&[1.0, 2.0, 3.0], 2), [1.0, 2.0]);
        assert_eq!(mix(&[1.0, 2.0], 3), [1.0, 2.0, 0.0]);
    }

    #[test]
    fn discrete_channels_stay_where_they_are() {
        assert_eq!(mixed(&[1.0], 2, Interpretation::Discrete), [1.0, 0.0]);
        assert_eq!(mixed(&[1.0, 3.0], 1, Interpretation::Discrete), [1.0]);
    }

    #[test]
    fn silence_is_remembered() {
        let mut block = constant(&[1.0, 1.0]);
        assert!(!block.is_silent());
        block.silence(2);
        assert!(block.is_silent() && block.channel(1) == [0.0; 4]);
        let mut mono = [0.0; 4];
        mix_to_mono(&mut mono, &constant(&[1.0, 3.0]));
        assert_eq!(mono, [2.0; 4]);
    }
}
