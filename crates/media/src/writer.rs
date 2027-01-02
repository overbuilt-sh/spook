//! Writes WebM while it comes, so that its parts can be passed on at any time:
//! <https://www.webmproject.org/docs/container/>

use crate::webm::id;

/// The longest that a cluster is, in milliseconds. Times in it have 16 bits.
const LONGEST: u64 = 5000;
/// What decoders need to hear before a place to begin there, in billionths of a second.
const PREROLL: u64 = 80_000_000;
const SECOND: u64 = 1_000_000_000;
const RATE: u32 = 48_000;

const PICTURES: u8 = 1;
const SOUND: u8 = 2;

/// Writes one file with VP8, Opus or both.
pub struct Writer {
    bytes: Vec<u8>,
    /// When the cluster began.
    cluster: Option<u64>,
    /// The time of what was written last.
    last: u64,
}

fn element(id: u32, content: &[u8]) -> Vec<u8> {
    let mut out: Vec<u8> = id.to_be_bytes().into_iter().skip_while(|byte| *byte == 0).collect();
    let length = content.len() as u64;
    // Seven bits for each byte, and all ones have a meaning of their own.
    let size = (1..8).find(|size| length < (1 << (7 * size)) - 1).unwrap_or(8);
    out.extend_from_slice(&(length | 1 << (7 * size)).to_be_bytes()[8 - size..]);
    out.extend_from_slice(content);
    out
}

fn number(id: u32, value: u64) -> Vec<u8> {
    let used = (8 - value.leading_zeros() as usize / 8).max(1);
    element(id, &value.to_be_bytes()[8 - used..])
}

/// The start of an element that ends with the file, or where the next one begins.
fn open(id: u32) -> [u8; 12] {
    let mut out = [255; 12];
    out[..4].copy_from_slice(&id.to_be_bytes());
    out[4] = 1;
    out
}

fn pictures([width, height]: [u32; 2]) -> Vec<u8> {
    let size = [number(id::WIDTH, width.into()), number(id::HEIGHT, height.into())].concat();
    let own = u64::from(PICTURES);
    let parts = [
        number(id::NUMBER, own),
        number(id::UNIQUE, own),
        number(id::TYPE, 1),
        element(id::CODEC, b"V_VP8"),
        element(id::VIDEO, &size),
    ];
    element(id::TRACK, &parts.concat())
}

/// <https://wiki.xiph.org/MatroskaOpus>
fn sound(delay: usize) -> Vec<u8> {
    let channels = 2;
    let skipped = (delay as u16).to_le_bytes();
    let head = [b"OpusHead\x01", &[channels][..], &skipped, &RATE.to_le_bytes(), &[0; 3]].concat();
    let form = [element(id::RATE, &(RATE as f32).to_be_bytes()), number(id::CHANNELS, channels.into())];
    let own = u64::from(SOUND);
    let parts = [
        number(id::NUMBER, own),
        number(id::UNIQUE, own),
        number(id::TYPE, 2),
        element(id::CODEC, b"A_OPUS"),
        element(id::PRIVATE, &head),
        number(id::DELAY, delay as u64 * SECOND / u64::from(RATE)),
        number(id::PREROLL, PREROLL),
        element(id::AUDIO, &form.concat()),
    ];
    element(id::TRACK, &parts.concat())
}

impl Writer {
    /// Starts a file with pictures of some size, and sound whose first moments do not
    /// count.
    pub fn new(size: Option<[u32; 2]>, delay: Option<usize>) -> Self {
        let file = [
            number(id::VERSION, 1),
            number(id::READ_VERSION, 1),
            number(id::MAX_ID, 4),
            number(id::MAX_SIZE, 8),
            element(id::DOC_TYPE, b"webm"),
            number(id::DOC_VERSION, 4),
            number(id::DOC_READ_VERSION, 2),
        ];
        let info =
            [number(id::SCALE, 1_000_000), element(id::MUXER, b"Spook"), element(id::WRITER, b"Spook")];
        let tracks = [size.map(pictures), delay.map(sound)].into_iter().flatten().collect::<Vec<_>>();
        let mut bytes = element(id::FILE, &file.concat());
        bytes.extend(open(id::SEGMENT));
        bytes.extend(element(id::INFO, &info.concat()));
        bytes.extend(element(id::TRACKS, &tracks.concat()));
        Self { bytes, cluster: None, last: 0 }
    }

    /// Adds what is shown or heard at a time, in milliseconds. That never goes back.
    pub fn add(&mut self, is_picture: bool, time: u64, is_key: bool, data: &[u8]) {
        let time = time.max(self.last);
        self.last = time;
        // Each picture that needs no other begins one, so that players can begin there.
        let begins = is_picture && is_key;
        let start = self.cluster.filter(|start| !begins && time - start <= LONGEST).unwrap_or_else(|| {
            self.bytes.extend(open(id::CLUSTER));
            self.bytes.extend(number(id::TIME, time));
            time
        });
        self.cluster = Some(start);
        let [high, low] = ((time - start) as i16).to_be_bytes();
        let track = if is_picture { PICTURES } else { SOUND };
        let is_key = is_key || !is_picture;
        let head = [0x80 | track, high, low, if is_key { 0x80 } else { 0 }];
        self.bytes.extend(element(id::SIMPLE_BLOCK, &[&head[..], data].concat()));
    }

    /// What was written since this was called last.
    pub fn take(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.bytes)
    }

    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::webm::{Event, Reader};
    use crate::{Codec, Use};

    #[test]
    fn what_is_written_can_be_read() {
        let mut writer = Writer::new(Some([640, 360]), Some(312));
        let mut parts = vec![writer.take()];
        let long = vec![7; 20_000];
        writer.add(true, 0, true, &long);
        // One packet of 20 ms, and one that came too late.
        writer.add(false, 10, true, &[0xFC, 1]);
        writer.add(true, 40, false, b"two");
        parts.push(writer.take());
        writer.add(false, 30, true, &[0xFC, 2]);
        writer.add(true, 3000, true, b"three");
        writer.add(true, 8100, false, b"four");
        parts.push(writer.take());
        assert!(writer.is_empty());

        let (mut reader, mut events) = (Reader::strict(), Vec::new());
        for part in &parts {
            reader.push(part, &mut |event| events.push(event)).unwrap();
        }
        reader.finish(&mut |event| events.push(event));
        let Event::Start(start) = &events[0] else { panic!() };
        let [film, voice] = &start.tracks[..] else { panic!() };
        assert_eq!((film.codec, voice.codec), (Codec::Vp8, Codec::Opus));
        assert!(matches!(&film.kind, Use::Pictures(look) if look.size == [640, 360]));
        assert_eq!(voice.kind, Use::Sound { rate: 48_000, channels: 2 });
        assert_eq!((voice.delay, voice.private.len()), (6_500_000, 19));
        let frames = events.iter().filter_map(|event| match event {
            Event::Frame(it) => Some((it.track.number, it.time / 1_000_000, it.is_key, it.data.len())),
            _ => None,
        });
        let mut frames: Vec<_> = frames.collect();
        frames.sort_by_key(|frame| (frame.1, frame.0));
        let wanted = [
            (1, 0, true, 20_000),
            (2, 10, true, 2),
            (1, 40, false, 3),
            (2, 40, true, 2),
            (1, 3000, true, 5),
            (1, 8100, false, 4),
        ];
        assert_eq!(frames, wanted);
        assert_eq!(events.iter().filter(|event| **event == Event::Cluster).count(), 3);
    }
}
