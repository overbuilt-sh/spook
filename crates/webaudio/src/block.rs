//! A render quantum of sound, and the rules for putting streams of different
//! channel counts together: <https://webaudio.github.io/web-audio-api/#channel-up-mixing-and-down-mixing>

/// The number of sample frames in a render quantum.
pub const QUANTUM: usize = 128;

/// How the channels of an input are counted:
/// <https://webaudio.github.io/web-audio-api/#enumdef-channelcountmode>
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelCountMode {
    Max,
    ClampedMax,
    Explicit,
}

impl ChannelCountMode {
    pub fn name(self) -> &'static str {
        match self {
            Self::Max => "max",
            Self::ClampedMax => "clamped-max",
            Self::Explicit => "explicit",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "max" => Some(Self::Max),
            "clamped-max" => Some(Self::ClampedMax),
            "explicit" => Some(Self::Explicit),
            _ => None,
        }
    }
}

/// How channels that do not match are laid out:
/// <https://webaudio.github.io/web-audio-api/#enumdef-channelinterpretation>
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelInterpretation {
    Speakers,
    Discrete,
}

impl ChannelInterpretation {
    pub fn name(self) -> &'static str {
        match self {
            Self::Speakers => "speakers",
            Self::Discrete => "discrete",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "speakers" => Some(Self::Speakers),
            "discrete" => Some(Self::Discrete),
            _ => None,
        }
    }
}

/// Sample frames of a number of channels, each channel one after the other.
#[derive(Clone, Debug)]
pub struct AudioBlock {
    channels: usize,
    data: Vec<f32>,
}

impl Default for AudioBlock {
    fn default() -> Self {
        Self::new(1)
    }
}

impl AudioBlock {
    pub fn new(channels: usize) -> Self {
        let channels = channels.max(1);
        Self { channels, data: vec![0.0; channels * QUANTUM] }
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Makes room for this many channels, keeping what is there when it fits.
    pub fn resize(&mut self, channels: usize) {
        let channels = channels.max(1);
        let length = channels * QUANTUM;
        if self.channels != channels || self.data.len() != length {
            self.data.resize(length, 0.0);
            self.channels = channels;
        }
    }

    pub fn zero(&mut self) {
        self.data.fill(0.0);
    }

    /// A new block of `channels` channels, all silence.
    pub fn silence(&mut self, channels: usize) {
        self.resize(channels);
        self.zero();
    }

    pub fn channel(&self, channel: usize) -> &[f32] {
        self.data.get(channel * QUANTUM..(channel + 1) * QUANTUM).unwrap_or_default()
    }

    pub fn channel_mut(&mut self, channel: usize) -> &mut [f32] {
        let (start, end) = (channel * QUANTUM, (channel + 1) * QUANTUM);
        self.data.get_mut(start..end).unwrap_or_default()
    }

    pub fn data(&self) -> &[f32] {
        &self.data
    }

    /// Adds one channel of another block to one channel of this, scaled.
    fn add_from(&mut self, to: usize, from: &AudioBlock, source: usize, scale: f32) {
        let (dest, src) = (self.channel_mut(to), from.channel(source));
        if scale == 1.0 {
            for (d, s) in dest.iter_mut().zip(src) {
                *d += *s;
            }
        } else {
            for (d, s) in dest.iter_mut().zip(src) {
                *d += *s * scale;
            }
        }
    }
}

const HALF_ROOT: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// Adds `source` to `dest`, converting channels as `interpretation` says.
/// `dest`'s channel count is the number that the input computed.
pub fn mix_into(dest: &mut AudioBlock, source: &AudioBlock, interpretation: ChannelInterpretation) {
    mix_frames(dest, source, interpretation, 1.0);
}

/// Like [`mix_into`], with every sample scaled first.
pub fn mix_scaled_into(
    dest: &mut AudioBlock,
    source: &AudioBlock,
    interpretation: ChannelInterpretation,
    gain: f32,
) {
    mix_frames(dest, source, interpretation, gain);
}

fn mix_frames(dest: &mut AudioBlock, source: &AudioBlock, interpretation: ChannelInterpretation, gain: f32) {
    let (to, from) = (dest.channels, source.channels);
    if to == from {
        for channel in 0..to {
            dest.add_from(channel, source, channel, gain);
        }
        return;
    }
    if interpretation == ChannelInterpretation::Speakers {
        let a = |dest: &mut AudioBlock, to, from, scale| {
            dest.add_from(to, source, from, gain * scale);
        };
        match (from, to) {
            // 1.4.4 Up-mixing Speaker Layouts
            (1, 2) => {
                a(dest, 0, 0, 1.0);
                a(dest, 1, 0, 1.0);
            }
            (1, 4) => {
                a(dest, 0, 0, 1.0);
                a(dest, 1, 0, 1.0);
            }
            (1, 6) => {
                a(dest, 2, 0, 1.0);
            }
            (2, 4) => {
                a(dest, 0, 0, 1.0);
                a(dest, 1, 1, 1.0);
            }
            (2, 6) => {
                a(dest, 0, 0, 1.0);
                a(dest, 1, 1, 1.0);
            }
            (4, 6) => {
                a(dest, 0, 0, 1.0);
                a(dest, 1, 1, 1.0);
                a(dest, 4, 2, 1.0);
                a(dest, 5, 3, 1.0);
            }
            // 1.4.5 Down-mixing Speaker Layouts
            (2, 1) => {
                a(dest, 0, 0, 0.5);
                a(dest, 0, 1, 0.5);
            }
            (4, 1) => {
                for channel in 0..4 {
                    a(dest, 0, channel, 0.25);
                }
            }
            (6, 1) => {
                a(dest, 0, 0, HALF_ROOT);
                a(dest, 0, 1, HALF_ROOT);
                a(dest, 0, 2, 1.0);
                a(dest, 0, 4, 0.5);
                a(dest, 0, 5, 0.5);
            }
            (4, 2) => {
                a(dest, 0, 0, 0.5);
                a(dest, 0, 2, 0.5);
                a(dest, 1, 1, 0.5);
                a(dest, 1, 3, 0.5);
            }
            (6, 2) => {
                a(dest, 0, 0, 1.0);
                a(dest, 0, 2, HALF_ROOT);
                a(dest, 0, 4, HALF_ROOT);
                a(dest, 1, 1, 1.0);
                a(dest, 1, 2, HALF_ROOT);
                a(dest, 1, 5, HALF_ROOT);
            }
            (6, 4) => {
                a(dest, 0, 0, 1.0);
                a(dest, 0, 2, HALF_ROOT);
                a(dest, 1, 1, 1.0);
                a(dest, 1, 2, HALF_ROOT);
                a(dest, 2, 4, 1.0);
                a(dest, 3, 5, 1.0);
            }
            _ => mix_discrete(dest, source, gain),
        }
    } else {
        mix_discrete(dest, source, gain);
    }
}

fn mix_discrete(dest: &mut AudioBlock, source: &AudioBlock, gain: f32) {
    for channel in 0..dest.channels.min(source.channels) {
        dest.add_from(channel, source, channel, gain);
    }
}

/// Adds `source` down-mixed to one channel into `dest`, as an `AudioParam` sums
/// the outputs connected to it: §1.6.3 Computation of Value.
pub fn downmix_mono_into(dest: &mut [f32], source: &AudioBlock) {
    let channels = source.channels;
    let add = |dest: &mut [f32], channel: usize, scale: f32| {
        let src = source.channel(channel);
        if scale == 1.0 {
            for (d, s) in dest.iter_mut().zip(src) {
                *d += *s;
            }
        } else {
            for (d, s) in dest.iter_mut().zip(src) {
                *d += *s * scale;
            }
        }
    };
    match channels {
        1 => add(dest, 0, 1.0),
        2 => {
            add(dest, 0, 0.5);
            add(dest, 1, 0.5);
        }
        4 => {
            for channel in 0..4 {
                add(dest, channel, 0.25);
            }
        }
        6 => {
            add(dest, 0, HALF_ROOT);
            add(dest, 1, HALF_ROOT);
            add(dest, 2, 1.0);
            add(dest, 4, 0.5);
            add(dest, 5, 0.5);
        }
        _ => add(dest, 0, 1.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn constant(channels: usize, values: &[f32]) -> AudioBlock {
        let mut block = AudioBlock::new(channels);
        for (channel, value) in values.iter().enumerate() {
            block.channel_mut(channel).fill(*value);
        }
        block
    }

    #[test]
    fn mono_becomes_stereo_and_back() {
        let mono = constant(1, &[1.0]);
        let mut stereo = AudioBlock::new(2);
        mix_into(&mut stereo, &mono, ChannelInterpretation::Speakers);
        assert_eq!(stereo.channel(0)[0], 1.0);
        assert_eq!(stereo.channel(1)[0], 1.0);
        let mut back = AudioBlock::new(1);
        mix_into(&mut back, &stereo, ChannelInterpretation::Speakers);
        assert_eq!(back.channel(0)[0], 1.0);
    }

    #[test]
    fn discrete_keeps_the_channels_it_has() {
        let mono = constant(1, &[1.0]);
        let mut stereo = AudioBlock::new(2);
        mix_into(&mut stereo, &mono, ChannelInterpretation::Discrete);
        assert_eq!(stereo.channel(0)[0], 1.0);
        assert_eq!(stereo.channel(1)[0], 0.0);
        let mut mono_down = AudioBlock::new(1);
        mix_into(&mut mono_down, &constant(2, &[0.5, 1.0]), ChannelInterpretation::Discrete);
        assert_eq!(mono_down.channel(0)[0], 0.5);
    }

    #[test]
    fn surround_downmix_follows_the_tables() {
        let mut mono = AudioBlock::new(1);
        mix_into(&mut mono, &constant(4, &[1.0, 1.0, 1.0, 1.0]), ChannelInterpretation::Speakers);
        assert_eq!(mono.channel(0)[0], 1.0);
        let mut stereo = AudioBlock::new(2);
        mix_into(&mut stereo, &constant(4, &[0.5, 0.25, 0.5, 0.25]), ChannelInterpretation::Speakers);
        assert!((stereo.channel(0)[0] - 0.5).abs() < 1e-6);
        assert!((stereo.channel(1)[0] - 0.25).abs() < 1e-6);
        let mut mono = AudioBlock::new(1);
        mix_into(&mut mono, &constant(2, &[0.5, 1.0]), ChannelInterpretation::Speakers);
        assert!((mono.channel(0)[0] - 0.75).abs() < 1e-6);
    }
}
