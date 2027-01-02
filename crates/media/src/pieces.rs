//! Decoders for what scripts take out of files themselves, and give piece by piece.

use crate::codec::{RATES, pictures, sounds};
use crate::{Broken, Codec, Look, MAX_CHANNELS, Pictures, Sounds, Track, Use, wav};
use std::sync::Arc;

/// How numbers are written in sound that is not made smaller, or not by much.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plain {
    U8,
    S16,
    S24,
    S32,
    F32,
    ALaw,
    MuLaw,
}

/// The decoder for pictures. What `private` has to be is up to the codec, as in
/// [`Track::private`].
pub fn pictures_of(codec: Codec, private: &[u8]) -> Result<Box<dyn Pictures>, Broken> {
    let kind = Use::Pictures(Look::default());
    pictures(&Track { codec, kind, private: private.into(), ..Track::default() })
}

/// The decoder for sound that is made smaller.
pub fn sounds_of(codec: Codec, rate: u32, channels: u32, private: &[u8]) -> Result<Box<dyn Sounds>, Broken> {
    let kind = Use::Sound { rate, channels };
    sounds(&Track { codec, kind, private: private.into(), ..Track::default() })
}

/// Reads sound that is not made smaller. Speakers stay in the order that they have.
pub fn plain_sounds(plain: Plain, rate: u32, channels: u32) -> Result<Box<dyn Sounds>, Broken> {
    let count = usize::try_from(channels).unwrap_or(usize::MAX);
    if !RATES.contains(&rate) || !(1..=MAX_CHANNELS).contains(&count) {
        return Err(Broken("there is no such sound"));
    }
    let (format, bytes) = match plain {
        Plain::U8 => (1, 1),
        Plain::S16 => (1, 2),
        Plain::S24 => (1, 3),
        Plain::S32 => (1, 4),
        Plain::F32 => (3, 4),
        Plain::ALaw => (6, 1),
        Plain::MuLaw => (7, 1),
    };
    Ok(Box::new(wav::Decoder::in_order(format, bytes, rate, count)?))
}

/// How many moments at the start of Opus are only there for the decoder:
/// <https://www.rfc-editor.org/rfc/rfc7845#section-5.1>
pub fn opus_delay(head: &[u8]) -> usize {
    match head {
        [b'O', b'p', b'u', b's', b'H', b'e', b'a', b'd', _, _, low, high, ..] => {
            u16::from_le_bytes([*low, *high]).into()
        }
        _ => 0,
    }
}

/// The parts of H.264 in a stream, which begin with zeros and a one:
/// <https://www.itu.int/rec/T-REC-H.264> (Annex B)
fn units(data: &[u8]) -> Vec<&[u8]> {
    let starts: Vec<usize> =
        (0..data.len().saturating_sub(2)).filter(|at| data[*at..*at + 3] == [0, 0, 1]).collect();
    let ends = starts.iter().skip(1).copied().chain([data.len()]);
    let unit = |(start, end): (&usize, usize)| {
        let unit = &data[start + 3..end];
        // Zeros at the end belong to what comes next.
        &unit[..unit.iter().rposition(|byte| *byte != 0).map_or(0, |last| last + 1)]
    };
    starts.iter().zip(ends).map(unit).filter(|unit| !unit.is_empty()).collect()
}

/// What a file would say about H.264 that describes itself, if it does so here:
/// <https://www.iso.org/standard/83336.html> (`AVCDecoderConfigurationRecord`)
fn described(units: &[&[u8]]) -> Option<Vec<u8>> {
    let of = |kind: u8| units.iter().copied().filter(move |unit| unit[0] & 31 == kind).take(1);
    let (sequence, picture) = (of(7).next()?, of(8).next()?);
    let [_, profile, limits, level, ..] = *sequence else { return None };
    let mut record = vec![1, profile, limits, level, 0xFF, 0xE1];
    for (index, unit) in [sequence, picture].into_iter().enumerate() {
        if index == 1 {
            record.push(1);
        }
        record.extend(u16::try_from(unit.len()).ok()?.to_be_bytes());
        record.extend(unit);
    }
    Some(record)
}

/// Decodes H.264 as streams have it, without a description beside it.
#[derive(Default)]
struct Stream {
    film: Option<(Vec<u8>, Box<dyn Pictures>)>,
}

impl Pictures for Stream {
    fn decode(&mut self, data: &[u8]) -> Result<Vec<Arc<crate::Picture>>, Broken> {
        let units = units(data);
        if let Some(record) = described(&units)
            && self.film.as_ref().is_none_or(|(known, _)| *known != record)
        {
            let decoder = pictures_of(Codec::H264, &record)?;
            self.film = Some((record, decoder));
        }
        let Some((_, film)) = &mut self.film else {
            return Err(Broken("H.264 without a description has to begin with one"));
        };
        let mut all = Vec::with_capacity(data.len() + 8);
        for unit in units {
            let length = u32::try_from(unit.len()).map_err(|_| Broken("a frame is too long"))?;
            all.extend(length.to_be_bytes());
            all.extend(unit);
        }
        film.decode(&all)
    }
}

/// The decoder for H.264 that says in the film itself what it is like.
pub fn h264_stream() -> Box<dyn Pictures> {
    Box::new(Stream::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_sound_keeps_its_order() {
        let mut out = Vec::new();
        let mut decoder = plain_sounds(Plain::S16, 48_000, 6).unwrap();
        let data: Vec<u8> = (0..6).flat_map(|at: i16| (at * 4096).to_le_bytes()).collect();
        decoder.decode(&data, &mut out).unwrap();
        assert_eq!(out, [0.0, 0.125, 0.25, 0.375, 0.5, 0.625]);
        assert_eq!(decoder.shape(), (48_000, 6));
        assert!(decoder.decode(&data[..5], &mut out).is_err());
        assert!(plain_sounds(Plain::U8, 1, 1).is_err() && plain_sounds(Plain::U8, 8000, 9).is_err());
        out.clear();
        plain_sounds(Plain::S24, 8000, 1).unwrap().decode(&[0, 0, 0xC0], &mut out).unwrap();
        assert_eq!(out, [-0.5]);
    }

    #[test]
    fn opus_says_how_long_it_waits() {
        assert_eq!(opus_delay(b"OpusHead\x01\x02\x38\x01\x80\xBB\0\0\0\0\0"), 312);
        assert_eq!(opus_delay(b"Opus"), 0);
    }

    #[test]
    fn streams_of_h264_describe_themselves() {
        let data = [
            &[0, 0, 0, 1, 0x67, 0x42, 0xC0, 0x1E, 9][..],
            &[0, 0, 1, 0x68, 5, 6],
            &[0, 0, 0, 1, 0x65, 1, 0, 2, 0],
        ]
        .concat();
        let units = units(&data);
        assert_eq!(units, [&[0x67, 0x42, 0xC0, 0x1E, 9][..], &[0x68, 5, 6], &[0x65, 1, 0, 2]]);
        let record = described(&units).unwrap();
        assert_eq!(
            record,
            [1, 0x42, 0xC0, 0x1E, 0xFF, 0xE1, 0, 5, 0x67, 0x42, 0xC0, 0x1E, 9, 1, 0, 3, 0x68, 5, 6]
        );
        assert_eq!(described(&units[1..]), None);
        assert!(super::units(&[]).is_empty() && super::units(&[1, 2]).is_empty());
        assert!(h264_stream().decode(&data[9..]).is_err());
    }
}
