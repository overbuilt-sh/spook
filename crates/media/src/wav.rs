//! Reads and decodes WAV files: what a computer hands to its sound card, with a
//! short start. <https://learn.microsoft.com/en-us/windows/win32/medfound/tutorial--decoding-audio>
//! has that start, and <https://www.itu.int/rec/R-REC-BS.2088> that of long files.

use crate::codec::{MAX_CHANNELS, RATES, Sounds};
use crate::reader::{Format, Go};
use crate::webm::{Event, Start};
use crate::{Broken, Codec, Coded, Nanos, SECOND, Track, Use};
use std::sync::Arc;

/// The longest that the part about the format can be. Nothing in it is, besides
/// what nobody needs.
const MAX_FORMAT: u64 = 4096;
/// How many frames a second has. They only exist here, not in the file.
const FRAMES: u32 = 20;

/// How samples are written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Whole,
    Float,
    /// Eight bits that say more about what is quiet.
    A,
    Mu,
}

/// What a sample is, and how many bytes it has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Shape {
    kind: Kind,
    bytes: usize,
}

impl Shape {
    /// By the number of the format, as in files.
    fn new(format: u16, bytes: usize) -> Option<Self> {
        let kind = match (format, bytes) {
            (1, 1..=4) => Kind::Whole,
            (3, 4 | 8) => Kind::Float,
            (6, 1) => Kind::A,
            (7, 1) => Kind::Mu,
            _ => return None,
        };
        Some(Self { kind, bytes })
    }

    fn read(self, sample: &[u8]) -> f32 {
        match (self.kind, sample) {
            (Kind::Whole, [value]) => (f32::from(*value) - 128.0) / 128.0,
            (Kind::Whole, _) => {
                // The highest bits count, however many there are.
                let value = sample.iter().rev().fold(0, |value, byte| value << 8 | u32::from(*byte));
                (value << (32 - 8 * sample.len())) as i32 as f32 / 2_147_483_648.0
            }
            (Kind::Float, [a, b, c, d]) => finite(f32::from_le_bytes([*a, *b, *c, *d])),
            (Kind::Float, _) => sample.first_chunk().map_or(0.0, |all| finite(f64::from_le_bytes(*all) as f32)),
            (Kind::A, _) => a_law(sample[0]),
            (Kind::Mu, _) => mu_law(sample[0]),
        }
    }
}

/// Numbers that are none would stay in everything that is made from them.
fn finite(value: f32) -> f32 {
    if value.is_finite() { value.clamp(-8.0, 8.0) } else { 0.0 }
}

/// <https://www.itu.int/rec/T-REC-G.711>
fn a_law(byte: u8) -> f32 {
    let byte = byte ^ 0x55;
    let (part, low) = (byte >> 4 & 7, i32::from(byte & 15) << 4);
    let value = if part == 0 { low + 8 } else { (low + 0x108) << (part - 1) };
    (if byte & 0x80 != 0 { value } else { -value }) as f32 / 32_768.0
}

/// <https://www.itu.int/rec/T-REC-G.711>
fn mu_law(byte: u8) -> f32 {
    let byte = !byte;
    let value = (((i32::from(byte & 15) << 3) + 0x84) << (byte >> 4 & 7)) - 0x84;
    (if byte & 0x80 != 0 { -value } else { value }) as f32 / 32_768.0
}

/// Puts speakers in the order that Vorbis has them in, from that of WAV and FLAC.
pub fn reorder(sound: &mut [f32], channels: usize) {
    let order: &[usize] = match channels {
        3 => &[0, 2, 1],
        5 => &[0, 2, 1, 3, 4],
        6 => &[0, 2, 1, 4, 5, 3],
        7 => &[0, 2, 1, 5, 6, 4, 3],
        8 => &[0, 2, 1, 6, 7, 4, 5, 3],
        _ => return,
    };
    let mut old = [0.0; MAX_CHANNELS];
    for moment in sound.chunks_exact_mut(channels) {
        old[..channels].copy_from_slice(moment);
        moment.iter_mut().zip(order).for_each(|(value, from)| *value = old[*from]);
    }
}

pub struct Decoder {
    shape: Shape,
    rate: u32,
    channels: usize,
}

impl Decoder {
    pub fn new(private: &[u8], kind: &Use) -> Result<Self, Broken> {
        let shape = match *private {
            [format, bytes] => Shape::new(format.into(), bytes.into()),
            _ => None,
        };
        match (shape, *kind) {
            (Some(shape), Use::Sound { rate, channels })
                if RATES.contains(&rate) && (1..=MAX_CHANNELS as u32).contains(&channels) =>
            {
                Ok(Self { shape, rate, channels: channels as usize })
            }
            _ => Err(Broken("nobody knows this kind of WAV")),
        }
    }
}

impl Sounds for Decoder {
    fn shape(&self) -> (u32, usize) {
        (self.rate, self.channels)
    }

    fn decode(&mut self, data: &[u8], out: &mut Vec<f32>) -> Result<(), Broken> {
        let start = out.len();
        out.extend(data.chunks_exact(self.shape.bytes).map(|sample| self.shape.read(sample)));
        out.truncate(start + (out.len() - start) / self.channels * self.channels);
        reorder(&mut out[start..], self.channels);
        Ok(())
    }
}

#[derive(Default)]
pub struct Reader {
    waiting: Vec<u8>,
    /// Where the next byte to read is.
    place: u64,
    skip: u64,
    /// How long the file is.
    length: Option<u64>,
    has_begun: bool,
    /// How much sound there is, if the file is too long to say it in the usual way.
    long: Option<u64>,
    track: Arc<Track>,
    rate: u32,
    /// How many bytes all speakers take for one moment.
    moment: u64,
    /// Where the sound begins and ends.
    sound: Option<[u64; 2]>,
}

impl Reader {
    pub fn new(length: Option<u64>) -> Self {
        Self { length, ..Self::default() }
    }

    /// How many bytes a frame has.
    fn frame(&self) -> u64 {
        u64::from((self.rate / FRAMES).max(1)) * self.moment
    }

    fn time(&self, place: u64) -> Nanos {
        let start = self.sound.map_or(0, |[start, _]| start);
        let moments = u128::from(place.saturating_sub(start) / self.moment.max(1));
        let time = moments * SECOND as u128 / u128::from(self.rate.max(1));
        i64::try_from(time).unwrap_or(i64::MAX).min(i64::MAX / 4)
    }

    fn read_format(&mut self, bytes: &[u8]) -> Result<(), Broken> {
        const WRONG: Broken = Broken("nobody knows this kind of WAV");
        let short = |from: usize| Some(u16::from_le_bytes(*bytes.get(from..)?.first_chunk()?));
        let start = short(0).zip(short(2)).zip(short(12)).ok_or(WRONG)?;
        let ((mut format, channels), moment) = start;
        self.rate = bytes.get(4..).and_then(|rest| rest.first_chunk()).map_or(0, |all| u32::from_le_bytes(*all));
        if format == 0xFFFE {
            // The number follows later, as the start of a longer one.
            format = short(24).ok_or(WRONG)?;
        }
        let bytes = moment.checked_div(channels).filter(|bytes| bytes * channels == moment).ok_or(WRONG)?;
        let shape = Shape::new(format, bytes.into()).ok_or(WRONG)?;
        self.moment = moment.into();
        self.track = Track {
            number: 1,
            codec: Codec::Wav,
            kind: Use::Sound { rate: self.rate, channels: channels.into() },
            private: [format as u8, shape.bytes as u8].into(),
            ..Track::default()
        }
        .into();
        Ok(())
    }

    /// Reads one thing from what is there. Returns how long that was, or `None` if
    /// not all of it is there.
    fn read_one(&mut self, bytes: &[u8], is_end: bool, tell: &mut dyn FnMut(Event)) -> Result<Option<usize>, Broken> {
        if let Some([_, end]) = self.sound {
            let left = usize::try_from(end - self.place).unwrap_or(usize::MAX);
            if left == 0 {
                // What follows is not to be heard.
                return Ok(Some(bytes.len()));
            }
            let whole = left.min(self.frame() as usize);
            let size = if is_end { whole.min(bytes.len()) } else { whole };
            let size = size - size % self.moment as usize;
            let Some(data) = bytes.get(..size) else { return Ok(None) };
            if size == 0 {
                return Ok(Some(left.min(bytes.len())));
            }
            let time = self.time(self.place);
            tell(Event::Frame(Coded {
                track: self.track.clone(),
                time,
                order: time,
                duration: self.time(self.place + size as u64) - time,
                is_key: true,
                discard: 0,
                run: 0,
                data: data.into(),
            }));
            return Ok(Some(size));
        }
        if !self.has_begun {
            let Some(start) = bytes.first_chunk::<12>() else { return Ok(None) };
            if ![&b"RIFF"[..], b"RF64", b"BW64"].contains(&&start[..4]) || start[8..] != *b"WAVE" {
                return Err(Broken("it is no WAV"));
            }
            self.has_begun = true;
            return Ok(Some(12));
        }
        let Some([a, b, c, d, sizes @ ..]) = bytes.first_chunk::<8>() else { return Ok(None) };
        let size = u64::from(u32::from_le_bytes(*sizes));
        let content = || {
            if size > MAX_FORMAT {
                return Err(Broken("a part of the WAV is too long"));
            }
            Ok(bytes.get(8..8 + size as usize))
        };
        match &[*a, *b, *c, *d] {
            b"fmt " => {
                let Some(content) = content()? else { return Ok(None) };
                self.read_format(content)?;
            }
            b"ds64" => {
                let Some(content) = content()? else { return Ok(None) };
                self.long = content.get(8..).and_then(|rest| rest.first_chunk()).map(|all| u64::from_le_bytes(*all));
            }
            b"data" => {
                if self.moment == 0 {
                    return Err(Broken("the WAV does not say what its sound is"));
                }
                let start = self.place + 8;
                // While it is recorded, nobody knows how long it gets.
                let size = match size {
                    0xFFFF_FFFF => self.long.unwrap_or(u64::MAX),
                    0 => u64::MAX,
                    size => size,
                };
                let is_known = size != u64::MAX || self.length.is_some();
                let end = start.saturating_add(size).min(self.length.unwrap_or(u64::MAX)).max(start);
                self.sound = Some([start, end]);
                let duration = is_known.then(|| self.time(end));
                tell(Event::Start(Start { duration, tracks: vec![self.track.clone()] }));
                return Ok(Some(8));
            }
            _ => {
                self.skip = 8 + size + size % 2;
                return Ok(Some(0));
            }
        }
        Ok(Some(8 + (size + size % 2) as usize))
    }

    fn read_on(&mut self, bytes: &[u8], is_end: bool, tell: &mut dyn FnMut(Event)) -> Result<usize, Broken> {
        let mut read = 0;
        while read < bytes.len() {
            let Some(size) = self.read_one(&bytes[read..], is_end, tell)? else { break };
            // Some files leave out the last byte.
            self.skip += size as u64;
            let passed = self.skip.min((bytes.len() - read) as u64);
            self.skip -= passed;
            self.place += passed;
            read += passed as usize;
        }
        Ok(read)
    }
}

impl Format for Reader {
    fn push(&mut self, bytes: &[u8], tell: &mut dyn FnMut(Event)) -> Result<(), Broken> {
        let passed = if self.waiting.is_empty() { self.skip.min(bytes.len() as u64) } else { 0 };
        (self.skip, self.place) = (self.skip - passed, self.place + passed);
        self.waiting.extend_from_slice(&bytes[passed as usize..]);
        let mut waiting = std::mem::take(&mut self.waiting);
        let read = self.read_on(&waiting, false, tell)?;
        waiting.drain(..read);
        self.waiting = waiting;
        Ok(())
    }

    fn finish(&mut self, tell: &mut dyn FnMut(Event)) {
        let waiting = std::mem::take(&mut self.waiting);
        if self.sound.is_some() {
            _ = self.read_on(&waiting, true, tell);
        }
        self.skip = 0;
    }

    fn is_inside(&self) -> bool {
        !self.waiting.is_empty() || self.skip > 0
    }

    fn next_place(&self) -> u64 {
        self.place.saturating_add(self.skip).saturating_add(self.waiting.len() as u64)
    }

    fn pass(&mut self) {
        self.place = self.place.saturating_add(std::mem::take(&mut self.skip));
    }

    fn find(&mut self, time: Nanos) -> Option<Go> {
        let [start, end] = self.sound?;
        let moments = time.max(0) as u128 * u128::from(self.rate) / SECOND as u128;
        let frame = moments / u128::from((self.rate / FRAMES).max(1));
        // Times are rounded, so the one before is there as well.
        let far = u64::try_from(frame.saturating_sub(1) * u128::from(self.frame())).unwrap_or(u64::MAX);
        self.waiting.clear();
        (self.skip, self.place) = (0, start.saturating_add(far).min(end));
        Some(Go::Place(self.place))
    }

    fn restart(&mut self) -> u64 {
        self.waiting.clear();
        (self.skip, self.place) = (0, self.sound.map_or(0, |[start, _]| start));
        self.has_begun &= self.sound.is_some();
        self.place
    }

    fn begins(&self, _: u64) -> Option<Nanos> {
        Some(0)
    }

    fn is_over(&self, _: u64) -> bool {
        self.sound.is_some_and(|[_, end]| self.place >= end)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A file of so many bytes for a sample.
    pub fn file(format: u16, bytes: u16, channels: u16, rate: u32, sound: &[u8]) -> Vec<u8> {
        let moment = bytes * channels;
        let mut out = b"RIFF\0\0\0\0WAVELIST\x03\0\0\0abc\0fmt \x10\0\0\0".to_vec();
        out.extend(format.to_le_bytes());
        out.extend(channels.to_le_bytes());
        out.extend(rate.to_le_bytes());
        out.extend((rate * u32::from(moment)).to_le_bytes());
        out.extend(moment.to_le_bytes());
        out.extend((bytes * 8).to_le_bytes());
        out.extend(b"data");
        out.extend((sound.len() as u32).to_le_bytes());
        [out, sound.to_vec(), b"LIST\x02\0\0\0ab".to_vec()].concat()
    }

    /// Two seconds that beep from the first one on, for 200 ms.
    pub fn beep() -> Vec<u8> {
        let wave = |at: i32| f64::sin(f64::from(at) / 8000.0 * 440.0 * std::f64::consts::TAU) * 16_000.0;
        let sample = |at: i32| if (8000..9600).contains(&at) { wave(at) as i16 } else { 0 };
        let sound: Vec<u8> = (0..16_000).flat_map(|at| sample(at).to_le_bytes()).collect();
        file(1, 2, 1, 8000, &sound)
    }

    fn read(reader: &mut Reader, bytes: &[u8], piece: usize) -> (Vec<Coded>, Option<Start>) {
        let (mut frames, mut start) = (Vec::new(), None);
        let mut tell = |event| match event {
            Event::Frame(frame) => frames.push(frame),
            Event::Start(new) => start = Some(new),
            _ => {}
        };
        bytes.chunks(piece).for_each(|part| reader.push(part, &mut tell).unwrap());
        reader.finish(&mut tell);
        (frames, start)
    }

    #[test]
    fn frames_are_the_same_however_they_come() {
        let bytes = beep();
        let (all, start) = read(&mut Reader::new(None), &bytes, usize::MAX);
        assert_eq!((all.len(), start.unwrap().duration), (40, Some(2 * SECOND)));
        assert_eq!(all[39].time + all[39].duration, 2 * SECOND);
        for piece in [1, 7, 1000] {
            assert_eq!(read(&mut Reader::new(None), &bytes, piece).0, all);
        }
        for time in [0, 1, SECOND, 1_999_999_999, 5 * SECOND] {
            let mut reader = Reader::new(None);
            reader.push(&bytes[..100], &mut |_| ()).unwrap();
            let Some(Go::Place(place)) = reader.find(time) else { panic!("it does not know") };
            let (found, _) = read(&mut reader, &bytes[place as usize..], 1000);
            assert!(found.is_empty() == (time > 2 * SECOND + SECOND / 20), "{time}");
            assert_eq!(found, all[40 - found.len()..]);
            assert!(found.first().is_none_or(|first| first.time <= time));
        }
        // One that ends early, and one that nobody finished.
        let (some, start) = read(&mut Reader::new(Some(9000)), &bytes[..9000], 1000);
        let end = some.last().map(|frame| frame.time + frame.duration);
        assert!(start.unwrap().duration == end && end > Some(SECOND / 2) && end < Some(SECOND));
        let mut open = bytes.clone();
        let at = open.windows(4).position(|name| name == b"data").unwrap();
        open[at + 4..at + 8].fill(0);
        let (some, start) = read(&mut Reader::new(None), &open, 1000);
        assert!(start.unwrap().duration.is_none() && some.len() > 39);
    }

    #[test]
    fn samples_are_right_in_all_formats() {
        let cases: [(u16, u16, &[u8], &[f32]); 8] = [
            (1, 1, &[0, 128, 192], &[-1.0, 0.0, 0.5]),
            (1, 2, &[0, 0x80, 0, 0x40], &[-1.0, 0.5]),
            (1, 3, &[0, 0, 0x80, 0, 0, 0x40], &[-1.0, 0.5]),
            (1, 4, &[0, 0, 0, 0x80, 0, 0, 0, 0x40], &[-1.0, 0.5]),
            (3, 4, &[0, 0, 0, 0x3F, 0, 0, 0xC0, 0x7F], &[0.5, 0.0]),
            (3, 8, &[0, 0, 0, 0, 0, 0, 0xE0, 0x3F], &[0.5]),
            (6, 1, &[0xD5, 0x55, 0xAA, 0x2A], &[8.0 / 32_768.0, -8.0 / 32_768.0, 32_256.0 / 32_768.0, -32_256.0 / 32_768.0]),
            (7, 1, &[0xFF, 0x7F, 0x80, 0x00], &[0.0, 0.0, 32_124.0 / 32_768.0, -32_124.0 / 32_768.0]),
        ];
        for (format, bytes, sound, wanted) in cases {
            let (frames, _) = read(&mut Reader::new(None), &file(format, bytes, 1, 8000, sound), 9);
            let track = &frames[0].track;
            let mut out = Vec::new();
            let mut decoder = Decoder::new(&track.private, &track.kind).unwrap();
            decoder.decode(&frames[0].data, &mut out).unwrap();
            assert_eq!(out, wanted, "{format} with {bytes}");
        }
        let mut six = [0.0, 1.0, 2.0, 3.0, 4.0, 5.0];
        reorder(&mut six, 6);
        assert_eq!(six, [0.0, 2.0, 1.0, 4.0, 5.0, 3.0]);
    }

    #[test]
    fn broken_files_are_refused() {
        let bytes = beep();
        let mut state = 7u32;
        for _ in 0..3000 {
            let mut broken = bytes[..400].to_vec();
            for _ in 0..4 {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                broken[(state >> 8) as usize % 60] = (state >> 24) as u8;
            }
            let mut reader = Reader::new(None);
            _ = reader.push(&broken, &mut |_| ());
            reader.find(Nanos::MAX);
            reader.finish(&mut |_| ());
        }
        assert!(Reader::new(None).push(&file(2, 2, 1, 8000, &[0; 9]), &mut |_| ()).is_err());
        assert!(Reader::new(None).push(&file(1, 0, 1, 8000, &[0; 9]), &mut |_| ()).is_err());
    }
}
