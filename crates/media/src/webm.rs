//! Reads WebM, of which any number of bytes may come at a time:
//! <https://www.webmproject.org/docs/container/> and <https://www.rfc-editor.org/rfc/rfc9559>
//!
//! Whole files and what scripts append for Media Source Extensions are read the
//! same way.

use crate::reader::{Format, Go};
use crate::{Broken, Codec, Coded, Look, Nanos, SECOND, Track, Use};
use std::collections::HashMap;
use std::sync::Arc;

/// What is found, in the order of the file.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// What the file has. This can come again with other sizes.
    Start(Start),
    /// More frames begin here.
    Cluster,
    Frame(Coded),
    /// Where to read on from for a time: the time, and the place in the file.
    Index(Vec<(Nanos, u64)>),
    /// The times of all frames before this are not comparable with those after it.
    Anew,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Start {
    pub duration: Option<Nanos>,
    pub tracks: Vec<Arc<Track>>,
}

/// The longest that a frame can be.
const MAX_FRAME: u64 = 32 << 20;
/// The longest that a list of tracks or places can be.
const MAX_LIST: u64 = 4 << 20;
const MAX_TRACKS: usize = 64;
/// What a file leaves out at the start of each frame. It is a few bytes, but
/// would be there once for every frame.
const MAX_PREFIX: usize = 256;
/// Frames that nothing tells the length of.
const USUAL_LENGTH: Nanos = SECOND / 30;
/// No time is further from the start than this, which is 36 years, so that a few
/// of them can be added up.
const MAX_TIME: Nanos = 1 << 60;

pub mod id {
    pub const FILE: u32 = 0x1A45_DFA3;
    pub const DOC_TYPE: u32 = 0x4282;
    pub const VERSION: u32 = 0x4286;
    pub const READ_VERSION: u32 = 0x42F7;
    pub const MAX_ID: u32 = 0x42F2;
    pub const MAX_SIZE: u32 = 0x42F3;
    pub const DOC_VERSION: u32 = 0x4287;
    pub const DOC_READ_VERSION: u32 = 0x4285;
    pub const VOID: u32 = 0xEC;
    pub const CHECKSUM: u32 = 0xBF;

    pub const SEGMENT: u32 = 0x1853_8067;
    pub const PLACES: u32 = 0x114D_9B74;
    pub const INFO: u32 = 0x1549_A966;
    pub const TRACKS: u32 = 0x1654_AE6B;
    pub const CUES: u32 = 0x1C53_BB6B;
    pub const CLUSTER: u32 = 0x1F43_B675;
    pub const CHAPTERS: u32 = 0x1043_A770;
    pub const TAGS: u32 = 0x1254_C367;
    pub const ATTACHMENTS: u32 = 0x1941_A469;

    pub const SCALE: u32 = 0x2A_D7B1;
    pub const DURATION: u32 = 0x4489;
    pub const MUXER: u32 = 0x4D80;
    pub const WRITER: u32 = 0x5741;

    pub const TRACK: u32 = 0xAE;
    pub const NUMBER: u32 = 0xD7;
    pub const UNIQUE: u32 = 0x73C5;
    pub const TYPE: u32 = 0x83;
    pub const CODEC: u32 = 0x86;
    pub const PRIVATE: u32 = 0x63A2;
    pub const DELAY: u32 = 0x56AA;
    pub const PREROLL: u32 = 0x56BB;
    pub const FRAME_LENGTH: u32 = 0x23_E383;
    pub const NAME: u32 = 0x536E;
    pub const LANGUAGE: u32 = 0x22_B59C;
    pub const VIDEO: u32 = 0xE0;
    pub const WIDTH: u32 = 0xB0;
    pub const HEIGHT: u32 = 0xBA;
    pub const CROP_BOTTOM: u32 = 0x54AA;
    pub const CROP_TOP: u32 = 0x54BB;
    pub const CROP_LEFT: u32 = 0x54CC;
    pub const CROP_RIGHT: u32 = 0x54DD;
    pub const SHOWN_WIDTH: u32 = 0x54B0;
    pub const SHOWN_HEIGHT: u32 = 0x54BA;
    pub const SHOWN_UNIT: u32 = 0x54B2;
    pub const AUDIO: u32 = 0xE1;
    pub const RATE: u32 = 0xB5;
    pub const CHANNELS: u32 = 0x9F;
    pub const ENCODINGS: u32 = 0x6D80;
    pub const ENCODING: u32 = 0x6240;
    pub const COMPRESSION: u32 = 0x5034;
    pub const COMPRESSED_HOW: u32 = 0x4254;
    pub const COMPRESSED_WITH: u32 = 0x4255;

    pub const TIME: u32 = 0xE7;
    pub const PLACE: u32 = 0xA7;
    pub const LAST_SIZE: u32 = 0xAB;
    pub const SILENT: u32 = 0x5854;
    pub const LOCKED_BLOCK: u32 = 0xAF;
    pub const SIMPLE_BLOCK: u32 = 0xA3;
    pub const GROUP: u32 = 0xA0;
    pub const BLOCK: u32 = 0xA1;
    pub const BLOCK_LENGTH: u32 = 0x9B;
    pub const REFERENCE: u32 = 0xFB;
    pub const DISCARD: u32 = 0x75A2;

    pub const CUE: u32 = 0xBB;
    pub const CUE_TIME: u32 = 0xB3;
    pub const SEEK: u32 = 0x4DBB;
    pub const SEEK_ID: u32 = 0x53AB;
    pub const SEEK_PLACE: u32 = 0x53AC;
    pub const CUE_PLACES: u32 = 0xB7;
    pub const CUE_CLUSTER: u32 = 0xF1;
    pub const CUE_TRACK: u32 = 0xF7;
}

/// Reads one file or stream.
pub struct Reader {
    /// What has come and is not read yet.
    waiting: Vec<u8>,
    /// How much of that is read.
    read: usize,
    /// Where the next byte to read is, from the start.
    place: u64,
    /// How much to pass over.
    skip: u64,
    levels: Vec<Level>,
    /// Where the places of a file are counted from.
    origin: u64,
    has_file: bool,
    /// The length of a tick.
    scale: u64,
    duration: Option<f64>,
    /// The time of the cluster, in ticks.
    cluster: Option<i64>,
    lanes: HashMap<u64, Lane>,
    /// Where the index is, and the first cluster.
    index_place: Option<u64>,
    first: Option<u64>,
    /// What the index says: times, and where to read on from for them.
    index: Vec<(Nanos, u64)>,
    /// Whether anything unknown is a mistake. Files may have it, but what scripts
    /// add must not: <https://w3c.github.io/mse-byte-stream-format-webm/>
    is_strict: bool,
}

struct Level {
    id: u32,
    /// `None` if only what follows tells.
    end: Option<u64>,
}

#[derive(Default)]
struct Lane {
    track: Arc<Track>,
    usual: Option<Nanos>,
    /// What each frame starts with, as the file leaves it out.
    prefix: Vec<u8>,
    /// The last frame, until it is known how long that is.
    held: Option<Coded>,
}

impl Lane {
    /// The last frame of a cluster, which is as long as the one before.
    fn take_last(&mut self) -> Option<Coded> {
        let mut frame = self.held.take()?;
        if frame.duration == 0 {
            frame.duration = self.usual.unwrap_or(USUAL_LENGTH);
        }
        Some(frame)
    }
}

fn broken<T>(why: &'static str) -> Result<T, Broken> {
    Err(Broken(why))
}

/// An element: its id, where its content starts, and how long that is.
type Head = (u32, usize, Option<u64>);

/// Reads the start of an element, or nothing if not all of it is there.
fn head(bytes: &[u8]) -> Result<Option<Head>, Broken> {
    let Some(first) = bytes.first() else { return Ok(None) };
    let length = first.leading_zeros() as usize + 1;
    if length > 4 {
        return broken("there is no such element");
    }
    let Some(name) = bytes.get(..length) else { return Ok(None) };
    let id = name.iter().fold(0, |id, byte| id << 8 | u32::from(*byte));
    Ok(number(&bytes[length..])?.map(|(size, used)| (id, length + used, size)))
}

/// A number whose first bits tell how long it is, and that length. All ones
/// mean that it is not known.
fn number(bytes: &[u8]) -> Result<Option<(Option<u64>, usize)>, Broken> {
    let Some(first) = bytes.first() else { return Ok(None) };
    let length = first.leading_zeros() as usize + 1;
    if length > 8 {
        return broken("a number is too long");
    }
    let Some(all) = bytes.get(..length) else { return Ok(None) };
    let value = all.iter().fold(0, |value, byte| value << 8 | u64::from(*byte));
    let mask = (1 << (7 * length)) - 1;
    let value = value & mask;
    Ok(Some(((value != mask).then_some(value), length)))
}

/// The elements in one that is all there.
struct Children<'a>(&'a [u8]);

impl<'a> Iterator for Children<'a> {
    type Item = Result<(u32, &'a [u8]), Broken>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.0.is_empty() {
            return None;
        }
        let whole = std::mem::take(&mut self.0);
        Some(match head(whole) {
            Ok(Some((id, start, Some(size)))) => {
                let end = usize::try_from(size).ok().and_then(|size| start.checked_add(size));
                match end.and_then(|end| whole.split_at_checked(end)) {
                    Some((this, rest)) => {
                        self.0 = rest;
                        Ok((id, &this[start..]))
                    }
                    None => broken("an element is longer than what it is in"),
                }
            }
            Ok(_) => broken("an element ends early"),
            Err(error) => Err(error),
        })
    }
}

fn unsigned(bytes: &[u8]) -> Result<u64, Broken> {
    match bytes.len() {
        0..=8 => Ok(bytes.iter().fold(0, |value, byte| value << 8 | u64::from(*byte))),
        _ => broken("a number is too long"),
    }
}

fn signed(bytes: &[u8]) -> Result<i64, Broken> {
    let unused = 64 - 8 * bytes.len().min(8) as u32;
    let value = unsigned(bytes)?;
    Ok(if unused == 64 { 0 } else { (value << unused) as i64 >> unused })
}

fn float(bytes: &[u8]) -> Result<f64, Broken> {
    Ok(match *bytes {
        [] => 0.0,
        [a, b, c, d] => f64::from(f32::from_be_bytes([a, b, c, d])),
        [a, b, c, d, e, f, g, h] => f64::from_be_bytes([a, b, c, d, e, f, g, h]),
        _ => return broken("a number has a strange length"),
    })
}

fn text(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|byte| *byte == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn size(bytes: &[u8]) -> Result<u32, Broken> {
    Ok(u32::try_from(unsigned(bytes)?).unwrap_or(u32::MAX))
}

/// Whether an element is directly in a segment, so that it ends a cluster.
fn is_large(id: u32) -> bool {
    use id::{ATTACHMENTS, CHAPTERS, CLUSTER, CUES, FILE, INFO, PLACES, SEGMENT, TAGS, TRACKS};
    matches!(id, FILE | SEGMENT | PLACES | INFO | TRACKS | CUES | CLUSTER | CHAPTERS | TAGS | ATTACHMENTS)
}

/// Whether an element is directly in a cluster, or anywhere.
fn is_small(id: u32) -> bool {
    use id::{CHECKSUM, GROUP, LAST_SIZE, LOCKED_BLOCK, PLACE, SILENT, SIMPLE_BLOCK, TIME, VOID};
    matches!(id, VOID | CHECKSUM | TIME | SIMPLE_BLOCK | GROUP | PLACE | LAST_SIZE | SILENT | LOCKED_BLOCK)
}

impl Default for Reader {
    fn default() -> Self {
        Self {
            waiting: Vec::new(),
            read: 0,
            place: 0,
            skip: 0,
            levels: Vec::new(),
            origin: 0,
            has_file: false,
            scale: 1_000_000,
            duration: None,
            cluster: None,
            lanes: HashMap::new(),
            index_place: None,
            first: None,
            index: Vec::new(),
            is_strict: false,
        }
    }
}

impl Reader {
    /// One that takes nothing unknown.
    pub fn strict() -> Self {
        Self { is_strict: true, ..Self::default() }
    }

    /// Reads on. What is not all there waits for the next bytes.
    pub fn push(&mut self, bytes: &[u8], tell: &mut dyn FnMut(Event)) -> Result<(), Broken> {
        let mut bytes = bytes;
        if self.waiting.is_empty() && self.skip > 0 {
            let passed = self.skip.min(bytes.len() as u64);
            bytes = &bytes[passed as usize..];
            self.skip -= passed;
            self.place += passed;
        }
        self.waiting.extend_from_slice(bytes);
        let waiting = std::mem::take(&mut self.waiting);
        let result = self.read_on(&waiting, tell);
        self.waiting = waiting;
        self.waiting.drain(..std::mem::take(&mut self.read));
        result
    }

    /// Whether it is in the middle of a cluster, or of something smaller.
    pub fn is_inside(&self) -> bool {
        !self.waiting.is_empty() || self.skip > 0 || self.levels.iter().any(|level| level.id == id::CLUSTER)
    }

    /// Nothing more comes, or it goes on elsewhere. The tracks stay known.
    pub fn finish(&mut self, tell: &mut dyn FnMut(Event)) {
        self.end_cluster(tell);
        self.waiting.clear();
        self.levels.clear();
        self.skip = 0;
    }

    /// Goes on with the byte at some place of the file.
    pub fn jump(&mut self, place: u64) {
        self.finish(&mut |_| {});
        self.place = place;
    }

    /// Where the next byte that it needs is.
    pub fn next_place(&self) -> u64 {
        // What waits begins at `place`.
        self.place.saturating_add(self.skip).saturating_add(self.waiting.len() as u64)
    }

    /// Goes to where to read on from for some time. If the index has to be read
    /// for that, it goes there instead, once. `None` if nothing says it.
    pub fn find(&mut self, time: Nanos) -> Option<Go> {
        if self.index.is_empty() {
            let place = self.index_place.take()?;
            self.jump(place);
            return Some(Go::Index(place));
        }
        let after = self.index.partition_point(|(at, _)| *at <= time);
        let place = match after.checked_sub(1) {
            Some(last) => self.index[last].1,
            None => self.first.unwrap_or(self.index[0].1),
        };
        self.jump(place);
        Some(Go::Place(place))
    }

    /// What is to be passed over does not come.
    pub fn pass(&mut self) {
        self.place = self.place.saturating_add(std::mem::take(&mut self.skip));
    }

    /// What the index said was wrong.
    pub fn forget_index(&mut self) {
        self.index.clear();
    }

    pub fn has_index(&self) -> bool {
        !self.index.is_empty()
    }

    /// Goes back to the first frames.
    pub fn restart(&mut self) -> Option<u64> {
        let place = self.first?;
        self.jump(place);
        Some(place)
    }

    fn end_cluster(&mut self, tell: &mut dyn FnMut(Event)) {
        self.cluster = None;
        let mut held: Vec<_> = self.lanes.values_mut().filter_map(Lane::take_last).collect();
        held.sort_by_key(|frame| (frame.time, frame.track.number));
        held.into_iter().for_each(|frame| tell(Event::Frame(frame)));
    }

    fn pop(&mut self, tell: &mut dyn FnMut(Event)) {
        if self.levels.pop().is_some_and(|level| level.id == id::CLUSTER) {
            self.end_cluster(tell);
        }
    }

    fn read_on(&mut self, bytes: &[u8], tell: &mut dyn FnMut(Event)) -> Result<(), Broken> {
        loop {
            let passed = self.skip.min((bytes.len() - self.read) as u64);
            self.skip -= passed;
            self.read += passed as usize;
            self.place += passed;
            while self.levels.last().is_some_and(|level| level.end.is_some_and(|end| end <= self.place)) {
                self.pop(tell);
            }
            if self.skip > 0 {
                return Ok(());
            }
            let rest = &bytes[self.read..];
            let Some((id, start, size)) = head(rest)? else { return Ok(()) };
            if is_large(id) {
                while self
                    .levels
                    .last()
                    .is_some_and(|level| level.id != id::SEGMENT || matches!(id, id::FILE | id::SEGMENT))
                {
                    self.pop(tell);
                }
            }
            let level = self.levels.last().map(|level| level.id);
            if !self.has_file && id != id::FILE {
                return broken("it does not start as WebM does");
            }
            if level.is_none() && !is_large(id) && id != id::VOID {
                return broken("something does not belong there");
            }
            if self.is_strict && !is_large(id) && !is_small(id) {
                return broken("there is something unknown");
            }
            match (id, size) {
                (id::SEGMENT | id::CLUSTER, _) => {
                    if id == id::CLUSTER {
                        self.first.get_or_insert(self.place);
                    }
                    self.read += start;
                    self.place += start as u64;
                    let end = size.map(|size| self.place.saturating_add(size));
                    if id == id::CLUSTER {
                        if self.lanes.is_empty() {
                            return broken("there are frames before tracks");
                        }
                        tell(Event::Cluster);
                    } else {
                        self.origin = self.place;
                    }
                    self.levels.push(Level { id, end });
                    continue;
                }
                (_, None) => return broken("the length of something is missing"),
                (_, Some(size)) => {
                    let limit = match (level, id) {
                        (_, id::FILE | id::PLACES | id::INFO | id::TRACKS | id::CUES) => MAX_LIST,
                        (Some(id::CLUSTER), id::TIME) => 8,
                        (Some(id::CLUSTER), id::SIMPLE_BLOCK | id::GROUP) => MAX_FRAME,
                        _ => {
                            self.read += start;
                            self.place += start as u64;
                            self.skip = size;
                            continue;
                        }
                    };
                    if size > limit {
                        return broken("something is too large");
                    }
                    let end = start + size as usize;
                    let Some(content) = rest.get(start..end) else { return Ok(()) };
                    self.read += end;
                    self.place += end as u64;
                    self.element(id, content, tell)?;
                }
            }
        }
    }

    fn element(&mut self, id: u32, content: &[u8], tell: &mut dyn FnMut(Event)) -> Result<(), Broken> {
        match id {
            id::FILE => {
                for child in Children(content) {
                    if let (id::DOC_TYPE, kind) = child?
                        && !matches!(&*text(kind), "webm" | "matroska")
                    {
                        return broken("it is another kind of file");
                    }
                }
                self.has_file = true;
                (self.scale, self.duration) = (1_000_000, None);
            }
            id::INFO => {
                for child in Children(content) {
                    match child? {
                        (id::SCALE, value) => self.scale = unsigned(value)?.clamp(1, SECOND as u64),
                        (id::DURATION, value) => self.duration = Some(float(value)?),
                        _ => {}
                    }
                }
            }
            id::TRACKS => {
                let duration = self.duration.map(|ticks| (ticks * self.scale as f64) as Nanos);
                let mut start = Start { duration: duration.filter(|length| *length > 0), tracks: Vec::new() };
                self.lanes.clear();
                for child in Children(content) {
                    let (id::TRACK, content) = child? else { continue };
                    if start.tracks.len() >= MAX_TRACKS {
                        return broken("there are too many tracks");
                    }
                    let lane = self.track(content)?;
                    start.tracks.push(lane.track.clone());
                    if self.lanes.insert(lane.track.number, lane).is_some() {
                        return broken("two tracks have the same number");
                    }
                }
                if start.tracks.is_empty() {
                    return broken("there are no tracks");
                }
                tell(Event::Start(start));
            }
            id::CUES => {
                let mut index = Vec::new();
                // Pictures cannot start where only sound can.
                let mut for_pictures = Vec::new();
                for child in Children(content) {
                    let (id::CUE, cue) = child? else { continue };
                    let (mut time, mut place, mut track) = (None, None, None);
                    for child in Children(cue) {
                        match child? {
                            (id::CUE_TIME, value) => time = Some(self.ticks(unsigned(value)? as i64)),
                            (id::CUE_PLACES, places) => {
                                for child in Children(places) {
                                    match child? {
                                        (id::CUE_CLUSTER, value) => {
                                            place = Some(self.origin.saturating_add(unsigned(value)?));
                                        }
                                        (id::CUE_TRACK, value) => track = Some(unsigned(value)?),
                                        _ => {}
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    index.extend(time.zip(place));
                    let lane = track.and_then(|track| self.lanes.get(&track));
                    if lane.is_some_and(|lane| matches!(lane.track.kind, Use::Pictures(_))) {
                        for_pictures.extend(time.zip(place));
                    }
                }
                index.sort_unstable();
                for_pictures.sort_unstable();
                self.index = if for_pictures.is_empty() { index.clone() } else { for_pictures };
                tell(Event::Index(index));
            }
            // Files may have mistakes in what we can do without.
            id::PLACES => {
                for (_, entry) in Children(content).map_while(Result::ok).filter(|(id, _)| *id == id::SEEK) {
                    let (mut wanted, mut place) = (None, None);
                    for (id, value) in Children(entry).map_while(Result::ok) {
                        match id {
                            id::SEEK_ID => wanted = unsigned(value).ok(),
                            id::SEEK_PLACE => place = unsigned(value).ok(),
                            _ => {}
                        }
                    }
                    if wanted == Some(id::CUES.into()) {
                        self.index_place = place.map(|place| self.origin.saturating_add(place));
                    }
                }
            }
            id::TIME => self.cluster = Some(unsigned(content)? as i64),
            id::SIMPLE_BLOCK => self.block(content, None, tell)?,
            id::GROUP => {
                let mut group = Group { is_key: true, ..Group::default() };
                let mut block = None;
                for child in Children(content) {
                    match child? {
                        (id::BLOCK, content) => block = Some(content),
                        (id::BLOCK_LENGTH, value) => {
                            group.duration = Some(self.ticks(unsigned(value)? as i64).max(0));
                        }
                        (id::REFERENCE, _) => group.is_key = false,
                        (id::DISCARD, value) => group.discard = signed(value)?,
                        _ => {}
                    }
                }
                if let Some(block) = block {
                    self.block(block, Some(group), tell)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn ticks(&self, ticks: i64) -> Nanos {
        ticks.saturating_mul(self.scale as i64).clamp(-MAX_TIME, MAX_TIME)
    }

    fn track(&self, content: &[u8]) -> Result<Lane, Broken> {
        let mut track = Track::default();
        let mut lane = Lane::default();
        let mut codec = String::new();
        let mut kind = 0;
        let (mut look, mut crop) = (Look::default(), [0u32; 4]);
        let (mut shown, mut unit) = ([None; 2], 0);
        // What it is if the file does not say.
        let (mut rate, mut channels) = (8000.0, 1);
        let mut is_locked = false;
        for child in Children(content) {
            match child? {
                (id::NUMBER, value) => track.number = unsigned(value)?,
                (id::TYPE, value) => kind = unsigned(value)?,
                (id::CODEC, value) => codec = text(value),
                (id::PRIVATE, value) => track.private = value.into(),
                (id::DELAY, value) => track.delay = unsigned(value)?.min(SECOND as u64) as Nanos,
                (id::PREROLL, value) => track.preroll = unsigned(value)?.min(SECOND as u64) as Nanos,
                (id::FRAME_LENGTH, value) => {
                    lane.usual =
                        Some(unsigned(value)? as Nanos).filter(|usual| (1..=10 * SECOND).contains(usual));
                }
                (id::NAME, value) => track.name = text(value),
                (id::LANGUAGE, value) => track.language = text(value),
                (id::VIDEO, content) => {
                    for child in Children(content) {
                        match child? {
                            (id::WIDTH, value) => look.size[0] = size(value)?,
                            (id::HEIGHT, value) => look.size[1] = size(value)?,
                            (id::CROP_LEFT, value) => crop[0] = size(value)?,
                            (id::CROP_TOP, value) => crop[1] = size(value)?,
                            (id::CROP_RIGHT, value) => crop[2] = size(value)?,
                            (id::CROP_BOTTOM, value) => crop[3] = size(value)?,
                            (id::SHOWN_WIDTH, value) => shown[0] = Some(size(value)?),
                            (id::SHOWN_HEIGHT, value) => shown[1] = Some(size(value)?),
                            (id::SHOWN_UNIT, value) => unit = unsigned(value)?,
                            _ => {}
                        }
                    }
                }
                (id::AUDIO, content) => {
                    for child in Children(content) {
                        match child? {
                            (id::RATE, value) => rate = float(value)?,
                            (id::CHANNELS, value) => channels = size(value)?,
                            _ => {}
                        }
                    }
                }
                (id::ENCODINGS, content) => {
                    for child in Children(content) {
                        let (id::ENCODING, content) = child? else { continue };
                        // Anything but leaving out how frames start is not read.
                        is_locked = true;
                        for child in Children(content) {
                            let (id::COMPRESSION, content) = child? else { continue };
                            for child in Children(content) {
                                match child? {
                                    (id::COMPRESSED_HOW, value) => is_locked = unsigned(value)? != 3,
                                    (id::COMPRESSED_WITH, value) => lane.prefix = value.into(),
                                    _ => {}
                                }
                            }
                        }
                    }
                    if lane.prefix.len() > MAX_PREFIX {
                        is_locked = true;
                        lane.prefix.clear();
                    }
                }
                _ => {}
            }
        }
        if track.number == 0 {
            return broken("a track has no number");
        }
        track.codec = match &*codec {
            _ if is_locked => Codec::Unknown,
            "V_VP8" => Codec::Vp8,
            "V_VP9" => Codec::Vp9,
            "V_AV1" => Codec::Av1,
            "A_OPUS" => Codec::Opus,
            "A_VORBIS" => Codec::Vorbis,
            _ => Codec::Unknown,
        };
        track.kind = match kind {
            1 => {
                look.size = [
                    look.size[0].saturating_sub(crop[0].saturating_add(crop[2])),
                    look.size[1].saturating_sub(crop[1].saturating_add(crop[3])),
                ];
                look.crop = [crop[0], crop[1]];
                look.shown = match (shown, unit) {
                    ([Some(width), Some(height)], 0) if width > 0 && height > 0 => [width, height],
                    // Only how wide it is for its height.
                    ([Some(width), Some(height)], 3) if width > 0 && height > 0 => {
                        let width = u64::from(look.size[1]) * u64::from(width) / u64::from(height);
                        [u32::try_from(width).unwrap_or(u32::MAX), look.size[1]]
                    }
                    _ => look.size,
                };
                Use::Pictures(look)
            }
            2 => Use::Sound { rate: rate.clamp(1.0, 1e6) as u32, channels },
            _ => Use::Other,
        };
        lane.track = track.into();
        Ok(lane)
    }

    fn block(
        &mut self,
        content: &[u8],
        group: Option<Group>,
        tell: &mut dyn FnMut(Event),
    ) -> Result<(), Broken> {
        let Some((Some(track), used)) = number(content)? else { return broken("a block has no track") };
        let Some(([high, low, flags], frames)) = content[used..].split_first_chunk() else {
            return broken("a block ends early");
        };
        let Some(cluster) = self.cluster else { return broken("a cluster has no time") };
        let ticks = cluster.saturating_add(i64::from(i16::from_be_bytes([*high, *low])));
        let time = self.ticks(ticks);
        let frames = laced(frames, flags >> 1 & 3)?;
        // Those of other kinds of tracks, or of none.
        let Some(lane) = self.lanes.get_mut(&track) else {
            return if self.is_strict { broken("a block is of no known track") } else { Ok(()) };
        };
        let is_sound = matches!(lane.track.kind, Use::Sound { .. });
        let is_key = is_sound || group.as_ref().map_or(flags & 0x80 != 0, |group| group.is_key);
        let discard = group.as_ref().map_or(0, |group| group.discard);
        let count = frames.len() as i64;
        let known = group.and_then(|group| group.duration).map(|all| all / count);
        let mut time = time;
        for (index, data) in frames.into_iter().enumerate() {
            if data.is_empty() {
                continue;
            }
            let data: Vec<u8> = [&lane.prefix, data].concat();
            let exact = if lane.track.codec == Codec::Opus { opus_length(&data) } else { None }.or(known);
            let is_last = index as i64 + 1 == count;
            let frame = Coded {
                track: lane.track.clone(),
                time,
                order: time,
                duration: exact.unwrap_or(0),
                is_key,
                discard: if is_last { discard } else { 0 },
                run: 0,
                data: data.into(),
            };
            if let Some(mut held) = lane.held.take() {
                let length = time - held.time;
                if held.duration == 0 {
                    held.duration = if length > 0 { length } else { lane.usual.unwrap_or(0) };
                    lane.usual = Some(held.duration).filter(|usual| *usual > 0).or(lane.usual);
                }
                tell(Event::Frame(held));
            }
            if exact.is_some_and(|length| length > 0) {
                time = (time + frame.duration).min(MAX_TIME);
                tell(Event::Frame(frame));
            } else {
                time = (time + lane.usual.unwrap_or(0)).min(MAX_TIME);
                // If nothing follows, it is as long as the one before.
                lane.held = Some(frame);
            }
        }
        Ok(())
    }
}

/// What a group says of its block.
#[derive(Default)]
struct Group {
    is_key: bool,
    duration: Option<Nanos>,
    discard: Nanos,
}

/// The frames in a block: <https://www.rfc-editor.org/rfc/rfc9559#name-block-lacing>
fn laced(content: &[u8], how: u8) -> Result<Vec<&[u8]>, Broken> {
    if how == 0 {
        return Ok(vec![content]);
    }
    let Some((count, mut rest)) = content.split_first() else { return broken("a block ends early") };
    let count = usize::from(*count) + 1;
    let mut sizes = Vec::with_capacity(count);
    match how {
        1 => {
            for _ in 1..count {
                let mut size = 0;
                loop {
                    let Some((byte, after)) = rest.split_first() else { return broken("a block ends early") };
                    rest = after;
                    size += usize::from(*byte);
                    if *byte < 255 {
                        break;
                    }
                }
                sizes.push(size);
            }
        }
        2 => {
            if !rest.len().is_multiple_of(count) {
                return broken("frames do not have the same size");
            }
            sizes = vec![rest.len() / count; count - 1];
        }
        _ => {
            let mut last = 0i64;
            for index in 1..count {
                let Some((Some(value), used)) = number(rest)? else { return broken("a block ends early") };
                rest = &rest[used..];
                // Each is told by how it differs from the one before.
                let middle = (1i64 << (7 * used - 1)) - 1;
                last = if index == 1 { value as i64 } else { last.saturating_add(value as i64 - middle) };
                let Ok(size) = usize::try_from(last) else { return broken("a frame has no size") };
                sizes.push(size);
            }
        }
    }
    let mut frames = Vec::with_capacity(count);
    for size in sizes {
        let Some((frame, after)) = rest.split_at_checked(size) else { return broken("a block ends early") };
        frames.push(frame);
        rest = after;
    }
    frames.push(rest);
    Ok(frames)
}

/// How long a packet plays: <https://www.rfc-editor.org/rfc/rfc6716#section-3.1>
fn opus_length(packet: &[u8]) -> Option<Nanos> {
    let first = *packet.first()?;
    let micros = match first >> 3 {
        kind @ 0..=11 => [10_000, 20_000, 40_000, 60_000][usize::from(kind & 3)],
        kind @ 12..=15 => [10_000, 20_000][usize::from(kind & 1)],
        kind => [2_500, 5_000, 10_000, 20_000][usize::from(kind & 3)],
    };
    let count = match first & 3 {
        0 => 1,
        1 | 2 => 2,
        _ => i64::from(packet.get(1)? & 63),
    };
    Some(micros * count * 1000).filter(|length| (1..=120_000_000).contains(length))
}

/// Writes files for the tests here and elsewhere in this crate.
impl Format for Reader {
    fn push(&mut self, bytes: &[u8], tell: &mut dyn FnMut(Event)) -> Result<(), Broken> {
        self.push(bytes, tell)
    }

    fn finish(&mut self, tell: &mut dyn FnMut(Event)) {
        self.finish(tell);
    }

    fn is_inside(&self) -> bool {
        self.is_inside()
    }

    fn next_place(&self) -> u64 {
        self.next_place()
    }

    fn pass(&mut self) {
        self.pass();
    }

    fn find(&mut self, time: Nanos) -> Option<Go> {
        self.find(time)
    }

    fn restart(&mut self) -> u64 {
        self.restart().unwrap_or(0)
    }

    fn has_index(&self) -> bool {
        self.has_index()
    }

    fn forget_index(&mut self) {
        self.forget_index();
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn element(id: u32, content: &[u8]) -> Vec<u8> {
        let mut out: Vec<u8> = id.to_be_bytes().into_iter().skip_while(|byte| *byte == 0).collect();
        out.extend((content.len() as u64 | 1 << 56).to_be_bytes());
        out.extend(content);
        out
    }

    fn unknown(id: u32, content: &[u8]) -> Vec<u8> {
        [&id.to_be_bytes()[..], &[0x01, 255, 255, 255, 255, 255, 255, 255], content].concat()
    }

    pub fn start(tracks: &[Vec<u8>]) -> Vec<u8> {
        let info = [element(id::SCALE, &[0x0F, 0x42, 0x40]), element(id::DURATION, &2000f64.to_be_bytes())];
        [element(id::INFO, &info.concat()), element(id::TRACKS, &tracks.concat())].concat()
    }

    pub fn sound(number: u8, codec: &str) -> Vec<u8> {
        let audio = [element(id::RATE, &48000f32.to_be_bytes()), element(id::CHANNELS, &[2])].concat();
        let parts = [
            element(id::NUMBER, &[number]),
            element(id::TYPE, &[2]),
            element(id::CODEC, codec.as_bytes()),
            element(id::AUDIO, &audio),
        ];
        element(id::TRACK, &parts.concat())
    }

    pub fn film(number: u8, codec: &str, [width, height]: [u8; 2]) -> Vec<u8> {
        let video = [element(id::WIDTH, &[width]), element(id::HEIGHT, &[height])].concat();
        let parts = [
            element(id::NUMBER, &[number]),
            element(id::TYPE, &[1]),
            element(id::CODEC, codec.as_bytes()),
            element(id::VIDEO, &video),
        ];
        element(id::TRACK, &parts.concat())
    }

    pub fn block(track: u8, time: i16, flags: u8, data: &[u8]) -> Vec<u8> {
        let [high, low] = time.to_be_bytes();
        element(id::SIMPLE_BLOCK, &[&[0x80 | track, high, low, flags], data].concat())
    }

    pub fn cluster(time: u16, blocks: &[Vec<u8>]) -> Vec<u8> {
        element(id::CLUSTER, &[element(id::TIME, &time.to_be_bytes()), blocks.concat()].concat())
    }

    pub fn file(content: &[Vec<u8>]) -> Vec<u8> {
        [element(id::FILE, &element(id::DOC_TYPE, b"webm")), unknown(id::SEGMENT, &content.concat())].concat()
    }

    fn read(bytes: &[u8], step: usize) -> Result<Vec<Event>, Broken> {
        let (mut reader, mut events) = (Reader::default(), Vec::new());
        for part in bytes.chunks(step) {
            reader.push(part, &mut |event| events.push(event))?;
        }
        reader.finish(&mut |event| events.push(event));
        Ok(events)
    }

    /// The track, time, duration, key and content of all frames, in
    /// milliseconds.
    fn frames(events: &[Event]) -> Vec<(u64, i64, i64, bool, &[u8])> {
        let frame = |event: &_| match event {
            Event::Frame(frame) => Some((frame.track.number, frame.time, frame.duration, frame.is_key)),
            _ => None,
        };
        let data = events.iter().filter_map(|event| match event {
            Event::Frame(frame) => Some(&*frame.data),
            _ => None,
        });
        let frames = events.iter().filter_map(frame).zip(data);
        frames
            .map(|((track, at, length, key), data)| (track, at / 1_000_000, length / 1_000_000, key, data))
            .collect()
    }

    #[test]
    fn files_are_read_in_pieces_of_any_size() {
        let film = film(1, "V_VP9", [64, 48]);
        let blocks = [block(1, 0, 0x80, b"one"), block(1, 40, 0, b"two"), block(1, 80, 0, b"three")];
        let more = unknown(
            id::CLUSTER,
            &[element(id::TIME, &[120]), block(1, 0, 0x80, b"four"), block(1, 30, 0, b"five")].concat(),
        );
        let cue = [element(id::CUE_TIME, &[120]), element(id::CUE_PLACES, &element(id::CUE_CLUSTER, &[9]))];
        let cues = element(id::CUES, &element(id::CUE, &cue.concat()));
        let bytes = file(&[start(&[film, sound(2, "A_OPUS")]), cluster(0, &blocks), more, cues]);
        let whole = read(&bytes, usize::MAX).unwrap();
        for step in [1, 2, 3, 7, 50] {
            assert_eq!(read(&bytes, step).unwrap(), whole);
        }
        let expected: [(_, _, _, _, &[u8]); 5] = [
            (1, 0, 40, true, b"one"),
            (1, 40, 40, false, b"two"),
            (1, 80, 40, false, b"three"),
            (1, 120, 30, true, b"four"),
            (1, 150, 30, false, b"five"),
        ];
        assert_eq!(frames(&whole), expected);
        let Event::Start(start) = &whole[0] else { panic!() };
        assert_eq!(start.duration, Some(2 * SECOND));
        assert_eq!(start.tracks[0].codec, Codec::Vp9);
        assert!(matches!(&start.tracks[0].kind, Use::Pictures(look) if look.shown == [64, 48]));
        assert_eq!(start.tracks[1].kind, Use::Sound { rate: 48000, channels: 2 });
        let origin = element(id::FILE, &element(id::DOC_TYPE, b"webm")).len() as u64 + 12;
        assert_eq!(whole.last(), Some(&Event::Index(vec![(120_000_000, origin + 9)])));
    }

    #[test]
    fn blocks_can_have_several_frames() {
        // 20 ms each.
        let packet = |byte| [0xF8, byte];
        let frames_of = |flags, sizes: &[u8]| {
            let data = [&[2], sizes, &packet(1), &packet(2), &packet(3)].concat();
            let bytes = file(&[start(&[sound(1, "A_OPUS")]), cluster(0, &[block(1, 10, flags, &data)])]);
            let events = read(&bytes, 9).unwrap();
            frames(&events)
                .into_iter()
                .map(|(_, time, length, _, data)| (time, length, data[1]))
                .collect::<Vec<_>>()
        };
        let expected = [(10, 20, 1), (30, 20, 2), (50, 20, 3)];
        assert_eq!(frames_of(0x82, &[2, 2]), expected);
        assert_eq!(frames_of(0x84, &[]), expected);
        assert_eq!(frames_of(0x86, &[0x82, 0xBF]), expected);
    }

    #[test]
    fn what_scripts_append_has_to_be_right() {
        let begin = file(&[start(&[film(1, "V_VP8", [8, 8])])]);
        for (wrong, is_right) in [
            (block(1, 0, 0x80, b"a"), true),
            (block(2, 0, 0x80, b"a"), false),
            (element(0x4242, b"a"), false),
        ] {
            let all = [begin.clone(), cluster(0, &[wrong])].concat();
            assert_eq!(Reader::strict().push(&all, &mut |_| {}).is_ok(), is_right);
            assert!(read(&all, 100).is_ok());
        }
    }

    #[test]
    fn few_bytes_do_not_become_many() {
        // 256 frames with nothing in them, of which each would take memory.
        let bytes = file(&[start(&[sound(1, "A_OPUS")]), cluster(0, &[block(1, 0, 0x84, &[255])])]);
        assert!(frames(&read(&bytes, 50).unwrap()).is_empty());
        // The same with something that all frames start with.
        let track = |length: usize| {
            let how = [element(id::COMPRESSED_HOW, &[3]), element(id::COMPRESSED_WITH, &vec![7; length])];
            let encoding = element(id::ENCODING, &element(id::COMPRESSION, &how.concat()));
            let parts = [
                element(id::NUMBER, &[1]),
                element(id::TYPE, &[2]),
                element(id::CODEC, b"A_OPUS"),
                element(id::ENCODINGS, &encoding),
            ];
            element(id::TRACK, &parts.concat())
        };
        let content = [&[255][..], &[1; 256]].concat();
        for (length, size) in [(4, 256 * 5), (1 << 20, 256)] {
            let bytes = file(&[start(&[track(length)]), cluster(0, &[block(1, 0, 0x84, &content)])]);
            let events = read(&bytes, usize::MAX).unwrap();
            let all: usize = frames(&events).iter().map(|(.., data)| data.len()).sum();
            assert!(all <= size, "{all}");
        }
    }

    #[test]
    fn times_have_a_limit() {
        // A cluster at the end of time, whose blocks come later and are long.
        let blocks = [(0x7F, i64::MAX), (0x80, -1)].map(|(high, length)| {
            let block = element(id::BLOCK, &[0x81, high, 0xFF, 2, 1, 1, 2, 3]);
            let length = element(id::BLOCK_LENGTH, &length.to_be_bytes());
            element(id::GROUP, &[block, length].concat())
        });
        for time in [i64::MAX, i64::MIN, -1] {
            let time = element(id::TIME, &time.to_be_bytes());
            let cluster = element(id::CLUSTER, &[time, blocks.concat()].concat());
            let events = read(&file(&[start(&[sound(1, "A_VORBIS")]), cluster]), 50).unwrap();
            let times = events.iter().filter_map(|event| match event {
                Event::Frame(frame) => Some((frame.time, frame.duration)),
                _ => None,
            });
            let times: Vec<_> = times.collect();
            assert_eq!(times.len(), 4);
            let is_right = |(time, length): &(Nanos, Nanos)| {
                (-MAX_TIME..=MAX_TIME).contains(time) && (0..=2 * MAX_TIME).contains(length)
            };
            assert!(times.iter().all(is_right), "{times:?}");
        }
    }

    #[test]
    fn what_scripts_append_can_start_anew() {
        let begin = file(&[start(&[film(1, "V_VP8", [8, 8])])]);
        let (mut reader, mut events) = (Reader::default(), Vec::new());
        let mut push =
            |reader: &mut Reader, bytes: &[u8]| reader.push(bytes, &mut |event| events.push(event));
        push(&mut reader, &begin).unwrap();
        push(&mut reader, &cluster(5, &[block(1, 0, 0x80, b"a")])).unwrap();
        assert!(!reader.is_inside());
        let part = cluster(50, &[block(1, 0, 0x80, b"lost")]);
        push(&mut reader, &part[..part.len() - 2]).unwrap();
        assert!(reader.is_inside());
        reader.finish(&mut |_| {});
        push(&mut reader, &cluster(9, &[block(1, 0, 0x80, b"b")])).unwrap();
        push(&mut reader, &begin).unwrap();
        push(&mut reader, &cluster(12, &[block(1, 0, 0x80, b"c")])).unwrap();
        let times: Vec<_> = frames(&events).into_iter().map(|(_, time, _, _, data)| (time, data)).collect();
        assert_eq!(times, [(5, &b"a"[..]), (9, b"b"), (12, b"c")]);
    }

    #[test]
    fn broken_files_are_told_from_short_ones() {
        assert!(read(b"<html>", 1).is_err());
        assert!(read(b"\0\0\0\0", 4).is_err());
        assert_eq!(read(&[0x1A, 0x45], 1), Ok(vec![]));
        // Far too large to wait for.
        let huge = [&id::TRACKS.to_be_bytes()[..], &[0x01, 0, 1, 0, 0, 0, 0, 0]].concat();
        assert!(read(&file(&[huge]), 5).is_err());
        assert!(read(&file(&[cluster(0, &[])]), 5).is_err());
        let bytes = file(&[start(&[sound(1, "A_OPUS")]), cluster(0, &[block(1, 0, 0x82, &[200])])]);
        assert!(read(&bytes, 100).is_err());
        // Whatever changes in a file, reading it ends.
        let good = file(&[
            start(&[sound(1, "A_OPUS")]),
            cluster(0, &[block(1, 0, 0x86, &[2, 0x82, 0xBF, 1, 2, 3])]),
        ]);
        for place in 0..good.len() {
            for value in [0, 1, 0x7F, 0x80, 0xFF] {
                let mut bad = good.clone();
                bad[place] = value;
                _ = read(&bad, 11);
            }
        }
    }
}
