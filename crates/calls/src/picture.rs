//! Encoded pictures as packets, and back:
//! <https://www.rfc-editor.org/rfc/rfc7741> for VP8, and
//! <https://www.rfc-editor.org/rfc/rfc6184> for H.264.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// What goes into one packet at most, so that all else around it still fits.
const PIECE: usize = 1100;
/// How many packets, and how many bytes, may wait for one that is missing.
const MAX_WAITING: usize = 4096;
const MAX_BYTES: usize = 8 << 20;
/// How long to wait for a packet to be sent again, until the rest is given up.
const PATIENCE: Duration = Duration::from_millis(400);
/// How many packets a start may come late.
const LATE: u64 = 64;
/// How often to ask for a picture that needs no other.
const ASK: Duration = Duration::from_millis(500);

/// Moments in a second for the times in packets.
pub const CLOCK: u64 = 90_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Vp8,
    H264,
}

impl Kind {
    pub fn of(name: &str) -> Option<Self> {
        [(Self::Vp8, "VP8"), (Self::H264, "H264")]
            .into_iter()
            .find(|it| it.1.eq_ignore_ascii_case(name))
            .map(|it| it.0)
    }
}

/// One encoded picture. That of H.264 is in units, each after its length in 4 bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub kind: Kind,
    /// Whether it can be read without those before.
    pub is_key: bool,
    /// In [`CLOCK`].
    pub time: u64,
    pub bytes: Vec<u8>,
}

/// The units of H.264 in a frame. What is broken ends it.
fn units(mut bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
    std::iter::from_fn(move || {
        let (length, rest) = bytes.split_first_chunk()?;
        let (unit, rest) = rest.split_at_checked(u32::from_be_bytes(*length) as usize)?;
        bytes = rest;
        Some(unit)
    })
}

/// The unit of H.264 that is a part of another one, and the one that has several.
const PART: u8 = 28;
const SEVERAL: u8 = 24;

impl Frame {
    /// What goes into each packet. `number` goes up by one with each frame.
    pub fn split(&self, number: u16) -> Vec<Vec<u8>> {
        match self.kind {
            Kind::Vp8 => {
                let piece = |(at, bytes): (usize, &[u8])| {
                    let [high, low] = number.to_be_bytes();
                    // There is more here, and the first one starts the picture.
                    let first = 0x80 | if at == 0 { 0x10 } else { 0 };
                    [&[first, 0x80, 0x80 | high, low], bytes].concat()
                };
                self.bytes.chunks(PIECE).enumerate().map(piece).collect()
            }
            Kind::H264 => {
                let mut all = Vec::new();
                for unit in units(&self.bytes) {
                    let Some((first, rest)) = unit.split_first() else { continue };
                    if unit.len() <= PIECE {
                        all.push(unit.to_vec());
                        continue;
                    }
                    let count = rest.len().div_ceil(PIECE);
                    for (at, bytes) in rest.chunks(PIECE).enumerate() {
                        let ends = if at == 0 { 0x80 } else { 0 } | if at + 1 == count { 0x40 } else { 0 };
                        all.push([&[first & 0xE0 | PART, ends | first & 0x1F], bytes].concat());
                    }
                }
                all
            }
        }
    }
}

/// What a packet of VP8 begins with, and the part of the picture after that.
fn read_vp8(packet: &[u8]) -> Option<(bool, &[u8])> {
    let (first, mut rest) = packet.split_first()?;
    if first & 0x80 != 0 {
        let (more, after) = rest.split_first()?;
        rest = after;
        if more & 0x80 != 0 {
            let length = if rest.first()? & 0x80 == 0 { 1 } else { 2 };
            rest = rest.get(length..)?;
        }
        let others = usize::from(more & 0x40 != 0) + usize::from(more & 0x30 != 0);
        rest = rest.get(others..)?;
    }
    // The first packet of the first part.
    (!rest.is_empty()).then_some((first & 0x17 == 0x10, rest))
}

/// Whether decoding can start with a unit of H.264: the parameters before such a
/// picture, or the picture.
const fn is_start(unit: u8) -> bool {
    matches!(unit & 0x1F, 5 | 7)
}

struct Part {
    kind: Kind,
    time: u64,
    is_last: bool,
    bytes: Vec<u8>,
}

impl Part {
    /// Whether a picture that needs no other begins here.
    fn starts(&self) -> bool {
        match self.kind {
            Kind::Vp8 => read_vp8(&self.bytes).is_some_and(|(is_first, rest)| is_first && rest[0] & 1 == 0),
            Kind::H264 => match self.bytes[..] {
                [first, second, ..] if first & 0x1F == PART => second & 0x80 != 0 && is_start(second),
                [first, _, _, unit, ..] if first & 0x1F == SEVERAL => is_start(unit),
                [first, ..] => is_start(first),
                [] => false,
            },
        }
    }
}

/// Puts packets together that come late, twice, in any order or not at all.
#[derive(Default)]
pub struct Joiner {
    parts: BTreeMap<u64, Part>,
    bytes: usize,
    /// The number of the first packet of the next picture. Without one, this waits
    /// for a picture that needs no other.
    next: Option<u64>,
    /// Since when a packet is missing.
    gap: Option<Instant>,
    /// When a picture that needs no other was asked for.
    asked: Option<Instant>,
    /// How many pictures were given up, as far as that is known.
    pub dropped: u64,
}

impl Joiner {
    pub fn came(&mut self, kind: Kind, number: u64, time: u64, is_last: bool, bytes: Vec<u8>) {
        if self.next.is_some_and(|next| number < next) || self.parts.contains_key(&number) {
            return;
        }
        self.bytes += bytes.len();
        self.parts.insert(number, Part { kind, time, is_last, bytes });
        if self.parts.len() > MAX_WAITING || self.bytes > MAX_BYTES {
            self.parts.clear();
            self.bytes = 0;
            self.start_again();
        }
    }

    /// Something after this could not be read, so only a picture that needs no other
    /// helps.
    pub fn start_again(&mut self) {
        (self.next, self.gap) = (None, None);
        self.dropped += 1;
    }

    fn forget_before(&mut self, number: u64) {
        let later = self.parts.split_off(&number);
        self.parts = later;
        self.bytes = self.parts.values().map(|it| it.bytes.len()).sum();
    }

    /// The pictures that are whole by now, in their order.
    pub fn take(&mut self, now: Instant) -> Vec<Frame> {
        let mut frames = Vec::new();
        loop {
            let Some(next) = self.next else {
                let start = self.parts.iter().find(|it| it.1.starts()).map(|it| *it.0);
                let Some(start) = start else {
                    // The start may only be late, but not by much.
                    let newest = self.parts.keys().next_back().copied().unwrap_or_default();
                    self.forget_before(newest.saturating_sub(LATE));
                    return frames;
                };
                self.forget_before(start);
                (self.next, self.asked) = (Some(start), None);
                continue;
            };
            let Some(last) = self.end_of(next) else {
                // The last packet may also just not be there yet.
                let is_missing = {
                    let mut wanted = next;
                    self.parts.keys().any(|it| {
                        let is_gap = *it != wanted;
                        wanted += 1;
                        is_gap
                    })
                };
                if !is_missing {
                    self.gap = None;
                    return frames;
                }
                let since = *self.gap.get_or_insert(now);
                if now.saturating_duration_since(since) < PATIENCE {
                    return frames;
                }
                // This picture will never be whole.
                self.forget_before(next + 1);
                self.start_again();
                continue;
            };
            self.gap = None;
            let later = self.parts.split_off(&(last + 1));
            let parts: Vec<Part> = std::mem::replace(&mut self.parts, later).into_values().collect();
            self.bytes = self.parts.values().map(|it| it.bytes.len()).sum();
            self.next = Some(last + 1);
            // Empty packets only fill the line.
            if parts.iter().all(|it| it.bytes.is_empty()) {
                continue;
            }
            match join(&parts) {
                Some(frame) => frames.push(frame),
                None => self.start_again(),
            }
        }
    }

    /// The last packet of the picture that starts here, if all of it is there.
    fn end_of(&self, start: u64) -> Option<u64> {
        let mut wanted = start;
        let mut time = None;
        for (number, part) in self.parts.range(start..) {
            if *number != wanted {
                return None;
            }
            // Not everybody marks the last one.
            if time.is_some_and(|time| time != part.time) {
                return Some(number - 1);
            }
            if part.is_last || part.bytes.is_empty() && time.is_none() {
                return Some(*number);
            }
            time = Some(part.time);
            wanted += 1;
        }
        None
    }

    /// Whether to ask the other side for a picture that needs no other.
    pub fn has_to_ask(&mut self, now: Instant) -> bool {
        let is_due = self.asked.is_none_or(|asked| now.saturating_duration_since(asked) >= ASK);
        let asks = self.next.is_none() && is_due;
        if asks {
            self.asked = Some(now);
        }
        asks
    }

    /// When to look again, even if nothing comes.
    pub fn due(&self) -> Option<Instant> {
        match self.next {
            None => self.asked.map(|asked| asked + ASK),
            Some(_) => self.gap.map(|since| since + PATIENCE),
        }
    }
}

fn join(parts: &[Part]) -> Option<Frame> {
    let first = parts.iter().find(|it| !it.bytes.is_empty())?;
    let (kind, time) = (first.kind, first.time);
    let parts = parts.iter().filter(|it| !it.bytes.is_empty());
    let mut bytes = Vec::new();
    let mut is_key = false;
    match kind {
        Kind::Vp8 => {
            for part in parts {
                let (is_first, rest) = read_vp8(&part.bytes)?;
                if is_first != bytes.is_empty() {
                    return None;
                }
                bytes.extend(rest);
            }
            is_key = bytes.first()? & 1 == 0;
        }
        Kind::H264 => {
            let mut add = |unit: &[u8]| {
                is_key |= unit.first().is_some_and(|it| it & 0x1F == 5);
                bytes.extend((unit.len() as u32).to_be_bytes());
                bytes.extend(unit);
            };
            let mut open: Option<Vec<u8>> = None;
            for part in parts {
                let (first, rest) = part.bytes.split_first()?;
                match first & 0x1F {
                    SEVERAL => {
                        let mut rest = rest;
                        while let Some((length, more)) = rest.split_first_chunk() {
                            let (unit, more) = more.split_at_checked(u16::from_be_bytes(*length).into())?;
                            add(unit);
                            rest = more;
                        }
                    }
                    PART => {
                        let (ends, rest) = rest.split_first()?;
                        if ends & 0x80 != 0 {
                            open = Some(vec![first & 0xE0 | ends & 0x1F]);
                        }
                        open.as_mut()?.extend(rest);
                        if ends & 0x40 != 0 {
                            add(&open.take()?);
                        }
                    }
                    1..=23 => add(&part.bytes),
                    _ => {}
                }
            }
        }
    }
    (!bytes.is_empty()).then_some(Frame { kind, is_key, time, bytes })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vp8(is_key: bool, length: usize, time: u64) -> Frame {
        let mut bytes: Vec<u8> = (0..length).map(|it| (it % 251) as u8).collect();
        bytes[0] = u8::from(!is_key);
        Frame { kind: Kind::Vp8, is_key, time, bytes }
    }

    fn h264(kinds: &[(u8, usize)], time: u64) -> Frame {
        let mut bytes = Vec::new();
        for (kind, length) in kinds {
            bytes.extend((*length as u32).to_be_bytes());
            bytes.push(0x60 | kind);
            bytes.extend((1..*length).map(|it| (it % 253) as u8));
        }
        Frame { kind: Kind::H264, is_key: kinds.iter().any(|it| it.0 == 5), time, bytes }
    }

    /// All packets of these frames, with the numbers that they have.
    fn packets(frames: &[Frame]) -> Vec<(Kind, u64, u64, bool, Vec<u8>)> {
        let mut all = Vec::new();
        for (at, frame) in frames.iter().enumerate() {
            let pieces = frame.split(at as u16);
            let count = pieces.len();
            for (piece, bytes) in pieces.into_iter().enumerate() {
                assert!(bytes.len() <= PIECE + 4);
                all.push((frame.kind, 100 + all.len() as u64, frame.time, piece + 1 == count, bytes));
            }
        }
        all
    }

    fn give(joiner: &mut Joiner, (kind, number, time, is_last, bytes): (Kind, u64, u64, bool, Vec<u8>)) {
        joiner.came(kind, number, time, is_last, bytes);
    }

    #[test]
    fn pictures_are_the_same_afterwards_in_any_order() {
        let now = Instant::now();
        for frames in [
            vec![vp8(true, 5000, 0), vp8(false, 1, 3000), vp8(false, PIECE, 6000), vp8(false, 2300, 9000)],
            vec![h264(&[(7, 12), (8, 5), (5, 4000)], 0), h264(&[(1, 900)], 3000), h264(&[(1, 1101)], 6000)],
        ] {
            let mut all = packets(&frames);
            let mut joiner = Joiner::default();
            let mut found = Vec::new();
            // The first one comes first, as what is before the start does not count.
            give(&mut joiner, all.remove(0));
            found.extend(joiner.take(now));
            all.reverse();
            for packet in all.clone().into_iter().chain(all) {
                give(&mut joiner, packet);
                found.extend(joiner.take(now));
            }
            assert_eq!(found, frames);
            assert!(!joiner.has_to_ask(now) && joiner.due().is_none());
        }
    }

    #[test]
    fn several_units_in_one_packet_are_taken_apart() {
        let packet = vec![0x78, 0, 2, 0x67, 1, 0, 1, 0x68, 0, 3, 0x65, 2, 3];
        let mut joiner = Joiner::default();
        joiner.came(Kind::H264, 1, 0, true, packet);
        let bytes = vec![0, 0, 0, 2, 0x67, 1, 0, 0, 0, 1, 0x68, 0, 0, 0, 3, 0x65, 2, 3];
        assert_eq!(joiner.take(Instant::now()), [Frame { kind: Kind::H264, is_key: true, time: 0, bytes }]);
    }

    #[test]
    fn a_lost_packet_is_waited_for_and_then_given_up() {
        let start = Instant::now();
        let frames =
            [vp8(true, 2000, 0), vp8(false, 2000, 1), vp8(false, 10, 2), vp8(true, 10, 3), vp8(false, 10, 4)];
        let all = packets(&frames);
        let mut joiner = Joiner::default();
        // The second packet of the second picture is lost.
        for packet in all.iter().filter(|it| it.1 != 103 && it.2 < 3) {
            give(&mut joiner, packet.clone());
        }
        assert_eq!(joiner.take(start), frames[..1]);
        assert_eq!(joiner.due(), Some(start + PATIENCE));
        assert!(!joiner.has_to_ask(start));
        let late = start + PATIENCE;
        assert_eq!(joiner.take(late), []);
        assert!(joiner.has_to_ask(late) && !joiner.has_to_ask(late));
        assert_eq!(joiner.due(), Some(late + ASK));
        assert!(joiner.has_to_ask(late + ASK));
        for packet in all.iter().filter(|it| it.2 >= 3) {
            give(&mut joiner, packet.clone());
        }
        assert_eq!(joiner.take(late), frames[3..]);
        assert_eq!(joiner.dropped, 1);
    }

    #[test]
    fn nothing_that_comes_breaks_it() {
        let mut seed = 7u32;
        let mut random = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            seed >> 16
        };
        let start = Instant::now();
        for kind in [Kind::Vp8, Kind::H264] {
            let mut joiner = Joiner::default();
            for at in 0..20_000u64 {
                let length = random() as usize % 12;
                let bytes = (0..length).map(|_| random() as u8).collect();
                let number = at + u64::from(random() % 8);
                joiner.came(kind, number, number / 3, random() % 3 == 0, bytes);
                let now = start + Duration::from_millis(at);
                for frame in joiner.take(now) {
                    frame.split(at as u16);
                }
                joiner.has_to_ask(now);
            }
            assert!(joiner.parts.len() <= MAX_WAITING);
        }
    }
}
