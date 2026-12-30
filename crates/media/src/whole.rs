//! Decodes all sound of a file at once, for scripts that work with the samples.

use crate::codec::{Sounds, sounds};
use crate::reader::Reader;
use crate::resample::{Moment, Resampler};
use crate::webm::Event;
use crate::{Broken, Coded, Nanos, SECOND, Track, Use, wav};
use std::sync::Arc;

/// How many bytes are read before the frames in them are decoded.
const PART: usize = 1 << 16;
/// How far times can be from the sound so far without being a gap. Files round
/// them.
const TOLERANCE: Nanos = SECOND / 20;
const LONG: Broken = Broken("the sound is too long");

/// The first track with sound.
struct Voice {
    track: Arc<Track>,
    decoder: Box<dyn Sounds>,
    rate: u32,
    /// In the order of the decoder.
    channels: Vec<Vec<f32>>,
}

impl Voice {
    fn new(track: &Arc<Track>) -> Result<Self, Broken> {
        let decoder = sounds(track)?;
        let (rate, count) = decoder.shape();
        if rate == 0 || count == 0 {
            return Err(Broken("the sound has no channels"));
        }
        Ok(Self { track: track.clone(), decoder, rate, channels: vec![Vec::new(); count] })
    }

    fn decode(&mut self, frame: &Coded, most: usize) -> Result<(), Broken> {
        let count = |length: Nanos| {
            (length.max(0) as f64 * f64::from(self.rate) / SECOND as f64).round() as usize
        };
        let mut sound = Vec::new();
        self.decoder.decode(&frame.data, &mut sound)?;
        if self.decoder.shape() != (self.rate, self.channels.len()) {
            return Err(Broken("the sound changes its shape"));
        }
        let channels = self.channels.len();
        let end = (sound.len() / channels).saturating_sub(count(frame.discard));
        let known = self.channels[0].len();
        let start = frame.time.saturating_sub(self.track.delay);
        let until = (known as f64 / f64::from(self.rate) * SECOND as f64) as Nanos;
        let (mut gap, mut early) = (0, 0);
        if start - until > TOLERANCE {
            gap = count(start).saturating_sub(known);
        } else if start < 0 && (known == 0 || until - start > TOLERANCE) {
            // This is only there for the decoder.
            early = count(-start).saturating_add(known).min(end);
        }
        let length = known.saturating_add(gap).saturating_add(end - early);
        if length.saturating_mul(channels) > most {
            return Err(LONG);
        }
        for (channel, samples) in self.channels.iter_mut().enumerate() {
            samples.resize(known + gap, 0.0);
            samples.extend(sound.iter().skip(channel).step_by(channels).take(end).skip(early));
        }
        Ok(())
    }

    /// Brings the sound to another rate, two channels at a time.
    fn finish(mut self, rate: f64, most: usize) -> Result<Vec<Vec<f32>>, Broken> {
        let step = f64::from(self.rate) / rate;
        let length = self.channels[0].len();
        if length == 0 {
            return Err(Broken("there is no sound"));
        }
        if length as f64 / step * self.channels.len() as f64 > most as f64 {
            return Err(LONG);
        }
        if step != 1.0 {
            for pair in self.channels.chunks_mut(2) {
                let mut resampler = Resampler::new(step);
                let mut made: Vec<Moment> = Vec::with_capacity((length as f64 / step) as usize + 1);
                let mut at = 0;
                // Short parts need no second copy of everything.
                while at < length {
                    let end = length.min(at + PART);
                    let left = pair[0][at..end].iter();
                    let sound: Vec<Moment> = match pair.get(1) {
                        Some(right) => left.zip(&right[at..end]).map(|(l, r)| [*l, *r]).collect(),
                        None => left.map(|sample| [*sample, 0.0]).collect(),
                    };
                    resampler.push(&sound, &mut made);
                    at = end;
                }
                resampler.finish(&mut made);
                for (side, samples) in pair.iter_mut().enumerate() {
                    *samples = made.iter().map(|moment| moment[side]).collect();
                }
            }
        }
        // Decoders have the speakers in another order than files and scripts.
        let order = wav::order(self.channels.len());
        let mut sorted: Vec<_> = self.channels.into_iter().enumerate().collect();
        sorted.sort_by_key(|(channel, _)| order.get(*channel).copied().unwrap_or(*channel));
        Ok(sorted.into_iter().map(|(_, samples)| samples).collect())
    }
}

/// The samples of each channel of the first sound in a file, with `rate` of them
/// a second. Fails if all channels together would have more than `most`. The
/// speakers come in the order left, right, centre, low, and then those behind.
pub fn decode_whole(bytes: &[u8], rate: f64, most: usize) -> Result<Vec<Vec<f32>>, Broken> {
    let mut reader = Reader::for_file(Some(bytes.len() as u64));
    let mut voice: Option<Voice> = None;
    let mut events = Vec::new();
    // Nothing more comes after the last part.
    let parts = bytes.chunks(PART).map(Some).chain([None]);
    for part in parts {
        match part {
            Some(part) => reader.push(part, &mut |event| events.push(event))?,
            None => reader.finish(&mut |event| events.push(event)),
        }
        for event in events.drain(..) {
            match event {
                Event::Start(start) if voice.is_none() => {
                    let is_sound = |track: &&Arc<Track>| matches!(track.kind, Use::Sound { .. });
                    voice = start.tracks.iter().find(is_sound).map(Voice::new).transpose()?;
                }
                Event::Frame(frame) => {
                    if let Some(voice) = &mut voice
                        && frame.track.number == voice.track.number
                    {
                        voice.decode(&frame, most)?;
                    }
                }
                _ => {}
            }
        }
    }
    voice.ok_or(Broken("there is no sound"))?.finish(rate, most)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOST: usize = 1 << 24;

    /// A WAV file with floats.
    fn wav(rate: u32, channels: u16, samples: &[f32]) -> Vec<u8> {
        let size = samples.len() as u32 * 4;
        let mut file = [&b"RIFF"[..], &(size + 36).to_le_bytes(), b"WAVEfmt ", &16u32.to_le_bytes()].concat();
        file.extend([3, channels].iter().flat_map(|value| value.to_le_bytes()));
        file.extend([rate, rate * u32::from(channels) * 4].iter().flat_map(|value| value.to_le_bytes()));
        file.extend([channels * 4, 32].iter().flat_map(|value| value.to_le_bytes()));
        file.extend([&b"data"[..], &size.to_le_bytes()].concat());
        file.extend(samples.iter().flat_map(|sample| sample.to_le_bytes()));
        file
    }

    #[test]
    fn samples_come_back_as_they_were() {
        let samples: Vec<f32> = (0..60_000).map(|index| index as f32 / 60_000.0 - 0.5).collect();
        let found = decode_whole(&wav(8000, 6, &samples), 8000.0, MOST).unwrap();
        assert_eq!(found.len(), 6);
        for (channel, found) in found.iter().enumerate() {
            assert!(found.iter().eq(samples.iter().skip(channel).step_by(6)), "{channel}");
        }
        assert!(decode_whole(&wav(8000, 6, &samples), 8000.0, 59_999).is_err());
    }

    #[test]
    fn other_rates_keep_the_length_in_seconds() {
        let samples = vec![0.5; 3000];
        for (rate, length) in [(16_000.0, 2000), (4000.0, 500), (8000.0, 1000)] {
            let found = decode_whole(&wav(8000, 3, &samples), rate, MOST).unwrap();
            for channel in &found {
                assert_eq!(channel.len(), length);
                assert!((channel[length / 2] - 0.5).abs() < 1e-3);
            }
        }
        // This would only be too long afterwards.
        assert!(decode_whole(&wav(8000, 3, &samples), 768_000.0, 100_000).is_err());
    }

    #[test]
    fn all_kinds_of_files_beep_after_a_second() {
        let files: [(&str, &[u8]); 7] = [
            ("opus.ogg", crate::ogg::tests::OPUS),
            ("vorbis.ogg", crate::ogg::tests::VORBIS),
            ("steady.mp3", include_bytes!("../tests/beep-steady.mp3")),
            ("in.mp4", include_bytes!("../tests/beep-mp3.mp4")),
            ("opus.webm", include_bytes!("../tests/flash-vp9-opus.webm")),
            ("vorbis.webm", include_bytes!("../tests/flash-vp8-vorbis.webm")),
            ("opus.mp4", include_bytes!("../tests/flash-av1-opus.mp4")),
        ];
        for (name, bytes) in files {
            let found = decode_whole(bytes, 48_000.0, MOST).unwrap();
            let length = found[0].len();
            assert!(length.abs_diff(96_000) < 4000, "{name} has {length}");
            let first = found[0].iter().position(|sample| sample.abs() > 0.25);
            assert!(first.is_some_and(|first| first.abs_diff(48_000) < 3000), "{name} at {first:?}");
        }
    }

    #[test]
    fn what_is_no_sound_fails() {
        for bytes in [&b""[..], b"fLaC", b"RIFF", &[0; 100]] {
            assert!(decode_whole(bytes, 48_000.0, MOST).is_err());
        }
        assert!(decode_whole(&wav(8000, 1, &[]), 8000.0, MOST).is_err());
    }
}
