//! Reads MP3 files, which are just frames, with tags around them. What a frame is
//! says its header: ISO/IEC 11172-3, 2.4.2.3, and ISO/IEC 13818-3 for low rates.
//!
//! Nothing in them says when a frame is heard but how many are before it. If all
//! have the same length, that follows from the place. Otherwise the first frame
//! often has a rough index, and only reading from the start is exact.

use crate::reader::{FAR, Format, Go};
use crate::webm::{Event, Start};
use crate::{Broken, Codec, Coded, Nanos, SECOND, Track, Use};
use std::sync::Arc;

/// How much can be before the first frame, besides tags.
const MAX_JUNK: u64 = 256 << 10;
/// Frames use what is left in those before them. This many are nearly always enough.
const WARM: u64 = 12;
/// How many samples decoders are behind.
const LATE: i64 = 529;
/// Each time so many frames were read, it remembers where that was.
const STEP: u64 = 64;

/// The start of a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Head {
    rate: u32,
    channels: u32,
    /// How many samples it has for each speaker.
    samples: u32,
    /// Bits in a second.
    speed: u32,
    /// How many bytes it has, and whether one of them is only there to be exact
    /// on average.
    size: usize,
    is_padded: bool,
    /// Where its content begins.
    content: usize,
}

fn head(bytes: &[u8]) -> Option<Head> {
    const FAST: [u32; 14] = [32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
    const SLOW: [u32; 14] = [8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
    let [0xFF, b, c, d, ..] = *bytes else { return None };
    // Only layer 3 is MP3.
    if b & 0xE6 != 0xE2 || d & 3 == 2 {
        return None;
    }
    let slower = match b >> 3 & 3 {
        3 => 0,
        2 => 1,
        0 => 2,
        _ => return None,
    };
    let rate = [44_100, 48_000, 32_000].get(usize::from(c >> 2 & 3))? >> slower;
    let speeds = if slower == 0 { FAST } else { SLOW };
    let speed = speeds.get(usize::from(c >> 4).checked_sub(1)?)? * 1000;
    let samples = if slower == 0 { 1152 } else { 576 };
    let is_padded = c & 2 != 0;
    let channels = if d >> 6 == 3 { 1 } else { 2 };
    let side = match (slower, channels) {
        (0, 1) => 17,
        (0, _) => 32,
        (_, 1) => 9,
        _ => 17,
    };
    let size = (samples / 8 * speed / rate) as usize + usize::from(is_padded);
    let content = 4 + if b & 1 == 0 { 2 } else { 0 } + side;
    Some(Head { rate, channels, samples, speed, size, is_padded, content })
}

/// How long a tag of ID3v2 is: <https://id3.org/id3v2.4.0-structure>
fn tag(bytes: &[u8]) -> Option<u64> {
    let [b'I', b'D', b'3', major, minor, flags, sizes @ ..] = bytes.first_chunk::<10>()? else { return None };
    if *major == 0xFF || *minor == 0xFF || sizes.iter().any(|byte| *byte > 0x7F) {
        return None;
    }
    let size = sizes.iter().fold(0, |size, byte| size << 7 | u64::from(*byte));
    Some(10 + size + if flags & 0x10 != 0 { 10 } else { 0 })
}

/// What the first frame can say about the rest, in place of sound.
#[derive(Debug, Default)]
struct About {
    /// Where that frame is.
    place: u64,
    frames: Option<u64>,
    /// How many bytes there are from that frame on.
    bytes: Option<u64>,
    /// About which frame is where, counted from that frame.
    index: Vec<(u64, u64)>,
    /// How many samples at the start and at the end were not in what was encoded.
    gaps: Option<[i64; 2]>,
}

/// Reads what Xing, LAME and FFmpeg write, or what Fraunhofer does.
fn about(bytes: &[u8], head: &Head) -> Option<About> {
    let long = |from: usize| Some(u32::from_be_bytes(*bytes.get(from..)?.first_chunk()?));
    let short = |from: usize| Some(u16::from_be_bytes(*bytes.get(from..)?.first_chunk()?));
    let count = |value: u32| Some(u64::from(value)).filter(|value| *value > 0);
    let mut about = About::default();
    if bytes.get(36..40) == Some(b"VBRI") {
        about.bytes = count(long(46)?);
        about.frames = count(long(50)?);
        let (entries, scale, width, each) =
            (short(54)?, short(56)?, usize::from(short(58)?), u64::from(short(60)?));
        let (mut frame, mut place) = (0, head.size as u64);
        let index = bytes.get(62..).filter(|_| (1..=4).contains(&width))?;
        for size in index.chunks_exact(width).take(entries.into()) {
            let size = size.iter().fold(0, |size, byte| size << 8 | u64::from(*byte));
            (frame, place) = (frame + each, place + size * u64::from(scale));
            about.index.push((frame, place));
        }
        return Some(about);
    }
    // Encoders do not agree on whether a checksum moves it.
    let is_there = |from: &usize| matches!(bytes.get(*from..from + 4), Some(b"Xing" | b"Info"));
    let mut at = [head.content, head.content - 2].into_iter().find(is_there)? + 4;
    let flags = long(at)?;
    at += 4;
    let mut field = |flag: u32, size: usize| {
        let from = at;
        let is_there = flags & flag != 0;
        at += if is_there { size } else { 0 };
        is_there.then_some(from)
    };
    let (frames, size, index, _quality) = (field(1, 4), field(2, 4), field(4, 100), field(8, 4));
    about.frames = frames.and_then(long).and_then(count);
    about.bytes = size.and_then(long).and_then(count);
    if let Some((frames, all)) = about.frames.zip(about.bytes)
        && let Some(index) = index.and_then(|from| bytes.get(from..from + 100))
    {
        let places = index.iter().map(|part| u64::from(*part) * all / 256);
        about.index = places.enumerate().map(|(part, place)| (frames * part as u64 / 100, place)).collect();
    }
    if let Some(name) = bytes.get(at..at + 24)
        && [&b"LAME"[..], b"Lavf", b"Lavc"].contains(&&name[..4])
    {
        let both = u32::from_be_bytes([0, name[21], name[22], name[23]]);
        about.gaps = Some([(both >> 12).into(), (both & 0xFFF).into()]);
    }
    Some(about)
}

/// Where something is expected after a jump.
struct Aim {
    /// The frame that is wanted, at the latest.
    frame: u64,
    /// The one that is at that place, if that is known.
    known: Option<(u64, u64)>,
}

#[derive(Default)]
pub struct Reader {
    waiting: Vec<u8>,
    /// How much of that is read.
    read: usize,
    /// Where the next byte to read is.
    place: u64,
    skip: u64,
    /// How long the file is.
    length: Option<u64>,
    /// Whether a script adds it, piece by piece.
    is_strict: bool,
    junk: u64,
    /// Whether a frame ended here, or something else that is known.
    is_at_frame: bool,
    about: Option<About>,
    first: Option<Head>,
    track: Arc<Track>,
    /// The number of the next frame.
    frame: u64,
    /// Whether that was counted from the start on, or follows from the place.
    is_exact: bool,
    aim: Option<Aim>,
    /// How many samples to leave out at the start, and where the last one is.
    late: i64,
    end: Option<i64>,
    /// Whether the file says how long it is, and what was told if not.
    is_told: bool,
    guess: Nanos,
    /// Which frame is where, as far as that is sure.
    known: Vec<(u64, u64)>,
    /// About which frame is where.
    index: Vec<(u64, u64)>,
    /// Whether all frames so far had the same length on average, and whether they
    /// had the same number of bytes.
    is_steady: [bool; 2],
    /// Whether looking for a time went wrong.
    is_lost: bool,
}

/// What some bytes are that could be a frame.
enum Found {
    Frame,
    Nothing,
    /// That depends on what follows.
    Unknown,
}

impl Reader {
    pub fn new(length: Option<u64>, is_strict: bool) -> Self {
        Self { length, is_strict, is_at_frame: true, is_exact: true, is_steady: [true; 2], ..Self::default() }
    }

    fn read_on(&mut self, bytes: &[u8], is_end: bool, tell: &mut dyn FnMut(Event)) -> Result<(), Broken> {
        loop {
            let passed = self.skip.min((bytes.len() - self.read) as u64);
            self.skip -= passed;
            self.step(passed as usize);
            let rest = &bytes[self.read..];
            if self.skip > 0 || rest.is_empty() {
                return Ok(());
            }
            if self.is_at_frame || self.first.is_none() {
                if let Some(size) = tag(rest) {
                    // Pictures can make them large, and nothing in them is needed.
                    (self.skip, self.is_at_frame) = (size, true);
                    continue;
                }
                if rest.len() < 10 && b"ID3".starts_with(&rest[..rest.len().min(3)]) && !is_end {
                    return Ok(());
                }
            }
            if self.is_at_frame && self.first.is_some() {
                if rest.len() < 4 {
                    return Ok(());
                }
                if let Some(head) = head(rest).filter(|head| self.fits(head)) {
                    let Some(frame) = rest.get(..head.size) else { return Ok(()) };
                    self.add(&head, frame, rest, tell);
                    self.step(head.size);
                    continue;
                }
                self.is_at_frame = false;
            }
            let start = |byte: &u8| *byte == 0xFF || *byte == b'I' && self.first.is_none();
            let at = rest.iter().position(start).unwrap_or(rest.len());
            self.pass_junk(at)?;
            let rest = &rest[at..];
            if rest.is_empty() || rest[0] == b'I' && at > 0 {
                continue;
            }
            match self.check(rest, is_end) {
                Found::Unknown => return Ok(()),
                Found::Nothing => self.pass_junk(1)?,
                Found::Frame => {
                    let head = head(rest).ok_or(Broken("there is no frame"))?;
                    self.is_at_frame = true;
                    if self.first.is_some() {
                        continue;
                    }
                    let about = about(&rest[..head.size], &head).filter(|_| self.about.is_none());
                    if let Some(about) = about {
                        self.about = Some(About { place: self.place, ..about });
                        // It says nothing about the frames after it.
                        self.is_at_frame = false;
                        self.step(head.size);
                        continue;
                    }
                    self.begin(head, rest, tell);
                }
            }
        }
    }

    fn step(&mut self, count: usize) {
        self.read += count;
        self.place += count as u64;
    }

    fn pass_junk(&mut self, count: usize) -> Result<(), Broken> {
        self.step(count);
        if self.first.is_none() {
            self.junk += count as u64;
            if self.junk > MAX_JUNK {
                return Err(Broken("there is no MP3 in it"));
            }
        }
        Ok(())
    }

    /// Whether a frame can be from the same file as the first one.
    fn fits(&self, head: &Head) -> bool {
        self.first.is_none_or(|first| first.rate == head.rate)
    }

    /// Any bytes can look like a frame, so others have to follow it.
    fn check(&self, bytes: &[u8], is_end: bool) -> Found {
        let mut rest = bytes;
        let mut rate = None;
        for count in 0..3 {
            if rest.len() < 4 {
                return match () {
                    () if !is_end => Found::Unknown,
                    () if count > 0 => Found::Frame,
                    () => Found::Nothing,
                };
            }
            let is_same = |head: &Head| self.fits(head) && rate.is_none_or(|rate| rate == head.rate);
            let Some(head) = head(rest).filter(is_same) else {
                let is_tag = [&b"TAG"[..], b"ID3", b"APE", b"LYR"].contains(&&rest[..3]);
                return if count > 0 && is_tag { Found::Frame } else { Found::Nothing };
            };
            rate = Some(head.rate);
            rest = match rest.get(head.size..) {
                Some(rest) => rest,
                None if !is_end => return Found::Unknown,
                None if count > 0 => return Found::Frame,
                None => return Found::Nothing,
            };
        }
        Found::Frame
    }

    /// The first frame with sound is here.
    fn begin(&mut self, head: Head, bytes: &[u8], tell: &mut dyn FnMut(Event)) {
        // All that came already tells how fast it is, if the file does not.
        let (mut rest, mut speeds, mut count) = (bytes, 0, 0);
        while let Some(next) = self::head(rest).filter(|next| next.rate == head.rate) {
            (speeds, count) = (speeds + u64::from(next.speed), count + 1);
            rest = rest.get(next.size..).unwrap_or_default();
        }
        let samples = i64::from(head.samples);
        let about = self.about.take().filter(|_| !self.is_strict).unwrap_or_default();
        self.known.push((0, self.place));
        // Where the frames end.
        let end = about.bytes.map(|bytes| about.place + bytes).or(self.length);
        let end = end.map(|end| end.min(self.length.unwrap_or(u64::MAX)));
        let frames = about.frames.or_else(|| {
            let bytes = end?.saturating_sub(self.place);
            let speed = u128::from(speeds / count.max(1)) * u128::from(head.samples) / 8;
            Some((u128::from(bytes) * u128::from(head.rate) / speed) as u64)
        });
        let index = about.index.iter().map(|(frame, place)| (*frame, about.place + place));
        self.index.push((0, self.place));
        for (frame, place) in index.chain(frames.zip(end)) {
            // Those that do not go on are wrong.
            if self.index.last().is_some_and(|last| frame > last.0 && place > last.1) {
                self.index.push((frame, place));
            }
        }
        let all = frames.and_then(|frames| i64::try_from(frames).ok()?.checked_mul(samples));
        self.end = all;
        if let Some([start, end]) = about.gaps {
            let late = start + LATE;
            let cut = all.map(|all| all - late - (end - LATE).max(0));
            if cut.is_none_or(|cut| cut > 0) {
                (self.late, self.end) = (late, cut);
            }
        }
        // Only what was counted tells where the last one is.
        let duration = self.end.map(|end| self.time(end, head.rate));
        self.is_told = about.frames.is_some();
        self.guess = duration.unwrap_or(0);
        self.end = self.end.filter(|_| self.is_told);
        self.track = Track {
            number: 1,
            codec: Codec::Mp3,
            kind: Use::Sound { rate: head.rate, channels: head.channels },
            preroll: self.time(i64::from(head.samples) * (WARM as i64 - 2), head.rate),
            ..Track::default()
        }
        .into();
        self.first = Some(head);
        tell(Event::Start(Start { duration, tracks: vec![self.track.clone()] }));
    }

    fn time(&self, samples: i64, rate: u32) -> Nanos {
        let time = i128::from(samples) * i128::from(SECOND) / i128::from(rate);
        time.clamp(i64::MIN.into(), (i64::MAX / 4).into()) as Nanos
    }

    /// Where a frame is if all are the same, and which one is at some place then.
    fn steady(&self) -> Option<(u128, u128)> {
        let first = self.first?;
        let whole = u128::from(first.samples / 8 * first.speed);
        let bare = first.size - usize::from(first.is_padded);
        match self.is_steady {
            [true, _] => Some((whole, first.rate.into())),
            [_, true] => Some((bare as u128, 1)),
            _ => None,
        }
    }

    fn steady_place(&self, frame: u64, (bytes, frames): (u128, u128)) -> u64 {
        let far = u128::from(frame) * bytes / frames;
        self.known[0].1.saturating_add(u64::try_from(far).unwrap_or(u64::MAX))
    }

    /// Whether a frame is where it is if all are the same.
    fn is_there(&self, frame: u64, steady: (u128, u128)) -> bool {
        self.steady_place(frame, steady).abs_diff(self.place) <= 1
    }

    fn add(&mut self, head: &Head, frame: &[u8], bytes: &[u8], tell: &mut dyn FnMut(Event)) {
        debug_assert!(frame.len() <= bytes.len());
        let Some(first) = self.first else { return };
        if let Some(aim) = self.aim.take() {
            let was_exact = self.is_exact;
            (self.frame, self.is_exact) = self.land(&aim, head);
            if !was_exact || !self.is_exact {
                // The times of what is there already are from another count.
                tell(Event::Anew);
            }
        }
        if self.is_exact {
            let whole = u128::from(first.samples / 8 * first.speed);
            let bare = (first.size - usize::from(first.is_padded)) as u128;
            let is_same = head.speed == first.speed;
            self.is_steady[0] &= is_same && self.is_there(self.frame, (whole, first.rate.into()));
            self.is_steady[1] &= is_same && self.is_there(self.frame, (bare, 1));
            if self.known.last().is_some_and(|(last, _)| self.frame >= last + STEP) {
                self.known.push((self.frame, self.place));
                self.guess_again(tell);
            }
        }
        let samples = i64::from(head.samples);
        let start = (self.frame as i64).saturating_mul(samples).saturating_sub(self.late);
        let mut end = start.saturating_add(samples);
        let last = self.end.filter(|_| self.is_exact).filter(|last| end > *last);
        let mut discard = 0;
        if let Some(last) = last
            && start < last.saturating_add(self.late).saturating_add(samples)
        {
            // Some files have more than they say, and then that is played, too.
            discard = self.time(end - last.max(start), head.rate);
            end = last;
        }
        self.frame += 1;
        if end <= start {
            return;
        }
        let time = self.time(start, head.rate);
        tell(Event::Frame(Coded {
            track: self.track.clone(),
            time,
            order: time,
            duration: self.time(end, head.rate) - time,
            is_key: true,
            discard,
            run: 0,
            data: frame.into(),
        }));
    }

    /// The start of a file can be faster or slower than the rest. If nothing but
    /// that told how long it is, it is known better with every frame.
    fn guess_again(&mut self, tell: &mut dyn FnMut(Event)) {
        let (Some(first), Some(all), Some(&last)) = (self.first, self.length, self.known.last()) else {
            return;
        };
        let read = last.1 - self.known[0].1;
        if self.is_told || self.steady().is_some() || read == 0 || all <= last.1 {
            return;
        }
        let rest = u128::from(all - last.1) * u128::from(last.0) / u128::from(read);
        let frames = last.0.saturating_add(u64::try_from(rest).unwrap_or(u64::MAX));
        self.index = vec![self.known[0], last];
        if frames > last.0 {
            self.index.push((frames, all));
        }
        let samples = i64::try_from(frames).unwrap_or(i64::MAX).saturating_mul(first.samples.into());
        let duration = self.time(samples, first.rate);
        if duration.abs_diff(self.guess) > self.guess.unsigned_abs() / 50 {
            self.guess = duration;
            tell(Event::Start(Start { duration: Some(duration), tracks: vec![self.track.clone()] }));
        }
    }

    /// Which frame it came to after a jump, and whether that is sure.
    fn land(&self, aim: &Aim, head: &Head) -> (u64, bool) {
        if let Some((frame, _)) = aim.known.filter(|(_, place)| *place == self.place) {
            return (frame, true);
        }
        if let Some(steady) = self.steady() {
            let far = u128::from(self.place.saturating_sub(self.known[0].1));
            let frame = ((far * steady.1 * 2 + steady.0) / (steady.0 * 2)) as u64;
            let is_same = self.first.is_some_and(|first| first.speed == head.speed);
            if is_same && self.is_there(frame, steady) {
                return (frame, true);
            }
        }
        // What was asked for has to be there.
        (between(&self.index, |(frame, place)| (place, frame), self.place).min(aim.frame), false)
    }

    fn jump(&mut self, place: u64) {
        self.waiting.clear();
        (self.skip, self.place, self.is_at_frame) = (0, place, false);
    }
}

/// What belongs to a value, if everything between the points is even.
fn between(points: &[(u64, u64)], turn: impl Fn((u64, u64)) -> (u64, u64), value: u64) -> u64 {
    let after = points.partition_point(|point| turn(*point).0 <= value);
    let Some(from) = after.checked_sub(1).map(|before| turn(points[before])) else { return 0 };
    let Some(to) = points.get(after).map(|point| turn(*point)) else { return from.1 };
    let part = u128::from(value - from.0) * u128::from(to.1 - from.1) / u128::from(to.0 - from.0);
    from.1 + part as u64
}

impl Format for Reader {
    fn push(&mut self, bytes: &[u8], tell: &mut dyn FnMut(Event)) -> Result<(), Broken> {
        let mut bytes = bytes;
        if self.waiting.is_empty() && self.skip > 0 {
            let passed = self.skip.min(bytes.len() as u64);
            bytes = &bytes[passed as usize..];
            (self.skip, self.place) = (self.skip - passed, self.place + passed);
        }
        let mut waiting = std::mem::take(&mut self.waiting);
        waiting.extend_from_slice(bytes);
        let result = self.read_on(&waiting, false, tell);
        waiting.drain(..std::mem::take(&mut self.read));
        self.waiting = waiting;
        result
    }

    fn finish(&mut self, tell: &mut dyn FnMut(Event)) {
        let waiting = std::mem::take(&mut self.waiting);
        _ = self.read_on(&waiting, true, tell);
        (self.read, self.skip, self.is_at_frame) = (0, 0, false);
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
        let first = self.first?;
        let samples = i128::from(time) * i128::from(first.rate) / i128::from(SECOND) + i128::from(self.late);
        let frame = u64::try_from(samples / i128::from(first.samples)).unwrap_or(0).saturating_sub(WARM);
        let last = *self.known.last()?;
        let mut known = None;
        let place = match self.steady() {
            Some(steady) => self.steady_place(frame, steady),
            None => between(&self.index, |point| point, frame),
        };
        if self.is_lost {
            known = Some(self.known[0]);
        } else if frame <= last.0 || place <= last.1.saturating_add(FAR) {
            let after = self.known.partition_point(|(known, _)| *known <= frame);
            known = Some(self.known[after.saturating_sub(1)]);
        }
        let place = known.map_or(place, |(_, place)| place);
        self.jump(place);
        self.aim = Some(Aim { frame, known });
        Some(Go::Place(place))
    }

    fn restart(&mut self) -> u64 {
        let first = self.known.first().copied();
        self.jump(first.map_or(0, |(_, place)| place));
        self.is_at_frame = first.is_none();
        self.aim = first.map(|first| Aim { frame: 0, known: Some(first) });
        self.place
    }

    fn begins(&self, _: u64) -> Option<Nanos> {
        self.first.map(|first| self.time(-self.late, first.rate))
    }

    fn has_index(&self) -> bool {
        self.first.is_some() && !self.is_lost
    }

    fn forget_index(&mut self) {
        self.is_lost = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two seconds that beep from the first one on, for 200 ms. See
    /// `tests/README.md`.
    pub const STEADY: &[u8] = include_bytes!("../tests/beep-steady.mp3");
    const UNEVEN: &[u8] = include_bytes!("../tests/beep-uneven.mp3");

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

    fn ends(frames: &[Coded]) -> [Nanos; 2] {
        [frames[0].time, frames.last().map_or(0, |frame| frame.time + frame.duration)]
    }

    #[test]
    fn times_and_lengths_are_exact() {
        for piece in [1, 100, 100_000] {
            let mut reader = Reader::new(Some(UNEVEN.len() as u64), false);
            let (frames, start) = read(&mut reader, UNEVEN, piece);
            assert_eq!(start.unwrap().duration, Some(2 * SECOND));
            assert_eq!(ends(&frames), [-(576 + LATE) * SECOND / 48_000, 2 * SECOND]);
            assert!(reader.is_steady == [false; 2]);
            // This one says nothing, so what encoders add is in it, too.
            let mut reader = Reader::new(Some(STEADY.len() as u64), false);
            let (frames, start) = read(&mut reader, STEADY, piece);
            let [begin, end] = ends(&frames);
            assert!(begin == 0 && (2 * SECOND..2 * SECOND + SECOND / 10).contains(&end), "{end}");
            assert!((start.unwrap().duration.unwrap() - end).abs() < SECOND / 100);
            assert!(reader.is_steady[0]);
        }
        // Without its first frame, the other one does not say how long it is.
        let at = 1 + UNEVEN[1..].windows(2).position(|two| two == [0xFF, 0xFB]).unwrap();
        let bytes: Vec<u8> = UNEVEN[at..].iter().copied().cycle().take(20 * (UNEVEN.len() - at)).collect();
        let mut reader = Reader::new(Some(bytes.len() as u64), false);
        let (frames, start) = read(&mut reader, &bytes, 100);
        let (guess, end) = (start.unwrap().duration.unwrap(), ends(&frames)[1]);
        assert!(end > 40 * SECOND && (guess - end).abs() < end / 20, "{guess} for {end}");
    }

    #[test]
    fn tags_and_junk_are_no_sound() {
        let frames = read(&mut Reader::new(None, false), STEADY, 1000).0;
        // A picture of 3 MB that looks like frames.
        let mut tag = b"ID3\x04\0\0".to_vec();
        tag.extend([1, 64, 0, 0]);
        tag.extend(std::iter::repeat_n(&STEADY[..8000], 400).flatten().take(3 << 20));
        let last = [b"TAG", &[0xFF; 125][..]].concat();
        for before in [&tag[..], &[&tag[..], &tag].concat(), &[0; 5000], b"\xFF\xFB\x90\x00IDI"] {
            let mut reader = Reader::new(None, false);
            let (found, _) = read(&mut reader, &[before, STEADY, &last].concat(), 4096);
            assert_eq!(found.len(), frames.len());
            assert!(found.iter().zip(&frames).all(|(a, b)| a.data == b.data && a.time == b.time));
        }
        // With parts of it missing, the rest is still found.
        let holes = [&STEADY[..3000], &[0xFF; 700], &STEADY[4000..]].concat();
        let found = read(&mut Reader::new(None, false), &holes, 1000).0;
        assert!((frames.len() - 14..frames.len() - 9).contains(&found.len()));
        assert!(Reader::new(None, false).push(&vec![0; 1 << 20], &mut |_| ()).is_err());
    }

    #[test]
    fn frames_are_the_same_after_jumps() {
        for (bytes, is_exact) in [(STEADY, true), (UNEVEN, false)] {
            let length = bytes.len() as u64;
            let all = read(&mut Reader::new(Some(length), false), bytes, 1000).0;
            for (time, known) in [(1500, 1200), (1900, 1200), (700, 1200), (0, 1200), (1600, 100_000)] {
                let time = time * SECOND / 1000;
                let mut reader = Reader::new(Some(length), false);
                let known = known.min(bytes.len());
                reader.push(&bytes[..known], &mut |_| ()).unwrap();
                let Some(Go::Place(place)) = reader.find(time) else { panic!("it does not know") };
                let mut is_anew = false;
                let mut found = Vec::new();
                let mut tell = |event| match event {
                    Event::Frame(frame) => found.push(frame),
                    Event::Anew => is_anew = true,
                    _ => {}
                };
                reader.push(&bytes[place as usize..], &mut tell).unwrap();
                reader.finish(&mut tell);
                assert!(found[0].time <= time, "{time}: {}", found[0].time);
                // Silence looks the same in many places.
                let same = all.iter().filter(|frame| frame.data == found[0].data);
                let off = same.map(|frame| (frame.time - found[0].time).abs()).min().unwrap();
                assert!(off < SECOND / 4, "{time} is off by {off}");
                assert!(!(is_exact && is_anew) && (is_anew || off == 0), "{time} is off by {off}");
            }
        }
    }

    #[test]
    fn indexes_can_be_wrong() {
        let points = [(0, 100), (10, 200), (20, 1200)];
        assert_eq!([0, 5, 15, 99].map(|at| between(&points, |point| point, at)), [100, 150, 700, 1200]);
        assert_eq!([0, 150, 1199].map(|at| between(&points, |(a, b)| (b, a), at)), [0, 5, 19]);
        let at = UNEVEN.windows(4).position(|part| part == b"Xing").unwrap();
        // The numbers of frames and bytes, and the index.
        for (from, until) in [(8, 12), (12, 16), (16, 116), (8, 116)] {
            for value in [0, 1, 0x7F, 0xFF] {
                let mut bytes = UNEVEN.to_vec();
                bytes[at + from..at + until].fill(value);
                let mut reader = Reader::new(Some(bytes.len() as u64), false);
                assert!(!read(&mut reader, &bytes, 1000).0.is_empty());
                let Some(Go::Place(place)) = reader.find(SECOND) else { panic!("it does not know") };
                assert!(place < bytes.len() as u64);
            }
        }
    }
}
