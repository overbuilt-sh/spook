//! Samples that scripts gave to a node.

use crate::error::{Fault, Result};
use std::sync::Arc;

/// The most channels that anything can have.
pub const MOST_CHANNELS: usize = 32;
/// The rates that contexts and buffers can have.
pub const RATES: std::ops::RangeInclusive<f32> = 3_000.0..=768_000.0;
/// The most samples that all channels of a buffer can have together.
pub const MOST_SAMPLES: usize = 1 << 28;

/// The samples of an `AudioBuffer` as they were when a node acquired them.
#[derive(Clone, Debug)]
pub struct Sound {
    /// All have the same length.
    pub channels: Vec<Arc<[f32]>>,
    pub rate: f32,
}

impl Sound {
    /// The number of samples in each channel.
    pub fn frames(&self) -> usize {
        self.channels.first().map_or(0, |channel| channel.len())
    }
}

/// Fails if there cannot be a buffer like this:
/// <https://webaudio.github.io/web-audio-api/#dom-baseaudiocontext-createbuffer>
pub fn check_buffer(channels: usize, frames: usize, rate: f32) -> Result<()> {
    if !(1..=MOST_CHANNELS).contains(&channels) {
        return Err(Fault::not_supported("The number of channels is not supported"));
    }
    if !RATES.contains(&rate) {
        return Err(Fault::not_supported("The sample rate is not supported"));
    }
    if frames == 0 {
        return Err(Fault::not_supported("The buffer would be empty"));
    }
    if frames.checked_mul(channels).is_none_or(|samples| samples > MOST_SAMPLES) {
        return Err(Fault::not_supported("The buffer would be too long"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffers_have_limits() {
        assert!(check_buffer(1, 1, 3000.0).is_ok() && check_buffer(32, 48_000, 768_000.0).is_ok());
        for (channels, frames, rate) in [
            (0, 1, 48_000.0),
            (33, 1, 48_000.0),
            (1, 0, 48_000.0),
            (1, 1, 2999.0),
            (1, 1, f32::NAN),
            (32, MOST_SAMPLES / 32 + 1, 48_000.0),
            (2, usize::MAX, 48_000.0),
        ] {
            assert!(check_buffer(channels, frames, rate).is_err(), "{channels} {frames} {rate}");
        }
    }
}
