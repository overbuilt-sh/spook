//! WAV files with fixed-size samples. Read the first `data` chunk in packets
//! of about 50 ms, so ranges and seeks use the same sample boundaries.
//! <https://learn.microsoft.com/en-us/windows/win32/medfound/tutorial--decoding-audio>
//! and <https://www.itu.int/rec/R-REC-BS.2088> (long files).

use crate::codec::{MAX_CHANNELS, RATES, Sounds};
use crate::reader::{Format, Go};
use crate::webm::{Event, Start};
use crate::{Broken, Codec, Coded, Nanos, SECOND, Track, Use};
use std::sync::Arc;

/// Only the format and extended size headers need to be held in memory.
const MAX_FORMAT: u64 = 4096;
/// Packets per second, rounded to a whole number of samples per packet.
const FRAMES: u32 = 20;
const UNKNOWN: u64 = u32::MAX as u64;
const WRONG: Broken = Broken("unsupported WAV format");

fn field<const N: usize>(bytes: &[u8], at: usize) -> Result<[u8; N], Broken> {
    bytes.get(at..).and_then(|rest| rest.first_chunk()).copied().ok_or(Broken("short WAV header"))
}

/// How samples are written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Whole,
    Float,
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
                // Align the sign bit before converting the little-endian integer.
                let value = sample.iter().rev().fold(0u32, |value, byte| value << 8 | u32::from(*byte));
                (value << (32 - 8 * sample.len())) as i32 as f32 / 2_147_483_648.0
            }
            (Kind::Float, [a, b, c, d]) => finite(f32::from_le_bytes([*a, *b, *c, *d])),
            (Kind::Float, _) => {
                sample.first_chunk().map_or(0.0, |all| finite(f64::from_le_bytes(*all) as f32))
            }
            (Kind::A, _) => a_law(sample[0]),
            (Kind::Mu, _) => mu_law(sample[0]),
        }
    }
}

/// Keep NaNs and infinities out of the resampler and the shared mixer.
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

/// The mixer uses Vorbis channel order. Accept the standard WAV layouts with
/// rear or side surrounds, or a zero mask for the default order.
fn known_layout(channels: u16, mask: u32) -> bool {
    matches!(
        (channels, mask),
        (_, 0)
            | (1, 0x4)
            | (2, 0x3)
            | (3, 0x7)
            | (4, 0x33 | 0x603)
            | (5, 0x37 | 0x607)
            | (6, 0x3F | 0x60F)
            | (7, 0x70F)
            | (8, 0x63F)
    )
}

/// Where each channel in the order of Vorbis is in that of WAV files. Empty if
/// both are the same.
pub(crate) fn order(channels: usize) -> &'static [usize] {
    match channels {
        3 => &[0, 2, 1],
        5 => &[0, 2, 1, 3, 4],
        6 => &[0, 2, 1, 4, 5, 3],
        7 => &[0, 2, 1, 5, 6, 4, 3],
        8 => &[0, 2, 1, 6, 7, 4, 5, 3],
        _ => &[],
    }
}

fn reorder(sound: &mut [f32], channels: usize) {
    let order = order(channels);
    if order.is_empty() {
        return;
    }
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
    /// Whether the speakers are in the order of these files.
    is_mixed: bool,
}

impl Decoder {
    /// Check the `fmt ` chunk before using it to size packets or report a track.
    pub fn new(bytes: &[u8]) -> Result<Self, Broken> {
        let short = |at| field(bytes, at).map(u16::from_le_bytes);
        let word = |at| field(bytes, at).map(u32::from_le_bytes);
        let (mut format, channels, rate, bits) = (short(0)?, short(2)?, word(4)?, short(14)?);
        if !RATES.contains(&rate) || !(1..=MAX_CHANNELS as u16).contains(&channels) || !bits.is_multiple_of(8)
        {
            return Err(WRONG);
        }
        if format == 0xFFFE {
            // WAVEFORMATEXTENSIBLE: only the standard subtype GUID embeds a
            // format tag. PCM valid bits are left-aligned in the container.
            let extra = usize::from(short(16)?);
            let valid = short(18)?;
            format = short(24)?;
            if extra < 22
                || 18 + extra > bytes.len()
                || field::<14>(bytes, 26)? != *b"\0\0\0\0\x10\0\x80\0\0\xAA\0\x38\x9B\x71"
                || valid > bits
                || (format != 1 && valid != 0 && valid != bits)
                || !known_layout(channels, word(20)?)
            {
                return Err(WRONG);
            }
        }
        let shape = Shape::new(format, usize::from(bits / 8)).ok_or(WRONG)?;
        let block = bits / 8 * channels;
        if short(12)? != block || word(8)? != rate * u32::from(block) {
            return Err(WRONG);
        }
        Ok(Self { shape, rate, channels: usize::from(channels), is_mixed: true })
    }

    /// One for sound from elsewhere, whose speakers stay as they are.
    pub fn in_order(format: u16, bytes: usize, rate: u32, channels: usize) -> Result<Self, Broken> {
        let shape = Shape::new(format, bytes).ok_or(WRONG)?;
        Ok(Self { shape, rate, channels, is_mixed: false })
    }
}

impl Sounds for Decoder {
    fn shape(&self) -> (u32, usize) {
        (self.rate, self.channels)
    }

    fn decode(&mut self, data: &[u8], out: &mut Vec<f32>) -> Result<(), Broken> {
        if !data.len().is_multiple_of(self.shape.bytes * self.channels) {
            return Err(Broken("incomplete WAV sample"));
        }
        let start = out.len();
        out.extend(data.chunks_exact(self.shape.bytes).map(|sample| self.shape.read(sample)));
        if self.is_mixed {
            reorder(&mut out[start..], self.channels);
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct Reader {
    waiting: Vec<u8>,
    /// Where the next byte to read is.
    place: u64,
    skip: u64,
    /// The earlier of the end of the file and the end of the RIFF container.
    length: Option<u64>,
    /// RF64 and BW64 start with a `ds64` chunk giving the 64-bit sizes.
    needs_sizes: bool,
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

    /// Number of bytes in one packet, bounded by the validated format.
    fn frame(&self) -> u64 {
        u64::from(self.rate / FRAMES) * self.moment
    }

    /// Count from the first sample so rounding errors never accumulate.
    fn time(&self, place: u64) -> Nanos {
        let Some([start, _]) = self.sound else { return 0 };
        let moments = u128::from((place - start) / self.moment);
        let time = moments * SECOND as u128 / u128::from(self.rate);
        time.min((Nanos::MAX / 4) as u128) as Nanos
    }

    fn read_format(&mut self, bytes: &[u8]) -> Result<(), Broken> {
        if self.moment != 0 {
            return Err(Broken("duplicate WAV format"));
        }
        let decoder = Decoder::new(bytes)?;
        self.rate = decoder.rate;
        self.moment = (decoder.channels * decoder.shape.bytes) as u64;
        self.track = Track {
            number: 1,
            codec: Codec::Wav,
            kind: Use::Sound { rate: decoder.rate, channels: decoder.channels as u32 },
            private: bytes.into(),
            ..Track::default()
        }
        .into();
        Ok(())
    }

    fn limit(&mut self, riff_size: u64) -> Result<(), Broken> {
        let length = riff_size.checked_add(8).ok_or(WRONG)?;
        self.length = Some(length.min(self.length.unwrap_or(u64::MAX)));
        Ok(())
    }

    fn start(&mut self, at: u64, size: u64, tell: &mut dyn FnMut(Event)) -> Result<(), Broken> {
        if self.moment == 0 {
            return Err(Broken("missing WAV format"));
        }
        // A streaming encoder can leave both sizes at 0xffffffff. A zero
        // data size, on the other hand, must not turn metadata into samples.
        let size = if size == UNKNOWN { self.long } else { Some(size) };
        let known = size.is_some() || self.length.is_some();
        let left = self.length.unwrap_or(u64::MAX).saturating_sub(at);
        let bytes = size.unwrap_or(left).min(left);
        if bytes < self.moment {
            return Err(Broken("empty WAV data"));
        }
        let end = at + (bytes - bytes % self.moment);
        self.sound = Some([at, end]);
        let duration = known.then(|| self.time(end));
        tell(Event::Start(Start { duration, tracks: vec![self.track.clone()] }));
        Ok(())
    }

    /// Number of bytes to consume, including padding. Unknown chunks can be
    /// skipped as soon as their size is known, even when loading by ranges.
    fn header(&mut self, bytes: &[u8], tell: &mut dyn FnMut(Event)) -> Result<Option<u64>, Broken> {
        if self.place == 0 {
            let Some(head) = bytes.first_chunk::<12>() else { return Ok(None) };
            if &head[8..] != b"WAVE" {
                return Err(WRONG);
            }
            let size = u64::from(u32::from_le_bytes(field(head, 4)?));
            match &head[..4] {
                b"RIFF" if size != UNKNOWN && size != 0 => self.limit(size)?,
                b"RIFF" => {}
                b"RF64" | b"BW64" if size == UNKNOWN => self.needs_sizes = true,
                _ => return Err(WRONG),
            }
            return Ok(Some(12));
        }
        let Some(head) = bytes.first_chunk::<8>() else { return Ok(None) };
        let name = &head[..4];
        let size = u64::from(u32::from_le_bytes(field(head, 4)?));
        let at = self.place.checked_add(8).ok_or(WRONG)?;
        if self.needs_sizes && name != b"ds64" {
            return Err(Broken("missing 64-bit WAV sizes"));
        }
        if name == b"data" {
            self.start(at, size, tell)?;
            return Ok(Some(8));
        }
        if size == UNKNOWN || size > self.length.unwrap_or(u64::MAX).saturating_sub(at) {
            return Err(Broken("WAV chunk exceeds the file"));
        }
        if name == b"fmt " || self.needs_sizes {
            if size > MAX_FORMAT {
                return Err(Broken("WAV header is too large"));
            }
            let Some(content) = bytes.get(8..8 + size as usize) else { return Ok(None) };
            if self.needs_sizes {
                let entries = u32::from_le_bytes(field(content, 24)?);
                if 28 + u64::from(entries) * 12 > size {
                    return Err(WRONG);
                }
                self.limit(u64::from_le_bytes(field(content, 0)?))?;
                self.long = Some(u64::from_le_bytes(field(content, 8)?));
                self.needs_sizes = false;
            } else {
                self.read_format(content)?;
            }
        }
        Ok(Some(8 + size + size % 2))
    }

    fn packet(&self, bytes: &[u8], end: u64, is_end: bool, tell: &mut dyn FnMut(Event)) -> Option<u64> {
        let mut size = end.saturating_sub(self.place).min(self.frame());
        if is_end {
            size = size.min(bytes.len() as u64);
            size -= size % self.moment;
        }
        if size == 0 {
            // Ignore incomplete samples, padding and any later metadata chunks.
            return Some(bytes.len() as u64);
        }
        let data = bytes.get(..size as usize)?;
        let time = self.time(self.place);
        tell(Event::Frame(Coded {
            track: self.track.clone(),
            time,
            order: time,
            duration: self.time(self.place + size) - time,
            is_key: true,
            discard: 0,
            run: 0,
            data: data.into(),
        }));
        Some(size)
    }

    fn read_on(&mut self, bytes: &[u8], is_end: bool, tell: &mut dyn FnMut(Event)) -> Result<usize, Broken> {
        let mut read = 0;
        while read < bytes.len() {
            let next = match self.sound {
                Some([_, end]) => self.packet(&bytes[read..], end, is_end, tell),
                None => self.header(&bytes[read..], tell)?,
            };
            let Some(size) = next else { break };
            let passed = size.min((bytes.len() - read) as u64);
            self.skip = size - passed;
            self.place = self.place.saturating_add(passed);
            read += passed as usize;
        }
        Ok(read)
    }
}

impl Format for Reader {
    fn push(&mut self, bytes: &[u8], tell: &mut dyn FnMut(Event)) -> Result<(), Broken> {
        // A whole Blob can arrive at once. Keep at most a partial header or
        // packet between calls, regardless of the size of the input.
        for part in bytes.chunks(64 << 10) {
            let passed = self.skip.min(part.len() as u64);
            self.skip -= passed;
            self.place = self.place.saturating_add(passed);
            let part = &part[passed as usize..];
            if self.waiting.is_empty() {
                let read = self.read_on(part, false, tell)?;
                self.waiting.extend_from_slice(&part[read..]);
            } else {
                let mut waiting = std::mem::take(&mut self.waiting);
                waiting.extend_from_slice(part);
                let read = self.read_on(&waiting, false, tell)?;
                waiting.drain(..read);
                self.waiting = waiting;
            }
        }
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
        let frame = moments / u128::from(self.rate / FRAMES);
        // Times are rounded, so the one before is there as well.
        let far = u64::try_from(frame.saturating_sub(1) * u128::from(self.frame())).unwrap_or(u64::MAX);
        self.waiting.clear();
        (self.skip, self.place) = (0, start.saturating_add(far).min(end));
        Some(Go::Place(self.place))
    }

    fn restart(&mut self) -> u64 {
        if let Some([start, _]) = self.sound {
            self.waiting.clear();
            (self.skip, self.place) = (0, start);
        } else {
            *self = Self::new(self.length);
        }
        self.place
    }

    fn begins(&self, _: u64) -> Option<Nanos> {
        self.sound.map(|_| 0)
    }

    fn is_over(&self, _: u64) -> bool {
        self.sound.is_some_and(|[_, end]| self.place >= end)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    const FMT: usize = 32;
    pub const DATA: usize = FMT + 16 + 8;

    /// Odd-sized metadata before the format and a separate chunk after the sound.
    fn file(format: u16, bytes: u16, channels: u16, rate: u32, sound: &[u8]) -> Vec<u8> {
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
        assert_eq!(out.len(), DATA);
        out.extend(sound);
        if !sound.len().is_multiple_of(2) {
            out.push(0);
        }
        out.extend(b"LIST\x02\0\0\0ab");
        let size = (out.len() - 8) as u32;
        out[4..8].copy_from_slice(&size.to_le_bytes());
        out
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
            Event::Start(new) => assert!(start.replace(new).is_none()),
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
        assert!(crate::Reader::strict().push(&bytes, &mut |_| ()).is_err());
    }

    #[test]
    fn seeks_preserve_sample_times_and_restart_discards_partial_packets() {
        // 551.25 samples per 50 ms: successive packet durations must not drift.
        let samples: Vec<u8> = (0..22_050i32).flat_map(i32::to_le_bytes).collect();
        let bytes = file(1, 2, 2, 11_025, &samples);
        let (all, start) = read(&mut Reader::new(None), &bytes, usize::MAX);
        assert_eq!(start.unwrap().duration, Some(2 * SECOND));
        assert_eq!(all.iter().map(|frame| frame.duration).sum::<Nanos>(), 2 * SECOND);
        assert!(all.windows(2).all(|pair| pair[0].time + pair[0].duration == pair[1].time));
        let mut reader = Reader::new(None);
        reader.push(&bytes[..DATA + 7], &mut |_| ()).unwrap();
        assert!(reader.is_inside());
        for time in [Nanos::MIN, 1, SECOND, 2 * SECOND - 1, 2 * SECOND, Nanos::MAX] {
            let Some(Go::Place(place)) = reader.find(time) else { panic!("it does not know") };
            assert_eq!((place as usize - DATA) % 4, 0);
            let (found, start) = read(&mut reader, &bytes[place as usize..], 997);
            assert!(start.is_none());
            assert_eq!(found.is_empty(), time == Nanos::MAX);
            assert_eq!(found, all[all.len() - found.len()..]);
            assert!(found.first().is_none_or(|first| first.time <= time.max(0)));
            assert!(reader.is_over(1));
        }
        assert_eq!(reader.restart(), DATA as u64);
        assert_eq!(read(&mut reader, &bytes[DATA..], 501).0, all);
    }

    #[test]
    fn lengths_stop_at_complete_samples_within_the_data_chunk() {
        let samples = [1, 2, 3, 4, 5, 6, 7, 8, 9];
        let mut bytes = file(1, 2, 2, 8000, &samples);
        let (frames, start) = read(&mut Reader::new(None), &bytes, 1);
        assert_eq!(start.unwrap().duration, Some(SECOND / 4000));
        assert_eq!(&*frames[0].data, &samples[..8]);
        assert_eq!(frames.len(), 1);
        // A truncated file or a shorter RIFF container leaves just one stereo sample.
        let cut = DATA + 7;
        let (short, start) = read(&mut Reader::new(Some(cut as u64)), &bytes[..cut], 2);
        assert_eq!(start.unwrap().duration, Some(SECOND / 8000));
        assert_eq!(&*short[0].data, &samples[..4]);
        bytes[4..8].copy_from_slice(&((cut - 8) as u32).to_le_bytes());
        assert_eq!(read(&mut Reader::new(None), &bytes, 5).0, short);
        // Streaming headers leave both lengths open. Finish the partial packet at EOF.
        bytes[4..8].fill(0xFF);
        bytes[DATA - 4..DATA].fill(0xFF);
        let (open, start) = read(&mut Reader::new(None), &bytes[..cut], 3);
        assert_eq!(start.unwrap().duration, None);
        assert_eq!(open, short);
    }

    #[test]
    fn large_metadata_is_skipped_without_buffering() {
        let mut bytes = beep();
        let size = 32_000_001u32;
        bytes[4..8].fill(0xFF);
        bytes[16..20].copy_from_slice(&size.to_le_bytes());
        let mut reader = Reader::new(None);
        reader.push(&bytes[..21], &mut |_| ()).unwrap();
        assert!(reader.waiting.is_empty());
        assert_eq!(reader.next_place(), 20 + u64::from(size) + 1);
        reader.pass();
        assert!(!reader.is_inside());
        let (frames, start) = read(&mut reader, &bytes[24..], 13);
        assert_eq!(frames.len(), 40);
        assert_eq!(start.unwrap().duration, Some(2 * SECOND));
    }

    #[test]
    fn extended_sizes_allow_seeks_beyond_four_gibibytes() {
        let size = 1u64 << 33;
        let data = DATA as u64 + 36;
        for signature in [b"RF64", b"BW64"] {
            let mut header = signature.to_vec();
            header.extend(b"\xFF\xFF\xFF\xFFWAVEds64\x1C\0\0\0");
            header.extend((data + size - 8).to_le_bytes());
            header.extend(size.to_le_bytes());
            header.extend([0; 12]);
            header.extend(&file(1, 2, 2, 44_100, &[])[12..DATA]);
            header[DATA + 32..].fill(0xFF);
            let mut reader = crate::Reader::for_file(Some(data + size));
            let mut duration = None;
            for chunk in header.chunks(5) {
                reader
                    .push(chunk, &mut |event| {
                        if let Event::Start(start) = event {
                            duration = start.duration;
                        }
                    })
                    .unwrap();
            }
            assert_eq!(duration, Some((size / 4) as Nanos * SECOND / 44_100));
            let time = 30_000 * SECOND;
            let expected = data + (30_000 * 20 - 1) * 8820;
            assert_eq!(reader.find(time), Some(Go::Place(expected)));
            let mut stamp = None;
            reader
                .push(&[0; 8820], &mut |event| {
                    if let Event::Frame(frame) = event {
                        stamp = Some(frame.time);
                    }
                })
                .unwrap();
            assert_eq!(stamp, Some(time - SECOND / 20));
            header[20..28].fill(0xFF);
            assert!(Reader::new(None).push(&header, &mut |_| ()).is_err());
        }
    }

    #[test]
    fn samples_are_right_in_all_formats() {
        type Case<'a> = (u16, u16, &'a [u8], &'a [f32]);
        let cases: [Case<'_>; 8] = [
            (1, 1, &[0, 128, 192], &[-1.0, 0.0, 0.5]),
            (1, 2, &[0, 0x80, 0, 0x40], &[-1.0, 0.5]),
            (1, 3, &[0, 0, 0x80, 0, 0, 0x40], &[-1.0, 0.5]),
            (1, 4, &[0, 0, 0, 0x80, 0, 0, 0, 0x40], &[-1.0, 0.5]),
            (3, 4, &[0, 0, 0, 0x3F, 0, 0, 0xC0, 0x7F], &[0.5, 0.0]),
            (3, 8, &[0, 0, 0, 0, 0, 0, 0xE0, 0x3F], &[0.5]),
            (
                6,
                1,
                &[0xD5, 0x55, 0xAA, 0x2A],
                &[8.0 / 32_768.0, -8.0 / 32_768.0, 32_256.0 / 32_768.0, -32_256.0 / 32_768.0],
            ),
            (7, 1, &[0xFF, 0x7F, 0x80, 0x00], &[0.0, 0.0, 32_124.0 / 32_768.0, -32_124.0 / 32_768.0]),
        ];
        for (format, bytes, sound, wanted) in cases {
            let (frames, _) = read(&mut Reader::new(None), &file(format, bytes, 1, 8000, sound), 9);
            let track = &frames[0].track;
            let mut out = Vec::new();
            let mut decoder = crate::codec::sounds(track).unwrap();
            assert_eq!(decoder.shape(), (8000, 1));
            decoder.decode(&frames[0].data, &mut out).unwrap();
            assert_eq!(out, wanted, "{format} with {bytes}");
        }
        let mut six = [0.0, 1.0, 2.0, 3.0, 4.0, 5.0];
        reorder(&mut six, 6);
        assert_eq!(six, [0.0, 2.0, 1.0, 4.0, 5.0, 3.0]);
    }

    #[test]
    fn extensible_stereo_checks_the_entire_subtype_and_channel_mask() {
        let mut bytes = file(0xFFFE, 2, 2, 44_100, &[0, 0x80, 0, 0x40]);
        let extension = b"\x16\0\x10\0\x03\0\0\0\x01\0\0\0\0\0\x10\0\x80\0\0\xAA\0\x38\x9B\x71";
        bytes.splice(FMT + 16..FMT + 16, extension.iter().copied());
        let size = (bytes.len() - 8) as u32;
        bytes[4..8].copy_from_slice(&size.to_le_bytes());
        bytes[FMT - 4..FMT].copy_from_slice(&40u32.to_le_bytes());
        let (frames, _) = read(&mut Reader::new(None), &bytes, 1);
        let mut decoder = crate::codec::sounds(&frames[0].track).unwrap();
        let mut out = Vec::new();
        assert_eq!(decoder.shape(), (44_100, 2));
        decoder.decode(&frames[0].data, &mut out).unwrap();
        assert_eq!(out, [-1.0, 0.5]);
        assert!(decoder.decode(&[0; 3], &mut out).is_err());
        for (at, value) in [(16, 21), (18, 17), (20, 4), (26, 1), (39, 0)] {
            let mut bad = bytes.clone();
            bad[FMT + at] = value;
            assert!(Reader::new(None).push(&bad, &mut |_| ()).is_err(), "{at}");
        }
    }

    #[test]
    fn invalid_formats_are_rejected_before_a_track_is_announced() {
        let reject = |bytes: &[u8]| {
            assert!(Reader::new(None).push(bytes, &mut |_| panic!("unexpected track")).is_err());
        };
        for rate in [0, 2999, 768_001, u32::MAX] {
            reject(&file(1, 1, 1, rate, &[0; 8]));
        }
        for rate in [3000, 768_000] {
            let bytes = file(1, 1, 1, rate, &[0; 8]);
            assert_eq!(read(&mut Reader::new(None), &bytes, 2).0.len(), 1);
        }
        let bad_formats = [(1, 2, 0), (1, 2, 9), (1, 0, 1), (2, 2, 1), (3, 2, 1), (0xFFFE, 2, 1)];
        for (tag, width, channels) in bad_formats {
            reject(&file(tag, width, channels, 8000, &[0; 20]));
        }
        reject(&file(1, 2, 1, 8000, &[]));
        reject(&file(1, 2, 2, 8000, &[0; 3]));
        for (at, value) in [(8, b'X'), (FMT - 4, 14), (FMT + 8, 0), (FMT + 12, 1), (FMT + 14, 12)] {
            let mut bytes = file(1, 2, 1, 8000, &[0; 10]);
            bytes[at] = value;
            reject(&bytes);
        }
        let mut bytes = beep();
        bytes[FMT - 4..FMT].copy_from_slice(&4097u32.to_le_bytes());
        reject(&bytes);
    }

    #[test]
    fn varied_headers_and_extreme_seeks_do_not_panic() {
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
            _ = reader.find(Nanos::MAX);
            reader.finish(&mut |_| ());
        }
    }
}
