//! In-memory sound: <https://webaudio.github.io/web-audio-api/#AudioBuffer>
//!
//! Samples are kept as the bytes of 32-bit floats, channel after channel, so
//! that a page's `Float32Array` and the engine read and write the same memory.

use crate::error::{Fault, Result};
use std::cell::RefCell;
use std::rc::Rc;

/// The sample rates that a context may ask for, §2.4 Supported Sample Rates.
pub const MIN_SAMPLE_RATE: f32 = 3000.0;
pub const MAX_SAMPLE_RATE: f32 = 768_000.0;

/// The most channels that a node or buffer may have, §1.5.4 channelCount.
pub const MAX_CHANNELS: usize = 32;

/// The most memory one buffer may hold, pages choose the length.
pub const MAX_BUFFER_BYTES: usize = 256 << 20;

/// The samples of one channel, shared with the page.
pub type Samples = Rc<RefCell<Vec<u8>>>;

/// Reads the sample at `index` of a channel.
pub fn sample_at(bytes: &[u8], index: usize) -> f32 {
    let start = index * 4;
    match bytes.get(start..start + 4) {
        Some([a, b, c, d]) => f32::from_le_bytes([*a, *b, *c, *d]),
        _ => 0.0,
    }
}

/// Writes the sample at `index` of a channel.
pub fn set_sample_at(bytes: &mut [u8], index: usize, value: f32) {
    let start = index * 4;
    if let Some(slot) = bytes.get_mut(start..start + 4) {
        slot.copy_from_slice(&value.to_le_bytes());
    }
}

/// An audio asset in memory.
#[derive(Clone, Debug)]
pub struct AudioBuffer {
    sample_rate: f32,
    length: usize,
    channels: Vec<Samples>,
}

impl AudioBuffer {
    /// Checks the size that a page asks for and allocates it: §1.4.4 AudioBufferOptions.
    pub fn new(channels: usize, length: usize, sample_rate: f32) -> Result<Self> {
        if channels == 0 || channels > MAX_CHANNELS {
            return Err(Fault::not_supported("The number of channels is not supported"));
        }
        if length == 0 {
            return Err(Fault::not_supported("The number of frames must be positive"));
        }
        if !sample_rate.is_finite() || !(MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).contains(&sample_rate) {
            return Err(Fault::not_supported("The sample rate is not supported"));
        }
        let bytes = length.checked_mul(4).ok_or_else(Self::too_large)?;
        let total = bytes.checked_mul(channels).ok_or_else(Self::too_large)?;
        if total > MAX_BUFFER_BYTES {
            return Err(Self::too_large());
        }
        let mut channels_out = Vec::with_capacity(channels);
        for _ in 0..channels {
            let mut data = Vec::new();
            data.try_reserve_exact(bytes).map_err(|_| Self::too_large())?;
            data.resize(bytes, 0);
            channels_out.push(Rc::new(RefCell::new(data)));
        }
        Ok(Self { sample_rate, length, channels: channels_out })
    }

    fn too_large() -> Fault {
        Fault::not_supported("The buffer is too large")
    }

    /// A buffer from samples that are already there; each channel is the same length.
    pub fn from_channels(channels: Vec<Vec<f32>>, sample_rate: f32) -> Result<Self> {
        let length = channels.first().map_or(0, Vec::len);
        let buffer = Self::new(channels.len(), length, sample_rate)?;
        for (index, values) in channels.iter().enumerate() {
            buffer.copy_to_channel(values, index, 0)?;
        }
        Ok(buffer)
    }

    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    pub fn length(&self) -> usize {
        self.length
    }

    pub fn channels(&self) -> usize {
        self.channels.len()
    }

    /// Seconds of sound in the buffer, §1.4.2 duration.
    pub fn duration(&self) -> f64 {
        self.length as f64 / f64::from(self.sample_rate)
    }

    /// How many bytes the samples take.
    pub fn byte_len(&self) -> usize {
        self.length * self.channels.len() * 4
    }

    /// The bytes of one channel, for `getChannelData` to show.
    pub fn channel_bytes(&self, channel: usize) -> Option<Samples> {
        self.channels.get(channel).cloned()
    }

    /// One sample, indexed by channel and frame.
    pub fn sample(&self, channel: usize, frame: usize) -> f32 {
        if frame >= self.length {
            return 0.0;
        }
        match self.channels.get(channel) {
            Some(bytes) => sample_at(&bytes.borrow(), frame),
            None => 0.0,
        }
    }

    /// Writes one sample.
    pub fn set_sample(&self, channel: usize, frame: usize, value: f32) {
        if frame >= self.length {
            return;
        }
        if let Some(bytes) = self.channels.get(channel) {
            set_sample_at(&mut bytes.borrow_mut(), frame, value);
        }
    }

    /// Every channel as floats, for a node that takes the content to play.
    pub fn to_channels(&self) -> Vec<Vec<f32>> {
        self.channels
            .iter()
            .map(|bytes| {
                let bytes = bytes.borrow();
                (0..self.length).map(|index| sample_at(&bytes, index)).collect()
            })
            .collect()
    }

    /// `copyFromChannel`: §1.4.3.
    pub fn copy_from_channel(&self, destination: &mut [f32], channel: usize, offset: usize) -> Result<()> {
        let Some(bytes) = self.channels.get(channel) else {
            return Err(Fault::index_size("The channel does not exist"));
        };
        let bytes = bytes.borrow();
        let available = self.length.saturating_sub(offset);
        for (to, index) in destination.iter_mut().zip(offset..offset + available) {
            *to = sample_at(&bytes, index);
        }
        Ok(())
    }

    /// `copyToChannel`: §1.4.3.
    pub fn copy_to_channel(&self, source: &[f32], channel: usize, offset: usize) -> Result<()> {
        let Some(bytes) = self.channels.get(channel) else {
            return Err(Fault::index_size("The channel does not exist"));
        };
        let mut bytes = bytes.borrow_mut();
        let available = self.length.saturating_sub(offset);
        for (value, index) in source.iter().zip(offset..offset + available) {
            set_sample_at(&mut bytes, index, *value);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_that_a_page_chooses_have_limits() {
        assert_eq!(AudioBuffer::new(0, 128, 44_100.0).unwrap_err().kind, crate::error::Kind::NotSupported);
        assert_eq!(AudioBuffer::new(33, 128, 44_100.0).unwrap_err().kind, crate::error::Kind::NotSupported);
        assert_eq!(AudioBuffer::new(1, 0, 44_100.0).unwrap_err().kind, crate::error::Kind::NotSupported);
        for rate in [0.0, -44_100.0, 2999.0, 768_001.0, f32::NAN, f32::INFINITY] {
            assert_eq!(AudioBuffer::new(1, 16, rate).unwrap_err().kind, crate::error::Kind::NotSupported);
        }
        assert!(AudioBuffer::new(2, 1 << 20, 44_100.0).is_ok());
        assert_eq!(
            AudioBuffer::new(1, MAX_BUFFER_BYTES / 4 + 1, 44_100.0).unwrap_err().kind,
            crate::error::Kind::NotSupported
        );
    }

    #[test]
    fn samples_are_read_and_written() {
        let buffer = AudioBuffer::new(2, 8, 8_000.0).unwrap();
        assert_eq!(buffer.channels(), 2);
        assert_eq!(buffer.length(), 8);
        assert_eq!(buffer.duration(), 0.001);
        buffer.set_sample(1, 3, 0.25);
        assert_eq!(buffer.sample(1, 3), 0.25);
        assert_eq!(buffer.sample(0, 3), 0.0);
        let bytes = buffer.channel_bytes(0).unwrap();
        set_sample_at(&mut bytes.borrow_mut(), 7, -0.5);
        assert_eq!(buffer.sample(0, 7), -0.5);
    }

    #[test]
    fn channels_are_copied_in_parts() {
        let buffer = AudioBuffer::new(1, 4, 44_100.0).unwrap();
        buffer.copy_to_channel(&[1.0, 2.0, 3.0, 4.0, 5.0], 0, 1).unwrap();
        assert_eq!(buffer.sample(0, 0), 0.0);
        assert_eq!(buffer.sample(0, 3), 3.0);
        let mut out = [9.0; 4];
        buffer.copy_from_channel(&mut out, 0, 2).unwrap();
        assert_eq!(out, [2.0, 3.0, 9.0, 9.0]);
        assert_eq!(buffer.copy_to_channel(&[0.0], 1, 0).unwrap_err().kind, crate::error::Kind::IndexSize);
        assert_eq!(buffer.copy_from_channel(&mut out, 1, 0).unwrap_err().kind, crate::error::Kind::IndexSize);
    }
}
